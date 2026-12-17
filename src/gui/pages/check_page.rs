use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gtk4 as gtk;
use gtk::{gio, glib, pango, prelude::*};

use crate::checker::check_path_against_catalog;
use crate::db::CatalogDB;
use crate::drives::list_mounted_drives;
use crate::exporter::export_check_report;
use crate::gui::models::FileRowData;
use crate::gui::widgets::{build_file_column_view, FileInspectorPanel};
use crate::models::{
    format_size, CheckReport, CheckRow, FileRecord, FileStatus, MatchEntry, MountedDrive,
    ScanOptions, SyncProgress, SyncReport,
};
use crate::sync::sync_unique_files;

enum CheckWorkerMsg {
    Progress(u64, u64, String),
    Done(CheckReport),
    Err(String),
}

enum SyncWorkerMsg {
    Progress(SyncProgress),
    Done(SyncReport),
    Err(String),
}

pub struct CheckPage {
    pub widget: gtk::Box,
    db: CatalogDB,
    show_toast: Rc<dyn Fn(String)>,
    win_provider: Rc<dyn Fn() -> gtk::Window>,
    on_saved: Rc<dyn Fn()>,
    drive_dropdown: gtk::DropDown,
    path_entry: gtk::Entry,
    check_btn: gtk::Button,
    cancel_btn: gtk::Button,
    save_btn: gtk::Button,
    sync_btn: gtk::Button,
    export_btn: gtk::Button,
    progress_row: gtk::Box,
    progress_bar: gtk::ProgressBar,
    progress_lbl: gtk::Label,
    kpi_row: gtk::FlowBox,
    kpi_exact: gtk::Label,
    kpi_media: gtk::Label,
    kpi_unique: gtk::Label,
    kpi_unique_size: gtk::Label,
    exclude_same_cb: gtk::CheckButton,
    search_entry: gtk::SearchEntry,
    count_lbl: gtk::Label,
    store: gio::ListStore,
    inspector: FileInspectorPanel,
    mounted_cache: Rc<RefCell<Vec<MountedDrive>>>,
    current_report: Rc<RefCell<Option<CheckReport>>>,
    status_filter: Rc<RefCell<String>>,
    search_text: Rc<RefCell<String>>,
    cancel_flag: Rc<RefCell<Option<Arc<AtomicBool>>>>,
    suppress_dd: Rc<Cell<bool>>,
    compact: Rc<Cell<bool>>,
    chip_btns: Vec<(&'static str, gtk::ToggleButton)>,
}

fn make_kpi_card(title: &str, value_cls: &str) -> (gtk::Box, gtk::Label) {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
    card.add_css_class("dc-kpi-card");
    card.set_hexpand(true);

    let t = gtk::Label::new(Some(title));
    t.set_xalign(0.0);
    t.add_css_class("dc-kpi-title");
    card.append(&t);

    let v = gtk::Label::new(Some("—"));
    v.set_xalign(0.0);
    v.add_css_class("dc-kpi-value");
    if !value_cls.is_empty() {
        v.add_css_class(value_cls);
    }
    card.append(&v);
    (card, v)
}

impl CheckPage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: CatalogDB,
        on_verify_hash: Rc<dyn Fn(FileRecord, Vec<MatchEntry>)>,
        on_cleanup: Rc<dyn Fn(FileRecord, String)>,
        show_toast: Rc<dyn Fn(String)>,
        win_provider: Rc<dyn Fn() -> gtk::Window>,
        on_saved: Rc<dyn Fn()>,
    ) -> Self {
    let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
    widget.set_margin_top(10);
    widget.set_margin_bottom(10);
    widget.set_margin_start(10);
    widget.set_margin_end(10);

    // Source bar: Drive dropdown + path entry + folder picker
        let source_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let source_top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let drive_dropdown = gtk::DropDown::from_strings(&["Custom folder path…"]);
    drive_dropdown.set_hexpand(true);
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
    drive_dropdown.set_factory(Some(&dd_factory));
    source_top.append(&drive_dropdown);

    let browse_btn = gtk::Button::from_icon_name("folder-open-symbolic");
    browse_btn.set_tooltip_text(Some("Browse Folder…"));
    source_top.append(&browse_btn);
    source_box.append(&source_top);

    let path_entry = gtk::Entry::new();
    path_entry.set_placeholder_text(Some("Select mounted drive or folder to check…"));
    path_entry.set_hexpand(true);
    source_box.append(&path_entry);

    let actions_bar = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .min_children_per_line(1)
        .max_children_per_line(6)
        .build();

    let check_btn = gtk::Button::with_label("Check Now");
    check_btn.add_css_class("suggested-action");
    actions_bar.append(&check_btn);

    let cancel_btn = gtk::Button::with_label("Cancel");
    cancel_btn.set_visible(false);
    actions_bar.append(&cancel_btn);

    let save_btn = gtk::Button::with_label("Save to Catalog");
    save_btn.set_sensitive(false);
    actions_bar.append(&save_btn);

    let sync_btn = gtk::Button::with_label("Copy Unique…");
    sync_btn.set_tooltip_text(Some(
        "Deduplicated Sync: copy only Unique (non-duplicate) files from this folder to a destination drive",
    ));
    sync_btn.set_sensitive(false);
    actions_bar.append(&sync_btn);

    let export_btn = gtk::Button::with_label("Export Report");
    export_btn.set_sensitive(false);
    actions_bar.append(&export_btn);

    source_box.append(&actions_bar);
    widget.append(&source_box);

    // Progress strip
        let progress_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    progress_row.set_visible(false);
    let progress_bar = gtk::ProgressBar::new();
    progress_bar.set_hexpand(true);
    let progress_lbl = gtk::Label::new(Some("Checking…"));
    progress_lbl.add_css_class("dim-label");
    progress_row.append(&progress_bar);
    progress_row.append(&progress_lbl);
    widget.append(&progress_row);

    // Adaptive KPI strip (4 across desktop, 2x2 mobile)
    let kpi_row = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(8)
        .row_spacing(8)
        .build();
    let (c_exact, kpi_exact) = make_kpi_card("EXACT DUPES", "dc-kpi-exact");
    let (c_media, kpi_media) = make_kpi_card("SAME MEDIA", "dc-kpi-media");
    let (c_uniq, kpi_unique) = make_kpi_card("UNIQUE FILES", "dc-kpi-unique");
    let (c_usize, kpi_unique_size) = make_kpi_card("UNIQUE SIZE", "dc-kpi-accent");
    kpi_row.append(&c_exact);
    kpi_row.append(&c_media);
    kpi_row.append(&c_uniq);
    kpi_row.append(&c_usize);
    widget.append(&kpi_row);

    // Filter row: wrapping chips + full-width search
    let filter_chips = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .min_children_per_line(2)
        .max_children_per_line(6)
        .build();
    let mut chip_btns = Vec::new();
    for (key, label) in [
        ("all", "All"),
        ("exact", "Exact Dupes"),
        ("media", "Same Media"),
        ("unique", "Unique Only"),
    ] {
        let b = gtk::ToggleButton::with_label(label);
        b.add_css_class("dc-chip");
        if key == "all" {
            b.set_active(true);
        }
        filter_chips.append(&b);
        chip_btns.push((key, b));
    }

    let exclude_same_cb = gtk::CheckButton::with_label("Exclude Same Drive");
    exclude_same_cb.set_active(true);
    exclude_same_cb.set_tooltip_text(Some(
        "Do not flag a volume's own previously indexed files as duplicates",
    ));
    filter_chips.append(&exclude_same_cb);

    let count_lbl = gtk::Label::new(Some("Ready"));
    count_lbl.add_css_class("dim-label");
    filter_chips.append(&count_lbl);
    widget.append(&filter_chips);

    let search_entry = gtk::SearchEntry::new();
    search_entry.set_placeholder_text(Some("Filter results by name, show, path…"));
    search_entry.set_hexpand(true);
    widget.append(&search_entry);

        // Table + Inspector
        let current_report: Rc<RefCell<Option<CheckReport>>> = Rc::new(RefCell::new(None));

        let insp_verify_cb = Rc::clone(&on_verify_hash);
        let insp_cleanup_cb = Rc::clone(&on_cleanup);
        let compact_flag = Rc::new(Cell::new(false));
        let inspector = FileInspectorPanel::new(insp_verify_cb, insp_cleanup_cb);

        let insp_for_select = inspector.clone();
        let rep_for_select = Rc::clone(&current_report);
        let cf_for_select = Rc::clone(&compact_flag);
        let (col_view, store, _selection) = build_file_column_view(Rc::new(move |opt| {
            let Some(row) = opt else {
                insp_for_select.clear_selection();
                if cf_for_select.get() {
                    insp_for_select.root.set_visible(false);
                }
                return;
            };
            insp_for_select.root.set_visible(true);
            let mounted = rep_for_select
                .borrow()
                .as_ref()
                .map(|r| PathBuf::from(&r.target_path).exists())
                .unwrap_or(false);
            insp_for_select.show_file(&row.file, &row.matches, mounted);
        }));

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        scroll.set_propagate_natural_width(false);
        scroll.set_min_content_height(90);
        scroll.set_vexpand(true);
        scroll.set_hexpand(true);
        scroll.set_child(Some(&col_view));
        widget.append(&scroll);

        widget.append(&inspector.root);

        let page = Self {
            widget,
            db,
            show_toast,
            win_provider,
            on_saved,
            drive_dropdown,
            path_entry,
            check_btn,
            cancel_btn,
            save_btn,
            sync_btn,
            export_btn,
            progress_row,
            progress_bar,
            progress_lbl,
            kpi_row,
            kpi_exact,
            kpi_media,
            kpi_unique,
            kpi_unique_size,
            exclude_same_cb,
            search_entry,
            count_lbl,
            store,
            inspector,
            mounted_cache: Rc::new(RefCell::new(Vec::new())),
            current_report,
            status_filter: Rc::new(RefCell::new("all".to_string())),
            search_text: Rc::new(RefCell::new(String::new())),
            cancel_flag: Rc::new(RefCell::new(None)),
            suppress_dd: Rc::new(Cell::new(false)),
            compact: compact_flag,
            chip_btns,
        };

        page.wire_events(&browse_btn);
        page.refresh_mounted_drives();
        page
    }

    fn wire_events(&self, browse_btn: &gtk::Button) {
        // Mounted drive dropdown -> fill path_entry
        {
            let cache = Rc::clone(&self.mounted_cache);
            let pe = self.path_entry.clone();
            let sup = Rc::clone(&self.suppress_dd);
            self.drive_dropdown
                .connect_selected_notify(move |dd| {
                    if sup.get() {
                        return;
                    }
                    let idx = dd.selected() as usize;
                    let c = cache.borrow();
                    if let Some(drv) = c.get(idx) {
                        pe.set_text(&drv.mount_point);
                    }
                });
        }

        // Browse folder button
        {
            let win_p = Rc::clone(&self.win_provider);
            let pe = self.path_entry.clone();
            browse_btn.connect_clicked(move |_| {
                let dlg = gtk::FileDialog::builder()
                    .title("Select Folder or Drive to Check")
                    .modal(true)
                    .build();
                let cur = pe.text().to_string();
                if !cur.trim().is_empty() {
                    let p = PathBuf::from(cur.trim());
                    if p.exists() {
                        dlg.set_initial_folder(Some(&gio::File::for_path(p)));
                    }
                }
                let win = win_p();
                let pe_c = pe.clone();
                dlg.select_folder(Some(&win), gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res {
                        if let Some(p) = file.path() {
                            pe_c.set_text(&p.to_string_lossy());
                        }
                    }
                });
            });
        }

        // Check Now button
        {
            let this_ref = self.clone_state_handles();
            self.check_btn.connect_clicked(move |_| {
                this_ref.run_check();
            });
        }

        // Cancel button
        {
            let cf = Rc::clone(&self.cancel_flag);
            self.cancel_btn.connect_clicked(move |_| {
                if let Some(ref flag) = *cf.borrow() {
                    flag.store(true, Ordering::Relaxed);
                }
            });
        }

        // Save to Catalog button
        {
            let db = self.db.clone();
            let rep = Rc::clone(&self.current_report);
            let toast = Rc::clone(&self.show_toast);
            let on_saved = Rc::clone(&self.on_saved);
            let sb = self.save_btn.clone();
            self.save_btn.connect_clicked(move |_| {
                let Some(report) = rep.borrow().clone() else {
                    return;
                };
                let files: Vec<FileRecord> = report.rows.iter().map(|r| r.file.clone()).collect();
                match db.save_scan(
                    &report.target_label,
                    &report.target_mount_point,
                    &report.target_uuid,
                    &report.target_fs_type,
                    report.target_total_bytes,
                    report.target_free_bytes,
                    &files,
                    true,
                ) {
                    Ok(saved) => {
                        sb.set_sensitive(false);
                        toast(format!(
                            "Saved '{}' ({} files) to catalog",
                            saved.label, saved.file_count
                        ));
                        on_saved();
                    }
                    Err(e) => {
                        toast(format!("Failed saving catalog: {e}"));
                    }
                }
            });
        }

        // Copy Unique to Drive button (Deduplicated Sync)
        {
            let this_ref = self.clone_state_handles();
            self.sync_btn.connect_clicked(move |_| {
                this_ref.prompt_sync_destination();
            });
        }

        // Export Report button
        {
            let rep = Rc::clone(&self.current_report);
            let win_p = Rc::clone(&self.win_provider);
            let toast = Rc::clone(&self.show_toast);
            self.export_btn.connect_clicked(move |_| {
                let Some(report) = rep.borrow().clone() else {
                    return;
                };
                let dlg = gtk::FileDialog::builder()
                    .title("Export Check Report (CSV or JSON)")
                    .modal(true)
                    .initial_name("drivecrawl-check-report.csv")
                    .build();
                let win = win_p();
                let t = Rc::clone(&toast);
                dlg.save(Some(&win), gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res {
                        if let Some(p) = file.path() {
                            match export_check_report(&report, &p) {
                                Ok(out) => t(format!("Exported report to {}", out.display())),
                                Err(e) => t(format!("Export failed: {e}")),
                            }
                        }
                    }
                });
            });
        }

        // Filter chips
        let chip_suppress = Rc::new(Cell::new(false));
        for (key, btn) in &self.chip_btns {
            let key_s = (*key).to_string();
            let sf = Rc::clone(&self.status_filter);
            let sup = Rc::clone(&chip_suppress);
            let all_btns: Vec<(&'static str, gtk::ToggleButton)> = self.chip_btns.clone();
            let handles = self.clone_state_handles();
            btn.connect_toggled(move |b| {
                if sup.get() {
                    return;
                }
                if !b.is_active() {
                    if *sf.borrow() == key_s {
                        sup.set(true);
                        b.set_active(true);
                        sup.set(false);
                    }
                    return;
                }
                sup.set(true);
                for (k2, b2) in &all_btns {
                    if *k2 != key_s {
                        b2.set_active(false);
                    }
                }
                sup.set(false);
                *sf.borrow_mut() = key_s.clone();
                handles.apply_filters();
            });
        }

        // Search entry
        {
            let st = Rc::clone(&self.search_text);
            let handles = self.clone_state_handles();
            self.search_entry.connect_search_changed(move |se| {
                *st.borrow_mut() = se.text().to_lowercase();
                handles.apply_filters();
            });
        }
    }

    fn clone_state_handles(&self) -> CheckStateHandles {
        CheckStateHandles {
            db: self.db.clone(),
            show_toast: Rc::clone(&self.show_toast),
            win_provider: Rc::clone(&self.win_provider),
            on_saved: Rc::clone(&self.on_saved),
            path_entry: self.path_entry.clone(),
            check_btn: self.check_btn.clone(),
            cancel_btn: self.cancel_btn.clone(),
            save_btn: self.save_btn.clone(),
            sync_btn: self.sync_btn.clone(),
            export_btn: self.export_btn.clone(),
            progress_row: self.progress_row.clone(),
            progress_bar: self.progress_bar.clone(),
            progress_lbl: self.progress_lbl.clone(),
            kpi_exact: self.kpi_exact.clone(),
            kpi_media: self.kpi_media.clone(),
            kpi_unique: self.kpi_unique.clone(),
            kpi_unique_size: self.kpi_unique_size.clone(),
            exclude_same_cb: self.exclude_same_cb.clone(),
            count_lbl: self.count_lbl.clone(),
            store: self.store.clone(),
            inspector: self.inspector.clone(),
            current_report: Rc::clone(&self.current_report),
            status_filter: Rc::clone(&self.status_filter),
            search_text: Rc::clone(&self.search_text),
            cancel_flag: Rc::clone(&self.cancel_flag),
        }
    }

    pub fn set_compact(&self, compact: bool) {
        self.compact.set(compact);
        self.kpi_row
            .set_max_children_per_line(if compact { 2 } else { 4 });
        let m = if compact { 6 } else { 12 };
        self.widget.set_margin_start(m);
        self.widget.set_margin_end(m);
        self.widget.set_margin_top(m);
        self.widget.set_margin_bottom(m);
        if compact {
            self.inspector.root.set_visible(false);
        } else {
            self.inspector.root.set_visible(true);
        }
    }

    pub fn focus_search(&self) {
        self.search_entry.grab_focus();
    }

    pub fn refresh_mounted_drives(&self) {
        let mounted = list_mounted_drives();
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
        let refs: Vec<&str> = labels.iter().map(|s| s.as_str()).collect();

        self.suppress_dd.set(true);
        self.drive_dropdown
            .set_model(Some(&gtk::StringList::new(&refs)));
        if let Some(first) = mounted.first() {
            if self.path_entry.text().trim().is_empty() {
                self.path_entry.set_text(&first.mount_point);
            }
            self.drive_dropdown.set_selected(0);
        } else {
            self.drive_dropdown.set_selected(0);
        }
        self.suppress_dd.set(false);
        *self.mounted_cache.borrow_mut() = mounted;
    }

    pub fn check_path(&self, path: &str, _label: Option<&str>) {
        self.path_entry.set_text(path);
        self.clone_state_handles().run_check();
    }

    pub fn active_target_path(&self) -> Option<PathBuf> {
        self.current_report
            .borrow()
            .as_ref()
            .map(|r| PathBuf::from(&r.target_path))
    }

    pub fn refresh(&self) {
        self.refresh_mounted_drives();
    }
}

