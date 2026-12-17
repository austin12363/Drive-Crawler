use std::sync::atomic::{AtomicBool, Ordering};

use gtk4 as gtk;
use gtk::gdk;
use gtk::prelude::*;

static CSS_LOADED: AtomicBool = AtomicBool::new(false);

pub const APP_CSS: &str = r#"
.dc-pill {
    border-radius: 999px;
    padding: 2px 9px;
    font-size: 11px;
    font-weight: 700;
}

.dc-pill-exact {
    background-color: alpha(#e01b24, 0.18);
    color: #f66151;
}

.dc-pill-media {
    background-color: alpha(#e5a50a, 0.20);
    color: #f5c211;
}

.dc-pill-unique {
    background-color: alpha(#2ec27e, 0.18);
    color: #33d17a;
}

.dc-pill-dir {
    background-color: alpha(#3584e4, 0.18);
    color: #62a0ea;
}

.dc-pill-muted {
    background-color: alpha(@window_fg_color, 0.10);
    color: alpha(@window_fg_color, 0.70);
}

.dc-kpi-card {
    background-color: @card_bg_color;
    border-radius: 12px;
    border: 1px solid alpha(@window_fg_color, 0.10);
    padding: 10px 12px;
}

.dc-mobile-nav-btn {
    min-width: 0;
    min-height: 0;
    padding: 4px 2px;
    border-radius: 8px;
}

.dc-mobile-nav-lbl {
    font-size: 10px;
    font-weight: 600;
}

.dc-kpi-title {
    font-size: 11px;
    font-weight: 700;
    color: alpha(@window_fg_color, 0.65);
}

.dc-kpi-value {
    font-size: 22px;
    font-weight: 800;
}

.dc-kpi-exact {
    color: #f66151;
}

.dc-kpi-media {
    color: #f5c211;
}

.dc-kpi-unique {
    color: #33d17a;
}

.dc-kpi-accent {
    color: @accent_color;
}

.dc-inspector {
    background-color: @card_bg_color;
    border-radius: 12px;
    border: 1px solid alpha(@window_fg_color, 0.12);
    padding: 12px 16px;
}

.dc-sidebar {
    background-color: @sidebar_bg_color;
    padding: 12px;
}

.dc-chip {
    border-radius: 999px;
    padding: 4px 12px;
    font-size: 12px;
    font-weight: 600;
}

.dc-folder-bar {
    min-height: 4px;
}

.dc-folder-bar trough {
    min-height: 4px;
    border-radius: 999px;
    background-color: alpha(@window_fg_color, 0.12);
}

.dc-folder-bar progress {
    min-height: 4px;
    border-radius: 999px;
}

.dc-folder-bar-exact progress {
    background-color: #f66151;
}

.dc-folder-bar-media progress {
    background-color: #f5c211;
}

.dc-folder-bar-unique progress {
    background-color: #33d17a;
}

.dc-folder-summary {
    background-color: @card_bg_color;
    border-radius: 10px;
    border: 1px solid alpha(@window_fg_color, 0.10);
    padding: 6px 12px;
}
"#;

pub fn ensure_css_loaded() {
    if CSS_LOADED.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(display) = gdk::Display::default() {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(APP_CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

pub fn gtk_icon_for_file(category: &str, media_type: &str, is_dir: bool) -> &'static str {
    if is_dir {
        return "folder-symbolic";
    }
    if category == "subtitle" {
        return "format-text-rich-symbolic";
    }
    if media_type == "tv" {
        return "video-display-symbolic";
    }
    if media_type == "movie" || category == "video" {
        return "video-x-generic-symbolic";
    }
    match category {
        "audio" => "audio-x-generic-symbolic",
        "image" => "image-x-generic-symbolic",
        "archive" => "package-x-generic-symbolic",
        _ => "text-x-generic-symbolic",
    }
}

pub fn gtk_icon_for_remote(remote_type: &str) -> &'static str {
    match remote_type.to_lowercase().trim() {
        "sftp" | "ftp" | "ssh" | "smb" => "network-server-symbolic",
        _ => "folder-remote-symbolic",
    }
}

pub fn make_status_pill(status: &str, custom_label: Option<&str>) -> gtk::Label {
    let default_text = match status {
        "exact" => "Exact Dupe",
        "media" => "Same Media",
        "unique" => "Unique",
        "new" => "New",
        "dir" => "Folder",
        "mounted" => "Mounted",
        "offline" => "Offline",
        "completed" => "Done",
        "running" => "Active",
        "skipped" => "Skipped",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        "queued" => "Queued",
        "missing" => "Missing",
        _ => status,
    };
    let cls = match status {
        "exact" | "failed" => "dc-pill-exact",
        "media" | "skipped" | "missing" => "dc-pill-media",
        "unique" | "new" | "mounted" | "completed" => "dc-pill-unique",
        "dir" | "running" => "dc-pill-dir",
        _ => "dc-pill-muted",
    };
    let lbl = gtk::Label::new(Some(custom_label.unwrap_or(default_text)));
    lbl.add_css_class("dc-pill");
    lbl.add_css_class(cls);
    lbl.set_valign(gtk::Align::Center);
    lbl.set_halign(gtk::Align::Start);
    lbl
}

pub fn update_status_pill(pill: &gtk::Label, status: &str, custom_label: Option<&str>) {
    for cls in [
        "dc-pill-exact",
        "dc-pill-media",
        "dc-pill-unique",
        "dc-pill-dir",
        "dc-pill-muted",
    ] {
        pill.remove_css_class(cls);
    }
    let default_text = match status {
        "exact" => "Exact Dupe",
        "media" => "Same Media",
        "unique" => "Unique",
        "new" => "New",
        "dir" => "Folder",
        "mounted" => "Mounted",
        "offline" => "Offline",
        "completed" => "Done",
        "running" => "Active",
        "skipped" => "Skipped",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        "queued" => "Queued",
        "missing" => "Missing",
        _ => status,
    };
    let cls = match status {
        "exact" | "failed" => "dc-pill-exact",
        "media" | "skipped" | "missing" => "dc-pill-media",
        "unique" | "new" | "mounted" | "completed" => "dc-pill-unique",
        "dir" | "running" => "dc-pill-dir",
        _ => "dc-pill-muted",
    };
    pill.set_text(custom_label.unwrap_or(default_text));
    pill.add_css_class(cls);
}
