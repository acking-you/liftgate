#!/usr/bin/env bash
# Build and package the Flutter+Rust Liftgate Sidebar bundle for macOS or Linux.
# Usage: bash scripts/release/build-sidebar.sh <target-triple> [output-dir]
set -euo pipefail

TARGET="${1:?usage: build-sidebar.sh <target-triple> [output-dir]}"
OUT_DIR="${2:-dist}"

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

CARGO_TARGET_BASE="$(
  python3 -c '
import json, subprocess, sys
meta = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"], text=True))
print(meta["target_directory"])
'
)"

echo "==> Building Rust FFI library (liftgate-sidebar-ffi) for $TARGET"
(
  cd "$REPO_ROOT"
  cargo build --locked --release -p liftgate-sidebar-ffi --target "$TARGET"
)

ARCHIVE_NAME="liftgate-sidebar-${TARGET}.tar.gz"
STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/lg-sidebar-pkg.XXXXXX")"
trap 'rm -rf "$STAGE_DIR"' EXIT

case "$TARGET" in
  *-apple-darwin)
    FFI_LIB="${CARGO_TARGET_BASE}/${TARGET}/release/libliftgate_sidebar_ffi.dylib"
    test -f "$FFI_LIB"

    echo "==> Building Flutter macOS release bundle"
    (
      cd "$REPO_ROOT/sidebar"
      flutter pub get
      flutter build macos --release
    )

    APP_SRC="$REPO_ROOT/sidebar/build/macos/Build/Products/Release/liftgate_sidebar.app"
    test -d "$APP_SRC"

    APP_DEST="$STAGE_DIR/Liftgate Sidebar.app"
    cp -R "$APP_SRC" "$APP_DEST"
    mkdir -p "$APP_DEST/Contents/Frameworks"
    cp "$FFI_LIB" "$APP_DEST/Contents/Frameworks/libliftgate_sidebar_ffi.dylib"
    install_name_tool -id "@rpath/libliftgate_sidebar_ffi.dylib" \
      "$APP_DEST/Contents/Frameworks/libliftgate_sidebar_ffi.dylib"
    xattr -cr "$APP_DEST" 2>/dev/null || true
    codesign --force --deep --sign - "$APP_DEST"

    echo "==> Packaging $OUT_DIR/$ARCHIVE_NAME"
    COPYFILE_DISABLE=1 tar --no-xattrs -C "$STAGE_DIR" -czf "$OUT_DIR/$ARCHIVE_NAME" "Liftgate Sidebar.app"
    ;;

  *-unknown-linux-gnu)
    FFI_LIB="${CARGO_TARGET_BASE}/${TARGET}/release/libliftgate_sidebar_ffi.so"
    test -f "$FFI_LIB"

    echo "==> Building Flutter Linux release bundle"
    (
      cd "$REPO_ROOT/sidebar"
      flutter pub get
      LIFTGATE_SIDEBAR_FFI_LIB="$FFI_LIB" flutter build linux --release
    )

    case "$TARGET" in
      aarch64-*) LINUX_ARCH="arm64" ;;
      *)         LINUX_ARCH="x64" ;;
    esac
    BUNDLE_SRC="$REPO_ROOT/sidebar/build/linux/${LINUX_ARCH}/release/bundle"
    test -d "$BUNDLE_SRC"

    BUNDLE_DEST="$STAGE_DIR/liftgate-sidebar"
    cp -R "$BUNDLE_SRC" "$BUNDLE_DEST"
    mkdir -p "$BUNDLE_DEST/lib"
    cp -f "$FFI_LIB" "$BUNDLE_DEST/lib/libliftgate_sidebar_ffi.so"
    test -x "$BUNDLE_DEST/liftgate_sidebar"

    echo "==> Packaging $OUT_DIR/$ARCHIVE_NAME"
    tar -C "$STAGE_DIR" -czf "$OUT_DIR/$ARCHIVE_NAME" "liftgate-sidebar"
    ;;

  *)
    echo "Unsupported Unix target for build-sidebar.sh: $TARGET" >&2
    exit 1
    ;;
esac

echo "==> Built $OUT_DIR/$ARCHIVE_NAME"
