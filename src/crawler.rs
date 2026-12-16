use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};

use anyhow::{bail, Result};
use glob::Pattern;
use jwalk::WalkDir;
use rayon::prelude::*;

use crate::config::{
    DEFAULT_EXCLUDED_DIRS, DEFAULT_EXCLUDED_DIR_PREFIXES, DEFAULT_EXCLUDED_FILES,
    DEFAULT_EXCLUDED_FILE_PREFIXES, DEV_EXCLUDED_DIRS,
};
use crate::media_parser::{classify_category, parse_media};
use crate::models::{FileRecord, ScanOptions, ScanProgress};

fn compile_globs(patterns: &[String]) -> Vec<Pattern> {
    patterns
        .iter()
        .filter_map(|p| Pattern::new(p).ok())
        .collect()
}

fn should_skip_dir(name: &str, rel_posix: &str, skip_dev_hidden: bool, globs: &[Pattern]) -> bool {
    if DEFAULT_EXCLUDED_DIRS.contains(&name) {
        return true;
    }
    if DEFAULT_EXCLUDED_DIR_PREFIXES
        .iter()
        .any(|p| name.starts_with(p))
    {
        return true;
    }
    if skip_dev_hidden && (name.starts_with('.') || DEV_EXCLUDED_DIRS.contains(&name)) {
        return true;
    }
    globs
        .iter()
        .any(|g| g.matches(name) || g.matches(rel_posix))
}

fn should_skip_file(name: &str, rel_posix: &str, skip_dev_hidden: bool, globs: &[Pattern]) -> bool {
    if DEFAULT_EXCLUDED_FILES.contains(&name) {
        return true;
    }
    if DEFAULT_EXCLUDED_FILE_PREFIXES
        .iter()
        .any(|p| name.starts_with(p))
    {
        return true;
    }
    if skip_dev_hidden && name.starts_with('.') {
        return true;
    }
    globs
        .iter()
        .any(|g| g.matches(name) || g.matches(rel_posix))
}

struct RawEntry {
    rel_path: String,
    parent_dir: String,
    name: String,
    ext: String,
    size_bytes: u64,
    mtime: f64,
    ctime: f64,
}

