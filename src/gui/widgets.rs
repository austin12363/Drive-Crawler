use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::{gio, glib, pango, prelude::*};

use crate::gui::models::FileRowData;
use crate::gui::style::{gtk_icon_for_file, make_status_pill, update_status_pill};
use crate::models::{format_size, format_timestamp_epoch, FileRecord, MatchEntry};

#[derive(Clone)]
pub struct FileInspectorPanel {
    pub root: gtk::Box,
    icon: gtk::Image,
    title_lbl: gtk::Label,
    mount_pill: gtk::Label,
    meta_lbl: gtk::Label,
    matches_box: gtk::Box,
    verify_btn: gtk::Button,
    quar_btn: gtk::Button,
    trash_btn: gtk::Button,
    del_btn: gtk::Button,
    current_file: Rc<RefCell<Option<FileRecord>>>,
    current_matches: Rc<RefCell<Vec<MatchEntry>>>,
}

impl FileInspectorPanel {
    pub fn new(
        on_verify_hash: Rc<dyn Fn(FileRecord, Vec<MatchEntry>)>,
        on_cleanup: Rc<dyn Fn(FileRecord, String)>,
    ) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root.add_css_class("dc-inspector");

        let header_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        let icon = gtk::Image::from_icon_name("text-x-generic-symbolic");
        icon.set_pixel_size(20);
        header_box.append(&icon);

        let title_lbl = gtk::Label::new(Some(
            "Select a file row to inspect details and cross-drive matches.",
        ));
        title_lbl.set_xalign(0.0);
        title_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_lbl.add_css_class("heading");
        title_lbl.set_hexpand(true);
        header_box.append(&title_lbl);

        let mount_pill = make_status_pill("offline", Some("Offline"));
        mount_pill.set_visible(false);
        header_box.append(&mount_pill);
        root.append(&header_box);

        let meta_lbl = gtk::Label::new(None);
        meta_lbl.set_xalign(0.0);
        meta_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
        meta_lbl.add_css_class("dim-label");
        meta_lbl.set_visible(false);
        root.append(&meta_lbl);

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_max_content_height(110);
        scroll.set_propagate_natural_height(true);
        let matches_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
        scroll.set_child(Some(&matches_box));
        root.append(&scroll);

        let btn_row = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .build();
        let verify_btn = gtk::Button::with_label("Verify BLAKE3");
        let quar_btn = gtk::Button::with_label("Quarantine");
        let trash_btn = gtk::Button::with_label("Move to Trash");
        let del_btn = gtk::Button::with_label("Delete");
        del_btn.add_css_class("destructive-action");

        for b in [&verify_btn, &quar_btn, &trash_btn, &del_btn] {
            b.set_sensitive(false);
            btn_row.append(b);
        }
        root.append(&btn_row);

        let current_file: Rc<RefCell<Option<FileRecord>>> = Rc::new(RefCell::new(None));
        let current_matches: Rc<RefCell<Vec<MatchEntry>>> = Rc::new(RefCell::new(Vec::new()));

        {
            let cf = Rc::clone(&current_file);
            let cm = Rc::clone(&current_matches);
            verify_btn.connect_clicked(move |_| {
                if let Some(ref f) = *cf.borrow() {
                    on_verify_hash(f.clone(), cm.borrow().clone());
                }
            });
        }
        for (btn, mode) in [
            (&quar_btn, "quarantine"),
            (&trash_btn, "trash"),
            (&del_btn, "delete"),
        ] {
            let cf = Rc::clone(&current_file);
            let cb = Rc::clone(&on_cleanup);
            let m = mode.to_string();
            btn.connect_clicked(move |_| {
                if let Some(ref f) = *cf.borrow() {
                    cb(f.clone(), m.clone());
                }
            });
        }

