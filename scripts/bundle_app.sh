#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="Velo.app"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/$APP_NAME"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"

cd "$ROOT_DIR"

# Guarantee macOS 13 (Ventura)+ compatibility even when building on newer macOS SDKs
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"

echo "==> Building Velo (release, MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
cargo build --release --bin velo

if [[ ! -f "$ICON_PATH" ]]; then
    echo "==> Generating AppIcon.icns..."
    python3 "$ROOT_DIR/scripts/generate_icon.py" "$ICON_PATH"
fi

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$ROOT_DIR/target/release/velo" "$APP_DIR/Contents/MacOS/velo"
chmod +x "$APP_DIR/Contents/MacOS/velo"
cp "$ROOT_DIR/assets/Info.plist" "$APP_DIR/Contents/Info.plist"
cp "$ICON_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"

DEFAULT_SELF_SIGNED_ID="MistRipple Code Signing"
if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
    SIGN_IDENTITY="$CODESIGN_IDENTITY"
elif security find-identity -v -p codesigning 2>/dev/null | grep -Fq "\"${DEFAULT_SELF_SIGNED_ID}\""; then
    SIGN_IDENTITY="$DEFAULT_SELF_SIGNED_ID"
else
    SIGN_IDENTITY="-"
fi
SIGN_ARGS=(--force --sign "$SIGN_IDENTITY" --identifier "dev.velo.viewer")
if [[ "$SIGN_IDENTITY" == "Developer ID Application:"* ]]; then
    SIGN_ARGS+=(--options runtime --timestamp)
elif [[ "$SIGN_IDENTITY" != "-" ]]; then
    SIGN_ARGS+=(--timestamp=none)
fi
echo "==> Code signing $APP_DIR (inside-out, no deprecated --deep, identity: $SIGN_IDENTITY)..."
codesign "${SIGN_ARGS[@]}" "$APP_DIR/Contents/MacOS/velo"
codesign "${SIGN_ARGS[@]}" "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

BIN_SIZE=$(du -sh "$APP_DIR/Contents/MacOS/velo" | awk '{print $1}')
APP_SIZE=$(du -sh "$APP_DIR" | awk '{print $1}')
echo ""
echo "Built: $APP_DIR (binary: $BIN_SIZE, app bundle: $APP_SIZE)"
echo ""
echo "Install to Applications:"
echo "  cp -R \"$APP_DIR\" /Applications/"
echo ""
echo "Set as default viewer for an image format:"
echo "  1. Right-click any image in Finder -> 显示简介 (Get Info)"
echo "  2. 打开方式 (Open with) -> 选择 Velo -> 全部更改… (Change All…)"
