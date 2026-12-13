# Meno — Agent Guide & Release Playbook

## Project Scope & Architecture

- **What Meno is**: A lightweight native macOS Finder right-click **New File** utility built primarily in Rust (zero Swift/Xcode runtime, zero WebView) for Windows-to-macOS switchers.
- **Tech Stack**:
  - Main Settings App (`src/main.rs`, `src/ui/`): Pure Rust + `objc2` / `objc2-app-kit` / `objc2-foundation`. Zero-residency lifecycle (`applicationShouldTerminateAfterLastWindowClosed:` returns `true` unless an approved update archive is downloading).
  - Core Engine (`src/core/`): Pure Rust staticlib + rlib (`config.rs`, `naming.rs`, `templates.rs`, `scanner.rs`, `updater.rs`), exposed to the Finder Sync Extension via `src/ext_ffi.rs`.
  - Finder Sync Extension (`extension/MenoFinderSync.m` -> `Meno.app/Contents/PlugIns/MenoFinderSync.appex`): Thin ARC Objective-C `FIFinderSync` bridge linked against `libmeno.a`, sandboxed with `assets/Extension.entitlements`, reloading `~/Library/Application Support/Meno/config.json` dynamically on every menu open and via `NSDistributedNotificationCenter` (`dev.meno.app.configChanged`).
  - Release Signer (`src/bin/meno-sign.rs`): Local-only Ed25519 manifest helper (`keygen`, `pubkey`, `sign`), never bundled into `Meno.app`.

## Repositories & Distribution Model (Scheme A: 3-Repo Separation)

- **Source Repo (Private)**: `MistRipple/Meno`
- **Public Distribution & Feedback Repo (Public)**: `MistRipple/meno-releases`
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`Casks/meno.rb`)
- **Bundle Identifiers**:
  - Main App: `dev.meno.app`
  - Finder Sync Extension: `dev.meno.app.finder-sync`
- **Code signing** uses the stable MistRipple Code Signing identity for local packages. Sign inside out and verify both slices with the original bundle identifiers. Only an explicit development bundle may use `CODESIGN_IDENTITY=-`. For notarization, select the Developer ID identity and `MIST_NOTARY_PROFILE` before packaging. Keep private keys out of all repositories.
  1. `MenoFinderSync.appex/Contents/MacOS/MenoFinderSync` (`--identifier dev.meno.app.finder-sync`, with `assets/Extension.entitlements`)
  2. `MenoFinderSync.appex` (`--identifier dev.meno.app.finder-sync`, with `assets/Extension.entitlements`)
  3. `Meno.app/Contents/MacOS/meno` (`--identifier dev.meno.app`)
  4. `Meno.app` (`--identifier dev.meno.app`)

## Daily Dev & Local Install Commands

```bash
# Run unit tests & strict clippy
cargo clippy --all-targets -- -D warnings
cargo test

# Generate AppIcon.icns
python3 scripts/generate_icon.py assets/AppIcon.icns

# Build and verify a Universal 2 bundle under dist/build/v<version>
./scripts/bundle_app.sh

```

## Critical Engineering Invariants

- Keep `serde_json` (`Value` + `json!`) without `serde_derive` and preserve `[profile.release.build-override] strip = false` to avoid macOS 27 linker proc-macro `.dylib` crashes.
- Always export `MACOSX_DEPLOYMENT_TARGET=13.0` for both `cargo build --release` and `clang` when building `MenoFinderSync`, and verify `otool -l` (`minos 13.0`) and `otool -L` (minimal frameworks).
- Keep `com.apple.security.app-sandbox = true` on `MenoFinderSync.appex` (required by macOS PlugInKit).
- Built-in `.docx`, `.xlsx`, and `.pptx` templates must always generate valid OOXML ZIP archives verified by `unzip -t` in `cargo test`.

## Universal 2 build and release

Use the sibling `../MistKit` v1.0.0 checkout and the locked toolchain described in its README. Build for macOS 13.0 with both Apple Silicon and Intel slices. `scripts/bundle_app.sh` writes a development bundle under `dist/build/v<version>/`. `scripts/package_release.sh <version>` builds a separate versioned package, signs it and verifies the ZIP, DMG, manifest and Cask. Use `scripts/verify_local.sh` to repeat verification.

`scripts/release.sh <version>` publishes existing verified files only on explicit request. The manual CI workflow validates native tests and Universal 2 bundles with read-only access. It has no publication step.
