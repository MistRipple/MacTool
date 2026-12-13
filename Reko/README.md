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

备份在后台执行，可在设置里取消。导出按块写入，导入先校验密文，再逐项暂存并事务提交。当前单个备份上限为 1 GiB，解码后的附件总量上限为 768 MiB。超过限制时会中止，原记录保留。

## Universal 2

The native application targets macOS 13.0 on Apple Silicon and Intel. The first upgrade from an arm64-only release requires a new installer or Homebrew upgrade after publication. Subsequent updates use a single signed Universal 2 archive.

For local development, use the `Reko/` member of the private [MacTool workspace](../README.md). Install the macOS command line tools and Rust 1.91.0, then run `rustup target add aarch64-apple-darwin x86_64-apple-darwin`. The shared Rust library links statically. Build instructions and signing details are in [MistKit](../MistKit/README.md).
