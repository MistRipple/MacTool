# Reko

Ultra-lightweight native macOS clipboard history & instant recall utility built in 100% pure Rust (`objc2` / `AppKit` / `SQLite FTS5` / on-demand `Vision` offline OCR / macOS 26+ Liquid Glass).

![Reko Vertical Split Liquid Glass Panel](docs/screenshots/01-vertical-split-dark.jpg)

- **Public Distribution & Feedback**: [MistRipple/reko-releases](https://github.com/MistRipple/reko-releases)
- **Homebrew Tap**: [MistRipple/homebrew-tap](https://github.com/MistRipple/homebrew-tap) (`Casks/reko.rb`)

## Screenshots

| Offline Vision OCR Search | Paste-Style Bottom Bar & Paste Stack |
| :---: | :---: |
| ![Offline Vision OCR Search](docs/screenshots/02-image-ocr-search.jpg) | ![Bottom Horizontal Bar & Paste Stack](docs/screenshots/03-bottom-horizontal-bar.jpg) |

| Light Mode & Inline Editing | Native Settings & Appearance |
| :---: | :---: |
| ![Light Mode & Inline Editing](docs/screenshots/04-inline-edit-light.jpg) | ![Native Settings Overview](docs/screenshots/05-settings-general-dark.jpg) |

| Custom Global Hotkeys & Auto-Paste |
| :---: |
| ![Custom Global Hotkeys](docs/screenshots/06-settings-shortcuts-light.jpg) |

备份在后台执行，可在设置里取消。导出按块写入，导入先校验密文，再逐项暂存并事务提交。当前单个备份上限为 1 GiB，解码后的附件总量上限为 768 MiB。超过限制时会中止，原记录保留。

## Universal 2

The app targets macOS 13.0 or newer on Apple Silicon and Intel. For the first upgrade from an arm64-only release, install the Universal 2 distribution using Homebrew or the signed installer.

From the [MacTool workspace root](../../README.md), run `cargo xtask build reko` to create `dist/development/Reko/Reko.app`. Run `cargo xtask verify reko` for native tests and both architectures. See [MistKit](../../crates/mistkit/README.md) and the [release guide](../../docs/distribution.md).
