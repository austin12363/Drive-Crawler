use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::{gio, glib, pango, prelude::*};
use libadwaita as adw;
use adw::prelude::*;

use crate::db::CatalogDB;
use crate::exporter::export_duplicate_groups;
use crate::gui::models::DuplicateGroupData;
use crate::gui::style::make_status_pill;
use crate::models::{format_size, DuplicateGroup, FileRecord, MatchEntry, MatchKind};

pub struct DuplicatesPage {
    pub widget: gtk::Paned,
    db: CatalogDB,
    get_live_mount: Rc<dyn Fn(Option<i64>) -> Option<PathBuf>>,
    on_verify_hash: Rc<dyn Fn(FileRecord, Vec<MatchEntry>)>,
    on_cleanup: Rc<dyn Fn(FileRecord, String)>,
    show_toast: Rc<dyn Fn(String)>,
    win_provider: Rc<dyn Fn() -> gtk::Window>,
    search_entry: gtk::SearchEntry,
    case_cb: gtk::CheckButton,
    empty_cb: gtk::CheckButton,
    within_cb: gtk::CheckButton,
    count_lbl: gtk::Label,
    store: gio::ListStore,
    selection: gtk::SingleSelection,
    copies_group: adw::PreferencesGroup,
    mode_filter: Rc<RefCell<String>>,
    search_text: Rc<RefCell<String>>,
    groups_cache: Rc<RefCell<Vec<DuplicateGroup>>>,
    compact: Rc<Cell<bool>>,
}

impl DuplicatesPage {
    pub fn new(
        db: CatalogDB,
        get_live_mount: Rc<dyn Fn(Option<i64>) -> Option<PathBuf>>,
        on_verify_hash: Rc<dyn Fn(FileRecord, Vec<MatchEntry>)>,
        on_cleanup: Rc<dyn Fn(FileRecord, String)>,
        show_toast: Rc<dyn Fn(String)>,
        win_provider: Rc<dyn Fn() -> gtk::Window>,
    ) -> Self {
        let widget = gtk::Paned::new(gtk::Orientation::Vertical);
        widget.set_position(330);
        widget.set_shrink_start_child(true);
        widget.set_shrink_end_child(true);

        // Top section: toolbar + ColumnView of DuplicateGroupData
        let top_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
        top_box.set_margin_top(10);
        top_box.set_margin_bottom(6);
        top_box.set_margin_start(10);
        top_box.set_margin_end(10);

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Search duplicate groups (show, movie, file)…"));
        search_entry.set_hexpand(true);
        top_box.append(&search_entry);

        let bar = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .min_children_per_line(2)
            .max_children_per_line(6)
            .build();

        let mut chip_btns = Vec::new();
        for (key, label) in [
            ("all", "All"),
            ("exact", "Exact File"),
            ("media", "Same TV/Movie"),
        ] {
            let b = gtk::ToggleButton::with_label(label);
            b.add_css_class("dc-chip");
            if key == "all" {
                b.set_active(true);
            }
            bar.append(&b);
            chip_btns.push((key, b));
        }

        let export_btn = gtk::Button::with_label("Export Duplicates");
        bar.append(&export_btn);
        top_box.append(&bar);

        let opt_bar = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(10)
            .row_spacing(4)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .build();
        let settings = db.get_settings();
        let case_cb = gtk::CheckButton::with_label("Case-Sensitive");
        case_cb.set_active(settings.case_sensitive);
        let empty_cb = gtk::CheckButton::with_label("Ignore 0-Byte Files");
        empty_cb.set_active(settings.ignore_empty_files);
        let within_cb = gtk::CheckButton::with_label("Same-Drive Copies");
        within_cb.set_active(settings.include_within_drive);

        let count_lbl = gtk::Label::new(Some("0 duplicate groups"));
        count_lbl.add_css_class("dim-label");

        opt_bar.append(&case_cb);
        opt_bar.append(&empty_cb);
        opt_bar.append(&within_cb);
        opt_bar.append(&count_lbl);
        top_box.append(&opt_bar);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);

