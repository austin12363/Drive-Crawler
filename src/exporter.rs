use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::Utc;
use serde_json::json;

use crate::models::{
    format_size, format_timestamp_epoch, CheckReport, DuplicateGroup, FileWithStatus, SeriesSummary,
};

const CSV_HEADERS: &[&str] = &[
    "drive",
    "status",
    "name",
    "category",
    "media_type",
    "media_title",
    "episode_or_year",
    "resolution",
    "codec",
    "source",
    "size_bytes",
    "size_human",
    "rel_path",
    "modified",
    "matched_drives",
    "matched_paths",
    "blake3",
];

fn row_fields(fws: &FileWithStatus, matched_paths: &[String]) -> Vec<String> {
    let f = &fws.file;
    vec![
        f.drive_label.clone(),
        fws.status.as_str().to_string(),
        f.name.clone(),
        f.category.clone(),
        f.media.media_type.clone(),
        f.media.media_title.clone().unwrap_or_default(),
        f.media.episode_code(),
        f.media.resolution.clone().unwrap_or_default(),
        f.media.codec.clone().unwrap_or_default(),
        f.media.source.clone().unwrap_or_default(),
        f.size_bytes.to_string(),
        format_size(f.size_bytes),
        f.rel_path.clone(),
        format_timestamp_epoch(f.mtime),
        fws.matched_drives.join("; "),
        matched_paths.join("; "),
        f.content_hash.clone().unwrap_or_default(),
    ]
}

fn is_json(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
}

pub fn export_file_rows(rows: &[FileWithStatus], output_path: &Path, title: &str) -> Result<PathBuf> {
    if let Some(p) = output_path.parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p)?;
        }
    }
    if is_json(output_path) {
        let items: Vec<_> = rows
            .iter()
            .map(|r| {
                let f = &r.file;
                json!({
                    "drive": f.drive_label,
                    "status": r.status.as_str(),
                    "name": f.name,
                    "category": f.category,
                    "media_type": f.media.media_type,
                    "media_title": f.media.media_title.as_deref().unwrap_or(""),
                    "episode_or_year": f.media.episode_code(),
                    "resolution": f.media.resolution.as_deref().unwrap_or(""),
                    "codec": f.media.codec.as_deref().unwrap_or(""),
                    "source": f.media.source.as_deref().unwrap_or(""),
                    "size_bytes": f.size_bytes,
                    "size_human": format_size(f.size_bytes),
                    "rel_path": f.rel_path,
                    "modified": format_timestamp_epoch(f.mtime),
                    "matched_drives": r.matched_drives,
                    "blake3": f.content_hash.as_deref().unwrap_or(""),
                })
            })
            .collect();
        let payload = json!({
            "title": title,
            "exported_at": Utc::now().to_rfc3339(),
            "total_files": rows.len(),
            "total_bytes": rows.iter().map(|r| r.file.size_bytes).sum::<u64>(),
            "files": items,
        });
        std::fs::write(output_path, serde_json::to_string_pretty(&payload)?)?;
        return Ok(output_path.to_path_buf());
    }

    let mut wtr = csv::Writer::from_path(output_path)?;
    wtr.write_record(CSV_HEADERS)?;
    for r in rows {
        wtr.write_record(row_fields(r, &[]))?;
    }
    wtr.flush()?;
    Ok(output_path.to_path_buf())
}