        Self {
            root,
            icon,
            title_lbl,
            mount_pill,
            meta_lbl,
            matches_box,
            verify_btn,
            quar_btn,
            trash_btn,
            del_btn,
            current_file,
            current_matches,
        }
    }

    pub fn clear_selection(&self) {
        *self.current_file.borrow_mut() = None;
        self.current_matches.borrow_mut().clear();
        self.icon.set_icon_name(Some("text-x-generic-symbolic"));
        self.title_lbl
            .set_text("Select a file row to inspect details and cross-drive matches.");
        self.mount_pill.set_visible(false);
        self.meta_lbl.set_visible(false);
        while let Some(ch) = self.matches_box.first_child() {
            self.matches_box.remove(&ch);
        }
        for b in [
            &self.verify_btn,
            &self.quar_btn,
            &self.trash_btn,
            &self.del_btn,
        ] {
            b.set_sensitive(false);
        }
    }

    pub fn show_file(&self, file: &FileRecord, matches: &[MatchEntry], is_mounted: bool) {
        *self.current_file.borrow_mut() = Some(file.clone());
        *self.current_matches.borrow_mut() = matches.to_vec();

        self.icon.set_icon_name(Some(gtk_icon_for_file(
            &file.category,
            &file.media.media_type,
            false,
        )));

        let mut title = format!("{} ({})", file.name, format_size(file.size_bytes));
        let ep = file.media.episode_code();
        if !ep.is_empty() {
            title.push_str(&format!(" · {ep}"));
        }
        let qual = file.media.quality_summary();
        if !qual.is_empty() {
            title.push_str(&format!(" · {qual}"));
        }
        self.title_lbl.set_text(&title);

        self.mount_pill.set_visible(true);
        update_status_pill(
            &self.mount_pill,
            if is_mounted { "mounted" } else { "offline" },
            None,
        );

        let hash_txt = file
            .content_hash
            .as_ref()
            .map(|h| format!("  ·  BLAKE3: {}…", &h[..h.len().min(14)]))
            .unwrap_or_default();
        self.meta_lbl.set_text(&format!(
            "Drive: {}  ·  Path: {}  ·  Modified: {}{}",
            file.drive_label,
            file.rel_path,
            format_timestamp_epoch(file.mtime),
            hash_txt
        ));
        self.meta_lbl.set_visible(true);

        while let Some(ch) = self.matches_box.first_child() {
            self.matches_box.remove(&ch);
        }
        if matches.is_empty() {
            let ok = gtk::Label::new(Some(
                "No duplicate copies found on other cataloged drives.",
            ));
            ok.set_xalign(0.0);
            ok.add_css_class("dim-label");
            self.matches_box.append(&ok);
        } else {
            for m in matches.iter().take(15) {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                let pill_key = match m.match_kind {
                    crate::models::MatchKind::Exact => "exact",
                    crate::models::MatchKind::Media => "media",
                };
                row.append(&make_status_pill(pill_key, None));
                let st = if m.drive_is_mounted {
                    "Mounted"
                } else {
                    "Offline"
                };
                let mq = m.file.media.quality_summary();
                let q_str = if mq.is_empty() {
                    String::new()
                } else {
                    format!(" · {mq}")
                };
                let txt = gtk::Label::new(Some(&format!(
                    "{} ({st}) · {}{} → {}",
                    m.file.drive_label,
                    format_size(m.file.size_bytes),
                    q_str,
                    m.file.rel_path
                )));
                txt.set_xalign(0.0);
                txt.set_ellipsize(pango::EllipsizeMode::Middle);
                txt.set_hexpand(true);
                row.append(&txt);
                self.matches_box.append(&row);
            }
        }

        for b in [
            &self.verify_btn,
            &self.quar_btn,
            &self.trash_btn,
            &self.del_btn,
        ] {
            b.set_sensitive(is_mounted);
        }
    }
}

