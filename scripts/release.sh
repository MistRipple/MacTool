#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT_DIR"

VERSION="${1:-$(awk -F'"' '/^version = / { print $2; exit }' Cargo.toml)}"
VERSION="${VERSION#v}"
TAG="v${VERSION}"
MAIN_REPO="${MAIN_REPO:-MistRipple/Capo}"
DIST_REPO="${DIST_REPO:-MistRipple/capo-releases}"
TAP_REPO="${TAP_REPO:-MistRipple/homebrew-tap}"
ARCH="$(uname -m)"
if [[ "$ARCH" != "arm64" ]]; then
    echo "The Capo cask requires an arm64 release build." >&2
    exit 1
fi
ZIP_NAME="Capo-v${VERSION}-${ARCH}.zip"
DMG_NAME="Capo-v${VERSION}-${ARCH}.dmg"
DIST_DIR="$ROOT_DIR/dist"
MANIFEST_PATH="$DIST_DIR/latest.json"
UPDATE_KEY="${CAPO_UPDATE_KEY:-$HOME/.config/capo/update_signing.key}"
BUILD_NUM="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$ROOT_DIR/assets/Info.plist" 2>/dev/null || echo 1)"
RELEASE_NOTES="${CAPO_RELEASE_NOTES:-Capo ${TAG} 常规优化与问题修复。}"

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
        echo "Restore the existing Capo signing key from your offline backup, or set CAPO_UPDATE_KEY to its path." >&2
        exit 1
    fi
    echo "==> Signing in-app update manifest (latest.json, build ${BUILD_NUM})..."
    cargo run --locked --quiet --bin capo-sign -- sign \
        --key "$UPDATE_KEY" \
        --version "$VERSION" \
        --build "$BUILD_NUM" \
        --arch "$ARCH" \
        --min-macos "13.0" \
        --url "https://github.com/${DIST_REPO}/releases/download/${TAG}/${ZIP_NAME}" \
        --zip "$DIST_DIR/$ZIP_NAME" \
        --notes "$RELEASE_NOTES" \
        --out "$MANIFEST_PATH"
    cargo run --locked --quiet --bin capo-sign -- verify "$MANIFEST_PATH" "$DIST_DIR/$ZIP_NAME"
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
        --title "Capo $TAG" \
        --generate-notes
fi

echo "==> Publishing public Release $TAG on $DIST_REPO..."
if gh release view "$TAG" --repo "$DIST_REPO" >/dev/null 2>&1; then
    gh release upload "$TAG" "${RELEASE_FILES[@]}" --repo "$DIST_REPO" --clobber
else
    gh release create "$TAG" "${RELEASE_FILES[@]}" \
        --repo "$DIST_REPO" \
        --title "Capo $TAG" \
        --notes "${RELEASE_NOTES}"
fi

echo "==> Updating Casks/capo.rb in pure index repo $TAP_REPO..."
CASK_CONTENT=$(cat <<EOF
cask "capo" do
  version "${VERSION}"
  sha256 "${ZIP_SHA}"

  url "https://github.com/${DIST_REPO}/releases/download/v#{version}/Capo-v#{version}-arm64.zip"
  name "Capo"
  desc "Native macOS screenshot, annotation, pin, scrolling capture & screen recorder in pure Rust"
  homepage "https://github.com/${DIST_REPO}"

  depends_on macos: :ventura
  depends_on arch: :arm64

  app "Capo.app"

  uninstall launchctl: "dev.capo.app",
            quit:      "dev.capo.app"

  zap trash: [
    "~/Library/Application Support/Capo",
    "~/Library/Caches/dev.capo.app",
    "~/Library/LaunchAgents/dev.capo.app.plist",
    "~/Library/Preferences/dev.capo.app.plist",
  ]

  caveats <<~EOS
    Capo is currently not Apple-notarized (signed with MistRipple self-signed certificate).
    After installing or upgrading, clear macOS quarantine before first launch:
      xattr -dr com.apple.quarantine /Applications/Capo.app

    If upgrading from an older ad-hoc build and Screen Recording stops working,
    uncheck and re-check Capo once in System Settings > Privacy & Security > Screen & System Audio Recording
    (subsequent updates signed with the same certificate preserve permissions).
  EOS
end
EOF
)

ENCODED_CASK="$(printf '%s\n' "$CASK_CONTENT" | base64 | tr -d '\n')"
EXISTING_SHA="$(gh api "repos/${TAP_REPO}/contents/Casks/capo.rb" --jq '.sha' 2>/dev/null || true)"

if [[ -n "$EXISTING_SHA" ]]; then
    gh api --method PUT "repos/${TAP_REPO}/contents/Casks/capo.rb" \
        -f message="chore(capo): bump cask to ${VERSION}" \
        -f content="$ENCODED_CASK" \
        -f sha="$EXISTING_SHA" >/dev/null
else
    gh api --method PUT "repos/${TAP_REPO}/contents/Casks/capo.rb" \
        -f message="feat(capo): add Capo ${VERSION} cask" \
        -f content="$ENCODED_CASK" >/dev/null
fi

echo ""
echo "Published Capo ${TAG} to ${DIST_REPO} and updated ${TAP_REPO} (sha256: ${ZIP_SHA})."
echo "Install via Homebrew (Homebrew 7+):"
echo "  brew tap MistRipple/tap"
echo "  brew trust --cask mistripple/tap/capo"
echo "  brew install --cask MistRipple/tap/capo"
echo "  xattr -dr com.apple.quarantine /Applications/Capo.app"