pub fn crawl_path<F>(
    root: &Path,
    drive_label: &str,
    options: &ScanOptions,
    mut progress_cb: Option<F>,
    cancel_flag: Option<&AtomicBool>,
) -> Result<(Vec<FileRecord>, Vec<String>)>
where
    F: FnMut(ScanProgress),
{
    let root_resolved = root.canonicalize()?;
    if !root_resolved.exists() {
        bail!("Path does not exist: {}", root_resolved.display());
    }
    if !root_resolved.is_dir() {
        bail!("Path is not a directory: {}", root_resolved.display());
    }

    let root_dev = std::fs::symlink_metadata(&root_resolved)?.dev();
    let globs = Arc::new(compile_globs(&options.extra_excludes));
    let skip_dev = options.skip_dev_hidden;
    let stay_on_fs = options.stay_on_filesystem;
    let root_arc = Arc::new(root_resolved.clone());
    let warnings: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let files_counter = AtomicU64::new(0);
    let bytes_counter = AtomicU64::new(0);
    let last_emit = Mutex::new(Instant::now());

    let mut raw_entries: Vec<RawEntry> = Vec::new();

    let walker = WalkDir::new(&root_resolved)
        .follow_links(false)
        .skip_hidden(false)
        .sort(true)
        .process_read_dir({
            let root_arc = Arc::clone(&root_arc);
            let globs = Arc::clone(&globs);
            let warnings = Arc::clone(&warnings);
            move |depth, _path, _state, children| {
                if depth.is_none() {
                    return;
                }
                children.retain(|res| match res {
                    Err(err) => {
                        if let Ok(mut w) = warnings.lock() {
                            w.push(format!("Skipped unreadable entry: {err}"));
                        }
                        false
                    }
                    Ok(entry) => {
                        let abs: PathBuf = entry.path();
                        if abs == *root_arc {
                            return true;
                        }
                        let ft = entry.file_type();
                        if ft.is_symlink() {
                            return false;
                        }
                        let name = entry.file_name().to_string_lossy();
                        let rel = abs
                            .strip_prefix(&*root_arc)
                            .map(|p| p.to_string_lossy().replace('\\', "/"))
                            .unwrap_or_else(|_| name.to_string());

                        if ft.is_dir() {
                            if should_skip_dir(&name, &rel, skip_dev, &globs) {
                                return false;
                            }
                            if stay_on_fs {
                                if let Ok(meta) = std::fs::symlink_metadata(&abs) {
                                    if meta.dev() != root_dev {
                                        return false;
                                    }
                                }
                            }
                            true
                        } else if ft.is_file() {
                            !should_skip_file(&name, &rel, skip_dev, &globs)
                        } else {
                            false
                        }
                    }
                });
            }
        });

    for entry_res in walker {
        if let Some(flag) = cancel_flag {
            if flag.load(Ordering::Relaxed) {
                break;
            }
        }
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                if let Ok(mut w) = warnings.lock() {
                    w.push(format!("Skipped entry: {err}"));
                }
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let abs = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&abs) else {
            continue;
        };
        let Ok(rel_p) = abs.strip_prefix(&root_resolved) else {
            continue;
        };
        let rel_posix = rel_p.to_string_lossy().replace('\\', "/");
        let parent_dir = rel_p
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let name = entry.file_name().to_string_lossy().to_string();
        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        let size_bytes = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let ctime = meta.ctime() as f64;

        let cnt = files_counter.fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = bytes_counter.fetch_add(size_bytes, Ordering::Relaxed) + size_bytes;

        if let Some(ref mut cb) = progress_cb {
            let emit = if cnt % 200 == 0 {
                true
            } else if let Ok(mut last) = last_emit.lock() {
                if last.elapsed().as_millis() >= 90 {
                    *last = Instant::now();
                    true
                } else {
                    false
                }
            } else {
                false
            };
            if emit {
                cb(ScanProgress {
                    files_scanned: cnt,
                    bytes_scanned: bytes,
                    current_dir: if parent_dir.is_empty() {
                        "/".to_string()
                    } else {
                        parent_dir.clone()
                    },
                });
            }
        }

        raw_entries.push(RawEntry {
            rel_path: rel_posix,
            parent_dir,
            name,
            ext,
            size_bytes,
            mtime,
            ctime,
        });
    }

    if let Some(ref mut cb) = progress_cb {
        cb(ScanProgress {
            files_scanned: files_counter.load(Ordering::Relaxed),
            bytes_scanned: bytes_counter.load(Ordering::Relaxed),
            current_dir: String::new(),
        });
    }

    if cancel_flag.is_some_and(|f| f.load(Ordering::Relaxed)) {
        let warns = warnings.lock().map(|w| w.clone()).unwrap_or_default();
        return Ok((Vec::new(), warns));
    }

    // Parallel media parsing via Rayon
    let drive_label_owned = drive_label.to_string();
    let records: Vec<FileRecord> = raw_entries
        .into_par_iter()
        .map(|raw| {
            let category = classify_category(&raw.ext).to_string();
            let media = parse_media(&raw.name, &raw.parent_dir, &category);
            FileRecord {
                id: None,
                drive_id: None,
                drive_label: drive_label_owned.clone(),
                rel_path: raw.rel_path,
                parent_dir: raw.parent_dir,
                name: raw.name,
                ext: raw.ext,
                category,
                size_bytes: raw.size_bytes,
                mtime: raw.mtime,
                ctime: raw.ctime,
                media,
                content_hash: None,
            }
        })
        .collect();

    let warns = warnings.lock().map(|w| w.clone()).unwrap_or_default();
    Ok((records, warns))
}
