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
- **Public Release & Feedback Repo (Public)**: `MistRipple/pano-releases` (`https://github.com/MistRipple/pano-releases`) — public product homepage (`README.md`), public Issue tracker (`.github/ISSUE_TEMPLATE/`), and clean `v<version>` binary releases (`Pano-v<version>-universal.zip`, `Pano-v<version>-universal.dmg`, `SHA256SUMS.txt`).
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`https://github.com/MistRipple/homebrew-tap`) — shared pure Cask/Formula index for all MistRipple macOS apps (`Casks/velo.rb`, `Casks/pano.rb`, etc.). Never upload release binaries into `homebrew-tap`; each app hosts releases in its own `<app>-releases` repo.
- **Bundle Identifier**: `dev.pano.launcher` (keep stable once released so user LaunchAgents, preferences, and Trash/layout state never break).
- **Code signing** uses the stable MistRipple Code Signing identity for local packages. Sign inside out and verify both slices with the original bundle identifiers. Only an explicit development bundle may use `CODESIGN_IDENTITY=-`. For notarization, select the Developer ID identity and `MIST_NOTARY_PROFILE` before packaging. Keep private keys out of all repositories.

## Daily Dev & Local Install Commands

```bash
# Run unit tests
cargo test

# Build and verify a Universal 2 bundle under dist/build/v<version>
./scripts/bundle_app.sh

```

## Critical Engineering & UX Invariants (Do Not Regress)

- **Zero `runModal()` / Unified Sheet Host**: Never call `.runModal()` on `NSAlert`, `NSOpenPanel`, or `NSSavePanel` (AppKit resets modal window level to `8`, trapping it behind `PanoWindow` at `19` / `SettingsWindow` at `28`). Route every confirmation/file dialog through `PanoAppDelegate` using `beginSheetModalForWindow_completionHandler` with `modal_open = true`.
- **Window Layering**: Keep `PanoWindow` at `level = 19` (below macOS Dock at `20`), `MenuBarCoverWindow` at `level = 26` (above top menu bar `24/25`, synced 120Hz with zero seam), and `SettingsWindow` at `level = 28`. Never add `NSDockTilePlugIn` (spawns an unnecessary ~32 MB `Dock Extra` process).
- **Decoupled Reflow (`position`) vs Jiggle (`transform`)**: Drag-and-drop reflow MUST animate `layer.position` (explicit `CABasicAnimation("position")` from `presentationLayer`) and NEVER `layer.transform`, so centered GPU jiggle rotation (`CAKeyframeAnimation`) never multiplies cross-row horizontal translation vectors (`dx ≈ ±1800pt`) into vertical thrashing.
- **Zero-Rebuild Reopen & Zero Idle Wakeups**: Keep `grid_dirty` / `last_grid_bounds` / `last_grid_scale` guards so reopening on the same display skips `NSGlassEffectView` reconstruction; always stop GPU jiggle animations in `begin_close_animation()` and invalidate the 120Hz `NSTimer` as soon as animations settle.
- **Pooled Folder Glass & Search Pill Clearance**: Pool ONE permanent `NSGlassEffectView` for expanded folders; derive `top_clearance` directly from `search_pill_rect()` bottom + title height so tall 5-row folders never overlap the search pill.
- **Homebrew 7 Cask Syntax & Install Flow**:
  - Always use `depends_on macos: :ventura` (never deprecated `">= :ventura"`) for Universal 2 builds.
  - Homebrew 7 removed `--no-quarantine`; never document `--no-quarantine` and never strip `xattr` silently inside Cask `postflight`. Use minimal trust (`brew trust --cask mistripple/tap/pano`) + transparent `caveats` reminding users to run `xattr -dr com.apple.quarantine /Applications/Pano.app` after install/upgrade.
- **Official Apple Signing & Notarization Migration Checklist**:
  - Keep `default-features = false` on all `objc2-*` crates in `Cargo.toml` so unused frameworks (`CloudKit`, `CoreData`, `CoreImage`, `Metal`, `CoreVideo`) stay out of `otool -L`.
  - Keep `NSDesktopFolderUsageDescription` / `NSDocumentsFolderUsageDescription` / `NSDownloadsFolderUsageDescription` / `NSSystemAdministrationUsageDescription` in `assets/Info.plist` for Hardened Runtime TCC prompts.
  - The shared packaging tool handles notarization and stapling when configured. Verify the application and the DMG in the versioned release directory.

## Universal 2 build and release

Use the sibling `../MistKit` v1.0.0 checkout and the locked toolchain described in its README. Build for macOS 13.0 with both Apple Silicon and Intel slices. `scripts/bundle_app.sh` writes a development bundle under `dist/build/v<version>/`. `scripts/package_release.sh <version>` builds a separate versioned package, signs it and verifies the ZIP, DMG, manifest and Cask. Use `scripts/verify_local.sh` to repeat verification.

`scripts/release.sh <version>` publishes existing verified files only on explicit request. The manual CI workflow validates native tests and Universal 2 bundles with read-only access. It has no publication step.
