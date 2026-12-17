use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use tempfile::TempDir;

use drivecrawl::actions::{
    cleanup_file, compute_blake3, compute_quick_fingerprint, find_companion_subtitles,
    verify_pair_hashes,
};
use drivecrawl::checker::check_path_against_catalog;
use drivecrawl::crawler::crawl_path;
use drivecrawl::db::CatalogDB;
use drivecrawl::exporter::{
    export_check_report, export_duplicate_groups, export_file_rows, export_series_library_json,
};
use drivecrawl::media_parser::{classify_category, parse_media};
use drivecrawl::models::{FileRecord, FileStatus, JobStatus, MatchKind, MediaInfo, ScanOptions, TransferJob};
use drivecrawl::rclone::{
    annotate_remote_entries, build_remote_tree, parse_lsjson_entries, parse_rclone_json_log_line,
    parse_remotes_output, run_rclone_transfer,
};
use drivecrawl::sync::sync_unique_files;

fn make_file(path: &Path, content: &[u8]) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    let mut f = File::create(path).unwrap();
    f.write_all(content).unwrap();
}

#[test]
fn test_media_parser_tv_movie_quality_and_subtitle_isolation() {
    let ep = parse_media(
        "Breaking.Bad.S01E02.1080p.BluRay.x265.mkv",
        "TV/Breaking Bad/Season 1",
        "video",
    );
    assert_eq!(ep.media_type, "tv");
    assert_eq!(ep.season, Some(1));
    assert_eq!(ep.episode, Some(2));
    assert_eq!(ep.resolution.as_deref(), Some("1080p"));
    assert_eq!(ep.codec.as_deref(), Some("x265"));
    assert_eq!(ep.source.as_deref(), Some("BluRay"));
    assert_eq!(ep.media_key.as_deref(), Some("tv:breaking bad:s01e02"));

    // 1x03 format
    let ep_x = parse_media("The.Office.2x05.720p.WEB-DL.mp4", "", "video");
    assert_eq!(ep_x.media_type, "tv");
    assert_eq!(ep_x.season, Some(2));
    assert_eq!(ep_x.episode, Some(5));
    assert_eq!(ep_x.resolution.as_deref(), Some("720p"));
    assert_eq!(ep_x.source.as_deref(), Some("WEB-DL"));

    // Multi-episode
    let ep_multi = parse_media("Severance.S02E01E02.2160p.WEB-DL.mkv", "", "video");
    assert_eq!(ep_multi.media_type, "tv");
    assert_eq!(ep_multi.season, Some(2));
    assert_eq!(ep_multi.episode, Some(1));
    assert_eq!(ep_multi.episode_end, Some(2));
    assert_eq!(ep_multi.resolution.as_deref(), Some("2160p"));

    // Folder fallback: Show/Season 01/S01E01.mkv
    let ep_folder = parse_media("S01E04.mkv", "Andor/Season 01", "video");
    assert_eq!(ep_folder.media_type, "tv");
    assert_eq!(ep_folder.media_key.as_deref(), Some("tv:andor:s01e04"));

    // Episode-only inside Season folder
    let ep_only = parse_media("03 - Pilot.mkv", "Fargo/Season 02", "video");
    assert_eq!(ep_only.media_type, "tv");
    assert_eq!(ep_only.season, Some(2));
    assert_eq!(ep_only.episode, Some(3));
    assert_eq!(ep_only.media_key.as_deref(), Some("tv:fargo:s02e03"));

    // Movie with year in title
    let mov = parse_media("Blade.Runner.2049.2017.2160p.BluRay.x265.mkv", "Movies", "video");
    assert_eq!(mov.media_type, "movie");
    assert_eq!(mov.year, Some(2017));
    assert_eq!(mov.media_key.as_deref(), Some("movie:blade runner 2049:2017"));

    // Subtitles NEVER produce a media_key (never collide with videos)
    assert_eq!(classify_category("srt"), "subtitle");
    let sub = parse_media("Breaking.Bad.S01E02.1080p.srt", "TV/Breaking Bad", "subtitle");
    assert_eq!(sub.media_key, None);
    let sub_ass = parse_media("Blade.Runner.2049.2017.ass", "", "subtitle");
    assert_eq!(sub_ass.media_key, None);
}

