#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="Pano.app"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/$APP_NAME"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"

cd "$ROOT_DIR"

echo "==> Building Pano (release)..."
cargo build --release --bin pano

if [[ ! -f "$ICON_PATH" ]]; then
    echo "==> Generating AppIcon.icns..."
    python3 "$ROOT_DIR/scripts/generate_icon.py" "$ICON_PATH"
fi

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$ROOT_DIR/target/release/pano" "$APP_DIR/Contents/MacOS/pano"
chmod +x "$APP_DIR/Contents/MacOS/pano"
cp "$ROOT_DIR/assets/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$ICON_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"

plutil -lint "$APP_DIR/Contents/Info.plist"

# Inside-out code signing (avoid deprecated --deep).
# Defaults to ad-hoc ("-"); set CODESIGN_IDENTITY="Developer ID Application: ..." for official signing.
SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
if [[ "$SIGN_IDENTITY" != "-" ]]; then
    SIGN_ARGS+=(--options runtime --timestamp)
fi

echo "==> Signing $APP_DIR inside-out (identity: $SIGN_IDENTITY)..."
codesign "${SIGN_ARGS[@]}" "$APP_DIR/Contents/MacOS/pano"
codesign "${SIGN_ARGS[@]}" "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

BIN_SIZE=$(du -sh "$APP_DIR/Contents/MacOS/pano" | awk '{print $1}')
APP_SIZE=$(du -sh "$APP_DIR" | awk '{print $1}')
echo ""
echo "Built: $APP_DIR (binary: $BIN_SIZE, app bundle: $APP_SIZE)"
echo ""
echo "Install to Applications:"
echo "  rm -rf /Applications/Pano.app && cp -R \"$APP_DIR\" /Applications/"
echo "Then drag Pano from /Applications into your Dock!"
