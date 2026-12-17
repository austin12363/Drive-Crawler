<p align="center">
  <img src="packaging/drivecrawl.svg" alt="DriveCrawl Logo" width="96" />
</p>

<h1 align="center">DriveCrawl</h1>

<p align="center">
  <strong>Fast, native GNOME (GTK4 + Libadwaita) hard drive media catalog, duplicate detector, missing-episode tracker, and rclone cloud sync tool written in 100% pure Rust.</strong>
</p>

<p align="center">
  <a href="https://github.com/austin12363/Drive-Crawler/releases"><img src="https://img.shields.io/github/v/release/austin12363/Drive-Crawler?include_prereleases&style=for-the-badge" alt="GitHub Releases" /></a>
  <a href="https://github.com/austin12363/Drive-Crawler/actions"><img src="https://img.shields.io/github/actions/workflow/status/austin12363/Drive-Crawler/release.yml?style=for-the-badge&label=Build%20%26%20RPM" alt="Build Status" /></a>
  <img src="https://img.shields.io/badge/Rust-GTK4%20%2B%20Libadwaita-orange?style=for-the-badge" alt="Rust GTK4 Libadwaita" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue?style=for-the-badge" alt="MIT License" /></a>
</p>

---

## Screenshots

### Drives Dashboard & Storage KPIs
Monitor cataloged drives (even when unplugged), total indexed storage, TV/Movie counts, reclaimable duplicate space, and newly plugged mounted volumes ready to scan or dry-run check.

![DriveCrawl Drives Dashboard](docs/screenshots/drives.png)

### TV Series & Missing Episode Library
Automatically groups TV episodes across all cataloged drives by series and season, pinpointing **missing episode gaps** (`1..max_episode`) and multi-copy duplicates alongside movies.

![DriveCrawl TV & Movies Library](docs/screenshots/library.png)

### File & Folder Browser (Instant Cached Tree & Storage Duplicate Percentages)
Browse folder trees with **precomputed storage-based duplicate percentages** (`0% dup` / `64% dup` / `100% dup` by bytes) + visual progress bars on every folder, non-blocking async loading, instant **SQLite FTS5** search, filter pills (`TV Shows`, `Movies`, `Duplicates`, `Exact`, `Same Media`, `Unique`), quality tags, and per-file cross-drive inspector.

![DriveCrawl File Browser](docs/screenshots/browser.png)

### Check Newly Plugged Drive & Deduplicated Sync
Dry-run compare a USB drive or local folder against your entire catalog **before copying**. Spot Exact and Smart TV/Movie duplicates immediately, or click **Copy Unique to Drive…** to copy only new non-duplicate files while preserving folders.

![DriveCrawl Check Drive](docs/screenshots/check.png)

### Cross-Drive Duplicate Groups & Safe Cleanup
Review grouped exact and smart-media duplicates, compare bit-for-bit identity with **BLAKE3** verification, and safely move redundant copies + companion subtitles to Quarantine, Trash, or delete.

![DriveCrawl Duplicates](docs/screenshots/duplicates.png)

### Cloud Transfers via Rclone (Recursive Cached Scan & `< 5 MB` Exemption)
Recursively index configured `rclone` remotes (`gdrive:`, `dropbox:`, `onedrive:`, `sftp:`, `s3:`, etc.) into an offline SQLite cache, inspect storage-based duplicate percentages on every cloud folder, search all nested files instantaneously, exempt small files (`< 5 MB` default, configurable in Preferences), and queue background transfers with live speed/ETA tracking.

![DriveCrawl Cloud Rclone](docs/screenshots/cloud.png)

### Responsive / Mobile GNOME Layout (down to 360px)
Built with `adw::Breakpoint`, collapsible `adw::OverlaySplitView` sidebars, wrapping toolbars, compact action menus, 2×2 KPI grids, and a bottom navigation bar so DriveCrawl resizes smoothly from wide desktop monitors down to `360px` GNOME mobile windows.

<p align="center">
  <img src="docs/screenshots/mobile-drives.png" alt="Mobile Drives View" width="260" />
  <img src="docs/screenshots/mobile-library.png" alt="Mobile TV Library View" width="260" />
  <img src="docs/screenshots/mobile-check.png" alt="Mobile Check View" width="260" />
</p>

---

## Features

- **Offline Persistent Drive Catalog (SQLite WAL + FTS5)**: Scan any USB or internal drive once and browse, search, and compare against it anytime—even when unplugged. Hardware UUID tracking keeps drive identity intact across remounts and preserves cached hashes.
- **Parallel Rust Crawler**: Multi-threaded `jwalk` traversal stays on the target filesystem (`st_dev`), prevents symlink cycles, and automatically ignores OS/trash clutter (`$RECYCLE.BIN`, `System Volume Information`, `.Trash-*`, `lost+found`, `.DS_Store`, `Thumbs.db`), with an optional toggle to skip hidden/dev folders (`.git`, `node_modules`, `target`).
- **Dual Duplicate Detection**:
  - **Exact Match**: Filename + exact byte size (case-insensitive by default, ignoring 0-byte placeholders unless toggled).
  - **Smart Media Match**: Compiled regex parser extracts TV shows (`Show S01E01`, `1x02`, multi-ep `S01E01E02`, `Show/Season 01/` folder fallback) and Movies (`Title + Year`), plus quality metadata (`2160p`/`4K`, `1080p`, `720p`, `x265`, `BluRay`, `WEB-DL`). Subtitles (`.srt`, `.ass`, `.vtt`, etc.) never falsely collide with video files.
