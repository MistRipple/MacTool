# MistHub

**MistHub · 纯 Rust 原生 macOS 应用商店** — 100% 纯 Rust + `objc2` / AppKit 编写的轻量级 macOS 应用商店与管理器（零 Electron、零 WebView、零 Swift 运行时、仅链接 5 个核心系统框架），只收录纯 Rust 原生打造的 macOS 工具。

## 核心特性

- **原生 macOS Sequoia 风格体验**：支持自由缩放窗口（最小 `840×580`）、亮/暗色自适应、`⌘F` 即时搜索、零常驻设计（关窗即退出）。
- **纯净通用架构**：本体零内置应用特殊硬编码；所有图标全动态加载（已安装应用直接通过 `NSWorkspace` 读取本地 `.app` 图标，未安装应用从注册表拉取缓存）。
- **高安全校验安装与热更新**：同时支持 `.zip` 与 `.dmg`（无界面静默挂载提取），强制校验 **Ed25519 签名 + SHA-256 + Bundle ID + 代码签名**，APFS 原子替换，失败自动回滚。
- **启动诊断与隔离修复**：内置全量应用健康扫描（检测 `com.apple.quarantine` 与代码签名完整性），一键解除隔离标记或跳转系统隐私设置。
- **安全审核脚本机制**：应用专属维护操作统一托管在 `MistRipple/misthub-registry` 的 `app-scripts/<id>/*.sh`，锁定 SHA-256，运行前强制展示风险提示与完整源码由用户确认。
- **开发者中心（GitHub OAuth Device Flow）**：普通用户下载、更新、卸载零登录；开发者免密钥只读登录 GitHub 后可一键导入公开仓库、选择本机 `.app` 自动读取精准 `Bundle ID` 并生成上架 PR / Issue。

## 本地构建与发布

```bash
cargo clippy --all-targets -- -D warnings
cargo test
./scripts/bundle_app.sh
open dist/MistHub.app

# 正式发布（方案 A 三仓分离 + Homebrew 7 Cask + Ed25519 签名 latest.json）
./scripts/release.sh 0.1.0
```

### Intel 试点

```bash
rustup target add x86_64-apple-darwin --toolchain 1.97.0
RUSTUP_TOOLCHAIN=1.97.0 MACOS_ARCH=x86_64 CODESIGN_IDENTITY=- ./scripts/package_release.sh
```

试点 ZIP、DMG 和校验和输出到 `dist/x86_64`。本地打包在宿主架构运行测试。
`Intel smoke test` 工作流在 Intel runner 上运行同一套测试和打包，并保存测试产物。

共享目录中的 `install` 和 `arch` 继续为旧客户端提供原有安装来源。试点应用可新增
`installByArch.x86_64`，复用现有 `install` 对象格式并将 Intel 签名清单设为
`latest-x86_64.json`。MistHub 自更新也按此命名选择清单。公开目录应在 Intel 安装包
和对应的签名清单可用后接入。
