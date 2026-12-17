use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};

use crate::checker::check_path_against_catalog;
use crate::config::{get_default_db_path, VERSION};
use crate::crawler::crawl_path;
use crate::db::CatalogDB;
use crate::drives::{list_mounted_drives, resolve_drive_for_path};
use crate::exporter::{export_check_report, export_duplicate_groups, export_file_rows};
use crate::models::{
    format_iso_timestamp, format_size, FileRecord, FileStatus, FileWithStatus, JobStatus,
    ScanOptions, ScanProgress, SyncProgress, TransferJob,
};
use crate::rclone::{
    annotate_remote_entries, check_remote_folder_dupes, index_downloaded_path, list_remote_path,
    list_remotes, run_rclone_transfer, split_remote_spec,
};
use crate::sync::sync_unique_files;

#[derive(Parser, Debug)]
#[command(
    name = "drivecrawl",
    version = VERSION,
    about = "Native GNOME (GTK4 + Libadwaita) hard drive media catalog, duplicate detector, and rclone sync tool."
)]
pub struct Cli {
    /// Path to SQLite catalog database (defaults to XDG data dir).
    #[arg(long, global = true)]
    pub db: Option<PathBuf>,

    /// Hidden automated screenshot export directory (used by release automation).
    #[arg(long, hide = true)]
    pub screenshot_dir: Option<PathBuf>,

    /// Optional local path to populate the Check tab during screenshot capture.
    #[arg(long, hide = true)]
    pub screenshot_check_path: Option<PathBuf>,

    /// Capture narrow mobile-sized GNOME screenshots (390x760) instead of desktop size.
    #[arg(long, hide = true)]
    pub screenshot_mobile: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Crawl a drive or folder and index every file into the persistent catalog.
    Scan(ScanArgs),
    /// Dry-run check a drive or folder against the offline catalog without modifying the DB.
    Check(CheckArgs),
    /// Copy ONLY unique (non-duplicate) files from a source drive/folder into a destination drive.
    Sync(SyncArgs),
    /// List cataloged drives (with online/offline status), storage stats, and mounted volumes.
    Drives,
    /// Show TV Series (with missing episode detection) and Movies across all cataloged drives.
    Library(LibraryArgs),
    /// List cross-drive exact and smart TV/Movie duplicate groups.
    Dupes(DupesArgs),
    /// Full-text search (FTS5) across all cataloged drives (mounted and offline).
    Search(SearchArgs),
    /// Export the file catalog or duplicate rows to CSV or JSON.
    Export(ExportArgs),
    /// Forget a drive from the catalog (does NOT touch disk files).
    RemoveDrive(RemoveDriveArgs),
    /// Browse rclone cloud remotes, check against cataloged drives, and transfer.
    Cloud(CloudCmd),
}

#[derive(Args, Debug)]
pub struct ScanArgs {
    pub path: PathBuf,
    #[arg(short, long)]
    pub label: Option<String>,
    #[arg(long)]
    pub skip_dev: bool,
    #[arg(short, long)]
    pub exclude: Vec<String>,
}

#[derive(Args, Debug)]
pub struct CheckArgs {
    pub path: PathBuf,
    #[arg(short, long)]
    pub label: Option<String>,
    #[arg(long)]
    pub case_sensitive: bool,
    #[arg(long)]
    pub include_empty: bool,
    #[arg(long)]
    pub skip_dev: bool,
    #[arg(long, default_value = "all")]
    pub only: String,
    #[arg(long)]
    pub export: Option<PathBuf>,
    #[arg(long, default_value_t = 100)]
    pub limit: usize,
}

#[derive(Args, Debug)]
pub struct SyncArgs {
    pub src: PathBuf,
    pub dest: PathBuf,
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub skip_dev: bool,
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub auto_index: bool,
}

#[derive(Args, Debug)]
pub struct LibraryArgs {
    /// Filter library type: all, tv, movies
    #[arg(short = 't', long = "type", default_value = "all")]
    pub kind: String,
    /// Show only TV series with missing episodes
    #[arg(long)]
    pub missing_only: bool,
}

