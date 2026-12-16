use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{bail, Context, Result};
use chrono::DateTime;
use serde::Deserialize;

use crate::crawler::crawl_path;
use crate::db::CatalogDB;
use crate::drives::list_mounted_drives;
use crate::media_parser::{classify_category, parse_media};
use crate::models::{
    FileRecord, FileStatus, MatchEntry, MatchKind, MediaInfo, RcloneRemote, RemoteEntry,
    ScanOptions, ScanProgress, TransferJob, TransferProgress,
};

pub fn find_rclone_binary() -> Option<PathBuf> {
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        let cand = dir.join("rclone");
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

pub fn is_rclone_installed() -> bool {
    find_rclone_binary().is_some()
}

pub fn split_remote_spec(spec: &str) -> Result<(String, String)> {
    let Some((remote, subpath)) = spec.split_once(':') else {
        bail!("Expected rclone remote spec like 'remote:path', got: {spec}");
    };
    Ok((
        remote.trim().to_string(),
        subpath.trim_start_matches('/').to_string(),
    ))
}

pub fn build_remote_target(remote: &str, subpath: &str) -> String {
    let r = remote.trim_end_matches(':');
    let s = subpath.trim_matches('/');
    if s.is_empty() {
        format!("{r}:")
    } else {
        format!("{r}:{s}")
    }
}

pub fn parse_remotes_output(stdout: &str) -> Vec<RcloneRemote> {
    let mut remotes = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((name, rtype)) = line.split_once(':') {
            remotes.push(RcloneRemote {
                name: name.trim().to_string(),
                remote_type: {
                    let rt = rtype.trim();
                    if rt.is_empty() {
                        "remote".to_string()
                    } else {
                        rt.to_string()
                    }
                },
            });
        }
    }
    remotes.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    remotes
}

pub fn list_remotes() -> Result<Vec<RcloneRemote>> {
    let Some(exe) = find_rclone_binary() else {
        bail!("rclone is not installed. Install with: sudo dnf install rclone");
    };
    let out = Command::new(exe)
        .args(["listremotes", "--long"])
        .output()
        .context("Failed to execute rclone listremotes")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!(if err.is_empty() {
            "rclone listremotes failed".to_string()
        } else {
            err
        });
    }
    Ok(parse_remotes_output(&String::from_utf8_lossy(&out.stdout)))
}

#[derive(Debug, Deserialize)]
struct LsJsonItem {
    #[serde(rename = "Path")]
    path: Option<String>,
    #[serde(rename = "Name")]
    name: Option<String>,
    #[serde(rename = "Size")]
    size: Option<i64>,
    #[serde(rename = "ModTime")]
    mod_time: Option<String>,
    #[serde(rename = "IsDir")]
    is_dir: Option<bool>,
    #[serde(rename = "MimeType")]
    mime_type: Option<String>,
}

fn parse_modtime(raw: Option<&str>) -> f64 {
    raw.and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp() as f64)
        .unwrap_or(0.0)
}

