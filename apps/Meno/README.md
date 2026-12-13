# Meno

Native macOS Finder right-click **New File** utility with a Rust core (`objc2` / `objc2-app-kit` / `objc2-foundation`) with a minimal Objective-C `FIFinderSync` bridge.

- **Public Distribution & Feedback**: [MistRipple/meno-releases](https://github.com/MistRipple/meno-releases)
- **Homebrew Tap**: [MistRipple/homebrew-tap](https://github.com/MistRipple/homebrew-tap) (`Casks/meno.rb`)

## Universal 2

The app targets macOS 13.0 or newer on Apple Silicon and Intel. For the first upgrade from an arm64-only release, install the Universal 2 distribution using Homebrew or the signed installer.

From the [MacTool workspace root](../../README.md), run `cargo xtask build meno` to create `dist/development/Meno/Meno.app`. Run `cargo xtask verify meno` for native tests and both architectures. See [MistKit](../../crates/mistkit/README.md) and the [release guide](../../docs/distribution.md).
