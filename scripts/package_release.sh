#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
ARCH="$(uname -m)"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/Pano.app"
ZIP_NAME="Pano-v${VERSION}-${ARCH}.zip"
DMG_NAME="Pano-v${VERSION}-${ARCH}.dmg"
ZIP_PATH="$DIST_DIR/$ZIP_NAME"
DMG_PATH="$DIST_DIR/$DMG_NAME"
SUMS_PATH="$DIST_DIR/SHA256SUMS.txt"

echo "==> Running tests..."
cargo test

echo "==> Bundling Pano.app (v${VERSION}, ${ARCH})..."
"$ROOT_DIR/scripts/bundle_app.sh"

# Sync Info.plist version in the built bundle and re-sign inside-out (no deprecated --deep)
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "$APP_DIR/Contents/Info.plist"
plutil -lint "$APP_DIR/Contents/Info.plist"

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
codesign "${SIGN_ARGS[@]}" "$APP_DIR/Contents/MacOS/pano"
codesign "${SIGN_ARGS[@]}" "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

echo "==> Creating ZIP archive ($ZIP_NAME)..."
rm -f "$ZIP_PATH"
ditto -c -k --keepParent "$APP_DIR" "$ZIP_PATH"

echo "==> Creating DMG installer ($DMG_NAME)..."
rm -f "$DMG_PATH"
DMG_STAGE="$(mktemp -d /tmp/pano_dmg_XXXXXX)"
trap 'rm -rf "$DMG_STAGE"' EXIT
cp -R "$APP_DIR" "$DMG_STAGE/Pano.app"
ln -s /Applications "$DMG_STAGE/Applications"
hdiutil create \
    -volname "Pano ${VERSION}" \
    -srcfolder "$DMG_STAGE" \
    -ov \
    -format UDZO \
    "$DMG_PATH" >/dev/null

echo "==> Computing SHA256 checksums..."
(cd "$DIST_DIR" && shasum -a 256 "$ZIP_NAME" "$DMG_NAME" > "$SUMS_PATH")

echo ""
echo "Release artifacts ready:"
cat "$SUMS_PATH"
