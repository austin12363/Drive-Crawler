%global debug_package %{nil}

Name:           drivecrawl
Version:        3.4.0
Release:        1%{?dist}
Summary:        Native GNOME GTK4 + Libadwaita media drive catalog, deduplicator, and rclone sync tool

License:        MIT
URL:            https://github.com/austin12363/Drive-Crawler
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  pkgconf-pkg-config
BuildRequires:  gtk4-devel
BuildRequires:  libadwaita-devel
BuildRequires:  sqlite-devel

Requires:       gtk4
Requires:       libadwaita
Requires:       adwaita-icon-theme
Requires:       sqlite-libs
Requires:       util-linux
Requires:       rclone

%description
DriveCrawl indexes external and internal hard drives into an offline SQLite FTS5
catalog, detects exact duplicates and Smart TV/Movie media duplicates (S01E01,
Movies + Year) across drives, tracks missing TV series episodes, performs
deduplicated Copy-Unique syncs, verifies file identity with BLAKE3, and provides
an rclone cloud transfer queue with cross-drive duplicate awareness inside a
native GNOME (GTK4 + Libadwaita) interface and CLI.

%prep
%autosetup -n %{name}-%{version}

%build
if [ "${CARGO_NET_OFFLINE:-0}" = "1" ]; then
    cargo build --release --locked --offline
else
    cargo build --release --locked
fi

%install
BIN_DIR="${CARGO_TARGET_DIR:-target}/release"
install -Dpm 0755 "${BIN_DIR}/drivecrawl" %{buildroot}%{_bindir}/drivecrawl
install -Dpm 0644 packaging/drivecrawl.desktop %{buildroot}%{_datadir}/applications/drivecrawl.desktop
install -Dpm 0644 packaging/drivecrawl.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/drivecrawl.svg
install -Dpm 0644 packaging/drivecrawl-symbolic.svg %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps/drivecrawl-symbolic.svg

%files
%license LICENSE
%doc README.md
%{_bindir}/drivecrawl
%{_datadir}/applications/drivecrawl.desktop
%{_datadir}/icons/hicolor/scalable/apps/drivecrawl.svg
%{_datadir}/icons/hicolor/symbolic/apps/drivecrawl-symbolic.svg

%changelog
* Thu Dec 17 2026 DriveCrawl Maintainers <maintainers@drivecrawl.invalid> - 3.4.0-1
- Add recursive rclone remote scanning (--recursive --fast-list --no-mimetype) with SQLite remote_cache and instant folder browsing
- Switch per-folder duplicate percentages and progress bars across Browser and Cloud pages to storage/bytes-based calculations
- Add configurable small-file transfer exemption (< 5 MB default) in Cloud sidebar, Preferences, rclone copy --min-size, and CLI --min-size-mb

* Thu Dec 17 2026 DriveCrawl Maintainers <maintainers@drivecrawl.invalid> - 3.3.0-1
- Add precomputed CatalogDupIndex + B-tree range seek recursive queries and non-blocking async BrowserPage loading for instant folder navigation
- Display per-folder duplicate percentages, color-coded percentage pills, 4px progress bars, and folder summary bar

* Thu Dec 17 2026 DriveCrawl Maintainers <maintainers@drivecrawl.invalid> - 3.2.0-1
- Expose native GTK4 Global Menu over D-Bus (org.gtk.Menus / org.gtk.Actions / Wayland gtk_menubar_object_path) with File, Edit, View, Help submenus and native keyboard accelerators

* Thu Dec 17 2026 DriveCrawl Maintainers <maintainers@drivecrawl.invalid> - 3.1.0-1
- Make GNOME GTK4 + Libadwaita UI fully adaptive down to 360px mobile widths (adw::Breakpoint, adw::ViewSwitcherBar, adw::OverlaySplitView, wrapping FlowBox toolbars & KPIs)

* Wed Dec 16 2026 DriveCrawl Maintainers <maintainers@drivecrawl.invalid> - 3.0.0-1
- Rewrite DriveCrawl in 100%% pure Rust (GTK4 + Libadwaita + FTS5 + BLAKE3 + Rayon)
- Add TV Series & Missing Episode Library, Deduplicated Copy-Unique Sync, and Storage Analytics
- Build native stripped x86_64 RPM package