#[test]
fn test_crawler_exclusions_symlink_loop_dev_toggle_and_cancel() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    make_file(&root.join("Shows/Show.S01E01.mkv"), b"video-data");
    make_file(&root.join("$RECYCLE.BIN/deleted.mkv"), b"junk");
    make_file(&root.join(".Trash-1000/old.mkv"), b"junk");
    make_file(&root.join("Shows/.DS_Store"), b"mac");
    make_file(&root.join("Shows/Thumbs.db"), b"win");
    make_file(&root.join("Repo/.git/config"), b"git");
    make_file(&root.join(".hidden_file.txt"), b"hid");

    // Symlink cycle must not hang or duplicate
    let _ = symlink(root.join("Shows"), root.join("Shows/loop_back"));

    let opts_keep_dev = ScanOptions {
        skip_dev_hidden: false,
        stay_on_filesystem: true,
        extra_excludes: vec![],
    };
    let (files, _) = crawl_path::<fn(_)>(root, "TestDrive", &opts_keep_dev, None, None).unwrap();
    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    assert!(names.contains(&"Show.S01E01.mkv"));
    assert!(names.contains(&".hidden_file.txt"));
    assert!(names.contains(&"config"));
    assert!(!names.contains(&"deleted.mkv"));
    assert!(!names.contains(&"old.mkv"));
    assert!(!names.contains(&".DS_Store"));
    assert!(!names.contains(&"Thumbs.db"));

    // Skip dev/hidden excludes .git and dotfiles
    let opts_skip_dev = ScanOptions {
        skip_dev_hidden: true,
        stay_on_filesystem: true,
        extra_excludes: vec![],
    };
    let (files_clean, _) =
        crawl_path::<fn(_)>(root, "TestDrive", &opts_skip_dev, None, None).unwrap();
    let names_clean: Vec<&str> = files_clean.iter().map(|f| f.name.as_str()).collect();
    assert!(names_clean.contains(&"Show.S01E01.mkv"));
    assert!(!names_clean.contains(&".hidden_file.txt"));
    assert!(!names_clean.contains(&"config"));

    // Cancel flag stops crawl cleanly
    let cancel = AtomicBool::new(true);
    let (files_cancel, _) =
        crawl_path::<fn(_)>(root, "TestDrive", &opts_keep_dev, None, Some(&cancel)).unwrap();
    assert!(files_cancel.is_empty());
}

