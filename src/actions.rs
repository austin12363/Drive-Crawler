use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::config::get_default_quarantine_dir;
use crate::db::CatalogDB;
use crate::media_parser::is_subtitle_ext;
use crate::models::{CleanupResult, FileRecord};

pub fn resolve_live_path(file_rec: &FileRecord, drive_mount: &Path) -> Option<PathBuf> {
    let root = drive_mount.canonicalize().ok()?;
    let candidate = root.join(&file_rec.rel_path).canonicalize().ok()?;
    if !candidate.starts_with(&root) {
        return None;
    }
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

/// High-speed SIMD BLAKE3 content hash using blake3's parallel mmap/rayon or buffered streaming.
pub fn compute_blake3(path: &Path) -> Result<String> {
    let mut hasher = blake3::Hasher::new();
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Ultra-fast 64KB head + middle + tail BLAKE3 fingerprint for instant multi-GB sanity checks.
pub fn compute_quick_fingerprint(path: &Path) -> Result<String> {
    const CHUNK: usize = 64 * 1024;
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut hasher = blake3::Hasher::new();
    hasher.update(&len.to_le_bytes());

    if len <= (CHUNK as u64) * 3 {
        let mut buf = Vec::with_capacity(len as usize);
        file.read_to_end(&mut buf)?;
        hasher.update(&buf);
    } else {
        let mut buf = vec![0u8; CHUNK];
        // Head
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
        // Middle
        file.seek(SeekFrom::Start(len / 2 - (CHUNK as u64) / 2))?;
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
        // Tail
        file.seek(SeekFrom::End(-(CHUNK as i64)))?;
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

pub fn verify_pair_hashes(
    db: Option<&CatalogDB>,
    file_a: &mut FileRecord,
    path_a: &Path,
    file_b: &mut FileRecord,
    path_b: &Path,
) -> Result<(String, String, bool)> {
    let hash_a = match &file_a.content_hash {
        Some(h) if !h.is_empty() => h.clone(),
        _ => compute_blake3(path_a)?,
    };
    let hash_b = match &file_b.content_hash {
        Some(h) if !h.is_empty() => h.clone(),
        _ => compute_blake3(path_b)?,
    };

    if let Some(database) = db {
        if let Some(id) = file_a.id {
            if file_a.content_hash.is_none() {
                let _ = database.update_file_hash(id, &hash_a);
                file_a.content_hash = Some(hash_a.clone());
            }
        }
        if let Some(id) = file_b.id {
            if file_b.content_hash.is_none() {
                let _ = database.update_file_hash(id, &hash_b);
                file_b.content_hash = Some(hash_b.clone());
            }
        }
    }

    let same = hash_a == hash_b;
    Ok((hash_a, hash_b, same))
}

pub fn find_companion_subtitles(video_path: &Path) -> Vec<PathBuf> {
    let Some(parent) = video_path.parent() else {
        return Vec::new();
    };
    let Some(stem) = video_path.file_stem().and_then(|s| s.to_str()) else {
        return Vec::new();
    };
    let stem_lower = stem.to_lowercase();
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p == video_path || !p.is_file() {
            continue;
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !is_subtitle_ext(ext) {
            continue;
        }
        let c_stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if c_stem == stem_lower || c_stem.starts_with(&format!("{stem_lower}.")) {
            out.push(p);
        }
    }
    out.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    out
}

fn unique_dest_path(dest: &Path) -> PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let stem = dest
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = dest.extension().and_then(|e| e.to_str());
    let mut counter = 1u32;
    loop {
        let name = match ext {
            Some(e) => format!("{stem}.{counter}.{e}"),
            None => format!("{stem}.{counter}"),
        };
        let cand = dest.with_file_name(name);
        if !cand.exists() {
            return cand;
        }
        counter += 1;
    }
}

fn move_across_filesystems(src: &Path, dst: &Path) -> Result<()> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dst)?;
    std::fs::remove_file(src)?;
    Ok(())
}

pub fn cleanup_file(
    db: Option<&CatalogDB>,
    file_rec: &FileRecord,
    drive_mount: &Path,
    mode: &str,
    quarantine_dir: Option<&Path>,
    include_subtitles: bool,
) -> Result<CleanupResult> {
    let Some(target) = resolve_live_path(file_rec, drive_mount) else {
        bail!(
            "File is not currently mounted or missing on disk: {}/{}",
            drive_mount.display(),
            file_rec.rel_path
        );
    };

    let mount_resolved = drive_mount.canonicalize()?;
    let mut targets: Vec<(PathBuf, String, u64)> = vec![(
        target.clone(),
        file_rec.rel_path.clone(),
        std::fs::metadata(&target)?.len(),
    )];

    if include_subtitles && file_rec.category == "video" {
        for sub in find_companion_subtitles(&target) {
            if let Ok(sub_abs) = sub.canonicalize() {
                if let Ok(rel) = sub_abs.strip_prefix(&mount_resolved) {
                    let rel_posix = rel.to_string_lossy().replace('\\', "/");
                    let sz = std::fs::metadata(&sub_abs).map(|m| m.len()).unwrap_or(0);
                    targets.push((sub_abs, rel_posix, sz));
                }
            }
        }
    }

    let q_root = quarantine_dir
        .map(PathBuf::from)
        .unwrap_or_else(get_default_quarantine_dir);

    let mut removed_paths = Vec::new();
    let mut destination_paths = Vec::new();
    let mut bytes_freed = 0u64;

    for (disk_path, rel_posix, fsize) in targets {
        match mode {
            "quarantine" => {
                let raw_dest = q_root.join(&file_rec.drive_label).join(&rel_posix);
                let dest = unique_dest_path(&raw_dest);
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                move_across_filesystems(&disk_path, &dest)?;
                destination_paths.push(dest.to_string_lossy().to_string());
            }
            "trash" => {
                trash::delete(&disk_path)?;
            }
            "delete" => {
                std::fs::remove_file(&disk_path)?;
            }
            other => bail!("Unsupported cleanup mode: {other}"),
        }

        removed_paths.push(disk_path.to_string_lossy().to_string());
        bytes_freed += fsize;

        if let (Some(database), Some(did)) = (db, file_rec.drive_id) {
            if rel_posix == file_rec.rel_path {
                if let Some(fid) = file_rec.id {
                    let _ = database.delete_file_record(fid);
                }
            } else if let Some(sub_rec) = database.get_file_by_rel_path(did, &rel_posix) {
                if let Some(sid) = sub_rec.id {
                    let _ = database.delete_file_record(sid);
                }
            }
        }
    }

    Ok(CleanupResult {
        mode: mode.to_string(),
        removed_paths,
        destination_paths,
        bytes_freed,
    })
}
