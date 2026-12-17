use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::{gio, glib, prelude::*};
use libadwaita as adw;
use adw::prelude::*;

use crate::actions::{
    cleanup_file, compute_blake3, find_companion_subtitles, resolve_live_path, verify_pair_hashes,
};
use crate::config::{AppSettings, APP_ID};
use crate::db::CatalogDB;
use crate::drives::list_mounted_drives;
use crate::exporter::export_file_rows;
use crate::gui::dialogs::{
    show_about_dialog, show_cleanup_confirmation, show_forget_drive_confirmation,
    show_preferences_dialog, show_scan_dialog,
};
use crate::gui::pages::{
    browser_page::BrowserPage, check_page::CheckPage, cloud_page::CloudPage,
    drives_page::{DrivesCallbacks, DrivesPage}, duplicates_page::DuplicatesPage,
    library_page::LibraryPage,
};
use crate::gui::style::ensure_css_loaded;
use crate::models::{format_size, DriveRecord, FileRecord, MatchEntry};

pub fn apply_color_scheme(theme: &str) {
    let sm = adw::StyleManager::default();
    match theme {
        "system" => sm.set_color_scheme(adw::ColorScheme::Default),
        "adwaita-light" => sm.set_color_scheme(adw::ColorScheme::ForceLight),
        _ => sm.set_color_scheme(adw::ColorScheme::ForceDark),
    }
}

fn build_global_menubar() -> gio::Menu {
    let menubar = gio::Menu::new();

    // File
    let file_menu = gio::Menu::new();
    let file_ops = gio::Menu::new();
    file_ops.append(Some("Scan Drive…"), Some("win.scan-drive"));
    file_ops.append(Some("Check Drive / Folder…"), Some("win.check-drive"));
    file_ops.append(Some("Refresh Drives & View"), Some("win.refresh"));
    file_menu.append_section(None, &file_ops);

    let file_export = gio::Menu::new();
    file_export.append(Some("Export Full Catalog…"), Some("win.export-all"));
    file_menu.append_section(None, &file_export);

    let file_quit = gio::Menu::new();
    file_quit.append(Some("Quit"), Some("app.quit"));
    file_menu.append_section(None, &file_quit);
    menubar.append_submenu(Some("_File"), &file_menu);

    // Edit
    let edit_menu = gio::Menu::new();
    let edit_search = gio::Menu::new();
    edit_search.append(Some("Find in Catalog…"), Some("win.focus-search"));
    edit_menu.append_section(None, &edit_search);

    let edit_prefs = gio::Menu::new();
    edit_prefs.append(Some("Preferences…"), Some("win.preferences"));
    edit_menu.append_section(None, &edit_prefs);
    menubar.append_submenu(Some("_Edit"), &edit_menu);

    // View
    let view_menu = gio::Menu::new();
    view_menu.append(Some("Drives Dashboard"), Some("win.nav::drives"));
    view_menu.append(Some("TV & Movies Library"), Some("win.nav::library"));
    view_menu.append(Some("File Browser"), Some("win.nav::browser"));
    view_menu.append(Some("Check Drive"), Some("win.nav::check"));
    view_menu.append(Some("Duplicate Groups"), Some("win.nav::dupes"));
    view_menu.append(Some("Cloud (Rclone)"), Some("win.nav::cloud"));
    menubar.append_submenu(Some("_View"), &view_menu);

    // Help
    let help_menu = gio::Menu::new();
    help_menu.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
    help_menu.append(Some("About DriveCrawl"), Some("win.about"));
    menubar.append_submenu(Some("_Help"), &help_menu);

    menubar
}