#[test]
fn test_db_matching_fts5_library_missing_episodes_stats_and_uuid_remount() {
    let tmp = TempDir::new().unwrap();
    let db = CatalogDB::open(Some(&tmp.path().join("catalog.db"))).unwrap();

    let drive_a_dir = tmp.path().join("driveA");
    let drive_b_dir = tmp.path().join("driveB");

    // Drive A: Breaking Bad S01E01 + S01E03 (gap E02!) + Inception + notes.txt + empty.bin
    make_file(
        &drive_a_dir.join("TV/Breaking Bad/Breaking.Bad.S01E01.1080p.WEB-DL.mkv"),
        b"ep1-web",
    );
    make_file(
        &drive_a_dir.join("TV/Breaking Bad/Breaking.Bad.S01E03.1080p.WEB-DL.mkv"),
        b"ep3-web",
    );
    make_file(
        &drive_a_dir.join("Movies/Inception (2010) 1080p.mkv"),
        b"movie-data-here",
    );
    make_file(&drive_a_dir.join("Docs/Notes.TXT"), b"hello-world");
    make_file(&drive_a_dir.join("Docs/empty.bin"), b"");

    // Drive B: Smart media dupe of S01E01 (720p BluRay), exact CI dupe Notes.txt, unique S02E01, zero-byte empty.bin
    make_file(
        &drive_b_dir.join("Shows/Breaking.Bad.S01E01.720p.BluRay.x265.mkv"),
        b"ep1-720p-smaller",
    );
    make_file(&drive_b_dir.join("Archive/notes.txt"), b"hello-world");
    make_file(
        &drive_b_dir.join("Shows/Severance.S02E01.2160p.mkv"),
        b"sev-s2e1",
    );
    make_file(&drive_b_dir.join("Archive/empty.bin"), b"");

    let opts = ScanOptions::new(false);
    let (mut files_a, _) = crawl_path::<fn(_)>(
        &drive_a_dir,
        "MediaVault_A",
        &opts,
        None,
        None,
    )
    .unwrap();
    files_a.iter_mut().for_each(|f| {
        if f.name == "Notes.TXT" {
            f.content_hash = Some("cached-hash-preserve".to_string());
        }
    });
    let drv_a = db
        .save_scan(
            "MediaVault_A",
            &drive_a_dir.to_string_lossy(),
            "UUID-AAAA-1111",
            "ext4",
            10_000_000,
            5_000_000,
            &files_a,
            true,
        )
        .unwrap();

    let (files_b, _) =
        crawl_path::<fn(_)>(&drive_b_dir, "MediaVault_B", &opts, None, None).unwrap();
    let _drv_b = db
        .save_scan(
            "MediaVault_B",
            &drive_b_dir.to_string_lossy(),
            "UUID-BBBB-2222",
            "ntfs",
            10_000_000,
            5_000_000,
            &files_b,
            true,
        )
        .unwrap();

    // FTS5 search for Severance
    let found = db.query_files(
        None, None, true, "Severance", None, "all", false, true, false, "name", false, 50, 0,
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].file.name, "Severance.S02E01.2160p.mkv");
    assert_eq!(found[0].status, FileStatus::Unique);

    // Duplicate groups: ignore 0-byte -> empty.bin NOT grouped; Notes.TXT IS exact dupe CI
    let groups_ci = db.list_duplicate_groups("all", None, false, true, false, "");
    assert!(groups_ci
        .iter()
        .any(|g| g.match_kind == MatchKind::Exact && g.title.eq_ignore_ascii_case("notes.txt")));
    assert!(!groups_ci.iter().any(|g| g.title == "empty.bin"));
    assert!(groups_ci
        .iter()
        .any(|g| g.match_kind == MatchKind::Media && g.group_key == "tv:breaking bad:s01e01"));

    // Case-sensitive disables Notes.TXT == notes.txt
    let groups_cs = db.list_duplicate_groups("exact", None, true, true, false, "");
    assert!(!groups_cs
        .iter()
        .any(|g| g.title.eq_ignore_ascii_case("notes.txt")));

    // Including 0-byte groups empty.bin
    let groups_zero = db.list_duplicate_groups("exact", None, false, false, false, "");
    assert!(groups_zero.iter().any(|g| g.title == "empty.bin"));

    // TV Series & Missing Episode Library detects missing E02 in Breaking Bad Season 1!
    let series = db.get_tv_series_library();
    let bb = series
        .iter()
        .find(|s| s.norm_title == "breaking bad")
        .expect("Breaking Bad series found");
    assert_eq!(bb.missing_count, 1);
    assert_eq!(bb.duplicate_episodes, 1);
    assert_eq!(bb.seasons[0].missing_episodes, vec![2]);

    // Movies library
    let movies = db.get_movies_library();
    assert!(movies.iter().any(|m| m.media_key == "movie:inception:2010"));

    // Storage stats
    let stats = db.get_storage_stats();
    assert_eq!(stats.drive_count, 2);
    assert!(stats.total_files >= 7);
    assert!(stats.tv_episodes >= 3);
    assert_eq!(stats.movies, 1);

    // UUID remount at different mount_point updates mount_point cleanly and preserves cached hash
    let (mut rescan_a, _) =
        crawl_path::<fn(_)>(&drive_a_dir, "MediaVault_A", &opts, None, None).unwrap();
    for f in &mut rescan_a {
        f.content_hash = None;
    }
    let remounted_a = db
        .save_scan(
            "MediaVault_A",
            "/run/media/austin/MediaVault_A_NEW",
            "UUID-AAAA-1111",
            "ext4",
            10_000_000,
            5_000_000,
            &rescan_a,
            true,
        )
        .unwrap();
    assert_eq!(remounted_a.id, drv_a.id);
    assert_eq!(
        remounted_a.mount_point,
        "/run/media/austin/MediaVault_A_NEW"
    );
    let rec_notes = db
        .get_file_by_rel_path(drv_a.id, "Docs/Notes.TXT")
        .unwrap();
    assert_eq!(
        rec_notes.content_hash.as_deref(),
        Some("cached-hash-preserve")
    );
}