#[derive(Args, Debug)]
pub struct DupesArgs {
    #[arg(short, long)]
    pub drive: Option<String>,
    #[arg(short, long, default_value = "all")]
    pub mode: String,
    #[arg(long)]
    pub case_sensitive: bool,
    #[arg(long)]
    pub include_empty: bool,
    #[arg(long)]
    pub within_drive: bool,
    #[arg(long)]
    pub export: Option<PathBuf>,
    #[arg(long, default_value_t = 40)]
    pub limit: usize,
}

#[derive(Args, Debug)]
pub struct SearchArgs {
    pub query: String,
    #[arg(short, long)]
    pub drive: Option<String>,
    #[arg(short = 't', long = "type", default_value = "all")]
    pub media_type: String,
    #[arg(long, default_value_t = 100)]
    pub limit: usize,
}

#[derive(Args, Debug)]
pub struct ExportArgs {
    pub output: PathBuf,
    #[arg(short, long)]
    pub drive: Option<String>,
    #[arg(long)]
    pub dupes_only: bool,
}

#[derive(Args, Debug)]
pub struct RemoveDriveArgs {
    pub label: String,
    #[arg(short, long)]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct CloudCmd {
    #[command(subcommand)]
    pub sub: CloudSubcommands,
}

#[derive(Subcommand, Debug)]
pub enum CloudSubcommands {
    /// List configured rclone remotes.
    Remotes,
    /// Check files on an rclone remote against your offline hard drive catalog.
    Check {
        remote_spec: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        recursive: bool,
        #[arg(long)]
        case_sensitive: bool,
        #[arg(long)]
        include_empty: bool,
        #[arg(long, default_value = "all")]
        only: String,
        #[arg(long)]
        export: Option<PathBuf>,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// Download from an rclone remote to a hard drive while skipping duplicates on other drives.
    Pull {
        remote_spec: String,
        local_dest: PathBuf,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        skip_existing: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(short, long, default_value_t = 4)]
        transfers: u32,
        #[arg(long, default_value = "")]
        bwlimit: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        auto_index: bool,
        /// Exempt files smaller than this size in MB from transfer (overrides saved setting).
        #[arg(long)]
        min_size_mb: Option<u32>,
    },
}

