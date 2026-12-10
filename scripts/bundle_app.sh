#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="MistHub.app"
ARCH="${MACOS_ARCH-$(uname -m)}"
case "$ARCH" in
    arm64) RUST_TARGET=aarch64-apple-darwin; DIST_DIR="$ROOT_DIR/dist" ;;
    x86_64) RUST_TARGET=x86_64-apple-darwin; DIST_DIR="$ROOT_DIR/dist/x86_64" ;;
    *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
esac
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
APP_DIR="$DIST_DIR/$APP_NAME"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"

cd "$ROOT_DIR"

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"

echo "==> Building MistHub release binary for $ARCH (MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
cargo build --locked --release --target "$RUST_TARGET" --target-dir "$TARGET_DIR" --bin misthub
BINARY="$TARGET_DIR/$RUST_TARGET/release/misthub"
ACTUAL_ARCH="$(xcrun lipo -archs "$BINARY")"
if [[ "$ACTUAL_ARCH" != "$ARCH" ]]; then
    printf 'Expected %s, found %s in %s\n' "$ARCH" "$ACTUAL_ARCH" "$BINARY" >&2
    exit 1
fi

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$BINARY" "$APP_DIR/Contents/MacOS/misthub"
chmod +x "$APP_DIR/Contents/MacOS/misthub"
cp "$ROOT_DIR/assets/Info.plist" "$APP_DIR/Contents/Info.plist"

if [[ ! -f "$ICON_PATH" ]]; then
    echo "==> Generating HIG AppIcon.icns..."
    python3 "$ROOT_DIR/scripts/generate_icon.py" "$ICON_PATH"
fi
cp "$ICON_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"

echo "==> Code signing $APP_DIR (inside-out)..."
if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
    SIGN_IDENTITY="$CODESIGN_IDENTITY"
else
    DETECTED_ID="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Developer ID Application:/ { print $2; exit }')"
    SIGN_IDENTITY="${DETECTED_ID:--}"
fi
echo "    Identity: $SIGN_IDENTITY"

SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
if [[ "$SIGN_IDENTITY" != "-" ]]; then
    SIGN_ARGS+=(--options runtime --timestamp)
fi

codesign "${SIGN_ARGS[@]}" "$APP_DIR/Contents/MacOS/misthub"
codesign "${SIGN_ARGS[@]}" "$APP_DIR"

plutil -lint "$APP_DIR/Contents/Info.plist" >/dev/null
codesign --verify --deep --strict "$APP_DIR"

BIN_SIZE=$(du -sh "$APP_DIR/Contents/MacOS/misthub" | awk '{print $1}')
APP_SIZE=$(du -sh "$APP_DIR" | awk '{print $1}')
echo "Built: $APP_DIR (binary: $BIN_SIZE, bundle: $APP_SIZE)"
