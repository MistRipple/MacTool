# Meno

Native macOS Finder right-click **New File** utility built primarily in pure Rust (`objc2` / `objc2-app-kit` / `objc2-foundation`) with a minimal Objective-C `FIFinderSync` bridge.

- **Public Distribution & Feedback**: [MistRipple/meno-releases](https://github.com/MistRipple/meno-releases)
- **Homebrew Tap**: [MistRipple/homebrew-tap](https://github.com/MistRipple/homebrew-tap) (`Casks/meno.rb`)

## Local Development

```bash
cargo clippy --all-targets -- -D warnings
cargo test
./scripts/bundle_app.sh
```

### Local Intel packaging

```bash
rustup target add x86_64-apple-darwin
MACOS_ARCH=x86_64 CODESIGN_IDENTITY=- ./scripts/package_release.sh
```

The app, ZIP, DMG, and checksums go to `dist/x86_64/`. Set the same variables with `./scripts/bundle_app.sh` to build just the app. Both scripts default to the machine architecture and use `dist/` for `arm64`. Set `CARGO_TARGET_DIR` to use a different Rust build directory.

See [AGENTS.md](./AGENTS.md) for architecture notes, inside-out code signing, and release procedures.