pub fn run_cli(cli: Cli) -> Result<i32> {
    let db_path = cli.db.unwrap_or_else(get_default_db_path);
    let Some(cmd) = cli.command else {
        return Ok(crate::gui::run_gui(
            Some(db_path),
            cli.screenshot_dir,
            cli.screenshot_check_path,
            cli.screenshot_mobile,
        ));
    };

    let db = CatalogDB::open(Some(&db_path))?;

    match cmd {
        Commands::Scan(args) => cmd_scan(&db, args)?,
        Commands::Check(args) => cmd_check(&db, args)?,
        Commands::Sync(args) => cmd_sync(&db, args)?,
        Commands::Drives => cmd_drives(&db),
        Commands::Library(args) => cmd_library(&db, args),
        Commands::Dupes(args) => cmd_dupes(&db, args)?,
        Commands::Search(args) => cmd_search(&db, args)?,
        Commands::Export(args) => cmd_export(&db, args)?,
        Commands::RemoveDrive(args) => cmd_remove_drive(&db, args)?,
        Commands::Cloud(c) => match c.sub {
            CloudSubcommands::Remotes => {
                let remotes = list_remotes()?;
                if remotes.is_empty() {
                    println!("No rclone remotes configured. Run 'rclone config' first.");
                } else {
                    for r in remotes {
                        println!("  ☁ {}  ({})", r.spec(), r.remote_type);
                    }
                }
            }
            CloudSubcommands::Check {
                remote_spec,
                recursive,
                case_sensitive,
                include_empty,
                only,
                export,
                limit,
            } => {
                let (remote, subpath) = split_remote_spec(&remote_spec)?;
                let s = db.get_settings();
                let cs = if case_sensitive { true } else { s.case_sensitive };
                let ignore_empty = if include_empty { false } else { s.ignore_empty_files };
                let mut entries = list_remote_path(&remote, &subpath, recursive, recursive)?;
                annotate_remote_entries(&db, &mut entries, cs, ignore_empty);

                let file_entries: Vec<_> = entries.iter().filter(|e| !e.is_dir).collect();
                let exact = file_entries
                    .iter()
                    .filter(|e| e.status == FileStatus::Exact)
                    .count();
                let media = file_entries
                    .iter()
                    .filter(|e| e.status == FileStatus::Media)
                    .count();
                let new_cnt = file_entries
                    .iter()
                    .filter(|e| e.status == FileStatus::Unique)
                    .count();
                println!(
                    "Cloud Check {remote}:{subpath} — Files: {} | Exact: {exact} | Same Media: {media} | New: {new_cnt}",
                    file_entries.len()
                );

                if let Some(out_path) = export {
                    let rows_exp: Vec<FileWithStatus> = file_entries
                        .iter()
                        .map(|e| {
                            let ext = Path::new(&e.name)
                                .extension()
                                .and_then(|x| x.to_str())
                                .map(|x| x.to_ascii_lowercase())
                                .unwrap_or_default();
                            let pdir = Path::new(&e.path)
                                .parent()
                                .map(|p| p.to_string_lossy().replace('\\', "/"))
                                .unwrap_or_default();
                            FileWithStatus {
                                file: FileRecord {
                                    id: None,
                                    drive_id: None,
                                    drive_label: e.remote.clone(),
                                    rel_path: e.path.clone(),
                                    parent_dir: pdir,
                                    name: e.name.clone(),
                                    ext: ext.clone(),
                                    category: crate::media_parser::classify_category(&ext)
                                        .to_string(),
                                    size_bytes: e.size_bytes,
                                    mtime: e.mtime,
                                    ctime: e.mtime,
                                    media: e.media.clone(),
                                    content_hash: None,
                                },
                                status: e.status,
                                matched_drives: e.matched_drive_labels(),
                            }
                        })
                        .collect();
                    export_file_rows(&rows_exp, &out_path, &format!("Cloud Check — {remote}:{subpath}"))?;
                    println!("Exported report to {}", out_path.display());
                }

                for e in entries.iter().filter(|e| match only.as_str() {
                    "dupes" => matches!(e.status, FileStatus::Exact | FileStatus::Media),
                    "exact" => e.status == FileStatus::Exact,
                    "media" => e.status == FileStatus::Media,
                    "new" => e.status == FileStatus::Unique,
                    _ => true,
                }).take(limit) {
                    let drives = e.matched_drive_labels().join(", ");
                    println!(
                        "  [{:<6}] {:<48} {:>10}  {}",
                        e.status.as_str().to_uppercase(),
                        e.path,
                        if e.is_dir {
                            "—".to_string()
                        } else {
                            format_size(e.size_bytes)
                        },
                        if drives.is_empty() { "—" } else { &drives }
                    );
                }
            }
            CloudSubcommands::Pull {
                remote_spec,
                local_dest,
                skip_existing,
                dry_run,
                transfers,
                bwlimit,
                auto_index,
                min_size_mb,
            } => {
                let (remote, subpath) = split_remote_spec(&remote_spec)?;
                let s = db.get_settings();
                let min_size_bytes = match min_size_mb {
                    Some(0) => 0,
                    Some(mb) => mb as u64 * 1024 * 1024,
                    None => s.rclone_min_size_bytes(),
                };
                let eff_bw = if bwlimit.is_empty() {
                    s.rclone_bwlimit.clone()
                } else {
                    bwlimit
                };

                let parent_sub = Path::new(&subpath)
                    .parent()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                let target_name = Path::new(&subpath)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();

                let mut is_dir = subpath.is_empty();
                let mut size_bytes = 0u64;
                let mut exclude_rels = Vec::new();

                if !subpath.is_empty() {
                    let mut siblings = list_remote_path(&remote, &parent_sub, false, false)?;
                    if let Some(pos) = siblings.iter().position(|x| x.name == target_name) {
                        is_dir = siblings[pos].is_dir;
                        size_bytes = siblings[pos].size_bytes;
                        if !is_dir && min_size_bytes > 0 && size_bytes < min_size_bytes {
                            println!(
                                "Skipped '{}' — size {} is below minimum threshold ({}).",
                                siblings[pos].name,
                                format_size(size_bytes),
                                format_size(min_size_bytes)
                            );
                            return Ok(0);
                        }
                        if !is_dir && skip_existing {
                            annotate_remote_entries(
                                &db,
                                &mut siblings[pos..=pos],
                                s.case_sensitive,
                                s.ignore_empty_files,
                            );
                            if matches!(siblings[pos].status, FileStatus::Exact | FileStatus::Media)
                            {
                                println!(
                                    "Skipped '{}' — already present on: {}",
                                    siblings[pos].name,
                                    siblings[pos].matched_drive_labels().join(", ")
                                );
                                return Ok(0);
                            }
                        }
                    }
                }

                if is_dir && skip_existing {
                    let folder_entries = check_remote_folder_dupes(
                        &db,
                        &remote,
                        &subpath,
                        s.case_sensitive,
                        s.ignore_empty_files,
                    )?;
                    let base_prefix = subpath.trim_matches('/');
                    for fe in folder_entries {
                        if matches!(fe.status, FileStatus::Exact | FileStatus::Media) {
                            let rel = if !base_prefix.is_empty()
                                && fe.path.starts_with(&format!("{base_prefix}/"))
                            {
                                fe.path[base_prefix.len() + 1..].to_string()
                            } else {
                                fe.path
                            };
                            exclude_rels.push(rel);
                        } else {
                            size_bytes += fe.size_bytes;
                        }
                    }
                    if !exclude_rels.is_empty() {
                        println!(
                            "Skipping {} file(s) already present on cataloged drives.",
                            exclude_rels.len()
                        );
                    }
                }

                let final_dest = if !is_dir && local_dest.is_dir() {
                    local_dest.join(&target_name)
                } else {
                    local_dest
                };

                let mut job = TransferJob {
                    id: "cli".to_string(),
                    remote_spec: remote,
                    remote_path: subpath,
                    is_dir,
                    local_dest: final_dest.to_string_lossy().to_string(),
                    size_bytes,
                    status: JobStatus::Queued,
                    progress: Default::default(),
                    error: String::new(),
                    matched_drives: Vec::new(),
                    indexed_count: 0,
                };
                run_rclone_transfer(
                    &mut job,
                    transfers,
                    &eff_bw,
                    if exclude_rels.is_empty() {
                        None
                    } else {
                        Some(&exclude_rels)
                    },
                    min_size_bytes,
                    dry_run,
                    Some(|j: &TransferJob| {
                        eprint!(
                            "\r  {:.1}% ({} / {})   ",
                            j.progress.percent,
                            format_size(j.progress.bytes_done),
                            format_size(j.progress.total_bytes)
                        );
                    }),
                    None,
                )?;
                eprintln!();
                if job.status != JobStatus::Completed {
                    eprintln!("Transfer {:?}: {}", job.status, job.error);
                    return Ok(1);
                }
                let indexed = if auto_index && !dry_run {
                    index_downloaded_path(&db, &final_dest)?
                } else {
                    0
                };
                println!(
                    "✓ Transfer complete → {} (auto-indexed {} file(s))",
                    final_dest.display(),
                    indexed
                );
            }
        },
    }

    Ok(0)
}

