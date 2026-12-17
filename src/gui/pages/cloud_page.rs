use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use chrono::Local;
use gtk4 as gtk;
use gtk::{gio, glib, pango, prelude::*};
use libadwaita as adw;
use adw::prelude::*;

use crate::db::CatalogDB;
use crate::drives::list_mounted_drives;
use crate::gui::models::RemoteEntryData;
use crate::gui::style::{
    gtk_icon_for_file, gtk_icon_for_remote, make_status_pill, update_status_pill,
};
use crate::models::{
    format_size, FileStatus, FolderSummary, JobStatus, MountedDrive, RcloneRemote, RemoteEntry,
    TransferJob,
};
use crate::rclone::{
    build_remote_tree, check_remote_folder_dupes, index_downloaded_path, is_rclone_installed,
    list_remote_path_streaming, list_remotes, run_rclone_transfer, RemoteTree,
};

enum ListWorkerMsg {
    Remotes(Vec<RcloneRemote>),
    ScanProgress(usize, String),
    TreeReady(RemoteTree, String),
    ScanCancelled,
    Err(String),
}

enum TransferMsg {
    Progress(TransferJob),
    Finished(TransferJob),
}

fn format_cloud_pct(
    dup_files: u64,
    total_files: u64,
    dup_bytes: u64,
    total_bytes: u64,
    pct: f64,
) -> (&'static str, &'static str, String) {
    if total_files == 0 {
        ("muted", "dc-folder-bar-unique", "Empty".to_string())
    } else if dup_files == 0 {
        ("unique", "dc-folder-bar-unique", "0% dup".to_string())
    } else if (total_bytes > 0 && dup_bytes >= total_bytes)
        || (total_bytes == 0 && dup_files >= total_files)
        || pct >= 99.95
    {
        ("exact", "dc-folder-bar-exact", "100% dup".to_string())
    } else if pct < 1.0 {
        ("media", "dc-folder-bar-media", "<1% dup".to_string())
    } else {
        ("media", "dc-folder-bar-media", format!("{pct:.0}% dup"))
    }
}

#[derive(Clone)]
pub struct CloudPage {
    pub widget: gtk::Box,
    db: CatalogDB,
    show_toast: Rc<dyn Fn(String)>,
    win_provider: Rc<dyn Fn() -> gtk::Window>,
    on_catalog_changed: Rc<dyn Fn()>,
    banner: adw::Banner,
    status_overlay: adw::StatusPage,
    main_split: adw::OverlaySplitView,
    sidebar_toggle: gtk::ToggleButton,
    remotes_list: gtk::ListBox,
    dest_dropdown: gtk::DropDown,
    dest_entry: gtk::Entry,
    skip_dupes_switch: gtk::Switch,
    skip_small_lbl: gtk::Label,
    skip_small_switch: gtk::Switch,
    auto_index_switch: gtk::Switch,
    crumb_lbl: gtk::Label,
    up_btn: gtk::Button,
    rescan_btn: gtk::Button,
    cancel_scan_btn: gtk::Button,
    search_entry: gtk::SearchEntry,
    summary_lbl: gtk::Label,
    summary_pill: gtk::Label,
    summary_bar: gtk::ProgressBar,
    status_lbl: gtk::Label,
    store: gio::ListStore,
    insp_title: gtk::Label,
    insp_details: gtk::Box,
    transfer_listbox: gtk::ListBox,
    transfer_progress: gtk::ProgressBar,
    transfer_status_lbl: gtk::Label,
    cancel_btn: gtk::Button,
    remotes_cache: Rc<RefCell<Vec<RcloneRemote>>>,
    mounted_cache: Rc<RefCell<Vec<MountedDrive>>>,
    trees_cache: Rc<RefCell<HashMap<String, RemoteTree>>>,
    current_remote: Rc<RefCell<String>>,
    current_subpath: Rc<RefCell<String>>,
    entries_cache: Rc<RefCell<Vec<RemoteEntry>>>,
    selected_paths: Rc<RefCell<HashSet<String>>>,
    search_text: Rc<RefCell<String>>,
    filter_mode: Rc<RefCell<String>>,
    queue: Rc<RefCell<VecDeque<TransferJob>>>,
    active_job: Rc<RefCell<Option<TransferJob>>>,
    history_jobs: Rc<RefCell<Vec<TransferJob>>>,
    cancel_flag: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    scan_cancel_flag: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    scan_gen: Rc<Cell<u64>>,
    suppress_dd: Rc<Cell<bool>>,
    suppress_switches: Rc<Cell<bool>>,
    chip_btns: Vec<(&'static str, gtk::ToggleButton)>,
}

impl CloudPage {
    pub fn new(
        db: CatalogDB,
        show_toast: Rc<dyn Fn(String)>,
        win_provider: Rc<dyn Fn() -> gtk::Window>,
        on_catalog_changed: Rc<dyn Fn()>,
    ) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);

        let banner = adw::Banner::builder()
            .title("rclone recursive scan ready")
            .revealed(false)
            .build();
        widget.append(&banner);

        let status_overlay = adw::StatusPage::builder()
            .icon_name("folder-remote-symbolic")
            .title("Cloud Transfers via Rclone")
            .description("Browse rclone remotes recursively, see folder duplicate %, and compare files against your cataloged hard drives before downloading.")
            .visible(false)
            .vexpand(true)
            .build();
        widget.append(&status_overlay);

        let main_split = adw::OverlaySplitView::builder()
            .min_sidebar_width(220.0)
            .max_sidebar_width(300.0)
            .sidebar_width_fraction(0.28)
            .build();
        main_split.set_vexpand(true);