#[test]
fn test_checker_and_deduplicated_sync() {
    let tmp = TempDir::new().unwrap();
    let db = CatalogDB::open(Some(&tmp.path().join("catalog.db"))).unwrap();

    let catalog_src = tmp.path().join("cataloged");
    make_file(&catalog_src.join("Show.S01E01.1080p.mkv"), b"show-e1-web");
    make_file(&catalog_src.join("ExactCopy.bin"), b"1234567890");

    let opts = ScanOptions::new(false);
    let (cat_files, _) = crawl_path::<fn(_)>(&catalog_src, "ExistingDrive", &opts, None, None).unwrap();
    db.save_scan(
        "ExistingDrive",
        &catalog_src.to_string_lossy(),
        "",
        "ext4",
        1000,
        500,
        &cat_files,
        false,
    )
    .unwrap();

    let incoming = tmp.path().join("incoming_usb");
    make_file(&incoming.join("Show.S01E01.720p.mkv"), b"show-e1-720"); // Smart media dupe
    make_file(&incoming.join("exactcopy.bin"), b"1234567890"); // Exact CI dupe
    make_file(&incoming.join("Sub/Show.S01E02.1080p.mkv"), b"show-e2-new"); // Unique!
    make_file(&incoming.join("Readme.txt"), b"keep-me"); // Unique!

    // Dry-run check does not add drive to catalog
    let report = check_path_against_catalog::<fn(_)>(
        &db,
        &incoming,
        Some("USB_Incoming"),
        &opts,
        false,
        true,
        true,
        None,
        None,
    )
    .unwrap();
    assert_eq!(report.total_files(), 4);
    assert_eq!(report.exact_count(), 1);
    assert_eq!(report.media_count(), 1);
    assert_eq!(report.unique_count(), 2);
    assert_eq!(db.list_drives().len(), 1);

    // Sync dry-run does not create destination files
    let dest_dir = tmp.path().join("synced_vault");
    let dry_sync = sync_unique_files::<fn(_)>(
        &db,
        &incoming,
        &dest_dir,
        &opts,
        false,
        true,
        true,
        false,
        None,
        None,
    )
    .unwrap();
    assert_eq!(dry_sync.files_copied, 2);
    assert_eq!(dry_sync.files_skipped_dupes, 2);
    assert!(!dest_dir.join("Sub/Show.S01E02.1080p.mkv").exists());

    // Real sync copies ONLY unique files
    let real_sync = sync_unique_files::<fn(_)>(
        &db,
        &incoming,
        &dest_dir,
        &opts,
        false,
        true,
        false,
        false,
        None,
        None,
    )
    .unwrap();
    assert_eq!(real_sync.files_copied, 2);
    assert_eq!(real_sync.files_skipped_dupes, 2);
    assert!(dest_dir.join("Sub/Show.S01E02.1080p.mkv").exists());
    assert!(dest_dir.join("Readme.txt").exists());
    assert!(!dest_dir.join("Show.S01E01.720p.mkv").exists());
    assert!(!dest_dir.join("exactcopy.bin").exists());
}

#[test]
fn test_actions_blake3_quarantine_delete_and_exporters() {
    let tmp = TempDir::new().unwrap();
    let db = CatalogDB::open(Some(&tmp.path().join("catalog.db"))).unwrap();
    let drive_dir = tmp.path().join("drv");
    let vid = drive_dir.join("Movies/Dune.2021.1080p.mkv");
    let sub = drive_dir.join("Movies/Dune.2021.1080p.en.srt");
    let clone = drive_dir.join("Backup/Dune.copy.mkv");
    let diff = drive_dir.join("Backup/Other.mkv");

    let big_payload = vec![b'A'; 262_144];
    make_file(&vid, &big_payload);
    make_file(&sub, b"1\n00:00:01,000 --> 00:00:02,000\nHi\n");
    make_file(&clone, &big_payload);
    make_file(&diff, &[b'B'; 262_144]);

    let h1 = compute_blake3(&vid).unwrap();
    let h2 = compute_blake3(&clone).unwrap();
    assert_eq!(h1.len(), 64);
    assert_eq!(h1, h2);
    assert_eq!(
        compute_quick_fingerprint(&vid).unwrap(),
        compute_quick_fingerprint(&clone).unwrap()
    );

    let (files, _) =
        crawl_path::<fn(_)>(&drive_dir, "TestDrv", &ScanOptions::new(false), None, None).unwrap();
    let drv = db
        .save_scan(
            "TestDrv",
            &drive_dir.to_string_lossy(),
            "",
            "ext4",
            10_000_000,
            5_000_000,
            &files,
            false,
        )
        .unwrap();

    let mut rec_vid = db
        .get_file_by_rel_path(drv.id, "Movies/Dune.2021.1080p.mkv")
        .unwrap();
    let mut rec_clone = db
        .get_file_by_rel_path(drv.id, "Backup/Dune.copy.mkv")
        .unwrap();
    let mut rec_diff = db
        .get_file_by_rel_path(drv.id, "Backup/Other.mkv")
        .unwrap();

    let (_, _, same) =
        verify_pair_hashes(Some(&db), &mut rec_vid, &vid, &mut rec_clone, &clone).unwrap();
    assert!(same);
    let (_, _, same2) =
        verify_pair_hashes(Some(&db), &mut rec_vid, &vid, &mut rec_diff, &diff).unwrap();
    assert!(!same2);

    // Companion subtitle discovery
    let companions = find_companion_subtitles(&vid);
    assert_eq!(companions.len(), 1);
    assert_eq!(companions[0], sub);

    // Quarantine moves video + companion subtitle cleanly & deletes catalog row
    let q_dir = tmp.path().join("quarantine");
    let q_res = cleanup_file(
        Some(&db),
        &rec_vid,
        &drive_dir,
        "quarantine",
        Some(&q_dir),
        true,
    )
    .unwrap();
    assert_eq!(q_res.removed_paths.len(), 2);
    assert!(!vid.exists());
    assert!(!sub.exists());
    assert!(q_dir.join("TestDrv/Movies/Dune.2021.1080p.mkv").exists());
    assert!(db
        .get_file_by_rel_path(drv.id, "Movies/Dune.2021.1080p.mkv")
        .is_none());

    // Permanent delete removes clone
    let d_res =
        cleanup_file(Some(&db), &rec_clone, &drive_dir, "delete", None, false).unwrap();
    assert_eq!(d_res.removed_paths.len(), 1);
    assert!(!clone.exists());

    // Exporters (CSV + JSON)
    let rows = db.query_files(
        None, None, true, "", None, "all", false, true, false, "name", false, 100, 0,
    );
    let csv_out = tmp.path().join("catalog.csv");
    let json_out = tmp.path().join("catalog.json");
    export_file_rows(&rows, &csv_out, "Test").unwrap();
    export_file_rows(&rows, &json_out, "Test").unwrap();
    assert!(fs::metadata(&csv_out).unwrap().len() > 10);
    assert!(fs::metadata(&json_out).unwrap().len() > 10);

    let rep = check_path_against_catalog::<fn(_)>(
        &db,
        &drive_dir,
        None,
        &ScanOptions::new(false),
        false,
        true,
        false,
        None,
        None,
    )
    .unwrap();
    let rep_csv = tmp.path().join("check.csv");
    export_check_report(&rep, &rep_csv).unwrap();
    assert!(fs::metadata(&rep_csv).unwrap().len() > 10);

    let dups = db.list_duplicate_groups("all", None, false, true, true, "");
    let dup_json = tmp.path().join("dups.json");
    export_duplicate_groups(&dups, &dup_json).unwrap();
    assert!(fs::metadata(&dup_json).unwrap().len() > 10);

    let lib_json = tmp.path().join("library.json");
    export_series_library_json(&db.get_tv_series_library(), &lib_json).unwrap();
    assert!(fs::metadata(&lib_json).unwrap().len() > 2);
}