pub fn parse_lsjson_entries(remote: &str, subpath: &str, json_str: &str) -> Result<Vec<RemoteEntry>> {
    let raw_text = if json_str.trim().is_empty() {
        "[]"
    } else {
        json_str
    };
    let items: Vec<LsJsonItem> =
        serde_json::from_str(raw_text).context("Invalid JSON from rclone lsjson")?;

    let clean_remote = remote.trim_end_matches(':');
    let base_sub = subpath.trim_matches('/');
    let mut entries = Vec::with_capacity(items.len());

    for item in items {
        let name = item.name.unwrap_or_default();
        let rel_item = item
            .path
            .as_deref()
            .unwrap_or(&name)
            .trim_start_matches('/')
            .to_string();
        let full_rel = if base_sub.is_empty() {
            rel_item
        } else {
            format!("{base_sub}/{rel_item}")
        };
        let is_dir = item.is_dir.unwrap_or(false);
        let size_bytes = item.size.unwrap_or(0).max(0) as u64;
        let mtime = parse_modtime(item.mod_time.as_deref());
        let mime_type = item.mime_type.unwrap_or_default();

        if is_dir {
            let dir_name = if name.is_empty() {
                Path::new(&full_rel)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&full_rel)
                    .to_string()
            } else {
                name
            };
            entries.push(RemoteEntry {
                remote: clean_remote.to_string(),
                path: full_rel,
                name: dir_name,
                size_bytes,
                mtime,
                is_dir: true,
                mime_type,
                media: MediaInfo::default(),
                status: FileStatus::Dir,
                matches: Vec::new(),
            });
            continue;
        }

        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        let category = classify_category(&ext);
        let parent_dir = Path::new(&full_rel)
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let media = parse_media(&name, &parent_dir, category);
        entries.push(RemoteEntry {
            remote: clean_remote.to_string(),
            path: full_rel,
            name,
            size_bytes,
            mtime,
            is_dir: false,
            mime_type,
            media,
            status: FileStatus::Unique,
            matches: Vec::new(),
        });
    }

    entries.sort_by(|a, b| {
        (!a.is_dir)
            .cmp(&(!b.is_dir))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

pub fn list_remote_path(
    remote: &str,
    subpath: &str,
    recursive: bool,
    files_only: bool,
) -> Result<Vec<RemoteEntry>> {
    let Some(exe) = find_rclone_binary() else {
        bail!("rclone is not installed. Install with: sudo dnf install rclone");
    };
    let target = build_remote_target(remote, subpath);
    let mut cmd = Command::new(exe);
    cmd.args(["lsjson", &target]);
    if recursive {
        cmd.arg("--recursive");
    }
    if files_only {
        cmd.arg("--files-only");
    }

    let out = cmd
        .output()
        .with_context(|| format!("Failed to list remote path {target}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!(if err.is_empty() {
            format!("rclone lsjson failed for {target}")
        } else {
            err
        });
    }
    parse_lsjson_entries(remote, subpath, &String::from_utf8_lossy(&out.stdout))
}

pub fn annotate_remote_entries(
    db: &CatalogDB,
    entries: &mut [RemoteEntry],
    case_sensitive: bool,
    ignore_empty: bool,
) {
    let mut candidates: Vec<FileRecord> = Vec::new();
    let mut indices: Vec<usize> = Vec::new();

    for (idx, e) in entries.iter().enumerate() {
        if e.is_dir {
            continue;
        }
        let ext = Path::new(&e.name)
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.to_ascii_lowercase())
            .unwrap_or_default();
        let parent_dir = Path::new(&e.path)
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        candidates.push(FileRecord {
            id: None,
            drive_id: None,
            drive_label: e.remote.clone(),
            rel_path: e.path.clone(),
            parent_dir,
            name: e.name.clone(),
            ext: ext.clone(),
            category: classify_category(&ext).to_string(),
            size_bytes: e.size_bytes,
            mtime: e.mtime,
            ctime: e.mtime,
            media: e.media.clone(),
            content_hash: None,
        });
        indices.push(idx);
    }

    if candidates.is_empty() {
        return;
    }

    let (exact_map, media_map) =
        db.lookup_matches_for_candidates(&candidates, None, case_sensitive, ignore_empty);

    for (entry_idx, cand) in indices.into_iter().zip(candidates.into_iter()) {
        let kname = if case_sensitive {
            cand.name.clone()
        } else {
            cand.name.to_lowercase()
        };
        let exact_hits = if !ignore_empty || cand.size_bytes > 0 {
            exact_map.get(&(kname, cand.size_bytes)).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        let media_hits = cand
            .media
            .media_key
            .as_ref()
            .and_then(|mk| media_map.get(mk))
            .cloned()
            .unwrap_or_default();

        let mut seen_ids = HashSet::new();
        let mut matches = Vec::new();
        for hit in &exact_hits {
            if let Some(id) = hit.id {
                if seen_ids.insert(id) {
                    matches.push(MatchEntry {
                        match_kind: MatchKind::Exact,
                        file: hit.clone(),
                        drive_is_mounted: false,
                        drive_mount_point: String::new(),
                    });
                }
            }
        }
        for hit in &media_hits {
            if let Some(id) = hit.id {
                if seen_ids.insert(id) {
                    matches.push(MatchEntry {
                        match_kind: MatchKind::Media,
                        file: hit.clone(),
                        drive_is_mounted: false,
                        drive_mount_point: String::new(),
                    });
                }
            }
        }

        let status = if !exact_hits.is_empty() {
            FileStatus::Exact
        } else if !media_hits.is_empty() {
            FileStatus::Media
        } else {
            FileStatus::Unique
        };

        entries[entry_idx].status = status;
        entries[entry_idx].matches = matches;
    }
}

pub fn check_remote_folder_dupes(
    db: &CatalogDB,
    remote: &str,
    subpath: &str,
    case_sensitive: bool,
    ignore_empty: bool,
) -> Result<Vec<RemoteEntry>> {
    let mut entries = list_remote_path(remote, subpath, true, true)?;
    annotate_remote_entries(db, &mut entries, case_sensitive, ignore_empty);
    Ok(entries)
}

#[derive(Debug, Deserialize)]
struct JsonLogLine {
    level: Option<String>,
    msg: Option<String>,
    stats: Option<JsonLogStats>,
}

#[derive(Debug, Deserialize)]
struct JsonLogStats {
    bytes: Option<u64>,
    #[serde(rename = "totalBytes")]
    total_bytes: Option<u64>,
    speed: Option<f64>,
    eta: Option<f64>,
    transferring: Option<Vec<JsonLogTransferring>>,
}

#[derive(Debug, Deserialize)]
struct JsonLogTransferring {
    name: Option<String>,
}

pub fn parse_rclone_json_log_line(line: &str) -> Option<TransferProgress> {
    let text = line.trim();
    if !text.starts_with('{') {
        return None;
    }
    let parsed: JsonLogLine = serde_json::from_str(text).ok()?;
    let stats = parsed.stats?;
    let bytes_done = stats.bytes.unwrap_or(0);
    let total_bytes = stats.total_bytes.unwrap_or(0);
    let speed_bps = stats.speed.unwrap_or(0.0);
    let eta_seconds = stats.eta.and_then(|e| {
        if e >= 0.0 {
            Some(e.round() as i64)
        } else {
            None
        }
    });
    let percent = if total_bytes > 0 {
        (bytes_done as f64 / total_bytes as f64 * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    let current_file = stats
        .transferring
        .and_then(|v| v.into_iter().next())
        .and_then(|t| t.name)
        .unwrap_or_default();

    Some(TransferProgress {
        bytes_done,
        total_bytes,
        speed_bps,
        eta_seconds,
        percent,
        current_file,
    })
}

pub fn run_rclone_transfer<F>(
    job: &mut TransferJob,
    transfers: u32,
    bwlimit: &str,
    exclude_rel_paths: Option<&[String]>,
    dry_run: bool,
    mut progress_cb: Option<F>,
    cancel_flag: Option<&AtomicBool>,
) -> Result<()>
where
    F: FnMut(&TransferJob),
{
    let Some(exe) = find_rclone_binary() else {
        bail!("rclone is not installed. Install with: sudo dnf install rclone");
    };
    let src = build_remote_target(&job.remote_spec, &job.remote_path);
    let dest_path = PathBuf::from(&job.local_dest);

    let mut excl_file: Option<PathBuf> = None;
    let mut cmd = Command::new(exe);

    if job.is_dir {
        std::fs::create_dir_all(&dest_path)?;
        cmd.args([
            "copy",
            &src,
            &dest_path.to_string_lossy(),
            "--transfers",
            &transfers.max(1).to_string(),
            "--stats",
            "500ms",
            "--stats-log-level",
            "NOTICE",
            "--use-json-log",
        ]);
        if let Some(rels) = exclude_rel_paths {
            if !rels.is_empty() {
                let tmp = std::env::temp_dir().join(format!("drivecrawl-excl-{}.txt", job.id));
                {
                    let mut f = std::fs::File::create(&tmp)?;
                    for rel in rels {
                        writeln!(f, "/{}", rel.trim_start_matches('/'))?;
                    }
                }
                cmd.args(["--exclude-from", &tmp.to_string_lossy()]);
                excl_file = Some(tmp);
            }
        }
    } else {
        if let Some(parent) = dest_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        cmd.args([
            "copyto",
            &src,
            &dest_path.to_string_lossy(),
            "--stats",
            "500ms",
            "--stats-log-level",
            "NOTICE",
            "--use-json-log",
        ]);
    }

    if !bwlimit.trim().is_empty() {
        cmd.args(["--bwlimit", bwlimit.trim()]);
    }
    if dry_run {
        cmd.arg("--dry-run");
    }

    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    job.status = crate::models::JobStatus::Running;
    if let Some(ref mut cb) = progress_cb {
        cb(job);
    }

    let mut child = cmd.spawn().context("Failed to spawn rclone")?;
    let mut last_err = String::new();

    if let Some(stderr) = child.stderr.take() {
        let reader = BufReader::new(stderr);
        for line_res in reader.lines() {
            if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
                let _ = child.kill();
                let _ = child.wait();
                job.status = crate::models::JobStatus::Cancelled;
                if let Some(ref mut cb) = progress_cb {
                    cb(job);
                }
                if let Some(tmp) = excl_file {
                    let _ = std::fs::remove_file(tmp);
                }
                return Ok(());
            }
            let Ok(line) = line_res else { break };
            if let Some(prog) = parse_rclone_json_log_line(&line) {
                job.progress = prog;
                if let Some(ref mut cb) = progress_cb {
                    cb(job);
                }
            } else if let Ok(obj) = serde_json::from_str::<JsonLogLine>(&line) {
                if obj.level.as_deref() == Some("error") {
                    if let Some(msg) = obj.msg {
                        last_err = msg;
                    }
                }
            } else if !line.trim().is_empty() {
                last_err = line.trim().to_string();
            }
        }
    }

    let status = child.wait()?;
    if let Some(tmp) = excl_file {
        let _ = std::fs::remove_file(tmp);
    }

    if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
        job.status = crate::models::JobStatus::Cancelled;
    } else if status.success() {
        job.status = crate::models::JobStatus::Completed;
        let total = if job.progress.total_bytes > 0 {
            job.progress.total_bytes
        } else {
            job.size_bytes
        };
        job.progress = TransferProgress {
            bytes_done: total,
            total_bytes: total,
            speed_bps: job.progress.speed_bps,
            eta_seconds: Some(0),
            percent: 100.0,
            current_file: String::new(),
        };
    } else {
        job.status = crate::models::JobStatus::Failed;
        job.error = if last_err.is_empty() {
            format!("rclone exited with status {status}")
        } else {
            last_err
        };
    }

    if let Some(ref mut cb) = progress_cb {
        cb(job);
    }
    Ok(())
}

pub fn index_downloaded_path(db: &CatalogDB, local_path: &Path) -> Result<usize> {
    if !local_path.exists() {
        return Ok(0);
    }
    let target = local_path.canonicalize()?;
    let mounted = list_mounted_drives();
    let Some((drive_rec, drive_root)) = db.find_drive_containing_path(&target, &mounted) else {
        return Ok(0);
    };

    if target.is_file() {
        let Ok(rel) = target.strip_prefix(&drive_root) else {
            return Ok(0);
        };
        let rel_posix = rel.to_string_lossy().replace('\\', "/");
        let parent_dir = rel
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let meta = std::fs::metadata(&target)?;
        let name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let ext = target
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        let cat = classify_category(&ext).to_string();
        let media = parse_media(&name, &parent_dir, &cat);
        db.upsert_file_record(
            drive_rec.id,
            &FileRecord {
                id: None,
                drive_id: Some(drive_rec.id),
                drive_label: drive_rec.label,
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
            },
        )?;
        return Ok(1);
    }

    if target.is_dir() {
        let (files, _) = crawl_path(
            &target,
            &drive_rec.label,
            &ScanOptions::new(false),
            None::<fn(ScanProgress)>,
            None,
        )?;
        let mut count = 0usize;
        for mut f in files {
            let abs = target.join(&f.rel_path);
            if let Ok(canon) = abs.canonicalize() {
                if let Ok(rel) = canon.strip_prefix(&drive_root) {
                    let rel_posix = rel.to_string_lossy().replace('\\', "/");
                    let parent_dir = rel
                        .parent()
                        .map(|p| p.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default();
                    f.rel_path = rel_posix;
                    f.parent_dir = parent_dir;
                    f.drive_id = Some(drive_rec.id);
                    if db.upsert_file_record(drive_rec.id, &f).is_ok() {
                        count += 1;
                    }
                }
            }
        }
        return Ok(count);
    }

    Ok(0)
}
