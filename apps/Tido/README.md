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
      <img src="docs/screenshots/01-clean-liquid-glass.png" alt="Tido 液态玻璃清理主界面" width="100%" />
      <br />
      <sub><b>全新液态玻璃界面（深色外观）</b>：极简顶部 6 标签导航 · 右上角常驻磁盘空间指示 · 零产品图标</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/02-space-sunburst.png" alt="Tido 空间分析三层同心旭日图" width="100%" />
      <br />
      <sub><b>空间分析（旭日图 + 排行）</b>：只读三层同心旭日图 · 悬停实时预览 · 任意层级下钻</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/03-brew-manager.png" alt="Tido 内置 Homebrew 管理器" width="100%" />
      <br />
      <sub><b>Homebrew 管理器</b>：已安装 / 可更新 / 发现安装 / 服务管理 · 主从详情与本机应用识别</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/04-monitor-timeline.png" alt="Tido 实时监控时间轴与进程检索" width="100%" />
      <br />
      <sub><b>实时系统监控</b>：CPU / GPU / 内存 / 网络与端口时间轴 · 应用与端口实时搜索 · 进程停止</sub>
    </td>
  </tr>
  <tr>
    <td align="center" colspan="2">
      <img src="docs/screenshots/05-settings-menubar.png" alt="Tido 状态栏指标开关与偏好设置" width="76%" />
      <br />
      <sub><b>状态栏自由搭配与偏好设置</b>：CPU / GPU / 内存 / 流量 / 磁盘 / 电源 / 温度独立开关 · 等宽防抖动实时预览</sub>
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
  - **系统优化**：先只读检测，再按勾选的任务执行和复核。访达预览异常时，可单独使用「刷新 QuickLook」。
  - **空间变化**：本机保存历史扫描快照，按「全部 / 增大 / 减小」对比目录体积增减，支持一键跳转原模块复查或清除快照。
  - **清理模式选择与统一弹窗**：清理按钮右侧下拉支持在「移至废纸篓」（默认）与「彻底清理」（强制二次确认）间切换；全系弹窗复用共享无图标液态玻璃确认框。
  - **Homebrew 管理器**：按需懒加载本地 Formula、Cask 与服务状态，支持发现搜索、升级/卸载/清理维护，并自动识别 `/Applications` 中已安装的本机同名应用。
  - **状态栏常驻与实时监控**：支持自由组合 CPU、GPU、内存、流量、磁盘、电池供电与温度指标（等宽防抖动）；提供悬浮实时详情面板与窗口内时间轴，支持按程序名/进程名/端口号检索并停止进程。
  - **偏好设置**：中/英文切换、外观（跟随系统 / 浅色 / 深色）、状态栏指标搭配、逐项管理保护路径以及基于 Ed25519 签名验证的应用内自动更新。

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

