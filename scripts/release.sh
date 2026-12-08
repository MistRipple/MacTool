#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
TAG="v${VERSION}"
MAIN_REPO="${MAIN_REPO:-MistRipple/MistHub}"
DIST_REPO="${DIST_REPO:-MistRipple/misthub-releases}"
TAP_REPO="${TAP_REPO:-MistRipple/homebrew-tap}"
ARCH="$(uname -m)"
ZIP_NAME="MistHub-v${VERSION}-${ARCH}.zip"
DMG_NAME="MistHub-v${VERSION}-${ARCH}.dmg"
DIST_DIR="$ROOT_DIR/dist"
MANIFEST_PATH="$DIST_DIR/latest.json"
UPDATE_KEY="${MISTHUB_UPDATE_KEY:-$HOME/.config/misthub/update_signing.key}"
BUILD_NUM="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$ROOT_DIR/assets/Info.plist" 2>/dev/null || echo 1)"
RELEASE_NOTES="${MISTHUB_RELEASE_NOTES:-MistHub ${TAG} 常规优化与问题修复。}"

"$ROOT_DIR/scripts/package_release.sh" "$VERSION"

ZIP_SHA="$(shasum -a 256 "$DIST_DIR/$ZIP_NAME" | awk '{print $1}')"
RELEASE_FILES=(
    "$DIST_DIR/$ZIP_NAME"
    "$DIST_DIR/$DMG_NAME"
    "$DIST_DIR/SHA256SUMS.txt"
)

if [[ "${SKIP_UPDATE_MANIFEST:-0}" != "1" ]]; then
    if [[ ! -f "$UPDATE_KEY" ]]; then
        echo "ERROR: Missing Ed25519 update signing key at: $UPDATE_KEY" >&2
        echo "Run: cargo run --bin misthub-sign -- keygen --out $UPDATE_KEY" >&2
        exit 1
    fi
    echo "==> Signing in-app update manifest (latest.json, build ${BUILD_NUM})..."
    cargo run --quiet --bin misthub-sign -- sign \
        --key "$UPDATE_KEY" \
        --version "$VERSION" \
        --build "$BUILD_NUM" \
        --arch "$ARCH" \
        --min-macos "13.0" \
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
        --title "MistHub $TAG" \
        --generate-notes
fi

echo "==> Publishing public Release $TAG on $DIST_REPO..."
if gh release view "$TAG" --repo "$DIST_REPO" >/dev/null 2>&1; then
    gh release upload "$TAG" "${RELEASE_FILES[@]}" --repo "$DIST_REPO" --clobber
else
    gh release create "$TAG" "${RELEASE_FILES[@]}" \
        --repo "$DIST_REPO" \
        --title "MistHub $TAG" \
        --notes "${RELEASE_NOTES}"
fi

echo "==> Updating Casks/misthub.rb in pure index repo $TAP_REPO..."
if spctl --assess --type exec "$DIST_DIR/MistHub.app" >/dev/null 2>&1; then
    CASK_CAVEATS=""
else
    CASK_CAVEATS=$(cat <<'CAVEAT_EOF'

  caveats <<~EOS
    MistHub is currently ad-hoc signed (not Apple-notarized).
    After installing or upgrading, clear macOS quarantine before first launch:
      xattr -dr com.apple.quarantine /Applications/MistHub.app
  EOS
CAVEAT_EOF
)
fi

CASK_CONTENT=$(cat <<EOF
cask "misthub" do
  version "${VERSION}"
  sha256 "${ZIP_SHA}"

  url "https://github.com/${DIST_REPO}/releases/download/v#{version}/MistHub-v#{version}-arm64.zip"
  name "MistHub"
  desc "Lightweight pure-Rust macOS native app store for curated Rust utilities"
  homepage "https://github.com/${DIST_REPO}"

  depends_on macos: :ventura
  depends_on arch: :arm64

  app "MistHub.app"

  zap trash: [
    "~/Library/Application Support/MistHub",
    "~/Library/Preferences/dev.misthub.app.plist",
    "~/Library/Caches/dev.misthub.app",
  ]${CASK_CAVEATS}
end
EOF
)

ENCODED_CASK="$(printf '%s\n' "$CASK_CONTENT" | base64 | tr -d '\n')"
EXISTING_SHA="$(gh api "repos/${TAP_REPO}/contents/Casks/misthub.rb" --jq '.sha' 2>/dev/null || true)"
if [[ -n "$EXISTING_SHA" ]]; then
    gh api --method PUT "repos/${TAP_REPO}/contents/Casks/misthub.rb" \
        -f message="chore(misthub): bump cask to ${VERSION}" \
        -f content="$ENCODED_CASK" \
        -f sha="$EXISTING_SHA" >/dev/null
else
    gh api --method PUT "repos/${TAP_REPO}/contents/Casks/misthub.rb" \
        -f message="feat(misthub): add MistHub ${VERSION} cask" \
        -f content="$ENCODED_CASK" >/dev/null
fi

echo ""
echo "Published MistHub ${TAG} to ${DIST_REPO} and updated ${TAP_REPO} (sha256: ${ZIP_SHA})."
