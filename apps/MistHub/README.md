# MistHub

**MistHub · Rust 核心 macOS 应用商店与管理器** — 100% 纯 Rust + `objc2` / AppKit 编写的轻量级 macOS 应用商店、Homebrew 管理器与应用卸载器（零 Electron、零 WebView、零 Swift 运行时）。MistRipple 自研套件保持纯 Rust 原生架构，社区目录收录 Rust 占比 ≥ 50% 的优秀开源 macOS 工具（不限前端 UI 框架）。

## 核心特性

- **原生 macOS 液态玻璃工作台体验**：极窄 76pt 液态玻璃图标轨搭配纯净双栏内容画布，支持自由缩放窗口（最小 `840×580`）、亮/暗色自适应、`⌘K` 即时搜索、3 卡精选聚光灯与零常驻设计（关窗即退出）。
- **纯净通用架构与智能精选**：本体零内置应用特殊硬编码；自动识别本机芯片架构（Apple Silicon / Intel）并按架构筛选可用安装包，列表与详情直观展示作者归属、收录来源、版本及最新更新时间，精选推荐自动均衡官方与社区优质更新。
- **安装与更新校验**：官方版本验证 Ed25519 清单，固定归档使用注册表中的 SHA-256。两类来源共用安装事务，核对应用标识、版本、架构、系统要求和代码签名。应用交换后若启动失败会尝试回滚，无法恢复则保留备份并报告位置。
- **统一的 Homebrew 管理与全机应用卸载**：Homebrew 与应用卸载共用一致的头部、分段切换与底部操作栏交互；Homebrew 按需懒加载 Formula、Cask 与后台服务，Cask 卸载支持同步扫描并勾选清理 `~/Library` 绑定残留（废纸篓 / 彻底清理双模式），内置社交聊天数据与多副本共享保护，永不请求 `sudo`。
- **启动诊断与隔离修复**：内置全量应用健康扫描（检测 `com.apple.quarantine` 与代码签名完整性），一键解除隔离标记或跳转系统隐私设置。
- **安全审核脚本机制**：应用专属维护操作统一托管在 `MistRipple/misthub-registry` 的 `app-scripts/<id>/*.sh`，锁定 SHA-256，运行前强制展示风险提示与完整源码由用户确认。
- **开发者中心（GitHub OAuth Device Flow）**：普通用户下载、更新、卸载零登录；开发者免密钥只读登录 GitHub 后可一键导入公开仓库、选择本机 `.app` 自动读取精准 `Bundle ID` 并生成上架 PR / Issue。

## Universal 2

The app targets macOS 13.0 or newer on Apple Silicon and Intel. For the first upgrade from an arm64-only release, install the Universal 2 distribution using Homebrew or the signed installer.

From the [MacTool workspace root](../../README.md), run `cargo xtask build misthub` to create `dist/development/MistHub/MistHub.app`. Run `cargo xtask verify misthub` for native tests and both architectures. See [MistKit](../../crates/mistkit/README.md) and the [release guide](../../docs/distribution.md).
