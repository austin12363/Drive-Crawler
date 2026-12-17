use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::{gio, pango, prelude::*};
use libadwaita as adw;

use crate::db::CatalogDB;
use crate::exporter::export_file_rows;
use crate::gui::models::FileRowData;
use crate::gui::style::make_status_pill;
use crate::gui::widgets::{build_file_column_view, FileInspectorPanel};
use crate::models::{format_size, DriveRecord, FileRecord, FileWithStatus, MatchEntry};

pub struct BrowserPage {
    pub widget: adw::OverlaySplitView,
    pub store: gio::ListStore,
    db: CatalogDB,
    #[allow(dead_code)]
    get_live_mount: Rc<dyn Fn(Option<i64>) -> Option<PathBuf>>,
    show_toast: Rc<dyn Fn(String)>,
    win_provider: Rc<dyn Fn() -> gtk::Window>,
    drive_dropdown: gtk::DropDown,
    up_btn: gtk::Button,
    sidebar_toggle: gtk::ToggleButton,
    folder_crumb: gtk::Label,
    folder_listbox: gtk::ListBox,
    search_entry: gtk::SearchEntry,
    count_lbl: gtk::Label,
    inspector: FileInspectorPanel,
    chip_btns: Vec<(&'static str, gtk::ToggleButton)>,
    drives_cache: Rc<RefCell<Vec<DriveRecord>>>,
    drive_ids_ordered: Rc<RefCell<Vec<Option<i64>>>>,
    selected_drive_id: Rc<RefCell<Option<i64>>>,
    selected_folder: Rc<RefCell<String>>,
    dup_filter: Rc<RefCell<String>>,
    media_filter: Rc<RefCell<Option<String>>>,
    search_text: Rc<RefCell<String>>,
    current_rows: Rc<RefCell<Vec<FileWithStatus>>>,
    suppress_dd: Rc<std::cell::Cell<bool>>,
}

impl BrowserPage {
    pub fn new(
        db: CatalogDB,
        get_live_mount: Rc<dyn Fn(Option<i64>) -> Option<PathBuf>>,
        on_verify_hash: Rc<dyn Fn(FileRecord, Vec<MatchEntry>)>,
        on_cleanup: Rc<dyn Fn(FileRecord, String)>,
        show_toast: Rc<dyn Fn(String)>,
        win_provider: Rc<dyn Fn() -> gtk::Window>,
    ) -> Self {
        let widget = adw::OverlaySplitView::builder()
            .min_sidebar_width(220.0)
            .max_sidebar_width(300.0)
            .sidebar_width_fraction(0.28)
            .build();

        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 10);
        sidebar.add_css_class("dc-sidebar");

        let drv_lbl = gtk::Label::new(Some("DRIVE"));
        drv_lbl.set_xalign(0.0);
        drv_lbl.add_css_class("heading");
        drv_lbl.add_css_class("dim-label");
        sidebar.append(&drv_lbl);

        let drive_dropdown = gtk::DropDown::from_strings(&["All Drives"]);
        sidebar.append(&drive_dropdown);

        let fld_header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let fld_lbl = gtk::Label::new(Some("FOLDERS"));
        fld_lbl.set_xalign(0.0);
        fld_lbl.add_css_class("heading");
        fld_lbl.add_css_class("dim-label");
        fld_lbl.set_hexpand(true);
        fld_header.append(&fld_lbl);

        let up_btn = gtk::Button::from_icon_name("go-up-symbolic");
        up_btn.set_tooltip_text(Some("Parent Folder"));
        up_btn.add_css_class("flat");
        fld_header.append(&up_btn);
        sidebar.append(&fld_header);

        let folder_crumb = gtk::Label::new(Some("/"));
        folder_crumb.set_xalign(0.0);
        folder_crumb.set_ellipsize(pango::EllipsizeMode::Start);
        folder_crumb.add_css_class("dim-label");
        sidebar.append(&folder_crumb);

        let fld_scroll = gtk::ScrolledWindow::new();
        fld_scroll.set_vexpand(true);
        fld_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let folder_listbox = gtk::ListBox::new();
        folder_listbox.add_css_class("boxed-list");
        folder_listbox.set_selection_mode(gtk::SelectionMode::Single);
        fld_scroll.set_child(Some(&folder_listbox));
        sidebar.append(&fld_scroll);
        widget.set_sidebar(Some(&sidebar));

