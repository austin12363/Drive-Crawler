use std::cell::Cell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;

use crate::db::CatalogDB;
use crate::drives::list_mounted_drives;
use crate::gui::style::make_status_pill;
use crate::models::{format_iso_timestamp, format_size, DriveRecord, MountedDrive};

#[derive(Clone)]
pub struct DrivesCallbacks {
    pub on_scan: Rc<dyn Fn(String, String)>,
    pub on_check: Rc<dyn Fn(String, String)>,
    pub on_browse: Rc<dyn Fn(i64)>,
    pub on_export: Rc<dyn Fn(DriveRecord)>,
    pub on_forget: Rc<dyn Fn(DriveRecord)>,
}

pub struct DrivesPage {
    pub widget: gtk::ScrolledWindow,
    db: CatalogDB,
    callbacks: DrivesCallbacks,
    clamp: adw::Clamp,
    summary_lbl: gtk::Label,
    status_page: adw::StatusPage,
    kpi_row: gtk::FlowBox,
    kpi_drives: gtk::Label,
    kpi_files: gtk::Label,
    kpi_tv_mov: gtk::Label,
    kpi_reclaim: gtk::Label,
    cat_container: gtk::Box,
    mnt_container: gtk::Box,
    compact: Rc<Cell<bool>>,
}

impl DrivesPage {
    pub fn new(db: CatalogDB, callbacks: DrivesCallbacks) -> Self {
        let widget = gtk::ScrolledWindow::new();
        widget.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);