- **TV Series & Missing Episode Tracker**: Aggregates seasons across all drives to surface missing episodes (`S01E02` missing between `E01` and `E03`, etc.) and duplicate episode copies.
- **Copy-Unique Deduplicated Sync**: Copy only `Unique` files from a source drive/folder into an archive drive without transferring duplicates.
- **BLAKE3 Verification & Safe Cleanup**: On-demand full-file BLAKE3 and 64KB Head+Mid+Tail fingerprints, plus Quarantine (`~/.local/share/drivecrawl/quarantine`), system Trash, and confirmed deletion with automatic companion subtitle handling.
- **Rclone Cloud Browser & Transfer Queue**: Recursively index remote folders with `lsjson --recursive --fast-list`, cache trees in SQLite for instant navigation, view storage-based folder duplicate %, skip duplicates (`--exclude-from`), exempt small files (`< 5 MB` default via `--min-size`), cap bandwidth (`--bwlimit`), and auto-index completed downloads.
- **Native Adaptive GNOME HIG, Global Menu & Icons**: Full GTK4 + Libadwaita dark/light adaptive UI (`adw::Breakpoint`, collapsible `adw::OverlaySplitView`, bottom mobile bar, desktop `adw::ViewSwitcher`, `.desktop` launcher, full-color + symbolic SVG icons) resizable cleanly down to `360px` mobile width, plus D-Bus Global Menu export (`_File`, `_Edit`, `_View`, `_Help` via `org.gtk.Menus` / `org.gtk.Actions`) with native keyboard shortcuts (`Ctrl+N`, `Ctrl+K`, `Ctrl+R`, `Ctrl+E`, `Ctrl+F`, `Ctrl+1..6`, `Ctrl+,`, `Ctrl+?`, `Ctrl+Q`).

---

## Download & Install (GitHub Releases)

Grab the latest pre-built binaries and packages from the [**Releases Page**](https://github.com/austin12363/Drive-Crawler/releases):

### Fedora Linux (`.rpm`)
```bash
sudo dnf install ./drivecrawl-3.4.0-1.fc45.x86_64.rpm
```
This installs `/usr/bin/drivecrawl`, the GNOME application menu launcher (`drivecrawl.desktop`), and SVG icons.

### Portable Linux x86\_64 Archive (`.tar.gz`)
```bash
tar -xzf drivecrawl-v3.4.0-linux-x86_64.tar.gz
./drivecrawl-v3.4.0-linux-x86_64/drivecrawl
```
*(Requires system runtime libraries `gtk4`, `libadwaita`, `sqlite-libs`, and optionally `rclone` for cloud transfers.)*

---

## CLI Usage

Running `drivecrawl` with no subcommand opens the native GNOME app. Every core workflow is also available from the terminal:

```bash
# Launch the GNOME desktop app
drivecrawl

# Scan a hard drive into the offline catalog
drivecrawl scan /mnt/MediaDrive --label "MediaVault 4TB"

# Dry-run check a folder/USB drive against existing cataloged drives
drivecrawl check /run/media/user/USBDrive --status exact --status media

# Copy ONLY unique (non-duplicate) files from USB to archive drive
drivecrawl sync /run/media/user/USBDrive /mnt/Archive/Media

# View TV series & missing episode gaps across all drives
drivecrawl library --missing-only

# Full-text search (SQLite FTS5) & duplicate inspection
drivecrawl search "Breaking Bad"
drivecrawl dupes --mode media --export dupes.csv

# Rclone cloud duplicate check & deduplicated transfer
drivecrawl cloud remotes
drivecrawl cloud check gdrive:Movies
drivecrawl cloud pull gdrive:Movies /mnt/Archive/Movies --skip-dupes
```

---

## Building from Source (Rust)

### Fedora Build Dependencies
```bash
sudo dnf install cargo rust gcc pkgconf-pkg-config gtk4-devel libadwaita-devel sqlite-devel rpm-build
```

### Build & Run Tests
```bash
cargo test --release
cargo build --release
./target/release/drivecrawl
```

### Build `.rpm` Package Locally
```bash
bash scripts/build-rpm.sh
# Outputs: dist/drivecrawl-3.4.0-1.fc*.x86_64.rpm and dist/drivecrawl-3.4.0-1.fc*.src.rpm
```

---

## Creating a GitHub Release

Pushing a version tag (`v*`) triggers [`.github/workflows/release.yml`](.github/workflows/release.yml), which runs all Rust release tests, builds the Fedora `x86_64` `.rpm`, `.src.rpm`, portable `.tar.gz`, and `SHA256SUMS.txt`, and publishes a GitHub Release automatically:

```bash
git tag v3.4.0
git push origin v3.4.0
```

## License

MIT — see [LICENSE](LICENSE).
