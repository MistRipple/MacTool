#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
TAG="v${VERSION}"
MAIN_REPO="${MAIN_REPO:-MistRipple/Reko}"
DIST_REPO="${DIST_REPO:-MistRipple/reko-releases}"
TAP_REPO="${TAP_REPO:-MistRipple/homebrew-tap}"
ARCH="$(uname -m)"
ZIP_NAME="Reko-v${VERSION}-${ARCH}.zip"
DMG_NAME="Reko-v${VERSION}-${ARCH}.dmg"
DIST_DIR="$ROOT_DIR/dist"
MANIFEST_PATH="$DIST_DIR/latest.json"
UPDATE_KEY="${REKO_UPDATE_KEY:-$HOME/.config/reko/update_signing.key}"
RELEASE_NOTES="${REKO_RELEASE_NOTES:-Reko ${TAG} 常规优化与问题修复。}"

if [[ "${SKIP_UPDATE_MANIFEST:-0}" != "1" ]]; then
    if [[ ! -f "$UPDATE_KEY" ]]; then
        echo "ERROR: Missing Ed25519 release signing key at $UPDATE_KEY" >&2
        echo "Restore the offline key matching Reko's embedded public key, or set REKO_UPDATE_KEY to its path." >&2
        exit 1
    fi
    cargo run --quiet --bin reko-sign -- check-key --key "$UPDATE_KEY"
fi

"$ROOT_DIR/scripts/package_release.sh" "$VERSION"

ZIP_SHA="$(shasum -a 256 "$DIST_DIR/$ZIP_NAME" | awk '{print $1}')"
RELEASE_FILES=(
    "$DIST_DIR/$ZIP_NAME"
    "$DIST_DIR/$DMG_NAME"
    "$DIST_DIR/SHA256SUMS.txt"
)

if [[ "${SKIP_UPDATE_MANIFEST:-0}" != "1" ]]; then
    PLIST="$DIST_DIR/Reko.app/Contents/Info.plist"
    BUILD_NUM="$(plutil -extract CFBundleVersion raw "$PLIST")"
    MIN_MACOS="$(plutil -extract LSMinimumSystemVersion raw "$PLIST")"
    echo "==> Signing in-app update manifest (latest.json, build ${BUILD_NUM})..."
    cargo run --quiet --bin reko-sign -- sign \
        --key "$UPDATE_KEY" \
        --version "$VERSION" \
        --build "$BUILD_NUM" \
        --arch "$ARCH" \
        --min-macos "$MIN_MACOS" \
        --url "https://github.com/${DIST_REPO}/releases/download/${TAG}/${ZIP_NAME}" \
        --zip "$DIST_DIR/$ZIP_NAME" \
        --notes "$RELEASE_NOTES" \
        --out "$MANIFEST_PATH"
    RELEASE_FILES+=("$MANIFEST_PATH")
fi

echo "==> Ensuring git tag $TAG exists on origin..."
if ! git rev-parse "$TAG" >/dev/null 2>&1; then
    git tag -a "$TAG" -m "Release $TAG"
fi
git push origin "$TAG"

echo "==> Publishing GitHub Release $TAG on private source repo $MAIN_REPO..."
if gh release view "$TAG" --repo "$MAIN_REPO" >/dev/null 2>&1; then
    gh release upload "$TAG" "${RELEASE_FILES[@]}" --repo "$MAIN_REPO" --clobber
else
    gh release create "$TAG" "${RELEASE_FILES[@]}" \
        --repo "$MAIN_REPO" \
        --title "Reko $TAG" \
        --generate-notes
fi

echo "==> Publishing public Release $TAG on $DIST_REPO..."
if gh release view "$TAG" --repo "$DIST_REPO" >/dev/null 2>&1; then
    gh release upload "$TAG" "${RELEASE_FILES[@]}" --repo "$DIST_REPO" --clobber
else
    gh release create "$TAG" "${RELEASE_FILES[@]}" \
        --repo "$DIST_REPO" \
        --title "Reko $TAG" \
        --notes "${RELEASE_NOTES}"
fi

echo "==> Updating Casks/reko.rb in pure index repo $TAP_REPO..."
CASK_CONTENT=$(cat <<EOF
cask "reko" do
  version "${VERSION}"
  sha256 "${ZIP_SHA}"

  url "https://github.com/${DIST_REPO}/releases/download/v#{version}/Reko-v#{version}-arm64.zip"
  name "Reko"
  desc "Native macOS clipboard history manager with offline Vision OCR in pure Rust"
  homepage "https://github.com/${DIST_REPO}"

  depends_on macos: :ventura
  depends_on arch: :arm64

  app "Reko.app"

  zap trash: [
    "~/Library/Application Support/Reko",
    "~/Library/LaunchAgents/dev.reko.app.plist",
    "~/Library/Preferences/dev.reko.app.plist",
  ]

  caveats <<~EOS
    Reko is currently not Apple-notarized (signed with MistRipple self-signed certificate).
    After installing or upgrading, clear macOS quarantine before first launch:
      xattr -dr com.apple.quarantine /Applications/Reko.app
  EOS
end
EOF
)

ENCODED_CASK="$(printf '%s\n' "$CASK_CONTENT" | base64 | tr -d '\n')"
EXISTING_SHA="$(gh api "repos/${TAP_REPO}/contents/Casks/reko.rb" --jq '.sha' 2>/dev/null || true)"

if [[ -n "$EXISTING_SHA" ]]; then
    gh api --method PUT "repos/${TAP_REPO}/contents/Casks/reko.rb" \
        -f message="chore(reko): bump cask to ${VERSION}" \
        -f content="$ENCODED_CASK" \
        -f sha="$EXISTING_SHA" >/dev/null
else
    gh api --method PUT "repos/${TAP_REPO}/contents/Casks/reko.rb" \
        -f message="feat(reko): add Reko ${VERSION} cask" \
        -f content="$ENCODED_CASK" >/dev/null
fi

echo ""
echo "Published Reko ${TAG} to ${DIST_REPO} and updated ${TAP_REPO} (sha256: ${ZIP_SHA})."
echo "Install via Homebrew (Homebrew 7+):"
echo "  brew tap MistRipple/tap"
echo "  brew trust --cask mistripple/tap/reko"
echo "  brew install --cask MistRipple/tap/reko"
echo "  xattr -dr com.apple.quarantine /Applications/Reko.app"