#[derive(Clone)]
struct CheckStateHandles {
    db: CatalogDB,
    show_toast: Rc<dyn Fn(String)>,
    win_provider: Rc<dyn Fn() -> gtk::Window>,
    on_saved: Rc<dyn Fn()>,
    path_entry: gtk::Entry,
    check_btn: gtk::Button,
    cancel_btn: gtk::Button,
    save_btn: gtk::Button,
    sync_btn: gtk::Button,
    export_btn: gtk::Button,
    progress_row: gtk::Box,
    progress_bar: gtk::ProgressBar,
    progress_lbl: gtk::Label,
    kpi_exact: gtk::Label,
    kpi_media: gtk::Label,
    kpi_unique: gtk::Label,
    kpi_unique_size: gtk::Label,
    exclude_same_cb: gtk::CheckButton,
    count_lbl: gtk::Label,
    store: gio::ListStore,
    inspector: FileInspectorPanel,
    current_report: Rc<RefCell<Option<CheckReport>>>,
    status_filter: Rc<RefCell<String>>,
    search_text: Rc<RefCell<String>>,
    cancel_flag: Rc<RefCell<Option<Arc<AtomicBool>>>>,
}

impl CheckStateHandles {
    fn run_check(&self) {
        let target_str = self.path_entry.text().trim().to_string();
        if target_str.is_empty() {
            (self.show_toast)("Choose a mounted drive or folder path first.".to_string());
            return;
        }
        let target_path = PathBuf::from(&target_str);
        if !target_path.exists() {
            (self.show_toast)(format!("Path does not exist: {target_str}"));
            return;
        }

        let flag = Arc::new(AtomicBool::new(false));
        *self.cancel_flag.borrow_mut() = Some(Arc::clone(&flag));

        self.check_btn.set_sensitive(false);
        self.save_btn.set_sensitive(false);
        self.sync_btn.set_sensitive(false);
        self.export_btn.set_sensitive(false);
        self.cancel_btn.set_visible(true);
        self.progress_row.set_visible(true);
        self.progress_bar.pulse();
        self.progress_lbl.set_text("Scanning & comparing against catalog…");

        let db = self.db.clone();
        let settings = db.get_settings();
        let options = ScanOptions::new(settings.skip_dev_hidden);
        let exclude_same = self.exclude_same_cb.is_active();
        let case_sensitive = settings.case_sensitive;
        let ignore_empty = settings.ignore_empty_files;

        let (tx, rx) = async_channel::unbounded::<CheckWorkerMsg>();

        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let res = check_path_against_catalog(
                &db,
                &target_path,
                None,
                &options,
                case_sensitive,
                ignore_empty,
                exclude_same,
                Some(move |p: crate::models::ScanProgress| {
                    let _ = tx_p.send_blocking(CheckWorkerMsg::Progress(
                        p.files_scanned,
                        p.bytes_scanned,
                        p.current_dir,
                    ));
                }),
                Some(&flag),
            );
            match res {
                Ok(report) => {
                    let _ = tx.send_blocking(CheckWorkerMsg::Done(report));
                }
                Err(e) => {
                    let _ = tx.send_blocking(CheckWorkerMsg::Err(e.to_string()));
                }
            }
        });

        let h = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    CheckWorkerMsg::Progress(files, bytes, dir) => {
                        h.progress_bar.pulse();
                        h.progress_lbl.set_text(&format!(
                            "Checked {files} files ({}) — {dir}",
                            format_size(bytes)
                        ));
                    }
                    CheckWorkerMsg::Done(report) => {
                        h.check_btn.set_sensitive(true);
                        h.cancel_btn.set_visible(false);
                        h.progress_row.set_visible(false);

                        h.kpi_exact.set_text(&report.exact_count().to_string());
                        h.kpi_media.set_text(&report.media_count().to_string());
                        h.kpi_unique.set_text(&report.unique_count().to_string());
                        h.kpi_unique_size
                            .set_text(&format_size(report.unique_bytes()));

                        let has_rows = !report.rows.is_empty();
                        h.save_btn.set_sensitive(has_rows);
                        h.sync_btn.set_sensitive(report.unique_count() > 0);
                        h.export_btn.set_sensitive(has_rows);

                        let summary = format!(
                            "Check complete: {} exact, {} same media, {} unique files",
                            report.exact_count(),
                            report.media_count(),
                            report.unique_count()
                        );
                        *h.current_report.borrow_mut() = Some(report);
                        h.apply_filters();
                        (h.show_toast)(summary);
                        break;
                    }
                    CheckWorkerMsg::Err(e) => {
                        h.check_btn.set_sensitive(true);
                        h.cancel_btn.set_visible(false);
                        h.progress_row.set_visible(false);
                        (h.show_toast)(format!("Check error: {e}"));
                        break;
                    }
                }
            }
        });
    }

    fn apply_filters(&self) {
        self.store.remove_all();
        self.inspector.clear_selection();

        let rep_borrow = self.current_report.borrow();
        let Some(ref report) = *rep_borrow else {
            self.count_lbl.set_text("Ready");
            return;
        };

        let filter = self.status_filter.borrow().clone();
        let search = self.search_text.borrow().clone();

        let mut shown = 0usize;
        let items: Vec<glib::BoxedAnyObject> = report
            .rows
            .iter()
            .filter(|r: &&CheckRow| {
                let status_ok = match filter.as_str() {
                    "exact" => r.status == FileStatus::Exact,
                    "media" => r.status == FileStatus::Media,
                    "unique" => r.status == FileStatus::Unique,
                    _ => true,
                };
                if !status_ok {
                    return false;
                }
                if search.is_empty() {
                    return true;
                }
                r.file.name.to_lowercase().contains(&search)
                    || r.file.rel_path.to_lowercase().contains(&search)
                    || r.file
                        .media
                        .media_title
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&search)
            })
            .map(|r| {
                shown += 1;
                glib::BoxedAnyObject::new(FileRowData {
                    file: r.file.clone(),
                    status: r.status,
                    matched_drives: r.matched_drive_labels(),
                    matches: r.matches.clone(),
                })
            })
            .collect();

        if !items.is_empty() {
            self.store.splice(0, 0, &items);
        }
        self.count_lbl
            .set_text(&format!("{shown} / {} files", report.total_files()));
    }

    fn prompt_sync_destination(&self) {
        let src_str = self.path_entry.text().trim().to_string();
        if src_str.is_empty() {
            return;
        }
        let dlg = gtk::FileDialog::builder()
            .title("Choose Destination Drive / Folder for Unique Files")
            .modal(true)
            .build();
        let win = (self.win_provider)();
        let h = self.clone();
        dlg.select_folder(Some(&win), gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let Some(dest_dir) = file.path() else { return };
            h.run_sync(PathBuf::from(&src_str), dest_dir);
        });
    }

    fn run_sync(&self, src_dir: PathBuf, dest_dir: PathBuf) {
        let flag = Arc::new(AtomicBool::new(false));
        *self.cancel_flag.borrow_mut() = Some(Arc::clone(&flag));

        self.check_btn.set_sensitive(false);
        self.sync_btn.set_sensitive(false);
        self.cancel_btn.set_visible(true);
        self.progress_row.set_visible(true);
        self.progress_bar.set_fraction(0.0);
        self.progress_lbl
            .set_text(&format!("Copying unique files to {}…", dest_dir.display()));

        let db = self.db.clone();
        let settings = db.get_settings();
        let options = ScanOptions::new(settings.skip_dev_hidden);
        let case_sensitive = settings.case_sensitive;
        let ignore_empty = settings.ignore_empty_files;
        let auto_index = settings.rclone_auto_index;

        let (tx, rx) = async_channel::unbounded::<SyncWorkerMsg>();
        std::thread::spawn(move || {
            let tx_p = tx.clone();
            let res = sync_unique_files(
                &db,
                &src_dir,
                &dest_dir,
                &options,
                case_sensitive,
                ignore_empty,
                false,
                auto_index,
                Some(move |p: SyncProgress| {
                    let _ = tx_p.send_blocking(SyncWorkerMsg::Progress(p));
                }),
                Some(&flag),
            );
            match res {
                Ok(report) => {
                    let _ = tx.send_blocking(SyncWorkerMsg::Done(report));
                }
                Err(e) => {
                    let _ = tx.send_blocking(SyncWorkerMsg::Err(e.to_string()));
                }
            }
        });

        let h = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    SyncWorkerMsg::Progress(p) => {
                        let frac = if p.total_bytes_to_copy > 0 {
                            (p.bytes_copied as f64 / p.total_bytes_to_copy as f64).clamp(0.0, 1.0)
                        } else if p.total_to_copy > 0 {
                            (p.files_copied as f64 / p.total_to_copy as f64).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        h.progress_bar.set_fraction(frac);
                        h.progress_lbl.set_text(&format!(
                            "Copied {}/{} ({}) — {}",
                            p.files_copied,
                            p.total_to_copy,
                            format_size(p.bytes_copied),
                            p.current_file
                        ));
                    }
                    SyncWorkerMsg::Done(rep) => {
                        h.check_btn.set_sensitive(true);
                        h.sync_btn.set_sensitive(true);
                        h.cancel_btn.set_visible(false);
                        h.progress_row.set_visible(false);
                        (h.show_toast)(format!(
                            "Deduplicated sync complete: copied {} unique files ({}), skipped {} dupes",
                            rep.files_copied,
                            format_size(rep.bytes_copied),
                            rep.files_skipped_dupes
                        ));
                        (h.on_saved)();
                        break;
                    }
                    SyncWorkerMsg::Err(e) => {
                        h.check_btn.set_sensitive(true);
                        h.sync_btn.set_sensitive(true);
                        h.cancel_btn.set_visible(false);
                        h.progress_row.set_visible(false);
                        (h.show_toast)(format!("Sync failed: {e}"));
                        break;
                    }
                }
            }
        });
    }
}