pub fn run_gui(
    db_path: Option<PathBuf>,
    screenshot_dir: Option<PathBuf>,
    screenshot_check_path: Option<PathBuf>,
    screenshot_mobile: bool,
) -> i32 {
    let mut builder = adw::Application::builder().application_id(APP_ID);
    if screenshot_dir.is_some() {
        builder = builder.flags(gio::ApplicationFlags::NON_UNIQUE);
    }
    let app = builder.build();

    app.connect_startup(|application| {
        let act_quit = gio::SimpleAction::new("quit", None);
        let app_q = application.clone();
        act_quit.connect_activate(move |_, _| app_q.quit());
        application.add_action(&act_quit);

        // Expose Global Menu over D-Bus (org.gtk.Menus / gtk_menubar_object_path)
        application.set_menubar(Some(&build_global_menubar()));

        application.set_accels_for_action("win.scan-drive", &["<Primary>n"]);
        application.set_accels_for_action("win.check-drive", &["<Primary>k"]);
        application.set_accels_for_action("win.refresh", &["<Primary>r", "F5"]);
        application.set_accels_for_action("win.export-all", &["<Primary>e"]);
        application.set_accels_for_action("win.focus-search", &["<Primary>f"]);
        application.set_accels_for_action("win.preferences", &["<Primary>comma"]);
        application.set_accels_for_action("win.nav::drives", &["<Primary>1"]);
        application.set_accels_for_action("win.nav::library", &["<Primary>2"]);
        application.set_accels_for_action("win.nav::browser", &["<Primary>3"]);
        application.set_accels_for_action("win.nav::check", &["<Primary>4"]);
        application.set_accels_for_action("win.nav::dupes", &["<Primary>5"]);
        application.set_accels_for_action("win.nav::cloud", &["<Primary>6"]);
        application.set_accels_for_action("win.shortcuts", &["<Primary>question"]);
        application.set_accels_for_action("app.quit", &["<Primary>q"]);
    });

    let cfg = Rc::new(RefCell::new((
        db_path,
        screenshot_dir,
        screenshot_check_path,
        screenshot_mobile,
    )));
    app.connect_activate(move |application| {
        if let Some(win) = application.active_window() {
            win.present();
            return;
        }
        let (dbp, sdir, schk, smob) = cfg.borrow().clone();
        build_main_window(application, dbp, sdir, schk, smob);
    });

    app.run_with_args::<&str>(&[]).into()
}

fn capture_window_png(win: &adw::ApplicationWindow, out_path: &std::path::Path) {
    let w = win.width().max(1) as f64;
    let h = win.height().max(1) as f64;
    let paintable = gtk::WidgetPaintable::new(Some(win));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, w, h);
    let Some(node) = snapshot.to_node() else {
        eprintln!("Warning: snapshot produced no render node for {}", out_path.display());
        return;
    };
    let Some(native) = win.native() else {
        eprintln!("Warning: window has no gtk::Native for {}", out_path.display());
        return;
    };
    let Some(renderer) = native.renderer() else {
        eprintln!("Warning: window has no GskRenderer for {}", out_path.display());
        return;
    };
    let rect = gtk::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let texture = renderer.render_texture(&node, Some(&rect));
    if let Err(e) = texture.save_to_png(out_path) {
        eprintln!("Failed saving PNG {}: {e}", out_path.display());
    }
}