#[test]
fn test_rclone_parsing_and_cross_drive_annotation() {
    let rems = parse_remotes_output("gdrive: drive\nseedbox: sftp\n");
    assert_eq!(rems.len(), 2);
    assert_eq!(rems[0].name, "gdrive");
    assert_eq!(rems[0].remote_type, "drive");
    assert_eq!(rems[1].name, "seedbox");

    let tmp = TempDir::new().unwrap();
    let db = CatalogDB::open(Some(&tmp.path().join("catalog.db"))).unwrap();
    let local_drv = tmp.path().join("drv1");
    make_file(&local_drv.join("Movie.2024.1080p.mkv"), b"exact-movie");
    make_file(&local_drv.join("Show.S01E01.720p.mkv"), b"ep1-720p");

    let (files, _) = crawl_path::<fn(_)>(
        &local_drv,
        "MediaVault1",
        &ScanOptions::new(false),
        None,
        None,
    )
    .unwrap();
    db.save_scan(
        "MediaVault1",
        &local_drv.to_string_lossy(),
        "",
        "ext4",
        1000,
        500,
        &files,
        false,
    )
    .unwrap();

    let lsjson = r#"[
        {"Path":"TV","Name":"TV","Size":-1,"MimeType":"inode/directory","ModTime":"2026-01-01T00:00:00Z","IsDir":true},
        {"Path":"Movie.2024.1080p.mkv","Name":"Movie.2024.1080p.mkv","Size":11,"MimeType":"video/x-matroska","ModTime":"2026-01-01T00:00:00Z","IsDir":false},
        {"Path":"Show.S01E01.1080p.mkv","Name":"Show.S01E01.1080p.mkv","Size":999,"MimeType":"video/x-matroska","ModTime":"2026-01-01T00:00:00Z","IsDir":false},
        {"Path":"Show.S01E02.1080p.mkv","Name":"Show.S01E02.1080p.mkv","Size":888,"MimeType":"video/x-matroska","ModTime":"2026-01-01T00:00:00Z","IsDir":false}
    ]"#;
    let mut entries = parse_lsjson_entries("gdrive", "", lsjson).unwrap();
    annotate_remote_entries(&db, &mut entries, false, true);

    assert!(entries[0].is_dir);
    let exact = entries.iter().find(|e| e.name == "Movie.2024.1080p.mkv").unwrap();
    assert_eq!(exact.status, FileStatus::Exact);
    let media = entries.iter().find(|e| e.name == "Show.S01E01.1080p.mkv").unwrap();
    assert_eq!(media.status, FileStatus::Media);
    let new_ep = entries.iter().find(|e| e.name == "Show.S01E02.1080p.mkv").unwrap();
    assert_eq!(new_ep.status, FileStatus::Unique);

    let log_line = r#"{"level":"notice","msg":"","stats":{"bytes":5242880,"totalBytes":10485760,"speed":1048576.0,"eta":5,"transferring":[{"name":"Show.S01E02.1080p.mkv"}]}}"#;
    let prog = parse_rclone_json_log_line(log_line).unwrap();
    assert_eq!(prog.bytes_done, 5242880);
    assert!((prog.percent - 50.0).abs() < 0.01);
    assert_eq!(prog.eta_seconds, Some(5));
    assert_eq!(prog.current_file, "Show.S01E02.1080p.mkv");
}

