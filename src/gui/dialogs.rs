use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gtk4 as gtk;
use gtk::{gio, glib, prelude::*};
use libadwaita as adw;
use adw::prelude::*;

use crate::config::{AppSettings, VERSION};
use crate::crawler::crawl_path;
use crate::db::CatalogDB;
use crate::drives::{list_mounted_drives, resolve_drive_for_path};
use crate::models::{format_size, DriveRecord, FileRecord, ScanOptions, ScanProgress};

enum ScanMsg {
    Progress(u64, u64, String),
    Status(String),
    Done(DriveRecord),
    Cancelled,
    Err(String),
}

pub fn show_scan_dialog(
    parent: &gtk::Window,
    db: CatalogDB,
    prefill_path: &str,
    prefill_label: &str,
    on_scanned: Rc<dyn Fn(DriveRecord)>,
) {
    let mounted = Rc::new(list_mounted_drives());
    let dialog = adw::Dialog::builder()
        .title("Scan Drive into Catalog")
        .content_width(520)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.set_show_end_title_buttons(false);
    header.set_show_start_title_buttons(false);

    let cancel_btn = gtk::Button::with_label("Cancel");
    let start_btn = gtk::Button::with_label("Start Scan");
    start_btn.add_css_class("suggested-action");
    header.pack_start(&cancel_btn);
    header.pack_end(&start_btn);
    toolbar_view.add_top_bar(&header);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 14);
    content.set_margin_top(16);
    content.set_margin_bottom(16);
    content.set_margin_start(18);
    content.set_margin_end(18);

    let group = adw::PreferencesGroup::builder().title("Drive Source").build();
    let mut labels: Vec<String> = mounted
        .iter()
        .map(|m| {
            format!(
                "{} — {} ({})",
                m.display_name(),
                m.mount_point,
                format_size(m.total_bytes)
            )
        })
        .collect();
    labels.push("Custom folder path…".to_string());
    let str_refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
    let drive_combo = adw::ComboRow::builder().title("Mounted Volume").build();
    drive_combo.set_model(Some(&gtk::StringList::new(&str_refs)));
    group.add(&drive_combo);

    let path_row = adw::EntryRow::builder().title("Folder or Mount Path").build();
    let browse_btn = gtk::Button::from_icon_name("folder-open-symbolic");
    browse_btn.set_tooltip_text(Some("Browse Folder…"));
    browse_btn.add_css_class("flat");
    browse_btn.set_valign(gtk::Align::Center);
    path_row.add_suffix(&browse_btn);
    group.add(&path_row);

    let label_row = adw::EntryRow::builder().title("Friendly Drive Label").build();
    group.add(&label_row);

    let skip_dev_row = adw::SwitchRow::builder()
        .title("Skip Hidden & Dev Folders")
        .subtitle("Exclude dotfiles, .git, node_modules, __pycache__, target")
        .active(db.get_settings().skip_dev_hidden)
        .build();
    group.add(&skip_dev_row);
    content.append(&group);

    let status_lbl = gtk::Label::new(None);
    status_lbl.set_halign(gtk::Align::Start);
    status_lbl.set_wrap(true);
    status_lbl.add_css_class("dim-label");
    content.append(&status_lbl);

    let progress_bar = gtk::ProgressBar::new();
    progress_bar.set_visible(false);
    content.append(&progress_bar);

    toolbar_view.set_content(Some(&content));
    dialog.set_child(Some(&toolbar_view));

    // Prefill
    if !prefill_path.is_empty() {
        path_row.set_text(prefill_path);
        let fallback = Path::new(prefill_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Drive");
        label_row.set_text(if prefill_label.is_empty() {
            fallback
        } else {
            prefill_label
        });
        let matched = mounted
            .iter()
            .position(|m| m.mount_point == prefill_path)
            .unwrap_or(mounted.len());
        drive_combo.set_selected(matched as u32);
    } else if !mounted.is_empty() {
        drive_combo.set_selected(0);
        path_row.set_text(&mounted[0].mount_point);
        label_row.set_text(&mounted[0].display_name());
    } else {
        drive_combo.set_selected(0);
    }

    {
        let mounted_c = Rc::clone(&mounted);
        let path_row_c = path_row.clone();
        let label_row_c = label_row.clone();
        drive_combo.connect_selected_notify(move |combo| {
            let idx = combo.selected() as usize;
            if idx < mounted_c.len() {
                path_row_c.set_text(&mounted_c[idx].mount_point);
                label_row_c.set_text(&mounted_c[idx].display_name());
            }
        });
    }

    {
        let parent_c = parent.clone();
        let path_row_c = path_row.clone();
        let label_row_c = label_row.clone();
        let combo_c = drive_combo.clone();
        let m_len = mounted.len() as u32;
        browse_btn.connect_clicked(move |_| {
            let dlg = gtk::FileDialog::builder()
                .title("Select Drive or Folder to Scan")
                .build();
            let pr = path_row_c.clone();
            let lr = label_row_c.clone();
            let cb = combo_c.clone();
            dlg.select_folder(Some(&parent_c), gio::Cancellable::NONE, move |res| {
                if let Ok(folder) = res {
                    if let Some(p) = folder.path() {
                        let ps = p.to_string_lossy().to_string();
                        pr.set_text(&ps);
                        if lr.text().trim().is_empty() {
                            let nm = p.file_name().and_then(|n| n.to_str()).unwrap_or("Drive");
                            lr.set_text(nm);
                        }
                        cb.set_selected(m_len);
                    }
                }
            });
        });
    }

    let scanning = Rc::new(std::cell::Cell::new(false));
    let cancel_flag = Arc::new(AtomicBool::new(false));

    {
        let scanning_c = Rc::clone(&scanning);
        let cancel_c = Arc::clone(&cancel_flag);
        let status_c = status_lbl.clone();
        let dlg_c = dialog.clone();
        cancel_btn.connect_clicked(move |_| {
            if scanning_c.get() {
                cancel_c.store(true, Ordering::Relaxed);
                status_c.set_text("Cancelling scan…");
            } else {
                AdwDialogExt::close(&dlg_c);
            }
        });
    }

    {
        let scanning_c = Rc::clone(&scanning);
        let cancel_c = Arc::clone(&cancel_flag);
        let start_c = start_btn.clone();
        let pbar_c = progress_bar.clone();
        let status_c = status_lbl.clone();
        let dlg_c = dialog.clone();
        let path_row_c = path_row.clone();
        let label_row_c = label_row.clone();
        let skip_c = skip_dev_row.clone();
        let db_c = db.clone();
        let on_scanned_c = Rc::clone(&on_scanned);

        start_btn.connect_clicked(move |_| {
            if scanning_c.get() {
                return;
            }
            let raw_path = path_row_c.text().trim().to_string();
            let raw_label = label_row_c.text().trim().to_string();
            if raw_path.is_empty() {
                status_c.set_text("Please enter a path to scan.");
                return;
            }
            let target = PathBuf::from(&raw_path);
            if !target.is_dir() {
                status_c.set_text(&format!("Directory not found: {}", target.display()));
                return;
            }
            let label = if raw_label.is_empty() {
                target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Drive")
                    .to_string()
            } else {
                raw_label
            };
            let skip_dev = skip_c.is_active();

            scanning_c.set(true);
            cancel_c.store(false, Ordering::Relaxed);
            start_c.set_sensitive(false);
            pbar_c.set_visible(true);
            status_c.set_text(&format!("Crawling {}…", target.display()));

            let (tx, rx) = async_channel::unbounded::<ScanMsg>();
            let cancel_bg = Arc::clone(&cancel_c);
            let db_bg = db_c.clone();

            std::thread::spawn(move || {
                let Ok(resolved_path) = target.canonicalize() else {
                    let _ = tx.send_blocking(ScanMsg::Err("Failed to resolve target path".into()));
                    return;
                };
                let mounted = resolve_drive_for_path(&resolved_path);
                let res_str = resolved_path.to_string_lossy().to_string();
                let is_root = mounted.as_ref().is_some_and(|m| {
                    !m.mount_point.is_empty()
                        && res_str.trim_end_matches('/') == m.mount_point.trim_end_matches('/')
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
                        .unwrap_or(res_str)
                } else {
                    res_str
                };
                let fs_type = mounted.as_ref().map(|m| m.fs_type.clone()).unwrap_or_default();
                let total_bytes = mounted.as_ref().map(|m| m.total_bytes).unwrap_or(0);
                let free_bytes = mounted.as_ref().map(|m| m.free_bytes).unwrap_or(0);

                let tx_prog = tx.clone();
                let opts = ScanOptions::new(skip_dev);
                match crawl_path(
                    &resolved_path,
                    &label,
                    &opts,
                    Some(move |p: ScanProgress| {
                        let _ = tx_prog.send_blocking(ScanMsg::Progress(
                            p.files_scanned,
                            p.bytes_scanned,
                            p.current_dir,
                        ));
                    }),
                    Some(&cancel_bg),
                ) {
                    Ok((files, _warnings)) => {
                        if cancel_bg.load(Ordering::Relaxed) {
                            let _ = tx.send_blocking(ScanMsg::Cancelled);
                            return;
                        }
                        let _ = tx.send_blocking(ScanMsg::Status(format!(
                            "Saving {} files into catalog…",
                            files.len()
                        )));
                        match db_bg.save_scan(
                            &label,
                            &mount_point,
                            &uuid,
                            &fs_type,
                            total_bytes,
                            free_bytes,
                            &files,
                            true,
                        ) {
                            Ok(drv) => {
                                let _ = tx.send_blocking(ScanMsg::Done(drv));
                            }
                            Err(e) => {
                                let _ = tx.send_blocking(ScanMsg::Err(e.to_string()));
                            }
                        }
                    }
                    Err(e) => {
                        let _ = tx.send_blocking(ScanMsg::Err(e.to_string()));
                    }
                }
            });

            let scanning_ui = Rc::clone(&scanning_c);
            let start_ui = start_c.clone();
            let pbar_ui = pbar_c.clone();
            let status_ui = status_c.clone();
            let dlg_ui = dlg_c.clone();
            let on_done_ui = Rc::clone(&on_scanned_c);

            glib::MainContext::default().spawn_local(async move {
                while let Ok(msg) = rx.recv().await {
                    match msg {
                        ScanMsg::Progress(cnt, bytes, dir) => {
                            pbar_ui.pulse();
                            status_ui.set_text(&format!(
                                "Indexed {cnt} files ({}) · {}",
                                format_size(bytes),
                                if dir.is_empty() { "/" } else { &dir }
                            ));
                        }
                        ScanMsg::Status(s) => {
                            pbar_ui.pulse();
                            status_ui.set_text(&s);
                        }
                        ScanMsg::Done(drv) => {
                            scanning_ui.set(false);
                            AdwDialogExt::close(&dlg_ui);
                            on_done_ui(drv);
                            break;
                        }
                        ScanMsg::Cancelled => {
                            scanning_ui.set(false);
                            AdwDialogExt::close(&dlg_ui);
                            break;
                        }
                        ScanMsg::Err(e) => {
                            scanning_ui.set(false);
                            start_ui.set_sensitive(true);
                            pbar_ui.set_visible(false);
                            status_ui.set_text(&format!("Scan error: {e}"));
                            break;
                        }
                    }
                }
            });
        });
    }

    dialog.present(Some(parent));
}

pub fn show_preferences_dialog(
    parent: &gtk::Window,
    db: CatalogDB,
    on_saved: Rc<dyn Fn(AppSettings)>,
) {
    let settings = db.get_settings();
    let dialog = adw::PreferencesDialog::builder().title("Preferences").build();

    let gen_page = adw::PreferencesPage::builder()
        .title("General")
        .icon_name("preferences-system-symbolic")
        .build();

    let app_grp = adw::PreferencesGroup::builder().title("Appearance").build();
    let theme_combo = adw::ComboRow::builder().title("Color Scheme").build();
    theme_combo.set_model(Some(&gtk::StringList::new(&[
        "System Default",
        "Adwaita Dark",
        "Adwaita Light",
    ])));
    let theme_idx = match settings.theme.as_str() {
        "system" => 0,
        "adwaita-light" => 2,
        _ => 1,
    };
    theme_combo.set_selected(theme_idx);
    app_grp.add(&theme_combo);
    gen_page.add(&app_grp);

    let match_grp = adw::PreferencesGroup::builder()
        .title("Duplicate Detection")
        .description("Controls Exact and Smart TV/Movie duplicate matching across drives.")
        .build();
    let case_row = adw::SwitchRow::builder()
        .title("Case-Sensitive Filename Matching")
        .subtitle("Treat Show.mkv and show.mkv as distinct filenames")
        .active(settings.case_sensitive)
        .build();
    let empty_row = adw::SwitchRow::builder()
        .title("Ignore 0-Byte Empty Files")
        .subtitle("Prevent empty files from matching as Exact duplicates")
        .active(settings.ignore_empty_files)
        .build();
    let within_row = adw::SwitchRow::builder()
        .title("Include Within-Drive Duplicates")
        .subtitle("Also detect duplicates across folders on the same drive")
        .active(settings.include_within_drive)
        .build();
    let skip_dev_row = adw::SwitchRow::builder()
        .title("Skip Hidden & Dev Folders by Default")
        .subtitle("Exclude dotfiles, .git, node_modules, target, __pycache__")
        .active(settings.skip_dev_hidden)
        .build();
    match_grp.add(&case_row);
    match_grp.add(&empty_row);
    match_grp.add(&within_row);
    match_grp.add(&skip_dev_row);
    gen_page.add(&match_grp);

    let quar_grp = adw::PreferencesGroup::builder().title("Quarantine").build();
    let quar_row = adw::EntryRow::builder()
        .title("Quarantine Directory (blank = XDG default)")
        .text(&settings.quarantine_dir)
        .build();
    let q_btn = gtk::Button::from_icon_name("folder-open-symbolic");
    q_btn.add_css_class("flat");
    q_btn.set_valign(gtk::Align::Center);
    quar_row.add_suffix(&q_btn);
    quar_grp.add(&quar_row);
    gen_page.add(&quar_grp);
    dialog.add(&gen_page);

    {
        let parent_c = parent.clone();
        let quar_c = quar_row.clone();
        q_btn.connect_clicked(move |_| {
            let fd = gtk::FileDialog::builder().title("Choose Quarantine Folder").build();
            let qr = quar_c.clone();
            fd.select_folder(Some(&parent_c), gio::Cancellable::NONE, move |res| {
                if let Ok(f) = res {
                    if let Some(p) = f.path() {
                        qr.set_text(&p.to_string_lossy());
                    }
                }
            });
        });
    }

    // Cloud & Rclone Page
    let cloud_page = adw::PreferencesPage::builder()
        .title("Cloud & Rclone")
        .icon_name("folder-remote-symbolic")
        .build();
    let rc_grp = adw::PreferencesGroup::builder()
        .title("Rclone Transfer Settings")
        .build();
    let xfers_row = adw::SpinRow::with_range(1.0, 16.0, 1.0);
    xfers_row.set_title("Parallel Transfers");
    xfers_row.set_value(settings.rclone_transfers as f64);
    let bw_row = adw::EntryRow::builder()
        .title("Bandwidth Limit (e.g. 20M, blank = unlimited)")
        .text(&settings.rclone_bwlimit)
        .build();
    let rc_skip_row = adw::SwitchRow::builder()
        .title("Skip Cloud Files Already on Any Drive")
        .active(settings.rclone_skip_dupes)
        .build();
    let rc_skip_small_row = adw::SwitchRow::builder()
        .title("Skip Small Files During Cloud Transfers")
        .subtitle("Exempt files smaller than the minimum size below from rclone transfers")
        .active(settings.rclone_skip_small_files)
        .build();
    let rc_min_size_row = adw::SpinRow::with_range(1.0, 1000.0, 1.0);
    rc_min_size_row.set_title("Minimum Cloud Transfer File Size (MB)");
    rc_min_size_row.set_subtitle(
        "Default 5 MB — skips small metadata, sample, and thumbnail files",
    );
    rc_min_size_row.set_value(settings.rclone_min_size_mb.max(1) as f64);
    let rc_index_row = adw::SwitchRow::builder()
        .title("Auto-Index Downloaded Files")
        .active(settings.rclone_auto_index)
        .build();
    rc_grp.add(&xfers_row);
    rc_grp.add(&bw_row);
    rc_grp.add(&rc_skip_row);
    rc_grp.add(&rc_skip_small_row);
    rc_grp.add(&rc_min_size_row);
    rc_grp.add(&rc_index_row);
    cloud_page.add(&rc_grp);
    dialog.add(&cloud_page);

    dialog.connect_closed(move |_| {
        let theme = match theme_combo.selected() {
            0 => "system",
            2 => "adwaita-light",
            _ => "adwaita-dark",
        }
        .to_string();
        let updated = AppSettings {
            theme,
            case_sensitive: case_row.is_active(),
            ignore_empty_files: empty_row.is_active(),
            include_within_drive: within_row.is_active(),
            skip_dev_hidden: skip_dev_row.is_active(),
            quarantine_dir: quar_row.text().trim().to_string(),
            rclone_transfers: (xfers_row.value() as u32).max(1),
            rclone_bwlimit: bw_row.text().trim().to_string(),
            rclone_skip_dupes: rc_skip_row.is_active(),
            rclone_auto_index: rc_index_row.is_active(),
            rclone_skip_small_files: rc_skip_small_row.is_active(),
            rclone_min_size_mb: (rc_min_size_row.value() as u32).max(1),
        };
        let _ = db.save_settings(&updated);
        on_saved(updated);
    });

    dialog.present(Some(parent));
}

pub fn show_cleanup_confirmation(
    parent: &gtk::Window,
    file: &FileRecord,
    mode: &str,
    companions: &[PathBuf],
    on_confirm: Rc<dyn Fn(bool)>,
) {
    let (heading, btn_lbl, appearance) = match mode {
        "quarantine" => (
            "Quarantine Duplicate File?",
            "Move to Quarantine",
            adw::ResponseAppearance::Suggested,
        ),
        "trash" => (
            "Move File to Trash?",
            "Move to Trash",
            adw::ResponseAppearance::Suggested,
        ),
        _ => (
            "Permanently Delete File?",
            "Delete Permanently",
            adw::ResponseAppearance::Destructive,
        ),
    };
    let body = format!(
        "{} ({})\nDrive: {}  ·  Path: {}\n\n{}",
        file.name,
        format_size(file.size_bytes),
        file.drive_label,
        file.rel_path,
        if mode == "delete" {
            "This permanently removes the file from disk and the catalog."
        } else {
            "The file will be moved off the drive and removed from the catalog."
        }
    );

    let alert = adw::AlertDialog::builder()
        .heading(heading)
        .body(&body)
        .build();
    alert.add_response("cancel", "Cancel");
    alert.add_response("confirm", btn_lbl);
    alert.set_response_appearance("confirm", appearance);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");

    let sub_cb = if !companions.is_empty() {
        let names: Vec<String> = companions
            .iter()
            .take(3)
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(String::from))
            .collect();
        let cb = gtk::CheckButton::with_label(&format!(
            "Also {mode} {} companion subtitle(s): {}",
            companions.len(),
            names.join(", ")
        ));
        cb.set_active(true);
        alert.set_extra_child(Some(&cb));
        Some(cb)
    } else {
        None
    };

    alert.connect_response(None, move |_dlg, resp| {
        if resp == "confirm" {
            on_confirm(sub_cb.as_ref().is_some_and(|c| c.is_active()));
        }
    });
    alert.present(Some(parent));
}

