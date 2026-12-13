# MistHub

**MistHub · 纯 Rust 原生 macOS 应用商店** — 100% 纯 Rust + `objc2` / AppKit 编写的轻量级 macOS 应用商店与管理器（零 Electron、零 WebView、零 Swift 运行时），只收录纯 Rust 原生打造的 macOS 工具。

## 核心特性

- **原生 macOS Sequoia 风格体验**：支持自由缩放窗口（最小 `840×580`）、亮/暗色自适应、`⌘F` 即时搜索、零常驻设计（关窗即退出）。
- **纯净通用架构**：本体零内置应用特殊硬编码；所有图标全动态加载（已安装应用直接通过 `NSWorkspace` 读取本地 `.app` 图标，未安装应用从注册表拉取缓存）。
- **安装与更新校验**　官方版本验证 Ed25519 清单，固定归档使用注册表中的 SHA-256。两类来源共用安装事务，核对应用标识、版本、架构、系统要求和代码签名。应用交换后若启动失败会尝试回滚，无法恢复则保留备份并报告位置。
- **启动诊断与隔离修复**：内置全量应用健康扫描（检测 `com.apple.quarantine` 与代码签名完整性），一键解除隔离标记或跳转系统隐私设置。
- **安全审核脚本机制**：应用专属维护操作统一托管在 `MistRipple/misthub-registry` 的 `app-scripts/<id>/*.sh`，锁定 SHA-256，运行前强制展示风险提示与完整源码由用户确认。
- **开发者中心（GitHub OAuth Device Flow）**：普通用户下载、更新、卸载零登录；开发者免密钥只读登录 GitHub 后可一键导入公开仓库、选择本机 `.app` 自动读取精准 `Bundle ID` 并生成上架 PR / Issue。

## Universal 2

The app targets macOS 13.0 or newer on Apple Silicon and Intel. For the first upgrade from an arm64-only release, install the Universal 2 distribution using Homebrew or the signed installer.

From the [MacTool workspace root](../../README.md), run `cargo xtask build misthub` to create `dist/development/MistHub/MistHub.app`. Run `cargo xtask verify misthub` for native tests and both architectures. See [MistKit](../../crates/mistkit/README.md) and the [release guide](../../docs/distribution.md).
