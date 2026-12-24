#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
WORKSPACE="$REPO_ROOT/src"
DIST_DIR="${DIST_DIR:-$REPO_ROOT/dist}"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$WORKSPACE/Cargo.toml" | head -n1)"
if [ -z "$VERSION" ]; then
  echo "failed to determine workspace version" >&2
  exit 1
fi
mkdir -p "$DIST_DIR"

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  echo "==> Building Linux release binaries (version $VERSION)"
  (cd "$WORKSPACE" && cargo build --release --locked -p rump-cli -p rump-ui)
fi

BIN_DIR="$WORKSPACE/target/release"
for bin in rump rumpd rump-mcp rump-ui; do
  if [ ! -x "$BIN_DIR/$bin" ]; then
    echo "missing release binary: $BIN_DIR/$bin" >&2
    exit 1
  fi
done

ICON="$WORKSPACE/crates/rump-ui/assets/icon.png"
DESKTOP="$SCRIPT_DIR/rump.desktop"
README="$REPO_ROOT/README.md"
LICENSE="$REPO_ROOT/LICENSE"

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$DESKTOP"
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/rump-linux-pkg.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

STAGE="$WORK/stage"
mkdir -p \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/applications" \
  "$STAGE/usr/share/icons/hicolor/512x512/apps"
install -m 755 "$BIN_DIR/rump" "$STAGE/usr/bin/rump"
install -m 755 "$BIN_DIR/rumpd" "$STAGE/usr/bin/rumpd"
install -m 755 "$BIN_DIR/rump-mcp" "$STAGE/usr/bin/rump-mcp"
install -m 755 "$BIN_DIR/rump-ui" "$STAGE/usr/bin/rump-ui"
install -m 644 "$DESKTOP" "$STAGE/usr/share/applications/rump.desktop"
install -m 644 "$ICON" "$STAGE/usr/share/icons/hicolor/512x512/apps/rump.png"

# --- Debian package -------------------------------------------------------
if ! command -v dpkg-deb >/dev/null 2>&1; then
  echo "dpkg-deb not found; cannot build .deb" >&2
  exit 1
fi
echo "==> Building .deb"
DEB_ROOT="$WORK/deb"
cp -a "$STAGE/." "$DEB_ROOT/"
mkdir -p "$DEB_ROOT/DEBIAN" "$DEB_ROOT/usr/share/doc/rump"
install -m 644 "$README" "$DEB_ROOT/usr/share/doc/rump/README.md"
{
  cat <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Rump
Upstream-Contact: Rump contributors
Source: https://github.com/Gorrion/rump

Files: *
Copyright: Rump contributors
License: MIT
EOF
  sed 's/^/ /' "$LICENSE"
} > "$DEB_ROOT/usr/share/doc/rump/copyright"
chmod 644 "$DEB_ROOT/usr/share/doc/rump/copyright"
INSTALLED_SIZE="$(du -sk "$DEB_ROOT" | cut -f1)"
cat > "$DEB_ROOT/DEBIAN/control" <<EOF
Package: rump
Version: $VERSION
Section: sound
Priority: optional
Architecture: amd64
Maintainer: Rump contributors <noreply@users.noreply.github.com>
Installed-Size: $INSTALLED_SIZE
Depends: libc6, libasound2t64 | libasound2, libx11-6, libxkbcommon-x11-0, libwayland-client0, libgl1, libegl1
Description: Minimal headless-core audio player with egui frontend
 Rump is a minimalist audio player with a headless core daemon (rumpd),
 a control CLI (rump), and an egui desktop frontend (rump-ui). It plays
 local files and Yandex Music with a Winamp-style equalizer, visualization,
 MPRIS integration, and a compact single-window interface.
EOF
chmod 644 "$DEB_ROOT/DEBIAN/control"
dpkg-deb --build --root-owner-group "$DEB_ROOT" "$DIST_DIR/rump_${VERSION}_amd64.deb" >/dev/null

# --- RPM package ----------------------------------------------------------
if ! command -v rpmbuild >/dev/null 2>&1; then
  echo "rpmbuild not found; cannot build .rpm" >&2
  exit 1
