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

## Repositories & Distribution Model

- **Source Repo (Private)**: `MistRipple/MacTool` (directory `apps/Zipo/`)
- **Public Distribution & Feedback Repo (Public)**: `MistRipple/zipo-releases`
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`Casks/zipo.rb`)
- **Bundle Identifiers**:
  - Main App: `dev.zipo.app`
  - Finder Sync Extension: `dev.zipo.app.finder-sync`
- **Code signing** uses the stable MistRipple Code Signing identity for local packages. Sign inside out and verify both slices with the original bundle identifiers. Development builds use ad hoc signing. Keep MistHub's Developer ID and notary profile out of this product. Keep private keys out of all repositories.


## Critical Engineering Invariants

- Keep `serde_json` (`Value` + `json!`) without `serde_derive` and preserve `[profile.dev.build-override] strip = false` & `[profile.release.build-override] strip = false` for macOS 27 linker compatibility.
- Keep `MACOSX_DEPLOYMENT_TARGET=13.0` for both Cargo and `clang` when building `ZipoFinderSync.appex`, and audit `otool -l` (`minos 13.0`) and `otool -L` before releases.
- Keep `com.apple.security.app-sandbox = true` on `ZipoFinderSync.appex` (required by macOS PlugInKit).
- Keep every archive entry extraction strictly routed through `safe_join` + `max_bytes` decompression bomb guard.

## Workspace operations

Use [MacTool](../../AGENTS.md) and the [distribution guide](../../docs/distribution.md) from the repository root. The member is `apps/Zipo`. Run `cargo xtask build zipo` to generate a development bundle and `cargo xtask verify zipo` to validate this member. The input icon is `assets/AppIcon.png`. Keep the existing product key, signing policy, installed data and bundle identifiers. The offline signer belongs to xtask.