        let right = gtk::Box::new(gtk::Orientation::Vertical, 8);
        right.set_margin_top(10);
        right.set_margin_bottom(10);
        right.set_margin_start(10);
        right.set_margin_end(10);

        let top_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let sidebar_toggle = gtk::ToggleButton::new();
        sidebar_toggle.set_icon_name("sidebar-show-symbolic");
        sidebar_toggle.set_tooltip_text(Some("Toggle Drives & Folders Sidebar"));
        sidebar_toggle.set_visible(false);
        widget
            .bind_property("show-sidebar", &sidebar_toggle, "active")
            .bidirectional()
            .sync_create()
            .build();
        top_bar.append(&sidebar_toggle);

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Instant FTS5 search: filename, TV show, S01E01, movie…"));
        search_entry.set_hexpand(true);
        top_bar.append(&search_entry);

        let exp_btn = gtk::Button::with_label("Export");
        exp_btn.set_icon_name("document-save-as-symbolic");
        top_bar.append(&exp_btn);
        right.append(&top_bar);

        let chip_box = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .min_children_per_line(2)
            .max_children_per_line(8)
            .build();
        let mut chip_btns = Vec::new();
        for (key, title) in [
            ("all", "All"),
            ("tv", "TV Shows"),
            ("movie", "Movies"),
            ("dupes", "Duplicates"),
            ("exact", "Exact"),
            ("media", "Same Media"),
            ("unique", "Unique"),
        ] {
            let b = gtk::ToggleButton::with_label(title);
            b.add_css_class("dc-chip");
            b.set_active(key == "all");
            chip_box.append(&b);
            chip_btns.push((key, b));
        }
        right.append(&chip_box);

        let count_lbl = gtk::Label::new(None);
        count_lbl.set_xalign(0.0);
        count_lbl.add_css_class("dim-label");
        right.append(&count_lbl);

        let inspector = FileInspectorPanel::new(on_verify_hash, on_cleanup);

        let insp_for_sel = inspector.clone();
        let db_for_sel = db.clone();
        let mount_for_sel = Rc::clone(&get_live_mount);
        let (cv, store, _) = build_file_column_view(Rc::new(move |opt_item| {
            let Some(item) = opt_item else {
                insp_for_sel.clear_selection();
                return;
            };
            let Some(fid) = item.file.id else {
                insp_for_sel.clear_selection();
                return;
            };
            let s = db_for_sel.get_settings();
            let mut matches = db_for_sel.get_matches_for_file(
                fid,
                s.case_sensitive,
                s.ignore_empty_files,
                s.include_within_drive,
            );
            for m in &mut matches {
                if let Some(mp) = mount_for_sel(m.file.drive_id) {
                    m.drive_is_mounted = true;
                    m.drive_mount_point = mp.to_string_lossy().to_string();
                }
            }
            let is_mnt = mount_for_sel(item.file.drive_id).is_some();
            insp_for_sel.show_file(&item.file, &matches, is_mnt);
        }));

        let tbl_scroll = gtk::ScrolledWindow::new();
        tbl_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        tbl_scroll.set_propagate_natural_width(false);
        tbl_scroll.set_vexpand(true);
        tbl_scroll.set_child(Some(&cv));
        right.append(&tbl_scroll);
        right.append(&inspector.root);
        widget.set_content(Some(&right));

        let page = Self {
            widget,
            store,
            db,
            get_live_mount,
            show_toast,
            win_provider,
            drive_dropdown,
            up_btn,
            sidebar_toggle,
            folder_crumb,
            folder_listbox,
            search_entry,
            count_lbl,
            inspector,
            chip_btns,
            drives_cache: Rc::new(RefCell::new(Vec::new())),
            drive_ids_ordered: Rc::new(RefCell::new(vec![None])),
            selected_drive_id: Rc::new(RefCell::new(None)),
            selected_folder: Rc::new(RefCell::new(String::new())),
            dup_filter: Rc::new(RefCell::new("all".to_string())),
            media_filter: Rc::new(RefCell::new(None)),
            search_text: Rc::new(RefCell::new(String::new())),
            current_rows: Rc::new(RefCell::new(Vec::new())),
            suppress_dd: Rc::new(std::cell::Cell::new(false)),
        };
        page.connect_signals(exp_btn);
        page.refresh();
        page
    }

    pub fn set_compact(&self, compact: bool) {
        self.widget.set_collapsed(compact);
        self.sidebar_toggle.set_visible(compact);
    }

    pub fn focus_search(&self) {
        self.search_entry.grab_focus();
    }

