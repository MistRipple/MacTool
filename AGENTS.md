# MistHub — Agent Guide & Release Playbook

## Project Scope & Architecture

- **What MistHub is**: A 100% pure Rust, zero-residency macOS native App Store exclusively for pure-Rust macOS utilities. Follows the JetBrains Toolbox / Mac App Store model: installs and manages independent, standalone `.app` bundles in `/Applications/` with zero built-in per-app hardcoding.
- **Tech Stack**:
  - Pure Rust (`edition = "2024"`) + `objc2` / `objc2-app-kit` / `objc2-foundation` / `objc2-quartz-core` (`CAGradientLayer`) + `ed25519-dalek` + `sha2` + `serde_json` (no `serde_derive`, zero WebView/Electron/Swift runtime).
  - Zero-residency lifecycle: `applicationShouldTerminateAfterLastWindowClosed:` returns `!has_active_tasks()`.
  - Live Open Registry: syncs directly with public `MistRipple/misthub-registry` (`registry.json`, with local disk cache `~/Library/Caches/dev.misthub.app/registry_cache.json` for offline fallback) + per-app Ed25519 `latest.json`.
  - Dual Verified Install Engine: supports both `ed25519-manifest` and `verified-archive` (SHA-256 pinned `.zip` and `.dmg` with silent `hdiutil` RAII mount/detach), verifying `CFBundleIdentifier` + `codesign --verify --deep --strict` before APFS atomic swap with automatic rollback.
  - Dual-Option Safe Uninstall: exact allowlisted `~/Library` residual scan (`residualPaths`) moving `.app` (and optionally user configs/caches) safely to macOS Trash. Zero per-app hardcoding in MistHub; app-specific maintenance helpers live in `MistRipple/misthub-registry/app-scripts/<id>/*.sh` with pinned SHA-256.
  - Built-in Interactive Submission Builder: lets developers fill app metadata inside MistHub to generate compliant `apps/<id>.json` and jump directly to pre-filled GitHub Issue Forms or PR file creation on `MistRipple/misthub-registry`.
  - macOS Inline 3-State Native Feedback: short/instant actions (refresh, scan, sync, copy, clear cache, check updates) run asynchronously off the main thread, replace the button/dot in-place with native spinning `NSProgressIndicator` (`Small 16×16` for buttons, `Mini 12×12` for status dots, `>= 420ms` min loading floor), transition to green `checkmark.circle.fill` / `✓` confirmed state, and auto-restore after 1.2–1.4s using monotonic generation IDs. Long determinate tasks use `NSProgressIndicatorStyle::Bar` with `animator().setDoubleValue(...)` + green completion check.

## Repositories & Distribution Model

- **Public Open Registry**: `MistRipple/misthub-registry` (`https://github.com/MistRipple/misthub-registry`) — community submissions (`apps/*.json`), GitHub Actions validation CI, auto-built `registry.json`.
- **Source Repo (Private)**: `MistRipple/MistHub`
- **Public Release Repo (Public)**: `MistRipple/misthub-releases`
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`Casks/misthub.rb`)
- **Bundle Identifier**: `dev.misthub.app`
- **Offline Signing Key**: `~/.config/misthub/update_signing.key` (never commit private keys)

## Daily Dev & Release Commands

```bash
# Strict lint & unit tests (includes real hdiutil DMG mount/extract/detach test)
cargo clippy --all-targets -- -D warnings
cargo test

# Build & inside-out sign dist/build/v<version>/MistHub.app
./scripts/bundle_app.sh

# Package ZIP, DMG, SHA256SUMS.txt, signed latest.json and a Cask preview
./scripts/package_release.sh <version>

# Publish the verified package only when explicitly requested
./scripts/release.sh <version>
```

## Universal 2 build and release

Use the sibling `../MistKit` v1.0.0 checkout and the locked toolchain described in its README. Build for macOS 13.0 with both Apple Silicon and Intel slices. `scripts/bundle_app.sh` writes a development bundle under `dist/build/v<version>/`. `scripts/package_release.sh <version>` builds a separate versioned package, signs it and verifies the ZIP, DMG, manifest and Cask. Use `scripts/verify_local.sh` to repeat verification.

`scripts/release.sh <version>` publishes existing verified files only on explicit request. The manual CI workflow validates native tests and Universal 2 bundles with read-only access. It has no publication step.
