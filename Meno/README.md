# Meno

Native macOS Finder right-click **New File** utility with a Rust core (`objc2` / `objc2-app-kit` / `objc2-foundation`) with a minimal Objective-C `FIFinderSync` bridge.

- **Public Distribution & Feedback**: [MistRipple/meno-releases](https://github.com/MistRipple/meno-releases)
- **Homebrew Tap**: [MistRipple/homebrew-tap](https://github.com/MistRipple/homebrew-tap) (`Casks/meno.rb`)

## Local Development

```bash
cargo clippy --all-targets -- -D warnings
cargo test
./scripts/bundle_app.sh
```

See [AGENTS.md](./AGENTS.md) for architecture notes, inside-out code signing, and release procedures.

## Universal 2

The native application targets macOS 13.0 on Apple Silicon and Intel. The first upgrade from an arm64-only release requires a new installer or Homebrew upgrade after publication. Subsequent updates use a single signed Universal 2 archive.

For local development, use the `Meno/` member of the private [MacTool workspace](../README.md). Install the macOS command line tools and Rust 1.91.0, then run `rustup target add aarch64-apple-darwin x86_64-apple-darwin`. The shared Rust library links statically. Build instructions and signing details are in [MistKit](../MistKit/README.md).