fn cmd_scan(db: &CatalogDB, args: ScanArgs) -> Result<()> {
    let resolved = args.path.canonicalize()?;
    let mounted = resolve_drive_for_path(&resolved);
    let resolved_str = resolved.to_string_lossy().to_string();
    let is_root = mounted
        .as_ref()
        .is_some_and(|m| resolved_str.trim_end_matches('/') == m.mount_point.trim_end_matches('/'));
    let drive_label = args.label.unwrap_or_else(|| {
        if is_root {
            mounted
                .as_ref()
                .map(|m| m.display_name())
                .unwrap_or_else(|| "Drive".to_string())
        } else {
            resolved
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Drive")
                .to_string()
        }
    });
    let uuid = if is_root {
        mounted.as_ref().map(|m| m.uuid.clone()).unwrap_or_default()
    } else {
        String::new()
    };
    let mount_point = if is_root {
        mounted
            .as_ref()
            .map(|m| m.mount_point.clone())
            .unwrap_or(resolved_str)
    } else {
        resolved_str
    };
    let fs_type = mounted.as_ref().map(|m| m.fs_type.clone()).unwrap_or_default();
    let total_bytes = mounted.as_ref().map(|m| m.total_bytes).unwrap_or(0);
    let free_bytes = mounted.as_ref().map(|m| m.free_bytes).unwrap_or(0);

    let started = Instant::now();
    let opts = ScanOptions {
        skip_dev_hidden: args.skip_dev,
        stay_on_filesystem: true,
        extra_excludes: args.exclude,
    };
    let (files, warnings) = crawl_path(
        &resolved,
        &drive_label,
        &opts,
        Some(|p: ScanProgress| {
            eprint!(
                "\r  Scanning {}: {} files ({})   ",
                drive_label,
                p.files_scanned,
                format_size(p.bytes_scanned)
            );
        }),
        None,
    )?;
    eprintln!();

    let s = db.get_settings();
    let drive = db.save_scan(
        &drive_label,
        &mount_point,
        &uuid,
        &fs_type,
        total_bytes,
        free_bytes,
        &files,
        true,
    )?;
    let (exact_cnt, media_cnt) = db.count_drive_duplicates(
        drive.id,
        s.case_sensitive,
        s.ignore_empty_files,
        s.include_within_drive,
    );

    println!(
        "Scan Complete in {:.2}s — Drive: {} | Files: {} ({}) | Exact Dupes: {} | Same Media: {}",
        started.elapsed().as_secs_f64(),
        drive.label,
        drive.file_count,
        format_size(drive.total_file_bytes),
        exact_cnt,
        media_cnt
    );
    if !warnings.is_empty() {
        println!("Warnings ({}): {}", warnings.len(), warnings[0]);
    }
    Ok(())
}