#[test]
fn test_folder_dup_percentages_range_seek_and_cache_invalidation() {
    let tmp = TempDir::new().unwrap();
    let db = CatalogDB::open(Some(&tmp.path().join("catalog.db"))).unwrap();

    let drive_a_dir = tmp.path().join("drvA");
    let drive_b_dir = tmp.path().join("drvB");

    make_file(
        &drive_a_dir.join("TV/Breaking Bad/Breaking.Bad.S01E01.1080p.mkv"),
        &[b'a'; 100],
    );
    make_file(
        &drive_a_dir.join("TV/Breaking Bad/Breaking.Bad.S01E02.1080p.mkv"),
        &[b'b'; 120],
    );
    make_file(&drive_a_dir.join("TV2/Other.S01E01.mkv"), &[b'c'; 80]);
    make_file(&drive_a_dir.join("Backup/Exact.iso"), &[b'x'; 200]);
    make_file(&drive_a_dir.join("Fresh/Unique.mkv"), &[b'y'; 150]);

    make_file(
        &drive_b_dir.join("Shows/Breaking.Bad.S01E01.720p.mkv"),
        &[b'd'; 60],
    );
    make_file(&drive_b_dir.join("Mirror/Exact.iso"), &[b'x'; 200]);

    let opts = ScanOptions::new(false);
    let (files_a, _) =
        crawl_path::<fn(_)>(&drive_a_dir, "DriveA", &opts, None, None).unwrap();
    let drv_a = db
        .save_scan(
            "DriveA",
            &drive_a_dir.to_string_lossy(),
            "UUID-FOLDER-A",
            "ext4",
            10_000,
            5_000,
            &files_a,
            true,
        )
        .unwrap();

    let (files_b, _) =
        crawl_path::<fn(_)>(&drive_b_dir, "DriveB", &opts, None, None).unwrap();
    let drv_b = db
        .save_scan(
            "DriveB",
            &drive_b_dir.to_string_lossy(),
            "UUID-FOLDER-B",
            "ext4",
            10_000,
            5_000,
            &files_b,
            true,
        )
        .unwrap();

    let children = db.get_child_folders(drv_a.id, "", false, true, false);
    assert_eq!(children.len(), 4);

    let backup = children.iter().find(|f| f.name == "Backup").unwrap();
    assert_eq!(backup.total_file_count, 1);
    assert_eq!(backup.dup_count, 1);
    assert_eq!(backup.exact_dup_count, 1);
    assert_eq!(backup.media_dup_count, 0);
    assert_eq!(backup.dup_bytes, 200);
    assert!((backup.dup_percent() - 100.0).abs() < 0.01);

    let fresh = children.iter().find(|f| f.name == "Fresh").unwrap();
    assert_eq!(fresh.total_file_count, 1);
    assert_eq!(fresh.dup_count, 0);
    assert!((fresh.dup_percent() - 0.0).abs() < 0.01);

    let tv = children.iter().find(|f| f.name == "TV").unwrap();
    assert_eq!(tv.total_file_count, 2);
    assert_eq!(tv.dup_count, 1);
    assert_eq!(tv.exact_dup_count, 0);
    assert_eq!(tv.media_dup_count, 1);
    assert_eq!(tv.dup_bytes, 100);
    assert_eq!(tv.total_bytes, 220);
    // Storage-based percentage: 100 / 220 = 45.45% (NOT 50% count!)
    assert!((tv.dup_percent() - (100.0 / 220.0) * 100.0).abs() < 0.01);

    let tv2 = children.iter().find(|f| f.name == "TV2").unwrap();
    assert_eq!(tv2.total_file_count, 1);
    assert_eq!(tv2.dup_count, 0);
    assert!((tv2.dup_percent() - 0.0).abs() < 0.01);

    let tv_sum = db.get_folder_summary(Some(drv_a.id), "TV", false, true, false);
    assert_eq!(tv_sum.total_files, 2);
    assert_eq!(tv_sum.dup_count, 1);
    assert_eq!(tv_sum.dup_bytes, 100);
    assert_eq!(tv_sum.total_bytes, 220);
    assert!((tv_sum.dup_percent() - (100.0 / 220.0) * 100.0).abs() < 0.01);

    let root_sum = db.get_folder_summary(Some(drv_a.id), "", false, true, false);
    assert_eq!(root_sum.total_files, 5);
    assert_eq!(root_sum.dup_count, 2);
    assert_eq!(root_sum.dup_bytes, 300);
    assert_eq!(root_sum.total_bytes, 650);
    // Storage-based percentage: 300 / 650 = 46.15% (NOT 40% count!)
    assert!((root_sum.dup_percent() - (300.0 / 650.0) * 100.0).abs() < 0.01);

    // Recursive B-tree range seek on "TV" must NOT match sibling "TV2"
    let tv_files = db.query_files(
        Some(drv_a.id),
        Some("TV"),
        true,
        "",
        None,
        "all",
        false,
        true,
        false,
        "name",
        false,
        50,
        0,
    );
    assert_eq!(tv_files.len(), 2);
    assert!(tv_files.iter().all(|f| f.file.rel_path.starts_with("TV/")));
    assert!(!tv_files.iter().any(|f| f.file.rel_path.starts_with("TV2/")));

    // Paginated Rust dup_filter works with offset + limit
    let p0 = db.query_files(
        Some(drv_a.id),
        None,
        true,
        "",
        None,
        "dupes",
        false,
        true,
        false,
        "name",
        false,
        1,
        0,
    );
    let p1 = db.query_files(
        Some(drv_a.id),
        None,
        true,
        "",
        None,
        "dupes",
        false,
        true,
        false,
        "name",
        false,
        1,
        1,
    );
    assert_eq!(p0.len(), 1);
    assert_eq!(p1.len(), 1);
    assert_ne!(p0[0].file.name, p1[0].file.name);

    // Cache invalidation: removing Mirror/Exact.iso on DriveB clears Backup 100% -> 0%
    let b_exact = db.get_file_by_rel_path(drv_b.id, "Mirror/Exact.iso").unwrap();
    assert!(db.delete_file_record(b_exact.id.unwrap()).unwrap());

    let children_after = db.get_child_folders(drv_a.id, "", false, true, false);
    let backup_after = children_after.iter().find(|f| f.name == "Backup").unwrap();
    assert_eq!(backup_after.dup_count, 0);
    assert!((backup_after.dup_percent() - 0.0).abs() < 0.01);
}