- **预览与清理分开**。空间分析中的大文件预览只读，最多展示占用最大的 500 项。历史快照只保存摘要，复查时沿用原目录和大小门槛，按当前保护路径重新扫描。
- **构建产物需要复核**。最近 7 天有活动的构建产物不参与批量全选，可以单独勾选。Xcode DerivedData 只列出各项目的 `Build`，SwiftPM 保留依赖检出目录。`node_modules` 缺少配套锁文件和安装记录、检测到安装后改动或疑似混入个人文件时会保留。安装记录和修改时间只能辅助判断来源。
- **逐项复查**。常规清理在执行前重新核对路径、文件身份、目录内容、Git 跟踪状态、当前用户启动项引用和占用情况。重复文件会再次逐字节比对，并在移动或删除前复核保留项和副本。启动项文件损坏或使用动态命令时，相关构建产物默认锁定。用户可逐项重新检查并确认仅本次解锁，随后仍须手动勾选，且只能移至废纸篓。清理前会再次检查启动项和其他保护条件，新增引用、文件变化、占用、Git 跟踪或无法核实的配置仍会阻止移动。无法静态证明脚本的完整行为，无法解析的字段类型也不能通过此复查解锁。应用归属盘点不完整时保留关联数据与残留。标准应用目录外的便携应用可能无法识别。
- **保护路径和挂载映像**。保护路径匹配会忽略大小写和常见的 Unicode 组合方式差异，在区分大小写的磁盘上可能多保留同名项。对识别出的磁盘映像及包含它们的清理目录，挂载中或无法核实挂载状态时会保留。请先在访达中推出映像。
- **检测与执行**。重新检测期间，列表标明上次的结果。执行页只显示已确认的任务，任务执行和复核结束后才计入完成数。取消会停止剩余操作，已完成的更改仍然生效。复核被中断的任务需要重新检测才能再次执行。结果按任务计数，另列跳过的文件或映像数量。
- **QuickLook 手动刷新**。macOS 没有提供可靠的缩略图异常判据。刷新会依次清空缩略图缓存、重置预览生成器，访达按需重建缩略图。刷新后按钮仍可用，QuickLook 不计入可优化项，也不会改变其他勾选。
- **访达偏好**。调整网络盘和 U 盘的 `.DS_Store` 设置时，每次写入前都重新核对两项偏好。即使只是从未设置变为明确关闭，也会停止后续写入。执行后再次读取，确认变更生效才计入结果。
- **只读审计**。App Nap 与磁盘映像验证检查只反映当前用户保存的偏好，受管理 Mac 的实际策略可能不同。Tido 只解析当前用户启动项中的静态路径。离线卷、无法解析的程序名或盘点不完整本身都不能证明启动项失效。
- **系统优化和应用瘦身**。数据库维护和应用替换前都会检查文件占用，无法确认时跳过。清除下载来源记录会永久删除数据库里的历史记录，保留文件本身的隔离标记。应用瘦身仅支持符合条件的 Apple Silicon 主机和 Developer ID 签名应用。替换前会验证副本，成功后原应用移入废纸篓。
- **本地历史**。扫描快照 `usage.json`（最多 24 条、16 MiB）和操作记录 `operations.json`（最多 200 条、4 MiB）仅保存在本机，可在「空间变化」分开清空。读写失败时会提示，损坏的历史不会被新记录静默覆盖。目录锁只协调遵守同一锁的 Tido 实例，其他程序仍可修改文件。
- **权限与并发**。Tido 不提权，不安装清理助手。检查可能看不到其他用户的进程或复杂脚本中的引用。检查和文件操作之间仍可能有其他进程重新打开或修改文件。建议先停用相关任务，优先使用废纸篓。永久删除不可撤销，目录删除中途失败可能已有部分文件被删除。
- 递归深度上限为 `160`，常规清理每批上限为 `100 GiB`。本机数据位于 `~/Library/Application Support/Tido/`、`~/Library/Preferences/dev.tido.app.plist` 与 `~/Library/Caches/dev.tido.app`。系统监控在本机采样，更新检查和下载需要联网。

### 反馈与建议

