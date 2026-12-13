# Tido — MistRipple macOS utility

- Keep app logic in Rust 2024, using objc2 for AppKit, Foundation and QuartzCore. Keep the bundle identifier dev.tido.app. No WebView, Swift runtime, launch agent or elevated cleanup helper.
- Treat scans as read-only. Never restore a deletion plan from a snapshot. Keep manual review, exact path checks, running-app checks, protected roots, keeper validation, and NSFileManager Trash. Tests use generated fixtures only.
- Keep visible strings bilingual with Lang, system semantic colors, original desktop icon and SF Symbols. Don't block AppKit with directory traversal. Keep worker cancellation and generation checks.
- Source lives under `apps/Tido/` in the private `MistRipple/MacTool` workspace. Public binaries and issue templates belong to MistRipple/tido-releases. The shared MistRipple/homebrew-tap contains only the index. After publication, maintain Casks/tido.rb and update both language tables. For MistHub use dev.tido.app, the embedded Ed25519 key and the same support, preferences and cache paths as the Cask.

## Workspace operations

Use [MacTool](../../AGENTS.md) and the [distribution guide](../../docs/distribution.md) from the repository root. The member is `apps/Tido`. Run `cargo xtask build tido` to generate a development bundle and `cargo xtask verify tido` to validate this member. The input icon is `assets/AppIcon.png`. Keep the existing product key, signing policy, installed data and bundle identifiers. The offline signer belongs to xtask.
