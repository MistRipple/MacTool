#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
ARCH="${MACOS_ARCH-$(uname -m)}"
case "$ARCH" in
    arm64) DIST_DIR="$ROOT_DIR/dist" ;;
    x86_64) DIST_DIR="$ROOT_DIR/dist/x86_64" ;;
    *) echo "Unsupported macOS architecture: $ARCH" >&2; exit 1 ;;
esac
APP_DIR="$DIST_DIR/MistHub.app"
ZIP_NAME="MistHub-v${VERSION}-${ARCH}.zip"
DMG_NAME="MistHub-v${VERSION}-${ARCH}.dmg"
ZIP_PATH="$DIST_DIR/$ZIP_NAME"
DMG_PATH="$DIST_DIR/$DMG_NAME"
SUMS_PATH="$DIST_DIR/SHA256SUMS.txt"

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
echo "==> Running native clippy & unit tests ($(uname -m))..."
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

echo "==> Bundling MistHub.app (v${VERSION}, ${ARCH})..."
MACOS_ARCH="$ARCH" "$ROOT_DIR/scripts/bundle_app.sh"

/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${VERSION}" "$APP_DIR/Contents/Info.plist"

if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
    SIGN_IDENTITY="$CODESIGN_IDENTITY"
else
    DETECTED_ID="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Developer ID Application:/ { print $2; exit }')"
    SIGN_IDENTITY="${DETECTED_ID:--}"
fi
SIGN_ARGS=(--force --sign "$SIGN_IDENTITY")
if [[ "$SIGN_IDENTITY" != "-" ]]; then
    SIGN_ARGS+=(--options runtime --timestamp)
fi
codesign "${SIGN_ARGS[@]}" "$APP_DIR/Contents/MacOS/misthub"
codesign "${SIGN_ARGS[@]}" "$APP_DIR"

plutil -lint "$APP_DIR/Contents/Info.plist"
codesign --verify --deep --strict "$APP_DIR"

NOTARY_PROFILE="${MISTHUB_NOTARY_PROFILE:-misthub-notary}"
NOTARY_KEYCHAIN="${MISTHUB_NOTARY_KEYCHAIN:-$HOME/Library/Keychains/login.keychain-db}"
DO_NOTARIZE=0
if [[ "$SIGN_IDENTITY" != "-" && "${SKIP_NOTARIZATION:-0}" != "1" ]]; then
    DO_NOTARIZE=1
fi

rm -f "$DIST_DIR"/MistHub-v*.zip "$DIST_DIR"/MistHub-v*.dmg "$SUMS_PATH"

if [[ "$DO_NOTARIZE" == "1" ]]; then
    echo "==> Submitting MistHub.app to Apple Notarization (profile: $NOTARY_PROFILE)..."
    NOTARY_APP_ZIP="$(mktemp -u /tmp/misthub_notary_app_XXXXXX).zip"
    ditto -c -k --keepParent "$APP_DIR" "$NOTARY_APP_ZIP"
    xcrun notarytool submit "$NOTARY_APP_ZIP" \
        --keychain-profile "$NOTARY_PROFILE" \
        --keychain "$NOTARY_KEYCHAIN" \
        --wait
    rm -f "$NOTARY_APP_ZIP"

    echo "==> Stapling notarization ticket to MistHub.app..."
    xcrun stapler staple "$APP_DIR"
    xcrun stapler validate "$APP_DIR"
    spctl --assess --type exec --verbose=4 "$APP_DIR"
fi

echo "==> Creating ZIP archive ($ZIP_NAME)..."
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

if [[ "$DO_NOTARIZE" == "1" ]]; then
    echo "==> Signing & notarizing DMG installer ($DMG_NAME)..."
    codesign --force --sign "$SIGN_IDENTITY" --timestamp "$DMG_PATH"
    xcrun notarytool submit "$DMG_PATH" \
        --keychain-profile "$NOTARY_PROFILE" \
        --keychain "$NOTARY_KEYCHAIN" \
        --wait
    xcrun stapler staple "$DMG_PATH"
    xcrun stapler validate "$DMG_PATH"
fi

echo "==> Computing SHA256 checksums..."
(cd "$DIST_DIR" && shasum -a 256 "$ZIP_NAME" "$DMG_NAME" > "$SUMS_PATH")
cat "$SUMS_PATH"