如遇问题或有功能建议，欢迎在 [GitHub Issues](https://github.com/MistRipple/tido-releases/issues/new/choose) 提交反馈。

---

## English

### Overview

Tido is a pure Rust + native AppKit macOS disk analyzer and conservative cleaner in the **MistRipple** suite (zero Electron, zero WebView, zero background daemon):

- **Zero-Preselection by Design**: Scans never auto-check files for deletion. Every removal requires explicit user selection, confirmation, and protected-path validation.
- **Trash-First Safety**: Cleanup moves items to Trash via `NSFileManager` (`trashItemAtURL`) when recoverable and enforces hard guardrails on system paths, running apps, symlink loops, and maximum batch delete size.
- **Features**
  - **Smart Clean**: User-scope caches, old logs, and `.dmg` / `.pkg` / `.mpkg` installers with Scope Bar filtering, live search (`⌘F`), and per-item protection locks.
  - **Disk Usage**: Read-only interactive 3-ring Sunburst + synchronized ranked list, clickable breadcrumbs, live hover inspector, and full list view.
  - **Large Files & Dev Clean**: Disk-allocated large file discovery plus build artifact (`target`, `node_modules`, `.build`, `.next`, `build`, `__pycache__`) and Xcode DerivedData cleanup.
  - **Uninstall Apps & App Leftovers**: App bundle + personal Library inspection, nested Helper/AppEx and Input Method ownership tracking, and per-item skip diagnostics.
  - **Duplicates**: Size -> partial hash -> full streaming SHA-256 -> byte-for-byte verification with copy-aware anchor retention and APFS clone guidance.
  - **Social Media**: Native app-icon read-only capacity breakdown for messaging containers (Finder reveal only; no speculative parsing of private chat DBs).
  - **Optimize** runs read-only checks, then applies and verifies the tasks you select. Use **Refresh QuickLook** separately for Finder preview issues.
  - **Changes**: Local directory size snapshots with All / Grown / Shrunk filtering and quick jump-back inspection.
  - **Homebrew Manager**: Lazy-loads local Formulae, Casks, and Services with search, update/uninstall/maintenance actions, and automatic detection of matching local apps in `/Applications`.
  - **Menu Bar Telemetry & Live Monitor**: Toggle individual CPU, GPU, memory, network, disk, battery/power, and temperature readouts with fixed-width alignment, live popover, timeline charts, and app/process/port search with process stop actions.
  - **Cleanup Mode & Dialogs**: Split-dropdown cleanup button defaults to Trash with explicit confirmation for permanent delete, using shared icon-free Liquid Glass modal dialogs.
  - **Settings**: Bilingual (Chinese / English), Light / Dark / System appearance, menu bar metric toggles, per-item Protected Paths card, and Ed25519-verified in-app updates.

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

### Safety and limits

- **Read-only previews.** Disk Usage shows up to 500 of the largest files. History stores summaries. Reviewing a snapshot starts a fresh scan with the original folder and size threshold and the current protected paths.
- **Build products.** Outputs active within seven days require individual selection. Xcode DerivedData cleanup offers only each project’s `Build` directory. SwiftPM checkouts stay in place. Missing lock or install records, detected edits after installation, and suspected personal files can keep a `node_modules` tree locked. These checks cannot prove the origin of every file.
- **Before removal.** Cleanup checks each path, file identity, directory contents, Git index, user LaunchAgent references and current usage. Duplicates are compared byte for byte again. Both the keeper and the copy are rechecked immediately before removal. Damaged or dynamic LaunchAgents lock related build products by default. A user can recheck and confirm a one-time unlock for an individual folder. It still needs manual selection and can only be moved to Trash. LaunchAgents and other protections are checked again before cleanup. New references, changed files, usage, Git tracking or configuration fields that cannot be verified still block the move. Script behavior cannot be fully established from static paths. Invalid field types do not qualify for this review. Incomplete app inventories lock associated data and leftovers. Portable apps outside standard locations can be missed.
- **Protected paths and mounted images.** Exclusions ignore case and common Unicode composition differences. On case-sensitive volumes this can protect additional names. A recognized disk image and its enclosing cleanup directory are kept if the image is attached or the mount inventory cannot be verified. Eject it in Finder first.
- **Checks and progress.** A new check labels the previous results while it runs. The execution view lists only confirmed tasks and counts each task after verification. Cancelling stops remaining work and keeps completed changes. A task whose verification was interrupted needs a fresh check before you can run it again. The result counts tasks separately from skipped files or disk images.
- **Manual QuickLook refresh.** macOS provides no reliable signal for broken thumbnails. Refreshing clears the thumbnail cache and resets preview generators. Finder rebuilds thumbnails on demand. The button stays available after a refresh. QuickLook never adds to the actionable count or changes your other selections.
- **Finder preferences.** Tido checks both network and USB `.DS_Store` preferences before each write. Even a change from unset to explicitly disabled stops further writes. Tido reads the preferences again to confirm each change before counting it.
- **Read-only audits.** App Nap and disk image verification checks reflect stored user preferences. Effective policy on a managed Mac may differ. Tido inspects static paths in the current user’s LaunchAgents. Offline volumes, unresolved program names and incomplete inventories alone cannot establish that a job is broken.
- **Optimization and app thinning.** Database maintenance and app replacement check for open files and skip the operation if usage cannot be verified. Clearing download history permanently removes database records and leaves file quarantine flags intact. Thinning is available on Apple Silicon for eligible Developer ID-signed apps. Tido verifies the staged copy before replacement and moves the original to Trash on success.
- **Local history.** Snapshots in `usage.json` (up to 24 entries and 16 MiB) and activity in `operations.json` (up to 200 entries and 4 MiB) stay on this Mac. Clear each separately in Changes. Tido reports read and write failures and preserves damaged history when adding entries. Directory locks coordinate cooperating Tido instances. Other programs can still modify the files.
- **Permissions and concurrent changes.** Tido runs without privilege escalation or a cleanup helper. Other users’ processes and complex script references may be invisible. A file can be reopened or changed between verification and removal. Stop related jobs first and prefer Trash. Permanent deletion is irreversible and can partially remove a directory on failure.
- Traversal depth is capped at `160` and regular cleanup is limited to `100 GiB` per batch. System monitoring runs locally. Update checks and downloads use the network.

## Universal 2

The app targets macOS 13.0 or newer on Apple Silicon and Intel. For the first upgrade from an arm64-only release, install the Universal 2 distribution using Homebrew or the signed installer.

From the [MacTool workspace root](../../README.md), run `cargo xtask build tido` to create `dist/development/Tido/Tido.app`. Run `cargo xtask verify tido` for native tests and both architectures. See [MistKit](../../crates/mistkit/README.md) and the [release guide](../../docs/distribution.md).
