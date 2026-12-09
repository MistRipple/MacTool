# Reko

Ultra-lightweight native macOS clipboard history & instant recall utility built in 100% pure Rust (`objc2` / `AppKit` / `SQLite FTS5` / on-demand `Vision` offline OCR / macOS 26+ Liquid Glass).

![Reko Vertical Split Liquid Glass Panel](screenshots/01-vertical-split-dark.jpg)

- **Public Distribution & Feedback**: [MistRipple/reko-releases](https://github.com/MistRipple/reko-releases)
- **Homebrew Tap**: [MistRipple/homebrew-tap](https://github.com/MistRipple/homebrew-tap) (`Casks/reko.rb`)

## Screenshots

| Offline Vision OCR Search | Paste-Style Bottom Bar & Paste Stack |
| :---: | :---: |
| ![Offline Vision OCR Search](screenshots/02-image-ocr-search.jpg) | ![Bottom Horizontal Bar & Paste Stack](screenshots/03-bottom-horizontal-bar.jpg) |

| Light Mode & Inline Editing | Native Settings & Appearance |
| :---: | :---: |
| ![Light Mode & Inline Editing](screenshots/04-inline-edit-light.jpg) | ![Native Settings Overview](screenshots/05-settings-general-dark.jpg) |

| Custom Global Hotkeys & Auto-Paste |
| :---: |
| ![Custom Global Hotkeys](screenshots/06-settings-shortcuts-light.jpg) |

## Local Development

```bash
cargo clippy --all-targets -- -D warnings
cargo test
./scripts/bundle_app.sh
```

See [AGENTS.md](./AGENTS.md) for architecture invariants, inside-out code signing, and Scheme A 3-repo release procedures.