fi
echo "==> Building .rpm"
RPM_TOP="$WORK/rpm"
mkdir -p "$RPM_TOP"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
SPEC="$RPM_TOP/SPECS/rump.spec"
sed \
  -e "s|@VERSION@|$VERSION|g" \
  -e "s|@STAGE@|$STAGE|g" \
  -e "s|@README@|$README|g" \
  -e "s|@LICENSE@|$LICENSE|g" \
  "$SCRIPT_DIR/rump.spec.in" > "$SPEC"
rpmbuild -bb \
  --define "_topdir $RPM_TOP" \
  --define "__os_install_post %{nil}" \
  --define "debug_package %{nil}" \
  "$SPEC" >/dev/null
cp "$RPM_TOP"/RPMS/x86_64/rump-"${VERSION}"-1*.rpm \
  "$DIST_DIR/rump-${VERSION}-1.x86_64.rpm"

# --- Portable tarball -----------------------------------------------------
echo "==> Building .tar.gz"
TAR_NAME="rump-${VERSION}-linux-x86_64"
TAR_ROOT="$WORK/tar/$TAR_NAME"
mkdir -p \
  "$TAR_ROOT/bin" \
  "$TAR_ROOT/share/applications" \
  "$TAR_ROOT/share/icons/hicolor/512x512/apps"
install -m 755 "$BIN_DIR/rump" "$TAR_ROOT/bin/rump"
install -m 755 "$BIN_DIR/rumpd" "$TAR_ROOT/bin/rumpd"
install -m 755 "$BIN_DIR/rump-mcp" "$TAR_ROOT/bin/rump-mcp"
install -m 755 "$BIN_DIR/rump-ui" "$TAR_ROOT/bin/rump-ui"
install -m 644 "$DESKTOP" "$TAR_ROOT/share/applications/rump.desktop"
install -m 644 "$ICON" "$TAR_ROOT/share/icons/hicolor/512x512/apps/rump.png"
install -m 644 "$README" "$TAR_ROOT/README.md"
install -m 644 "$LICENSE" "$TAR_ROOT/LICENSE"
tar -C "$WORK/tar" -czf "$DIST_DIR/${TAR_NAME}.tar.gz" "$TAR_NAME"

# --- AppImage -------------------------------------------------------------
echo "==> Building .AppImage"
APP_TOOL="${APPIMAGETOOL:-}"
if [ -z "$APP_TOOL" ] || [ ! -x "$APP_TOOL" ]; then
  if command -v appimagetool >/dev/null 2>&1; then
    APP_TOOL="$(command -v appimagetool)"
  else
    APP_TOOL="$WORK/appimagetool-x86_64.AppImage"
    curl -fsSL -o "$APP_TOOL" \
      "https://github.com/AppImage/AppImageKit/releases/download/continuous/appimagetool-x86_64.AppImage"
    chmod +x "$APP_TOOL"
  fi
fi

APPDIR="$WORK/Rump.AppDir"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share"
cp -a "$STAGE/usr/." "$APPDIR/usr/"
install -m 644 "$DESKTOP" "$APPDIR/rump.desktop"
install -m 644 "$ICON" "$APPDIR/rump.png"
install -m 644 "$ICON" "$APPDIR/.DirIcon"
cat > "$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export PATH="$HERE/usr/bin:$PATH"
exec "$HERE/usr/bin/rump-ui" "$@"
EOF
chmod 755 "$APPDIR/AppRun"
APPIMAGE_OUT="$DIST_DIR/Rump-${VERSION}-x86_64.AppImage"
APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$APP_TOOL" --no-appstream "$APPDIR" "$APPIMAGE_OUT"

echo
echo "Linux packages in $DIST_DIR:"
ls -lh \
  "$DIST_DIR/rump_${VERSION}_amd64.deb" \
  "$DIST_DIR/rump-${VERSION}-1.x86_64.rpm" \
  "$DIST_DIR/${TAR_NAME}.tar.gz" \
  "$APPIMAGE_OUT"
