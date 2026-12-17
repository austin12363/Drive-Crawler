use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "DriveCrawl";
pub const APP_ID: &str = "io.github.drivecrawl";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const DEFAULT_EXCLUDED_DIRS: &[&str] = &[
    "$RECYCLE.BIN",
    "$Recycle.Bin",
    "System Volume Information",
    "lost+found",
    ".Spotlight-V100",
    ".fseventsd",
    ".Trashes",
];

pub const DEFAULT_EXCLUDED_DIR_PREFIXES: &[&str] = &[".Trash-"];

pub const DEFAULT_EXCLUDED_FILES: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini"];

pub const DEFAULT_EXCLUDED_FILE_PREFIXES: &[&str] = &["._"];

pub const DEV_EXCLUDED_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".cache",
    "target",
];

pub fn get_data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("DRIVECRAWL_DATA_DIR") {
        if !override_dir.trim().is_empty() {
            return PathBuf::from(override_dir);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.trim().is_empty() {
            return PathBuf::from(xdg).join("drivecrawl");
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("drivecrawl")
}

pub fn get_default_db_path() -> PathBuf {
    if let Ok(override_db) = std::env::var("DRIVECRAWL_DB") {
        if !override_db.trim().is_empty() {
            return PathBuf::from(override_db);
        }
    }
    get_data_dir().join("catalog.db")
}

pub fn get_default_quarantine_dir() -> PathBuf {
    get_data_dir().join("quarantine")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: String,
    pub case_sensitive: bool,
    pub ignore_empty_files: bool,
    pub include_within_drive: bool,
    pub skip_dev_hidden: bool,
    pub quarantine_dir: String,
    pub rclone_transfers: u32,
    pub rclone_bwlimit: String,
    pub rclone_skip_dupes: bool,
    pub rclone_auto_index: bool,
    pub rclone_skip_small_files: bool,
    pub rclone_min_size_mb: u32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: "adwaita-dark".to_string(),
            case_sensitive: false,
            ignore_empty_files: true,
            include_within_drive: false,
            skip_dev_hidden: false,
            quarantine_dir: String::new(),
            rclone_transfers: 4,
            rclone_bwlimit: String::new(),
            rclone_skip_dupes: true,
            rclone_auto_index: true,
            rclone_skip_small_files: false,
            rclone_min_size_mb: 5,
        }
    }
}

impl AppSettings {
    pub fn rclone_min_size_bytes(&self) -> u64 {
        if self.rclone_skip_small_files && self.rclone_min_size_mb > 0 {
            self.rclone_min_size_mb as u64 * 1024 * 1024
        } else {
            0
        }
    }
    pub fn resolved_quarantine_dir(&self) -> PathBuf {
        let trimmed = self.quarantine_dir.trim();
        if trimmed.is_empty() {
            get_default_quarantine_dir()
        } else if let Some(rest) = trimmed.strip_prefix("~/") {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(rest)
        } else {
            PathBuf::from(trimmed)
        }
    }
}
