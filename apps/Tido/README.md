<div align="center">

# Tido

**纯粹 Rust 编写的轻量级 macOS 原生磁盘空间分析与安全清理工具**

[![Release](https://img.shields.io/github/v/release/MistRipple/tido-releases?label=Release&color=0a84ff)](https://github.com/MistRipple/tido-releases/releases/latest)
[![Platform](https://img.shields.io/badge/macOS-13.0%2B%20Universal%202-black?logo=apple)](https://github.com/MistRipple/tido-releases)
[![Tech](https://img.shields.io/badge/Rust-Pure%20Native%20AppKit-orange?logo=rust)](https://github.com/MistRipple/tido-releases)
[![Feedback](https://img.shields.io/badge/Issues-问题反馈与建议-green)](https://github.com/MistRipple/tido-releases/issues/new/choose)

[中文说明](#中文说明) · [English](#english)

</div>

---

## 产品预览

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/01-smart-clean.png" alt="Tido 智能清理主界面" width="100%" />
      <br />
      <sub><b>智能清理（浅色外观）</b>：左栏分类导航 · 底部储存状态 · 安全规则引擎</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/02-space-treemap.png" alt="Tido 空间分析 Treemap 视图" width="100%" />
      <br />
      <sub><b>空间分析（Treemap + 列表）</b>：只读分层树状图 · 下钻定位大目录</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/03-duplicates-dark.png" alt="Tido 重复文件深色模式" width="100%" />
      <br />
      <sub><b>重复文件（深色外观）</b>：全量 SHA-256 校验 · 每组自动锚定保留副本</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/04-settings-protected.png" alt="Tido 偏好设置与保护路径" width="100%" />
      <br />
      <sub><b>偏好设置与保护路径</b>：逐项增删保护路径 · 中英双语 · Ed25519 自更新</sub>
    </td>
  </tr>
</table>

---

## 中文说明

### 核心定位

Tido 是 **MistRipple** 套件下的纯粹 Rust + AppKit 原生 macOS 磁盘空间分析与保守清理工具（零 Electron、零 WebView、零后台常驻守护进程）：

- **零预选（Zero-Preselection）**：扫描完成后不自动勾选任何项目，所有删除动作都必须由你显式勾选并确认，且支持保护路径二次拦截。
- **默认移入废纸篓**：清理与卸载操作默认使用原生 `NSFileManager trashItemAtURL`，保留 `Put Back` 恢复路径；系统敏感路径与运行中应用残留强制拦截。
- **确定性规则与真实校验**：
  - **智能清理**：扫描个人账户允许路径下的应用缓存、旧日志与 `.dmg` / `.pkg` / `.mpkg` 安装包；支持 Apple Scope Bar 分类筛选、实时关键词过滤（`⌘F`）与逐项加锁保护。
  - **空间分析**：只读交互式三层同心旭日图（Sunburst）+ 右侧联动占用排行、可点击面包屑与列表视图，支持实时悬停预览与任意层级下钻，不修改任意文件。
  - **大型文件 & 开发者清理**：大文件磁盘占用阈值定位、`node_modules` / `target` / `.build`（SwiftPM）/ `.next` / Gradle `build` / `__pycache__` 等构建产物识别与 Xcode DerivedData 清理（清理前检测 Xcode 等活跃宿主）。
  - **应用卸载 & 应用残留**：扫描 `/Applications` 及对应个人目录关联项，同时盘点应用内嵌套 Helper / LoginItem / AppEx 与输入法/偏好面板归属，按活跃进程与保护规则过滤并逐项报告跳过原因。
  - **重复文件**：Size -> 部分哈希 -> 流式全量 SHA-256 -> 逐字节复核，智能优先保留非副本原件，同时提示 APFS 克隆共享块语义。
  - **社交软件**：扫描 WeChat / QQ / Telegram / Slack 等容器目录并读取原生应用图标，仅限访达查看定位与只读容量评估，不猜测内部聊天数据库结构。
  - **空间变化**：本机保存历史扫描快照，按「全部 / 增大 / 减小」对比目录体积增减，支持一键跳转原模块复查或清除快照。
  - **偏好设置**：中/英文切换、外观（跟随系统 / 浅色 / 深色）、逐项管理保护路径（支持单条移除保护与访达定位）以及基于 Ed25519 签名验证的应用内自动更新。

### 安装与使用

#### 方式一：Homebrew Cask（推荐）

```bash
brew tap MistRipple/tap
brew trust --cask mistripple/tap/tido
brew install --cask MistRipple/tap/tido
```

Tido 使用 MistRipple 自签名，未经 Apple 公证。请核对下载来源和 SHA-256，首次打开时按 macOS 的安全提示操作。

升级与卸载：

```bash
brew upgrade --cask MistRipple/tap/tido
brew uninstall --cask MistRipple/tap/tido
# 如需连带清理本地偏好设置、缓存与历史快照，请加 --zap
brew uninstall --cask --zap MistRipple/tap/tido
```

#### 方式二：手动下载 DMG

前往 [Latest Release](https://github.com/MistRipple/tido-releases/releases/latest) 下载 `Tido-v<version>-universal.dmg`（或 `.zip`），拖入 `/Applications`。

### 安全边界与声明

- 仅在用户可写范围扫描与操作；不会读取或修改 SIP 受保护路径与外部 Root/系统卷私有区域。
- 单节点深度保护（上限 `160`）、全局枚举上限与单次删除总量护栏（默认 `100 GiB`），避免符号链接回环或异常批量误删。
- 数据全部保存在本机：`~/Library/Application Support/Tido/`、`~/Library/Preferences/dev.tido.app.plist` 与 `~/Library/Caches/dev.tido.app`，无任何遥测、分析上报或第三方联网。

### 反馈与建议

如遇问题或有功能建议，欢迎在 [GitHub Issues](https://github.com/MistRipple/tido-releases/issues/new/choose) 提交反馈。

---

## English

### Overview

Tido is a pure Rust + native AppKit macOS disk analyzer and conservative cleaner in the **MistRipple** suite (zero Electron, zero WebView, zero background daemon):

- **Zero-Preselection by Design**: Scans never auto-check files for deletion. Every removal requires explicit user selection, confirmation, and protected-path validation.
- **Trash-First Safety**: Cleanup moves items to Trash via `NSFileManager` (`trashItemAtURL`) when recoverable and enforces hard guardrails on system paths, running apps, symlink loops, and maximum batch delete size.
- **Ten Focused Views**:
  - **Smart Clean**: User-scope caches, old logs, and `.dmg` / `.pkg` / `.mpkg` installers with Scope Bar filtering, live search (`⌘F`), and per-item protection locks.
  - **Disk Usage**: Read-only interactive 3-ring Sunburst + synchronized ranked list, clickable breadcrumbs, live hover inspector, and full list view.
  - **Large Files & Dev Clean**: Disk-allocated large file discovery plus build artifact (`target`, `node_modules`, `.build`, `.next`, `build`, `__pycache__`) and Xcode DerivedData cleanup.
  - **Uninstall Apps & App Leftovers**: App bundle + personal Library inspection, nested Helper/AppEx and Input Method ownership tracking, and per-item skip diagnostics.
  - **Duplicates**: Size -> partial hash -> full streaming SHA-256 -> byte-for-byte verification with copy-aware anchor retention and APFS clone guidance.
  - **Social Media**: Native app-icon read-only capacity breakdown for messaging containers (Finder reveal only; no speculative parsing of private chat DBs).
  - **Changes**: Local directory size snapshots with All / Grown / Shrunk filtering and quick jump-back inspection.
  - **Settings**: Bilingual (Chinese / English), Light / Dark / System appearance, per-item Protected Paths card, and Ed25519-verified in-app updates.

### Installation

#### Homebrew Cask

```bash
brew tap MistRipple/tap
brew trust --cask mistripple/tap/tido
brew install --cask MistRipple/tap/tido
```

Tido is self-signed and has not been notarized by Apple. Verify the download and follow the macOS security prompts.

#### Manual Download

Download `Tido-v<version>-universal.dmg` from [Latest Release](https://github.com/MistRipple/tido-releases/releases/latest) and drag `Tido.app` into `/Applications`.

### Requirements

- macOS 13.0 (Ventura) or newer
- Apple Silicon (`arm64`) and Intel (`x86_64`)

清理前会复查项目标记与应用安装情况。应用目录扫描不完整、构建产物混有文档或源码时，相关项目只读。标准应用目录外的便携应用可能无法识别。空间变化复查沿用快照的目录和大小门槛，并采用当前保护规则。

## Universal 2

The app targets macOS 13.0 or newer on Apple Silicon and Intel. For the first upgrade from an arm64-only release, install the Universal 2 distribution using Homebrew or the signed installer.

From the [MacTool workspace root](../../README.md), run `cargo xtask build tido` to create `dist/development/Tido/Tido.app`. Run `cargo xtask verify tido` for native tests and both architectures. See [MistKit](../../crates/mistkit/README.md) and the [release guide](../../docs/distribution.md).
