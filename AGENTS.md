# Reko — Agent Guide & Release Playbook

## Project Scope & Architecture

- **What Reko is**: A 100% pure Rust, ultra-lightweight native macOS clipboard history & instant recall utility (zero Electron/WebView, zero Swift runtime, zero `CoreImage`/`Metal` hard links). Runs as a single `LSUIElement` (`Accessory`) process with zero-permission out-of-the-box core features.
- **Tech Stack**: `objc2` / `objc2-app-kit` + macOS 26+ `NSGlassEffectView` Liquid Glass (automatic `NSVisualEffectView` fallback on macOS 13–15) + system `libsqlite3` (WAL + FTS5 `trigram` + short-query `LIKE`) + CoreFoundation `CFStringTransform` native Chinese Pinyin search + `ImageIO` thumbnail/PNG pipeline + on-demand `dlopen` `Vision.framework` offline OCR + Carbon `RegisterEventHotKey` zero-permission global hotkeys + optional `AXIsProcessTrusted` auto-paste.
- **Source Layout**:
  - `src/core/` — Pure Rust unit-testable engine: `model.rs`, `actions.rs` (12 Quick Actions), `db.rs` (system `libsqlite3` + FTS5 + Pinboards + GC), `blob_store.rs` (SHA-256 CAS), `backup.rs` (plain & SHA-256 CTR + HMAC encrypted backup), `updater.rs` (Ed25519 manifest verification).
  - `src/platform/` — macOS native bridges: `pasteboard.rs` (adaptive polling, privacy filtering, multi-type read/write, self-write suppression), `hotkey.rs` (Carbon `RegisterEventHotKey`), `accessibility.rs` (`AXIsProcessTrusted` + `CGEventSourceStatePrivate` Cmd+V), `image_io.rs` (TIFF->PNG + 320px thumbnail), `ocr.rs` (on-demand `dlopen` Vision + `QOS_CLASS_UTILITY` worker), `pinyin.rs` (CoreFoundation ICU pinyin), `autostart.rs` (`~/Library/LaunchAgents/dev.reko.app.plist`).
  - `src/ui/` — `app_delegate.rs`, `glass.rs`, `panel.rs` (`NonactivatingPanel`), `history_view.rs` (Vertical Split / Vertical Compact / Bottom Horizontal Paste-style layouts, drag-out `NSDraggingSource`, inline editing, context menu), `paste_stack_hud.rs` (HUD + Paste Stack floating bar), `settings_window.rs` (6-tab native Settings + hotkey recorder + TCC degradation banner), `updater_ui.rs`.
  - `src/bin/reko-sign.rs` — Offline Ed25519 release signing CLI (never bundled into `Reko.app`).

## Repositories & Distribution Model (Scheme A: 3-Repo Separation)

- **Source Repo (Private)**: `MistRipple/Reko`
- **Public Release & Feedback Repo (Public)**: `MistRipple/reko-releases`
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`Casks/reko.rb`)
- **Bundle Identifier**: `dev.reko.app` (keep stable permanently)
- **Signing**: Inside-out signing (no deprecated `--deep`). Automatically prefers the dedicated 10-year self-signed `"MistRipple Code Signing"` certificate with `--identifier dev.reko.app --timestamp=none` (backed up at `/Users/xie/Documents/AppleID授权文件/MistRipple-CodeSigning/`) so the Designated Requirement binds to `identifier + certificate root` instead of `cdhash` and macOS TCC permissions (such as Accessibility auto-paste) persist across rebuilds/updates; falls back to ad-hoc `"-"` in CI/environments without the cert. Never wildcard-match third-party `Developer ID Application` certs. Set `CODESIGN_IDENTITY="Developer ID Application: ..."` when moving to official Apple signing + Hardened Runtime (`--options runtime --timestamp`) + Notarization (notarized apps like MistHub keep their independent Apple Developer ID flow). Keep `xattr -dr com.apple.quarantine /Applications/Reko.app` in Homebrew Cask caveats & README until notarized.

## Daily Dev & Local Install Commands

```bash
# Strict clippy & tests
cargo clippy --all-targets -- -D warnings
cargo test

# Build release binary + generate icon + inside-out sign dist/Reko.app
./scripts/bundle_app.sh

# Install freshly built app to /Applications & launch
pkill -f "Reko.app/Contents/MacOS/reko" 2>/dev/null || true
rm -rf /Applications/Reko.app && cp -R dist/Reko.app /Applications/
open /Applications/Reko.app
```

## Critical Engineering Invariants (Do Not Regress)

- **Zero `serde_derive` Proc-Macro Pitfall**: Keep `serde_json` (`Value` + `json!`) without `serde_derive` and preserve `[profile.release.build-override] strip = false` to avoid macOS 27 linker proc-macro `.dylib` crashes.
- **Minimal Linked Frameworks & Deployment Target**: Always export `MACOSX_DEPLOYMENT_TARGET=13.0` (`minos 13.0` in `otool -l`), keep `default-features = false` on all `objc2-*` crates, and load `Vision.framework` strictly via `dlopen` so `otool -L` never hard-links `Vision`, `CoreML`, `CoreImage`, `Metal`, `CloudKit`, or `CoreData`.
- **Zero-Permission Core + Ad-hoc TCC Graceful Degradation**: Never call `AXIsProcessTrustedWithOptions(Prompt=true)` at startup. Before synthesizing `⌘V`, always check `AXIsProcessTrusted()`; if `false` (including after ad-hoc rebuilds), degrade immediately to copy-only + HUD toast without blocking, and surface the amber repair banner in the panel footer & Settings window.
- **Homebrew 7 Rules**: Always use `depends_on macos: :ventura` and `depends_on arch: :arm64`; never document `--no-quarantine` or strip `xattr` in `postflight`; keep transparent quarantine `caveats` until Apple notarization is enabled.
