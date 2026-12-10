#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
source "$ROOT_DIR/scripts/macos_target.sh"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
APP_DIR="$DIST_DIR/Meno.app"
APPEX_DIR="$APP_DIR/Contents/PlugIns/MenoFinderSync.appex"
ZIP_NAME="Meno-v${VERSION}-${MACOS_ARCH}.zip"
DMG_NAME="Meno-v${VERSION}-${MACOS_ARCH}.dmg"
ZIP_PATH="$DIST_DIR/$ZIP_NAME"
DMG_PATH="$DIST_DIR/$DMG_NAME"
SUMS_PATH="$DIST_DIR/SHA256SUMS.txt"

echo "==> Running native clippy and tests..."
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

echo "==> Bundling Meno.app (v${VERSION}, ${MACOS_ARCH})..."
"$ROOT_DIR/scripts/bundle_app.sh"

# Sync Info.plist versions in both main app and FinderSync extension, then re-sign inside-out
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "$APP_DIR/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "$APPEX_DIR/Contents/Info.plist"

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

plutil -lint "$APP_DIR/Contents/Info.plist"
plutil -lint "$APPEX_DIR/Contents/Info.plist"
codesign --verify --deep --strict "$APP_DIR"

echo "==> Creating ZIP archive ($ZIP_NAME)..."
rm -f "$DIST_DIR"/Meno-v*.zip "$DIST_DIR"/Meno-v*.dmg "$SUMS_PATH"
ditto -c -k --keepParent "$APP_DIR" "$ZIP_PATH"

echo "==> Creating DMG installer ($DMG_NAME)..."
DMG_STAGE="$(mktemp -d /tmp/meno_dmg_XXXXXX)"
trap 'rm -rf "$DMG_STAGE"' EXIT
cp -R "$APP_DIR" "$DMG_STAGE/Meno.app"
ln -s /Applications "$DMG_STAGE/Applications"
hdiutil create \
    -volname "Meno ${VERSION}" \
    -srcfolder "$DMG_STAGE" \
    -ov \
    -format UDZO \
    "$DMG_PATH" >/dev/null

echo "==> Computing SHA256 checksums..."
(cd "$DIST_DIR" && shasum -a 256 "$ZIP_NAME" "$DMG_NAME" > "$SUMS_PATH")
cat "$SUMS_PATH"
