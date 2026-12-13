# Tido — MistRipple macOS utility

- Keep app logic in Rust 2024, using objc2 for AppKit, Foundation and QuartzCore. Keep the bundle identifier dev.tido.app. No WebView, Swift runtime, launch agent or elevated cleanup helper.
- Treat scans as read-only. Never restore a deletion plan from a snapshot. Keep manual review, exact path checks, running-app checks, protected roots, keeper validation, and NSFileManager Trash. Tests use generated fixtures only.
- Keep visible strings bilingual with Lang, system semantic colors, original desktop icon and SF Symbols. Don't block AppKit with directory traversal. Keep worker cancellation and generation checks.
- Local validation and packaging commands are in README.md. Verify minos 13.0, signing identity, DR, frameworks and both archives with scripts/verify_local.sh. The package step signs latest.json with the matching local key. Verification is read-only.
- Source is private MistRipple/Tido. Public binaries and issue templates belong to MistRipple/tido-releases. The shared MistRipple/homebrew-tap contains only the index. After publication, maintain Casks/tido.rb and update both language tables. For MistHub use dev.tido.app, the embedded Ed25519 key and the same support, preferences and cache paths as the Cask.
- Only publish when requested. First update Cargo.toml, Cargo.lock and assets/Info.plist including the incrementing build number. Verify the source remote and create the public distribution repository with issue templates before running scripts/release.sh. That script pushes a version tag, publishes to both release targets and writes the shared Cask. Keep the offline key ~/.config/tido/update_signing.key private. Never include the signing binary in the app.
- After publishing verify Homebrew with brew trust --cask mistripple/tap/tido, brew info --cask mistripple/tap/tido and brew fetch --force --cask mistripple/tap/tido. Verify the public manifest, app update path and MistHub listing. Use manual CI only.

## Universal 2 build and release

Use the sibling `../MistKit` v1.0.0 checkout and the locked toolchain described in its README. Build for macOS 13.0 with both Apple Silicon and Intel slices. `scripts/bundle_app.sh` writes a development bundle under `dist/build/v<version>/`. `scripts/package_release.sh <version>` builds a separate versioned package, signs it and verifies the ZIP, DMG, manifest and Cask. Use `scripts/verify_local.sh` to repeat verification.

`scripts/release.sh <version>` publishes existing verified files only on explicit request. The manual CI workflow validates native tests and Universal 2 bundles with read-only access. It has no publication step.