        // Left Sidebar: Remotes + Destination Hard Drive + Transfer Switches
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 10);
        sidebar.add_css_class("dc-sidebar");

        let rem_hdr = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let rem_lbl = gtk::Label::new(Some("RCLONE REMOTES"));
        rem_lbl.set_xalign(0.0);
        rem_lbl.set_hexpand(true);
        rem_lbl.add_css_class("heading");
        rem_lbl.add_css_class("dim-label");
        let refresh_rem_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
        refresh_rem_btn.add_css_class("flat");
        refresh_rem_btn.set_tooltip_text(Some("Reload rclone remotes"));
        rem_hdr.append(&rem_lbl);
        rem_hdr.append(&refresh_rem_btn);
        sidebar.append(&rem_hdr);

        let rem_scroll = gtk::ScrolledWindow::new();
        rem_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        rem_scroll.set_min_content_height(130);
        rem_scroll.set_vexpand(true);
        let remotes_list = gtk::ListBox::new();
        remotes_list.add_css_class("navigation-sidebar");
        remotes_list.set_selection_mode(gtk::SelectionMode::Single);
        rem_scroll.set_child(Some(&remotes_list));
        sidebar.append(&rem_scroll);

        sidebar.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let dst_lbl = gtk::Label::new(Some("DESTINATION HARD DRIVE"));
        dst_lbl.set_xalign(0.0);
        dst_lbl.add_css_class("heading");
        dst_lbl.add_css_class("dim-label");
        sidebar.append(&dst_lbl);

        let dest_dropdown = gtk::DropDown::from_strings(&["Custom folder…"]);
        let dd_factory = gtk::SignalListItemFactory::new();
        dd_factory.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lb = gtk::Label::new(None);
            lb.set_xalign(0.0);
            lb.set_ellipsize(pango::EllipsizeMode::Middle);
            item.set_child(Some(&lb));
        });
        dd_factory.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lb = item.child().and_downcast::<gtk::Label>().unwrap();
            if let Some(str_obj) = item.item().and_downcast::<gtk::StringObject>() {
                lb.set_text(&str_obj.string());
            }
        });
        dest_dropdown.set_factory(Some(&dd_factory));
        sidebar.append(&dest_dropdown);

        let dst_box = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let dest_entry = gtk::Entry::new();
        dest_entry.set_placeholder_text(Some("/mnt/drive/Downloads"));
        dest_entry.set_hexpand(true);
        let dst_browse = gtk::Button::from_icon_name("folder-open-symbolic");
        dst_box.append(&dest_entry);
        dst_box.append(&dst_browse);
        sidebar.append(&dst_box);

        let settings = db.get_settings();
        let skip_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let skip_lbl = gtk::Label::new(Some("Skip Existing Dupes"));
        skip_lbl.set_hexpand(true);
        skip_lbl.set_xalign(0.0);
        skip_lbl.set_ellipsize(pango::EllipsizeMode::End);
        let skip_dupes_switch = gtk::Switch::new();
        skip_dupes_switch.set_active(settings.rclone_skip_dupes);
        skip_dupes_switch.set_valign(gtk::Align::Center);
        skip_row.append(&skip_lbl);
        skip_row.append(&skip_dupes_switch);
        sidebar.append(&skip_row);

        let small_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let skip_small_lbl = gtk::Label::new(Some(&format!(
            "Skip Files < {} MB",
            settings.rclone_min_size_mb.max(1)
        )));
        skip_small_lbl.set_hexpand(true);
        skip_small_lbl.set_xalign(0.0);
        skip_small_lbl.set_ellipsize(pango::EllipsizeMode::End);
        skip_small_lbl.set_tooltip_text(Some(
            "Exempt files smaller than this threshold from rclone transfers (configurable in Preferences)",
        ));
        let skip_small_switch = gtk::Switch::new();
        skip_small_switch.set_active(settings.rclone_skip_small_files);
        skip_small_switch.set_valign(gtk::Align::Center);
        small_row.append(&skip_small_lbl);
        small_row.append(&skip_small_switch);
        sidebar.append(&small_row);

        let idx_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let idx_lbl = gtk::Label::new(Some("Auto-Index Downloads"));
        idx_lbl.set_hexpand(true);
        idx_lbl.set_xalign(0.0);
        idx_lbl.set_ellipsize(pango::EllipsizeMode::End);
        let auto_index_switch = gtk::Switch::new();
        auto_index_switch.set_active(settings.rclone_auto_index);
        auto_index_switch.set_valign(gtk::Align::Center);
        idx_row.append(&idx_lbl);
        idx_row.append(&auto_index_switch);
        sidebar.append(&idx_row);

        main_split.set_sidebar(Some(&sidebar));

        // Right Area: Navigation bar + Summary + Remote table + Inspector + Transfer Queue
        let right = gtk::Box::new(gtk::Orientation::Vertical, 8);
        right.set_margin_top(10);
        right.set_margin_bottom(10);
        right.set_margin_start(10);
        right.set_margin_end(10);

        let nav = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let sidebar_toggle = gtk::ToggleButton::new();
        sidebar_toggle.set_icon_name("sidebar-show-symbolic");
        sidebar_toggle.set_tooltip_text(Some("Toggle Remotes & Destination Sidebar"));
        sidebar_toggle.set_visible(false);
        main_split
            .bind_property("show-sidebar", &sidebar_toggle, "active")
            .bidirectional()
            .sync_create()
            .build();
        nav.append(&sidebar_toggle);

        let up_btn = gtk::Button::from_icon_name("go-up-symbolic");
        up_btn.set_tooltip_text(Some("Parent Cloud Folder"));
        up_btn.set_sensitive(false);
        nav.append(&up_btn);

        let crumb_lbl = gtk::Label::new(Some("Select an rclone remote"));
        crumb_lbl.set_xalign(0.0);
        crumb_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
        crumb_lbl.set_hexpand(true);
        crumb_lbl.add_css_class("heading");
        nav.append(&crumb_lbl);
        right.append(&nav);

        let action_flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .build();

        let rescan_btn = gtk::Button::with_label("Rescan Remote");
        rescan_btn.set_tooltip_text(Some(
            "Recursively re-index all folders and files from this rclone remote",
        ));
        rescan_btn.set_sensitive(false);
        action_flow.append(&rescan_btn);

        let cancel_scan_btn = gtk::Button::with_label("Cancel Scan");
        cancel_scan_btn.set_visible(false);
        action_flow.append(&cancel_scan_btn);

        let select_new_btn = gtk::Button::with_label("Select All New");
        action_flow.append(&select_new_btn);

        let pull_btn = gtk::Button::with_label("Transfer Selected");
        pull_btn.add_css_class("suggested-action");
        action_flow.append(&pull_btn);
        right.append(&action_flow);

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some(
            "Search all recursive files in current folder…",
        ));
        search_entry.set_hexpand(true);
        right.append(&search_entry);

        let filter_row = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .min_children_per_line(2)
            .max_children_per_line(5)
            .build();

        let mut chip_btns = Vec::new();
        for (key, lbl) in [
            ("all", "All"),
            ("new", "New Only"),
            ("dupe", "On Drives"),
            ("flat", "All Files"),
        ] {
            let b = gtk::ToggleButton::with_label(lbl);
            b.add_css_class("dc-chip");
            if key == "all" {
                b.set_active(true);
            }
            filter_row.append(&b);
            chip_btns.push((key, b));
        }

        let status_lbl = gtk::Label::new(Some("Ready"));
        status_lbl.add_css_class("dim-label");
        status_lbl.set_ellipsize(pango::EllipsizeMode::End);
        filter_row.append(&status_lbl);
        right.append(&filter_row);

        // Cloud Folder Duplicate % Summary Card
        let summary_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        summary_card.add_css_class("dc-folder-summary");

        let summary_top = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let summary_lbl = gtk::Label::new(Some("Select a remote on the left to scan recursively."));
        summary_lbl.set_xalign(0.0);
        summary_lbl.set_hexpand(true);
        summary_lbl.set_ellipsize(pango::EllipsizeMode::End);
        summary_lbl.add_css_class("dim-label");
        summary_top.append(&summary_lbl);

        let summary_pill = make_status_pill("muted", Some("Idle"));
        summary_pill.set_ellipsize(pango::EllipsizeMode::End);
        summary_top.append(&summary_pill);
        summary_card.append(&summary_top);

        let summary_bar = gtk::ProgressBar::new();
        summary_bar.add_css_class("dc-folder-bar");
        summary_bar.add_css_class("dc-folder-bar-unique");
        summary_bar.set_fraction(0.0);
        summary_card.append(&summary_bar);
        right.append(&summary_card);

        // RemoteEntryData ColumnView
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);

        let col_view = gtk::ColumnView::new(Some(selection.clone()));
        col_view.set_show_column_separators(true);

        let selected_paths: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));

        // Col 1: Checkbox
        let f_cb = gtk::SignalListItemFactory::new();
        f_cb.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let holder = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            holder.set_halign(gtk::Align::Center);
            item.set_child(Some(&holder));
        });
        {
            let sp = Rc::clone(&selected_paths);
            f_cb.connect_bind(move |_, obj| {
                let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
                let holder = item.child().and_downcast::<gtk::Box>().unwrap();
                while let Some(c) = holder.first_child() {
                    holder.remove(&c);
                }
                let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
                let entry = boxed.borrow::<RemoteEntryData>().entry.clone();
                let cb = gtk::CheckButton::new();
                cb.set_active(sp.borrow().contains(&entry.path));
                let sp2 = Rc::clone(&sp);
                let path_s = entry.path.clone();
                cb.connect_toggled(move |b| {
                    let mut set = sp2.borrow_mut();
                    if b.is_active() {
                        set.insert(path_s.clone());
                    } else {
                        set.remove(&path_s);
                    }
                });
                holder.append(&cb);
            });
        }
        let c_cb = gtk::ColumnViewColumn::new(Some("Queue"), Some(f_cb));
        c_cb.set_fixed_width(56);
        col_view.append_column(&c_cb);

        // Col 2: Name + icon
        let f_name = gtk::SignalListItemFactory::new();
        f_name.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let bx = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            let ic = gtk::Image::from_icon_name("text-x-generic-symbolic");
            ic.set_pixel_size(16);
            let lb = gtk::Label::new(None);
            lb.set_xalign(0.0);
            lb.set_ellipsize(pango::EllipsizeMode::End);
            lb.set_hexpand(true);
            bx.append(&ic);
            bx.append(&lb);
            item.set_child(Some(&bx));
        });
        f_name.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let bx = item.child().and_downcast::<gtk::Box>().unwrap();
            let ic = bx.first_child().and_downcast::<gtk::Image>().unwrap();
            let lb = bx.last_child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let e = &boxed.borrow::<RemoteEntryData>().entry;
            let cat = if e.is_dir {
                "dir"
            } else {
                crate::media_parser::classify_category(&e.name)
            };
            ic.set_icon_name(Some(gtk_icon_for_file(
                cat,
                e.media.media_type.as_str(),
                e.is_dir,
            )));
            lb.set_text(&e.name);
            bx.set_tooltip_text(Some(&e.path));
        });
        let c_name = gtk::ColumnViewColumn::new(Some("Remote File / Folder"), Some(f_name));
        c_name.set_expand(true);
        col_view.append_column(&c_name);

        // Col 3: Size
        let f_sz = gtk::SignalListItemFactory::new();
        f_sz.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lb = gtk::Label::new(None);
            lb.set_xalign(1.0);
            item.set_child(Some(&lb));
        });
        f_sz.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lb = item.child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let e = &boxed.borrow::<RemoteEntryData>().entry;
            lb.set_text(&if e.is_dir {
                format!("{} · {}f", format_size(e.size_bytes), e.total_files)
            } else {
                format_size(e.size_bytes)
            });
        });
        let c_sz = gtk::ColumnViewColumn::new(Some("Size"), Some(f_sz));
        c_sz.set_fixed_width(115);
        col_view.append_column(&c_sz);

        // Col 4: Catalog Status / Folder Duplicate % + Progress Bar
        let f_st = gtk::SignalListItemFactory::new();
        f_st.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let bx = gtk::Box::new(gtk::Orientation::Vertical, 3);
            bx.set_valign(gtk::Align::Center);
            let pill = make_status_pill("new", None);
            let bar = gtk::ProgressBar::new();
            bar.add_css_class("dc-folder-bar");
            bar.set_visible(false);
            bx.append(&pill);
            bx.append(&bar);
            item.set_child(Some(&bx));
        });
        f_st.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let bx = item.child().and_downcast::<gtk::Box>().unwrap();
            let pill = bx.first_child().and_downcast::<gtk::Label>().unwrap();
            let bar = bx.last_child().and_downcast::<gtk::ProgressBar>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let e = &boxed.borrow::<RemoteEntryData>().entry;
            for cls in [
                "dc-folder-bar-exact",
                "dc-folder-bar-media",
                "dc-folder-bar-unique",
            ] {
                bar.remove_css_class(cls);
            }
            if e.is_dir {
                let pct = e.dup_percent();
                let (kind, bar_cls, txt) = format_cloud_pct(
                    e.dup_files,
                    e.total_files,
                    e.dup_bytes,
                    e.size_bytes,
                    pct,
                );
                update_status_pill(&pill, kind, Some(&txt));
                bar.add_css_class(bar_cls);
                bar.set_fraction((pct / 100.0).clamp(0.0, 1.0));
                bar.set_visible(true);
            } else {
                bar.set_visible(false);
                let k = match e.status {
                    FileStatus::Dir => "dir",
                    FileStatus::Exact => "exact",
                    FileStatus::Media => "media",
                    FileStatus::Unique => "new",
                };
                update_status_pill(&pill, k, None);
            }
        });
        let c_st = gtk::ColumnViewColumn::new(Some("Drive Status"), Some(f_st));
        c_st.set_fixed_width(130);
        col_view.append_column(&c_st);

        // Col 5: Matched Drives
        let f_md = gtk::SignalListItemFactory::new();
        f_md.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lb = gtk::Label::new(None);
            lb.set_xalign(0.0);
            lb.set_ellipsize(pango::EllipsizeMode::End);
            item.set_child(Some(&lb));
        });
        f_md.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lb = item.child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let e = &boxed.borrow::<RemoteEntryData>().entry;
            let txt = e.matched_drive_labels().join(", ");
            lb.set_text(&if txt.is_empty() { "—".into() } else { txt });
        });
        let c_md = gtk::ColumnViewColumn::new(Some("Present On Drives"), Some(f_md));
        c_md.set_fixed_width(210);
        col_view.append_column(&c_md);

        let table_scroll = gtk::ScrolledWindow::new();
        table_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        table_scroll.set_propagate_natural_width(false);
        table_scroll.set_vexpand(true);
        table_scroll.set_hexpand(true);
        table_scroll.set_child(Some(&col_view));
        right.append(&table_scroll);

        // Cross-drive inspector card
        let insp_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        insp_card.add_css_class("dc-inspector");
        let insp_title = gtk::Label::new(Some("Select a cloud file or folder to inspect local matches."));
        insp_title.set_xalign(0.0);
        insp_title.set_ellipsize(pango::EllipsizeMode::Middle);
        insp_title.add_css_class("heading");
        insp_card.append(&insp_title);
        let insp_details = gtk::Box::new(gtk::Orientation::Vertical, 4);
        insp_card.append(&insp_details);
        right.append(&insp_card);

        // Transfer Queue Card
        let q_card = gtk::Box::new(gtk::Orientation::Vertical, 6);
        q_card.add_css_class("dc-inspector");
        let q_hdr = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let q_title = gtk::Label::new(Some("TRANSFER QUEUE"));
        q_title.add_css_class("heading");
        q_title.add_css_class("dim-label");
        let transfer_status_lbl = gtk::Label::new(Some("Idle"));
        transfer_status_lbl.add_css_class("dim-label");
        transfer_status_lbl.set_ellipsize(pango::EllipsizeMode::End);
        transfer_status_lbl.set_hexpand(true);
        transfer_status_lbl.set_xalign(1.0);
        let cancel_btn = gtk::Button::with_label("Cancel Active");
        cancel_btn.set_sensitive(false);
        q_hdr.append(&q_title);
        q_hdr.append(&transfer_status_lbl);
        q_hdr.append(&cancel_btn);
        q_card.append(&q_hdr);

        let transfer_progress = gtk::ProgressBar::new();
        q_card.append(&transfer_progress);

        let q_scroll = gtk::ScrolledWindow::new();
        q_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        q_scroll.set_max_content_height(120);
        q_scroll.set_propagate_natural_height(true);
        let transfer_listbox = gtk::ListBox::new();
        transfer_listbox.add_css_class("boxed-list");
        q_scroll.set_child(Some(&transfer_listbox));
        q_card.append(&q_scroll);
        right.append(&q_card);

        main_split.set_content(Some(&right));
        widget.append(&main_split);

        let page = Self {
            widget,
            db,
            show_toast,
            win_provider,
            on_catalog_changed,
            banner,
            status_overlay,
            main_split,
            sidebar_toggle,
            remotes_list,
            dest_dropdown,
            dest_entry,
            skip_dupes_switch,
            skip_small_lbl,
            skip_small_switch,
            auto_index_switch,
            crumb_lbl,
            up_btn,
            rescan_btn,
            cancel_scan_btn,
            search_entry,
            summary_lbl,
            summary_pill,
            summary_bar,
            status_lbl,
            store,
            insp_title,
            insp_details,
            transfer_listbox,
            transfer_progress,
            transfer_status_lbl,
            cancel_btn,
            remotes_cache: Rc::new(RefCell::new(Vec::new())),
            mounted_cache: Rc::new(RefCell::new(Vec::new())),
            trees_cache: Rc::new(RefCell::new(HashMap::new())),
            current_remote: Rc::new(RefCell::new(String::new())),
            current_subpath: Rc::new(RefCell::new(String::new())),
            entries_cache: Rc::new(RefCell::new(Vec::new())),
            selected_paths,
            search_text: Rc::new(RefCell::new(String::new())),
            filter_mode: Rc::new(RefCell::new("all".to_string())),
            queue: Rc::new(RefCell::new(VecDeque::new())),
            active_job: Rc::new(RefCell::new(None)),
            history_jobs: Rc::new(RefCell::new(Vec::new())),
            cancel_flag: Rc::new(RefCell::new(None)),
            scan_cancel_flag: Rc::new(RefCell::new(None)),
            scan_gen: Rc::new(Cell::new(0)),
            suppress_dd: Rc::new(Cell::new(false)),
            suppress_switches: Rc::new(Cell::new(false)),
            chip_btns,
        };

        page.wire_events(
            &refresh_rem_btn,
            &dst_browse,
            &select_new_btn,
            &pull_btn,
            &col_view,
            &selection,
        );
        page
    }

    pub fn set_compact(&self, compact: bool) {
        self.main_split.set_collapsed(compact);
        self.sidebar_toggle.set_visible(compact);
    }

    fn persist_switches(&self) {
        if self.suppress_switches.get() {
            return;
        }
        let mut s = self.db.get_settings();
        s.rclone_skip_dupes = self.skip_dupes_switch.is_active();
        s.rclone_skip_small_files = self.skip_small_switch.is_active();
        s.rclone_auto_index = self.auto_index_switch.is_active();
        let _ = self.db.save_settings(&s);
    }

    fn effective_min_size_bytes(&self) -> (u32, u64) {
        let min_mb = self.db.get_settings().rclone_min_size_mb.max(1);
        if self.skip_small_switch.is_active() {
            (min_mb, min_mb as u64 * 1024 * 1024)
        } else {
            (min_mb, 0)
        }
    }

    fn wire_events(
        &self,
        refresh_rem_btn: &gtk::Button,
        dst_browse: &gtk::Button,
        select_new_btn: &gtk::Button,
        pull_btn: &gtk::Button,
        col_view: &gtk::ColumnView,
        selection: &gtk::SingleSelection,
    ) {
        // Persist switches immediately when toggled
        for sw in [
            &self.skip_dupes_switch,
            &self.skip_small_switch,
            &self.auto_index_switch,
        ] {
            let p = self.clone();
            sw.connect_state_set(move |_, _| {
                glib::idle_add_local_once({
                    let p2 = p.clone();
                    move || p2.persist_switches()
                });
                glib::Propagation::Proceed
            });
        }

        // Reload remotes
        {
            let p = self.clone();
            refresh_rem_btn.connect_clicked(move |_| p.refresh());
        }

        // Select remote
        {
            let p = self.clone();
            self.remotes_list.connect_row_selected(move |_, opt| {
                let Some(row) = opt else { return };
                let idx = row.index() as usize;
                let rem_name = p.remotes_cache.borrow().get(idx).map(|r| r.name.clone());
                if let Some(name) = rem_name {
                    p.open_remote(&name, "", false);
                }
            });
        }

        // Double-click folder to descend (instant cached lookup!)
        {
            let p = self.clone();
            col_view.connect_activate(move |_, pos| {
                let Some(obj) = p.store.item(pos).and_downcast::<glib::BoxedAnyObject>() else {
                    return;
                };
                let entry = obj.borrow::<RemoteEntryData>().entry.clone();
                if entry.is_dir {
                    let rem = p.current_remote.borrow().clone();
                    p.show_dir(&rem, &entry.path);
                }
            });
        }

        // Selection -> inspector
        {
            let p = self.clone();
            selection.connect_selected_item_notify(move |sel| {
                while let Some(c) = p.insp_details.first_child() {
                    p.insp_details.remove(&c);
                }
                let Some(obj) = sel.selected_item().and_downcast::<glib::BoxedAnyObject>() else {
                    p.insp_title
                        .set_text("Select a cloud file or folder to inspect local matches.");
                    return;
                };
                let entry = obj.borrow::<RemoteEntryData>().entry.clone();
                if entry.is_dir {
                    let pct = entry.dup_percent();
                    p.insp_title.set_text(&format!(
                        "{}  (Folder · {} files · {} · {:.1}% of storage)",
                        entry.path,
                        entry.total_files,
                        format_size(entry.size_bytes),
                        pct,
                    ));
                    let summary_line = gtk::Label::new(Some(&format!(
                        "{} of {} already on drives ({:.1}% by size · {}/{} files: {} exact, {} same media)",
                        format_size(entry.dup_bytes),
                        format_size(entry.size_bytes),
                        pct,
                        entry.dup_files,
                        entry.total_files,
                        entry.exact_dup_files,
                        entry.media_dup_files,
                    )));
                    summary_line.set_xalign(0.0);
                    summary_line.set_wrap(true);
                    p.insp_details.append(&summary_line);
                    let drives = entry.matched_drive_labels();
                    if !drives.is_empty() {
                        let drv_lbl = gtk::Label::new(Some(&format!(
                            "Matching local drives: {}",
                            drives.join(", ")
                        )));
                        drv_lbl.set_xalign(0.0);
                        drv_lbl.add_css_class("dim-label");
                        p.insp_details.append(&drv_lbl);
                    }
                    return;
                }

                p.insp_title
                    .set_text(&format!("{}  ({})", entry.path, format_size(entry.size_bytes)));
                let (min_mb, min_bytes) = p.effective_min_size_bytes();
                if min_bytes > 0 && entry.size_bytes < min_bytes {
                    let ex_lbl = gtk::Label::new(Some(&format!(
                        "Exempt from transfer — smaller than the {min_mb} MB minimum file size setting."
                    )));
                    ex_lbl.set_xalign(0.0);
                    ex_lbl.set_wrap(true);
                    ex_lbl.add_css_class("dim-label");
                    p.insp_details.append(&ex_lbl);
                }

                if entry.matches.is_empty() {
                    let ok = gtk::Label::new(Some(
                        "New — no matching copy found on any cataloged drive.",
                    ));
                    ok.set_xalign(0.0);
                    ok.add_css_class("dim-label");
                    p.insp_details.append(&ok);
                } else {
                    for m in entry.matches.iter().take(10) {
                        let r = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                        let k = match m.match_kind {
                            crate::models::MatchKind::Exact => "exact",
                            crate::models::MatchKind::Media => "media",
                        };
                        r.append(&make_status_pill(k, None));
                        let lb = gtk::Label::new(Some(&format!(
                            "{} · {} → {}",
                            m.file.drive_label,
                            format_size(m.file.size_bytes),
                            m.file.rel_path
                        )));
                        lb.set_xalign(0.0);
                        lb.set_ellipsize(pango::EllipsizeMode::Middle);
                        r.append(&lb);
                        p.insp_details.append(&r);
                    }
                }
            });
        }

        // Up button (instant cached parent jump)
        {
            let p = self.clone();
            self.up_btn.connect_clicked(move |_| {
                let rem = p.current_remote.borrow().clone();
                let sub = p.current_subpath.borrow().clone();
                if rem.is_empty() || sub.is_empty() {
                    return;
                }
                let parent = match sub.trim_end_matches('/').rsplit_once('/') {
                    Some((par, _)) => par.to_string(),
                    None => String::new(),
                };
                p.show_dir(&rem, &parent);
            });
        }

        // Rescan Remote button
        {
            let p = self.clone();
            self.rescan_btn.connect_clicked(move |_| {
                let rem = p.current_remote.borrow().clone();
                let sub = p.current_subpath.borrow().clone();
                if !rem.is_empty() {
                    p.open_remote(&rem, &sub, true);
                }
            });
        }

        // Cancel recursive scan button
        {
            let p = self.clone();
            self.cancel_scan_btn.connect_clicked(move |_| {
                if let Some(ref flag) = *p.scan_cancel_flag.borrow() {
                    flag.store(true, Ordering::Relaxed);
                }
            });
        }

        // Destination dropdown
        {
            let p = self.clone();
            self.dest_dropdown.connect_selected_notify(move |dd| {
                if p.suppress_dd.get() {
                    return;
                }
                let idx = dd.selected() as usize;
                if let Some(drv) = p.mounted_cache.borrow().get(idx) {
                    let dl = PathBuf::from(&drv.mount_point).join("DriveCrawl_Downloads");
                    p.dest_entry.set_text(&dl.to_string_lossy());
                }
            });
        }

        // Destination browse
        {
            let win_p = Rc::clone(&self.win_provider);
            let de = self.dest_entry.clone();
            dst_browse.connect_clicked(move |_| {
                let dlg = gtk::FileDialog::builder()
                    .title("Choose Download Destination Folder")
                    .modal(true)
                    .build();
                let win = win_p();
                let de2 = de.clone();
                dlg.select_folder(Some(&win), gio::Cancellable::NONE, move |res| {
                    if let Ok(f) = res {
                        if let Some(p) = f.path() {
                            de2.set_text(&p.to_string_lossy());
                        }
                    }
                });
            });
        }

        // Select All New (respects < X MB exemption!)
        {
            let p = self.clone();
            select_new_btn.connect_clicked(move |_| {
                let (min_mb, min_bytes) = p.effective_min_size_bytes();
                let mut selected_cnt = 0usize;
                let mut exempted_small = 0usize;
                {
                    let mut set = p.selected_paths.borrow_mut();
                    for e in p.entries_cache.borrow().iter() {
                        if !e.is_dir && e.status == FileStatus::Unique {
                            if min_bytes > 0 && e.size_bytes < min_bytes {
                                exempted_small += 1;
                                continue;
                            }
                            set.insert(e.path.clone());
                            selected_cnt += 1;
                        }
                    }
                }
                p.apply_filters();
                if exempted_small > 0 {
                    (p.show_toast)(format!(
                        "Selected {selected_cnt} new file(s) ({exempted_small} skipped < {min_mb} MB)"
                    ));
                }
            });
        }

        // Transfer Selected
        {
            let p = self.clone();
            pull_btn.connect_clicked(move |_| p.enqueue_selected());
        }

        // Cancel Active transfer
        {
            let p = self.clone();
            self.cancel_btn.connect_clicked(move |_| {
                if let Some(ref flag) = *p.cancel_flag.borrow() {
                    flag.store(true, Ordering::Relaxed);
                }
            });
        }

        // Chips & search
        let chip_sup = Rc::new(Cell::new(false));
        let all_chips = self.chip_btns.clone();
        for (key, btn) in &self.chip_btns {
            let key_s = (*key).to_string();
            let sup = Rc::clone(&chip_sup);
            let sibs = all_chips.clone();
            let p = self.clone();
            btn.connect_toggled(move |b| {
                if sup.get() {
                    return;
                }
                if !b.is_active() {
                    if *p.filter_mode.borrow() == key_s {
                        sup.set(true);
                        b.set_active(true);
                        sup.set(false);
                    }
                    return;
                }
                sup.set(true);
                for (k2, b2) in &sibs {
                    if *k2 != key_s {
                        b2.set_active(false);
                    }
                }
                sup.set(false);
                *p.filter_mode.borrow_mut() = key_s.clone();
                p.apply_filters();
            });
        }
        {
            let p = self.clone();
            self.search_entry.connect_search_changed(move |se| {
                *p.search_text.borrow_mut() = se.text().to_lowercase();
                p.apply_filters();
            });
        }
    }

    pub fn refresh(&self) {
        let s = self.db.get_settings();
        self.suppress_switches.set(true);
        self.skip_dupes_switch.set_active(s.rclone_skip_dupes);
        self.skip_small_switch.set_active(s.rclone_skip_small_files);
        self.skip_small_lbl
            .set_text(&format!("Skip Files < {} MB", s.rclone_min_size_mb.max(1)));
        self.auto_index_switch.set_active(s.rclone_auto_index);
        self.suppress_switches.set(false);

        // Re-annotate any cached RemoteTrees against the latest local drive catalog
        let cur_trees: Vec<(String, RemoteTree)> = self
            .trees_cache
            .borrow()
            .iter()
            .map(|(k, t)| (k.clone(), t.clone()))
            .collect();
        if !cur_trees.is_empty() {
            let db_c = self.db.clone();
            let cs = s.case_sensitive;
            let ie = s.ignore_empty_files;
            let (tx, rx) = async_channel::bounded::<Vec<(String, RemoteTree)>>(1);
            std::thread::spawn(move || {
                let updated: Vec<(String, RemoteTree)> = cur_trees
                    .into_iter()
                    .map(|(k, t)| (k, t.reannotate(&db_c, cs, ie)))
                    .collect();
                let _ = tx.send_blocking(updated);
            });
            let page = self.clone();
            glib::spawn_future_local(async move {
                if let Ok(updated) = rx.recv().await {
                    {
                        let mut map = page.trees_cache.borrow_mut();
                        for (k, t) in updated {
                            map.insert(k, t);
                        }
                    }
                    let rem = page.current_remote.borrow().clone();
                    let sub = page.current_subpath.borrow().clone();
                    if !rem.is_empty() && page.trees_cache.borrow().contains_key(&rem) {
                        page.show_dir(&rem, &sub);
                    }
                }
            });
        }

        // Refresh mounted destination drives
        let mounted = list_mounted_drives();
        let mut labels: Vec<String> = mounted
            .iter()
            .map(|m| {
                format!(
                    "{} — {} ({} free)",
                    m.display_name(),
                    m.mount_point,
                    format_size(m.free_bytes)
                )
            })
            .collect();
        labels.push("Custom folder…".into());
        let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
        self.suppress_dd.set(true);
        self.dest_dropdown
            .set_model(Some(&gtk::StringList::new(&refs)));
        if let Some(first) = mounted.first() {
            if self.dest_entry.text().trim().is_empty() {
                let p = PathBuf::from(&first.mount_point).join("DriveCrawl_Downloads");
                self.dest_entry.set_text(&p.to_string_lossy());
            }
            self.dest_dropdown.set_selected(0);
        }
        self.suppress_dd.set(false);
        *self.mounted_cache.borrow_mut() = mounted;

        if !is_rclone_installed() {
            self.status_overlay.set_title("rclone Not Installed");
            self.status_overlay.set_description(Some(
                "Install rclone (`sudo dnf install rclone`) and run `rclone config` to browse cloud storage and check duplicates before downloading.",
            ));
            self.status_overlay.set_visible(true);
            self.main_split.set_visible(false);
            return;
        }

        let (tx, rx) = async_channel::unbounded::<ListWorkerMsg>();
        std::thread::spawn(move || match list_remotes() {
            Ok(rems) => {
                let _ = tx.send_blocking(ListWorkerMsg::Remotes(rems));
            }
            Err(e) => {
                let _ = tx.send_blocking(ListWorkerMsg::Err(e.to_string()));
            }
        });

        let h = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    ListWorkerMsg::Remotes(rems) => {
                        while let Some(c) = h.remotes_list.first_child() {
                            h.remotes_list.remove(&c);
                        }
                        if rems.is_empty() {
                            h.status_overlay.set_title("No Rclone Remotes Configured");
                            h.status_overlay.set_description(Some(
                                "Run `rclone config` in a terminal to connect Google Drive, OneDrive, SFTP, S3, or any cloud server.",
                            ));
                            h.status_overlay.set_visible(true);
                            h.main_split.set_visible(false);
                        } else {
                            h.status_overlay.set_visible(false);
                            h.main_split.set_visible(true);
                            for r in &rems {
                                let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                                row_box.set_margin_top(4);
                                row_box.set_margin_bottom(4);
                                row_box.set_margin_start(6);
                                row_box.set_margin_end(6);
                                let ic = gtk::Image::from_icon_name(gtk_icon_for_remote(
                                    &r.remote_type,
                                ));
                                let col = gtk::Box::new(gtk::Orientation::Vertical, 1);
                                let nm = gtk::Label::new(Some(&r.name));
                                nm.set_xalign(0.0);
                                nm.add_css_class("heading");
                                let tp = gtk::Label::new(Some(&r.remote_type));
                                tp.set_xalign(0.0);
                                tp.add_css_class("dim-label");
                                col.append(&nm);
                                col.append(&tp);
                                row_box.append(&ic);
                                row_box.append(&col);
                                h.remotes_list.append(&row_box);
                            }
                        }
                        *h.remotes_cache.borrow_mut() = rems;
                        break;
                    }
                    ListWorkerMsg::Err(e) => {
                        (h.show_toast)(format!("rclone error: {e}"));
                        break;
                    }
                    _ => {}
                }
            }
        });
    }

    fn open_remote(&self, remote: &str, target_subpath: &str, force_rescan: bool) {
        if !force_rescan && self.trees_cache.borrow().contains_key(remote) {
            self.show_dir(remote, target_subpath);
            return;
        }

        if let Some(ref prev_flag) = *self.scan_cancel_flag.borrow() {
            prev_flag.store(true, Ordering::Relaxed);
        }
        let my_gen = self.scan_gen.get().wrapping_add(1);
        self.scan_gen.set(my_gen);

        let flag = Arc::new(AtomicBool::new(false));
        *self.scan_cancel_flag.borrow_mut() = Some(Arc::clone(&flag));

        let rem_s = remote.to_string();
        let sub_target = target_subpath.to_string();
        let db = self.db.clone();
        let settings = db.get_settings();

        self.rescan_btn.set_sensitive(false);
        self.cancel_scan_btn.set_visible(true);
        self.banner.set_revealed(false);
        self.status_lbl.set_text("Scanning recursively…");
        self.summary_lbl
            .set_text(&format!("Scanning {rem_s}: recursively…"));
        update_status_pill(&self.summary_pill, "dir", Some("Scanning…"));
        self.summary_bar.pulse();

        let (tx, rx) = async_channel::unbounded::<ListWorkerMsg>();
        std::thread::spawn(move || {
            if !force_rescan {
                if let Some((scanned_at, cached_raw)) = db.load_remote_cache(&rem_s) {
                    let tree = build_remote_tree(
                        &rem_s,
                        scanned_at,
                        cached_raw,
                        &db,
                        settings.case_sensitive,
                        settings.ignore_empty_files,
                    );
                    let _ = tx.send_blocking(ListWorkerMsg::TreeReady(tree, sub_target));
                    return;
                }
            }

            let tx_prog = tx.clone();
            match list_remote_path_streaming(
                &rem_s,
                "",
                true,
                false,
                Some(|cnt: usize, path: &str| {
                    let _ = tx_prog.send_blocking(ListWorkerMsg::ScanProgress(
                        cnt,
                        path.to_string(),
                    ));
                }),
                Some(&flag),
            ) {
                Ok(raw_entries) => {
                    if flag.load(Ordering::Relaxed) {
                        let _ = tx.send_blocking(ListWorkerMsg::ScanCancelled);
                        return;
                    }
                    let scanned_at = Local::now().format("%Y-%m-%d %H:%M").to_string();
                    let _ = db.save_remote_cache(&rem_s, &scanned_at, &raw_entries);
                    let tree = build_remote_tree(
                        &rem_s,
                        scanned_at,
                        raw_entries,
                        &db,
                        settings.case_sensitive,
                        settings.ignore_empty_files,
                    );
                    let _ = tx.send_blocking(ListWorkerMsg::TreeReady(tree, sub_target));
                }
                Err(e) => {
                    let _ = tx.send_blocking(ListWorkerMsg::Err(e.to_string()));
                }
            }
        });

        let h = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                if h.scan_gen.get() != my_gen {
                    break;
                }
                match msg {
                    ListWorkerMsg::ScanProgress(cnt, cur_path) => {
                        h.summary_bar.pulse();
                        let short = if cur_path.is_empty() {
                            String::new()
                        } else {
                            format!(" · {cur_path}")
                        };
                        h.summary_lbl
                            .set_text(&format!("Recursive scan: {cnt} item(s){short}"));
                        update_status_pill(&h.summary_pill, "dir", Some(&format!("{cnt} items")));
                    }
                    ListWorkerMsg::TreeReady(tree, sub) => {
                        let rem = tree.remote.clone();
                        let total_files = tree.files.len();
                        let scanned_at = tree.scanned_at.clone();
                        h.trees_cache.borrow_mut().insert(rem.clone(), tree);
                        h.cancel_scan_btn.set_visible(false);
                        h.rescan_btn.set_sensitive(true);
                        h.banner.set_title(&format!(
                            "Recursive index ready for {rem}: — {total_files} file(s) cached ({scanned_at}). Folders open instantaneously."
                        ));
                        h.banner.set_revealed(true);
                        h.show_dir(&rem, &sub);
                        break;
                    }
                    ListWorkerMsg::ScanCancelled => {
                        h.cancel_scan_btn.set_visible(false);
                        h.rescan_btn
                            .set_sensitive(!h.current_remote.borrow().is_empty());
                        h.status_lbl.set_text("Scan cancelled");
                        h.summary_lbl.set_text("Recursive remote scan cancelled.");
                        update_status_pill(&h.summary_pill, "muted", Some("Cancelled"));
                        h.summary_bar.set_fraction(0.0);
                        break;
                    }
                    ListWorkerMsg::Err(e) => {
                        h.cancel_scan_btn.set_visible(false);
                        h.rescan_btn
                            .set_sensitive(!h.current_remote.borrow().is_empty());
                        h.status_lbl.set_text("Error scanning remote");
                        update_status_pill(&h.summary_pill, "failed", Some("Error"));
                        h.summary_bar.set_fraction(0.0);
                        (h.show_toast)(format!("Failed scanning remote: {e}"));
                        break;
                    }
                    _ => {}
                }
            }
        });
    }

    fn show_dir(&self, remote: &str, subpath: &str) {
        let clean_sub = subpath.trim_matches('/').to_string();
        *self.current_remote.borrow_mut() = remote.to_string();
        *self.current_subpath.borrow_mut() = clean_sub.clone();
        self.selected_paths.borrow_mut().clear();
        self.up_btn.set_sensitive(!clean_sub.is_empty());
        self.rescan_btn.set_sensitive(!remote.is_empty());
        self.crumb_lbl.set_text(&if clean_sub.is_empty() {
            format!("{remote}:/")
        } else {
            format!("{remote}:/{clean_sub}")
        });

        let summary = self
            .trees_cache
            .borrow()
            .get(remote)
            .map(|t| t.summary(&clean_sub))
            .unwrap_or_default();
        self.render_summary(remote, &clean_sub, &summary);
        self.apply_filters();
    }

    fn render_summary(&self, remote: &str, subpath: &str, summary: &FolderSummary) {
        let loc = if subpath.is_empty() {
            format!("{remote}:/")
        } else {
            format!("{remote}:/{subpath}")
        };
        let pct = summary.dup_percent();
        let (pill_kind, bar_cls, pct_lbl) = format_cloud_pct(
            summary.dup_count,
            summary.total_files,
            summary.dup_bytes,
            summary.total_bytes,
            pct,
        );

        self.summary_lbl.set_text(&format!(
            "{} files ({}) in {loc}",
            summary.total_files,
            format_size(summary.total_bytes),
        ));

        if summary.total_files == 0 {
            update_status_pill(&self.summary_pill, "muted", Some("No files"));
        } else if summary.dup_count == 0 {
            update_status_pill(&self.summary_pill, "unique", Some("0% dup · All unique"));
        } else {
            update_status_pill(
                &self.summary_pill,
                pill_kind,
                Some(&format!(
                    "{} · {} / {} ({}/{})",
                    pct_lbl,
                    format_size(summary.dup_bytes),
                    format_size(summary.total_bytes),
                    summary.dup_count,
                    summary.total_files,
                )),
            );
        }

        for cls in [
            "dc-folder-bar-exact",
            "dc-folder-bar-media",
            "dc-folder-bar-unique",
        ] {
            self.summary_bar.remove_css_class(cls);
        }
        self.summary_bar.add_css_class(bar_cls);
        self.summary_bar
            .set_fraction((pct / 100.0).clamp(0.0, 1.0));
    }

    fn apply_filters(&self) {
        self.store.remove_all();
        let rem = self.current_remote.borrow().clone();
        let sub = self.current_subpath.borrow().clone();
        let search = self.search_text.borrow().clone();
        let mode = self.filter_mode.borrow().clone();

        let source_entries: Vec<RemoteEntry> = {
            let trees = self.trees_cache.borrow();
            if let Some(tree) = trees.get(&rem) {
                if mode == "flat" || !search.is_empty() {
                    tree.files_under(&sub)
                } else {
                    tree.children(&sub).to_vec()
                }
            } else {
                Vec::new()
            }
        };

        *self.entries_cache.borrow_mut() = source_entries.clone();

        let items: Vec<glib::BoxedAnyObject> = source_entries
            .iter()
            .filter(|e| {
                let m_ok = match mode.as_str() {
                    "new" => e.is_dir || e.status == FileStatus::Unique,
                    "dupe" => {
                        if e.is_dir {
                            e.dup_files > 0
                        } else {
                            e.status != FileStatus::Unique
                        }
                    }
                    "flat" => !e.is_dir,
                    _ => true,
                };
                if !m_ok {
                    return false;
                }
                if search.is_empty() {
                    return true;
                }
                e.path.to_lowercase().contains(&search)
            })
            .map(|e| glib::BoxedAnyObject::new(RemoteEntryData { entry: e.clone() }))
            .collect();

        let total = source_entries.len();
        let shown = items.len();
        if !items.is_empty() {
            self.store.splice(0, 0, &items);
        }
        self.status_lbl.set_text(&format!("{shown} / {total} items"));
    }

    fn enqueue_selected(&self) {
        let dest_root = self.dest_entry.text().trim().to_string();
        if dest_root.is_empty() {
            (self.show_toast)("Choose a destination hard drive folder first.".into());
            return;
        }
        let selected = self.selected_paths.borrow().clone();
        if selected.is_empty() {
            (self.show_toast)("Check one or more remote files/folders to transfer.".into());
            return;
        }
        let rem = self.current_remote.borrow().clone();
        let skip_dupes = self.skip_dupes_switch.is_active();
        let (min_mb, min_bytes) = self.effective_min_size_bytes();
        let entries = self.entries_cache.borrow().clone();

        let mut added = 0usize;
        let mut skipped_dupe = 0usize;
        let mut skipped_small = 0usize;
        for e in entries {
            if !selected.contains(&e.path) {
                continue;
            }
            if !e.is_dir && skip_dupes && e.status != FileStatus::Unique {
                skipped_dupe += 1;
                self.history_jobs.borrow_mut().push(TransferJob {
                    id: format!("skip-{}", e.path),
                    remote_spec: format!("{rem}:"),
                    remote_path: e.path.clone(),
                    is_dir: false,
                    local_dest: dest_root.clone(),
                    size_bytes: e.size_bytes,
                    status: JobStatus::Skipped,
                    progress: Default::default(),
                    error: "Skipped (already on drive)".into(),
                    matched_drives: e.matched_drive_labels(),
                    indexed_count: 0,
                });
                continue;
            }
            if !e.is_dir && min_bytes > 0 && e.size_bytes < min_bytes {
                skipped_small += 1;
                self.history_jobs.borrow_mut().push(TransferJob {
                    id: format!("skip-small-{}", e.path),
                    remote_spec: format!("{rem}:"),
                    remote_path: e.path.clone(),
                    is_dir: false,
                    local_dest: dest_root.clone(),
                    size_bytes: e.size_bytes,
                    status: JobStatus::Skipped,
                    progress: Default::default(),
                    error: format!("Skipped (< {min_mb} MB)"),
                    matched_drives: Vec::new(),
                    indexed_count: 0,
                });
                continue;
            }
            let local_dest = PathBuf::from(&dest_root)
                .join(&e.name)
                .to_string_lossy()
                .to_string();
            self.queue.borrow_mut().push_back(TransferJob {
                id: format!("job-{}", e.path),
                remote_spec: format!("{rem}:"),
                remote_path: e.path.clone(),
                is_dir: e.is_dir,
                local_dest,
                size_bytes: e.size_bytes,
                status: JobStatus::Queued,
                progress: Default::default(),
                error: String::new(),
                matched_drives: e.matched_drive_labels(),
                indexed_count: 0,
            });
            added += 1;
        }
        self.render_queue();
        if added > 0 {
            let mut notes = Vec::new();
            if skipped_dupe > 0 {
                notes.push(format!("{skipped_dupe} duplicate(s)"));
            }
            if skipped_small > 0 {
                notes.push(format!("{skipped_small} < {min_mb} MB"));
            }
            let note_str = if notes.is_empty() {
                String::new()
            } else {
                format!(" (skipped {})", notes.join(", "))
            };
            (self.show_toast)(format!("Queued {added} transfer(s){note_str}"));
            self.start_next_job();
        } else if skipped_dupe > 0 || skipped_small > 0 {
            (self.show_toast)(format!(
                "Skipped all selected file(s): {skipped_dupe} already on drives, {skipped_small} smaller than {min_mb} MB."
            ));
        }
    }

    fn start_next_job(&self) {
        if self.active_job.borrow().is_some() {
            return;
        }
        let Some(mut job) = self.queue.borrow_mut().pop_front() else {
            self.cancel_btn.set_sensitive(false);
            self.transfer_status_lbl.set_text("Queue complete");
            self.transfer_progress.set_fraction(1.0);
            return;
        };

        job.status = JobStatus::Running;
        *self.active_job.borrow_mut() = Some(job.clone());
        self.cancel_btn.set_sensitive(true);
        self.render_queue();

        let flag = Arc::new(AtomicBool::new(false));
        *self.cancel_flag.borrow_mut() = Some(Arc::clone(&flag));

        let db = self.db.clone();
        let settings = db.get_settings();
        let skip_dupes = self.skip_dupes_switch.is_active();
        let auto_index = self.auto_index_switch.is_active();
        let (_, min_size_bytes) = self.effective_min_size_bytes();
        let transfers = settings.rclone_transfers;
        let bwlimit = settings.rclone_bwlimit.clone();
        let case_sensitive = settings.case_sensitive;
        let ignore_empty = settings.ignore_empty_files;

        // Precompute exclude_rel_paths directly from the cached recursive tree when available
        let rem_key = job.remote_spec.trim_end_matches(':').to_string();
        let cached_excl: Option<Vec<String>> = if job.is_dir && skip_dupes {
            self.trees_cache.borrow().get(&rem_key).map(|tree| {
                let prefix = job.remote_path.trim_matches('/');
                tree.files_under(prefix)
                    .into_iter()
                    .filter(|e| !e.is_dir && e.status != FileStatus::Unique)
                    .map(|e| {
                        if prefix.is_empty() {
                            e.path
                        } else {
                            e.path
                                .strip_prefix(&format!("{prefix}/"))
                                .unwrap_or(&e.name)
                                .to_string()
                        }
                    })
                    .collect()
            })
        } else {
            None
        };

        let (tx, rx) = async_channel::unbounded::<TransferMsg>();
        std::thread::spawn(move || {
            let mut excl: Option<Vec<String>> = match cached_excl {
                Some(v) if !v.is_empty() => Some(v),
                Some(_) => None,
                None if job.is_dir && skip_dupes => {
                    if let Ok(entries) = check_remote_folder_dupes(
                        &db,
                        &job.remote_spec,
                        &job.remote_path,
                        case_sensitive,
                        ignore_empty,
                    ) {
                        let prefix = job.remote_path.trim_end_matches('/');
                        let skipped: Vec<String> = entries
                            .into_iter()
                            .filter(|e| !e.is_dir && e.status != FileStatus::Unique)
                            .map(|e| {
                                if prefix.is_empty() {
                                    e.path
                                } else {
                                    e.path
                                        .strip_prefix(&format!("{prefix}/"))
                                        .unwrap_or(&e.name)
                                        .to_string()
                                }
                            })
                            .collect();
                        if skipped.is_empty() {
                            None
                        } else {
                            Some(skipped)
                        }
                    } else {
                        None
                    }
                }
                None => None,
            };

            let tx_p = tx.clone();
            let _ = run_rclone_transfer(
                &mut job,
                transfers,
                &bwlimit,
                excl.take().as_deref(),
                min_size_bytes,
                false,
                Some(move |j: &TransferJob| {
                    let _ = tx_p.send_blocking(TransferMsg::Progress(j.clone()));
                }),
                Some(&flag),
            );
            if job.status == JobStatus::Completed && auto_index {
                if let Ok(n) = index_downloaded_path(&db, &PathBuf::from(&job.local_dest)) {
                    job.indexed_count = n;
                }
            }
            let _ = tx.send_blocking(TransferMsg::Finished(job));
        });

        let h = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    TransferMsg::Progress(j) => {
                        let frac = (j.progress.percent / 100.0).clamp(0.0, 1.0);
                        h.transfer_progress.set_fraction(frac);
                        let spd = if j.progress.speed_bps > 0.0 {
                            format!("{}/s", format_size(j.progress.speed_bps as u64))
                        } else {
                            "—".into()
                        };
                        h.transfer_status_lbl.set_text(&format!(
                            "{} · {:.1}% · {spd}",
                            j.remote_path, j.progress.percent
                        ));
                        *h.active_job.borrow_mut() = Some(j);
                    }
                    TransferMsg::Finished(j) => {
                        let indexed = j.indexed_count;
                        *h.active_job.borrow_mut() = None;
                        h.history_jobs.borrow_mut().push(j);
                        h.render_queue();
                        if indexed > 0 {
                            (h.on_catalog_changed)();
                        }
                        h.start_next_job();
                        break;
                    }
                }
            }
        });
    }

    fn render_queue(&self) {
        while let Some(c) = self.transfer_listbox.first_child() {
            self.transfer_listbox.remove(&c);
        }
        let mut all_jobs = Vec::new();
        if let Some(ref act) = *self.active_job.borrow() {
            all_jobs.push(act.clone());
        }
        for q in self.queue.borrow().iter() {
            all_jobs.push(q.clone());
        }
        for hist in self.history_jobs.borrow().iter().rev().take(12) {
            all_jobs.push(hist.clone());
        }
        for j in all_jobs {
            let sub = if j.error.is_empty() {
                format!("-> {}", j.local_dest)
            } else {
                format!("-> {} · {}", j.local_dest, j.error)
            };
            let row = adw::ActionRow::builder()
                .title(&format!("{}{}", j.remote_spec, j.remote_path))
                .subtitle(&sub)
                .build();
            row.add_suffix(&make_status_pill(j.status.as_str(), None));
            self.transfer_listbox.append(&row);
        }
    }
}
