#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
source "$ROOT_DIR/scripts/macos_target.sh"
APP_DIR="$DIST_DIR/Meno.app"
APPEX_DIR="$APP_DIR/Contents/PlugIns/MenoFinderSync.appex"
APP_BIN="$APP_DIR/Contents/MacOS/meno"
APPEX_BIN="$APPEX_DIR/Contents/MacOS/MenoFinderSync"
ICON_PATH="$ROOT_DIR/assets/AppIcon.icns"

cd "$ROOT_DIR"

# Cargo and the bundle must agree on the output root, including relative overrides.
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
case "$TARGET_DIR" in
    /*) ;;
    *) TARGET_DIR="$ROOT_DIR/$TARGET_DIR" ;;
esac
RUST_RELEASE_DIR="$TARGET_DIR/$RUST_TARGET/release"

echo "==> Building Meno and the extension static library ($RUST_TARGET, macOS $MACOSX_DEPLOYMENT_TARGET)..."
cargo build --locked --release --target "$RUST_TARGET" --target-dir "$TARGET_DIR" --lib --bin meno

echo "==> Assembling $APP_DIR..."
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
mkdir -p "$APPEX_DIR/Contents/MacOS"

cp "$RUST_RELEASE_DIR/meno" "$APP_BIN"
chmod +x "$APP_BIN"
cp "$ROOT_DIR/assets/Info.plist" "$APP_DIR/Contents/Info.plist"
ICON_SRC="$ROOT_DIR/assets/icon_source.jpg"
if [[ -f "$ICON_SRC" ]] && { [[ ! -f "$ICON_PATH" ]] || [[ "$ICON_SRC" -nt "$ICON_PATH" ]]; }; then
    echo "==> Generating HIG AppIcon.icns from assets/icon_source.jpg..."
    python3 "$ROOT_DIR/scripts/generate_icon.py" "$ICON_PATH" "$ICON_SRC"
fi
if [[ -f "$ICON_PATH" ]]; then
    cp "$ICON_PATH" "$APP_DIR/Contents/Resources/AppIcon.icns"
fi

echo "==> Compiling MenoFinderSync.appex ($MACOS_ARCH, macOS $MACOSX_DEPLOYMENT_TARGET)..."
clang -O2 -fobjc-arc -fapplication-extension \
    -arch "$MACOS_ARCH" -mmacosx-version-min="$MACOSX_DEPLOYMENT_TARGET" \
    -I"$ROOT_DIR/extension" \
    "$ROOT_DIR/extension/MenoFinderSync.m" \
    "$RUST_RELEASE_DIR/libmeno.a" \
    -framework Foundation \
    -framework AppKit \
    -framework FinderSync \
    -framework UniformTypeIdentifiers \
    -Wl,-dead_strip \
    -o "$APPEX_BIN"
strip -x "$APPEX_BIN"
chmod +x "$APPEX_BIN"
cp "$ROOT_DIR/assets/Extension-Info.plist" "$APPEX_DIR/Contents/Info.plist"

for binary in "$APP_BIN" "$APPEX_BIN"; do
    actual_arch="$(lipo -archs "$binary")"
    if [[ "$actual_arch" != "$MACOS_ARCH" ]]; then
        echo "ERROR: $binary has architecture $actual_arch, expected $MACOS_ARCH" >&2
        exit 1
    fi
    min_macos="$(otool -l "$binary" | awk '$1 == "minos" { print $2 }')"
    if [[ "$min_macos" != "$MACOSX_DEPLOYMENT_TARGET" ]]; then
        echo "ERROR: $binary targets macOS $min_macos, expected $MACOSX_DEPLOYMENT_TARGET" >&2
        exit 1
    fi
    echo "Verified: ${binary##*/} ($actual_arch, macOS $min_macos)"
done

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
    "$APPEX_BIN"
codesign "${BASE_SIGN_ARGS[@]}" \
    --identifier "dev.meno.app.finder-sync" \
    --entitlements "$ROOT_DIR/assets/Extension.entitlements" \
    "$APPEX_DIR"
codesign "${BASE_SIGN_ARGS[@]}" --identifier "dev.meno.app" "$APP_BIN"
codesign "${BASE_SIGN_ARGS[@]}" --identifier "dev.meno.app" "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

BIN_SIZE=$(du -sh "$APP_BIN" | awk '{print $1}')
EXT_SIZE=$(du -sh "$APPEX_BIN" | awk '{print $1}')
APP_SIZE=$(du -sh "$APP_DIR" | awk '{print $1}')
echo "Built: $APP_DIR (main: $BIN_SIZE, appex: $EXT_SIZE, bundle: $APP_SIZE)"
