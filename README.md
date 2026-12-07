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

See [AGENTS.md](./AGENTS.md) for architecture notes, inside-out code signing, and release procedures.
