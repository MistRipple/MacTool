#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"
source "$ROOT_DIR/scripts/macos_build_config.sh"

APP_DIR="$DIST_DIR/Zipo.app"
APPEX_DIR="$APP_DIR/Contents/PlugIns/ZipoFinderSync.appex"
APPEX_BIN="$APPEX_DIR/Contents/MacOS/ZipoFinderSync"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"
RUST_RELEASE_DIR="$CARGO_TARGET_DIR/$RUST_TARGET/release"

verify_executable() {
    local binary="$1" arch min_macos
    arch="$(lipo -archs "$binary")"
    if [[ "$arch" != "$MACOS_ARCH" ]]; then
        printf 'Expected %s, found %s in %s\n' "$MACOS_ARCH" "$arch" "$binary" >&2
        exit 1
    fi
    min_macos="$(otool -l "$binary" | awk '$1 == "minos" { print $2 }')"
    if [[ "$min_macos" != "$MACOSX_DEPLOYMENT_TARGET" ]]; then
        printf 'Expected macOS deployment target %s, found %s in %s\n' \
            "$MACOSX_DEPLOYMENT_TARGET" "$min_macos" "$binary" >&2
        exit 1
    fi
}

echo "==> Building Zipo main binary & Rust extension staticlib ($RUST_TARGET, macOS ${MACOSX_DEPLOYMENT_TARGET}+)..."
cargo build --locked --release --target "$RUST_TARGET" --lib --bin zipo
verify_executable "$RUST_RELEASE_DIR/zipo"

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
mkdir -p "$APPEX_DIR/Contents/MacOS"

cp "$RUST_RELEASE_DIR/zipo" "$APP_DIR/Contents/MacOS/zipo"
chmod +x "$APP_DIR/Contents/MacOS/zipo"
cp "$ROOT_DIR/assets/Info.plist" "$APP_DIR/Contents/Info.plist"

ICON_SRC="$ROOT_DIR/assets/icon_source.jpg"
if [[ -f "$ICON_SRC" ]] && { [[ ! -f "$ICON_PATH" ]] || [[ "$ICON_SRC" -nt "$ICON_PATH" ]]; }; then
    echo "==> Generating HIG AppIcon.icns from assets/icon_source.jpg..."
    python3 "$ROOT_DIR/scripts/generate_icon.py" "$ICON_PATH" "$ICON_SRC"
fi
if [[ -f "$ICON_PATH" ]]; then
    cp "$ICON_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"
fi

echo "==> Compiling standalone ZipoFinderSync.appex (MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
clang -arch "$MACOS_ARCH" -O2 -fobjc-arc -fapplication-extension \
    -mmacosx-version-min="${MACOSX_DEPLOYMENT_TARGET}" \
    -I"$ROOT_DIR/extension" \
    "$ROOT_DIR/extension/ZipoFinderSync.m" \
    "$RUST_RELEASE_DIR/libzipo.a" \
    -lc++ \
    -framework Foundation \
    -framework AppKit \
    -framework FinderSync \
    -Wl,-dead_strip \
    -o "$APPEX_BIN"
strip -x "$APPEX_BIN"
chmod +x "$APPEX_BIN"
verify_executable "$APPEX_BIN"
cp "$ROOT_DIR/assets/Extension-Info.plist" "$APPEX_DIR/Contents/Info.plist"

if [[ -n "${1:-}" ]]; then
    plutil -replace CFBundleShortVersionString -string "$1" "$APP_DIR/Contents/Info.plist"
    plutil -replace CFBundleShortVersionString -string "$1" "$APPEX_DIR/Contents/Info.plist"
fi
plutil -lint "$APP_DIR/Contents/Info.plist" >/dev/null
plutil -lint "$APPEX_DIR/Contents/Info.plist" >/dev/null

# Inside-out code signing (avoid deprecated --deep).
# Prefers dedicated "MistRipple Code Signing" cert when available, falling back to ad-hoc ("-").
# Never wildcard-match third-party Developer ID Application certs.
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
    --identifier "dev.zipo.app.finder-sync" \
    --entitlements "$ROOT_DIR/assets/Extension.entitlements" \
    "$APPEX_DIR/Contents/MacOS/ZipoFinderSync"
codesign "${BASE_SIGN_ARGS[@]}" \
    --identifier "dev.zipo.app.finder-sync" \
    --entitlements "$ROOT_DIR/assets/Extension.entitlements" \
    "$APPEX_DIR"
codesign "${BASE_SIGN_ARGS[@]}" --identifier "dev.zipo.app" "$APP_DIR/Contents/MacOS/zipo"
codesign "${BASE_SIGN_ARGS[@]}" --identifier "dev.zipo.app" "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

BIN_SIZE=$(du -sh "$APP_DIR/Contents/MacOS/zipo" | awk '{print $1}')
EXT_SIZE=$(du -sh "$APPEX_DIR/Contents/MacOS/ZipoFinderSync" | awk '{print $1}')
APP_SIZE=$(du -sh "$APP_DIR" | awk '{print $1}')
echo "Built: $APP_DIR (main: $BIN_SIZE, appex: $EXT_SIZE, bundle: $APP_SIZE)"
