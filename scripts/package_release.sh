#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
ARCH="$(uname -m)"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/MistHub.app"
ZIP_NAME="MistHub-v${VERSION}-${ARCH}.zip"
DMG_NAME="MistHub-v${VERSION}-${ARCH}.dmg"
ZIP_PATH="$DIST_DIR/$ZIP_NAME"
DMG_PATH="$DIST_DIR/$DMG_NAME"
SUMS_PATH="$DIST_DIR/SHA256SUMS.txt"

echo "==> Running strict clippy & unit tests..."
cargo clippy --all-targets -- -D warnings
cargo test

echo "==> Bundling MistHub.app (v${VERSION}, ${ARCH})..."
"$ROOT_DIR/scripts/bundle_app.sh"

/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "$APP_DIR/Contents/Info.plist"

SIGN_IDENTITY="${CODESIGN_IDENTITY:--}"
SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
if [[ "$SIGN_IDENTITY" != "-" ]]; then
    SIGN_ARGS+=(--options runtime --timestamp)
fi
codesign "${SIGN_ARGS[@]}" "$APP_DIR/Contents/MacOS/misthub"
codesign "${SIGN_ARGS[@]}" "$APP_DIR"

plutil -lint "$APP_DIR/Contents/Info.plist"
codesign --verify --deep --strict "$APP_DIR"

echo "==> Creating ZIP archive ($ZIP_NAME)..."
rm -f "$DIST_DIR"/MistHub-v*.zip "$DIST_DIR"/MistHub-v*.dmg "$SUMS_PATH"
ditto -c -k --keepParent "$APP_DIR" "$ZIP_PATH"

echo "==> Creating DMG installer ($DMG_NAME)..."
DMG_STAGE="$(mktemp -d /tmp/misthub_dmg_XXXXXX)"
trap 'rm -rf "$DMG_STAGE"' EXIT
cp -R "$APP_DIR" "$DMG_STAGE/MistHub.app"
ln -s /Applications "$DMG_STAGE/Applications"
hdiutil create \
    -volname "MistHub ${VERSION}" \
    -srcfolder "$DMG_STAGE" \
    -ov \
    -format UDZO \
    "$DMG_PATH" >/dev/null

echo "==> Computing SHA256 checksums..."
(cd "$DIST_DIR" && shasum -a 256 "$ZIP_NAME" "$DMG_NAME" > "$SUMS_PATH")
cat "$SUMS_PATH"
