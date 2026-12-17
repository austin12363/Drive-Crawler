use chrono::{DateTime, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};

pub fn format_size(size_bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut val = size_bytes as f64;
    for (idx, unit) in UNITS.iter().enumerate() {
        if val < 1024.0 || idx == UNITS.len() - 1 {
            if *unit == "B" {
                return format!("{} B", size_bytes);
            }
            return if val < 10.0 {
                format!("{val:.2} {unit}")
            } else {
                format!("{val:.1} {unit}")
            };
        }
        val /= 1024.0;
    }
    format!("{size_bytes} B")
}

pub fn format_timestamp_epoch(ts: f64) -> String {
    if ts <= 0.0 {
        return "—".to_string();
    }
    let secs = ts.trunc() as i64;
    Utc.timestamp_opt(secs, 0)
        .single()
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "—".to_string())
}

pub fn format_iso_timestamp(iso: &str) -> String {
    if iso.is_empty() {
        return "—".to_string();
    }
    DateTime::parse_from_rfc3339(iso)
        .map(|dt| dt.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| iso.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MountedDrive {
    pub device: String,
    pub label: String,
    pub uuid: String,
    pub mount_point: String,
    pub fs_type: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub removable: bool,
}

impl MountedDrive {
    pub fn display_name(&self) -> String {
        if !self.label.is_empty() {
            return self.label.clone();
        }
        if !self.mount_point.is_empty() && self.mount_point != "/" {
            if let Some(last) = self.mount_point.trim_end_matches('/').rsplit('/').next() {
                if !last.is_empty() {
                    return last.to_string();
                }
            }
        }
        if !self.device.is_empty() {
            self.device.clone()
        } else {
            "Drive".to_string()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriveRecord {
    pub id: i64,
    pub label: String,
    pub uuid: String,
    pub mount_point: String,
    pub fs_type: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub file_count: u64,
    pub total_file_bytes: u64,
    pub last_scanned_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderRecord {
    pub drive_id: i64,
    pub rel_path: String,
    pub parent_dir: String,
    pub name: String,
    pub direct_file_count: u64,
    pub total_file_count: u64,
    pub total_bytes: u64,
    pub dup_count: u64,
    pub exact_dup_count: u64,
    pub media_dup_count: u64,
    pub dup_bytes: u64,
}

impl FolderRecord {
    pub fn dup_percent(&self) -> f64 {
        if self.total_bytes > 0 {
            ((self.dup_bytes as f64 / self.total_bytes as f64) * 100.0).clamp(0.0, 100.0)
        } else if self.total_file_count > 0 {
            ((self.dup_count as f64 / self.total_file_count as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FolderSummary {
    pub total_files: u64,
    pub total_bytes: u64,
    pub dup_count: u64,
    pub exact_dup_count: u64,
    pub media_dup_count: u64,
    pub dup_bytes: u64,
}

impl FolderSummary {
    pub fn dup_percent(&self) -> f64 {
        if self.total_bytes > 0 {
            ((self.dup_bytes as f64 / self.total_bytes as f64) * 100.0).clamp(0.0, 100.0)
        } else if self.total_files > 0 {
            ((self.dup_count as f64 / self.total_files as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaInfo {
    pub media_type: String, // "tv" | "movie" | "other"
    pub media_key: Option<String>,
    pub media_title: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episode_end: Option<u32>,
    pub year: Option<u32>,
    pub resolution: Option<String>,
    pub codec: Option<String>,
    pub source: Option<String>,
}

impl MediaInfo {
    pub fn episode_code(&self) -> String {
        if self.media_type == "tv" {
            if let (Some(s), Some(e)) = (self.season, self.episode) {
                let base = format!("S{s:02}E{e:02}");
                if let Some(end) = self.episode_end {
                    if end > e {
                        return format!("{base}-E{end:02}");
                    }
                }
                return base;
            }
        } else if self.media_type == "movie" {
            if let Some(y) = self.year {
                return y.to_string();
            }
        }
        String::new()
    }

    pub fn quality_summary(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(ref r) = self.resolution {
            parts.push(r);
        }
        if let Some(ref c) = self.codec {
            parts.push(c);
        }
        if let Some(ref s) = self.source {
            parts.push(s);
        }
        parts.join(" · ")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRecord {
    pub id: Option<i64>,
    pub drive_id: Option<i64>,
    pub drive_label: String,
    pub rel_path: String,
    pub parent_dir: String,
    pub name: String,
    pub ext: String,
    pub category: String,
    pub size_bytes: u64,
    pub mtime: f64,
    pub ctime: f64,
    pub media: MediaInfo,
    pub content_hash: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchKind {
    Exact,
    Media,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileStatus {
    Dir,
    Exact,
    Media,
    Unique,
}

impl FileStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            FileStatus::Dir => "dir",
            FileStatus::Exact => "exact",
            FileStatus::Media => "media",
            FileStatus::Unique => "unique",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchEntry {
    pub match_kind: MatchKind,
    pub file: FileRecord,
    pub drive_is_mounted: bool,
    pub drive_mount_point: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileWithStatus {
    pub file: FileRecord,
    pub status: FileStatus,
    pub matched_drives: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateGroup {
    pub group_key: String,
    pub match_kind: MatchKind,
    pub title: String,
    pub files: Vec<FileRecord>,
}

impl DuplicateGroup {
    pub fn drive_labels(&self) -> Vec<String> {
        let mut out = Vec::new();
        for f in &self.files {
            if !out.contains(&f.drive_label) {
                out.push(f.drive_label.clone());
            }
        }
        out
    }

    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size_bytes).sum()
    }

    pub fn reclaimable_bytes(&self) -> u64 {
        if self.files.len() <= 1 {
            return 0;
        }
        let max_sz = self.files.iter().map(|f| f.size_bytes).max().unwrap_or(0);
        self.total_bytes().saturating_sub(max_sz)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    pub skip_dev_hidden: bool,
    pub stay_on_filesystem: bool,
    pub extra_excludes: Vec<String>,
}

impl ScanOptions {
    pub fn new(skip_dev_hidden: bool) -> Self {
        Self {
            skip_dev_hidden,
            stay_on_filesystem: true,
            extra_excludes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScanProgress {
    pub files_scanned: u64,
    pub bytes_scanned: u64,
    pub current_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRow {
    pub file: FileRecord,
    pub status: FileStatus,
    pub matches: Vec<MatchEntry>,
}

impl CheckRow {
    pub fn matched_drive_labels(&self) -> Vec<String> {
        let mut out = Vec::new();
        for m in &self.matches {
            if !out.contains(&m.file.drive_label) {
                out.push(m.file.drive_label.clone());
            }
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckReport {
    pub target_path: String,
    pub target_label: String,
    pub target_uuid: String,
    pub target_mount_point: String,
    pub target_fs_type: String,
    pub target_total_bytes: u64,
    pub target_free_bytes: u64,
    pub excluded_drive_id: Option<i64>,
    pub rows: Vec<CheckRow>,
    pub warnings: Vec<String>,
    pub duration_seconds: f64,
}

impl CheckReport {
    pub fn total_files(&self) -> usize {
        self.rows.len()
    }

    pub fn total_bytes(&self) -> u64 {
        self.rows.iter().map(|r| r.file.size_bytes).sum()
    }

    pub fn exact_count(&self) -> usize {
        self.rows.iter().filter(|r| r.status == FileStatus::Exact).count()
    }

    pub fn media_count(&self) -> usize {
        self.rows.iter().filter(|r| r.status == FileStatus::Media).count()
    }

    pub fn unique_count(&self) -> usize {
        self.rows.iter().filter(|r| r.status == FileStatus::Unique).count()
    }

    pub fn exact_bytes(&self) -> u64 {
        self.rows
            .iter()
            .filter(|r| r.status == FileStatus::Exact)
            .map(|r| r.file.size_bytes)
            .sum()
    }

    pub fn media_bytes(&self) -> u64 {
        self.rows
            .iter()
            .filter(|r| r.status == FileStatus::Media)
            .map(|r| r.file.size_bytes)
            .sum()
    }

    pub fn unique_bytes(&self) -> u64 {
        self.rows
            .iter()
            .filter(|r| r.status == FileStatus::Unique)
            .map(|r| r.file.size_bytes)
            .sum()
    }
}

#[derive(Debug, Clone)]
pub struct CleanupResult {
    pub mode: String,
    pub removed_paths: Vec<String>,
    pub destination_paths: Vec<String>,
    pub bytes_freed: u64,
}

// ------------------------------------------------------------------
// New Rust v3.0.0 Library, Analytics & Copy-Unique Sync Models
// ------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpisodeEntry {
    pub file: FileRecord,
    pub status: FileStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeasonSummary {
    pub season: u32,
    pub episode_count: usize,
    pub max_episode: u32,
    pub missing_episodes: Vec<u32>,
    pub total_bytes: u64,
    pub drives: Vec<String>,
    pub episodes: Vec<EpisodeEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeriesSummary {
    pub norm_title: String,
    pub display_title: String,
    pub total_episodes: usize,
    pub missing_count: usize,
    pub duplicate_episodes: usize,
    pub total_bytes: u64,
    pub drives: Vec<String>,
    pub seasons: Vec<SeasonSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovieSummary {
    pub media_key: String,
    pub title: String,
    pub year: Option<u32>,
    pub copy_count: usize,
    pub total_bytes: u64,
    pub best_quality: String,
    pub drives: Vec<String>,
    pub files: Vec<FileRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryBreakdown {
    pub category: String,
    pub file_count: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageStats {
    pub drive_count: usize,
    pub total_files: u64,
    pub total_bytes: u64,
    pub tv_episodes: u64,
    pub movies: u64,
    pub duplicate_groups: usize,
    pub reclaimable_bytes: u64,
    pub categories: Vec<CategoryBreakdown>,
}

#[derive(Debug, Clone)]
pub struct SyncProgress {
    pub files_copied: usize,
    pub total_to_copy: usize,
    pub bytes_copied: u64,
    pub total_bytes_to_copy: u64,
    pub current_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncReport {
    pub src_path: String,
    pub dest_path: String,
    pub files_copied: usize,
    pub files_skipped_dupes: usize,
    pub files_skipped_existing_dest: usize,
    pub bytes_copied: u64,
    pub auto_indexed_count: usize,
    pub dry_run: bool,
    pub cancelled: bool,
    pub copied_files: Vec<String>,
}

// ------------------------------------------------------------------
// Rclone Cloud Transfer Models
// ------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RcloneRemote {
    pub name: String,
    pub remote_type: String,
}

impl RcloneRemote {
    pub fn spec(&self) -> String {
        format!("{}:", self.name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteEntry {
    pub remote: String,
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub mtime: f64,
    pub is_dir: bool,
    pub mime_type: String,
    pub media: MediaInfo,
    pub status: FileStatus,
    pub matches: Vec<MatchEntry>,
    #[serde(default)]
    pub total_files: u64,
    #[serde(default)]
    pub dup_files: u64,
    #[serde(default)]
    pub exact_dup_files: u64,
    #[serde(default)]
    pub media_dup_files: u64,
    #[serde(default)]
    pub dup_bytes: u64,
    #[serde(default)]
    pub matched_drives_summary: Vec<String>,
}

impl RemoteEntry {
    pub fn dup_percent(&self) -> f64 {
        if self.size_bytes > 0 {
            ((self.dup_bytes as f64 / self.size_bytes as f64) * 100.0).clamp(0.0, 100.0)
        } else if self.total_files > 0 {
            ((self.dup_files as f64 / self.total_files as f64) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    }

    pub fn matched_drive_labels(&self) -> Vec<String> {
        if self.is_dir && !self.matched_drives_summary.is_empty() {
            return self.matched_drives_summary.clone();
        }
        let mut out = Vec::new();
        for m in &self.matches {
            if !out.contains(&m.file.drive_label) {
                out.push(m.file.drive_label.clone());
            }
        }
        out
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TransferProgress {
    pub bytes_done: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub eta_seconds: Option<i64>,
    pub percent: f64,
    pub current_file: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
    Skipped,
}

impl JobStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::Running => "running",
            JobStatus::Completed => "completed",
            JobStatus::Failed => "failed",
            JobStatus::Cancelled => "cancelled",
            JobStatus::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferJob {
    pub id: String,
    pub remote_spec: String,
    pub remote_path: String,
    pub is_dir: bool,
    pub local_dest: String,
    pub size_bytes: u64,
    pub status: JobStatus,
    pub progress: TransferProgress,
    pub error: String,
    pub matched_drives: Vec<String>,
    pub indexed_count: usize,
}
