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
# Prefers dedicated "MistRipple Code Signing" cert when available, falling back to ad-hoc ("-").
# Set CODESIGN_IDENTITY="Developer ID Application: ..." for official Apple signing.
DEFAULT_SELF_SIGNED_ID="MistRipple Code Signing"
if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
    SIGN_IDENTITY="$CODESIGN_IDENTITY"
elif security find-identity -v -p codesigning 2>/dev/null | grep -Fq "\"${DEFAULT_SELF_SIGNED_ID}\""; then
    SIGN_IDENTITY="$DEFAULT_SELF_SIGNED_ID"
else
    SIGN_IDENTITY="-"
fi
SIGN_ARGS=(--force --sign "$SIGN_IDENTITY" --identifier "dev.pano.launcher")
if [[ "$SIGN_IDENTITY" == "Developer ID Application:"* ]]; then
    SIGN_ARGS+=(--options runtime --timestamp)
elif [[ "$SIGN_IDENTITY" != "-" ]]; then
    SIGN_ARGS+=(--timestamp=none)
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
