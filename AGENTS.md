# Pano — Agent Guide & Release Playbook

## Project Scope & Architecture

- **What Pano is**: A 100% pure Rust, ultra-lightweight native macOS classic Launchpad replacement (zero Electron/WebView, zero Swift runtime, zero `CoreImage`/`Metal` overhead, zero `NSDockTilePlugIn` extra process). Runs as a single `LSUIElement` (`Accessory`) process (~35 MB warm pre-warmed resident on 5K for `< 1ms` first-click instant open, 0% idle CPU).
- **Tech Stack**: `objc2` / `objc2-app-kit` + CoreAnimation (`CALayer`, `CAGradientLayer`, `CAKeyframeAnimation`) + native macOS 26+ `NSGlassEffectView` Liquid Glass (with lightweight `CALayer` fallback on macOS 13–15) + `ImageIO` thumbnail decode & pure-Rust 3-pass Gaussian blur + `libsqlite3` (read-only legacy Launchpad import).
- **Source Layout**:
  - `src/core/` — Pure Rust domain logic (unit-testable): `model.rs` (layout persistence model, folder CRUD, bilingual/acronym search, smart auto-organize & compact optimization), `scanner.rs` (app discovery, localized names, `LSApplicationCategoryType`), `storage.rs` (`~/Library/Application Support/Pano/layout.json` & `settings.json`), `legacy_import.rs` (classic macOS Launchpad SQLite importer).
  - `src/platform/` — macOS system services: `wallpaper.rs` (ImageIO 512px thumbnail + pure-Rust blur + luminance), `icons.rs` (bucketed `64/192/256px` `CGImage`-only cache with stale-path eviction), `autostart.rs` (`~/Library/LaunchAgents/dev.pano.launcher.plist`), `uninstall.rs` (on-demand exact `CFBundleIdentifier` residual scan + safe Trash execution).
  - `src/ui/` — `app_delegate.rs` (single-instance distributed toggle, lazy `--background` boot, unified non-blocking native Sheet host, 1-step layout optimize undo), `window.rs` (`PanoWindow` at level `19` below Dock + `MenuBarCoverWindow` at level `26` over menu bar), `glass.rs` (`NSGlassEffectView` runtime bridge & zero-backing-store `PassThroughView`), `tile_layer.rs` (`TileNode`, shared `LABEL_CACHE` & `DELETE_BADGE_GLYPH`, decoupled `position` reflow & `transform` GPU jiggle), `launchpad_view.rs` (120Hz paging, adaptive-height vertically-scrollable folder panel, inline adaptive rename, drag-and-drop), `settings_window.rs` (HIG-aligned level `28` floating popover).
  - `assets/` — `Info.plist`, `AppIcon.icns`.
  - `scripts/` — `bundle_app.sh`, `package_release.sh`, `release.sh`, `generate_icon.py`.

## Repositories & Distribution Model (Scheme A: 3-Repo Separation)

- **Source Repo (Private)**: `MistRipple/Pano` (`https://github.com/MistRipple/Pano`) — private Rust source code, scripts, `AGENTS.md`, and CI; keep private unless the user explicitly asks to make it public.
- **Public Release & Feedback Repo (Public)**: `MistRipple/pano-releases` (`https://github.com/MistRipple/pano-releases`) — public product homepage (`README.md`), public Issue tracker (`.github/ISSUE_TEMPLATE/`), and clean `v<version>` binary releases (`Pano-v<version>-arm64.zip`, `Pano-v<version>-arm64.dmg`, `SHA256SUMS.txt`).
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`https://github.com/MistRipple/homebrew-tap`) — shared pure Cask/Formula index for all MistRipple macOS apps (`Casks/velo.rb`, `Casks/pano.rb`, etc.). Never upload release binaries into `homebrew-tap`; each app hosts releases in its own `<app>-releases` repo.
- **Bundle Identifier**: `dev.pano.launcher` (keep stable once released so user LaunchAgents, preferences, and Trash/layout state never break).
- **Signing**: Inside-out signing (no deprecated `--deep`). Automatically prefers the dedicated 10-year self-signed `"MistRipple Code Signing"` certificate with `--identifier dev.pano.launcher --timestamp=none` (backed up at `/Users/xie/Documents/AppleID授权文件/MistRipple-CodeSigning/`) so the Designated Requirement binds to `identifier + certificate root` instead of `cdhash` and macOS TCC permissions persist across rebuilds/updates; falls back to ad-hoc `"-"` in CI/environments without the cert. Never wildcard-match third-party `Developer ID Application` certs. Set `CODESIGN_IDENTITY="Developer ID Application: ..."` when moving to official Apple signing + Hardened Runtime (`--options runtime --timestamp`) + Notarization (notarized apps like MistHub keep their independent Apple Developer ID flow). Keep `xattr -dr com.apple.quarantine /Applications/Pano.app` in Homebrew Cask caveats & README until notarized.

## Daily Dev & Local Install Commands