pub fn export_check_report(report: &CheckReport, output_path: &Path) -> Result<PathBuf> {
    if let Some(p) = output_path.parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p)?;
        }
    }
    if is_json(output_path) {
        let items: Vec<_> = report
            .rows
            .iter()
            .map(|r| {
                let matched_paths: Vec<String> = r
                    .matches
                    .iter()
                    .map(|m| format!("{}:/{}", m.file.drive_label, m.file.rel_path))
                    .collect();
                json!({
                    "drive": r.file.drive_label,
                    "status": r.status.as_str(),
                    "name": r.file.name,
                    "media_type": r.file.media.media_type,
                    "episode_or_year": r.file.media.episode_code(),
                    "resolution": r.file.media.resolution.as_deref().unwrap_or(""),
                    "size_bytes": r.file.size_bytes,
                    "size_human": format_size(r.file.size_bytes),
                    "rel_path": r.file.rel_path,
                    "matched_drives": r.matched_drive_labels(),
                    "matched_paths": matched_paths,
                })
            })
            .collect();
        let payload = json!({
            "title": format!("DriveCrawl Check Report — {}", report.target_label),
            "target_path": report.target_path,
            "exported_at": Utc::now().to_rfc3339(),
            "summary": {
                "total_files": report.total_files(),
                "total_bytes": report.total_bytes(),
                "exact_count": report.exact_count(),
                "exact_bytes": report.exact_bytes(),
                "media_count": report.media_count(),
                "media_bytes": report.media_bytes(),
                "unique_count": report.unique_count(),
                "unique_bytes": report.unique_bytes(),
            },
            "files": items,
        });
        std::fs::write(output_path, serde_json::to_string_pretty(&payload)?)?;
        return Ok(output_path.to_path_buf());
    }

    let mut wtr = csv::Writer::from_path(output_path)?;
    wtr.write_record(CSV_HEADERS)?;
    for r in &report.rows {
        let matched_paths: Vec<String> = r
            .matches
            .iter()
            .map(|m| format!("{}:/{}", m.file.drive_label, m.file.rel_path))
            .collect();
        let fws = FileWithStatus {
            file: r.file.clone(),
            status: r.status,
            matched_drives: r.matched_drive_labels(),
        };
        wtr.write_record(row_fields(&fws, &matched_paths))?;
    }
    wtr.flush()?;
    Ok(output_path.to_path_buf())
}

pub fn export_duplicate_groups(groups: &[DuplicateGroup], output_path: &Path) -> Result<PathBuf> {
    if let Some(p) = output_path.parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p)?;
        }
    }
    if is_json(output_path) {
        let payload = json!({
            "title": "DriveCrawl Duplicate Groups",
            "exported_at": Utc::now().to_rfc3339(),
            "group_count": groups.len(),
            "groups": groups.iter().map(|g| {
                json!({
                    "group_key": g.group_key,
                    "match_kind": g.match_kind,
                    "title": g.title,
                    "drives": g.drive_labels(),
                    "reclaimable_bytes": g.reclaimable_bytes(),
                    "files": g.files,
                })
            }).collect::<Vec<_>>(),
        });
        std::fs::write(output_path, serde_json::to_string_pretty(&payload)?)?;
        return Ok(output_path.to_path_buf());
    }

    let mut wtr = csv::Writer::from_path(output_path)?;
    wtr.write_record(CSV_HEADERS)?;
    for g in groups {
        let status = match g.match_kind {
            crate::models::MatchKind::Exact => crate::models::FileStatus::Exact,
            crate::models::MatchKind::Media => crate::models::FileStatus::Media,
        };
        for f in &g.files {
            let other_drives: Vec<String> = g
                .drive_labels()
                .into_iter()
                .filter(|d| d != &f.drive_label)
                .collect();
            let other_paths: Vec<String> = g
                .files
                .iter()
                .filter(|o| o.rel_path != f.rel_path || o.drive_label != f.drive_label)
                .map(|o| format!("{}:/{}", o.drive_label, o.rel_path))
                .collect();
            let fws = FileWithStatus {
                file: f.clone(),
                status,
                matched_drives: other_drives,
            };
            wtr.write_record(row_fields(&fws, &other_paths))?;
        }
    }
    wtr.flush()?;
    Ok(output_path.to_path_buf())
}

pub fn export_series_library_json(series: &[SeriesSummary], output_path: &Path) -> Result<PathBuf> {
    if let Some(p) = output_path.parent() {
        if !p.as_os_str().is_empty() {
            std::fs::create_dir_all(p)?;
        }
    }
    let payload = json!({
        "title": "DriveCrawl TV Series Library",
        "exported_at": Utc::now().to_rfc3339(),
        "series_count": series.len(),
        "series": series,
    });
    std::fs::write(output_path, serde_json::to_string_pretty(&payload)?)?;
    Ok(output_path.to_path_buf())
}