fn cmd_check(db: &CatalogDB, args: CheckArgs) -> Result<()> {
    let s = db.get_settings();
    let cs = if args.case_sensitive { true } else { s.case_sensitive };
    let ignore_empty = if args.include_empty { false } else { s.ignore_empty_files };
    let opts = ScanOptions::new(args.skip_dev);

    let report = check_path_against_catalog(
        db,
        &args.path,
        args.label.as_deref(),
        &opts,
        cs,
        ignore_empty,
        true,
        None::<fn(ScanProgress)>,
        None,
    )?;

    println!(
        "Check Drive Report ({}) in {:.2}s — Total: {} ({}) | Exact: {} ({}) | Same Media: {} ({}) | Unique: {} ({})",
        report.target_label,
        report.duration_seconds,
        report.total_files(),
        format_size(report.total_bytes()),
        report.exact_count(),
        format_size(report.exact_bytes()),
        report.media_count(),
        format_size(report.media_bytes()),
        report.unique_count(),
        format_size(report.unique_bytes()),
    );

    if let Some(exp) = &args.export {
        export_check_report(&report, exp)?;
        println!("Exported check report to {}", exp.display());
    }

    for row in report
        .rows
        .iter()
        .filter(|r| match args.only.as_str() {
            "dupes" => matches!(r.status, FileStatus::Exact | FileStatus::Media),
            "exact" => r.status == FileStatus::Exact,
            "media" => r.status == FileStatus::Media,
            "unique" => r.status == FileStatus::Unique,
            _ => true,
        })
        .take(args.limit)
    {
        let drives = row.matched_drive_labels().join(", ");
        println!(
            "  [{:<6}] {:<48} {:>10}  {}",
            row.status.as_str().to_uppercase(),
            row.file.rel_path,
            format_size(row.file.size_bytes),
            if drives.is_empty() { "—" } else { &drives }
        );
    }
    Ok(())
}

