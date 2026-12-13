# Meno — Agent Guide & Release Playbook

## Project Scope & Architecture

- **What Meno is**: A lightweight native macOS Finder right-click **New File** utility built primarily in Rust (zero Swift/Xcode runtime, zero WebView) for Windows-to-macOS switchers.
- **Tech Stack**:
  - Main Settings App (`src/main.rs`, `src/ui/`): Pure Rust + `objc2` / `objc2-app-kit` / `objc2-foundation`. Zero-residency lifecycle (`applicationShouldTerminateAfterLastWindowClosed:` returns `true` unless an approved update archive is downloading).
  - Core Engine (`src/core/`): Pure Rust staticlib + rlib (`config.rs`, `naming.rs`, `templates.rs`, `scanner.rs`, `updater.rs`), exposed to the Finder Sync Extension via `src/ext_ffi.rs`.
  - Finder Sync Extension (`extension/MenoFinderSync.m` -> `Meno.app/Contents/PlugIns/MenoFinderSync.appex`): Thin ARC Objective-C `FIFinderSync` bridge linked against `libmeno.a`, sandboxed with `assets/Extension.entitlements`, reloading `~/Library/Application Support/Meno/config.json` dynamically on every menu open and via `NSDistributedNotificationCenter` (`dev.meno.app.configChanged`).

## Repositories & Distribution Model

- **Source Repo (Private)**: `MistRipple/MacTool` (directory `apps/Meno/`)
- **Public Distribution & Feedback Repo (Public)**: `MistRipple/meno-releases`
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`Casks/meno.rb`)
- **Bundle Identifiers**:
  - Main App: `dev.meno.app`
  - Finder Sync Extension: `dev.meno.app.finder-sync`
- **Code signing** uses the stable MistRipple Code Signing identity for local packages. Sign inside out and verify both slices with the original bundle identifiers. Development builds use ad hoc signing. Keep MistHub's Developer ID and notary profile out of this product. Keep private keys out of all repositories.


## Critical Engineering Invariants

- Keep `serde_json` (`Value` + `json!`) without `serde_derive` and preserve `[profile.release.build-override] strip = false` to avoid macOS 27 linker proc-macro `.dylib` crashes.
- Always export `MACOSX_DEPLOYMENT_TARGET=13.0` for both `cargo build --release` and `clang` when building `MenoFinderSync`, and verify `otool -l` (`minos 13.0`) and `otool -L` (minimal frameworks).
- Keep `com.apple.security.app-sandbox = true` on `MenoFinderSync.appex` (required by macOS PlugInKit).
- Built-in `.docx`, `.xlsx`, and `.pptx` templates must always generate valid OOXML ZIP archives verified by `unzip -t` in `cargo test`.

## Workspace operations

Use [MacTool](../../AGENTS.md) and the [distribution guide](../../docs/distribution.md) from the repository root. The member is `apps/Meno`. Run `cargo xtask build meno` to generate a development bundle and `cargo xtask verify meno` to validate this member. The input icon is `assets/AppIcon.png`. Keep the existing product key, signing policy, installed data and bundle identifiers. The offline signer belongs to xtask.
