#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
NAME="drivecrawl"
VERSION="3.4.0"

RPM_TOP="/tmp/drivecrawl-rpmbuild"
STAGE_DIR="/tmp/${NAME}-${VERSION}"
TARBALL="${RPM_TOP}/SOURCES/${NAME}-${VERSION}.tar.gz"
CARGO_CACHE="/tmp/drivecrawl-cargo-cache"
TARGET_CACHE="/tmp/drivecrawl-target"

rm -rf "${RPM_TOP}" "${STAGE_DIR}"
mkdir -p "${RPM_TOP}"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS} "${STAGE_DIR}" \
         "${CARGO_CACHE}" "${TARGET_CACHE}" "${REPO_ROOT}/dist"

echo "==> Staging clean source tree for ${NAME}-${VERSION}..."
rsync -a \
  --exclude='.git' \
  --exclude='target' \
  --exclude='dist' \
  --exclude='.pytest_cache' \
  "${REPO_ROOT}/" "${STAGE_DIR}/"

tar -C /tmp -czf "${TARBALL}" "${NAME}-${VERSION}"
rm -rf "${STAGE_DIR}"
cp "${REPO_ROOT}/packaging/${NAME}.spec" "${RPM_TOP}/SPECS/${NAME}.spec"

BUILD_CMD="rpmbuild -ba /rpmbuild/SPECS/${NAME}.spec --define '_topdir /rpmbuild'"

echo "==> Building native x86_64 RPM..."
if command -v rpmbuild >/dev/null 2>&1 && pkg-config --exists gtk4 libadwaita-1 sqlite3 2>/dev/null; then
    CARGO_TARGET_DIR="${TARGET_CACHE}" \
    rpmbuild -ba "${RPM_TOP}/SPECS/${NAME}.spec" --define "_topdir ${RPM_TOP}"
elif command -v podman >/dev/null 2>&1 && podman image exists localhost/drivecrawl-rust-fc45:latest; then
    podman run --rm --network=host \
      -v "${RPM_TOP}:/rpmbuild:Z" \
      -v "${CARGO_CACHE}:/root/.cargo:Z" \
      -v "${TARGET_CACHE}:/target:Z" \
      -e CARGO_TARGET_DIR=/target \
      -e CARGO_NET_OFFLINE=1 \
      localhost/drivecrawl-rust-fc45:latest \
      sh -c "${BUILD_CMD}"
else
    echo "Error: Neither host Rust/GTK4 build deps nor container image 'localhost/drivecrawl-rust-fc45:latest' found." >&2
    exit 1
fi

echo "==> Copying RPM artifacts to ${REPO_ROOT}/dist/..."
find "${RPM_TOP}/RPMS" -name '*.rpm' -exec cp -v {} "${REPO_ROOT}/dist/" \;
find "${RPM_TOP}/SRPMS" -name '*.src.rpm' -exec cp -v {} "${REPO_ROOT}/dist/" \;

echo "==> Done! Packages available in ${REPO_ROOT}/dist/:"
ls -lh "${REPO_ROOT}/dist/"*.rpm
