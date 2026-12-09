#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
if [[ ! "$VERSION" =~ ^[0-9]+(\.[0-9]+){0,2}$ ]]; then
    echo "Invalid macOS bundle version: $VERSION" >&2
    exit 1
fi
ARCH="$(uname -m)"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$DIST_DIR/Capo.app"
ZIP_NAME="Capo-v${VERSION}-${ARCH}.zip"
DMG_NAME="Capo-v${VERSION}-${ARCH}.dmg"
ZIP_PATH="$DIST_DIR/$ZIP_NAME"
DMG_PATH="$DIST_DIR/$DMG_NAME"
SUMS_PATH="$DIST_DIR/SHA256SUMS.txt"

echo "==> Running clippy & tests..."
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

echo "==> Bundling Capo.app (v${VERSION}, ${ARCH})..."
"$ROOT_DIR/scripts/bundle_app.sh" "$VERSION"

echo "==> Creating ZIP archive ($ZIP_NAME)..."
rm -f "$DIST_DIR"/Capo-v*.zip "$DIST_DIR"/Capo-v*.dmg "$SUMS_PATH"
ditto -c -k --keepParent "$APP_DIR" "$ZIP_PATH"

echo "==> Creating DMG installer ($DMG_NAME)..."
rm -f "$DMG_PATH"
DMG_STAGE="$(mktemp -d /tmp/capo_dmg_XXXXXX)"
trap 'rm -rf "$DMG_STAGE"' EXIT
cp -R "$APP_DIR" "$DMG_STAGE/Capo.app"
ln -s /Applications "$DMG_STAGE/Applications"
hdiutil create \
    -volname "Capo ${VERSION}" \
    -srcfolder "$DMG_STAGE" \
    -ov \
    -format UDZO \
    "$DMG_PATH" >/dev/null

echo "==> Computing SHA256 checksums..."
(cd "$DIST_DIR" && shasum -a 256 "$ZIP_NAME" "$DMG_NAME" > "$SUMS_PATH")

echo ""
echo "Release artifacts ready:"
cat "$SUMS_PATH"
