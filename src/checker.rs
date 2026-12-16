use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::Result;

use crate::crawler::crawl_path;
use crate::db::CatalogDB;
use crate::drives::resolve_drive_for_path;
use crate::models::{CheckReport, CheckRow, FileStatus, MatchEntry, MatchKind, ScanOptions, ScanProgress};

#[allow(clippy::too_many_arguments)]
pub fn check_path_against_catalog<F>(
    db: &CatalogDB,
    target_path: &Path,
    label: Option<&str>,
    options: &ScanOptions,
    case_sensitive: bool,
    ignore_empty: bool,
    exclude_same_drive: bool,
    progress_cb: Option<F>,
    cancel_flag: Option<&AtomicBool>,
) -> Result<CheckReport>
where
    F: FnMut(ScanProgress),
{
    let started = Instant::now();
    let resolved = target_path.canonicalize()?;
    let mounted = resolve_drive_for_path(&resolved);

    let resolved_str = resolved.to_string_lossy().to_string();
    let is_root_mount = mounted
        .as_ref()
        .map(|m| {
            !m.mount_point.is_empty()
                && resolved_str.trim_end_matches('/') == m.mount_point.trim_end_matches('/')
        })
        .unwrap_or(false);

    let target_uuid = if is_root_mount {
        mounted.as_ref().map(|m| m.uuid.clone()).unwrap_or_default()
    } else {
        String::new()
    };
    let target_mp = if is_root_mount {
        mounted
            .as_ref()
            .map(|m| m.mount_point.clone())
            .unwrap_or_else(|| resolved_str.clone())
    } else {
        resolved_str.clone()
    };
    let target_fs = mounted
        .as_ref()
        .map(|m| m.fs_type.clone())
        .unwrap_or_default();
    let target_total = mounted.as_ref().map(|m| m.total_bytes).unwrap_or(0);
    let target_free = mounted.as_ref().map(|m| m.free_bytes).unwrap_or(0);

    let fallback_name = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Target")
        .to_string();
    let target_label = label.map(|s| s.to_string()).unwrap_or_else(|| {
        if is_root_mount {
            mounted
                .as_ref()
                .map(|m| m.display_name())
                .unwrap_or_else(|| fallback_name.clone())
        } else {
            fallback_name.clone()
        }
    });

    let excluded_drive_id = if exclude_same_drive {
        db.find_drive_for_target(&target_uuid, &target_mp, &resolved_str, &target_label)
            .map(|d| d.id)
    } else {
        None
    };

    let (candidates, warnings) = crawl_path(
        &resolved,
        &target_label,
        options,
        progress_cb,
        cancel_flag,
    )?;

    let (exact_map, media_map) = db.lookup_matches_for_candidates(
        &candidates,
        excluded_drive_id,
        case_sensitive,
        ignore_empty,
    );

    let mut rows = Vec::with_capacity(candidates.len());
    for cand in candidates {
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

        rows.push(CheckRow {
            file: cand,
            status,
            matches,
        });
    }

    Ok(CheckReport {
        target_path: resolved_str,
        target_label,
        target_uuid,
        target_mount_point: target_mp,
        target_fs_type: target_fs,
        target_total_bytes: target_total,
        target_free_bytes: target_free,
        excluded_drive_id,
        rows,
        warnings,
        duration_seconds: started.elapsed().as_secs_f64(),
    })
}
