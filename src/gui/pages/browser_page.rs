use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::{gio, glib, pango, prelude::*};
use libadwaita as adw;

use crate::db::CatalogDB;
use crate::exporter::export_file_rows;
use crate::gui::models::FileRowData;
use crate::gui::style::{make_status_pill, update_status_pill};
use crate::gui::widgets::{build_file_column_view, FileInspectorPanel};
use crate::models::{
    format_size, DriveRecord, FileRecord, FileWithStatus, FolderRecord, FolderSummary, MatchEntry,
};

struct BrowserLoadResult {
    drive_id: Option<i64>,
    selected_folder: String,
    reload_folders: bool,
    clear_inspector: bool,
    folders: Vec<FolderRecord>,
    summary: FolderSummary,
    rows: Vec<FileWithStatus>,
}

fn format_folder_pct(
    dup_count: u64,
    total_files: u64,
    dup_bytes: u64,
    total_bytes: u64,
    pct: f64,
) -> (&'static str, &'static str, String) {
    if total_files == 0 {
        ("muted", "dc-folder-bar-unique", "Empty".to_string())
    } else if dup_count == 0 {
        ("unique", "dc-folder-bar-unique", "0% dup".to_string())
    } else if (total_bytes > 0 && dup_bytes >= total_bytes)
        || (total_bytes == 0 && dup_count >= total_files)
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
    summary_pill: gtk::Label,
    summary_bar: gtk::ProgressBar,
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
    suppress_dd: Rc<Cell<bool>>,
    load_gen: Rc<Cell<u64>>,
    search_debounce_gen: Rc<Cell<u64>>,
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
            .max_sidebar_width(320.0)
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

        let summary_card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        summary_card.add_css_class("dc-folder-summary");

        let summary_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let count_lbl = gtk::Label::new(None);
        count_lbl.set_xalign(0.0);
        count_lbl.set_hexpand(true);
        count_lbl.set_ellipsize(pango::EllipsizeMode::End);
        count_lbl.add_css_class("dim-label");
        summary_row.append(&count_lbl);

        let summary_pill = make_status_pill("muted", Some("Loading…"));
        summary_pill.set_ellipsize(pango::EllipsizeMode::End);
        summary_row.append(&summary_pill);
        summary_card.append(&summary_row);

        let summary_bar = gtk::ProgressBar::new();
        summary_bar.add_css_class("dc-folder-bar");
        summary_bar.add_css_class("dc-folder-bar-unique");
        summary_bar.set_fraction(0.0);
        summary_card.append(&summary_bar);
        right.append(&summary_card);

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
            summary_pill,
            summary_bar,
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
            suppress_dd: Rc::new(Cell::new(false)),
            load_gen: Rc::new(Cell::new(0)),
            search_debounce_gen: Rc::new(Cell::new(0)),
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

    pub fn select_first_drive(&self) {
        let first_id = self.drives_cache.borrow().first().map(|d| d.id);
        if let Some(did) = first_id {
            self.select_drive(did);
        }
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

        self.schedule_load(true, true);
    }

    fn update_crumb_and_up(&self, drive_id: Option<i64>, selected_folder: &str) {
        if drive_id.is_none() {
            self.folder_crumb.set_text("All Cataloged Drives");
            self.up_btn.set_sensitive(false);
        } else {
            self.folder_crumb.set_text(&if selected_folder.is_empty() {
                "/".to_string()
            } else {
                format!("/{selected_folder}")
            });
            self.up_btn.set_sensitive(!selected_folder.is_empty());
        }
    }

    fn render_folders(&self, drive_id: Option<i64>, selected_folder: &str, children: Vec<FolderRecord>) {
        while let Some(ch) = self.folder_listbox.first_child() {
            self.folder_listbox.remove(&ch);
        }
        self.update_crumb_and_up(drive_id, selected_folder);

        if drive_id.is_none() {
            let hint = gtk::Label::new(Some(
                "Select a specific drive above to browse its folder tree and duplicate %.",
            ));
            hint.set_wrap(true);
            hint.add_css_class("dim-label");
            hint.set_margin_top(12);
            hint.set_margin_bottom(12);
            hint.set_margin_start(10);
            hint.set_margin_end(10);
            self.folder_listbox.append(&hint);
            return;
        }

        if children.is_empty() {
            let empty = gtk::Label::new(Some("No subfolders here"));
            empty.add_css_class("dim-label");
            empty.set_margin_top(12);
            empty.set_margin_bottom(12);
            self.folder_listbox.append(&empty);
            return;
        }

        for f in children {
            let pct = f.dup_percent();
            let (pill_kind, bar_cls, pill_text) = format_folder_pct(
                f.dup_count,
                f.total_file_count,
                f.dup_bytes,
                f.total_bytes,
                pct,
            );

            let vbox = gtk::Box::new(gtk::Orientation::Vertical, 4);
            vbox.set_margin_top(6);
            vbox.set_margin_bottom(6);
            vbox.set_margin_start(8);
            vbox.set_margin_end(8);

            let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let icon = gtk::Image::from_icon_name("folder-symbolic");
            icon.set_valign(gtk::Align::Center);
            top.append(&icon);

            let txt_box = gtk::Box::new(gtk::Orientation::Vertical, 1);
            txt_box.set_hexpand(true);

            let nm = gtk::Label::new(Some(&f.name));
            nm.set_xalign(0.0);
            nm.set_ellipsize(pango::EllipsizeMode::End);
            txt_box.append(&nm);

            let meta_txt = if f.dup_count > 0 {
                format!(
                    "{} / {} · {} dupes",
                    format_size(f.dup_bytes),
                    format_size(f.total_bytes),
                    f.dup_count,
                )
            } else {
                format!(
                    "{} files · {}",
                    f.total_file_count,
                    format_size(f.total_bytes)
                )
            };
            let meta_lbl = gtk::Label::new(Some(&meta_txt));
            meta_lbl.set_xalign(0.0);
            meta_lbl.set_ellipsize(pango::EllipsizeMode::End);
            meta_lbl.add_css_class("dim-label");
            meta_lbl.add_css_class("caption");
            txt_box.append(&meta_lbl);

            top.append(&txt_box);

            let pill = make_status_pill(pill_kind, Some(&pill_text));
            top.append(&pill);
            vbox.append(&top);

            let bar = gtk::ProgressBar::new();
            bar.add_css_class("dc-folder-bar");
            bar.add_css_class(bar_cls);
            bar.set_fraction((pct / 100.0).clamp(0.0, 1.0));
            vbox.append(&bar);

            let row = gtk::ListBoxRow::new();
            row.set_child(Some(&vbox));
            row.set_widget_name(&f.rel_path);
            row.set_tooltip_text(Some(&format!(
                "{}: {:.1}% of storage already exists ({} of {} · {}/{} files · {} exact, {} same media)",
                f.name,
                pct,
                format_size(f.dup_bytes),
                format_size(f.total_bytes),
                f.dup_count,
                f.total_file_count,
                f.exact_dup_count,
                f.media_dup_count,
            )));
            self.folder_listbox.append(&row);
        }
    }

    fn render_summary(
        &self,
        drive_id: Option<i64>,
        selected_folder: &str,
        row_count: usize,
        summary: &FolderSummary,
    ) {
        let loc_lbl = if drive_id.is_none() {
            "all drives".to_string()
        } else if selected_folder.is_empty() {
            "/".to_string()
        } else {
            format!("/{selected_folder}")
        };
        self.count_lbl
            .set_text(&format!("Showing {row_count} file(s) in {loc_lbl}"));

        let pct = summary.dup_percent();
        let (pill_kind, bar_cls, pct_lbl) = format_folder_pct(
            summary.dup_count,
            summary.total_files,
            summary.dup_bytes,
            summary.total_bytes,
            pct,
        );
        if summary.total_files == 0 {
            update_status_pill(&self.summary_pill, "muted", Some("No files"));
        } else if summary.dup_count == 0 {
            update_status_pill(&self.summary_pill, "unique", Some("0% dup · All unique"));
        } else {
            let txt = format!(
                "{} · {} / {} ({}/{})",
                pct_lbl,
                format_size(summary.dup_bytes),
                format_size(summary.total_bytes),
                summary.dup_count,
                summary.total_files,
            );
            update_status_pill(&self.summary_pill, pill_kind, Some(&txt));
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

    fn schedule_load(&self, reload_folders: bool, clear_inspector: bool) {
        let next_gen = self.load_gen.get().wrapping_add(1);
        self.load_gen.set(next_gen);

        let drive_id = *self.selected_drive_id.borrow();
        let fld = self.selected_folder.borrow().clone();
        let search = self.search_text.borrow().clone();
        let media_filter = self.media_filter.borrow().clone();
        let dup_filter = self.dup_filter.borrow().clone();

        if reload_folders {
            self.update_crumb_and_up(drive_id, &fld);
        }

        let db = self.db.clone();
        let (tx, rx) = async_channel::bounded::<BrowserLoadResult>(1);

        std::thread::spawn(move || {
            let s = db.get_settings();
            let folders = if reload_folders {
                if let Some(did) = drive_id {
                    db.get_child_folders(
                        did,
                        &fld,
                        s.case_sensitive,
                        s.ignore_empty_files,
                        s.include_within_drive,
                    )
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };

            let summary = db.get_folder_summary(
                drive_id,
                &fld,
                s.case_sensitive,
                s.ignore_empty_files,
                s.include_within_drive,
            );

            let p_opt = if fld.is_empty() {
                None
            } else {
                Some(fld.as_str())
            };
            let rows = db.query_files(
                drive_id,
                p_opt,
                true,
                &search,
                media_filter.as_deref(),
                &dup_filter,
                s.case_sensitive,
                s.ignore_empty_files,
                s.include_within_drive,
                "name",
                false,
                2000,
                0,
            );

            let _ = tx.send_blocking(BrowserLoadResult {
                drive_id,
                selected_folder: fld,
                reload_folders,
                clear_inspector,
                folders,
                summary,
                rows,
            });
        });

        let page = self.clone();
        glib::spawn_future_local(async move {
            let Ok(res) = rx.recv().await else {
                return;
            };
            if page.load_gen.get() != next_gen {
                return;
            }
            if res.reload_folders {
                let is_leaf = res.drive_id.is_some()
                    && !res.selected_folder.is_empty()
                    && res.folders.is_empty();
                page.render_folders(res.drive_id, &res.selected_folder, res.folders);
                if page.widget.is_collapsed() && is_leaf {
                    page.widget.set_show_sidebar(false);
                }
            }

            let items: Vec<glib::BoxedAnyObject> = res
                .rows
                .iter()
                .map(|r| {
                    glib::BoxedAnyObject::new(FileRowData {
                        file: r.file.clone(),
                        status: r.status,
                        matched_drives: r.matched_drives.clone(),
                        matches: Vec::new(),
                    })
                })
                .collect();

            page.render_summary(
                res.drive_id,
                &res.selected_folder,
                res.rows.len(),
                &res.summary,
            );
            page.store.splice(0, page.store.n_items(), &items);
            *page.current_rows.borrow_mut() = res.rows;
            if res.clear_inspector {
                page.inspector.clear_selection();
            }
        });
    }

    fn connect_signals(&self, exp_btn: gtk::Button) {
        // Drive dropdown
        {
            let page = self.clone();
            self.drive_dropdown.connect_selected_notify(move |dd| {
                if page.suppress_dd.get() {
                    return;
                }
                let idx = dd.selected() as usize;
                let new_id = page.drive_ids_ordered.borrow().get(idx).copied().flatten();
                if new_id != *page.selected_drive_id.borrow() {
                    *page.selected_drive_id.borrow_mut() = new_id;
                    page.selected_folder.borrow_mut().clear();
                    page.schedule_load(true, true);
                }
            });
        }

        // Folder activated
        {
            let page = self.clone();
            self.folder_listbox.connect_row_activated(move |_, row| {
                let rel = row.widget_name().to_string();
                if rel.is_empty() {
                    return;
                }
                *page.selected_folder.borrow_mut() = rel;
                page.schedule_load(true, true);
            });
        }

        // Up button
        {
            let page = self.clone();
            self.up_btn.connect_clicked(move |_| {
                let cur = page.selected_folder.borrow().clone();
                if cur.is_empty() {
                    return;
                }
                let parent = cur
                    .rsplit_once('/')
                    .map(|(p, _)| p.to_string())
                    .unwrap_or_default();
                *page.selected_folder.borrow_mut() = parent;
                page.schedule_load(true, true);
            });
        }

        // Search entry (120ms debounce so rapid typing never queues redundant queries)
        {
            let page = self.clone();
            self.search_entry.connect_search_changed(move |entry| {
                let txt = entry.text().to_string();
                *page.search_text.borrow_mut() = txt;
                let sgen = page.search_debounce_gen.get().wrapping_add(1);
                page.search_debounce_gen.set(sgen);
                let page_c = page.clone();
                glib::timeout_add_local_once(
                    std::time::Duration::from_millis(120),
                    move || {
                        if page_c.search_debounce_gen.get() == sgen {
                            page_c.schedule_load(false, false);
                        }
                    },
                );
            });
        }

        // Filter chips
        for (key, btn) in &self.chip_btns {
            let key_s = *key;
            let page = self.clone();
            btn.connect_toggled(move |b| {
                if !b.is_active() {
                    return;
                }
                match key_s {
                    "all" => {
                        *page.dup_filter.borrow_mut() = "all".to_string();
                        *page.media_filter.borrow_mut() = None;
                    }
                    "tv" | "movie" => {
                        *page.media_filter.borrow_mut() = Some(key_s.to_string());
                    }
                    other => {
                        *page.dup_filter.borrow_mut() = other.to_string();
                    }
                }
                for (k, cb) in &page.chip_btns {
                    let want = match *k {
                        "all" => {
                            *page.dup_filter.borrow() == "all" && page.media_filter.borrow().is_none()
                        }
                        "tv" | "movie" => page.media_filter.borrow().as_deref() == Some(*k),
                        other => *page.dup_filter.borrow() == other,
                    };
                    if cb.is_active() != want {
                        cb.set_active(want);
                    }
                }
                page.schedule_load(false, false);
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
