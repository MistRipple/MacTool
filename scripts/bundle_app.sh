#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="Reko.app"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/$APP_NAME"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"

cd "$ROOT_DIR"

# Guarantee macOS 13 (Ventura)+ compatibility even when building on newer macOS SDKs
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"

echo "==> Building Reko (release, MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
BUILT_BIN="$(cargo build --locked --release --bin reko --message-format=json-render-diagnostics | python3 -c '
import json, sys
paths = [msg["executable"] for msg in map(json.loads, sys.stdin)
         if msg.get("reason") == "compiler-artifact" and msg.get("executable")
         and msg["target"]["name"] == "reko" and "bin" in msg["target"]["kind"]]
if len(paths) != 1:
    sys.exit("Cargo did not return one Reko executable")
print(paths[0])')"

if [[ ! -f "$ICON_PATH" || "$ROOT_DIR/assets/icon_source.jpg" -nt "$ICON_PATH" ]]; then
    echo "==> Generating AppIcon.icns..."
    python3 "$ROOT_DIR/scripts/generate_icon.py" "$ICON_PATH"
fi

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$BUILT_BIN" "$APP_DIR/Contents/MacOS/reko"
chmod +x "$APP_DIR/Contents/MacOS/reko"
cp "$ROOT_DIR/assets/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$ICON_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"

if [[ -n "${1:-}" ]]; then
    plutil -replace CFBundleShortVersionString -string "$1" "$APP_DIR/Contents/Info.plist"
fi
plutil -lint "$APP_DIR/Contents/Info.plist"

# Inside-out code signing (avoid deprecated --deep).
# Defaults to ad-hoc ("-"); set CODESIGN_IDENTITY="Developer ID Application: ..." for official signing.
SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
if [[ "$SIGN_IDENTITY" != "-" ]]; then
    SIGN_ARGS+=(--options runtime --timestamp)
fi

echo "==> Signing $APP_DIR inside-out (identity: $SIGN_IDENTITY)..."
codesign "${SIGN_ARGS[@]}" "$APP_DIR/Contents/MacOS/reko"
codesign "${SIGN_ARGS[@]}" "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

BIN_SIZE=$(du -sh "$APP_DIR/Contents/MacOS/reko" | awk '{print $1}')
APP_SIZE=$(du -sh "$APP_DIR" | awk '{print $1}')
echo ""
echo "Built: $APP_DIR (binary: $BIN_SIZE, app bundle: $APP_SIZE)"