fn cmd_sync(db: &CatalogDB, args: SyncArgs) -> Result<()> {
    let s = db.get_settings();
    let report = sync_unique_files(
        db,
        &args.src,
        &args.dest,
        &ScanOptions::new(args.skip_dev),
        s.case_sensitive,
        s.ignore_empty_files,
        args.dry_run,
        args.auto_index,
        Some(|p: SyncProgress| {
            if !p.current_file.is_empty() {
                eprint!("\r  Copying {}/{}: {}   ", p.files_copied + 1, p.total_to_copy, p.current_file);
            }
        }),
        None,
    )?;
    eprintln!();
    println!(
        "{}Complete — Copied: {} ({}) | Skipped Dupes: {} | Skipped Already in Dest: {} | Auto-indexed: {}",
        if report.dry_run { "[DRY RUN] " } else { "" },
        report.files_copied,
        format_size(report.bytes_copied),
        report.files_skipped_dupes,
        report.files_skipped_existing_dest,
        report.auto_indexed_count
    );
    Ok(())
}

fn cmd_drives(db: &CatalogDB) {
    let mounted = list_mounted_drives();
    let cataloged = db.list_drives();
    let stats = db.get_storage_stats();

    println!(
        "Catalog Summary: {} drives | {} files ({}) | {} TV eps | {} movies | {} dupe groups (reclaimable {})",
        stats.drive_count,
        stats.total_files,
        format_size(stats.total_bytes),
        stats.tv_episodes,
        stats.movies,
        stats.duplicate_groups,
        format_size(stats.reclaimable_bytes),
    );
    println!("Cataloged Drives:");
    for d in cataloged {
        let online = mounted
            .iter()
            .any(|m| (!d.uuid.is_empty() && m.uuid == d.uuid) || m.mount_point == d.mount_point);
        println!(
            "  {} {} — {} files ({}) | {} | Scanned {}",
            if online { "● Mounted" } else { "○ Offline" },
            d.label,
            d.file_count,
            format_size(d.total_file_bytes),
            d.mount_point,
            format_iso_timestamp(&d.last_scanned_at)
        );
    }
}

fn cmd_library(db: &CatalogDB, args: LibraryArgs) {
    if args.kind == "all" || args.kind == "tv" {
        let series = db.get_tv_series_library();
        println!("TV Series Library ({} shows):", series.len());
        for s in series {
            if args.missing_only && s.missing_count == 0 {
                continue;
            }
            println!(
                "  📺 {} — {} eps across {} season(s) ({}) | Missing: {} | Drives: {}",
                s.display_title,
                s.total_episodes,
                s.seasons.len(),
                format_size(s.total_bytes),
                s.missing_count,
                s.drives.join(", ")
            );
            for sn in &s.seasons {
                if !sn.missing_episodes.is_empty() {
                    let miss: Vec<String> = sn.missing_episodes.iter().map(|e| format!("E{e:02}")).collect();
                    println!("     Season {:02} missing: {}", sn.season, miss.join(", "));
                }
            }
        }
    }
    if !args.missing_only && (args.kind == "all" || args.kind == "movies") {
        let movies = db.get_movies_library();
        println!("Movies Library ({} titles):", movies.len());
        for m in movies {
            println!(
                "  🎬 {} ({}) — {} copy(s) · {} · {} · Drives: {}",
                m.title,
                m.year.map(|y| y.to_string()).unwrap_or_else(|| "—".to_string()),
                m.copy_count,
                m.best_quality,
                format_size(m.total_bytes),
                m.drives.join(", ")
            );
        }
    }
}

