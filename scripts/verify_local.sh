#!/bin/bash
# Validate the exact local artifacts. Does not install or publish anything.
set -euo pipefail
cd "$(dirname "$0")/.."
APP=dist/Tido.app
PLIST="$APP/Contents/Info.plist"
BIN="$APP/Contents/MacOS/tido"
VERSION="$(plutil -extract CFBundleShortVersionString raw "$PLIST")"
BUILD="$(plutil -extract CFBundleVersion raw "$PLIST")"
ZIP="Tido-v${VERSION}-arm64.zip"
DMG="Tido-v${VERSION}-arm64.dmg"
plutil -lint "$PLIST"
test "$(plutil -extract CFBundleIdentifier raw "$PLIST")" = dev.tido.app
test "$VERSION" = "$(awk -F'"' '/^version = /{print $2;exit}' Cargo.toml)"
test "$(lipo -archs "$BIN")" = arm64
test "$(xcrun vtool -show-build "$BIN" | awk '/minos/{print $2}')" = 13.0
codesign --verify --deep --strict "$APP"
codesign -dv --verbose=2 "$APP"
codesign -dr - "$APP"
otool -L "$BIN"
(cd dist && shasum -a 256 -c SHA256SUMS.txt)
hdiutil verify "dist/$DMG"
TMP="$(mktemp -d)"
cleanup() {
  if [[ -d "$TMP/mount/Tido.app" ]]; then
    hdiutil detach "$TMP/mount" || return
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT
mkdir -p "$TMP/mount" "$TMP/zip"
hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$TMP/mount" "dist/$DMG"
ditto -x -k "dist/$ZIP" "$TMP/zip"
for source in mount zip; do
  copy="$TMP/$source/Tido.app"
  codesign --verify --deep --strict "$copy"
  cmp "$BIN" "$copy/Contents/MacOS/tido"
  cmp "$PLIST" "$copy/Contents/Info.plist"
  cmp assets/AppIcon.icns "$copy/Contents/Resources/AppIcon.icns"
  test ! -e "$copy/Contents/MacOS/tido-sign"
done
test "$(readlink "$TMP/mount/Applications")" = /Applications
if [[ -f "${TIDO_UPDATE_KEY:-$HOME/.config/tido/update_signing.key}" ]]; then
  cargo run --locked --quiet --bin tido-sign -- sign \
    --key "${TIDO_UPDATE_KEY:-$HOME/.config/tido/update_signing.key}" \
    --version "$VERSION" --build "$BUILD" --arch arm64 --min-macos 13.0 \
    --url "https://github.com/MistRipple/tido-releases/releases/download/v$VERSION/$ZIP" \
    --zip "dist/$ZIP" --notes "Tido $VERSION · 本地磁盘分析与安全清理 / Disk analysis and cleanup" --out dist/latest.json
fi