        let clamp = adw::Clamp::builder().maximum_size(1020).build();
        clamp.set_margin_top(16);
        clamp.set_margin_bottom(24);
        clamp.set_margin_start(12);
        clamp.set_margin_end(12);

        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 16);
        clamp.set_child(Some(&root_box));
        widget.set_child(Some(&clamp));

        let summary_lbl = gtk::Label::new(None);
        summary_lbl.set_xalign(0.0);
        summary_lbl.set_wrap(true);
        summary_lbl.add_css_class("dim-label");
        root_box.append(&summary_lbl);

        // Adaptive Storage & Media Analytics KPI Cards (4 across desktop, 2x2 mobile)
        let kpi_row = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(2)
            .max_children_per_line(4)
            .column_spacing(10)
            .row_spacing(10)
            .build();
        let kpi_drives = Self::make_kpi(&kpi_row, "CATALOGED DRIVES", "dc-kpi-accent");
        let kpi_files = Self::make_kpi(&kpi_row, "INDEXED STORAGE", "dc-kpi-unique");
        let kpi_tv_mov = Self::make_kpi(&kpi_row, "TV / MOVIES", "dc-kpi-media");
        let kpi_reclaim = Self::make_kpi(&kpi_row, "RECLAIMABLE DUPES", "dc-kpi-exact");
        root_box.append(&kpi_row);

        let status_page = adw::StatusPage::builder()
            .icon_name("drive-harddisk-symbolic")
            .title("Welcome to DriveCrawl")
            .description(
                "Scan your first hard drive below to build a persistent offline catalog.\n\
                 Plug in another drive later to detect duplicate TV shows, movies, and files.",
            )
            .build();
        let cta = gtk::Button::with_label("Scan Your First Drive");
        cta.add_css_class("suggested-action");
        cta.add_css_class("pill");
        cta.set_halign(gtk::Align::Center);
        {
            let on_scan = Rc::clone(&callbacks.on_scan);
            cta.connect_clicked(move |_| on_scan(String::new(), String::new()));
        }
        status_page.set_child(Some(&cta));
        root_box.append(&status_page);

        let cat_container = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root_box.append(&cat_container);

        let mnt_container = gtk::Box::new(gtk::Orientation::Vertical, 8);
        root_box.append(&mnt_container);

        let page = Self {
            widget,
            db,
            callbacks,
            clamp,
            summary_lbl,
            status_page,
            kpi_row,
            kpi_drives,
            kpi_files,
            kpi_tv_mov,
            kpi_reclaim,
            cat_container,
            mnt_container,
            compact: Rc::new(Cell::new(false)),
        };
        page.refresh();
        page
    }

    pub fn set_compact(&self, compact: bool) {
        if self.compact.get() == compact {
            return;
        }
        self.compact.set(compact);
        self.kpi_row
            .set_max_children_per_line(if compact { 2 } else { 4 });
        let m = if compact { 8 } else { 18 };
        self.clamp.set_margin_start(m);
        self.clamp.set_margin_end(m);
        self.refresh();
    }

    fn make_kpi(parent: &gtk::FlowBox, title: &str, css: &str) -> gtk::Label {
        let card = gtk::Box::new(gtk::Orientation::Vertical, 4);
        card.add_css_class("dc-kpi-card");
        let t = gtk::Label::new(Some(title));
        t.set_xalign(0.0);
        t.add_css_class("dc-kpi-title");
        let v = gtk::Label::new(Some("0"));
        v.set_xalign(0.0);
        v.add_css_class("dc-kpi-value");
        v.add_css_class(css);
        card.append(&t);
        card.append(&v);
        parent.append(&card);
        v
    }

    pub fn refresh(&self) {
        let cataloged = self.db.list_drives();
        let mounted = list_mounted_drives();
        let stats = self.db.get_storage_stats();

        self.status_page.set_visible(cataloged.is_empty());
        self.kpi_row.set_visible(!cataloged.is_empty());

        self.kpi_drives.set_text(&stats.drive_count.to_string());
        self.kpi_files.set_text(&format_size(stats.total_bytes));
        self.kpi_tv_mov
            .set_text(&format!("{} / {}", stats.tv_episodes, stats.movies));
        self.kpi_reclaim
            .set_text(&format_size(stats.reclaimable_bytes));

        self.summary_lbl.set_text(&format!(
            "{} cataloged drive(s)  ·  {} indexed files  ·  {} duplicate group(s)",
            cataloged.len(),
            stats.total_files,
            stats.duplicate_groups
        ));

        while let Some(ch) = self.cat_container.first_child() {
            self.cat_container.remove(&ch);
        }
        while let Some(ch) = self.mnt_container.first_child() {
            self.mnt_container.remove(&ch);
        }

        let mut known_uuids = std::collections::HashSet::new();
        let mut known_mps = std::collections::HashSet::new();

        if !cataloged.is_empty() {
            let group = adw::PreferencesGroup::builder()
                .title("Cataloged Drives")
                .description("Indexed drives remain searchable and checkable even when unplugged.")
                .build();

            for d in &cataloged {
                let live = mounted.iter().find(|m| {
                    (!d.uuid.is_empty() && m.uuid == d.uuid) || m.mount_point == d.mount_point
                });
                let is_online = live.is_some();
                if let Some(m) = live {
                    known_mps.insert(m.mount_point.clone());
                    if !m.uuid.is_empty() {
                        known_uuids.insert(m.uuid.clone());
                    }
                }
                let live_mp = live
                    .map(|m| m.mount_point.clone())
                    .unwrap_or_else(|| d.mount_point.clone());
                group.add(&self.build_cataloged_row(d, &live_mp, is_online));
            }
            self.cat_container.append(&group);
        }

        let uncataloged: Vec<&MountedDrive> = mounted
            .iter()
            .filter(|m| {
                (m.uuid.is_empty() || !known_uuids.contains(&m.uuid))
                    && !known_mps.contains(&m.mount_point)
            })
            .collect();
        if !uncataloged.is_empty() {
            let group = adw::PreferencesGroup::builder()
                .title("Detected Mounted Drives")
                .description("Volumes currently mounted on this system not yet in your catalog.")
                .build();
            for m in uncataloged {
                group.add(&self.build_mounted_row(m));
            }
            self.mnt_container.append(&group);
        }
    }

    fn build_cataloged_row(&self, d: &DriveRecord, live_mp: &str, is_online: bool) -> adw::ActionRow {
        let is_compact = self.compact.get();
        let status_prefix = if is_compact {
            if is_online {
                "Online · "
            } else {
                "Offline · "
            }
        } else {
            ""
        };
        let row = adw::ActionRow::builder()
            .title(&d.label)
            .subtitle(&format!(
                "{status_prefix}{} files · {} · {} · Scanned {}",
                d.file_count,
                format_size(d.total_file_bytes),
                if live_mp.is_empty() { "—" } else { live_mp },
                format_iso_timestamp(&d.last_scanned_at)
            ))
            .build();
        row.set_title_lines(1);
        row.set_subtitle_lines(2);
        row.add_prefix(&gtk::Image::from_icon_name(if is_online {
            "drive-harddisk-symbolic"
        } else {
            "drive-harddisk-ieee1394-symbolic"
        }));
        if !is_compact {
            row.add_suffix(&make_status_pill(
                if is_online { "mounted" } else { "offline" },
                None,
            ));
        }

        let browse_btn = gtk::Button::with_label("Browse");
        browse_btn.add_css_class("suggested-action");
        browse_btn.set_valign(gtk::Align::Center);
        {
            let cb = Rc::clone(&self.callbacks.on_browse);
            let did = d.id;
            browse_btn.connect_clicked(move |_| cb(did));
        }
        row.add_suffix(&browse_btn);

        if is_compact {
            let pop_box = gtk::Box::new(gtk::Orientation::Vertical, 4);
            pop_box.set_margin_top(6);
            pop_box.set_margin_bottom(6);
            pop_box.set_margin_start(6);
            pop_box.set_margin_end(6);

            let menu_btn = gtk::MenuButton::builder()
                .icon_name("view-more-symbolic")
                .tooltip_text("More Drive Actions")
                .valign(gtk::Align::Center)
                .build();
            let popover = gtk::Popover::new();

            let rescan_b = gtk::Button::with_label("Re-scan Drive");
            rescan_b.add_css_class("flat");
            rescan_b.set_sensitive(is_online);
            {
                let cb = Rc::clone(&self.callbacks.on_scan);
                let mp = live_mp.to_string();
                let lbl = d.label.clone();
                let p = popover.clone();
                rescan_b.connect_clicked(move |_| {
                    p.popdown();
                    cb(mp.clone(), lbl.clone());
                });
            }
            pop_box.append(&rescan_b);

            let chk_b = gtk::Button::with_label("Check vs Drives");
            chk_b.add_css_class("flat");
            chk_b.set_sensitive(is_online);
            {
                let cb = Rc::clone(&self.callbacks.on_check);
                let mp = live_mp.to_string();
                let lbl = d.label.clone();
                let p = popover.clone();
                chk_b.connect_clicked(move |_| {
                    p.popdown();
                    cb(mp.clone(), lbl.clone());
                });
            }
            pop_box.append(&chk_b);

            let exp_b = gtk::Button::with_label("Export Catalog");
            exp_b.add_css_class("flat");
            {
                let cb = Rc::clone(&self.callbacks.on_export);
                let drv = d.clone();
                let p = popover.clone();
                exp_b.connect_clicked(move |_| {
                    p.popdown();
                    cb(drv.clone());
                });
            }
            pop_box.append(&exp_b);

            let del_b = gtk::Button::with_label("Forget from Catalog");
            del_b.add_css_class("flat");
            del_b.add_css_class("destructive-action");
            {
                let cb = Rc::clone(&self.callbacks.on_forget);
                let drv = d.clone();
                let p = popover.clone();
                del_b.connect_clicked(move |_| {
                    p.popdown();
                    cb(drv.clone());
                });
            }
            pop_box.append(&del_b);

            popover.set_child(Some(&pop_box));
            menu_btn.set_popover(Some(&popover));
            row.add_suffix(&menu_btn);
        } else {
            let rescan_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
            rescan_btn.set_tooltip_text(Some("Re-scan Drive"));
            rescan_btn.set_valign(gtk::Align::Center);
            rescan_btn.set_sensitive(is_online);
            {
                let cb = Rc::clone(&self.callbacks.on_scan);
                let mp = live_mp.to_string();
                let lbl = d.label.clone();
                rescan_btn.connect_clicked(move |_| cb(mp.clone(), lbl.clone()));
            }
            row.add_suffix(&rescan_btn);

            let chk_btn = gtk::Button::from_icon_name("edit-find-symbolic");
            chk_btn.set_tooltip_text(Some("Check vs Other Drives"));
            chk_btn.set_valign(gtk::Align::Center);
            chk_btn.set_sensitive(is_online);
            {
                let cb = Rc::clone(&self.callbacks.on_check);
                let mp = live_mp.to_string();
                let lbl = d.label.clone();
                chk_btn.connect_clicked(move |_| cb(mp.clone(), lbl.clone()));
            }
            row.add_suffix(&chk_btn);

            let exp_btn = gtk::Button::from_icon_name("document-save-as-symbolic");
            exp_btn.set_tooltip_text(Some("Export Catalog"));
            exp_btn.set_valign(gtk::Align::Center);
            {
                let cb = Rc::clone(&self.callbacks.on_export);
                let drv = d.clone();
                exp_btn.connect_clicked(move |_| cb(drv.clone()));
            }
            row.add_suffix(&exp_btn);

            let forget_btn = gtk::Button::from_icon_name("user-trash-symbolic");
            forget_btn.set_tooltip_text(Some("Forget from Catalog"));
            forget_btn.add_css_class("destructive-action");
            forget_btn.set_valign(gtk::Align::Center);
            {
                let cb = Rc::clone(&self.callbacks.on_forget);
                let drv = d.clone();
                forget_btn.connect_clicked(move |_| cb(drv.clone()));
            }
            row.add_suffix(&forget_btn);
        }

        row
    }

    fn build_mounted_row(&self, m: &MountedDrive) -> adw::ActionRow {
        let is_compact = self.compact.get();
        let row = adw::ActionRow::builder()
            .title(&m.display_name())
            .subtitle(&format!(
                "{} · {} · Capacity {} · Free {}",
                m.mount_point,
                if m.fs_type.is_empty() { "volume" } else { &m.fs_type },
                format_size(m.total_bytes),
                format_size(m.free_bytes)
            ))
            .build();
        row.set_title_lines(1);
        row.set_subtitle_lines(2);
        row.add_prefix(&gtk::Image::from_icon_name(if m.removable {
            "drive-removable-media-symbolic"
        } else {
            "drive-harddisk-symbolic"
        }));

        if !is_compact && m.total_bytes > 0 {
            let used = ((m.total_bytes.saturating_sub(m.free_bytes)) as f64 / m.total_bytes as f64)
                .clamp(0.0, 1.0);
            let lvl = gtk::LevelBar::for_interval(0.0, 1.0);
            lvl.set_value(used);
            lvl.set_size_request(90, -1);
            lvl.set_valign(gtk::Align::Center);
            row.add_suffix(&lvl);
        }

        let scan_btn = gtk::Button::with_label("Scan");
        scan_btn.add_css_class("suggested-action");
        scan_btn.set_valign(gtk::Align::Center);
        {
            let cb = Rc::clone(&self.callbacks.on_scan);
            let mp = m.mount_point.clone();
            let lbl = m.display_name();
            scan_btn.connect_clicked(move |_| cb(mp.clone(), lbl.clone()));
        }
        row.add_suffix(&scan_btn);

        let chk_btn = gtk::Button::with_label(if is_compact { "Check" } else { "Check Dupes" });
        chk_btn.set_valign(gtk::Align::Center);
        {
            let cb = Rc::clone(&self.callbacks.on_check);
            let mp = m.mount_point.clone();
            let lbl = m.display_name();
            chk_btn.connect_clicked(move |_| cb(mp.clone(), lbl.clone()));
        }
        row.add_suffix(&chk_btn);

        row
    }
}