pub fn show_forget_drive_confirmation(
    parent: &gtk::Window,
    drive: &DriveRecord,
    on_confirm: Rc<dyn Fn()>,
) {
    let alert = adw::AlertDialog::builder()
        .heading(&format!("Forget '{}'?", drive.label))
        .body(&format!(
            "Removes {} indexed file rows from your local catalog database.\nFiles on the physical hard drive are NOT modified.",
            drive.file_count
        ))
        .build();
    alert.add_response("cancel", "Cancel");
    alert.add_response("forget", "Remove from Catalog");
    alert.set_response_appearance("forget", adw::ResponseAppearance::Destructive);
    alert.set_default_response(Some("cancel"));
    alert.set_close_response("cancel");

    alert.connect_response(None, move |_dlg, resp| {
        if resp == "forget" {
            on_confirm();
        }
    });
    alert.present(Some(parent));
}

pub fn show_about_dialog(parent: &gtk::Window) {
    let about = adw::AboutDialog::builder()
        .application_name("DriveCrawl")
        .application_icon("drivecrawl")
        .version(VERSION)
        .comments("Fast Rust-powered native GNOME catalog for hard drives, TV/Movie deduplication, and rclone cloud sync.")
        .website("https://github.com/austin12363/Drive-Crawler")
        .license_type(gtk::License::MitX11)
        .build();
    about.present(Some(parent));
}
