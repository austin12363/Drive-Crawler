use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::config::{get_default_db_path, AppSettings};
use crate::media_parser::normalize_title;
use crate::models::{
    CategoryBreakdown, DriveRecord, DuplicateGroup, EpisodeEntry, FileRecord, FileStatus,
    FileWithStatus, FolderRecord, FolderSummary, MatchEntry, MatchKind, MediaInfo, MountedDrive,
    MovieSummary, RemoteEntry, SeasonSummary, SeriesSummary, StorageStats,
};

const SCHEMA_VERSION: &str = "3";

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS remote_cache (
    remote TEXT PRIMARY KEY,
    scanned_at TEXT NOT NULL,
    entries_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS drives (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    label TEXT NOT NULL UNIQUE,
    uuid TEXT NOT NULL DEFAULT '',
    mount_point TEXT NOT NULL DEFAULT '',
    fs_type TEXT NOT NULL DEFAULT '',
    total_bytes INTEGER NOT NULL DEFAULT 0,
    free_bytes INTEGER NOT NULL DEFAULT 0,
    file_count INTEGER NOT NULL DEFAULT 0,
    total_file_bytes INTEGER NOT NULL DEFAULT 0,
    last_scanned_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    drive_id INTEGER NOT NULL REFERENCES drives(id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL,
    parent_dir TEXT NOT NULL,
    name TEXT NOT NULL,
    name_lower TEXT NOT NULL,
    ext TEXT NOT NULL DEFAULT '',
    category TEXT NOT NULL DEFAULT 'other',
    size_bytes INTEGER NOT NULL,
    mtime REAL NOT NULL DEFAULT 0,
    ctime REAL NOT NULL DEFAULT 0,
    media_type TEXT NOT NULL DEFAULT 'other',
    media_key TEXT,
    media_title TEXT,
    season INTEGER,
    episode INTEGER,
    episode_end INTEGER,
    year INTEGER,
    resolution TEXT,
    codec TEXT,
    source TEXT,
    blake2b TEXT
);

CREATE TABLE IF NOT EXISTS folders (
    drive_id INTEGER NOT NULL REFERENCES drives(id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL,
    parent_dir TEXT NOT NULL,
    name TEXT NOT NULL,
    direct_file_count INTEGER NOT NULL DEFAULT 0,
    total_file_count INTEGER NOT NULL DEFAULT 0,
    total_bytes INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (drive_id, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_files_exact_ci ON files(name_lower, size_bytes);
CREATE INDEX IF NOT EXISTS idx_files_exact_cs ON files(name, size_bytes);
CREATE INDEX IF NOT EXISTS idx_files_media_key ON files(media_key) WHERE media_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_files_drive_parent ON files(drive_id, parent_dir);
CREATE INDEX IF NOT EXISTS idx_files_drive_cat ON files(drive_id, category);
CREATE INDEX IF NOT EXISTS idx_files_drive_name ON files(drive_id, name_lower);
CREATE INDEX IF NOT EXISTS idx_folders_parent ON folders(drive_id, parent_dir);

CREATE VIRTUAL TABLE IF NOT EXISTS files_fts USING fts5(
    name,
    rel_path,
    media_title,
    content='files',
    content_rowid='id',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS files_ai AFTER INSERT ON files BEGIN
    INSERT INTO files_fts(rowid, name, rel_path, media_title)
    VALUES (new.id, new.name, new.rel_path, COALESCE(new.media_title, ''));
END;

CREATE TRIGGER IF NOT EXISTS files_ad AFTER DELETE ON files BEGIN
    INSERT INTO files_fts(files_fts, rowid, name, rel_path, media_title)
    VALUES ('delete', old.id, old.name, old.rel_path, COALESCE(old.media_title, ''));
END;

CREATE TRIGGER IF NOT EXISTS files_au AFTER UPDATE ON files BEGIN
    INSERT INTO files_fts(files_fts, rowid, name, rel_path, media_title)
    VALUES ('delete', old.id, old.name, old.rel_path, COALESCE(old.media_title, ''));
    INSERT INTO files_fts(rowid, name, rel_path, media_title)
    VALUES (new.id, new.name, new.rel_path, COALESCE(new.media_title, ''));
END;
"#;

fn row_to_file(row: &Row<'_>) -> rusqlite::Result<FileRecord> {
    Ok(FileRecord {
        id: Some(row.get::<_, i64>("id")?),
        drive_id: Some(row.get::<_, i64>("drive_id")?),
        drive_label: row.get::<_, String>("drive_label")?,
        rel_path: row.get::<_, String>("rel_path")?,
        parent_dir: row.get::<_, String>("parent_dir")?,
        name: row.get::<_, String>("name")?,
        ext: row.get::<_, String>("ext")?,
        category: row.get::<_, String>("category")?,
        size_bytes: row.get::<_, i64>("size_bytes")?.max(0) as u64,
        mtime: row.get::<_, f64>("mtime")?,
        ctime: row.get::<_, f64>("ctime")?,
        media: MediaInfo {
            media_type: row
                .get::<_, Option<String>>("media_type")?
                .unwrap_or_else(|| "other".to_string()),
            media_key: row.get("media_key")?,
            media_title: row.get("media_title")?,
            season: row.get::<_, Option<i64>>("season")?.map(|v| v as u32),
            episode: row.get::<_, Option<i64>>("episode")?.map(|v| v as u32),
            episode_end: row.get::<_, Option<i64>>("episode_end")?.map(|v| v as u32),
            year: row.get::<_, Option<i64>>("year")?.map(|v| v as u32),
            resolution: row.get("resolution")?,
            codec: row.get("codec")?,
            source: row.get("source")?,
        },
        content_hash: row.get("blake2b")?,
    })
}

fn row_to_drive(row: &Row<'_>) -> rusqlite::Result<DriveRecord> {
    Ok(DriveRecord {
        id: row.get("id")?,
        label: row.get("label")?,
        uuid: row.get::<_, Option<String>>("uuid")?.unwrap_or_default(),
        mount_point: row.get::<_, Option<String>>("mount_point")?.unwrap_or_default(),
        fs_type: row.get::<_, Option<String>>("fs_type")?.unwrap_or_default(),
        total_bytes: row.get::<_, i64>("total_bytes")?.max(0) as u64,
        free_bytes: row.get::<_, i64>("free_bytes")?.max(0) as u64,
        file_count: row.get::<_, i64>("file_count")?.max(0) as u64,
        total_file_bytes: row.get::<_, i64>("total_file_bytes")?.max(0) as u64,
        last_scanned_at: row.get("last_scanned_at")?,
    })
}

fn ancestor_dirs(rel_parent_dir: &str) -> Vec<String> {
    if rel_parent_dir.is_empty() {
        return vec![String::new()];
    }
    let mut ancestors = vec![String::new()];
    let mut cur = String::new();
    for part in rel_parent_dir.split('/').filter(|p| !p.is_empty()) {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(part);
        ancestors.push(cur.clone());
    }
    ancestors
}

fn fts_query_string(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| t.len() >= 2)
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct FolderDupStats {
    dup_count: u64,
    exact_dup_count: u64,
    media_dup_count: u64,
    dup_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DupIndexKey {
    version: u64,
    case_sensitive: bool,
    ignore_empty: bool,
    include_within_drive: bool,
}

struct CatalogDupIndex {
    key: DupIndexKey,
    file_status: HashMap<i64, (FileStatus, Vec<String>)>,
    folder_stats: HashMap<(i64, String), FolderDupStats>,
}

struct ScanRow {
    id: i64,
    drive_id: i64,
    parent_dir: String,
    name: String,
    name_lower: String,
    size_bytes: u64,
    media_key: Option<String>,
}

#[derive(Clone)]
pub struct CatalogDB {
    pub db_path: PathBuf,
    conn: Arc<Mutex<Connection>>,
    catalog_version: Arc<AtomicU64>,
    dup_cache: Arc<Mutex<Option<Arc<CatalogDupIndex>>>>,
}

impl CatalogDB {
    pub fn open(db_path: Option<&Path>) -> Result<Self> {
        let path = db_path
            .map(PathBuf::from)
            .unwrap_or_else(get_default_db_path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             PRAGMA synchronous=NORMAL;
             PRAGMA cache_size=-64000;
             PRAGMA temp_store=MEMORY;
             PRAGMA mmap_size=268435456;",
        )?;
        conn.execute_batch(SCHEMA_SQL)?;
        conn.execute(
            "INSERT OR IGNORE INTO meta(key, value) VALUES('schema_version', ?1)",
            params![SCHEMA_VERSION],
        )?;
        Ok(Self {
            db_path: path,
            conn: Arc::new(Mutex::new(conn)),
            catalog_version: Arc::new(AtomicU64::new(1)),
            dup_cache: Arc::new(Mutex::new(None)),
        })
    }

    fn invalidate_dup_cache(&self) {
        self.catalog_version.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = self.dup_cache.lock() {
            *guard = None;
        }
    }

    pub fn get_settings(&self) -> AppSettings {
        let conn = self.conn.lock().unwrap();
        let mut map: HashMap<String, String> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT key, value FROM settings") {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for (k, v) in rows.flatten() {
                    map.insert(k, v);
                }
            }
        }
        let get_bool = |k: &str, default: bool| -> bool {
            map.get(k)
                .map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
                .unwrap_or(default)
        };
        let get_u32 = |k: &str, default: u32| -> u32 {
            map.get(k)
                .and_then(|v| v.parse::<u32>().ok())
                .map(|v| v.max(1))
                .unwrap_or(default)
        };
        AppSettings {
            theme: map
                .get("theme")
                .cloned()
                .unwrap_or_else(|| "adwaita-dark".to_string()),
            case_sensitive: get_bool("case_sensitive", false),
            ignore_empty_files: get_bool("ignore_empty_files", true),
            include_within_drive: get_bool("include_within_drive", false),
            skip_dev_hidden: get_bool("skip_dev_hidden", false),
            quarantine_dir: map.get("quarantine_dir").cloned().unwrap_or_default(),
            rclone_transfers: get_u32("rclone_transfers", 4),
            rclone_bwlimit: map.get("rclone_bwlimit").cloned().unwrap_or_default(),
            rclone_skip_dupes: get_bool("rclone_skip_dupes", true),
            rclone_auto_index: get_bool("rclone_auto_index", true),
            rclone_skip_small_files: get_bool("rclone_skip_small_files", false),
            rclone_min_size_mb: get_u32("rclone_min_size_mb", 5),
        }
    }

    pub fn save_settings(&self, s: &AppSettings) -> Result<()> {
        let pairs = [
            ("theme", s.theme.as_str()),
            ("case_sensitive", if s.case_sensitive { "1" } else { "0" }),
            ("ignore_empty_files", if s.ignore_empty_files { "1" } else { "0" }),
            ("include_within_drive", if s.include_within_drive { "1" } else { "0" }),
            ("skip_dev_hidden", if s.skip_dev_hidden { "1" } else { "0" }),
            ("quarantine_dir", s.quarantine_dir.as_str()),
            ("rclone_bwlimit", s.rclone_bwlimit.trim()),
            ("rclone_skip_dupes", if s.rclone_skip_dupes { "1" } else { "0" }),
            ("rclone_auto_index", if s.rclone_auto_index { "1" } else { "0" }),
            (
                "rclone_skip_small_files",
                if s.rclone_skip_small_files { "1" } else { "0" },
            ),
        ];
        let xfers_str = s.rclone_transfers.max(1).to_string();
        let min_mb_str = s.rclone_min_size_mb.max(1).to_string();

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO settings(key, value) VALUES(?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?;
            for (k, v) in pairs {
                stmt.execute(params![k, v])?;
            }
            stmt.execute(params!["rclone_transfers", xfers_str])?;
            stmt.execute(params!["rclone_min_size_mb", min_mb_str])?;
        }
        tx.commit()?;
        self.invalidate_dup_cache();
        Ok(())
    }

    pub fn save_remote_cache(
        &self,
        remote: &str,
        scanned_at: &str,
        entries: &[RemoteEntry],
    ) -> Result<()> {
        let stripped: Vec<RemoteEntry> = entries
            .iter()
            .map(|e| {
                let mut c = e.clone();
                c.matches.clear();
                c.matched_drives_summary.clear();
                c
            })
            .collect();
        let json = serde_json::to_string(&stripped)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO remote_cache(remote, scanned_at, entries_json) VALUES(?1, ?2, ?3)
             ON CONFLICT(remote) DO UPDATE SET scanned_at = excluded.scanned_at, entries_json = excluded.entries_json",
            params![remote, scanned_at, json],
        )?;
        Ok(())
    }

    pub fn load_remote_cache(&self, remote: &str) -> Option<(String, Vec<RemoteEntry>)> {
        let (scanned_at, json): (String, String) = {
            let conn = self.conn.lock().unwrap();
            conn.query_row(
                "SELECT scanned_at, entries_json FROM remote_cache WHERE remote = ?1",
                params![remote],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()?
        };
        let entries: Vec<RemoteEntry> = serde_json::from_str(&json).ok()?;
        Some((scanned_at, entries))
    }

    // ------------------------------------------------------------------
    // Drives
    // ------------------------------------------------------------------

    pub fn list_drives(&self) -> Vec<DriveRecord> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = match conn.prepare("SELECT * FROM drives ORDER BY LOWER(label) ASC, id ASC")
        {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let Ok(rows) = stmt.query_map([], row_to_drive) else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    pub fn get_drive_by_id(&self, drive_id: i64) -> Option<DriveRecord> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT * FROM drives WHERE id = ?1", params![drive_id], row_to_drive)
            .optional()
            .ok()
            .flatten()
    }

    pub fn get_drive_by_label(&self, label: &str) -> Option<DriveRecord> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT * FROM drives WHERE LOWER(label) = LOWER(?1)",
            params![label],
            row_to_drive,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn find_drive_for_target(
        &self,
        uuid: &str,
        mount_point: &str,
        target_path: &str,
        label: &str,
    ) -> Option<DriveRecord> {
        let is_root_mount = !target_path.is_empty()
            && !mount_point.is_empty()
            && target_path.trim_end_matches('/') == mount_point.trim_end_matches('/');

        let conn = self.conn.lock().unwrap();
        if !target_path.is_empty() {
            if let Ok(Some(d)) = conn
                .query_row(
                    "SELECT * FROM drives WHERE mount_point = ?1",
                    params![target_path],
                    row_to_drive,
                )
                .optional()
            {
                return Some(d);
            }
        }
        if !uuid.is_empty() && is_root_mount {
            if let Ok(Some(d)) = conn
                .query_row(
                    "SELECT * FROM drives WHERE uuid = ?1 AND uuid != ''",
                    params![uuid],
                    row_to_drive,
                )
                .optional()
            {
                return Some(d);
            }
        }
        if is_root_mount && !mount_point.is_empty() {
            if let Ok(Some(d)) = conn
                .query_row(
                    "SELECT * FROM drives WHERE mount_point = ?1",
                    params![mount_point],
                    row_to_drive,
                )
                .optional()
            {
                return Some(d);
            }
        }
        if !label.is_empty() && target_path.is_empty() {
            if let Ok(Some(d)) = conn
                .query_row(
                    "SELECT * FROM drives WHERE LOWER(label) = LOWER(?1)",
                    params![label],
                    row_to_drive,
                )
                .optional()
            {
                return Some(d);
            }
        }
        None
    }

    pub fn find_drive_containing_path(
        &self,
        local_path: &Path,
        mounted_drives: &[MountedDrive],
    ) -> Option<(DriveRecord, PathBuf)> {
        let resolved = local_path
            .canonicalize()
            .unwrap_or_else(|_| local_path.to_path_buf());
        let mut mounted_by_uuid: HashMap<&str, PathBuf> = HashMap::new();
        for m in mounted_drives {
            if !m.uuid.is_empty() {
                mounted_by_uuid.insert(
                    m.uuid.as_str(),
                    Path::new(&m.mount_point)
                        .canonicalize()
                        .unwrap_or_else(|_| PathBuf::from(&m.mount_point)),
                );
            }
        }

        let mut best_drive: Option<DriveRecord> = None;
        let mut best_root: Option<PathBuf> = None;
        let mut best_len: isize = -1;

        for d in self.list_drives() {
            let mut candidates: Vec<PathBuf> = Vec::new();
            if !d.uuid.is_empty() {
                if let Some(mp) = mounted_by_uuid.get(d.uuid.as_str()) {
                    candidates.push(mp.clone());
                }
            }
            if !d.mount_point.is_empty() {
                candidates.push(
                    Path::new(&d.mount_point)
                        .canonicalize()
                        .unwrap_or_else(|_| PathBuf::from(&d.mount_point)),
                );
            }
            for root in candidates {
                if resolved.starts_with(&root) {
                    let rlen = root.to_string_lossy().len() as isize;
                    if rlen > best_len {
                        best_len = rlen;
                        best_drive = Some(d.clone());
                        best_root = Some(root);
                    }
                }
            }
        }

        match (best_drive, best_root) {
            (Some(d), Some(r)) => Some((d, r)),
            _ => None,
        }
    }

    pub fn remove_drive(&self, drive_id: i64) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // Delete files explicitly first so files_ad trigger updates FTS5 cleanly
        tx.execute("DELETE FROM files WHERE drive_id = ?1", params![drive_id])?;
        let deleted = tx.execute("DELETE FROM drives WHERE id = ?1", params![drive_id])?;
        tx.commit()?;
        if deleted > 0 {
            self.invalidate_dup_cache();
        }
        Ok(deleted > 0)
    }

    pub fn save_scan(
        &self,
        label: &str,
        mount_point: &str,
        uuid: &str,
        fs_type: &str,
        total_bytes: u64,
        free_bytes: u64,
        files: &[FileRecord],
        match_by_uuid: bool,
    ) -> Result<DriveRecord> {
        let now_iso = Utc::now().to_rfc3339();
        let total_file_bytes: u64 = files.iter().map(|f| f.size_bytes).sum();
        let file_count = files.len() as i64;

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let mut existing_id: Option<i64> = None;
        if match_by_uuid && !uuid.is_empty() {
            existing_id = tx
                .query_row(
                    "SELECT id FROM drives WHERE uuid = ?1 AND uuid != ''",
                    params![uuid],
                    |r| r.get(0),
                )
                .optional()?;
        }
        if existing_id.is_none() {
            existing_id = tx
                .query_row(
                    "SELECT id FROM drives WHERE LOWER(label) = LOWER(?1)",
                    params![label],
                    |r| r.get(0),
                )
                .optional()?;
        }

        let mut preserved_hashes: HashMap<(String, u64, i64), String> = HashMap::new();
        let drive_id: i64 = if let Some(did) = existing_id {
            {
                let mut hstmt = tx.prepare(
                    "SELECT rel_path, size_bytes, mtime, blake2b FROM files WHERE drive_id = ?1 AND blake2b IS NOT NULL",
                )?;
                let hrows = hstmt.query_map(params![did], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?.max(0) as u64,
                        (r.get::<_, f64>(2)? * 1000.0).round() as i64,
                        r.get::<_, String>(3)?,
                    ))
                })?;
                for (rp, sz, mt_ms, hash) in hrows.flatten() {
                    preserved_hashes.insert((rp, sz, mt_ms), hash);
                }
            }
            tx.execute(
                "UPDATE drives
                 SET label = ?1, uuid = ?2, mount_point = ?3, fs_type = ?4,
                     total_bytes = ?5, free_bytes = ?6, file_count = ?7,
                     total_file_bytes = ?8, last_scanned_at = ?9
                 WHERE id = ?10",
                params![
                    label,
                    uuid,
                    mount_point,
                    fs_type,
                    total_bytes as i64,
                    free_bytes as i64,
                    file_count,
                    total_file_bytes as i64,
                    now_iso,
                    did
                ],
            )?;
            tx.execute("DELETE FROM files WHERE drive_id = ?1", params![did])?;
            tx.execute("DELETE FROM folders WHERE drive_id = ?1", params![did])?;
            did
        } else {
            tx.execute(
                "INSERT INTO drives(
                    label, uuid, mount_point, fs_type, total_bytes, free_bytes,
                    file_count, total_file_bytes, last_scanned_at
                ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    label,
                    uuid,
                    mount_point,
                    fs_type,
                    total_bytes as i64,
                    free_bytes as i64,
                    file_count,
                    total_file_bytes as i64,
                    now_iso
                ],
            )?;
            tx.last_insert_rowid()
        };

        let mut direct_counts: HashMap<String, u64> = HashMap::new();
        let mut total_counts: HashMap<String, u64> = HashMap::new();
        let mut total_dir_bytes: HashMap<String, u64> = HashMap::new();
        let mut all_dirs: HashSet<String> = HashSet::new();
        all_dirs.insert(String::new());

        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO files(
                    drive_id, rel_path, parent_dir, name, name_lower, ext, category,
                    size_bytes, mtime, ctime, media_type, media_key, media_title,
                    season, episode, episode_end, year, resolution, codec, source, blake2b
                ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            )?;

            for f in files {
                let mt_ms = (f.mtime * 1000.0).round() as i64;
                let saved_hash = f.content_hash.as_deref().or_else(|| {
                    preserved_hashes
                        .get(&(f.rel_path.clone(), f.size_bytes, mt_ms))
                        .map(|s| s.as_str())
                });
                let m = &f.media;
                stmt.execute(params![
                    drive_id,
                    f.rel_path,
                    f.parent_dir,
                    f.name,
                    f.name.to_lowercase(),
                    f.ext,
                    f.category,
                    f.size_bytes as i64,
                    f.mtime,
                    f.ctime,
                    m.media_type,
                    m.media_key,
                    m.media_title,
                    m.season.map(|v| v as i64),
                    m.episode.map(|v| v as i64),
                    m.episode_end.map(|v| v as i64),
                    m.year.map(|v| v as i64),
                    m.resolution,
                    m.codec,
                    m.source,
                    saved_hash,
                ])?;

                *direct_counts.entry(f.parent_dir.clone()).or_insert(0) += 1;
                for anc in ancestor_dirs(&f.parent_dir) {
                    *total_counts.entry(anc.clone()).or_insert(0) += 1;
                    *total_dir_bytes.entry(anc.clone()).or_insert(0) += f.size_bytes;
                    all_dirs.insert(anc);
                }
            }
        }

        {
            let mut fstmt = tx.prepare_cached(
                "INSERT INTO folders(
                    drive_id, rel_path, parent_dir, name,
                    direct_file_count, total_file_count, total_bytes
                ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for rel_dir in all_dirs {
                let (parent_dir, dir_name) = if rel_dir.is_empty() {
                    ("__ROOT__".to_string(), label.to_string())
                } else if let Some((p, n)) = rel_dir.rsplit_once('/') {
                    (p.to_string(), n.to_string())
                } else {
                    (String::new(), rel_dir.clone())
                };
                fstmt.execute(params![
                    drive_id,
                    rel_dir,
                    parent_dir,
                    dir_name,
                    *direct_counts.get(&rel_dir).unwrap_or(&0) as i64,
                    *total_counts.get(&rel_dir).unwrap_or(&0) as i64,
                    *total_dir_bytes.get(&rel_dir).unwrap_or(&0) as i64,
                ])?;
            }
        }

        let saved = tx.query_row(
            "SELECT * FROM drives WHERE id = ?1",
            params![drive_id],
            row_to_drive,
        )?;
        tx.commit()?;
        self.invalidate_dup_cache();
        Ok(saved)
    }

    // ------------------------------------------------------------------
    // Folders & File Browser Queries
    // ------------------------------------------------------------------

    fn get_or_build_dup_index(
        &self,
        case_sensitive: bool,
        ignore_empty: bool,
        include_within_drive: bool,
    ) -> Arc<CatalogDupIndex> {
        let version = self.catalog_version.load(Ordering::SeqCst);
        let want_key = DupIndexKey {
            version,
            case_sensitive,
            ignore_empty,
            include_within_drive,
        };
        if let Ok(guard) = self.dup_cache.lock() {
            if let Some(ref cached) = *guard {
                if cached.key == want_key {
                    return Arc::clone(cached);
                }
            }
        }

        let (drive_labels, rows) = {
            let conn = self.conn.lock().unwrap();
            let mut d_labels: HashMap<i64, String> = HashMap::new();
            if let Ok(mut stmt) = conn.prepare("SELECT id, label FROM drives") {
                if let Ok(mapped) = stmt.query_map([], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                }) {
                    for (did, lbl) in mapped.flatten() {
                        d_labels.insert(did, lbl);
                    }
                }
            }

            let mut scan_rows: Vec<ScanRow> = Vec::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT id, drive_id, parent_dir, name, name_lower, size_bytes, media_key
                 FROM files",
            ) {
                if let Ok(mapped) = stmt.query_map([], |r| {
                    Ok(ScanRow {
                        id: r.get(0)?,
                        drive_id: r.get(1)?,
                        parent_dir: r.get(2)?,
                        name: r.get(3)?,
                        name_lower: r.get(4)?,
                        size_bytes: r.get::<_, i64>(5)?.max(0) as u64,
                        media_key: r.get(6)?,
                    })
                }) {
                    scan_rows.extend(mapped.flatten());
                }
            }
            (d_labels, scan_rows)
        };

        let mut exact_groups: HashMap<(&str, u64), Vec<usize>> = HashMap::new();
        let mut media_groups: HashMap<&str, Vec<usize>> = HashMap::new();

        for (idx, row) in rows.iter().enumerate() {
            if !ignore_empty || row.size_bytes > 0 {
                let kname = if case_sensitive {
                    row.name.as_str()
                } else {
                    row.name_lower.as_str()
                };
                exact_groups.entry((kname, row.size_bytes)).or_default().push(idx);
            }
            if let Some(ref mk) = row.media_key {
                if !mk.is_empty() {
                    media_groups.entry(mk.as_str()).or_default().push(idx);
                }
            }
        }

        let mut exact_matches: HashMap<i64, BTreeSet<String>> = HashMap::new();
        let mut media_matches: HashMap<i64, BTreeSet<String>> = HashMap::new();

        for group in exact_groups.values() {
            Self::populate_group_matches(
                &rows,
                &drive_labels,
                group,
                include_within_drive,
                &mut exact_matches,
            );
        }
        for group in media_groups.values() {
            Self::populate_group_matches(
                &rows,
                &drive_labels,
                group,
                include_within_drive,
                &mut media_matches,
            );
        }

        let mut file_status: HashMap<i64, (FileStatus, Vec<String>)> = HashMap::new();
        let mut folder_stats: HashMap<(i64, String), FolderDupStats> = HashMap::new();

        for row in &rows {
            let ex = exact_matches.remove(&row.id);
            let md = media_matches.remove(&row.id);
            let (status, matched_set) = match (ex, md) {
                (Some(mut es), Some(ms)) => {
                    es.extend(ms);
                    (FileStatus::Exact, es)
                }
                (Some(es), None) => (FileStatus::Exact, es),
                (None, Some(ms)) => (FileStatus::Media, ms),
                (None, None) => continue,
            };

            let drives: Vec<String> = matched_set.into_iter().collect();
            file_status.insert(row.id, (status, drives));

            for anc in ancestor_dirs(&row.parent_dir) {
                let st = folder_stats.entry((row.drive_id, anc)).or_default();
                st.dup_count += 1;
                st.dup_bytes += row.size_bytes;
                if status == FileStatus::Exact {
                    st.exact_dup_count += 1;
                } else {
                    st.media_dup_count += 1;
                }
            }
        }

        let built = Arc::new(CatalogDupIndex {
            key: want_key,
            file_status,
            folder_stats,
        });
        if self.catalog_version.load(Ordering::SeqCst) == version {
            if let Ok(mut guard) = self.dup_cache.lock() {
                *guard = Some(Arc::clone(&built));
            }
        }
        built
    }

    fn populate_group_matches(
        rows: &[ScanRow],
        drive_labels: &HashMap<i64, String>,
        group: &[usize],
        include_within_drive: bool,
        out: &mut HashMap<i64, BTreeSet<String>>,
    ) {
        if group.len() < 2 {
            return;
        }
        let mut drive_counts: HashMap<i64, usize> = HashMap::new();
        for &idx in group {
            *drive_counts.entry(rows[idx].drive_id).or_insert(0) += 1;
        }
        if !include_within_drive && drive_counts.len() < 2 {
            return;
        }
        for &idx in group {
            let my_did = rows[idx].drive_id;
            let entry = out.entry(rows[idx].id).or_default();
            for (&other_did, &cnt) in &drive_counts {
                let matches_other = if other_did != my_did {
                    true
                } else {
                    include_within_drive && cnt >= 2
                };
                if matches_other {
                    if let Some(lbl) = drive_labels.get(&other_did) {
                        entry.insert(lbl.clone());
                    }
                }
            }
        }
    }

    pub fn get_child_folders(
        &self,
        drive_id: i64,
        parent_dir: &str,
        case_sensitive: bool,
        ignore_empty: bool,
        include_within_drive: bool,
    ) -> Vec<FolderRecord> {
        let dup_idx = self.get_or_build_dup_index(
            case_sensitive,
            ignore_empty,
            include_within_drive,
        );
        let mut folders: Vec<FolderRecord> = {
            let conn = self.conn.lock().unwrap();
            let mut stmt = match conn.prepare(
                "SELECT drive_id, rel_path, parent_dir, name,
                        direct_file_count, total_file_count, total_bytes
                 FROM folders
                 WHERE drive_id = ?1 AND parent_dir = ?2
                 ORDER BY LOWER(name) ASC",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let Ok(rows) = stmt.query_map(params![drive_id, parent_dir], |r| {
                Ok(FolderRecord {
                    drive_id: r.get(0)?,
                    rel_path: r.get(1)?,
                    parent_dir: r.get(2)?,
                    name: r.get(3)?,
                    direct_file_count: r.get::<_, i64>(4)?.max(0) as u64,
                    total_file_count: r.get::<_, i64>(5)?.max(0) as u64,
                    total_bytes: r.get::<_, i64>(6)?.max(0) as u64,
                    dup_count: 0,
                    exact_dup_count: 0,
                    media_dup_count: 0,
                    dup_bytes: 0,
                })
            }) else {
                return Vec::new();
            };
            rows.flatten().collect()
        };

        for folder in &mut folders {
            if let Some(st) = dup_idx.folder_stats.get(&(drive_id, folder.rel_path.clone())) {
                folder.dup_count = st.dup_count;
                folder.exact_dup_count = st.exact_dup_count;
                folder.media_dup_count = st.media_dup_count;
                folder.dup_bytes = st.dup_bytes;
            }
        }
        folders
    }

    pub fn get_folder_summary(
        &self,
        drive_id: Option<i64>,
        rel_path: &str,
        case_sensitive: bool,
        ignore_empty: bool,
        include_within_drive: bool,
    ) -> FolderSummary {
        let dup_idx = self.get_or_build_dup_index(
            case_sensitive,
            ignore_empty,
            include_within_drive,
        );
        if let Some(did) = drive_id {
            let (total_files, total_bytes): (u64, u64) = {
                let conn = self.conn.lock().unwrap();
                conn.query_row(
                    "SELECT total_file_count, total_bytes FROM folders WHERE drive_id = ?1 AND rel_path = ?2",
                    params![did, rel_path],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?.max(0) as u64,
                            r.get::<_, i64>(1)?.max(0) as u64,
                        ))
                    },
                )
                .unwrap_or((0, 0))
            };
            let st = dup_idx
                .folder_stats
                .get(&(did, rel_path.to_string()))
                .copied()
                .unwrap_or_default();
            FolderSummary {
                total_files,
                total_bytes,
                dup_count: st.dup_count,
                exact_dup_count: st.exact_dup_count,
                media_dup_count: st.media_dup_count,
                dup_bytes: st.dup_bytes,
            }
        } else {
            let drive_rows: Vec<(i64, u64, u64)> = {
                let conn = self.conn.lock().unwrap();
                let mut stmt = match conn.prepare("SELECT id, file_count, total_file_bytes FROM drives") {
                    Ok(s) => s,
                    Err(_) => return FolderSummary::default(),
                };
                let Ok(mapped) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?.max(0) as u64,
                        r.get::<_, i64>(2)?.max(0) as u64,
                    ))
                }) else {
                    return FolderSummary::default();
                };
                mapped.flatten().collect()
            };
            let mut summary = FolderSummary::default();
            for (did, fc, tb) in drive_rows {
                summary.total_files += fc;
                summary.total_bytes += tb;
                if let Some(st) = dup_idx.folder_stats.get(&(did, String::new())) {
                    summary.dup_count += st.dup_count;
                    summary.exact_dup_count += st.exact_dup_count;
                    summary.media_dup_count += st.media_dup_count;
                    summary.dup_bytes += st.dup_bytes;
                }
            }
            summary
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn query_files(
        &self,
        drive_id: Option<i64>,
        parent_dir: Option<&str>,
        recursive: bool,
        search: &str,
        media_type: Option<&str>,
        dup_filter: &str,
        case_sensitive: bool,
        ignore_empty: bool,
        include_within_drive: bool,
        sort_by: &str,
        sort_desc: bool,
        limit: usize,
        offset: usize,
    ) -> Vec<FileWithStatus> {
        let dup_idx = self.get_or_build_dup_index(
            case_sensitive,
            ignore_empty,
            include_within_drive,
        );

        let mut where_clauses: Vec<String> = Vec::new();
        let mut params_vec: Vec<rusqlite::types::Value> = Vec::new();

        if let Some(did) = drive_id {
            where_clauses.push("f.drive_id = ?".to_string());
            params_vec.push(did.into());
        }

        if let Some(pdir) = parent_dir {
            if !pdir.is_empty() {
                if recursive {
                    // Use B-tree index range scan ('/' = 0x2F, '0' = 0x30) instead of LIKE ?
                    where_clauses.push(
                        "(f.parent_dir = ? OR (f.parent_dir >= ? AND f.parent_dir < ?))".to_string(),
                    );
                    params_vec.push(pdir.to_string().into());
                    params_vec.push(format!("{pdir}/").into());
                    params_vec.push(format!("{pdir}0").into());
                } else {
                    where_clauses.push("f.parent_dir = ?".to_string());
                    params_vec.push(pdir.to_string().into());
                }
            } else if !recursive {
                where_clauses.push("f.parent_dir = ''".to_string());
            }
        }

        let trimmed_search = search.trim();
        if !trimmed_search.is_empty() {
            if let Some(fts_expr) = fts_query_string(trimmed_search) {
                where_clauses.push(
                    "(f.id IN (SELECT rowid FROM files_fts WHERE files_fts MATCH ?) OR LOWER(f.name) LIKE ? OR LOWER(f.rel_path) LIKE ?)".to_string(),
                );
                let like = format!("%{}%", trimmed_search.to_lowercase());
                params_vec.push(fts_expr.into());
                params_vec.push(like.clone().into());
                params_vec.push(like.into());
            } else {
                let like = format!("%{}%", trimmed_search.to_lowercase());
                where_clauses.push(
                    "(LOWER(f.name) LIKE ? OR LOWER(f.rel_path) LIKE ? OR LOWER(COALESCE(f.media_title, '')) LIKE ?)".to_string(),
                );
                params_vec.push(like.clone().into());
                params_vec.push(like.clone().into());
                params_vec.push(like.into());
            }
        }

        if let Some(mt) = media_type {
            where_clauses.push("f.media_type = ?".to_string());
            params_vec.push(mt.to_string().into());
        }

        let where_sql = if where_clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", where_clauses.join(" AND "))
        };

        let order_col = match sort_by {
            "size" => "f.size_bytes",
            "media" => "LOWER(COALESCE(f.media_title, f.name_lower))",
            "location" => "LOWER(f.rel_path)",
            "mtime" => "f.mtime",
            _ => "f.name_lower",
        };
        let order_dir = if sort_desc { "DESC" } else { "ASC" };

        let filter_in_rust = matches!(dup_filter, "exact" | "media" | "dupes" | "unique");
        let limit_clause = if filter_in_rust {
            ""
        } else {
            params_vec.push((limit as i64).into());
            params_vec.push((offset as i64).into());
            "LIMIT ? OFFSET ?"
        };

        let sql = format!(
            "SELECT f.*, d.label AS drive_label
             FROM files f
             JOIN drives d ON d.id = f.drive_id
             {where_sql}
             ORDER BY {order_col} {order_dir}, f.id ASC
             {limit_clause}"
        );

        let conn = self.conn.lock().unwrap();
        let mut stmt = match conn.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };

        let mut results: Vec<FileWithStatus> = Vec::with_capacity(limit.min(2048));
        let mut skipped: usize = 0;

        if let Ok(mut rows) = stmt.query(rusqlite::params_from_iter(params_vec.iter())) {
            while let Ok(Some(r)) = rows.next() {
                if filter_in_rust {
                    let Ok(fid) = r.get::<_, i64>("id") else {
                        continue;
                    };
                    let entry = dup_idx.file_status.get(&fid);
                    let status = entry.map(|(s, _)| *s).unwrap_or(FileStatus::Unique);
                    let keep = match dup_filter {
                        "exact" => status == FileStatus::Exact,
                        "media" => status == FileStatus::Media,
                        "dupes" => status == FileStatus::Exact || status == FileStatus::Media,
                        "unique" => status == FileStatus::Unique,
                        _ => true,
                    };
                    if !keep {
                        continue;
                    }
                    if skipped < offset {
                        skipped += 1;
                        continue;
                    }
                    if let Ok(frec) = row_to_file(r) {
                        let matched_drives = entry.map(|(_, d)| d.clone()).unwrap_or_default();
                        results.push(FileWithStatus {
                            file: frec,
                            status,
                            matched_drives,
                        });
                        if results.len() >= limit {
                            break;
                        }
                    }
                } else if let Ok(frec) = row_to_file(r) {
                    let (status, matched_drives) = frec
                        .id
                        .and_then(|fid| dup_idx.file_status.get(&fid))
                        .map(|(s, d)| (*s, d.clone()))
                        .unwrap_or((FileStatus::Unique, Vec::new()));
                    results.push(FileWithStatus {
                        file: frec,
                        status,
                        matched_drives,
                    });
                }
            }
        }
        results
    }

    pub fn get_matches_for_file(
        &self,
        file_id: i64,
        case_sensitive: bool,
        ignore_empty: bool,
        include_within_drive: bool,
    ) -> Vec<MatchEntry> {
        let conn = self.conn.lock().unwrap();
        let target: FileRecord = match conn.query_row(
            "SELECT f.*, d.label AS drive_label FROM files f JOIN drives d ON d.id = f.drive_id WHERE f.id = ?1",
            params![file_id],
            row_to_file,
        ) {
            Ok(f) => f,
            Err(_) => return Vec::new(),
        };

        let mut matches = Vec::new();
        let mut seen_ids: HashSet<i64> = HashSet::new();
        seen_ids.insert(file_id);

        if !ignore_empty || target.size_bytes > 0 {
            let col = if case_sensitive { "f.name" } else { "f.name_lower" };
            let val = if case_sensitive {
                target.name.clone()
            } else {
                target.name.to_lowercase()
            };
            let drive_cmp = if include_within_drive {
                "f.id != ?3"
            } else {
                "f.drive_id != ?3"
            };
            let drive_param = if include_within_drive {
                file_id
            } else {
                target.drive_id.unwrap_or(-1)
            };
            let sql = format!(
                "SELECT f.*, d.label AS drive_label
                 FROM files f JOIN drives d ON d.id = f.drive_id
                 WHERE {col} = ?1 AND f.size_bytes = ?2 AND {drive_cmp}
                 ORDER BY LOWER(d.label) ASC, LOWER(f.rel_path) ASC"
            );
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) =
                    stmt.query_map(params![val, target.size_bytes as i64, drive_param], row_to_file)
                {
                    for f in rows.flatten() {
                        if let Some(fid) = f.id {
                            if seen_ids.insert(fid) {
                                matches.push(MatchEntry {
                                    match_kind: MatchKind::Exact,
                                    file: f,
                                    drive_is_mounted: false,
                                    drive_mount_point: String::new(),
                                });
                            }
                        }
                    }
                }
            }
        }

        if let Some(ref mk) = target.media.media_key {
            let drive_cmp = if include_within_drive {
                "f.id != ?2"
            } else {
                "f.drive_id != ?2"
            };
            let drive_param = if include_within_drive {
                file_id
            } else {
                target.drive_id.unwrap_or(-1)
            };
            let sql = format!(
                "SELECT f.*, d.label AS drive_label
                 FROM files f JOIN drives d ON d.id = f.drive_id
                 WHERE f.media_key = ?1 AND {drive_cmp}
                 ORDER BY f.size_bytes DESC, LOWER(d.label) ASC"
            );
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params![mk, drive_param], row_to_file) {
                    for f in rows.flatten() {
                        if let Some(fid) = f.id {
                            if seen_ids.insert(fid) {
                                matches.push(MatchEntry {
                                    match_kind: MatchKind::Media,
                                    file: f,
                                    drive_is_mounted: false,
                                    drive_mount_point: String::new(),
                                });
                            }
                        }
                    }
                }
            }
        }

        matches
    }

    pub fn list_duplicate_groups(
        &self,
        mode: &str,
        drive_id: Option<i64>,
        case_sensitive: bool,
        ignore_empty: bool,
        include_within_drive: bool,
        search: &str,
    ) -> Vec<DuplicateGroup> {
        let mut groups = Vec::new();
        let having_distinct = if include_within_drive {
            "COUNT(*) > 1"
        } else {
            "COUNT(DISTINCT f.drive_id) > 1"
        };
        let search_lower = search.trim().to_lowercase();
        let conn = self.conn.lock().unwrap();

        if mode == "all" || mode == "exact" {
            let name_col = if case_sensitive { "f.name" } else { "f.name_lower" };
            let empty_where = if ignore_empty {
                "WHERE f.size_bytes > 0"
            } else {
                ""
            };
            let sql_exact = format!(
                "SELECT {name_col} AS grp_name, f.size_bytes
                 FROM files f {empty_where}
                 GROUP BY {name_col}, f.size_bytes
                 HAVING {having_distinct}
                 ORDER BY f.size_bytes DESC"
            );
            let mut keys: Vec<(String, i64)> = Vec::new();
            if let Ok(mut stmt) = conn.prepare(&sql_exact) {
                if let Ok(rows) =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                {
                    keys.extend(rows.flatten());
                }
            }

            let sql_files = format!(
                "SELECT f.*, d.label AS drive_label
                 FROM files f JOIN drives d ON d.id = f.drive_id
                 WHERE {name_col} = ?1 AND f.size_bytes = ?2
                 ORDER BY LOWER(d.label) ASC, LOWER(f.rel_path) ASC"
            );
            if let Ok(mut fstmt) = conn.prepare(&sql_files) {
                for (gname, gsz) in keys {
                    let files: Vec<FileRecord> = fstmt
                        .query_map(params![gname, gsz], row_to_file)
                        .ok()
                        .into_iter()
                        .flatten()
                        .flatten()
                        .collect();
                    if let Some(did) = drive_id {
                        if !files.iter().any(|x| x.drive_id == Some(did)) {
                            continue;
                        }
                    }
                    if !search_lower.is_empty()
                        && !files.iter().any(|x| {
                            x.name.to_lowercase().contains(&search_lower)
                                || x.rel_path.to_lowercase().contains(&search_lower)
                                || x.media
                                    .media_title
                                    .as_deref()
                                    .unwrap_or("")
                                    .to_lowercase()
                                    .contains(&search_lower)
                        })
                    {
                        continue;
                    }
                    let title = files
                        .first()
                        .map(|f| f.name.clone())
                        .unwrap_or_else(|| gname.clone());
                    groups.push(DuplicateGroup {
                        group_key: format!("exact:{gname}:{gsz}"),
                        match_kind: MatchKind::Exact,
                        title,
                        files,
                    });
                }
            }
        }

        if mode == "all" || mode == "media" {
            let sql_media = format!(
                "SELECT f.media_key
                 FROM files f
                 WHERE f.media_key IS NOT NULL
                 GROUP BY f.media_key
                 HAVING {having_distinct}
                 ORDER BY MAX(f.size_bytes) DESC"
            );
            let mut mkeys: Vec<String> = Vec::new();
            if let Ok(mut stmt) = conn.prepare(&sql_media) {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                    mkeys.extend(rows.flatten());
                }
            }

            if let Ok(mut fstmt) = conn.prepare(
                "SELECT f.*, d.label AS drive_label
                 FROM files f JOIN drives d ON d.id = f.drive_id
                 WHERE f.media_key = ?1
                 ORDER BY f.size_bytes DESC, LOWER(d.label) ASC",
            ) {
                for mkey in mkeys {
                    let files: Vec<FileRecord> = fstmt
                        .query_map(params![mkey], row_to_file)
                        .ok()
                        .into_iter()
                        .flatten()
                        .flatten()
                        .collect();
                    if files.is_empty() {
                        continue;
                    }
                    if let Some(did) = drive_id {
                        if !files.iter().any(|x| x.drive_id == Some(did)) {
                            continue;
                        }
                    }
                    if mode == "all" {
                        let exact_sigs: HashSet<(String, u64)> = files
                            .iter()
                            .map(|f| {
                                let nm = if case_sensitive {
                                    f.name.clone()
                                } else {
                                    f.name.to_lowercase()
                                };
                                (nm, f.size_bytes)
                            })
                            .collect();
                        if exact_sigs.len() == 1 {
                            continue;
                        }
                    }
                    if !search_lower.is_empty()
                        && !files.iter().any(|x| {
                            x.name.to_lowercase().contains(&search_lower)
                                || x.rel_path.to_lowercase().contains(&search_lower)
                                || x.media
                                    .media_title
                                    .as_deref()
                                    .unwrap_or("")
                                    .to_lowercase()
                                    .contains(&search_lower)
                        })
                    {
                        continue;
                    }
                    let first = &files[0];
                    let badge = first.media.episode_code();
                    let title = match (&first.media.media_title, badge.is_empty()) {
                        (Some(t), false) => format!("{t} ({badge})"),
                        (Some(t), true) => t.clone(),
                        (None, _) => first.name.clone(),
                    };
                    groups.push(DuplicateGroup {
                        group_key: mkey,
                        match_kind: MatchKind::Media,
                        title,
                        files,
                    });
                }
            }
        }

        groups
    }

    pub fn count_drive_duplicates(
        &self,
        drive_id: i64,
        case_sensitive: bool,
        ignore_empty: bool,
        include_within_drive: bool,
    ) -> (usize, usize) {
        let rows = self.query_files(
            Some(drive_id),
            None,
            true,
            "",
            None,
            "dupes",
            case_sensitive,
            ignore_empty,
            include_within_drive,
            "name",
            false,
            200_000,
            0,
        );
        let exact = rows
            .iter()
            .filter(|r| r.status == FileStatus::Exact)
            .count();
        let media = rows
            .iter()
            .filter(|r| r.status == FileStatus::Media)
            .count();
        (exact, media)
    }

    // ------------------------------------------------------------------
    // Dry-Run Candidate Lookup (checker.py + rclone.py + sync.py)
    // ------------------------------------------------------------------

    pub fn lookup_matches_for_candidates(
        &self,
        candidates: &[FileRecord],
        exclude_drive_id: Option<i64>,
        case_sensitive: bool,
        ignore_empty: bool,
    ) -> (
        HashMap<(String, u64), Vec<FileRecord>>,
        HashMap<String, Vec<FileRecord>>,
    ) {
        let mut exact_map: HashMap<(String, u64), Vec<FileRecord>> = HashMap::new();
        let mut media_map: HashMap<String, Vec<FileRecord>> = HashMap::new();
        if candidates.is_empty() {
            return (exact_map, media_map);
        }

        let mut wanted_exact: HashSet<(String, u64)> = HashSet::new();
        let mut wanted_sizes: HashSet<i64> = HashSet::new();
        let mut wanted_media: HashSet<String> = HashSet::new();

        for c in candidates {
            if !ignore_empty || c.size_bytes > 0 {
                let kname = if case_sensitive {
                    c.name.clone()
                } else {
                    c.name.to_lowercase()
                };
                wanted_exact.insert((kname, c.size_bytes));
                wanted_sizes.insert(c.size_bytes as i64);
            }
            if let Some(ref mk) = c.media.media_key {
                wanted_media.insert(mk.clone());
            }
        }

        let excl_sql = if exclude_drive_id.is_some() {
            "AND f.drive_id != ?"
        } else {
            ""
        };
        let conn = self.conn.lock().unwrap();

        let size_list: Vec<i64> = wanted_sizes.into_iter().collect();
        for chunk in size_list.chunks(400) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT f.*, d.label AS drive_label
                 FROM files f JOIN drives d ON d.id = f.drive_id
                 WHERE f.size_bytes IN ({ph}) {excl_sql}"
            );
            let mut vals: Vec<rusqlite::types::Value> = chunk.iter().map(|s| (*s).into()).collect();
            if let Some(eid) = exclude_drive_id {
                vals.push(eid.into());
            }
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) =
                    stmt.query_map(rusqlite::params_from_iter(vals.iter()), row_to_file)
                {
                    for f in rows.flatten() {
                        let key_name = if case_sensitive {
                            f.name.clone()
                        } else {
                            f.name.to_lowercase()
                        };
                        let key = (key_name, f.size_bytes);
                        if wanted_exact.contains(&key) {
                            exact_map.entry(key).or_default().push(f);
                        }
                    }
                }
            }
        }

        let m_list: Vec<String> = wanted_media.into_iter().collect();
        for chunk in m_list.chunks(400) {
            let ph = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT f.*, d.label AS drive_label
                 FROM files f JOIN drives d ON d.id = f.drive_id
                 WHERE f.media_key IN ({ph}) {excl_sql}"
            );
            let mut vals: Vec<rusqlite::types::Value> =
                chunk.iter().map(|m| m.clone().into()).collect();
            if let Some(eid) = exclude_drive_id {
                vals.push(eid.into());
            }
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) =
                    stmt.query_map(rusqlite::params_from_iter(vals.iter()), row_to_file)
                {
                    for f in rows.flatten() {
                        if let Some(ref mk) = f.media.media_key {
                            media_map.entry(mk.clone()).or_default().push(f);
                        }
                    }
                }
            }
        }

        (exact_map, media_map)
    }

    // ------------------------------------------------------------------
    // TV Series + Missing Episode Library, Movies Library & Storage Analytics
    // ------------------------------------------------------------------

    pub fn get_tv_series_library(&self) -> Vec<SeriesSummary> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT f.*, d.label AS drive_label
             FROM files f
             JOIN drives d ON d.id = f.drive_id
             WHERE f.media_type = 'tv' AND f.category = 'video'
               AND f.season IS NOT NULL AND f.episode IS NOT NULL
             ORDER BY LOWER(COALESCE(f.media_title, f.name)) ASC, f.season ASC, f.episode ASC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows: Vec<FileRecord> = stmt
            .query_map([], row_to_file)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect();

        // Group by normalized show title
        let mut by_show: BTreeMap<String, (String, BTreeMap<u32, Vec<FileRecord>>)> =
            BTreeMap::new();
        for f in rows {
            let raw_title = f
                .media
                .media_title
                .clone()
                .unwrap_or_else(|| "Unknown Show".to_string());
            let norm = normalize_title(&raw_title);
            if norm.is_empty() {
                continue;
            }
            let season_num = f.media.season.unwrap_or(1);
            let entry = by_show
                .entry(norm)
                .or_insert_with(|| (raw_title.clone(), BTreeMap::new()));
            entry.1.entry(season_num).or_default().push(f);
        }

        let mut series_list = Vec::with_capacity(by_show.len());
        for (norm_title, (display_title, seasons_map)) in by_show {
            let mut seasons = Vec::with_capacity(seasons_map.len());
            let mut total_episodes = 0usize;
            let mut missing_count = 0usize;
            let mut duplicate_episodes = 0usize;
            let mut show_bytes = 0u64;
            let mut show_drives: BTreeSet<String> = BTreeSet::new();

            for (season_num, ep_files) in seasons_map {
                let mut present_eps: BTreeSet<u32> = BTreeSet::new();
                let mut ep_counts: HashMap<u32, usize> = HashMap::new();
                let mut season_bytes = 0u64;
                let mut season_drives: BTreeSet<String> = BTreeSet::new();

                for f in &ep_files {
                    season_bytes += f.size_bytes;
                    season_drives.insert(f.drive_label.clone());
                    show_drives.insert(f.drive_label.clone());
                    if let Some(ep) = f.media.episode {
                        let end = f.media.episode_end.unwrap_or(ep).max(ep);
                        for e in ep..=end {
                            present_eps.insert(e);
                            *ep_counts.entry(e).or_insert(0) += 1;
                        }
                    }
                }

                let max_ep = present_eps.iter().copied().max().unwrap_or(0);
                let mut missing = Vec::new();
                if max_ep > 1 {
                    for e in 1..=max_ep {
                        if !present_eps.contains(&e) {
                            missing.push(e);
                        }
                    }
                }

                let mut ep_entries = Vec::with_capacity(ep_files.len());
                duplicate_episodes += ep_counts.values().filter(|&&c| c > 1).count();
                for f in ep_files {
                    let is_dup = f
                        .media
                        .episode
                        .is_some_and(|e| *ep_counts.get(&e).unwrap_or(&0) > 1);
                    ep_entries.push(EpisodeEntry {
                        file: f,
                        status: if is_dup {
                            FileStatus::Media
                        } else {
                            FileStatus::Unique
                        },
                    });
                }

                total_episodes += ep_entries.len();
                missing_count += missing.len();
                show_bytes += season_bytes;

                seasons.push(SeasonSummary {
                    season: season_num,
                    episode_count: present_eps.len(),
                    max_episode: max_ep,
                    missing_episodes: missing,
                    total_bytes: season_bytes,
                    drives: season_drives.into_iter().collect(),
                    episodes: ep_entries,
                });
            }

            series_list.push(SeriesSummary {
                norm_title,
                display_title,
                total_episodes,
                missing_count,
                duplicate_episodes,
                total_bytes: show_bytes,
                drives: show_drives.into_iter().collect(),
                seasons,
            });
        }

        series_list.sort_by(|a, b| {
            a.display_title
                .to_lowercase()
                .cmp(&b.display_title.to_lowercase())
        });
        series_list
    }

    pub fn get_movies_library(&self) -> Vec<MovieSummary> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = match conn.prepare(
            "SELECT f.*, d.label AS drive_label
             FROM files f
             JOIN drives d ON d.id = f.drive_id
             WHERE f.media_type = 'movie' AND f.category = 'video' AND f.media_key IS NOT NULL
             ORDER BY LOWER(COALESCE(f.media_title, f.name)) ASC, f.size_bytes DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows: Vec<FileRecord> = stmt
            .query_map([], row_to_file)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .collect();

        let mut by_key: BTreeMap<String, Vec<FileRecord>> = BTreeMap::new();
        for f in rows {
            if let Some(ref mk) = f.media.media_key {
                by_key.entry(mk.clone()).or_default().push(f);
            }
        }

        let mut movies = Vec::with_capacity(by_key.len());
        for (media_key, files) in by_key {
            let first = &files[0];
            let title = first
                .media
                .media_title
                .clone()
                .unwrap_or_else(|| first.name.clone());
            let year = first.media.year;
            let total_bytes: u64 = files.iter().map(|f| f.size_bytes).sum();
            let best_quality = files
                .iter()
                .map(|f| f.media.quality_summary())
                .find(|q| !q.is_empty())
                .unwrap_or_else(|| "Standard".to_string());
            let mut drives: Vec<String> = Vec::new();
            for f in &files {
                if !drives.contains(&f.drive_label) {
                    drives.push(f.drive_label.clone());
                }
            }
            movies.push(MovieSummary {
                media_key,
                title,
                year,
                copy_count: files.len(),
                total_bytes,
                best_quality,
                drives,
                files,
            });
        }

        movies.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
        movies
    }

    pub fn get_storage_stats(&self) -> StorageStats {
        let drives = self.list_drives();
        let dup_groups = self.list_duplicate_groups("all", None, false, true, false, "");
        let reclaimable_bytes: u64 = dup_groups.iter().map(|g| g.reclaimable_bytes()).sum();

        let conn = self.conn.lock().unwrap();
        let (total_files, total_bytes): (u64, u64) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM files",
                [],
                |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, i64>(1)?.max(0) as u64)),
            )
            .unwrap_or((0, 0));

        let tv_episodes: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE media_type = 'tv' AND category = 'video'",
                [],
                |r| Ok(r.get::<_, i64>(0)?.max(0) as u64),
            )
            .unwrap_or(0);

        let movies: u64 = conn
            .query_row(
                "SELECT COUNT(*) FROM files WHERE media_type = 'movie' AND category = 'video'",
                [],
                |r| Ok(r.get::<_, i64>(0)?.max(0) as u64),
            )
            .unwrap_or(0);

        let mut categories = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT category, COUNT(*) AS cnt, COALESCE(SUM(size_bytes), 0) AS bytes
             FROM files
             GROUP BY category
             ORDER BY bytes DESC",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok(CategoryBreakdown {
                    category: r.get(0)?,
                    file_count: r.get::<_, i64>(1)?.max(0) as u64,
                    total_bytes: r.get::<_, i64>(2)?.max(0) as u64,
                })
            }) {
                categories.extend(rows.flatten());
            }
        }

        StorageStats {
            drive_count: drives.len(),
            total_files,
            total_bytes,
            tv_episodes,
            movies,
            duplicate_groups: dup_groups.len(),
            reclaimable_bytes,
            categories,
        }
    }

    // ------------------------------------------------------------------
    // Mutations (Hash update, Single-row Upsert, File deletion)
    // ------------------------------------------------------------------

    pub fn update_file_hash(&self, file_id: i64, hash_hex: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE files SET blake2b = ?1 WHERE id = ?2",
            params![hash_hex, file_id],
        )?;
        Ok(())
    }

    pub fn get_file_by_rel_path(&self, drive_id: i64, rel_path: &str) -> Option<FileRecord> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT f.*, d.label AS drive_label FROM files f JOIN drives d ON d.id = f.drive_id
             WHERE f.drive_id = ?1 AND f.rel_path = ?2",
            params![drive_id, rel_path],
            row_to_file,
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn delete_file_record(&self, file_id: i64) -> Result<bool> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let row: Option<(i64, String, i64)> = tx
            .query_row(
                "SELECT drive_id, parent_dir, size_bytes FROM files WHERE id = ?1",
                params![file_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((drive_id, parent_dir, size_bytes)) = row else {
            return Ok(false);
        };

        tx.execute("DELETE FROM files WHERE id = ?1", params![file_id])?;
        tx.execute(
            "UPDATE drives
             SET file_count = MAX(0, file_count - 1),
                 total_file_bytes = MAX(0, total_file_bytes - ?1)
             WHERE id = ?2",
            params![size_bytes, drive_id],
        )?;
        tx.execute(
            "UPDATE folders
             SET direct_file_count = MAX(0, direct_file_count - 1)
             WHERE drive_id = ?1 AND rel_path = ?2",
            params![drive_id, parent_dir],
        )?;

        let ancestors = ancestor_dirs(&parent_dir);
        let ph = vec!["?"; ancestors.len()].join(",");
        let sql = format!(
            "UPDATE folders
             SET total_file_count = MAX(0, total_file_count - 1),
                 total_bytes = MAX(0, total_bytes - ?)
             WHERE drive_id = ? AND rel_path IN ({ph})"
        );
        let mut vals: Vec<rusqlite::types::Value> = vec![size_bytes.into(), drive_id.into()];
        for a in ancestors {
            vals.push(a.into());
        }
        tx.execute(&sql, rusqlite::params_from_iter(vals.iter()))?;
        tx.execute(
            "DELETE FROM folders WHERE drive_id = ?1 AND rel_path != '' AND total_file_count <= 0",
            params![drive_id],
        )?;
        tx.commit()?;
        self.invalidate_dup_cache();
        Ok(true)
    }

    pub fn upsert_file_record(&self, drive_id: i64, file_rec: &FileRecord) -> Result<FileRecord> {
        if let Some(existing) = self.get_file_by_rel_path(drive_id, &file_rec.rel_path) {
            if let Some(eid) = existing.id {
                let _ = self.delete_file_record(eid);
            }
        }
        let drive = self
            .get_drive_by_id(drive_id)
            .ok_or_else(|| anyhow::anyhow!("Drive id {drive_id} not found"))?;

        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let m = &file_rec.media;
        tx.execute(
            "INSERT INTO files(
                drive_id, rel_path, parent_dir, name, name_lower, ext, category,
                size_bytes, mtime, ctime, media_type, media_key, media_title,
                season, episode, episode_end, year, resolution, codec, source, blake2b
            ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            params![
                drive_id,
                file_rec.rel_path,
                file_rec.parent_dir,
                file_rec.name,
                file_rec.name.to_lowercase(),
                file_rec.ext,
                file_rec.category,
                file_rec.size_bytes as i64,
                file_rec.mtime,
                file_rec.ctime,
                m.media_type,
                m.media_key,
                m.media_title,
                m.season.map(|v| v as i64),
                m.episode.map(|v| v as i64),
                m.episode_end.map(|v| v as i64),
                m.year.map(|v| v as i64),
                m.resolution,
                m.codec,
                m.source,
                file_rec.content_hash,
            ],
        )?;
        let new_id = tx.last_insert_rowid();

        tx.execute(
            "UPDATE drives
             SET file_count = file_count + 1,
                 total_file_bytes = total_file_bytes + ?1
             WHERE id = ?2",
            params![file_rec.size_bytes as i64, drive_id],
        )?;

        for anc in ancestor_dirs(&file_rec.parent_dir) {
            let (p_dir, d_name) = if anc.is_empty() {
                ("__ROOT__".to_string(), drive.label.clone())
            } else if let Some((p, n)) = anc.rsplit_once('/') {
                (p.to_string(), n.to_string())
            } else {
                (String::new(), anc.clone())
            };
            let direct_inc: i64 = if anc == file_rec.parent_dir { 1 } else { 0 };
            tx.execute(
                "INSERT INTO folders(
                    drive_id, rel_path, parent_dir, name,
                    direct_file_count, total_file_count, total_bytes
                ) VALUES(?1, ?2, ?3, ?4, ?5, 1, ?6)
                ON CONFLICT(drive_id, rel_path) DO UPDATE SET
                    direct_file_count = direct_file_count + ?5,
                    total_file_count = total_file_count + 1,
                    total_bytes = total_bytes + ?6",
                params![
                    drive_id,
                    anc,
                    p_dir,
                    d_name,
                    direct_inc,
                    file_rec.size_bytes as i64
                ],
            )?;
        }

        let saved = tx.query_row(
            "SELECT f.*, d.label AS drive_label FROM files f JOIN drives d ON d.id = f.drive_id WHERE f.id = ?1",
            params![new_id],
            row_to_file,
        )?;
        tx.commit()?;
        self.invalidate_dup_cache();
        Ok(saved)
    }
}
