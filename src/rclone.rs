use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use chrono::DateTime;
use serde::Deserialize;

use crate::crawler::crawl_path;
use crate::db::CatalogDB;
use crate::drives::list_mounted_drives;
use crate::media_parser::{classify_category, parse_media};
use crate::models::{
    FileRecord, FileStatus, FolderSummary, MatchEntry, MatchKind, MediaInfo, RcloneRemote,
    RemoteEntry, ScanOptions, ScanProgress, TransferJob, TransferProgress,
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

fn lsjson_item_to_entry(item: LsJsonItem, clean_remote: &str, base_sub: &str) -> RemoteEntry {
    let name = item.name.unwrap_or_default();
    let rel_item = item
        .path
        .as_deref()
        .unwrap_or(&name)
        .trim_start_matches('/')
        .to_string();
    let full_rel = if base_sub.is_empty() {
        rel_item
    } else if rel_item.is_empty() {
        base_sub.to_string()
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
        return RemoteEntry {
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
            total_files: 0,
            dup_files: 0,
            exact_dup_files: 0,
            media_dup_files: 0,
            dup_bytes: 0,
            matched_drives_summary: Vec::new(),
        };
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
    RemoteEntry {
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
        total_files: 0,
        dup_files: 0,
        exact_dup_files: 0,
        media_dup_files: 0,
        dup_bytes: 0,
        matched_drives_summary: Vec::new(),
    }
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
        entries.push(lsjson_item_to_entry(item, clean_remote, base_sub));
    }

    entries.sort_by(|a, b| {
        (!a.is_dir)
            .cmp(&(!b.is_dir))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

pub fn list_remote_path_streaming<F>(
    remote: &str,
    subpath: &str,
    recursive: bool,
    files_only: bool,
    mut progress_cb: Option<F>,
    cancel_flag: Option<&AtomicBool>,
) -> Result<Vec<RemoteEntry>>
where
    F: FnMut(usize, &str),
{
    let Some(exe) = find_rclone_binary() else {
        bail!("rclone is not installed. Install with: sudo dnf install rclone");
    };
    let target = build_remote_target(remote, subpath);
    let mut cmd = Command::new(exe);
    cmd.args(["lsjson", &target, "--no-mimetype"]);
    if recursive {
        cmd.args(["--recursive", "--fast-list"]);
    }
    if files_only {
        cmd.arg("--files-only");
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to spawn rclone lsjson for {target}"))?;

    let stderr_handle = child.stderr.take().map(|err| {
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = BufReader::new(err).read_to_string(&mut s);
            s
        })
    });

    let clean_remote = remote.trim_end_matches(':');
    let base_sub = subpath.trim_matches('/');
    let mut entries = Vec::new();
    let mut fallback_raw = String::new();
    let mut used_fallback = false;
    let mut last_emit = Instant::now();

    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line_res in reader.lines() {
            if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Ok(Vec::new());
            }
            let Ok(line) = line_res else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed == "[" || trimmed == "]" || trimmed == "," {
                continue;
            }
            if !used_fallback && trimmed.starts_with('{') {
                let obj_str = trimmed.trim_end_matches(',').trim();
                if let Ok(item) = serde_json::from_str::<LsJsonItem>(obj_str) {
                    let entry = lsjson_item_to_entry(item, clean_remote, base_sub);
                    let cnt = entries.len() + 1;
                    if let Some(ref mut cb) = progress_cb {
                        if cnt % 100 == 0 || last_emit.elapsed().as_millis() >= 100 {
                            last_emit = Instant::now();
                            cb(cnt, &entry.path);
                        }
                    }
                    entries.push(entry);
                    continue;
                }
            }
            used_fallback = true;
            if entries.is_empty() {
                fallback_raw.push_str(&line);
                fallback_raw.push('\n');
            }
        }
    }

    let status = child.wait()?;
    let err_txt = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
        return Ok(Vec::new());
    }
    if !status.success() {
        let msg = err_txt.trim().to_string();
        bail!(if msg.is_empty() {
            format!("rclone lsjson failed for {target}")
        } else {
            msg
        });
    }

    if used_fallback && !fallback_raw.trim().is_empty() && entries.is_empty() {
        entries = parse_lsjson_entries(remote, subpath, &fallback_raw)?;
    }

    entries.sort_by(|a, b| {
        (!a.is_dir)
            .cmp(&(!b.is_dir))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    if let Some(ref mut cb) = progress_cb {
        cb(entries.len(), "");
    }
    Ok(entries)
}

pub fn list_remote_path(
    remote: &str,
    subpath: &str,
    recursive: bool,
    files_only: bool,
) -> Result<Vec<RemoteEntry>> {
    list_remote_path_streaming(
        remote,
        subpath,
        recursive,
        files_only,
        None::<fn(usize, &str)>,
        None,
    )
}

#[derive(Debug, Clone)]
pub struct RemoteTree {
    pub remote: String,
    pub scanned_at: String,
    pub raw_entries: Vec<RemoteEntry>,
    pub files: Vec<RemoteEntry>,
    pub children_by_dir: HashMap<String, Vec<RemoteEntry>>,
    pub folder_summaries: HashMap<String, FolderSummary>,
}

impl RemoteTree {
    pub fn children(&self, dir: &str) -> &[RemoteEntry] {
        self.children_by_dir
            .get(dir.trim_matches('/'))
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn summary(&self, dir: &str) -> FolderSummary {
        self.folder_summaries
            .get(dir.trim_matches('/'))
            .cloned()
            .unwrap_or_default()
    }

    pub fn files_under(&self, prefix: &str) -> Vec<RemoteEntry> {
        let clean = prefix.trim_matches('/');
        if clean.is_empty() {
            return self.files.clone();
        }
        let slash_prefix = format!("{clean}/");
        self.files
            .iter()
            .filter(|f| f.path.starts_with(&slash_prefix))
            .cloned()
            .collect()
    }

    pub fn reannotate(
        &self,
        db: &CatalogDB,
        case_sensitive: bool,
        ignore_empty: bool,
    ) -> RemoteTree {
        build_remote_tree(
            &self.remote,
            self.scanned_at.clone(),
            self.raw_entries.clone(),
            db,
            case_sensitive,
            ignore_empty,
        )
    }
}

fn remote_ancestors(rel_dir: &str) -> Vec<String> {
    let trimmed = rel_dir.trim_matches('/');
    if trimmed.is_empty() {
        return vec![String::new()];
    }
    let mut out = vec![String::new()];
    let mut cur = String::new();
    for part in trimmed.split('/').filter(|p| !p.is_empty()) {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(part);
        out.push(cur.clone());
    }
    out
}

pub fn build_remote_tree(
    remote: &str,
    scanned_at: String,
    raw_entries: Vec<RemoteEntry>,
    db: &CatalogDB,
    case_sensitive: bool,
    ignore_empty: bool,
) -> RemoteTree {
    let clean_remote = remote.trim_end_matches(':').to_string();
    let mut raw_stripped = Vec::with_capacity(raw_entries.len());
    let mut files = Vec::new();
    let mut all_dirs: HashSet<String> = HashSet::new();
    all_dirs.insert(String::new());
    let mut dir_mtimes: HashMap<String, f64> = HashMap::new();

    for mut entry in raw_entries {
        entry.matches.clear();
        entry.matched_drives_summary.clear();
        let norm_path = entry.path.trim_matches('/').to_string();
        entry.path = norm_path.clone();

        if entry.is_dir {
            if !norm_path.is_empty() {
                dir_mtimes.insert(norm_path.clone(), entry.mtime);
                for anc in remote_ancestors(&norm_path) {
                    all_dirs.insert(anc);
                }
            }
            raw_stripped.push(entry);
        } else {
            let parent = norm_path
                .rsplit_once('/')
                .map(|(p, _)| p)
                .unwrap_or("");
            for anc in remote_ancestors(parent) {
                all_dirs.insert(anc);
            }
            raw_stripped.push(entry.clone());
            files.push(entry);
        }
    }

    annotate_remote_entries(db, &mut files, case_sensitive, ignore_empty);

    let mut folder_summaries: HashMap<String, FolderSummary> = HashMap::new();
    let mut folder_drives: HashMap<String, BTreeSet<String>> = HashMap::new();
    for d in &all_dirs {
        folder_summaries.insert(d.clone(), FolderSummary::default());
    }

    for f in &files {
        let parent = f
            .path
            .rsplit_once('/')
            .map(|(p, _)| p)
            .unwrap_or("");
        let is_dup = matches!(f.status, FileStatus::Exact | FileStatus::Media);
        let matched = if is_dup {
            f.matched_drive_labels()
        } else {
            Vec::new()
        };

        for anc in remote_ancestors(parent) {
            let sum = folder_summaries.entry(anc.clone()).or_default();
            sum.total_files += 1;
            sum.total_bytes += f.size_bytes;
            if is_dup {
                sum.dup_count += 1;
                sum.dup_bytes += f.size_bytes;
                if f.status == FileStatus::Exact {
                    sum.exact_dup_count += 1;
                } else {
                    sum.media_dup_count += 1;
                }
                if !matched.is_empty() {
                    let drv_set = folder_drives.entry(anc).or_default();
                    for dl in &matched {
                        drv_set.insert(dl.clone());
                    }
                }
            }
        }
    }

    let mut children_by_dir: HashMap<String, Vec<RemoteEntry>> = HashMap::new();
    for dir_path in &all_dirs {
        if dir_path.is_empty() {
            continue;
        }
        let (parent_dir, dir_name) = dir_path
            .rsplit_once('/')
            .map(|(p, n)| (p.to_string(), n.to_string()))
            .unwrap_or_else(|| (String::new(), dir_path.clone()));
        let sum = folder_summaries.get(dir_path).cloned().unwrap_or_default();
        let drives: Vec<String> = folder_drives
            .remove(dir_path)
            .map(|s| s.into_iter().collect())
            .unwrap_or_default();
        let dir_entry = RemoteEntry {
            remote: clean_remote.clone(),
            path: dir_path.clone(),
            name: dir_name,
            size_bytes: sum.total_bytes,
            mtime: dir_mtimes.get(dir_path).copied().unwrap_or(0.0),
            is_dir: true,
            mime_type: String::new(),
            media: MediaInfo::default(),
            status: FileStatus::Dir,
            matches: Vec::new(),
            total_files: sum.total_files,
            dup_files: sum.dup_count,
            exact_dup_files: sum.exact_dup_count,
            media_dup_files: sum.media_dup_count,
            dup_bytes: sum.dup_bytes,
            matched_drives_summary: drives,
        };
        children_by_dir
            .entry(parent_dir)
            .or_default()
            .push(dir_entry);
    }

    for f in &files {
        let parent_dir = f
            .path
            .rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default();
        children_by_dir
            .entry(parent_dir)
            .or_default()
            .push(f.clone());
    }

    for list in children_by_dir.values_mut() {
        list.sort_by(|a, b| {
            (!a.is_dir)
                .cmp(&(!b.is_dir))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }

    RemoteTree {
        remote: clean_remote,
        scanned_at,
        raw_entries: raw_stripped,
        files,
        children_by_dir,
        folder_summaries,
    }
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
    min_size_bytes: u64,
    dry_run: bool,
    mut progress_cb: Option<F>,
    cancel_flag: Option<&AtomicBool>,
) -> Result<()>
where
    F: FnMut(&TransferJob),
{
    if min_size_bytes > 0 && !job.is_dir && job.size_bytes > 0 && job.size_bytes < min_size_bytes {
        job.status = crate::models::JobStatus::Skipped;
        job.error = format!(
            "Skipped: smaller than {}",
            crate::models::format_size(min_size_bytes)
        );
        if let Some(ref mut cb) = progress_cb {
            cb(job);
        }
        return Ok(());
    }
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
        if min_size_bytes > 0 {
            cmd.args(["--min-size", &format!("{min_size_bytes}B")]);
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
