# Reko

Ultra-lightweight native macOS clipboard history & instant recall utility built in 100% pure Rust (`objc2` / `AppKit` / `SQLite FTS5` / on-demand `Vision` offline OCR / macOS 26+ Liquid Glass).

- **Public Distribution & Feedback**: [MistRipple/reko-releases](https://github.com/MistRipple/reko-releases)
- **Homebrew Tap**: [MistRipple/homebrew-tap](https://github.com/MistRipple/homebrew-tap) (`Casks/reko.rb`)

## Local Development

```bash
cargo clippy --all-targets -- -D warnings
cargo test
./scripts/bundle_app.sh
```

See [AGENTS.md](./AGENTS.md) for architecture invariants, inside-out code signing, and Scheme A 3-repo release procedures.
