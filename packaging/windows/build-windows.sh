#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
WORKSPACE="$REPO_ROOT/src"
DIST_DIR="${DIST_DIR:-$REPO_ROOT/dist}"
TARGET="${WINDOWS_TARGET:-x86_64-pc-windows-gnu}"

VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$WORKSPACE/Cargo.toml" | head -n1)"
if [ -z "$VERSION" ]; then
  echo "failed to determine workspace version" >&2
  exit 1
fi
mkdir -p "$DIST_DIR"

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  if command -v rustup >/dev/null 2>&1; then
    (cd "$WORKSPACE" && rustup target add "$TARGET" >/dev/null 2>&1 || true)
  fi
  echo "==> Building Windows release binaries ($TARGET, version $VERSION)"
  (cd "$WORKSPACE" && cargo build --release --locked --target "$TARGET" -p rump-cli -p rump-ui)
fi

BIN_DIR="$WORKSPACE/target/$TARGET/release"
for exe in rump-ui.exe rumpd.exe rump.exe rump-mcp.exe; do
  if [ ! -f "$BIN_DIR/$exe" ]; then
    echo "missing Windows binary: $BIN_DIR/$exe" >&2
    exit 1
  fi
done

ICON="$WORKSPACE/crates/rump-ui/assets/icon.ico"
README="$REPO_ROOT/README.md"
LICENSE="$REPO_ROOT/LICENSE"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/rump-windows-pkg.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

# --- Portable zip ---------------------------------------------------------
echo "==> Building portable .zip"
ZIP_NAME="Rump-${VERSION}-win64"
ZIP_ROOT="$WORK/$ZIP_NAME"
mkdir -p "$ZIP_ROOT"
install -m 644 "$BIN_DIR/rump-ui.exe" "$ZIP_ROOT/rump-ui.exe"
install -m 644 "$BIN_DIR/rumpd.exe" "$ZIP_ROOT/rumpd.exe"
install -m 644 "$BIN_DIR/rump.exe" "$ZIP_ROOT/rump.exe"
install -m 644 "$BIN_DIR/rump-mcp.exe" "$ZIP_ROOT/rump-mcp.exe"
install -m 644 "$README" "$ZIP_ROOT/README.md"
install -m 644 "$LICENSE" "$ZIP_ROOT/LICENSE"
(cd "$WORK" && zip -qr "$DIST_DIR/${ZIP_NAME}.zip" "$ZIP_NAME")

# --- NSIS installer -------------------------------------------------------
echo "==> Building NSIS installer"
MAKENSIS="${MAKENSIS:-}"
if [ -z "$MAKENSIS" ]; then
  if command -v makensis >/dev/null 2>&1; then
    MAKENSIS="$(command -v makensis)"
  elif [ -n "${NSISDIR:-}" ] && [ -x "$NSISDIR/../bin/makensis" ]; then
    MAKENSIS="$NSISDIR/../bin/makensis"
  else
    NSIS_ROOT="$WORK/nsis"
    mkdir -p "$NSIS_ROOT/download"
    if ! command -v apt-get >/dev/null 2>&1 || ! command -v dpkg >/dev/null 2>&1; then
      echo "makensis not found; install NSIS or set MAKENSIS / NSISDIR" >&2
      exit 1
    fi
    echo "    makensis not found; fetching NSIS packages with apt-get download"
    (cd "$NSIS_ROOT/download" && apt-get download nsis nsis-common >/dev/null 2>&1)
    for deb in "$NSIS_ROOT"/download/*.deb; do
      dpkg -x "$deb" "$NSIS_ROOT/root"
    done
    MAKENSIS="$NSIS_ROOT/root/usr/bin/makensis"
    export NSISDIR="$NSIS_ROOT/root/usr/share/nsis"
  fi
fi
if [ -z "$MAKENSIS" ] || [ ! -x "$MAKENSIS" ]; then
  echo "makensis not found; install NSIS or set MAKENSIS / NSISDIR" >&2
  exit 1
fi
if [ -z "${NSISDIR:-}" ]; then
  NSIS_CANDIDATE="$(
    cd "$(dirname "$MAKENSIS")/../share/nsis" 2>/dev/null && pwd || true
  )"
  if [ -n "$NSIS_CANDIDATE" ]; then
    export NSISDIR="$NSIS_CANDIDATE"
  elif [ -d /usr/share/nsis ]; then
    export NSISDIR=/usr/share/nsis
  fi
fi

INSTALLER_OUT="$DIST_DIR/Rump-${VERSION}-win64-setup.exe"
"$MAKENSIS" -V2 -NOCD \
  -DPRODUCT_VERSION="$VERSION" \
  -DSOURCE_DIR="$BIN_DIR" \
  -DOUT_FILE="$INSTALLER_OUT" \
  -DAPP_ICON="$ICON" \
  "$SCRIPT_DIR/rump.nsi"

echo
echo "Windows packages in $DIST_DIR:"
ls -lh "$DIST_DIR/${ZIP_NAME}.zip" "$INSTALLER_OUT"