fn cmd_dupes(db: &CatalogDB, args: DupesArgs) -> Result<()> {
    let s = db.get_settings();
    let cs = if args.case_sensitive { true } else { s.case_sensitive };
    let ignore_empty = if args.include_empty { false } else { s.ignore_empty_files };
    let drive_id = match args.drive {
        Some(ref lbl) => {
            let d = db
                .get_drive_by_label(lbl)
                .ok_or_else(|| anyhow::anyhow!("Drive not found in catalog: {lbl}"))?;
            Some(d.id)
        }
        None => None,
    };

    let groups = db.list_duplicate_groups(
        &args.mode,
        drive_id,
        cs,
        ignore_empty,
        args.within_drive,
        "",
    );
    if let Some(exp) = &args.export {
        export_duplicate_groups(&groups, exp)?;
        println!("Exported {} duplicate groups to {}", groups.len(), exp.display());
    }
    let reclaim: u64 = groups.iter().map(|g| g.reclaimable_bytes()).sum();
    println!(
        "{} duplicate group(s) · Reclaimable: {}",
        groups.len(),
        format_size(reclaim)
    );
    for g in groups.iter().take(args.limit) {
        println!("  [{:?}] {} ({} copies)", g.match_kind, g.title, g.files.len());
        for f in &g.files {
            println!("     - {}:/{} ({})", f.drive_label, f.rel_path, format_size(f.size_bytes));
        }
    }
    Ok(())
}

fn cmd_search(db: &CatalogDB, args: SearchArgs) -> Result<()> {
    let s = db.get_settings();
    let drive_id = match args.drive {
        Some(ref lbl) => {
            let d = db
                .get_drive_by_label(lbl)
                .ok_or_else(|| anyhow::anyhow!("Drive not found: {lbl}"))?;
            Some(d.id)
        }
        None => None,
    };
    let mt = if args.media_type == "all" {
        None
    } else {
        Some(args.media_type.as_str())
    };
    let rows = db.query_files(
        drive_id,
        None,
        true,
        &args.query,
        mt,
        "all",
        s.case_sensitive,
        s.ignore_empty_files,
        s.include_within_drive,
        "name",
        false,
        args.limit,
        0,
    );
    println!("Found {} match(es) for '{}':", rows.len(), args.query);
    for r in rows {
        println!(
            "  [{:<6}] {}:/{} ({})",
            r.status.as_str().to_uppercase(),
            r.file.drive_label,
            r.file.rel_path,
            format_size(r.file.size_bytes)
        );
    }
    Ok(())
}

fn cmd_export(db: &CatalogDB, args: ExportArgs) -> Result<()> {
    let s = db.get_settings();
    let drive_id = match args.drive {
        Some(ref lbl) => {
            let d = db
                .get_drive_by_label(lbl)
                .ok_or_else(|| anyhow::anyhow!("Drive not found: {lbl}"))?;
            Some(d.id)
        }
        None => None,
    };
    let rows = db.query_files(
        drive_id,
        None,
        true,
        "",
        None,
        if args.dupes_only { "dupes" } else { "all" },
        s.case_sensitive,
        s.ignore_empty_files,
        s.include_within_drive,
        "name",
        false,
        500_000,
        0,
    );
    export_file_rows(&rows, &args.output, "DriveCrawl Catalog Export")?;
    println!("Exported {} row(s) to {}", rows.len(), args.output.display());
    Ok(())
}

fn cmd_remove_drive(db: &CatalogDB, args: RemoveDriveArgs) -> Result<()> {
    let d = db
        .get_drive_by_label(&args.label)
        .ok_or_else(|| anyhow::anyhow!("Drive not found in catalog: {}", args.label))?;
    if !args.yes {
        println!("Pass --yes to confirm removing '{}' ({} files) from catalog.", d.label, d.file_count);
        return Ok(());
    }
    db.remove_drive(d.id)?;
    println!("Removed '{}' from catalog.", d.label);
    Ok(())
}