#[test]
fn test_remote_tree_recursive_storage_pct_cache_and_min_size() {
    let tmp = TempDir::new().unwrap();
    let db = CatalogDB::open(Some(&tmp.path().join("catalog.db"))).unwrap();

    let drv_dir = tmp.path().join("anime_drv1");
    make_file(&drv_dir.join("Shows/Show.S01E01.720p.mkv"), &[b'v'; 500]);
    make_file(&drv_dir.join("Mirror/Exact.iso"), &[b'e'; 1000]);

    let (files, _) = crawl_path::<fn(_)>(
        &drv_dir,
        "AnimeDrive1",
        &ScanOptions::new(false),
        None,
        None,
    )
    .unwrap();
    db.save_scan(
        "AnimeDrive1",
        &drv_dir.to_string_lossy(),
        "UUID-ANIME-1",
        "exfat",
        10_000_000,
        5_000_000,
        &files,
        true,
    )
    .unwrap();

    let recursive_lsjson = r#"[
        {"Path":"Anime","Name":"Anime","Size":-1,"ModTime":"2026-12-17T00:00:00Z","IsDir":true},
        {"Path":"Anime/ShowA","Name":"ShowA","Size":-1,"ModTime":"2026-12-17T00:00:00Z","IsDir":true},
        {"Path":"Anime/ShowA/Show.S01E01.1080p.mkv","Name":"Show.S01E01.1080p.mkv","Size":9000,"ModTime":"2026-12-17T00:00:00Z","IsDir":false},
        {"Path":"Anime/ShowA/Show.S01E01.srt","Name":"Show.S01E01.srt","Size":500,"ModTime":"2026-12-17T00:00:00Z","IsDir":false},
        {"Path":"Anime/ShowA/info.nfo","Name":"info.nfo","Size":500,"ModTime":"2026-12-17T00:00:00Z","IsDir":false},
        {"Path":"Backup","Name":"Backup","Size":-1,"ModTime":"2026-12-17T00:00:00Z","IsDir":true},
        {"Path":"Backup/Exact.iso","Name":"Exact.iso","Size":1000,"ModTime":"2026-12-17T00:00:00Z","IsDir":false},
        {"Path":"Fresh","Name":"Fresh","Size":-1,"ModTime":"2026-12-17T00:00:00Z","IsDir":true},
        {"Path":"Fresh/Movie.2025.mkv","Name":"Movie.2025.mkv","Size":10000000,"ModTime":"2026-12-17T00:00:00Z","IsDir":false},
        {"Path":"Fresh/sample.txt","Name":"sample.txt","Size":2048,"ModTime":"2026-12-17T00:00:00Z","IsDir":false}
    ]"#;
    let raw = parse_lsjson_entries("dropbox", "", recursive_lsjson).unwrap();
    let tree = build_remote_tree("dropbox", "2026-12-17 14:00".into(), raw.clone(), &db, false, true);

    let root_children = tree.children("");
    assert_eq!(root_children.len(), 3);

    let anime = root_children.iter().find(|e| e.name == "Anime").unwrap();
    assert_eq!(anime.total_files, 3);
    assert_eq!(anime.dup_files, 1);
    assert_eq!(anime.dup_bytes, 9000);
    assert_eq!(anime.size_bytes, 10000);
    // Storage-based percentage: 9000 / 10000 = 90.0% (even though 1/3 files = 33.3%!)
    assert!((anime.dup_percent() - 90.0).abs() < 0.01);
    assert_eq!(anime.matched_drive_labels(), vec!["AnimeDrive1".to_string()]);

    let backup = root_children.iter().find(|e| e.name == "Backup").unwrap();
    assert!((backup.dup_percent() - 100.0).abs() < 0.01);
    assert_eq!(backup.exact_dup_files, 1);

    let fresh = root_children.iter().find(|e| e.name == "Fresh").unwrap();
    assert_eq!(fresh.total_files, 2);
    assert!((fresh.dup_percent() - 0.0).abs() < 0.01);

    assert_eq!(tree.files_under("Anime").len(), 3);
    let anime_sum = tree.summary("Anime");
    assert_eq!(anime_sum.dup_bytes, 9000);
    assert_eq!(anime_sum.total_bytes, 10000);
    assert!((anime_sum.dup_percent() - 90.0).abs() < 0.01);

    // SQLite remote_cache round-trip
    db.save_remote_cache("dropbox", "2026-12-17 14:00", &raw).unwrap();
    let (cached_ts, cached_entries) = db.load_remote_cache("dropbox").unwrap();
    assert_eq!(cached_ts, "2026-12-17 14:00");
    let rebuilt = build_remote_tree("dropbox", cached_ts, cached_entries, &db, false, true);
    let rebuilt_anime = rebuilt.children("").iter().find(|e| e.name == "Anime").unwrap();
    assert!((rebuilt_anime.dup_percent() - 90.0).abs() < 0.01);

    // Min file size (< 5 MB) settings persistence + single-file transfer skip
    let mut s = db.get_settings();
    assert!(!s.rclone_skip_small_files);
    assert_eq!(s.rclone_min_size_mb, 5);
    s.rclone_skip_small_files = true;
    db.save_settings(&s).unwrap();
    let s2 = db.get_settings();
    assert!(s2.rclone_skip_small_files);
    assert_eq!(s2.rclone_min_size_bytes(), 5 * 1024 * 1024);

    let mut small_job = TransferJob {
        id: "t-small".into(),
        remote_spec: "dropbox:".into(),
        remote_path: "Fresh/sample.txt".into(),
        is_dir: false,
        local_dest: tmp.path().join("sample.txt").to_string_lossy().to_string(),
        size_bytes: 2048,
        status: JobStatus::Queued,
        progress: Default::default(),
        error: String::new(),
        matched_drives: Vec::new(),
        indexed_count: 0,
    };
    run_rclone_transfer(
        &mut small_job,
        4,
        "",
        None,
        s2.rclone_min_size_bytes(),
        false,
        None::<fn(&TransferJob)>,
        None,
    )
    .unwrap();
    assert_eq!(small_job.status, JobStatus::Skipped);
}

#[allow(dead_code)]
fn _unused_media_info_check() -> MediaInfo {
    MediaInfo::default()
}
#[allow(dead_code)]
fn _unused_file_rec_check(f: FileRecord) -> FileRecord {
    f
}