pub fn build_file_column_view(
    on_select: Rc<dyn Fn(Option<FileRowData>)>,
) -> (gtk::ColumnView, gio::ListStore, gtk::SingleSelection) {
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection = gtk::SingleSelection::new(Some(store.clone()));
    selection.set_autoselect(false);
    selection.set_can_unselect(true);

    selection.connect_selected_item_notify(move |sel| {
        let data = sel
            .selected_item()
            .and_downcast::<glib::BoxedAnyObject>()
            .map(|b| b.borrow::<FileRowData>().clone());
        on_select(data);
    });

    let cv = gtk::ColumnView::new(Some(selection.clone()));
    cv.set_show_column_separators(false);
    cv.set_show_row_separators(true);

    // 1. Status pill
    let f_status = gtk::SignalListItemFactory::new();
    f_status.connect_setup(|_, li| {
        let item = li.downcast_ref::<gtk::ListItem>().unwrap();
        item.set_child(Some(&make_status_pill("unique", None)));
    });
    f_status.connect_bind(|_, li| {
        let list_item = li.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(obj) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let row = obj.borrow::<FileRowData>();
        if let Some(pill) = list_item.child().and_downcast::<gtk::Label>() {
            update_status_pill(&pill, row.status.as_str(), None);
        }
    });
    let c_status = gtk::ColumnViewColumn::new(Some("Status"), Some(f_status));
    c_status.set_fixed_width(110);
    cv.append_column(&c_status);

    // 2. File Name with native symbolic icon
    let f_name = gtk::SignalListItemFactory::new();
    f_name.connect_setup(|_, li| {
        let list_item = li.downcast_ref::<gtk::ListItem>().unwrap();
        let bx = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bx.append(&gtk::Image::from_icon_name("text-x-generic-symbolic"));
        let lbl = gtk::Label::new(None);
        lbl.set_xalign(0.0);
        lbl.set_ellipsize(pango::EllipsizeMode::Middle);
        lbl.set_hexpand(true);
        bx.append(&lbl);
        list_item.set_child(Some(&bx));
    });
    f_name.connect_bind(|_, li| {
        let list_item = li.downcast_ref::<gtk::ListItem>().unwrap();
        let Some(obj) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
            return;
        };
        let row = obj.borrow::<FileRowData>();
        if let Some(bx) = list_item.child().and_downcast::<gtk::Box>() {
            if let Some(img) = bx.first_child().and_downcast::<gtk::Image>() {
                img.set_icon_name(Some(gtk_icon_for_file(
                    &row.file.category,
                    &row.file.media.media_type,
                    false,
                )));
                if let Some(lbl) = img.next_sibling().and_downcast::<gtk::Label>() {
                    lbl.set_text(&row.file.name);
                }
            }
        }
    });
    let c_name = gtk::ColumnViewColumn::new(Some("File Name"), Some(f_name));
    c_name.set_expand(true);
    c_name.set_resizable(true);
    cv.append_column(&c_name);

    fn add_text_col<F>(
        cv: &gtk::ColumnView,
        title: &str,
        width: Option<i32>,
        expand: bool,
        xalign: f32,
        getter: F,
    ) where
        F: Fn(&FileRowData) -> String + 'static,
    {
        let fac = gtk::SignalListItemFactory::new();
        fac.connect_setup(move |_, li| {
            let list_item = li.downcast_ref::<gtk::ListItem>().unwrap();
            let lbl = gtk::Label::new(None);
            lbl.set_xalign(xalign);
            lbl.set_ellipsize(pango::EllipsizeMode::End);
            list_item.set_child(Some(&lbl));
        });
        fac.connect_bind(move |_, li| {
            let list_item = li.downcast_ref::<gtk::ListItem>().unwrap();
            let Some(obj) = list_item.item().and_downcast::<glib::BoxedAnyObject>() else {
                return;
            };
            let row = obj.borrow::<FileRowData>();
            if let Some(lbl) = list_item.child().and_downcast::<gtk::Label>() {
                lbl.set_text(&getter(&row));
            }
        });
        let col = gtk::ColumnViewColumn::new(Some(title), Some(fac));
        if let Some(w) = width {
            col.set_fixed_width(w);
        }
        col.set_expand(expand);
        col.set_resizable(true);
        cv.append_column(&col);
    }

    add_text_col(&cv, "Media", Some(110), false, 0.0, |r| {
        let ep = r.file.media.episode_code();
        if !ep.is_empty() {
            ep
        } else if r.file.category != "other" {
            r.file.category.clone()
        } else {
            "—".to_string()
        }
    });
    add_text_col(&cv, "Quality", Some(140), false, 0.0, |r| {
        let q = r.file.media.quality_summary();
        if q.is_empty() { "—".to_string() } else { q }
    });
    add_text_col(&cv, "Size", Some(95), false, 1.0, |r| {
        format_size(r.file.size_bytes)
    });
    add_text_col(&cv, "Folder", None, true, 0.0, |r| {
        if r.file.parent_dir.is_empty() {
            "/".to_string()
        } else {
            r.file.parent_dir.clone()
        }
    });
    add_text_col(&cv, "Other Drives", Some(170), false, 0.0, |r| {
        if r.matched_drives.is_empty() {
            "—".to_string()
        } else {
            r.matched_drives.join(", ")
        }
    });

    (cv, store, selection)
}
