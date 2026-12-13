# Capo — Agent Guide & Release Playbook

## Project Scope & Architecture

- **What Capo is**: A 100% pure Rust native macOS screen capture suite (screenshot + smart window snap + pixel color loupe + lightweight vector annotations with Chinese IME + floating desktop Pin panels with local Vision OCR + universal scrolling screenshot + hardware-accelerated MP4/GIF screen recording with native system audio). Zero Electron/WebView, zero Swift runtime, zero FFmpeg, zero `CoreImage`/`Metal` bloat.
- **Tech Stack**: `objc2` / `objc2-app-kit` + CoreAnimation (`CALayer` layer-hosting separation, zero-flash `CATransaction`) + `ScreenCaptureKit` (runtime-dispatched macOS 26 / 14–15 / 13) + `ImageIO` (Display P3 PNG/JPEG/GIF) + `Vision` (`VNRecognizeTextRequest`) + `AVFoundation` (`AVAssetWriter` hardware H.264/HEVC + `AVPlayerLayer` quick preview) + Carbon `RegisterEventHotKey` (zero Accessibility permission).
- **Source Layout**:
  - `src/core/` — Pure Rust domain logic (unit-testable): `geometry.rs`, `annotation.rs`, `pixel_ops.rs`, `stitch.rs`, `pin_state.rs`, `settings.rs`, `updater.rs`.
  - `src/platform/` — macOS system services: `capture.rs`, `window_snap.rs`, `hotkey.rs`, `ocr.rs`, `recorder.rs`, `pasteboard.rs`, `autostart.rs`.
  - `src/ui/` — `app_delegate.rs`, `glass.rs`, `overlay_window.rs`, `overlay_view.rs`, `toolbar.rs`, `pin_window.rs`, `scrolling_hud.rs`, `recording_hud.rs`, `settings_window.rs`, `updater_ui.rs`.
  - `src/bin/capo-sign.rs` — Local-only Ed25519 manifest signing helper CLI (never bundled into `Capo.app`).

## Repositories & Distribution Model (Scheme A: 3-Repo Separation)

- **Source Repo (Private)**: `MistRipple/Capo`
- **Public Release & Feedback Repo (Public)**: `MistRipple/capo-releases`
- **Homebrew Tap Repo (Public, Pure Index)**: `MistRipple/homebrew-tap` (`Casks/capo.rb`)
- **Bundle Identifier**: `dev.capo.app` (permanent)
- **Code signing** uses the stable MistRipple Code Signing identity for local packages. Sign inside out and verify both slices with the original bundle identifiers. Only an explicit development bundle may use `CODESIGN_IDENTITY=-`. For notarization, select the Developer ID identity and `MIST_NOTARY_PROFILE` before packaging. Keep private keys out of all repositories.

## Daily Dev & Local Install Commands

```bash
# Strict lint + unit tests
MACOSX_DEPLOYMENT_TARGET=13.0 cargo clippy --all-targets -- -D warnings
MACOSX_DEPLOYMENT_TARGET=13.0 cargo test

# Build and verify a Universal 2 bundle under dist/build/v<version>
./scripts/bundle_app.sh

```

## Critical Engineering & UX Invariants (Do Not Regress)

- **Anti-Deadlock Capture Order**: Never present fullscreen `level = 1000` capture overlays before ScreenCaptureKit returns valid frames, so macOS 15+ monthly TCC re-authorization alerts are never hidden underneath.
- **Layer-Hosting Separation & Zero-Flash Updates**: Keep frozen screen images, pinned `CGImage`s, and `AVPlayerLayer` inside dedicated host `NSView`s configured with `setLayer(...)` BEFORE `setWantsLayer(true)` and wrapped in `CATransaction::setDisableActions(true)`.
- **Chinese IME Composition Protection**: In `overlay_view.rs`, always check `text_view.hasMarkedText()` inside `textView:doCommandBySelector:` before handling `Enter` / `Escape`.
- **No `serde_derive` Proc-Macros**: Keep `serde_json` (`Value` + `json!`) without `serde_derive` and preserve `[profile.release.build-override] strip = false` for macOS 27 linker compatibility.
- **Minimal Linked Frameworks & Deployment Target**: Keep `default-features = false` on all `objc2-*` crates and `MACOSX_DEPLOYMENT_TARGET=13.0`; audit `otool -L` and `otool -l` before every release.
- **Homebrew 7 Cask Rules**: Use `depends_on macos: :ventura`, support both arm64 and x86_64, never use `--no-quarantine` or silent `postflight` `xattr`.

## Universal 2 build and release

Use the sibling `../MistKit` v1.0.0 checkout and the locked toolchain described in its README. Build for macOS 13.0 with both Apple Silicon and Intel slices. `scripts/bundle_app.sh` writes a development bundle under `dist/build/v<version>/`. `scripts/package_release.sh <version>` builds a separate versioned package, signs it and verifies the ZIP, DMG, manifest and Cask. Use `scripts/verify_local.sh` to repeat verification.

`scripts/release.sh <version>` publishes existing verified files only on explicit request. The manual CI workflow validates native tests and Universal 2 bundles with read-only access. It has no publication step.
