#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
ARCH="$(uname -m)"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/Tido.app"
ZIP_NAME="Tido-v${VERSION}-${ARCH}.zip"
DMG_NAME="Tido-v${VERSION}-${ARCH}.dmg"
ZIP_PATH="$DIST_DIR/$ZIP_NAME"
DMG_PATH="$DIST_DIR/$DMG_NAME"
SUMS_PATH="$DIST_DIR/SHA256SUMS.txt"

if [[ "$ARCH" != "arm64" ]]; then
    echo "Tido publishes arm64 archives for the arm64 Homebrew Cask." >&2
    exit 1
fi

cargo run --quiet --locked --bin tido-sign -- validate-version "$VERSION"

echo "==> Running strict clippy & tests..."
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

echo "==> Bundling Tido.app (v${VERSION}, ${ARCH})..."
"$ROOT_DIR/scripts/bundle_app.sh" "$VERSION"
if [[ "$(lipo -archs "$APP_DIR/Contents/MacOS/tido")" != "$ARCH" ]]; then
    echo "Release executable architecture differs from archive and Homebrew Cask architecture." >&2
    exit 1
fi

MIN_MACOS="$(plutil -extract LSMinimumSystemVersion raw "$APP_DIR/Contents/Info.plist")"
BUILT_MIN_MACOS="$(xcrun vtool -show-build "$APP_DIR/Contents/MacOS/tido" | awk '/minos/ {print $2}')"
normalize_macos() {
    local value="${1%.0}"
    printf '%s\n' "${value%.0}"
}
if [[ -z "$BUILT_MIN_MACOS" || "$(normalize_macos "$BUILT_MIN_MACOS")" != "$(normalize_macos "$MIN_MACOS")" ]]; then
    echo "Executable requires macOS $BUILT_MIN_MACOS but Info.plist declares $MIN_MACOS." >&2
    exit 1
fi

echo "==> Creating ZIP archive ($ZIP_NAME)..."
rm -f "$DIST_DIR"/Tido-v*.zip "$DIST_DIR"/Tido-v*.dmg "$SUMS_PATH" "$DIST_DIR/latest.json"
ditto -c -k --keepParent "$APP_DIR" "$ZIP_PATH"

echo "==> Creating DMG installer ($DMG_NAME)..."
DMG_STAGE="$(mktemp -d /tmp/tido_dmg_XXXXXX)"
trap 'rm -rf "$DMG_STAGE"' EXIT
cp -R "$APP_DIR" "$DMG_STAGE/Tido.app"
ln -s /Applications "$DMG_STAGE/Applications"
hdiutil create \
    -volname "Tido ${VERSION}" \
    -srcfolder "$DMG_STAGE" \
    -ov \
    -format UDZO \
    "$DMG_PATH" >/dev/null

echo "==> Computing SHA256 checksums..."
(cd "$DIST_DIR" && shasum -a 256 "$ZIP_NAME" "$DMG_NAME" > "$SUMS_PATH")
cat "$SUMS_PATH"
