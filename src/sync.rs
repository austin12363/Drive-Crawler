use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;

use crate::checker::check_path_against_catalog;
use crate::db::CatalogDB;
use crate::drives::list_mounted_drives;
use crate::media_parser::{classify_category, parse_media};
use crate::models::{FileRecord, FileStatus, ScanOptions, ScanProgress, SyncProgress, SyncReport};

/// Copy ONLY unique (non-duplicate) files from `src_dir` into `dest_dir`,
/// preserving relative folder paths and optionally auto-indexing into `catalog.db`.
#[allow(clippy::too_many_arguments)]
pub fn sync_unique_files<F>(
    db: &CatalogDB,
    src_dir: &Path,
    dest_dir: &Path,
    options: &ScanOptions,
    case_sensitive: bool,
    ignore_empty: bool,
    dry_run: bool,
    auto_index: bool,
    mut progress_cb: Option<F>,
    cancel_flag: Option<&AtomicBool>,
) -> Result<SyncReport>
where
    F: FnMut(SyncProgress),
{
    let src_resolved = src_dir.canonicalize()?;
    let dest_resolved = if dest_dir.exists() {
        dest_dir.canonicalize()?
    } else {
        if !dry_run {
            std::fs::create_dir_all(dest_dir)?;
        }
        dest_dir.to_path_buf()
    };

    let report = check_path_against_catalog(
        db,
        &src_resolved,
        None,
        options,
        case_sensitive,
        ignore_empty,
        true,
        None::<fn(ScanProgress)>,
        cancel_flag,
    )?;

    let mut to_copy = Vec::new();
    let mut skipped_dupes = 0usize;
    for row in &report.rows {
        if row.status == FileStatus::Unique {
            to_copy.push(row.file.clone());
        } else {
            skipped_dupes += 1;
        }
    }

    let total_to_copy = to_copy.len();
    let total_bytes_to_copy: u64 = to_copy.iter().map(|f| f.size_bytes).sum();
    let mut files_copied = 0usize;
    let mut bytes_copied = 0u64;
    let mut skipped_existing_dest = 0usize;
    let mut copied_paths: Vec<PathBuf> = Vec::new();
    let mut copied_rel_strings: Vec<String> = Vec::new();

    for f in &to_copy {
        if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Ok(SyncReport {
                src_path: src_resolved.to_string_lossy().to_string(),
                dest_path: dest_resolved.to_string_lossy().to_string(),
                files_copied,
                files_skipped_dupes: skipped_dupes,
                files_skipped_existing_dest: skipped_existing_dest,
                bytes_copied,
                auto_indexed_count: 0,
                dry_run,
                cancelled: true,
                copied_files: copied_rel_strings,
            });
        }

        let src_file = src_resolved.join(&f.rel_path);
        let dst_file = dest_resolved.join(&f.rel_path);

        if dst_file.exists() {
            skipped_existing_dest += 1;
            continue;
        }

        if let Some(ref mut cb) = progress_cb {
            cb(SyncProgress {
                files_copied,
                total_to_copy,
                bytes_copied,
                total_bytes_to_copy,
                current_file: f.rel_path.clone(),
            });
        }

        if !dry_run {
            if let Some(parent) = dst_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&src_file, &dst_file)?;
            copied_paths.push(dst_file);
        }

        files_copied += 1;
        bytes_copied += f.size_bytes;
        copied_rel_strings.push(f.rel_path.clone());
    }

    let mut auto_indexed_count = 0usize;
    if auto_index && !dry_run && !copied_paths.is_empty() {
        let mounted = list_mounted_drives();
        if let Some((drive_rec, drive_root)) = db.find_drive_containing_path(&dest_resolved, &mounted) {
            for p in &copied_paths {
                let Ok(abs) = p.canonicalize() else { continue };
                let Ok(rel) = abs.strip_prefix(&drive_root) else {
                    continue;
                };
                let rel_posix = rel.to_string_lossy().replace('\\', "/");
                let parent_dir = rel
                    .parent()
                    .map(|pr| pr.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                let Ok(meta) = std::fs::metadata(&abs) else {
                    continue;
                };
                let name = abs
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                let ext = abs
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                let cat = classify_category(&ext).to_string();
                let media = parse_media(&name, &parent_dir, &cat);
                let frec = FileRecord {
                    id: None,
                    drive_id: Some(drive_rec.id),
                    drive_label: drive_rec.label.clone(),
                    rel_path: rel_posix,
                    parent_dir,
                    name,
                    ext,
                    category: cat,
                    size_bytes: meta.len(),
                    mtime: meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0),
                    ctime: 0.0,
                    media,
                    content_hash: None,
                };
                if db.upsert_file_record(drive_rec.id, &frec).is_ok() {
                    auto_indexed_count += 1;
                }
            }
        }
    }

    if let Some(ref mut cb) = progress_cb {
        cb(SyncProgress {
            files_copied,
            total_to_copy,
            bytes_copied,
            total_bytes_to_copy,
            current_file: String::new(),
        });
    }

    Ok(SyncReport {
        src_path: src_resolved.to_string_lossy().to_string(),
        dest_path: dest_resolved.to_string_lossy().to_string(),
        files_copied,
        files_skipped_dupes: skipped_dupes,
        files_skipped_existing_dest: skipped_existing_dest,
        bytes_copied,
        auto_indexed_count,
        dry_run,
        cancelled: false,
        copied_files: copied_rel_strings,
    })
}