        let col_view = gtk::ColumnView::new(Some(selection.clone()));
        col_view.set_show_column_separators(true);
        col_view.set_single_click_activate(false);

        // Column 1: Match Kind pill
        let f_kind = gtk::SignalListItemFactory::new();
        f_kind.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            item.set_child(Some(&make_status_pill("exact", None)));
        });
        f_kind.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let pill = item.child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let row = boxed.borrow::<DuplicateGroupData>();
            let k = match row.group.match_kind {
                MatchKind::Exact => "exact",
                MatchKind::Media => "media",
            };
            crate::gui::style::update_status_pill(&pill, k, None);
        });
        let c_kind = gtk::ColumnViewColumn::new(Some("Match"), Some(f_kind));
        c_kind.set_fixed_width(110);
        col_view.append_column(&c_kind);

        // Column 2: Group Title
        let f_title = gtk::SignalListItemFactory::new();
        f_title.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = gtk::Label::new(None);
            lbl.set_xalign(0.0);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            item.set_child(Some(&lbl));
        });
        f_title.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = item.child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let row = boxed.borrow::<DuplicateGroupData>();
            lbl.set_text(&row.group.title);
        });
        let c_title = gtk::ColumnViewColumn::new(Some("Title / Filename"), Some(f_title));
        c_title.set_expand(true);
        col_view.append_column(&c_title);

        // Column 3: Copies
        let f_copies = gtk::SignalListItemFactory::new();
        f_copies.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = gtk::Label::new(None);
            lbl.set_xalign(0.5);
            item.set_child(Some(&lbl));
        });
        f_copies.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = item.child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let row = boxed.borrow::<DuplicateGroupData>();
            lbl.set_text(&format!("{} copies", row.group.files.len()));
        });
        let c_copies = gtk::ColumnViewColumn::new(Some("Copies"), Some(f_copies));
        c_copies.set_fixed_width(90);
        col_view.append_column(&c_copies);

        // Column 4: Reclaimable Size
        let f_reclaim = gtk::SignalListItemFactory::new();
        f_reclaim.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = gtk::Label::new(None);
            lbl.set_xalign(1.0);
            item.set_child(Some(&lbl));
        });
        f_reclaim.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = item.child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let row = boxed.borrow::<DuplicateGroupData>();
            lbl.set_text(&format_size(row.group.reclaimable_bytes()));
        });
        let c_reclaim = gtk::ColumnViewColumn::new(Some("Reclaimable"), Some(f_reclaim));
        c_reclaim.set_fixed_width(115);
        col_view.append_column(&c_reclaim);

        // Column 5: Drives Involved
        let f_drv = gtk::SignalListItemFactory::new();
        f_drv.connect_setup(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = gtk::Label::new(None);
            lbl.set_xalign(0.0);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            item.set_child(Some(&lbl));
        });
        f_drv.connect_bind(|_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = item.child().and_downcast::<gtk::Label>().unwrap();
            let boxed = item.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let row = boxed.borrow::<DuplicateGroupData>();
            lbl.set_text(&row.group.drive_labels().join(", "));
        });
        let c_drv = gtk::ColumnViewColumn::new(Some("Drives"), Some(f_drv));
        c_drv.set_fixed_width(240);
        col_view.append_column(&c_drv);

        let top_scroll = gtk::ScrolledWindow::new();
        top_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        top_scroll.set_propagate_natural_width(false);
        top_scroll.set_vexpand(true);
        top_scroll.set_hexpand(true);
        top_scroll.set_child(Some(&col_view));
        top_box.append(&top_scroll);
        widget.set_start_child(Some(&top_box));

        // Bottom section: ActionRow list of individual copies
        let bottom_scroll = gtk::ScrolledWindow::new();
        bottom_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let bottom_wrap = gtk::Box::new(gtk::Orientation::Vertical, 8);
        bottom_wrap.set_margin_top(10);
        bottom_wrap.set_margin_bottom(14);
        bottom_wrap.set_margin_start(10);
        bottom_wrap.set_margin_end(10);

        let copies_group = adw::PreferencesGroup::builder()
            .title("Copies in Selected Group")
            .description("Select a duplicate group above to inspect files, verify BLAKE3 checksums, or safely quarantine/trash/delete copies.")
            .build();
        bottom_wrap.append(&copies_group);
        bottom_scroll.set_child(Some(&bottom_wrap));
        widget.set_end_child(Some(&bottom_scroll));

        let page = Self {
            widget,
            db,
            get_live_mount,
            on_verify_hash,
            on_cleanup,
            show_toast,
            win_provider,
            search_entry,
            case_cb,
            empty_cb,
            within_cb,
            count_lbl,
            store,
            selection: selection.clone(),
            copies_group,
            mode_filter: Rc::new(RefCell::new("all".to_string())),
            search_text: Rc::new(RefCell::new(String::new())),
            groups_cache: Rc::new(RefCell::new(Vec::new())),
            compact: Rc::new(Cell::new(false)),
        };

        page.wire_events(&selection, &chip_btns, &export_btn);
        page
    }

    pub fn set_compact(&self, compact: bool) {
        if self.compact.get() == compact {
            return;
        }
        self.compact.set(compact);
        let cur = self.selection.selected();
        if cur != gtk::INVALID_LIST_POSITION {
            self.selection.set_selected(gtk::INVALID_LIST_POSITION);
            self.selection.set_selected(cur);
        }
    }

    fn wire_events(
        &self,
        selection: &gtk::SingleSelection,
        chip_btns: &[(&'static str, gtk::ToggleButton)],
        export_btn: &gtk::Button,
    ) {
        // Selection changed -> populate copies_group
        {
            let copies_group = self.copies_group.clone();
            let get_live = Rc::clone(&self.get_live_mount);
            let on_verify = Rc::clone(&self.on_verify_hash);
            let on_clean = Rc::clone(&self.on_cleanup);
            let compact_ref = Rc::clone(&self.compact);
            let active_rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::new(RefCell::new(Vec::new()));

            selection.connect_selected_item_notify(move |sel| {
                for r in active_rows.borrow_mut().drain(..) {
                    copies_group.remove(&r);
                }
                let Some(boxed) = sel
                    .selected_item()
                    .and_downcast::<glib::BoxedAnyObject>()
                else {
                    copies_group.set_title("Copies in Selected Group");
                    return;
                };
                let grp = boxed.borrow::<DuplicateGroupData>().group.clone();
                let is_compact = compact_ref.get();
                copies_group.set_title(&format!(
                    "{} ({} copies · {} reclaimable)",
                    grp.title,
                    grp.files.len(),
                    format_size(grp.reclaimable_bytes())
                ));

                for f in &grp.files {
                    let is_mounted = get_live(f.drive_id).is_some();
                    let q = f.media.quality_summary();
                    let sub = if q.is_empty() {
                        format!(
                            "{} ({}) · {} · {}",
                            f.drive_label,
                            if is_mounted { "Mounted" } else { "Offline" },
                            format_size(f.size_bytes),
                            f.rel_path
                        )
                    } else {
                        format!(
                            "{} ({}) · {} · {q} · {}",
                            f.drive_label,
                            if is_mounted { "Mounted" } else { "Offline" },
                            format_size(f.size_bytes),
                            f.rel_path
                        )
                    };

                    let row = adw::ActionRow::builder()
                        .title(&f.name)
                        .subtitle(&sub)
                        .build();
                    row.set_title_lines(1);
                    row.set_subtitle_lines(2);

                    let verify_btn = if is_compact {
                        let b = gtk::Button::from_icon_name("emblem-ok-symbolic");
                        b.set_tooltip_text(Some("Verify BLAKE3"));
                        b
                    } else {
                        gtk::Button::with_label("BLAKE3")
                    };
                    verify_btn.set_valign(gtk::Align::Center);
                    verify_btn.set_sensitive(is_mounted);
                    {
                        let fc = f.clone();
                        let peers: Vec<MatchEntry> = grp
                            .files
                            .iter()
                            .filter(|o| o.id != f.id)
                            .map(|o| MatchEntry {
                                match_kind: grp.match_kind,
                                file: o.clone(),
                                drive_is_mounted: get_live(o.drive_id).is_some(),
                                drive_mount_point: get_live(o.drive_id)
                                    .map(|p| p.to_string_lossy().to_string())
                                    .unwrap_or_default(),
                            })
                            .collect();
                        let cb = Rc::clone(&on_verify);
                        verify_btn.connect_clicked(move |_| {
                            cb(fc.clone(), peers.clone());
                        });
                    }

                    let quar_btn = if is_compact {
                        let b = gtk::Button::from_icon_name("folder-symbolic");
                        b.set_tooltip_text(Some("Move to Quarantine"));
                        b
                    } else {
                        gtk::Button::with_label("Quarantine")
                    };
                    quar_btn.set_valign(gtk::Align::Center);
                    quar_btn.set_sensitive(is_mounted);
                    {
                        let fc = f.clone();
                        let cb = Rc::clone(&on_clean);
                        quar_btn.connect_clicked(move |_| cb(fc.clone(), "quarantine".into()));
                    }

                    let trash_btn = if is_compact {
                        let b = gtk::Button::from_icon_name("user-trash-symbolic");
                        b.set_tooltip_text(Some("Move to Trash"));
                        b
                    } else {
                        gtk::Button::with_label("Trash")
                    };
                    trash_btn.set_valign(gtk::Align::Center);
                    trash_btn.set_sensitive(is_mounted);
                    {
                        let fc = f.clone();
                        let cb = Rc::clone(&on_clean);
                        trash_btn.connect_clicked(move |_| cb(fc.clone(), "trash".into()));
                    }

                    let del_btn = if is_compact {
                        let b = gtk::Button::from_icon_name("edit-delete-symbolic");
                        b.set_tooltip_text(Some("Delete Permanently"));
                        b
                    } else {
                        gtk::Button::with_label("Delete")
                    };
                    del_btn.add_css_class("destructive-action");
                    del_btn.set_valign(gtk::Align::Center);
                    del_btn.set_sensitive(is_mounted);
                    {
                        let fc = f.clone();
                        let cb = Rc::clone(&on_clean);
                        del_btn.connect_clicked(move |_| cb(fc.clone(), "delete".into()));
                    }

                    row.add_suffix(&verify_btn);
                    row.add_suffix(&quar_btn);
                    row.add_suffix(&trash_btn);
                    row.add_suffix(&del_btn);
                    copies_group.add(&row);
                    active_rows.borrow_mut().push(row);
                }
            });
        }

        // Chips
        let chip_sup = Rc::new(Cell::new(false));
        let all_chips: Vec<(&'static str, gtk::ToggleButton)> = chip_btns.to_vec();
        for (key, btn) in chip_btns {
            let key_s = (*key).to_string();
            let sup = Rc::clone(&chip_sup);
            let mf = Rc::clone(&self.mode_filter);
            let siblings = all_chips.clone();
            let this_h = self.clone_handle();
            btn.connect_toggled(move |b| {
                if sup.get() {
                    return;
                }
                if !b.is_active() {
                    if *mf.borrow() == key_s {
                        sup.set(true);
                        b.set_active(true);
                        sup.set(false);
                    }
                    return;
                }
                sup.set(true);
                for (k2, b2) in &siblings {
                    if *k2 != key_s {
                        b2.set_active(false);
                    }
                }
                sup.set(false);
                *mf.borrow_mut() = key_s.clone();
                this_h.refresh();
            });
        }

        // Checkboxes & search
        {
            let h = self.clone_handle();
            self.case_cb.connect_toggled(move |_| h.refresh());
        }
        {
            let h = self.clone_handle();
            self.empty_cb.connect_toggled(move |_| h.refresh());
        }
        {
            let h = self.clone_handle();
            self.within_cb.connect_toggled(move |_| h.refresh());
        }
        {
            let st = Rc::clone(&self.search_text);
            let h = self.clone_handle();
            self.search_entry.connect_search_changed(move |se| {
                *st.borrow_mut() = se.text().to_lowercase();
                h.refresh();
            });
        }

        // Export Duplicates
        {
            let gc = Rc::clone(&self.groups_cache);
            let win_p = Rc::clone(&self.win_provider);
            let toast = Rc::clone(&self.show_toast);
            export_btn.connect_clicked(move |_| {
                let groups = gc.borrow().clone();
                if groups.is_empty() {
                    toast("No duplicate groups to export.".into());
                    return;
                }
                let dlg = gtk::FileDialog::builder()
                    .title("Export Duplicate Groups (CSV or JSON)")
                    .modal(true)
                    .initial_name("drivecrawl-duplicates.csv")
                    .build();
                let win = win_p();
                let t = Rc::clone(&toast);
                dlg.save(Some(&win), gio::Cancellable::NONE, move |res| {
                    if let Ok(file) = res {
                        if let Some(p) = file.path() {
                            match export_duplicate_groups(&groups, &p) {
                                Ok(out) => t(format!("Exported duplicates to {}", out.display())),
                                Err(e) => t(format!("Export failed: {e}")),
                            }
                        }
                    }
                });
            });
        }
    }

    fn clone_handle(&self) -> DupesRefreshHandle {
        DupesRefreshHandle {
            db: self.db.clone(),
            case_cb: self.case_cb.clone(),
            empty_cb: self.empty_cb.clone(),
            within_cb: self.within_cb.clone(),
            count_lbl: self.count_lbl.clone(),
            store: self.store.clone(),
            mode_filter: Rc::clone(&self.mode_filter),
            search_text: Rc::clone(&self.search_text),
            groups_cache: Rc::clone(&self.groups_cache),
        }
    }

    pub fn select_first_group(&self) {
        if self.store.n_items() > 0 {
            self.selection.set_selected(0);
        }
    }

    pub fn refresh(&self) {
        self.clone_handle().refresh();
    }
}

#[derive(Clone)]
struct DupesRefreshHandle {
    db: CatalogDB,
    case_cb: gtk::CheckButton,
    empty_cb: gtk::CheckButton,
    within_cb: gtk::CheckButton,
    count_lbl: gtk::Label,
    store: gio::ListStore,
    mode_filter: Rc<RefCell<String>>,
    search_text: Rc<RefCell<String>>,
    groups_cache: Rc<RefCell<Vec<DuplicateGroup>>>,
}

impl DupesRefreshHandle {
    fn refresh(&self) {
        let mode = self.mode_filter.borrow().clone();
        let search = self.search_text.borrow().clone();
        let groups = self.db.list_duplicate_groups(
            &mode,
            None,
            self.case_cb.is_active(),
            self.empty_cb.is_active(),
            self.within_cb.is_active(),
            &search,
        );
        let reclaim: u64 = groups.iter().map(|g| g.reclaimable_bytes()).sum();
        self.count_lbl.set_text(&format!(
            "{} groups · {} reclaimable",
            groups.len(),
            format_size(reclaim)
        ));

        self.store.remove_all();
        let items: Vec<glib::BoxedAnyObject> = groups
            .iter()
            .map(|g| glib::BoxedAnyObject::new(DuplicateGroupData { group: g.clone() }))
            .collect();
        if !items.is_empty() {
            self.store.splice(0, 0, &items);
        }
        *self.groups_cache.borrow_mut() = groups;
    }
}
