# Velo — Agent Guide & Release Playbook

## Project Scope & Architecture

- **What Velo is**: A 100% pure Rust native macOS photo & common video viewer (no Swift/Xcode runtime, no WebView). Dedicated solely to media viewing—file manager and Finder context-menu tools are separate projects.
- **Tech Stack**: `objc2` / `objc2-app-kit` + CoreAnimation (`CALayer` GPU compositing) + `ImageIO` (HEIC/RAW/P3/GIF/WebP/PNG/JPG) + `AVFoundation` (`AVPlayer` / `AVPlayerLayer` hardware decoding for `.mp4`/`.mov`/`.m4v`).
- **Source Layout**:
  - `src/core/` — Pure Rust logic (unit-testable): `formats.rs` (extensions, sizes, durations), `gallery.rs` (natural-sorted directory scanning & `GalleryBatch` snapshot sharing), `i18n.rs` (zero-allocation `Lang`/`LangPref` bilingual selector), `prefs.rs` (`ThemeMode::Auto/Light/Dark`), `updater.rs` (Ed25519 manifest signature verification, SHA-256 checks, semver/build comparison, install origin detection), `viewport.rs` (fit/zoom/pan/rotate math & initial window sizing).
  - `src/bin/velo-sign.rs` — Local-only release helper CLI (`keygen`, `pubkey`, `sign`) for Ed25519-signed `latest.json` manifests (never bundled into `Velo.app`).
  - `src/decode/` — `image_io.rs` (native `ImageIO` eager decoding, EXIF orientation, animated frames, real `CGImage::bytes_per_row` accounting), `cache.rs` (2-thread background preloader + single-lock bounded LRU cache with generation cancellation).
  - `src/ui/` — `app_delegate.rs` (window lifecycle, bilingual menu bar, live theme/language switching, `application:openURLs:`), `prefs_store.rs` (centralized `NSUserDefaults` & `NSApplication` appearance helpers), `canvas_view/` (`mod.rs`, `actions.rs`, `media.rs` — appearance-reactive GPU photo/video canvas & input handling), `hud.rs` (Light/Dark frosted-glass overlays with diff caches), `updater/` (`mod.rs`, `progress_window.rs`, `downloader.rs` — zero-copy `NSURLSession` + animated progress window + atomic APFS swap & rollback), `mod.rs` (Trash, Finder reveal, pasteboard, external open).
  - `assets/` — `Info.plist`, `AppIcon.icns`, `icon_source.jpg`.
  - `scripts/` — `bundle_app.sh`, `package_release.sh`, `release.sh`, `set_default_app.sh`, `generate_icon.py`.

## Repositories & Distribution Model (Scheme A: 3-Repo Separation)

- **Source Repo (Private)**: `MistRipple/Velo` (`https://github.com/MistRipple/Velo`) — private Rust source code, scripts, and CI; keep private unless the user explicitly asks to make it public.
- **Public Release & Feedback Repo (Public)**: `MistRipple/velo-releases` (`https://github.com/MistRipple/velo-releases`) — public product homepage (`README.md`), public Issue tracker, and clean `v<version>` binary releases (`.zip`, `.dmg`, `SHA256SUMS.txt`).
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`https://github.com/MistRipple/homebrew-tap`) — shared pure Cask/Formula index for all MistRipple macOS apps (`Casks/velo.rb`, `Casks/pano.rb`, etc.). Never upload release binaries into `homebrew-tap`; each app hosts releases in its own `<app>-releases` repo (or its own public repo if open-source).
- **Bundle Identifier**: `dev.velo.viewer` (keep stable once notarized/released so user preferences and file associations never break).
- **Signing**: Inside-out signing (no deprecated `--deep`). Automatically prefers the dedicated 10-year self-signed `"MistRipple Code Signing"` certificate with `--identifier dev.velo.viewer --timestamp=none` (backed up at `/Users/xie/Documents/AppleID授权文件/MistRipple-CodeSigning/`) so the Designated Requirement binds to `identifier + certificate root` instead of `cdhash` and macOS TCC permissions persist across rebuilds/updates; falls back to ad-hoc `"-"` in CI/environments without the cert. Never wildcard-match third-party `Developer ID Application` certs. Set `CODESIGN_IDENTITY="Developer ID Application: ..."` when moving to official Apple signing + Hardened Runtime (`--options runtime --timestamp`) + Notarization (notarized apps like MistHub keep their independent Apple Developer ID flow). Keep `xattr -dr com.apple.quarantine /Applications/Velo.app` in Homebrew Cask caveats & README until notarized.

## Daily Dev & Local Install Commands

```bash
# Run unit tests (includes real macOS ImageIO PNG decode test)
cargo test

# Build release binary + assemble & ad-hoc sign dist/Velo.app
./scripts/bundle_app.sh

# Install freshly built app to /Applications
rm -rf /Applications/Velo.app && cp -R dist/Velo.app /Applications/

# Set / restore macOS default file handlers
./scripts/set_default_app.sh all      # Images + MP4/MOV/M4V -> Velo
./scripts/set_default_app.sh images   # Images only -> Velo
./scripts/set_default_app.sh restore  # Preview + QuickTime
```

## Release & Homebrew Publish SOP (Fast Path)

When asked to package & release a new version (e.g. `0.1.1`):

1. **Bump version** in `Cargo.toml` (`version = "0.1.1"`) and `assets/Info.plist` (`CFBundleShortVersionString` and increment `CFBundleVersion`).
2. **Commit & push to `main`**:
   ```bash
   git add Cargo.toml Cargo.lock assets/Info.plist
   git commit -m "chore(release): bump version to 0.1.1"
   git push origin main
   ```
