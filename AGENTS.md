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
- **Code Signing**: Always sign **inside-out** (never `codesign --deep`). Automatically prefers the dedicated 10-year self-signed `"MistRipple Code Signing"` certificate with `--timestamp=none` (backed up at `/Users/xie/Documents/AppleID授权文件/MistRipple-CodeSigning/`) so the Designated Requirement binds to `identifier + certificate root` instead of `cdhash` and permissions persist across rebuilds/updates; falls back to ad-hoc `"-"` in CI/environments without the cert. Never wildcard-match third-party `Developer ID Application` certs. Set `CODESIGN_IDENTITY="Developer ID Application: ..."` when upgrading to official Apple signing + Hardened Runtime (`--options runtime --timestamp`) + Notarization (notarized apps like MistHub keep their independent Apple Developer ID flow). Keep `xattr -dr com.apple.quarantine /Applications/Meno.app` in Homebrew Cask caveats & README until notarized.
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

# Build release binary + FinderSync extension + assemble & sign dist/Meno.app
./scripts/bundle_app.sh

# Install locally and cleanly re-register/enable Finder Sync extension (avoids duplicate PlugInKit UUIDs & dual processes)
pluginkit -e ignore -i dev.meno.app.finder-sync 2>/dev/null || true
pkill -x MenoFinderSync 2>/dev/null || true
sleep 0.25
rm -rf /Applications/Meno.app && cp -R dist/Meno.app /Applications/
pluginkit -r /Applications/Meno.app/Contents/PlugIns/MenoFinderSync.appex 2>/dev/null || true
pluginkit -r dist/Meno.app/Contents/PlugIns/MenoFinderSync.appex 2>/dev/null || true
pluginkit -a /Applications/Meno.app/Contents/PlugIns/MenoFinderSync.appex
pkill -x MenoFinderSync 2>/dev/null || true
sleep 0.25
pluginkit -e use -i dev.meno.app.finder-sync
```

## Critical Engineering Invariants

- Keep `serde_json` (`Value` + `json!`) without `serde_derive` and preserve `[profile.release.build-override] strip = false` to avoid macOS 27 linker proc-macro `.dylib` crashes.
- Always export `MACOSX_DEPLOYMENT_TARGET=13.0` for both `cargo build --release` and `clang` when building `MenoFinderSync`, and verify `otool -l` (`minos 13.0`) and `otool -L` (minimal frameworks).
- Keep `com.apple.security.app-sandbox = true` on `MenoFinderSync.appex` (required by macOS PlugInKit).
- Built-in `.docx`, `.xlsx`, and `.pptx` templates must always generate valid OOXML ZIP archives verified by `unzip -t` in `cargo test`.
