#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
TAG="v${VERSION}"
MAIN_REPO="${MAIN_REPO:-MistRipple/Pano}"
DIST_REPO="${DIST_REPO:-MistRipple/pano-releases}"
TAP_REPO="${TAP_REPO:-MistRipple/homebrew-tap}"
ARCH="$(uname -m)"
ZIP_NAME="Pano-v${VERSION}-${ARCH}.zip"
DMG_NAME="Pano-v${VERSION}-${ARCH}.dmg"
DIST_DIR="$ROOT_DIR/dist"

"$ROOT_DIR/scripts/package_release.sh" "$VERSION"

ZIP_SHA="$(shasum -a 256 "$DIST_DIR/$ZIP_NAME" | awk '{print $1}')"

echo "==> Ensuring git tag $TAG exists on origin..."
if ! git rev-parse "$TAG" >/dev/null 2>&1; then
    git tag -a "$TAG" -m "Release $TAG"
fi
git push origin "$TAG"

echo "==> Publishing GitHub Release $TAG on private source repo $MAIN_REPO..."
if gh release view "$TAG" --repo "$MAIN_REPO" >/dev/null 2>&1; then
    gh release upload "$TAG" \
        "$DIST_DIR/$ZIP_NAME" \
        "$DIST_DIR/$DMG_NAME" \
        "$DIST_DIR/SHA256SUMS.txt" \
        --repo "$MAIN_REPO" --clobber
else
    gh release create "$TAG" \
        "$DIST_DIR/$ZIP_NAME" \
        "$DIST_DIR/$DMG_NAME" \
        "$DIST_DIR/SHA256SUMS.txt" \
        --repo "$MAIN_REPO" \
        --title "Pano $TAG" \
        --generate-notes
fi

echo "==> Publishing public Release $TAG on $DIST_REPO..."
if gh release view "$TAG" --repo "$DIST_REPO" >/dev/null 2>&1; then
    gh release upload "$TAG" \
        "$DIST_DIR/$ZIP_NAME" \
        "$DIST_DIR/$DMG_NAME" \
        "$DIST_DIR/SHA256SUMS.txt" \
        --repo "$DIST_REPO" --clobber
else
    gh release create "$TAG" \
        "$DIST_DIR/$ZIP_NAME" \
        "$DIST_DIR/$DMG_NAME" \
        "$DIST_DIR/SHA256SUMS.txt" \
        --repo "$DIST_REPO" \
        --title "Pano $TAG" \
        --notes "Pano ${TAG} for macOS (${ARCH}). Install via Homebrew: \`brew install --cask MistRipple/tap/pano\`."
fi

echo "==> Updating Casks/pano.rb in pure index repo $TAP_REPO..."
CASK_CONTENT=$(cat <<EOF
cask "pano" do
  version "${VERSION}"
  sha256 "${ZIP_SHA}"

  url "https://github.com/${DIST_REPO}/releases/download/v#{version}/Pano-v#{version}-arm64.zip"
  name "Pano"
  desc "Ultra-lightweight classic native macOS Launchpad in pure Rust"
  homepage "https://github.com/${DIST_REPO}"

  depends_on macos: :ventura
  depends_on arch: :arm64

  app "Pano.app"

  uninstall launchctl: "dev.pano.launcher",
            quit:      "dev.pano.launcher"

  zap trash: [
    "~/Library/Application Support/Pano",
    "~/Library/LaunchAgents/dev.pano.launcher.plist",
    "~/Library/Preferences/dev.pano.launcher.plist",
  ]

  caveats <<~EOS
    Pano is currently ad-hoc signed (not Apple-notarized).
    After installing or upgrading, clear macOS quarantine before first launch:
      xattr -dr com.apple.quarantine /Applications/Pano.app

    Drag Pano from /Applications into your Dock to toggle Launchpad with one click.
  EOS
end
EOF
)

ENCODED_CASK="$(printf '%s\n' "$CASK_CONTENT" | base64 | tr -d '\n')"
EXISTING_SHA="$(gh api "repos/${TAP_REPO}/contents/Casks/pano.rb" --jq '.sha' 2>/dev/null || true)"

if [[ -n "$EXISTING_SHA" ]]; then
    gh api --method PUT "repos/${TAP_REPO}/contents/Casks/pano.rb" \
        -f message="chore(pano): bump cask to ${VERSION}" \
        -f content="$ENCODED_CASK" \
        -f sha="$EXISTING_SHA" >/dev/null
else
    gh api --method PUT "repos/${TAP_REPO}/contents/Casks/pano.rb" \
        -f message="feat(pano): add Pano ${VERSION} cask" \
        -f content="$ENCODED_CASK" >/dev/null
fi

echo ""
echo "Published Pano ${TAG} to ${DIST_REPO} and updated ${TAP_REPO} (sha256: ${ZIP_SHA})."
echo "Install via Homebrew (Homebrew 7+):"
echo "  brew tap MistRipple/tap"
echo "  brew trust --cask mistripple/tap/pano"
echo "  brew install --cask MistRipple/tap/pano"
echo "  xattr -dr com.apple.quarantine /Applications/Pano.app"
