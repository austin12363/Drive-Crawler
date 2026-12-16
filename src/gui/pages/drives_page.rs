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
    summary_lbl: gtk::Label,
    status_page: adw::StatusPage,
    kpi_row: gtk::Box,
    kpi_drives: gtk::Label,
    kpi_files: gtk::Label,
    kpi_tv_mov: gtk::Label,
    kpi_reclaim: gtk::Label,
    cat_container: gtk::Box,
    mnt_container: gtk::Box,
}

impl DrivesPage {
    pub fn new(db: CatalogDB, callbacks: DrivesCallbacks) -> Self {
        let widget = gtk::ScrolledWindow::new();
        widget.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);

        let clamp = adw::Clamp::builder().maximum_size(1020).build();
        clamp.set_margin_top(20);
        clamp.set_margin_bottom(24);
        clamp.set_margin_start(18);
        clamp.set_margin_end(18);

        let root_box = gtk::Box::new(gtk::Orientation::Vertical, 18);
        clamp.set_child(Some(&root_box));
        widget.set_child(Some(&clamp));

        let summary_lbl = gtk::Label::new(None);
        summary_lbl.set_xalign(0.0);
        summary_lbl.add_css_class("dim-label");
        root_box.append(&summary_lbl);

        // Storage & Media Analytics KPI Cards
        let kpi_row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        kpi_row.set_homogeneous(true);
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
            summary_lbl,
            status_page,
            kpi_row,
            kpi_drives,
            kpi_files,
            kpi_tv_mov,
            kpi_reclaim,
            cat_container,
            mnt_container,
        };
        page.refresh();
        page
    }

    fn make_kpi(parent: &gtk::Box, title: &str, css: &str) -> gtk::Label {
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
        let row = adw::ActionRow::builder()
            .title(&d.label)
            .subtitle(&format!(
                "{} files · {} · {} · Scanned {}",
                d.file_count,
                format_size(d.total_file_bytes),
                if live_mp.is_empty() { "—" } else { live_mp },
                format_iso_timestamp(&d.last_scanned_at)
            ))
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(if is_online {
            "drive-harddisk-symbolic"
        } else {
            "drive-harddisk-ieee1394-symbolic"
        }));
        row.add_suffix(&make_status_pill(
            if is_online { "mounted" } else { "offline" },
            None,
        ));

        let browse_btn = gtk::Button::with_label("Browse");
        browse_btn.add_css_class("suggested-action");
        browse_btn.set_valign(gtk::Align::Center);
        {
            let cb = Rc::clone(&self.callbacks.on_browse);
            let did = d.id;
            browse_btn.connect_clicked(move |_| cb(did));
        }
        row.add_suffix(&browse_btn);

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

        row
    }

    fn build_mounted_row(&self, m: &MountedDrive) -> adw::ActionRow {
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
        row.add_prefix(&gtk::Image::from_icon_name(if m.removable {
            "drive-removable-media-symbolic"
        } else {
            "drive-harddisk-symbolic"
        }));

        if m.total_bytes > 0 {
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

        let chk_btn = gtk::Button::with_label("Check Dupes");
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
