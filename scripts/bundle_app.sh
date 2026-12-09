#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
APP_NAME="Meno.app"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/$APP_NAME"
APPEX_DIR="$APP_DIR/Contents/PlugIns/MenoFinderSync.appex"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"

cd "$ROOT_DIR"

# Guarantee macOS 13 (Ventura)+ compatibility even when building on newer macOS SDKs
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"

echo "==> Building Meno main binary & Rust extension staticlib (release, MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
cargo build --release --lib --bin meno

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
mkdir -p "$APPEX_DIR/Contents/MacOS"

cp "$ROOT_DIR/target/release/meno" "$APP_DIR/Contents/MacOS/meno"
chmod +x "$APP_DIR/Contents/MacOS/meno"
cp "$ROOT_DIR/assets/Info.plist" "$APP_DIR/Contents/Info.plist"
ICON_SRC="$ROOT_DIR/assets/icon_source.jpg"
if [[ -f "$ICON_SRC" ]] && { [[ ! -f "$ICON_PATH" ]] || [[ "$ICON_SRC" -nt "$ICON_PATH" ]]; }; then
    echo "==> Generating HIG AppIcon.icns from assets/icon_source.jpg..."
    python3 "$ROOT_DIR/scripts/generate_icon.py" "$ICON_PATH" "$ICON_SRC"
fi
if [[ -f "$ICON_PATH" ]]; then
    cp "$ICON_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"
fi

echo "==> Compiling MenoFinderSync.appex (MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
clang -O2 -fobjc-arc -fapplication-extension \
    -mmacosx-version-min="${MACOSX_DEPLOYMENT_TARGET}" \
    -I"$ROOT_DIR/extension" \
    "$ROOT_DIR/extension/MenoFinderSync.m" \
    "$ROOT_DIR/target/release/libmeno.a" \
    -framework Foundation \
    -framework AppKit \
    -framework FinderSync \
    -framework UniformTypeIdentifiers \
    -Wl,-dead_strip \
    -o "$APPEX_DIR/Contents/MacOS/MenoFinderSync"
strip -x "$APPEX_DIR/Contents/MacOS/MenoFinderSync"
chmod +x "$APPEX_DIR/Contents/MacOS/MenoFinderSync"
cp "$ROOT_DIR/assets/Extension-Info.plist" "$APPEX_DIR/Contents/Info.plist"

DEFAULT_SELF_SIGNED_ID="MistRipple Code Signing"
if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
    SIGN_IDENTITY="$CODESIGN_IDENTITY"
elif security find-identity -v -p codesigning 2>/dev/null | grep -Fq "\"${DEFAULT_SELF_SIGNED_ID}\""; then
    SIGN_IDENTITY="$DEFAULT_SELF_SIGNED_ID"
else
    SIGN_IDENTITY="-"
fi
BASE_SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
if [[ "$SIGN_IDENTITY" == "Developer ID Application:"* ]]; then
    BASE_SIGN_ARGS+=(--options runtime --timestamp)
elif [[ "$SIGN_IDENTITY" != "-" ]]; then
    BASE_SIGN_ARGS+=(--timestamp=none)
fi

echo "==> Code signing $APP_DIR (inside-out: .appex first, outer .app last, identity: $SIGN_IDENTITY)..."
codesign "${BASE_SIGN_ARGS[@]}" \
    --identifier "dev.meno.app.finder-sync" \
    --entitlements "$ROOT_DIR/assets/Extension.entitlements" \
    "$APPEX_DIR/Contents/MacOS/MenoFinderSync"
codesign "${BASE_SIGN_ARGS[@]}" \
    --identifier "dev.meno.app.finder-sync" \
    --entitlements "$ROOT_DIR/assets/Extension.entitlements" \
    "$APPEX_DIR"
codesign "${BASE_SIGN_ARGS[@]}" --identifier "dev.meno.app" "$APP_DIR/Contents/MacOS/meno"
codesign "${BASE_SIGN_ARGS[@]}" --identifier "dev.meno.app" "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

BIN_SIZE=$(du -sh "$APP_DIR/Contents/MacOS/meno" | awk '{print $1}')
EXT_SIZE=$(du -sh "$APPEX_DIR/Contents/MacOS/MenoFinderSync" | awk '{print $1}')
APP_SIZE=$(du -sh "$APP_DIR" | awk '{print $1}')
echo "Built: $APP_DIR (main: $BIN_SIZE, appex: $EXT_SIZE, bundle: $APP_SIZE)"
