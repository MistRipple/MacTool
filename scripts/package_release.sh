#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
ARCH="$(uname -m)"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/Zipo.app"
ZIP_NAME="Zipo-v${VERSION}-${ARCH}.zip"
DMG_NAME="Zipo-v${VERSION}-${ARCH}.dmg"
ZIP_PATH="$DIST_DIR/$ZIP_NAME"
DMG_PATH="$DIST_DIR/$DMG_NAME"
SUMS_PATH="$DIST_DIR/SHA256SUMS.txt"

echo "==> Running strict clippy & tests..."
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
cargo clippy --all-targets -- -D warnings
cargo test

echo "==> Bundling Zipo.app (v${VERSION}, ${ARCH})..."
"$ROOT_DIR/scripts/bundle_app.sh" "$VERSION"

echo "==> Creating ZIP archive ($ZIP_NAME)..."
rm -f "$DIST_DIR"/Zipo-v*.zip "$DIST_DIR"/Zipo-v*.dmg "$SUMS_PATH"
ditto -c -k --keepParent "$APP_DIR" "$ZIP_PATH"

echo "==> Creating DMG installer ($DMG_NAME)..."
DMG_STAGE="$(mktemp -d /tmp/zipo_dmg_XXXXXX)"
trap 'rm -rf "$DMG_STAGE"' EXIT
cp -R "$APP_DIR" "$DMG_STAGE/Zipo.app"
ln -s /Applications "$DMG_STAGE/Applications"
hdiutil create \
    -volname "Zipo ${VERSION}" \
    -srcfolder "$DMG_STAGE" \
    -ov \
    -format UDZO \
    "$DMG_PATH" >/dev/null

echo "==> Computing SHA256 checksums..."
(cd "$DIST_DIR" && shasum -a 256 "$ZIP_NAME" "$DMG_NAME" > "$SUMS_PATH")
cat "$SUMS_PATH"
