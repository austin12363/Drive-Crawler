use std::cell::{Cell, RefCell};
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gtk4 as gtk;
use gtk::{gio, glib, pango, prelude::*};
use libadwaita as adw;
use adw::prelude::*;

use crate::db::CatalogDB;
use crate::drives::list_mounted_drives;
use crate::gui::models::RemoteEntryData;
use crate::gui::style::{gtk_icon_for_file, gtk_icon_for_remote, make_status_pill, update_status_pill};
use crate::models::{
    format_size, FileStatus, JobStatus, MountedDrive, RcloneRemote, RemoteEntry, TransferJob,
};
use crate::rclone::{
    annotate_remote_entries, check_remote_folder_dupes, index_downloaded_path,
    is_rclone_installed, list_remote_path, list_remotes, run_rclone_transfer,
};

enum ListWorkerMsg {
    Remotes(Vec<RcloneRemote>),
    Entries(Vec<RemoteEntry>, String, String),
    FolderCheck(String, Vec<RemoteEntry>),
    Err(String),
}

enum TransferMsg {
    Progress(TransferJob),
    Finished(TransferJob),
}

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
    auto_index_switch: gtk::Switch,
    crumb_lbl: gtk::Label,
    up_btn: gtk::Button,
    deep_check_btn: gtk::Button,
    search_entry: gtk::SearchEntry,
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
    suppress_dd: Rc<Cell<bool>>,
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
            .title("rclone check ready")
            .revealed(false)
            .build();
        widget.append(&banner);

        let status_overlay = adw::StatusPage::builder()
            .icon_name("folder-remote-symbolic")
            .title("Cloud Transfers via Rclone")
            .description("Browse rclone remotes and compare files against your cataloged hard drives before downloading.")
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
        rem_scroll.set_min_content_height(150);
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
        let skip_dupes_switch = gtk::Switch::new();
        skip_dupes_switch.set_active(settings.rclone_skip_dupes);
        skip_dupes_switch.set_valign(gtk::Align::Center);
        skip_row.append(&skip_lbl);
        skip_row.append(&skip_dupes_switch);
        sidebar.append(&skip_row);

        let idx_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let idx_lbl = gtk::Label::new(Some("Auto-Index Downloads"));
        idx_lbl.set_hexpand(true);
        idx_lbl.set_xalign(0.0);
        let auto_index_switch = gtk::Switch::new();
        auto_index_switch.set_active(settings.rclone_auto_index);
        auto_index_switch.set_valign(gtk::Align::Center);
        idx_row.append(&idx_lbl);
        idx_row.append(&auto_index_switch);
        sidebar.append(&idx_row);

        main_split.set_sidebar(Some(&sidebar));

        // Right Area: Navigation bar + Remote table + Inspector + Transfer Queue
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

        let deep_check_btn = gtk::Button::with_label("Deep Check Folder");
        deep_check_btn.set_sensitive(false);
        action_flow.append(&deep_check_btn);

        let select_new_btn = gtk::Button::with_label("Select All New");
        action_flow.append(&select_new_btn);

        let pull_btn = gtk::Button::with_label("Transfer Selected");
        pull_btn.add_css_class("suggested-action");
        action_flow.append(&pull_btn);
        right.append(&action_flow);

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Filter remote files…"));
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
        filter_row.append(&status_lbl);
        right.append(&filter_row);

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
        c_cb.set_fixed_width(58);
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
                "Folder".to_string()
            } else {
                format_size(e.size_bytes)
            });
        });
        let c_sz = gtk::ColumnViewColumn::new(Some("Size"), Some(f_sz));
        c_sz.set_fixed_width(95);
        col_view.append_column(&c_sz);

        // Col 4: Catalog Status
        let f_st = gtk::SignalListItemFactory::new();
        f_st.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            item.set_child(Some(&make_status_pill("new", None)));
        });
        f_st.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let pill = item.child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let e = &boxed.borrow::<RemoteEntryData>().entry;
            let k = if e.is_dir {
                "dir"
            } else {
                match e.status {
                    FileStatus::Dir => "dir",
                    FileStatus::Exact => "exact",
                    FileStatus::Media => "media",
                    FileStatus::Unique => "new",
                }
            };
            update_status_pill(&pill, k, None);
        });
        let c_st = gtk::ColumnViewColumn::new(Some("Drive Status"), Some(f_st));
        c_st.set_fixed_width(115);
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
        let insp_title = gtk::Label::new(Some("Select a cloud file to inspect local matches."));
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
            auto_index_switch,
            crumb_lbl,
            up_btn,
            deep_check_btn,
            search_entry,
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
            suppress_dd: Rc::new(Cell::new(false)),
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

    fn wire_events(
        &self,
        refresh_rem_btn: &gtk::Button,
        dst_browse: &gtk::Button,
        select_new_btn: &gtk::Button,
        pull_btn: &gtk::Button,
        col_view: &gtk::ColumnView,
        selection: &gtk::SingleSelection,
    ) {
        // Reload remotes
        {
            let h = self.clone_handle();
            refresh_rem_btn.connect_clicked(move |_| h.refresh());
        }

        // Select remote
        {
            let rc_cache = Rc::clone(&self.remotes_cache);
            let h = self.clone_handle();
            self.remotes_list.connect_row_selected(move |_, opt| {
                let Some(row) = opt else { return };
                let idx = row.index() as usize;
                let rem_name = rc_cache.borrow().get(idx).map(|r| r.name.clone());
                if let Some(name) = rem_name {
                    h.load_remote_dir(&name, "");
                }
            });
        }

        // Double-click folder to descend
        {
            let store = self.store.clone();
            let h = self.clone_handle();
            let cur_rem = Rc::clone(&self.current_remote);
            col_view.connect_activate(move |_, pos| {
                let Some(obj) = store.item(pos).and_downcast::<glib::BoxedAnyObject>() else {
                    return;
                };
                let entry = obj.borrow::<RemoteEntryData>().entry.clone();
                if entry.is_dir {
                    let rem = cur_rem.borrow().clone();
                    h.load_remote_dir(&rem, &entry.path);
                }
            });
        }

        // Selection -> inspector
        {
            let it = self.insp_title.clone();
            let id_box = self.insp_details.clone();
            selection.connect_selected_item_notify(move |sel| {
                while let Some(c) = id_box.first_child() {
                    id_box.remove(&c);
                }
                let Some(obj) = sel
                    .selected_item()
                    .and_downcast::<glib::BoxedAnyObject>()
                else {
                    it.set_text("Select a cloud file to see matching copies on your hard drives.");
                    return;
                };
                let entry = obj.borrow::<RemoteEntryData>().entry.clone();
                it.set_text(&format!(
                    "{}  ({})",
                    entry.name,
                    if entry.is_dir {
                        "Folder".to_string()
                    } else {
                        format_size(entry.size_bytes)
                    }
                ));
                if entry.matches.is_empty() {
                    let ok = gtk::Label::new(Some(
                        "New — no matching copy found on any cataloged drive.",
                    ));
                    ok.set_xalign(0.0);
                    ok.add_css_class("dim-label");
                    id_box.append(&ok);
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
                        id_box.append(&r);
                    }
                }
            });
        }

        // Up button
        {
            let h = self.clone_handle();
            let cr = Rc::clone(&self.current_remote);
            let cs = Rc::clone(&self.current_subpath);
            self.up_btn.connect_clicked(move |_| {
                let rem = cr.borrow().clone();
                let sub = cs.borrow().clone();
                if rem.is_empty() || sub.is_empty() {
                    return;
                }
                let parent = match sub.trim_end_matches('/').rsplit_once('/') {
                    Some((p, _)) => p.to_string(),
                    None => String::new(),
                };
                h.load_remote_dir(&rem, &parent);
            });
        }

        // Deep check folder button
        {
            let h = self.clone_handle();
            self.deep_check_btn.connect_clicked(move |_| {
                h.run_deep_folder_check();
            });
        }

        // Destination dropdown
        {
            let mc = Rc::clone(&self.mounted_cache);
            let de = self.dest_entry.clone();
            let sup = Rc::clone(&self.suppress_dd);
            self.dest_dropdown.connect_selected_notify(move |dd| {
                if sup.get() {
                    return;
                }
                let idx = dd.selected() as usize;
                if let Some(drv) = mc.borrow().get(idx) {
                    let dl = PathBuf::from(&drv.mount_point).join("DriveCrawl_Downloads");
                    de.set_text(&dl.to_string_lossy());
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

        // Select All New
        {
            let ec = Rc::clone(&self.entries_cache);
            let sp = Rc::clone(&self.selected_paths);
            let h = self.clone_handle();
            select_new_btn.connect_clicked(move |_| {
                {
                    let mut set = sp.borrow_mut();
                    for e in ec.borrow().iter() {
                        if !e.is_dir && e.status == FileStatus::Unique {
                            set.insert(e.path.clone());
                        }
                    }
                }
                h.apply_filters();
            });
        }

        // Transfer Selected
        {
            let h = self.clone_handle();
            pull_btn.connect_clicked(move |_| h.enqueue_selected());
        }

        // Cancel Active
        {
            let cf = Rc::clone(&self.cancel_flag);
            self.cancel_btn.connect_clicked(move |_| {
                if let Some(ref flag) = *cf.borrow() {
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
            let fm = Rc::clone(&self.filter_mode);
            let sibs = all_chips.clone();
            let h = self.clone_handle();
            btn.connect_toggled(move |b| {
                if sup.get() {
                    return;
                }
                if !b.is_active() {
                    if *fm.borrow() == key_s {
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
                *fm.borrow_mut() = key_s.clone();
                h.apply_filters();
            });
        }
        {
            let st = Rc::clone(&self.search_text);
            let h = self.clone_handle();
            self.search_entry.connect_search_changed(move |se| {
                *st.borrow_mut() = se.text().to_lowercase();
                h.apply_filters();
            });
        }
    }

    fn clone_handle(&self) -> CloudHandle {
        CloudHandle {
            db: self.db.clone(),
            show_toast: Rc::clone(&self.show_toast),
            on_catalog_changed: Rc::clone(&self.on_catalog_changed),
            banner: self.banner.clone(),
            status_overlay: self.status_overlay.clone(),
            main_split: self.main_split.clone(),
            remotes_list: self.remotes_list.clone(),
            dest_dropdown: self.dest_dropdown.clone(),
            dest_entry: self.dest_entry.clone(),
            skip_dupes_switch: self.skip_dupes_switch.clone(),
            auto_index_switch: self.auto_index_switch.clone(),
            crumb_lbl: self.crumb_lbl.clone(),
            up_btn: self.up_btn.clone(),
            deep_check_btn: self.deep_check_btn.clone(),
            status_lbl: self.status_lbl.clone(),
            store: self.store.clone(),
            transfer_listbox: self.transfer_listbox.clone(),
            transfer_progress: self.transfer_progress.clone(),
            transfer_status_lbl: self.transfer_status_lbl.clone(),
            cancel_btn: self.cancel_btn.clone(),
            remotes_cache: Rc::clone(&self.remotes_cache),
            mounted_cache: Rc::clone(&self.mounted_cache),
            current_remote: Rc::clone(&self.current_remote),
            current_subpath: Rc::clone(&self.current_subpath),
            entries_cache: Rc::clone(&self.entries_cache),
            selected_paths: Rc::clone(&self.selected_paths),
            search_text: Rc::clone(&self.search_text),
            filter_mode: Rc::clone(&self.filter_mode),
            queue: Rc::clone(&self.queue),
            active_job: Rc::clone(&self.active_job),
            history_jobs: Rc::clone(&self.history_jobs),
            cancel_flag: Rc::clone(&self.cancel_flag),
            suppress_dd: Rc::clone(&self.suppress_dd),
        }
    }

    pub fn set_compact(&self, compact: bool) {
        self.main_split.set_collapsed(compact);
        self.sidebar_toggle.set_visible(compact);
    }

    pub fn refresh(&self) {
        self.clone_handle().refresh();
    }
}

#[derive(Clone)]
struct CloudHandle {
    db: CatalogDB,
    show_toast: Rc<dyn Fn(String)>,
    on_catalog_changed: Rc<dyn Fn()>,
    banner: adw::Banner,
    status_overlay: adw::StatusPage,
    main_split: adw::OverlaySplitView,
    remotes_list: gtk::ListBox,
    dest_dropdown: gtk::DropDown,
    dest_entry: gtk::Entry,
    skip_dupes_switch: gtk::Switch,
    auto_index_switch: gtk::Switch,
    crumb_lbl: gtk::Label,
    up_btn: gtk::Button,
    deep_check_btn: gtk::Button,
    status_lbl: gtk::Label,
    store: gio::ListStore,
    transfer_listbox: gtk::ListBox,
    transfer_progress: gtk::ProgressBar,
    transfer_status_lbl: gtk::Label,
    cancel_btn: gtk::Button,
    remotes_cache: Rc<RefCell<Vec<RcloneRemote>>>,
    mounted_cache: Rc<RefCell<Vec<MountedDrive>>>,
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
    suppress_dd: Rc<Cell<bool>>,
}

impl CloudHandle {
    fn refresh(&self) {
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

    fn load_remote_dir(&self, remote: &str, subpath: &str) {
        let rem_s = remote.to_string();
        let sub_s = subpath.to_string();
        let db = self.db.clone();
        let settings = db.get_settings();
        self.status_lbl.set_text(&format!("Listing {rem_s}:{sub_s}…"));
        self.banner.set_revealed(false);

        let (tx, rx) = async_channel::unbounded::<ListWorkerMsg>();
        std::thread::spawn(move || {
            match list_remote_path(&rem_s, &sub_s, false, false) {
                Ok(mut entries) => {
                    annotate_remote_entries(
                        &db,
                        &mut entries,
                        settings.case_sensitive,
                        settings.ignore_empty_files,
                    );
                    let _ = tx.send_blocking(ListWorkerMsg::Entries(entries, rem_s, sub_s));
                }
                Err(e) => {
                    let _ = tx.send_blocking(ListWorkerMsg::Err(e.to_string()));
                }
            }
        });

        let h = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    ListWorkerMsg::Entries(entries, rem, sub) => {
                        *h.current_remote.borrow_mut() = rem.clone();
                        *h.current_subpath.borrow_mut() = sub.clone();
                        h.selected_paths.borrow_mut().clear();
                        h.up_btn.set_sensitive(!sub.is_empty());
                        h.deep_check_btn.set_sensitive(true);
                        h.crumb_lbl.set_text(&if sub.is_empty() {
                            format!("{rem}:/")
                        } else {
                            format!("{rem}:/{sub}")
                        });
                        *h.entries_cache.borrow_mut() = entries;
                        h.apply_filters();
                        break;
                    }
                    ListWorkerMsg::Err(e) => {
                        h.status_lbl.set_text("Error loading folder");
                        (h.show_toast)(format!("Failed listing remote: {e}"));
                        break;
                    }
                    _ => {}
                }
            }
        });
    }

    fn run_deep_folder_check(&self) {
        let rem = self.current_remote.borrow().clone();
        let sub = self.current_subpath.borrow().clone();
        if rem.is_empty() {
            return;
        }
        let db = self.db.clone();
        let settings = db.get_settings();
        self.status_lbl.set_text("Running recursive duplicate check…");

        let (tx, rx) = async_channel::unbounded::<ListWorkerMsg>();
        std::thread::spawn(move || {
            match check_remote_folder_dupes(
                &db,
                &rem,
                &sub,
                settings.case_sensitive,
                settings.ignore_empty_files,
            ) {
                Ok(entries) => {
                    let _ = tx.send_blocking(ListWorkerMsg::FolderCheck(
                        format!("{rem}:/{sub}"),
                        entries,
                    ));
                }
                Err(e) => {
                    let _ = tx.send_blocking(ListWorkerMsg::Err(e.to_string()));
                }
            }
        });

        let h = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    ListWorkerMsg::FolderCheck(target, entries) => {
                        let dupes = entries
                            .iter()
                            .filter(|e| e.status != FileStatus::Unique)
                            .count();
                        let news = entries.len().saturating_sub(dupes);
                        h.banner.set_title(&format!(
                            "Deep check of {target}: {news} new files, {dupes} already on your hard drives."
                        ));
                        h.banner.set_revealed(true);
                        h.status_lbl.set_text("Deep check complete");
                        break;
                    }
                    ListWorkerMsg::Err(e) => {
                        (h.show_toast)(format!("Deep check failed: {e}"));
                        break;
                    }
                    _ => {}
                }
            }
        });
    }

    fn apply_filters(&self) {
        self.store.remove_all();
        let search = self.search_text.borrow().clone();
        let mode = self.filter_mode.borrow().clone();
        let entries = self.entries_cache.borrow();

        let items: Vec<glib::BoxedAnyObject> = entries
            .iter()
            .filter(|e| {
                let m_ok = match mode.as_str() {
                    "new" => e.is_dir || e.status == FileStatus::Unique,
                    "dupe" => !e.is_dir && e.status != FileStatus::Unique,
                    _ => true,
                };
                if !m_ok {
                    return false;
                }
                if search.is_empty() {
                    return true;
                }
                e.name.to_lowercase().contains(&search)
            })
            .map(|e| glib::BoxedAnyObject::new(RemoteEntryData { entry: e.clone() }))
            .collect();

        let total = entries.len();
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
        let entries = self.entries_cache.borrow().clone();

        let mut added = 0usize;
        let mut skipped = 0usize;
        for e in entries {
            if !selected.contains(&e.path) {
                continue;
            }
            if !e.is_dir && skip_dupes && e.status != FileStatus::Unique {
                skipped += 1;
                self.history_jobs.borrow_mut().push(TransferJob {
                    id: format!("skip-{}", e.path),
                    remote_spec: format!("{rem}:"),
                    remote_path: e.path.clone(),
                    is_dir: false,
                    local_dest: dest_root.clone(),
                    size_bytes: e.size_bytes,
                    status: JobStatus::Skipped,
                    progress: Default::default(),
                    error: String::new(),
                    matched_drives: e.matched_drive_labels(),
                    indexed_count: 0,
                });
                continue;
            }
            let local_dest = if e.is_dir {
                PathBuf::from(&dest_root)
                    .join(&e.name)
                    .to_string_lossy()
                    .to_string()
            } else {
                PathBuf::from(&dest_root)
                    .join(&e.name)
                    .to_string_lossy()
                    .to_string()
            };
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
            (self.show_toast)(format!(
                "Queued {added} transfer(s){}",
                if skipped > 0 {
                    format!(" ({skipped} skipped as existing duplicates)")
                } else {
                    String::new()
                }
            ));
            self.start_next_job();
        } else if skipped > 0 {
            (self.show_toast)(format!(
                "Skipped all {skipped} selected file(s) — already present on local drives."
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
        let transfers = settings.rclone_transfers;
        let bwlimit = settings.rclone_bwlimit.clone();
        let case_sensitive = settings.case_sensitive;
        let ignore_empty = settings.ignore_empty_files;

        let (tx, rx) = async_channel::unbounded::<TransferMsg>();
        std::thread::spawn(move || {
            let mut excl: Option<Vec<String>> = None;
            if job.is_dir && skip_dupes {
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
                    if !skipped.is_empty() {
                        excl = Some(skipped);
                    }
                }
            }

            let tx_p = tx.clone();
            let _ = run_rclone_transfer(
                &mut job,
                transfers,
                &bwlimit,
                excl.as_deref(),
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
            let row = adw::ActionRow::builder()
                .title(&format!("{}{}", j.remote_spec, j.remote_path))
                .subtitle(&format!("-> {}", j.local_dest))
                .build();
            row.add_suffix(&make_status_pill(j.status.as_str(), None));
            self.transfer_listbox.append(&row);
        }
    }
}