3. **Run the one-command release script** (requires authenticated `gh` CLI):
   ```bash
   ./scripts/release.sh 0.1.1
   ```
   This automatically:
   - runs `cargo test` and `./scripts/bundle_app.sh`
   - builds `dist/Velo-v0.1.1-arm64.zip` (`ditto`), `dist/Velo-v0.1.1-arm64.dmg` (`hdiutil`), and `dist/SHA256SUMS.txt`
   - signs `dist/latest.json` using Ed25519 private key `${VELO_UPDATE_KEY:-~/.config/velo/update_signing.key}` (set `VELO_RELEASE_NOTES="..."` for custom Chinese changelog notes)
   - creates & pushes annotated git tag `v0.1.1`
   - publishes GitHub Release `v0.1.1` (including `latest.json`) on private `MistRipple/Velo`
   - publishes public GitHub Release `v0.1.1` (including `latest.json`) on `MistRipple/velo-releases`
   - updates `Casks/velo.rb` in `MistRipple/homebrew-tap` with the new `version` and `sha256` pointing to `MistRipple/velo-releases`
4. **Verify Homebrew Cask locally**:
   ```bash
   git -C /opt/homebrew/Library/Taps/mistripple/homebrew-tap pull --ff-only
   HOMEBREW_NO_AUTO_UPDATE=1 brew info --cask mistripple/tap/velo
   HOMEBREW_NO_AUTO_UPDATE=1 brew fetch --cask mistripple/tap/velo
   ```
5. **Update local `/Applications/Velo.app`** if requested:
   ```bash
   rm -rf /Applications/Velo.app && cp -R dist/Velo.app /Applications/
   ```

> **CI Note**: `.github/workflows/release.yml` is intentionally `workflow_dispatch`-only (manual cloud fallback) so local `./scripts/release.sh` tag pushes do not consume 10x private-repo macOS Actions minutes or race with local uploads. If `HOMEBREW_TAP_TOKEN` is configured in repo secrets, manual CI runs can sync `MistRipple/velo-releases` and `MistRipple/homebrew-tap` as well.

## Critical Engineering & UX Invariants (Do Not Regress)

- **Layer-Hosting Separation**: `VeloCanvasView` hosts `image_layer` and `AVPlayerLayer` inside dedicated child `NSView`s (`image_host_view`, `video_host_view`) configured with `setLayer(...)` **before** `setWantsLayer(true)`. Never mix `addSublayer` and `addSubview` on the same `NSView`, and always create a fresh `AVPlayerLayer` per video to avoid `.mov` HEVC/HDR black screens.
- **Zero-Flash Layer Updates**: Wrap `CALayer` content/geometry/transform swaps in `CATransaction::begin(); CATransaction::setDisableActions(true); ... CATransaction::commit();`.
- **Multi-Window & Shared Resource Pool**:
  - Default preference (`openInNewWindow = true` in `NSUserDefaults` / `dev.velo.viewer.plist`, toggleable in `Velo` menu bar) opens each new file in a new cascaded window unless an existing window is already displaying that exact canonical file (in which case focus it) or an empty welcome window is open (reuse it).
  - Multi-selected files open all selected files without arbitrary count truncation; only the frontmost window prefetches `±2` neighbors to avoid prefetch storms.
  - All windows share a single process-wide `Arc<ImageLoader>` (fixed 2 worker threads + 256 MB / 7-entry LRU cache), keyed by per-window `requester_id`. `windowWillClose:` calls `cleanup_for_close()` immediately.
- **Photo Controls**:
  - Initial open auto-fits window size to 100% native pixels (up to 86% of screen visible frame) to avoid awkward `98%` scaling; subsequent arrow-key flipping keeps window size stable.
  - Default Fit mode dynamically scales both down and up when resizing the window.
  - Scroll zooming requires holding `Control + scroll` (prevents accidental zoom); plain scroll pans only when already zoomed in. Trackpad pinch (`magnifyWithEvent:`) also zooms.
- **Video Controls**:
  - Switching to a video does **not** autoplay; stays paused on frame 0 with a centered frosted-glass Play button.
  - Audio is enabled by default; playback stops cleanly at the end (pressing `Space` or Play restarts from `00:00`).
  - `←` / `→` seek `-5s` / `+5s` while actively playing, and switch files when paused/stopped; `⌘←` / `⌘→` and `PageUp` / `PageDown` always switch files.
- **Homebrew 7 Cask Syntax & Install Flow**:
  - Always use `depends_on macos: :ventura` (not `">= :ventura"`).
  - Homebrew 7 removed `--no-quarantine`; never document `--no-quarantine` and never strip `xattr` silently inside Cask `postflight`. Use minimal trust (`brew trust --cask mistripple/tap/velo`) + transparent `caveats` reminding users to run `xattr -dr com.apple.quarantine /Applications/Velo.app` after install/upgrade.
- **Official Apple Signing & Notarization Migration Checklist**:
  - Keep `NSDesktopFolderUsageDescription` / `NSDownloadsFolderUsageDescription` / `NSDocumentsFolderUsageDescription` / `NSRemovableVolumesUsageDescription` in `assets/Info.plist` for Hardened Runtime TCC prompts.
  - Keep `default-features = false` on `objc2-*` crates in `Cargo.toml` so unused frameworks (`CloudKit`, `CoreData`) stay out of `otool -L`.
  - When Apple Developer ID notarization is enabled: sign inside-out (`--options runtime --timestamp`, no `--deep`) -> submit to `xcrun notarytool submit --wait` -> `xcrun stapler staple dist/Velo.app` **before** creating `.zip`/`.dmg` (also sign/notarize/staple `.dmg`) -> remove the `xattr` quarantine `caveats` from `Casks/velo.rb`.