    pub fn select_drive(&self, drive_id: i64) {
        *self.selected_drive_id.borrow_mut() = Some(drive_id);
        self.selected_folder.borrow_mut().clear();
        self.refresh();
    }

    pub fn set_filter_mode(&self, key: &str) {
        for (k, b) in &self.chip_btns {
            if *k == key {
                b.set_active(true);
                break;
            }
        }
    }

    pub fn refresh(&self) {
        let drives = self.db.list_drives();
        let mut labels = vec!["All Drives".to_string()];
        let mut ids: Vec<Option<i64>> = vec![None];
        for d in &drives {
            labels.push(format!("{} ({})", d.label, d.file_count));
            ids.push(Some(d.id));
        }
        *self.drives_cache.borrow_mut() = drives;
        *self.drive_ids_ordered.borrow_mut() = ids.clone();

        self.suppress_dd.set(true);
        let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();
        self.drive_dropdown.set_model(Some(&gtk::StringList::new(&refs)));
        let cur_id = *self.selected_drive_id.borrow();
        if let Some(pos) = ids.iter().position(|id| *id == cur_id) {
            self.drive_dropdown.set_selected(pos as u32);
        } else {
            *self.selected_drive_id.borrow_mut() = None;
            self.drive_dropdown.set_selected(0);
        }
        self.suppress_dd.set(false);

        Self::reload_folders_inner(
            &self.db,
            *self.selected_drive_id.borrow(),
            &self.selected_folder.borrow(),
            &self.folder_crumb,
            &self.up_btn,
            &self.folder_listbox,
        );
        Self::reload_table_inner(
            &self.db,
            *self.selected_drive_id.borrow(),
            &self.selected_folder.borrow(),
            &self.search_text.borrow(),
            self.media_filter.borrow().as_deref(),
            &self.dup_filter.borrow(),
            &self.store,
            &self.count_lbl,
            &self.current_rows,
            &self.inspector,
        );
    }