fn build_main_window(
    app: &adw::Application,
    db_path: Option<PathBuf>,
    screenshot_dir: Option<PathBuf>,
    screenshot_check_path: Option<PathBuf>,
    screenshot_mobile: bool,
) {
    ensure_css_loaded();
    let db = CatalogDB::open(db_path.as_deref()).expect("Failed opening DriveCrawl catalog database");
    let settings = db.get_settings();
    apply_color_scheme(&settings.theme);

    let (def_w, def_h) = if screenshot_mobile {
        (390, 760)
    } else {
        (1200, 780)
    };
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("DriveCrawl")
        .default_width(def_w)
        .default_height(def_h)
        .build();
    window.set_size_request(360, 480);
    window.set_show_menubar(false);
    window.set_icon_name(Some("drivecrawl"));

    let toast_overlay = adw::ToastOverlay::new();
    let toolbar_view = adw::ToolbarView::new();

    let header = adw::HeaderBar::new();
    let scan_btn = gtk::Button::with_label("Scan Drive");
    scan_btn.set_icon_name("list-add-symbolic");
    scan_btn.set_tooltip_text(Some("Scan Drive into Catalog"));
    scan_btn.add_css_class("suggested-action");
    header.pack_start(&scan_btn);

    let stack = adw::ViewStack::new();
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    let window_title = adw::WindowTitle::new("DriveCrawl", "");
    header.set_title_widget(Some(&switcher));

    // Compact 360px-safe bottom navigation bar for narrow/mobile widths
    let mobile_bar_revealer = gtk::Revealer::builder()
        .reveal_child(false)
        .transition_type(gtk::RevealerTransitionType::SlideUp)
        .build();
    let mobile_bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    mobile_bar.set_homogeneous(true);
    mobile_bar.add_css_class("toolbar");
    let mut mobile_nav_btns: Vec<(&'static str, gtk::ToggleButton)> = Vec::new();
    let nav_suppress = Rc::new(Cell::new(false));
    for (tab_id, tab_lbl, tab_icon) in [
        ("drives", "Drives", "drive-harddisk-symbolic"),
        ("library", "Media", "video-display-symbolic"),
        ("browser", "Files", "folder-symbolic"),
        ("check", "Check", "emblem-ok-symbolic"),
        ("dupes", "Dupes", "edit-copy-symbolic"),
        ("cloud", "Cloud", "folder-remote-symbolic"),
    ] {
        let b = gtk::ToggleButton::new();
        b.add_css_class("flat");
        b.add_css_class("dc-mobile-nav-btn");
        b.set_hexpand(true);
        if tab_id == "drives" {
            b.set_active(true);
        }
        let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);
        vbox.set_halign(gtk::Align::Center);
        let ic = gtk::Image::from_icon_name(tab_icon);
        ic.set_pixel_size(16);
        let lb = gtk::Label::new(Some(tab_lbl));
        lb.add_css_class("dc-mobile-nav-lbl");
        vbox.append(&ic);
        vbox.append(&lb);
        b.set_child(Some(&vbox));

        let st_c = stack.clone();
        let sup_c = Rc::clone(&nav_suppress);
        b.connect_toggled(move |btn| {
            if sup_c.get() {
                return;
            }
            if btn.is_active() {
                st_c.set_visible_child_name(tab_id);
            } else if st_c.visible_child_name().as_deref() == Some(tab_id) {
                sup_c.set(true);
                btn.set_active(true);
                sup_c.set(false);
            }
        });
        mobile_bar.append(&b);
        mobile_nav_btns.push((tab_id, b));
    }
    mobile_bar_revealer.set_child(Some(&mobile_bar));

    let refresh_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some("Refresh Drives & View"));

    let menu = gio::Menu::new();
    menu.append(Some("Preferences…"), Some("win.preferences"));
    menu.append(Some("Export Full Catalog…"), Some("win.export-all"));
    menu.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
    menu.append(Some("About DriveCrawl"), Some("win.about"));

    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .tooltip_text("Main Menu")
        .build();
    header.pack_end(&menu_btn);
    header.pack_end(&refresh_btn);

    toolbar_view.add_top_bar(&header);
    toolbar_view.add_bottom_bar(&mobile_bar_revealer);
    toolbar_view.set_content(Some(&stack));
    toast_overlay.set_child(Some(&toolbar_view));
    window.set_content(Some(&toast_overlay));

    // Toast helper
    let to_toast = toast_overlay.clone();
    let show_toast: Rc<dyn Fn(String)> = Rc::new(move |msg: String| {
        to_toast.add_toast(adw::Toast::new(&msg));
    });

    // Window provider
    let win_ref: gtk::Window = window.clone().upcast();
    let win_provider: Rc<dyn Fn() -> gtk::Window> = Rc::new(move || win_ref.clone());

    // Live mount lookup helper (cached per refresh, resolved via lsblk/findmnt + catalog DB)
    let db_live = db.clone();
    let check_page_slot: Rc<RefCell<Option<Rc<CheckPage>>>> = Rc::new(RefCell::new(None));
    let cps_for_live = Rc::clone(&check_page_slot);

    let get_live_mount: Rc<dyn Fn(Option<i64>) -> Option<PathBuf>> =
        Rc::new(move |drive_id: Option<i64>| -> Option<PathBuf> {
            let Some(did) = drive_id else {
                return cps_for_live
                    .borrow()
                    .as_ref()
                    .and_then(|cp| cp.active_target_path());
            };
            let drv = db_live.get_drive_by_id(did)?;
            let mounted = list_mounted_drives();
            if !drv.uuid.is_empty() {
                if let Some(m) = mounted.iter().find(|m| m.uuid == drv.uuid) {
                    return Some(PathBuf::from(&m.mount_point));
                }
            }
            if !drv.mount_point.is_empty() {
                let p = PathBuf::from(&drv.mount_point);
                if p.exists() {
                    return Some(p);
                }
            }
            None
        });

    // Shared refresh callback populated after pages are constructed
    let refresh_all_slot: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    let ras_trigger = Rc::clone(&refresh_all_slot);
    let trigger_refresh_all: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(ref f) = *ras_trigger.borrow() {
            f();
        }
    });

    // Verify BLAKE3 handler (background thread)
    let db_hash = db.clone();
    let gl_hash = Rc::clone(&get_live_mount);
    let toast_hash = Rc::clone(&show_toast);
    let win_hash = Rc::clone(&win_provider);
    let ref_hash = Rc::clone(&trigger_refresh_all);
    let on_verify_hash: Rc<dyn Fn(FileRecord, Vec<MatchEntry>)> =
        Rc::new(move |mut file: FileRecord, matches: Vec<MatchEntry>| {
            let Some(mnt) = gl_hash(file.drive_id) else {
                toast_hash("Drive is offline — cannot read file for hashing.".into());
                return;
            };
            let Some(live_a) = resolve_live_path(&file, &mnt) else {
                toast_hash("Source file is missing from mounted drive.".into());
                return;
            };
            let mut peer: Option<(FileRecord, PathBuf, String)> = None;
            for m in &matches {
                if let Some(pmnt) = gl_hash(m.file.drive_id) {
                    if let Some(pb) = resolve_live_path(&m.file, &pmnt) {
                        peer = Some((m.file.clone(), pb, m.file.drive_label.clone()));
                        break;
                    }
                }
            }

            toast_hash(format!("Hashing {} with BLAKE3…", file.name));
            let (tx, rx) = async_channel::unbounded::<Result<String, String>>();
            let db_bg = db_hash.clone();
            let file_id = file.id;
            let fname = file.name.clone();
            std::thread::spawn(move || {
                if let Some((mut pb_rec, pb, plabel)) = peer {
                    match verify_pair_hashes(Some(&db_bg), &mut file, &live_a, &mut pb_rec, &pb) {
                        Ok((ha, hb, same)) => {
                            let msg = if same {
                                format!(
                                    "VERIFIED IDENTICAL ({fname})\nCopy A: {}\nCopy B ({plabel}): {}\n\nBoth files are bit-for-bit identical.",
                                    ha, hb
                                )
                            } else {
                                format!(
                                    "DIFFERENT CONTENT ({fname})\nCopy A: {}\nCopy B ({plabel}): {}\n\nFiles differ at byte level (different encode or version).",
                                    ha, hb
                                )
                            };
                            let _ = tx.send_blocking(Ok(msg));
                        }
                        Err(e) => {
                            let _ = tx.send_blocking(Err(e.to_string()));
                        }
                    }
                } else {
                    match compute_blake3(&live_a) {
                        Ok(ha) => {
                            if let Some(fid) = file_id {
                                let _ = db_bg.update_file_hash(fid, &ha);
                            }
                            let _ = tx.send_blocking(Ok(format!(
                                "BLAKE3 Checksum for {fname}:\n\n{ha}\n\n(No mounted peer copy was available for side-by-side comparison.)"
                            )));
                        }
                        Err(e) => {
                            let _ = tx.send_blocking(Err(e.to_string()));
                        }
                    }
                }
            });

            let win_c = win_hash();
            let toast_c = Rc::clone(&toast_hash);
            let ref_c = Rc::clone(&ref_hash);
            glib::spawn_future_local(async move {
                if let Ok(res) = rx.recv().await {
                    match res {
                        Ok(body) => {
                            ref_c();
                            let dlg = adw::AlertDialog::builder()
                                .heading("BLAKE3 Verification")
                                .body(&body)
                                .build();
                            dlg.add_response("ok", "OK");
                            dlg.set_default_response(Some("ok"));
                            dlg.present(Some(&win_c));
                        }
                        Err(e) => toast_c(format!("Hash failed: {e}")),
                    }
                }
            });
        });

    // Safe cleanup handler
    let db_clean = db.clone();
    let gl_clean = Rc::clone(&get_live_mount);
    let toast_clean = Rc::clone(&show_toast);
    let win_clean = Rc::clone(&win_provider);
    let ref_clean = Rc::clone(&trigger_refresh_all);
    let on_cleanup: Rc<dyn Fn(FileRecord, String)> =
        Rc::new(move |file: FileRecord, mode: String| {
            let Some(mnt) = gl_clean(file.drive_id) else {
                toast_clean("Drive is currently offline.".into());
                return;
            };
            let companions = if file.category == "video" {
                resolve_live_path(&file, &mnt)
                    .map(|p| find_companion_subtitles(&p))
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            let win = win_clean();
            let db_c = db_clean.clone();
            let toast_c = Rc::clone(&toast_clean);
            let ref_c = Rc::clone(&ref_clean);
            let file_c = file.clone();
            let mode_c = mode.clone();
            show_cleanup_confirmation(&win, &file, &mode, &companions, Rc::new(move |inc_subs| {
                let s = db_c.get_settings();
                let qdir = if s.quarantine_dir.trim().is_empty() {
                    None
                } else {
                    Some(PathBuf::from(&s.quarantine_dir))
                };
                let db_opt = if file_c.id.is_some() { Some(&db_c) } else { None };
                match cleanup_file(db_opt, &file_c, &mnt, &mode_c, qdir.as_deref(), inc_subs) {
                    Ok(res) => {
                        toast_c(format!(
                            "Removed {} file(s), freed {}",
                            res.removed_paths.len(),
                            format_size(res.bytes_freed)
                        ));
                        ref_c();
                    }
                    Err(e) => {
                        toast_c(format!("Cleanup failed: {e}"));
                    }
                }
            }));
        });

    // Build all 6 pages
    let check_page = Rc::new(CheckPage::new(
        db.clone(),
        Rc::clone(&on_verify_hash),
        Rc::clone(&on_cleanup),
        Rc::clone(&show_toast),
        Rc::clone(&win_provider),
        Rc::clone(&trigger_refresh_all),
    ));
    *check_page_slot.borrow_mut() = Some(Rc::clone(&check_page));

    let library_page = Rc::new(LibraryPage::new(db.clone()));

    let browser_page = Rc::new(BrowserPage::new(
        db.clone(),
        Rc::clone(&get_live_mount),
        Rc::clone(&on_verify_hash),
        Rc::clone(&on_cleanup),
        Rc::clone(&show_toast),
        Rc::clone(&win_provider),
    ));

    let dupes_page = Rc::new(DuplicatesPage::new(
        db.clone(),
        Rc::clone(&get_live_mount),
        Rc::clone(&on_verify_hash),
        Rc::clone(&on_cleanup),
        Rc::clone(&show_toast),
        Rc::clone(&win_provider),
    ));

    let cloud_page = Rc::new(CloudPage::new(
        db.clone(),
        Rc::clone(&show_toast),
        Rc::clone(&win_provider),
        Rc::clone(&trigger_refresh_all),
    ));

    // Drives page callbacks
    let win_drv = Rc::clone(&win_provider);
    let db_drv = db.clone();
    let stack_drv = stack.clone();
    let browser_drv = Rc::clone(&browser_page);
    let check_drv = Rc::clone(&check_page);
    let toast_drv = Rc::clone(&show_toast);
    let ref_drv = Rc::clone(&trigger_refresh_all);

    let win_drv2 = Rc::clone(&win_drv);
    let db_drv2 = db_drv.clone();
    let ref_drv2 = Rc::clone(&ref_drv);
    let toast_drv2 = Rc::clone(&toast_drv);

    let win_drv3 = Rc::clone(&win_drv);
    let db_drv3 = db_drv.clone();
    let ref_drv3 = Rc::clone(&ref_drv);
    let toast_drv3 = Rc::clone(&toast_drv);

    let db_drv4 = db_drv.clone();
    let win_drv4 = Rc::clone(&win_drv);
    let toast_drv4 = Rc::clone(&toast_drv);

    let drives_callbacks = DrivesCallbacks {
        on_scan: Rc::new(move |path: String, label: String| {
            let t = Rc::clone(&toast_drv2);
            let r = Rc::clone(&ref_drv2);
            show_scan_dialog(
                &win_drv2(),
                db_drv2.clone(),
                &path,
                &label,
                Rc::new(move |saved| {
                    t(format!(
                        "Indexed '{}' ({} files)",
                        saved.label, saved.file_count
                    ));
                    r();
                }),
            );
        }),
        on_check: Rc::new(move |path: String, label: String| {
            stack_drv.set_visible_child_name("check");
            check_drv.check_path(&path, Some(&label));
        }),
        on_browse: Rc::new({
            let stack_b = stack.clone();
            move |drive_id: i64| {
                browser_drv.select_drive(drive_id);
                stack_b.set_visible_child_name("browser");
            }
        }),
        on_export: Rc::new(move |drive: DriveRecord| {
            let s = db_drv4.get_settings();
            let rows = db_drv4.query_files(
                Some(drive.id),
                None,
                true,
                "",
                None,
                "all",
                s.case_sensitive,
                s.ignore_empty_files,
                s.include_within_drive,
                "name",
                false,
                100_000,
                0,
            );
            let dlg = gtk::FileDialog::builder()
                .title(&format!("Export '{}' Catalog", drive.label))
                .modal(true)
                .initial_name(&format!("{}-catalog.csv", drive.label))
                .build();
            let t = Rc::clone(&toast_drv4);
            let lbl = drive.label.clone();
            dlg.save(Some(&win_drv4()), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(p) = file.path() {
                        match export_file_rows(&rows, &p, &format!("DriveCrawl Catalog - {lbl}")) {
                            Ok(out) => t(format!("Exported to {}", out.display())),
                            Err(e) => t(format!("Export failed: {e}")),
                        }
                    }
                }
            });
        }),
        on_forget: Rc::new(move |drive: DriveRecord| {
            let db_f = db_drv3.clone();
            let t = Rc::clone(&toast_drv3);
            let r = Rc::clone(&ref_drv3);
            let dclone = drive.clone();
            show_forget_drive_confirmation(
                &win_drv3(),
                &drive,
                Rc::new(move || {
                    match db_f.remove_drive(dclone.id) {
                        Ok(true) => {
                            t(format!("Removed '{}' from catalog", dclone.label));
                            r();
                        }
                        Ok(false) => t("Drive was already removed.".into()),
                        Err(e) => t(format!("Remove failed: {e}")),
                    }
                }),
            );
        }),
    };

    let drives_page = Rc::new(DrivesPage::new(db.clone(), drives_callbacks));

    // Populate ViewStack (desktop ViewSwitcher shows full titles; compact bottom bar uses short labels)
    stack.add_titled_with_icon(
        &drives_page.widget,
        Some("drives"),
        "Drives",
        "drive-harddisk-symbolic",
    );
    stack.add_titled_with_icon(
        &library_page.widget,
        Some("library"),
        "TV & Movies",
        "video-display-symbolic",
    );
    stack.add_titled_with_icon(
        &browser_page.widget,
        Some("browser"),
        "Browser",
        "folder-symbolic",
    );
    stack.add_titled_with_icon(
        &check_page.widget,
        Some("check"),
        "Check",
        "emblem-ok-symbolic",
    );
    stack.add_titled_with_icon(
        &dupes_page.widget,
        Some("dupes"),
        "Duplicates",
        "edit-copy-symbolic",
    );
    stack.add_titled_with_icon(
        &cloud_page.widget,
        Some("cloud"),
        "Cloud",
        "folder-remote-symbolic",
    );

    // Populate refresh_all closure
    {
        let dp = Rc::clone(&drives_page);
        let lp = Rc::clone(&library_page);
        let bp = Rc::clone(&browser_page);
        let cp = Rc::clone(&check_page);
        let up = Rc::clone(&dupes_page);
        let cl = Rc::clone(&cloud_page);
        *refresh_all_slot.borrow_mut() = Some(Rc::new(move || {
            dp.refresh();
            lp.refresh();
            bp.refresh();
            cp.refresh();
            up.refresh();
            cl.refresh();
        }));
    }

    // Header Scan Drive button
    {
        let win_s = Rc::clone(&win_provider);
        let db_s = db.clone();
        let toast_s = Rc::clone(&show_toast);
        let ref_s = Rc::clone(&trigger_refresh_all);
        scan_btn.connect_clicked(move |_| {
            let t = Rc::clone(&toast_s);
            let r = Rc::clone(&ref_s);
            show_scan_dialog(
                &win_s(),
                db_s.clone(),
                "",
                "",
                Rc::new(move |saved| {
                    t(format!(
                        "Indexed '{}' ({} files)",
                        saved.label, saved.file_count
                    ));
                    r();
                }),
            );
        });
    }

    // Refresh button & page switch refresh
    {
        let ref_b = Rc::clone(&trigger_refresh_all);
        refresh_btn.connect_clicked(move |_| ref_b());
    }
    {
        let cl = Rc::clone(&cloud_page);
        let lp = Rc::clone(&library_page);
        let up = Rc::clone(&dupes_page);
        let cloud_loaded_once = Rc::new(std::cell::Cell::new(false));
        let nav_btns_sync = mobile_nav_btns.clone();
        let nav_sup_sync = Rc::clone(&nav_suppress);
        stack.connect_visible_child_name_notify(move |st| {
            let name = st.visible_child_name().map(|g| g.to_string());
            nav_sup_sync.set(true);
            for (id, b) in &nav_btns_sync {
                b.set_active(name.as_deref() == Some(*id));
            }
            nav_sup_sync.set(false);
            match name.as_deref() {
                Some("library") => lp.refresh(),
                Some("dupes") => up.refresh(),
                Some("cloud") => {
                    if !cloud_loaded_once.get() {
                        cloud_loaded_once.set(true);
                        cl.refresh();
                    }
                }
                _ => {}
            }
        });
    }

    // Window actions (exposed via Global Menu, HeaderBar menu, and GTK4 accelerators)
    {
        let act_scan = gio::SimpleAction::new("scan-drive", None);
        let win_s = Rc::clone(&win_provider);
        let db_s = db.clone();
        let toast_s = Rc::clone(&show_toast);
        let ref_s = Rc::clone(&trigger_refresh_all);
        act_scan.connect_activate(move |_, _| {
            let t = Rc::clone(&toast_s);
            let r = Rc::clone(&ref_s);
            show_scan_dialog(
                &win_s(),
                db_s.clone(),
                "",
                "",
                Rc::new(move |saved| {
                    t(format!(
                        "Indexed '{}' ({} files)",
                        saved.label, saved.file_count
                    ));
                    r();
                }),
            );
        });
        window.add_action(&act_scan);

        let act_check = gio::SimpleAction::new("check-drive", None);
        let st_chk = stack.clone();
        act_check.connect_activate(move |_, _| {
            st_chk.set_visible_child_name("check");
        });
        window.add_action(&act_check);

        let act_refresh = gio::SimpleAction::new("refresh", None);
        let ref_act = Rc::clone(&trigger_refresh_all);
        act_refresh.connect_activate(move |_, _| ref_act());
        window.add_action(&act_refresh);

        let act_focus = gio::SimpleAction::new("focus-search", None);
        let st_f = stack.clone();
        let bp_f = Rc::clone(&browser_page);
        let lp_f = Rc::clone(&library_page);
        let cp_f = Rc::clone(&check_page);
        act_focus.connect_activate(move |_, _| match st_f.visible_child_name().as_deref() {
            Some("library") => lp_f.focus_search(),
            Some("check") => cp_f.focus_search(),
            _ => {
                st_f.set_visible_child_name("browser");
                bp_f.focus_search();
            }
        });
        window.add_action(&act_focus);

        let act_nav = gio::SimpleAction::new("nav", Some(glib::VariantTy::STRING));
        let st_nav = stack.clone();
        act_nav.connect_activate(move |_, param| {
            if let Some(tab) = param.and_then(|v| v.str()) {
                st_nav.set_visible_child_name(tab);
            }
        });
        window.add_action(&act_nav);

        let act_prefs = gio::SimpleAction::new("preferences", None);
        let win_p = Rc::clone(&win_provider);
        let db_p = db.clone();
        let ref_p = Rc::clone(&trigger_refresh_all);
        let toast_p = Rc::clone(&show_toast);
        act_prefs.connect_activate(move |_, _| {
            let r = Rc::clone(&ref_p);
            let t = Rc::clone(&toast_p);
            show_preferences_dialog(
                &win_p(),
                db_p.clone(),
                Rc::new(move |saved: AppSettings| {
                    apply_color_scheme(&saved.theme);
                    t("Preferences saved".into());
                    r();
                }),
            );
        });
        window.add_action(&act_prefs);

        let act_export = gio::SimpleAction::new("export-all", None);
        let db_e = db.clone();
        let win_e = Rc::clone(&win_provider);
        let toast_e = Rc::clone(&show_toast);
        act_export.connect_activate(move |_, _| {
            let s = db_e.get_settings();
            let rows = db_e.query_files(
                None,
                None,
                true,
                "",
                None,
                "all",
                s.case_sensitive,
                s.ignore_empty_files,
                s.include_within_drive,
                "name",
                false,
                150_000,
                0,
            );
            let dlg = gtk::FileDialog::builder()
                .title("Export Entire Catalog (CSV or JSON)")
                .modal(true)
                .initial_name("drivecrawl-full-catalog.csv")
                .build();
            let t = Rc::clone(&toast_e);
            dlg.save(Some(&win_e()), gio::Cancellable::NONE, move |res| {
                if let Ok(f) = res {
                    if let Some(p) = f.path() {
                        match export_file_rows(&rows, &p, "DriveCrawl Full Catalog") {
                            Ok(out) => t(format!("Exported to {}", out.display())),
                            Err(e) => t(format!("Export failed: {e}")),
                        }
                    }
                }
            });
        });
        window.add_action(&act_export);

        let act_shortcuts = gio::SimpleAction::new("shortcuts", None);
        let win_sc = Rc::clone(&win_provider);
        act_shortcuts.connect_activate(move |_, _| {
            let body = "\
Ctrl+N          Scan Drive into Catalog\n\
Ctrl+K          Open Check Drive Tab\n\
Ctrl+R / F5     Refresh Drives & View\n\
Ctrl+E          Export Full Catalog\n\
Ctrl+F          Find in Catalog / Active Tab\n\
Ctrl+1 .. 6     Switch Workspace Tab\n\
Ctrl+,          Preferences\n\
Ctrl+Q          Quit DriveCrawl";
            let dlg = adw::AlertDialog::builder()
                .heading("Keyboard Shortcuts")
                .body(body)
                .build();
            dlg.add_response("close", "Close");
            dlg.set_default_response(Some("close"));
            dlg.present(Some(&win_sc()));
        });
        window.add_action(&act_shortcuts);

        let act_about = gio::SimpleAction::new("about", None);
        let win_a = Rc::clone(&win_provider);
        act_about.connect_activate(move |_, _| show_about_dialog(&win_a()));
        window.add_action(&act_about);
    }

    // Initial load
    let _ = HashMap::<String, String>::new();
    drives_page.refresh();
    library_page.refresh();
    browser_page.refresh();
    dupes_page.refresh();

    // Adaptive Breakpoint (GNOME mobile <= 760sp)
    let bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        760.0,
        adw::LengthUnit::Sp,
    ));
    {
        let h = header.clone();
        let wt = window_title.clone();
        let sb = mobile_bar_revealer.clone();
        let dp = Rc::clone(&drives_page);
        let lp = Rc::clone(&library_page);
        let bpp = Rc::clone(&browser_page);
        let chkp = Rc::clone(&check_page);
        let cp = Rc::clone(&cloud_page);
        let up = Rc::clone(&dupes_page);
        bp.connect_apply(move |_| {
            h.set_title_widget(Some(&wt));
            sb.set_reveal_child(true);
            dp.set_compact(true);
            lp.set_compact(true);
            bpp.set_compact(true);
            chkp.set_compact(true);
            cp.set_compact(true);
            up.set_compact(true);
        });
    }
    {
        let h = header.clone();
        let sw = switcher.clone();
        let sb = mobile_bar_revealer.clone();
        let dp = Rc::clone(&drives_page);
        let lp = Rc::clone(&library_page);
        let bpp = Rc::clone(&browser_page);
        let chkp = Rc::clone(&check_page);
        let cp = Rc::clone(&cloud_page);
        let up = Rc::clone(&dupes_page);
        bp.connect_unapply(move |_| {
            h.set_title_widget(Some(&sw));
            sb.set_reveal_child(false);
            dp.set_compact(false);
            lp.set_compact(false);
            bpp.set_compact(false);
            chkp.set_compact(false);
            cp.set_compact(false);
            up.set_compact(false);
        });
    }
    window.add_breakpoint(bp);

    window.present();

    if let Some(dir) = screenshot_dir {
        let _ = std::fs::create_dir_all(&dir);
        mobile_bar_revealer.set_transition_duration(0);
        let w = window.clone();
        let st = stack.clone();
        let lp = Rc::clone(&library_page);
        let bp_ss = Rc::clone(&browser_page);
        let cp = Rc::clone(&check_page);
        let up = Rc::clone(&dupes_page);
        let to_log = toast_overlay.clone();
        let hdr_log = header.clone();
        let mob_log = mobile_bar_revealer.clone();
        let chk_p = screenshot_check_path;

        let log_min_w = move |win: &adw::ApplicationWindow, tab: &str| {
            let (win_min_w, _, _, _) = win.measure(gtk::Orientation::Horizontal, -1);
            let (to_min_w, _, _, _) = to_log.measure(gtk::Orientation::Horizontal, -1);
            let (to_min_h, _, _, _) = to_log.measure(gtk::Orientation::Vertical, -1);
            let (hdr_min_w, _, _, _) = hdr_log.measure(gtk::Orientation::Horizontal, -1);
            let (mob_min_w, _, _, _) = mob_log.measure(gtk::Orientation::Horizontal, -1);
            println!(
                "MEASURE[{tab}] win_min_w={win_min_w} toast_min_w={to_min_w} toast_min_h={to_min_h} hdr_min_w={hdr_min_w} mob_min_w={mob_min_w}"
            );
        };

        // Capture each native GTK4 view sequentially after layout settles
        glib::timeout_add_local_once(std::time::Duration::from_millis(850), move || {
            st.set_visible_child_name("drives");
            w.queue_draw();
            let w2 = w.clone();
            let d2 = dir.clone();
            let st2 = st.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(550), move || {
                log_min_w(&w2, "drives");
                let prefix = if screenshot_mobile { "mobile-" } else { "" };
                capture_window_png(&w2, &d2.join(format!("{prefix}drives.png")));

                st2.set_visible_child_name("library");
                lp.select_first_series();
                w2.queue_draw();
                let w3 = w2.clone();
                let d3 = d2.clone();
                let st3 = st2.clone();
                glib::timeout_add_local_once(std::time::Duration::from_millis(750), move || {
                    log_min_w(&w3, "library");
                    capture_window_png(&w3, &d3.join(format!("{prefix}library.png")));

                    st3.set_visible_child_name("browser");
                    if !screenshot_mobile {
                        bp_ss.select_first_drive();
                    }
                    w3.queue_draw();
                    let w4 = w3.clone();
                    let d4 = d3.clone();
                    let st4 = st3.clone();
                    glib::timeout_add_local_once(std::time::Duration::from_millis(650), move || {
                        log_min_w(&w4, "browser");
                        if !screenshot_mobile {
                            capture_window_png(&w4, &d4.join("browser.png"));
                        }

                        st4.set_visible_child_name("check");
                        if let Some(ref p) = chk_p {
                            cp.check_path(&p.to_string_lossy(), Some("USB_Incoming_4TB"));
                        }
                        let w5 = w4.clone();
                        let d5 = d4.clone();
                        let st5 = st4.clone();
                        glib::timeout_add_local_once(std::time::Duration::from_millis(950), move || {
                            log_min_w(&w5, "check");
                            capture_window_png(&w5, &d5.join(format!("{prefix}check.png")));

                            st5.set_visible_child_name("dupes");
                            up.refresh();
                            up.select_first_group();
                            w5.queue_draw();
                            let w6 = w5.clone();
                            let d6 = d5.clone();
                            let st6 = st5.clone();
                            glib::timeout_add_local_once(std::time::Duration::from_millis(850), move || {
                                log_min_w(&w6, "dupes");
                                if !screenshot_mobile {
                                    capture_window_png(&w6, &d6.join("duplicates.png"));
                                }

                                st6.set_visible_child_name("cloud");
                                w6.queue_draw();
                                let w7 = w6.clone();
                                let d7 = d6.clone();
                                glib::timeout_add_local_once(std::time::Duration::from_millis(950), move || {
                                    log_min_w(&w7, "cloud");
                                    if !screenshot_mobile {
                                        capture_window_png(&w7, &d7.join("cloud.png"));
                                    }
                                    w7.close();
                                });
                            });
                        });
                    });
                });
            });
        });
    }
}
