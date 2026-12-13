# Zipo — Agent Guide & Release Playbook

## Project Scope & Architecture

- **What Zipo is**: A lightweight, standalone native macOS archive previewer, smart extractor, and encrypted compressor built in Rust (zero Electron/WebView, zero Swift runtime). Zero-residency lifecycle (`applicationShouldTerminateAfterLastWindowClosed:` returns `!has_active_tasks()`).
- **Archive Engine**:
  - **100% Pure Rust (zero C dependencies)** for `ZIP` (`zip 8.6`, Deflate/Store/LZMA/XZ/Deflate64/PPMd + **AES-256 encryption**), `7z` (`sevenz-rust2`, LZMA2 + **AES-256 + encrypted filenames**), and `TAR` / `TAR.GZ` / `TAR.ZST` / `TAR.XZ` / `TAR.BZ2` + single-file `.gz`/`.xz`/`.bz2`/`.zst` (`tar`, `flate2/zlib-rs`, `lzma-rust2`, `bzip2-turbo-rs`, `ruzstd`, `zstd-rs`).
  - **Read-only RAR4 / RAR5** preview & extraction (including password-protected RAR) via `unrar-ng`.
  - Built-in **Windows GBK/GB18030/Big5/Shift-JIS filename recovery**, **Smart Extract** (prevents double-nesting or root clutter), **Zip Slip / symlink escape / decompression bomb protection**, and default `.DS_Store` / `__MACOSX` filtering.
- **Standalone Finder Sync Extension**:
  - `extension/ZipoFinderSync.m` -> `Zipo.app/Contents/PlugIns/ZipoFinderSync.appex` (`dev.zipo.app.finder-sync`, sandboxed with `assets/Extension.entitlements`).
  - Runs 100% independently from other Finder extensions (e.g. Meno). Enqueues action handoffs to `~/Library/Application Support/Zipo/pending_actions/` and routes via `zipo://run?id=<id>` to `Zipo.app` so progress bars and encryption/password prompts run smoothly in the main UI.
- **Release Signer**: `src/bin/zipo-sign.rs` (`keygen`, `pubkey`, `sign`, `verify`), never bundled into `Zipo.app`.

## Repositories & Distribution Model (Scheme A: 3-Repo Separation)

- **Source Repo (Private)**: `MistRipple/Zipo`
- **Public Distribution & Feedback Repo (Public)**: `MistRipple/zipo-releases`
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`Casks/zipo.rb`)
- **Bundle Identifiers**:
  - Main App: `dev.zipo.app`
  - Finder Sync Extension: `dev.zipo.app.finder-sync`
- **Code signing** uses the stable MistRipple Code Signing identity for local packages. Sign inside out and verify both slices with the original bundle identifiers. Only an explicit development bundle may use `CODESIGN_IDENTITY=-`. For notarization, select the Developer ID identity and `MIST_NOTARY_PROFILE` before packaging. Keep private keys out of all repositories.
  1. `ZipoFinderSync.appex/Contents/MacOS/ZipoFinderSync` (`--identifier dev.zipo.app.finder-sync`, with `assets/Extension.entitlements`)
  2. `ZipoFinderSync.appex` (`--identifier dev.zipo.app.finder-sync`, with `assets/Extension.entitlements`)
  3. `Zipo.app/Contents/MacOS/zipo` (`--identifier dev.zipo.app`)
  4. `Zipo.app` (`--identifier dev.zipo.app`)

## Daily Dev & Local Install Commands

```bash
# Strict lint & unit/integration tests
MACOSX_DEPLOYMENT_TARGET=13.0 cargo clippy --all-targets -- -D warnings
MACOSX_DEPLOYMENT_TARGET=13.0 cargo test

# Build and verify a Universal 2 bundle under dist/build/v<version>
./scripts/bundle_app.sh

# Set / restore macOS default archive handler
./scripts/set_default_app.sh all
./scripts/set_default_app.sh restore
```

## Critical Engineering Invariants

- Keep `serde_json` (`Value` + `json!`) without `serde_derive` and preserve `[profile.dev.build-override] strip = false` & `[profile.release.build-override] strip = false` for macOS 27 linker compatibility.
- Keep `MACOSX_DEPLOYMENT_TARGET=13.0` for both Cargo and `clang` when building `ZipoFinderSync.appex`, and audit `otool -l` (`minos 13.0`) and `otool -L` before releases.
- Keep `com.apple.security.app-sandbox = true` on `ZipoFinderSync.appex` (required by macOS PlugInKit).
- Keep every archive entry extraction strictly routed through `safe_join` + `max_bytes` decompression bomb guard.

## Universal 2 build and release

Use the sibling `../MistKit` v1.0.0 checkout and the locked toolchain described in its README. Build for macOS 13.0 with both Apple Silicon and Intel slices. `scripts/bundle_app.sh` writes a development bundle under `dist/build/v<version>/`. `scripts/package_release.sh <version>` builds a separate versioned package, signs it and verifies the ZIP, DMG, manifest and Cask. Use `scripts/verify_local.sh` to repeat verification.

`scripts/release.sh <version>` publishes existing verified files only on explicit request. The manual CI workflow validates native tests and Universal 2 bundles with read-only access. It has no publication step.
