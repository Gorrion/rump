#!/usr/bin/env bash
set -euo pipefail

if [ "$(uname -s)" != "Darwin" ]; then
  echo "build-macos.sh must run on macOS (needs lipo, iconutil, codesign, hdiutil)" >&2
  exit 1
fi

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
DIST_DIR="$(cd "$DIST_DIR" && pwd)"

# Targets to build. Defaults to the host triple; set
# MACOS_TARGETS="aarch64-apple-darwin x86_64-apple-darwin" for a universal binary.
if [ -z "${MACOS_TARGETS:-}" ]; then
  HOST="$(rustc -vV | sed -n 's/^host: //p')"
  if [ -z "$HOST" ]; then
    echo "failed to determine host Rust target" >&2
    exit 1
  fi
  MACOS_TARGETS="$HOST"
fi
read -r -a TARGET_LIST <<< "$MACOS_TARGETS"
if [ "${#TARGET_LIST[@]}" -eq 0 ]; then
  echo "no macOS targets selected" >&2
  exit 1
fi

if [ "${#TARGET_LIST[@]}" -eq 1 ]; then
  case "${TARGET_LIST[0]}" in
    aarch64-apple-darwin) ARCH_LABEL="arm64" ;;
    x86_64-apple-darwin) ARCH_LABEL="x86_64" ;;
    *) ARCH_LABEL="${TARGET_LIST[0]}" ;;
  esac
else
  ARCH_LABEL="universal"
fi

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  for target in "${TARGET_LIST[@]}"; do
    if command -v rustup >/dev/null 2>&1; then
      (cd "$WORKSPACE" && rustup target add "$target" >/dev/null 2>&1 || true)
    fi
    echo "==> Building macOS release binaries ($target, version $VERSION)"
    (cd "$WORKSPACE" && cargo build --release --locked --target "$target" -p rump-cli -p rump-ui)
  done
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/rump-macos-pkg.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

BIN_STAGE="$WORK/bin"
mkdir -p "$BIN_STAGE"
for bin in rump-ui rumpd rump rump-mcp; do
  for target in "${TARGET_LIST[@]}"; do
    src="$WORKSPACE/target/$target/release/$bin"
    if [ ! -f "$src" ]; then
      echo "missing macOS binary: $src" >&2
      exit 1
    fi
  done
  if [ "${#TARGET_LIST[@]}" -eq 1 ]; then
    install -m 755 "$WORKSPACE/target/${TARGET_LIST[0]}/release/$bin" "$BIN_STAGE/$bin"
  else
    inputs=()
    for target in "${TARGET_LIST[@]}"; do
      inputs+=("$WORKSPACE/target/$target/release/$bin")
    done
    lipo -create -output "$BIN_STAGE/$bin" "${inputs[@]}"
    chmod 755 "$BIN_STAGE/$bin"
  fi
done

APP="$WORK/Rump.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

echo "==> Building app icon"
ICON_SRC="$WORKSPACE/crates/rump-ui/assets/icon.png"
ICONSET="$WORK/Rump.iconset"
mkdir -p "$ICONSET"
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$ICON_SRC" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
  sips -z "$((size * 2))" "$((size * 2))" "$ICON_SRC" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/icon.icns"

sed "s/@VERSION@/$VERSION/g" "$SCRIPT_DIR/Info.plist.in" > "$APP/Contents/Info.plist"
for bin in rump-ui rumpd rump rump-mcp; do
  install -m 755 "$BIN_STAGE/$bin" "$APP/Contents/MacOS/$bin"
done
install -m 644 "$REPO_ROOT/README.md" "$APP/Contents/Resources/README.md"
install -m 644 "$REPO_ROOT/LICENSE" "$APP/Contents/Resources/LICENSE"

SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
echo "==> Signing Rump.app ($SIGN_IDENTITY)"
for bin in rump-ui rumpd rump rump-mcp; do
  codesign --force --sign "$SIGN_IDENTITY" "$APP/Contents/MacOS/$bin"
done
codesign --force --sign "$SIGN_IDENTITY" "$APP"

ZIP_NAME="Rump-${VERSION}-macos-${ARCH_LABEL}"
echo "==> Building portable .zip"
rm -f "$DIST_DIR/${ZIP_NAME}.zip"
ditto -c -k --sequesterRsrc --keepParent "$APP" "$DIST_DIR/${ZIP_NAME}.zip"

echo "==> Building .dmg"
STAGE="$WORK/dmg"
mkdir -p "$STAGE"
cp -R "$APP" "$STAGE/Rump.app"
ln -s /Applications "$STAGE/Applications"
DMG_NAME="$DIST_DIR/${ZIP_NAME}.dmg"
rm -f "$DMG_NAME"
hdiutil create -volname "Rump ${VERSION}" -srcfolder "$STAGE" -ov -format UDZO "$DMG_NAME"

echo
echo "macOS packages in $DIST_DIR:"
ls -lh "$DIST_DIR/${ZIP_NAME}.zip" "$DMG_NAME"