    fn reload_folders_inner(
        db: &CatalogDB,
        drive_id: Option<i64>,
        selected_folder: &str,
        crumb: &gtk::Label,
        up_btn: &gtk::Button,
        listbox: &gtk::ListBox,
    ) {
        while let Some(ch) = listbox.first_child() {
            listbox.remove(&ch);
        }
        let Some(did) = drive_id else {
            crumb.set_text("All Cataloged Drives");
            up_btn.set_sensitive(false);
            let hint = gtk::Label::new(Some("Select a specific drive above to browse its folders."));
            hint.set_wrap(true);
            hint.add_css_class("dim-label");
            hint.set_margin_top(12);
            hint.set_margin_bottom(12);
            hint.set_margin_start(10);
            hint.set_margin_end(10);
            listbox.append(&hint);
            return;
        };

        crumb.set_text(&if selected_folder.is_empty() {
            "/".to_string()
        } else {
            format!("/{selected_folder}")
        });
        up_btn.set_sensitive(!selected_folder.is_empty());

        let s = db.get_settings();
        let children = db.get_child_folders(
            did,
            selected_folder,
            s.case_sensitive,
            s.ignore_empty_files,
            s.include_within_drive,
        );
        if children.is_empty() {
            let empty = gtk::Label::new(Some("No subfolders here"));
            empty.add_css_class("dim-label");
            empty.set_margin_top(12);
            empty.set_margin_bottom(12);
            listbox.append(&empty);
            return;
        }
        for f in children {
            let bx = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            bx.set_margin_top(6);
            bx.set_margin_bottom(6);
            bx.set_margin_start(8);
            bx.set_margin_end(8);
            bx.append(&gtk::Image::from_icon_name("folder-symbolic"));

            let nm = gtk::Label::new(Some(&f.name));
            nm.set_xalign(0.0);
            nm.set_ellipsize(pango::EllipsizeMode::End);
            nm.set_hexpand(true);
            bx.append(&nm);

            let sz = gtk::Label::new(Some(&format_size(f.total_bytes)));
            sz.add_css_class("dim-label");
            bx.append(&sz);

            if f.dup_count > 0 {
                bx.append(&make_status_pill(
                    "media",
                    Some(&format!("{} dup", f.dup_count)),
                ));
            }
            let row = gtk::ListBoxRow::new();
            row.set_child(Some(&bx));
            row.set_widget_name(&f.rel_path);
            listbox.append(&row);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn reload_table_inner(
        db: &CatalogDB,
        drive_id: Option<i64>,
        selected_folder: &str,
        search: &str,
        media_type: Option<&str>,
        dup_filter: &str,
        store: &gio::ListStore,
        count_lbl: &gtk::Label,
        current_rows: &Rc<RefCell<Vec<FileWithStatus>>>,
        inspector: &FileInspectorPanel,
    ) {
        let s = db.get_settings();
        let parent_dir = if selected_folder.is_empty() {
            None
        } else {
            Some(selected_folder)
        };
        let rows = db.query_files(
            drive_id,
            parent_dir,
            true,
            search,
            media_type,
            dup_filter,
            s.case_sensitive,
            s.ignore_empty_files,
            s.include_within_drive,
            "name",
            false,
            2000,
            0,
        );
        let items: Vec<gtk::glib::BoxedAnyObject> = rows
            .iter()
            .map(|r| {
                gtk::glib::BoxedAnyObject::new(FileRowData {
                    file: r.file.clone(),
                    status: r.status,
                    matched_drives: r.matched_drives.clone(),
                    matches: Vec::new(),
                })
            })
            .collect();
        store.splice(0, store.n_items(), &items);
        let fld_txt = if selected_folder.is_empty() {
            "/".to_string()
        } else {
            format!("/{selected_folder}")
        };
        count_lbl.set_text(&format!("Showing {} file(s) in {fld_txt}", rows.len()));
        *current_rows.borrow_mut() = rows;
        inspector.clear_selection();
    }

    fn connect_signals(&self, exp_btn: gtk::Button) {
        // Drive dropdown
        {
            let sup = Rc::clone(&self.suppress_dd);
            let ids = Rc::clone(&self.drive_ids_ordered);
            let sel_did = Rc::clone(&self.selected_drive_id);
            let sel_fld = Rc::clone(&self.selected_folder);
            let db = self.db.clone();
            let crumb = self.folder_crumb.clone();
            let up = self.up_btn.clone();
            let lb = self.folder_listbox.clone();
            let st = self.store.clone();
            let cl = self.count_lbl.clone();
            let cr = Rc::clone(&self.current_rows);
            let srch = Rc::clone(&self.search_text);
            let mf = Rc::clone(&self.media_filter);
            let df = Rc::clone(&self.dup_filter);

            self.drive_dropdown.connect_selected_notify(move |dd| {
                if sup.get() {
                    return;
                }
                let idx = dd.selected() as usize;
                let new_id = ids.borrow().get(idx).copied().flatten();
                if new_id != *sel_did.borrow() {
                    *sel_did.borrow_mut() = new_id;
                    sel_fld.borrow_mut().clear();
                    Self::reload_folders_inner(&db, new_id, "", &crumb, &up, &lb);
                    let s = db.get_settings();
                    let rows = db.query_files(
                        new_id,
                        None,
                        true,
                        &srch.borrow(),
                        mf.borrow().as_deref(),
                        &df.borrow(),
                        s.case_sensitive,
                        s.ignore_empty_files,
                        s.include_within_drive,
                        "name",
                        false,
                        2000,
                        0,
                    );
                    let items: Vec<gtk::glib::BoxedAnyObject> = rows
                        .iter()
                        .map(|r| {
                            gtk::glib::BoxedAnyObject::new(FileRowData {
                                file: r.file.clone(),
                                status: r.status,
                                matched_drives: r.matched_drives.clone(),
                                matches: Vec::new(),
                            })
                        })
                        .collect();
                    st.splice(0, st.n_items(), &items);
                    cl.set_text(&format!("Showing {} file(s) in /", rows.len()));
                    *cr.borrow_mut() = rows;
                }
            });
        }

        // Folder activated
        {
            let sel_did = Rc::clone(&self.selected_drive_id);
            let sel_fld = Rc::clone(&self.selected_folder);
            let db = self.db.clone();
            let crumb = self.folder_crumb.clone();
            let up = self.up_btn.clone();
            let lb = self.folder_listbox.clone();
            let st = self.store.clone();
            let cl = self.count_lbl.clone();
            let cr = Rc::clone(&self.current_rows);
            let srch = Rc::clone(&self.search_text);
            let mf = Rc::clone(&self.media_filter);
            let df = Rc::clone(&self.dup_filter);

            self.folder_listbox.connect_row_activated(move |_, row| {
                let rel = row.widget_name().to_string();
                if rel.is_empty() {
                    return;
                }
                *sel_fld.borrow_mut() = rel.clone();
                Self::reload_folders_inner(&db, *sel_did.borrow(), &rel, &crumb, &up, &lb);
                let s = db.get_settings();
                let rows = db.query_files(
                    *sel_did.borrow(),
                    Some(&rel),
                    true,
                    &srch.borrow(),
                    mf.borrow().as_deref(),
                    &df.borrow(),
                    s.case_sensitive,
                    s.ignore_empty_files,
                    s.include_within_drive,
                    "name",
                    false,
                    2000,
                    0,
                );
                let items: Vec<gtk::glib::BoxedAnyObject> = rows
                    .iter()
                    .map(|r| {
                        gtk::glib::BoxedAnyObject::new(FileRowData {
                            file: r.file.clone(),
                            status: r.status,
                            matched_drives: r.matched_drives.clone(),
                            matches: Vec::new(),
                        })
                    })
                    .collect();
                st.splice(0, st.n_items(), &items);
                cl.set_text(&format!("Showing {} file(s) in /{rel}", rows.len()));
                *cr.borrow_mut() = rows;
            });
        }

        // Up button
        {
            let sel_did = Rc::clone(&self.selected_drive_id);
            let sel_fld = Rc::clone(&self.selected_folder);
            let db = self.db.clone();
            let crumb = self.folder_crumb.clone();
            let up = self.up_btn.clone();
            let lb = self.folder_listbox.clone();
            let st = self.store.clone();
            let cl = self.count_lbl.clone();
            let cr = Rc::clone(&self.current_rows);
            let srch = Rc::clone(&self.search_text);
            let mf = Rc::clone(&self.media_filter);
            let df = Rc::clone(&self.dup_filter);

            self.up_btn.connect_clicked(move |_| {
                let cur = sel_fld.borrow().clone();
                if cur.is_empty() {
                    return;
                }
                let parent = cur
                    .rsplit_once('/')
                    .map(|(p, _)| p.to_string())
                    .unwrap_or_default();
                *sel_fld.borrow_mut() = parent.clone();
                Self::reload_folders_inner(&db, *sel_did.borrow(), &parent, &crumb, &up, &lb);
                let s = db.get_settings();
                let p_opt = if parent.is_empty() {
                    None
                } else {
                    Some(parent.as_str())
                };
                let rows = db.query_files(
                    *sel_did.borrow(),
                    p_opt,
                    true,
                    &srch.borrow(),
                    mf.borrow().as_deref(),
                    &df.borrow(),
                    s.case_sensitive,
                    s.ignore_empty_files,
                    s.include_within_drive,
                    "name",
                    false,
                    2000,
                    0,
                );
                let items: Vec<gtk::glib::BoxedAnyObject> = rows
                    .iter()
                    .map(|r| {
                        gtk::glib::BoxedAnyObject::new(FileRowData {
                            file: r.file.clone(),
                            status: r.status,
                            matched_drives: r.matched_drives.clone(),
                            matches: Vec::new(),
                        })
                    })
                    .collect();
                st.splice(0, st.n_items(), &items);
                let lbl = if parent.is_empty() {
                    "/".to_string()
                } else {
                    format!("/{parent}")
                };
                cl.set_text(&format!("Showing {} file(s) in {lbl}", rows.len()));
                *cr.borrow_mut() = rows;
            });
        }

        // Search entry
        {
            let sel_did = Rc::clone(&self.selected_drive_id);
            let sel_fld = Rc::clone(&self.selected_folder);
            let db = self.db.clone();
            let st = self.store.clone();
            let cl = self.count_lbl.clone();
            let cr = Rc::clone(&self.current_rows);
            let srch = Rc::clone(&self.search_text);
            let mf = Rc::clone(&self.media_filter);
            let df = Rc::clone(&self.dup_filter);

            self.search_entry.connect_search_changed(move |entry| {
                let txt = entry.text().to_string();
                *srch.borrow_mut() = txt.clone();
                let s = db.get_settings();
                let fld = sel_fld.borrow().clone();
                let p_opt = if fld.is_empty() {
                    None
                } else {
                    Some(fld.as_str())
                };
                let rows = db.query_files(
                    *sel_did.borrow(),
                    p_opt,
                    true,
                    &txt,
                    mf.borrow().as_deref(),
                    &df.borrow(),
                    s.case_sensitive,
                    s.ignore_empty_files,
                    s.include_within_drive,
                    "name",
                    false,
                    2000,
                    0,
                );
                let items: Vec<gtk::glib::BoxedAnyObject> = rows
                    .iter()
                    .map(|r| {
                        gtk::glib::BoxedAnyObject::new(FileRowData {
                            file: r.file.clone(),
                            status: r.status,
                            matched_drives: r.matched_drives.clone(),
                            matches: Vec::new(),
                        })
                    })
                    .collect();
                st.splice(0, st.n_items(), &items);
                cl.set_text(&format!("Showing {} file(s)", rows.len()));
                *cr.borrow_mut() = rows;
            });
        }

        // Chips
        let chips_all = self.chip_btns.clone();
        for (key, btn) in &self.chip_btns {
            let key_s = *key;
            let chips_c = chips_all.clone();
            let sel_did = Rc::clone(&self.selected_drive_id);
            let sel_fld = Rc::clone(&self.selected_folder);
            let db = self.db.clone();
            let st = self.store.clone();
            let cl = self.count_lbl.clone();
            let cr = Rc::clone(&self.current_rows);
            let srch = Rc::clone(&self.search_text);
            let mf = Rc::clone(&self.media_filter);
            let df = Rc::clone(&self.dup_filter);

            btn.connect_toggled(move |b| {
                if !b.is_active() {
                    return;
                }
                match key_s {
                    "all" => {
                        *df.borrow_mut() = "all".to_string();
                        *mf.borrow_mut() = None;
                    }
                    "tv" | "movie" => {
                        *mf.borrow_mut() = Some(key_s.to_string());
                    }
                    other => {
                        *df.borrow_mut() = other.to_string();
                    }
                }
                for (k, cb) in &chips_c {
                    let want = match *k {
                        "all" => *df.borrow() == "all" && mf.borrow().is_none(),
                        "tv" | "movie" => mf.borrow().as_deref() == Some(*k),
                        other => *df.borrow() == other,
                    };
                    if cb.is_active() != want {
                        cb.set_active(want);
                    }
                }
                let s = db.get_settings();
                let fld = sel_fld.borrow().clone();
                let p_opt = if fld.is_empty() {
                    None
                } else {
                    Some(fld.as_str())
                };
                let rows = db.query_files(
                    *sel_did.borrow(),
                    p_opt,
                    true,
                    &srch.borrow(),
                    mf.borrow().as_deref(),
                    &df.borrow(),
                    s.case_sensitive,
                    s.ignore_empty_files,
                    s.include_within_drive,
                    "name",
                    false,
                    2000,
                    0,
                );
                let items: Vec<gtk::glib::BoxedAnyObject> = rows
                    .iter()
                    .map(|r| {
                        gtk::glib::BoxedAnyObject::new(FileRowData {
                            file: r.file.clone(),
                            status: r.status,
                            matched_drives: r.matched_drives.clone(),
                            matches: Vec::new(),
                        })
                    })
                    .collect();
                st.splice(0, st.n_items(), &items);
                cl.set_text(&format!("Showing {} file(s)", rows.len()));
                *cr.borrow_mut() = rows;
            });
        }

        // Export button
        {
            let win_p = Rc::clone(&self.win_provider);
            let cr = Rc::clone(&self.current_rows);
            let toast = Rc::clone(&self.show_toast);
            let drives_c = Rc::clone(&self.drives_cache);
            let sel_did = Rc::clone(&self.selected_drive_id);

            exp_btn.connect_clicked(move |_| {
                let did = *sel_did.borrow();
                let drv_name = drives_c
                    .borrow()
                    .iter()
                    .find(|d| Some(d.id) == did)
                    .map(|d| d.label.replace(' ', "_"))
                    .unwrap_or_else(|| "all-drives".to_string());
                let dlg = gtk::FileDialog::builder()
                    .title("Export File Table")
                    .initial_name(format!("{drv_name}-files.csv"))
                    .build();
                let rows_snap = cr.borrow().clone();
                let toast_c = Rc::clone(&toast);
                dlg.save(Some(&win_p()), gio::Cancellable::NONE, move |res| {
                    if let Ok(f) = res {
                        if let Some(p) = f.path() {
                            match export_file_rows(&rows_snap, &p, "DriveCrawl Catalog Export") {
                                Ok(out) => {
                                    toast_c(format!(
                                        "Exported {} rows to {}",
                                        rows_snap.len(),
                                        out.file_name().and_then(|n| n.to_str()).unwrap_or("file")
                                    ));
                                }
                                Err(e) => toast_c(format!("Export failed: {e}")),
                            }
                        }
                    }
                });
            });
        }
    }
}