```bash
# Run unit tests
cargo test

# Build release binary + assemble & inside-out sign dist/Pano.app
./scripts/bundle_app.sh

# Install freshly built app to /Applications & restart resident LaunchAgent
launchctl bootout "gui/$(id -u)/dev.pano.launcher" 2>/dev/null || true
pkill -f "Pano.app/Contents/MacOS/pano" 2>/dev/null || true
rm -rf /Applications/Pano.app && cp -R dist/Pano.app /Applications/
launchctl bootstrap "gui/$(id -u)" "$HOME/Library/LaunchAgents/dev.pano.launcher.plist"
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
   - builds `dist/Pano-v0.1.1-arm64.zip` (`ditto`), `dist/Pano-v0.1.1-arm64.dmg` (`hdiutil`), and `dist/SHA256SUMS.txt`
   - verifies `Info.plist` (`plutil -lint`) and inside-out signature (`codesign --verify --deep --strict`)
   - creates & pushes annotated git tag `v0.1.1`
   - publishes GitHub Release `v0.1.1` on private `MistRipple/Pano`
   - publishes public GitHub Release `v0.1.1` on `MistRipple/pano-releases`
   - updates `Casks/pano.rb` in `MistRipple/homebrew-tap` with the new `version` and `sha256` pointing to `MistRipple/pano-releases`
4. **Verify Homebrew Cask locally**:
   ```bash
   git -C /opt/homebrew/Library/Taps/mistripple/homebrew-tap pull --ff-only
   HOMEBREW_NO_AUTO_UPDATE=1 brew trust --cask mistripple/tap/pano
   HOMEBREW_NO_AUTO_UPDATE=1 brew info --cask mistripple/tap/pano
   HOMEBREW_NO_AUTO_UPDATE=1 brew fetch --force --cask mistripple/tap/pano
   ```
5. **Update local `/Applications/Pano.app`** and restart `dev.pano.launcher` LaunchAgent if requested.

> **CI Note**: `.github/workflows/release.yml` also builds & publishes releases on `macos-14` when a `v*` tag is pushed. If `HOMEBREW_TAP_TOKEN` is configured in repo secrets, CI syncs `MistRipple/pano-releases` and `MistRipple/homebrew-tap` automatically as well.

## Critical Engineering & UX Invariants (Do Not Regress)

- **Zero `runModal()` / Unified Sheet Host**: Never call `.runModal()` on `NSAlert`, `NSOpenPanel`, or `NSSavePanel` (AppKit resets modal window level to `8`, trapping it behind `PanoWindow` at `19` / `SettingsWindow` at `28`). Route every confirmation/file dialog through `PanoAppDelegate` using `beginSheetModalForWindow_completionHandler` with `modal_open = true`.
- **Window Layering**: Keep `PanoWindow` at `level = 19` (below macOS Dock at `20`), `MenuBarCoverWindow` at `level = 26` (above top menu bar `24/25`, synced 120Hz with zero seam), and `SettingsWindow` at `level = 28`. Never add `NSDockTilePlugIn` (spawns an unnecessary ~32 MB `Dock Extra` process).
- **Decoupled Reflow (`position`) vs Jiggle (`transform`)**: Drag-and-drop reflow MUST animate `layer.position` (explicit `CABasicAnimation("position")` from `presentationLayer`) and NEVER `layer.transform`, so centered GPU jiggle rotation (`CAKeyframeAnimation`) never multiplies cross-row horizontal translation vectors (`dx ≈ ±1800pt`) into vertical thrashing.
- **Zero-Rebuild Reopen & Zero Idle Wakeups**: Keep `grid_dirty` / `last_grid_bounds` / `last_grid_scale` guards so reopening on the same display skips `NSGlassEffectView` reconstruction; always stop GPU jiggle animations in `begin_close_animation()` and invalidate the 120Hz `NSTimer` as soon as animations settle.
- **Pooled Folder Glass & Search Pill Clearance**: Pool ONE permanent `NSGlassEffectView` for expanded folders; derive `top_clearance` directly from `search_pill_rect()` bottom + title height so tall 5-row folders never overlap the search pill.
- **Homebrew 7 Cask Syntax & Install Flow**:
  - Always use `depends_on macos: :ventura` (never deprecated `">= :ventura"`) and explicit `depends_on arch: :arm64`.
  - Homebrew 7 removed `--no-quarantine`; never document `--no-quarantine` and never strip `xattr` silently inside Cask `postflight`. Use minimal trust (`brew trust --cask mistripple/tap/pano`) + transparent `caveats` reminding users to run `xattr -dr com.apple.quarantine /Applications/Pano.app` after install/upgrade.
- **Official Apple Signing & Notarization Migration Checklist**:
  - Keep `default-features = false` on all `objc2-*` crates in `Cargo.toml` so unused frameworks (`CloudKit`, `CoreData`, `CoreImage`, `Metal`, `CoreVideo`) stay out of `otool -L`.
  - Keep `NSDesktopFolderUsageDescription` / `NSDocumentsFolderUsageDescription` / `NSDownloadsFolderUsageDescription` / `NSSystemAdministrationUsageDescription` in `assets/Info.plist` for Hardened Runtime TCC prompts.
  - When Apple Developer ID notarization is enabled: sign inside-out (`--options runtime --timestamp`, no `--deep`) -> `xcrun notarytool submit --wait` -> `xcrun stapler staple dist/Pano.app` **before** creating `.zip`/`.dmg` (also sign/notarize/staple `.dmg`) -> remove the `xattr` quarantine `caveats` from `Casks/pano.rb`.
