use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::prelude::*;
use libadwaita as adw;
use adw::prelude::*;

use crate::db::CatalogDB;
use crate::gui::style::make_status_pill;
use crate::models::{format_size, MovieSummary, SeriesSummary};

pub struct LibraryPage {
    pub widget: gtk::Box,
    db: CatalogDB,
    mode_tv: gtk::ToggleButton,
    mode_movies: gtk::ToggleButton,
    missing_only_cb: gtk::CheckButton,
    sidebar_toggle: gtk::ToggleButton,
    search_entry: gtk::SearchEntry,
    summary_lbl: gtk::Label,
    tv_split: adw::OverlaySplitView,
    tv_list: gtk::ListBox,
    tv_detail_box: gtk::Box,
    movies_scroll: gtk::ScrolledWindow,
    movies_box: gtk::Box,
    series_cache: Rc<RefCell<Vec<SeriesSummary>>>,
    movies_cache: Rc<RefCell<Vec<MovieSummary>>>,
}

impl LibraryPage {
    pub fn new(db: CatalogDB) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 8);
        widget.set_margin_top(10);
        widget.set_margin_bottom(10);
        widget.set_margin_start(10);
        widget.set_margin_end(10);

        let top_controls = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .build();

        let sidebar_toggle = gtk::ToggleButton::new();
        sidebar_toggle.set_icon_name("sidebar-show-symbolic");
        sidebar_toggle.set_tooltip_text(Some("Toggle TV Series Sidebar"));
        sidebar_toggle.set_visible(false);
        top_controls.append(&sidebar_toggle);

        let mode_tv = gtk::ToggleButton::with_label("TV Series");
        mode_tv.add_css_class("dc-chip");
        mode_tv.set_active(true);

        let mode_movies = gtk::ToggleButton::with_label("Movies");
        mode_movies.add_css_class("dc-chip");

        let missing_only_cb = gtk::CheckButton::with_label("Missing Only");
        top_controls.append(&mode_tv);
        top_controls.append(&mode_movies);
        top_controls.append(&missing_only_cb);
        widget.append(&top_controls);

        let search_entry = gtk::SearchEntry::new();
        search_entry.set_placeholder_text(Some("Filter TV show or movie title…"));
        search_entry.set_hexpand(true);
        widget.append(&search_entry);

        let summary_lbl = gtk::Label::new(None);
        summary_lbl.set_xalign(0.0);
        summary_lbl.set_wrap(true);
        summary_lbl.add_css_class("dim-label");
        widget.append(&summary_lbl);

        // Adaptive TV Split View
        let tv_split = adw::OverlaySplitView::builder()
            .min_sidebar_width(220.0)
            .max_sidebar_width(300.0)
            .sidebar_width_fraction(0.32)
            .build();
        tv_split.set_vexpand(true);
        tv_split
            .bind_property("show-sidebar", &sidebar_toggle, "active")
            .bidirectional()
            .sync_create()
            .build();

        let left_scroll = gtk::ScrolledWindow::new();
        left_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let tv_list = gtk::ListBox::new();
        tv_list.add_css_class("boxed-list");
        tv_list.set_selection_mode(gtk::SelectionMode::Single);
        left_scroll.set_child(Some(&tv_list));
        tv_split.set_sidebar(Some(&left_scroll));

        let right_scroll = gtk::ScrolledWindow::new();
        right_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        let tv_detail_box = gtk::Box::new(gtk::Orientation::Vertical, 14);
        tv_detail_box.set_margin_top(6);
        tv_detail_box.set_margin_start(8);
        tv_detail_box.set_margin_end(6);
        right_scroll.set_child(Some(&tv_detail_box));
        tv_split.set_content(Some(&right_scroll));
        widget.append(&tv_split);

        // Movies Scrolled List
        let movies_scroll = gtk::ScrolledWindow::new();
        movies_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        movies_scroll.set_vexpand(true);
        movies_scroll.set_visible(false);
        let movies_box = gtk::Box::new(gtk::Orientation::Vertical, 10);
        movies_scroll.set_child(Some(&movies_box));
        widget.append(&movies_scroll);

        let series_cache = Rc::new(RefCell::new(Vec::new()));
        let movies_cache = Rc::new(RefCell::new(Vec::new()));

        let page = Self {
            widget,
            db,
            mode_tv,
            mode_movies,
            missing_only_cb,
            sidebar_toggle,
            search_entry,
            summary_lbl,
            tv_split,
            tv_list,
            tv_detail_box,
            movies_scroll,
            movies_box,
            series_cache,
            movies_cache,
        };

        page.connect_signals();
        page.refresh();
        page
    }

    pub fn set_compact(&self, compact: bool) {
        self.tv_split.set_collapsed(compact);
        self.sidebar_toggle
            .set_visible(compact && self.mode_tv.is_active());
    }

    pub fn focus_search(&self) {
        self.search_entry.grab_focus();
    }

    pub fn select_first_series(&self) {
        if let Some(row) = self.tv_list.row_at_index(0) {
            self.tv_list.select_row(Some(&row));
        }
    }

    fn connect_signals(&self) {
        let mode_tv_c = self.mode_tv.clone();
        let mode_movies_c = self.mode_movies.clone();
        let missing_cb_c = self.missing_only_cb.clone();
        let tv_split_c = self.tv_split.clone();
        let stog_c = self.sidebar_toggle.clone();
        let mov_scroll_c = self.movies_scroll.clone();

        {
            let _mtv = mode_tv_c.clone();
            let mmov = mode_movies_c.clone();
            let mcb = missing_cb_c.clone();
            let tvp = tv_split_c.clone();
            let stog = stog_c.clone();
            let msc = mov_scroll_c.clone();
            let db = self.db.clone();
            let sc = Rc::clone(&self.series_cache);
            let mc = Rc::clone(&self.movies_cache);
            let tl = self.tv_list.clone();
            let td = self.tv_detail_box.clone();
            let mb = self.movies_box.clone();
            let sl = self.summary_lbl.clone();
            let se = self.search_entry.clone();

            mode_tv_c.connect_toggled(move |b| {
                if !b.is_active() {
                    if !mmov.is_active() {
                        b.set_active(true);
                    }
                    return;
                }
                mmov.set_active(false);
                mcb.set_visible(true);
                tvp.set_visible(true);
                stog.set_visible(tvp.is_collapsed());
                msc.set_visible(false);
                Self::render_current(
                    &db, true, mcb.is_active(), &se.text(), &sc, &mc, &tl, &td, &mb, &sl,
                );
            });
        }

        {
            let mtv = self.mode_tv.clone();
            let mmov = self.mode_movies.clone();
            let mcb = self.missing_only_cb.clone();
            let tvp = self.tv_split.clone();
            let stog = self.sidebar_toggle.clone();
            let msc = self.movies_scroll.clone();
            let db = self.db.clone();
            let sc = Rc::clone(&self.series_cache);
            let mc = Rc::clone(&self.movies_cache);
            let tl = self.tv_list.clone();
            let td = self.tv_detail_box.clone();
            let mb = self.movies_box.clone();
            let sl = self.summary_lbl.clone();
            let se = self.search_entry.clone();

            mmov.connect_toggled(move |b| {
                if !b.is_active() {
                    if !mtv.is_active() {
                        b.set_active(true);
                    }
                    return;
                }
                mtv.set_active(false);
                mcb.set_visible(false);
                tvp.set_visible(false);
                stog.set_visible(false);
                msc.set_visible(true);
                Self::render_current(
                    &db, false, mcb.is_active(), &se.text(), &sc, &mc, &tl, &td, &mb, &sl,
                );
            });
        }

        {
            let mtv = self.mode_tv.clone();
            let mcb = self.missing_only_cb.clone();
            let db = self.db.clone();
            let sc = Rc::clone(&self.series_cache);
            let mc = Rc::clone(&self.movies_cache);
            let tl = self.tv_list.clone();
            let td = self.tv_detail_box.clone();
            let mb = self.movies_box.clone();
            let sl = self.summary_lbl.clone();
            let se = self.search_entry.clone();
            self.missing_only_cb.connect_toggled(move |_| {
                Self::render_current(
                    &db,
                    mtv.is_active(),
                    mcb.is_active(),
                    &se.text(),
                    &sc,
                    &mc,
                    &tl,
                    &td,
                    &mb,
                    &sl,
                );
            });
        }

        {
            let mtv = self.mode_tv.clone();
            let mcb = self.missing_only_cb.clone();
            let db = self.db.clone();
            let sc = Rc::clone(&self.series_cache);
            let mc = Rc::clone(&self.movies_cache);
            let tl = self.tv_list.clone();
            let td = self.tv_detail_box.clone();
            let mb = self.movies_box.clone();
            let sl = self.summary_lbl.clone();
            self.search_entry.connect_search_changed(move |se| {
                Self::render_current(
                    &db,
                    mtv.is_active(),
                    mcb.is_active(),
                    &se.text(),
                    &sc,
                    &mc,
                    &tl,
                    &td,
                    &mb,
                    &sl,
                );
            });
        }

        {
            let sc = Rc::clone(&self.series_cache);
            let td = self.tv_detail_box.clone();
            let tvp = self.tv_split.clone();
            self.tv_list.connect_row_selected(move |_, row| {
                if let Some(r) = row {
                    let idx = r.index() as usize;
                    if let Some(series) = sc.borrow().get(idx) {
                        Self::render_series_detail(series, &td);
                    }
                    if tvp.is_collapsed() {
                        tvp.set_show_sidebar(false);
                    }
                }
            });
        }
    }

    pub fn refresh(&self) {
        Self::render_current(
            &self.db,
            self.mode_tv.is_active(),
            self.missing_only_cb.is_active(),
            &self.search_entry.text(),
            &self.series_cache,
            &self.movies_cache,
            &self.tv_list,
            &self.tv_detail_box,
            &self.movies_box,
            &self.summary_lbl,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn render_current(
        db: &CatalogDB,
        is_tv: bool,
        missing_only: bool,
        query: &str,
        series_cache: &Rc<RefCell<Vec<SeriesSummary>>>,
        movies_cache: &Rc<RefCell<Vec<MovieSummary>>>,
        tv_list: &gtk::ListBox,
        tv_detail: &gtk::Box,
        movies_box: &gtk::Box,
        summary_lbl: &gtk::Label,
    ) {
        let q = query.trim().to_lowercase();
        if is_tv {
            let mut list: Vec<SeriesSummary> = db
                .get_tv_series_library()
                .into_iter()
                .filter(|s| {
                    (!missing_only || s.missing_count > 0)
                        && (q.is_empty() || s.display_title.to_lowercase().contains(&q))
                })
                .collect();
            let total_eps: usize = list.iter().map(|s| s.total_episodes).sum();
            let total_miss: usize = list.iter().map(|s| s.missing_count).sum();
            summary_lbl.set_text(&format!(
                "{} TV show(s)  ·  {} episode file(s)  ·  {} missing episode gap(s) detected",
                list.len(),
                total_eps,
                total_miss
            ));

            while let Some(ch) = tv_list.first_child() {
                tv_list.remove(&ch);
            }
            for s in &list {
                let row = adw::ActionRow::builder()
                    .title(&s.display_title)
                    .subtitle(&format!(
                        "{} season(s) · {} eps · {} · {}",
                        s.seasons.len(),
                        s.total_episodes,
                        format_size(s.total_bytes),
                        s.drives.join(", ")
                    ))
                    .build();
                row.set_title_lines(1);
                row.set_subtitle_lines(2);
                row.add_prefix(&gtk::Image::from_icon_name("video-display-symbolic"));
                if s.missing_count > 0 {
                    row.add_suffix(&make_status_pill(
                        "missing",
                        Some(&format!("{} missing", s.missing_count)),
                    ));
                } else {
                    row.add_suffix(&make_status_pill("unique", Some("Complete")));
                }
                tv_list.append(&row);
            }

            let first = list.first().cloned();
            *series_cache.borrow_mut() = std::mem::take(&mut list);
            if let Some(ref f) = first {
                Self::render_series_detail(f, tv_detail);
                if let Some(r0) = tv_list.row_at_index(0) {
                    tv_list.select_row(Some(&r0));
                }
            } else {
                Self::clear_box(tv_detail);
                let empty = adw::StatusPage::builder()
                    .icon_name("video-display-symbolic")
                    .title("No TV Series Indexed")
                    .description("Scan a drive containing TV episodes (e.g. Show.S01E01.mkv) to view your library and missing episodes.")
                    .build();
                tv_detail.append(&empty);
            }
        } else {
            let movies: Vec<MovieSummary> = db
                .get_movies_library()
                .into_iter()
                .filter(|m| q.is_empty() || m.title.to_lowercase().contains(&q))
                .collect();
            let dup_movies = movies.iter().filter(|m| m.copy_count > 1).count();
            summary_lbl.set_text(&format!(
                "{} unique movie title(s) across all drives  ·  {} with multiple copies/releases",
                movies.len(),
                dup_movies
            ));

            Self::clear_box(movies_box);
            if movies.is_empty() {
                let empty = adw::StatusPage::builder()
                    .icon_name("video-x-generic-symbolic")
                    .title("No Movies Indexed")
                    .description("Scan a drive containing movies (e.g. Movie (2024) 1080p.mkv) to view your movie catalog.")
                    .build();
                movies_box.append(&empty);
            } else {
                let grp = adw::PreferencesGroup::builder()
                    .title("Movies Catalog")
                    .description("All indexed movies across mounted and offline drives.")
                    .build();
                for m in &movies {
                    let yr = m
                        .year
                        .map(|y| format!(" ({y})"))
                        .unwrap_or_default();
                    let row = adw::ActionRow::builder()
                        .title(&format!("{}{}", m.title, yr))
                        .subtitle(&format!(
                            "{} · {} · Drives: {}",
                            m.best_quality,
                            format_size(m.total_bytes),
                            m.drives.join(", ")
                        ))
                        .build();
                    row.add_prefix(&gtk::Image::from_icon_name("video-x-generic-symbolic"));
                    if m.copy_count > 1 {
                        row.add_suffix(&make_status_pill(
                            "media",
                            Some(&format!("{} copies", m.copy_count)),
                        ));
                    } else {
                        row.add_suffix(&make_status_pill("unique", Some("1 copy")));
                    }
                    grp.add(&row);
                }
                movies_box.append(&grp);
            }
            *movies_cache.borrow_mut() = movies;
        }
    }

    fn clear_box(bx: &gtk::Box) {
        while let Some(ch) = bx.first_child() {
            bx.remove(&ch);
        }
    }

    fn render_series_detail(series: &SeriesSummary, container: &gtk::Box) {
        Self::clear_box(container);

        let header = gtk::Label::new(Some(&format!(
            "{}  —  {} episode(s) · {}",
            series.display_title,
            series.total_episodes,
            format_size(series.total_bytes)
        )));
        header.set_xalign(0.0);
        header.set_wrap(true);
        header.add_css_class("title-2");
        container.append(&header);

        let drives_lbl = gtk::Label::new(Some(&format!("Drives: {}", series.drives.join(", "))));
        drives_lbl.set_xalign(0.0);
        drives_lbl.set_wrap(true);
        drives_lbl.add_css_class("dim-label");
        container.append(&drives_lbl);

        for sn in &series.seasons {
            let miss_txt = if sn.missing_episodes.is_empty() {
                "Complete".to_string()
            } else {
                let codes: Vec<String> = sn
                    .missing_episodes
                    .iter()
                    .map(|e| format!("E{e:02}"))
                    .collect();
                format!("Missing: {}", codes.join(", "))
            };
            let grp = adw::PreferencesGroup::builder()
                .title(&format!("Season {:02}", sn.season))
                .description(&format!(
                    "{}/{} episodes · {} · Drives: {} · {}",
                    sn.episode_count,
                    sn.max_episode,
                    format_size(sn.total_bytes),
                    sn.drives.join(", "),
                    miss_txt
                ))
                .build();

            for ep in &sn.episodes {
                let code = ep.file.media.episode_code();
                let qual = ep.file.media.quality_summary();
                let q_str = if qual.is_empty() {
                    String::new()
                } else {
                    format!(" · {qual}")
                };
                let row = adw::ActionRow::builder()
                    .title(&format!("{code} — {}", ep.file.name))
                    .subtitle(&format!(
                        "{} · {}{} · {}",
                        ep.file.drive_label,
                        format_size(ep.file.size_bytes),
                        q_str,
                        ep.file.rel_path
                    ))
                    .build();
                row.set_title_lines(1);
                row.set_subtitle_lines(1);
                row.add_prefix(&gtk::Image::from_icon_name("video-display-symbolic"));
                if ep.status == crate::models::FileStatus::Media {
                    row.add_suffix(&make_status_pill("media", Some("Multi-Copy")));
                } else {
                    row.add_suffix(&make_status_pill("unique", Some("Owned")));
                }
                grp.add(&row);
            }
            container.append(&grp);
        }
    }
}
