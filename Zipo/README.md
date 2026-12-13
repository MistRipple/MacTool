# Zipo

原生、极简、支持 **AES-256 加密压缩** 与 **不解压预览** 的 macOS 归档工具（独立运行，零 Electron，零后台常驻）。

[![macOS 13+](https://img.shields.io/badge/macOS-13.0%2B%20(Universal%202)-007AFF?style=flat-square&logo=apple)](https://github.com/MistRipple/zipo-releases/releases/latest)
[![Pure Rust](https://img.shields.io/badge/Built%20with-Pure%20Rust%20%2B%20AppKit-DEA584?style=flat-square&logo=rust)](https://github.com/MistRipple/zipo-releases)
[![Release](https://img.shields.io/github/v/release/MistRipple/zipo-releases?style=flat-square&label=Latest&color=2EA043)](https://github.com/MistRipple/zipo-releases/releases/latest)

---

## 产品预览

<table>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/01-welcome.png" alt="Zipo 主界面与拖放入口" />
      <p align="center"><b>极简拖放入口</b> — 拖入压缩包直接预览，拖入文件/文件夹一键加密压缩</p>
    </td>
    <td width="50%">
      <img src="docs/screenshots/02-archive-browser.png" alt="Zipo 不解压预览与部分提取" />
      <p align="center"><b>不解压直接浏览</b> — 树形目录、包内搜索、单击选中/部分提取、双击单文件预览</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/screenshots/03-encrypt-compress.png" alt="Zipo AES-256 加密压缩面板" />
      <p align="center"><b>AES-256 加密压缩</b> — 支持 ZIP AES-256 与 7z 隐藏文件名，自动过滤 macOS 隐藏垃圾文件</p>
    </td>
    <td width="50%">
      <img src="docs/screenshots/04-settings-finder.png" alt="Zipo 独立访达右键扩展设置" />
      <p align="center"><b>独立访达右键扩展</b> — <code>ZipoFinderSync.appex</code> 独立沙盒运行，支持折叠子菜单或平铺展开</p>
    </td>
  </tr>
</table>

---

## 核心特性

### 1. 强加密压缩 & 安全解压
- **ZIP (AES-256)**：跨平台标准 AES-256 加密，兼容 macOS / Windows / Linux 主流工具
- **7z (AES-256 + 加密文件名)**：支持同时加密归档文件头，不输入正确密码连包内文件名列表都不可见
- **RAR 只读预览与解压**：支持 RAR4 / RAR5 及带密码的加密 RAR 压缩包
- **错误密码即时提示**：密码错误触发系统提示音与明确红字报错，可直接重试不丢失上下文

### 2. 支持格式矩阵

| 格式 | 不解压预览 | 解压 | 创建压缩包 | 加密支持 | 引擎说明 |
| :--- | :---: | :---: | :---: | :---: | :--- |
| **ZIP** | ✅ | ✅ | ✅ | AES-256 | Rust 格式库 |
| **7z** | ✅ | ✅ | ✅ | AES-256 + 加密文件名 | Rust 格式库 |
| **TAR / TAR.GZ / TAR.ZST / TAR.XZ / TAR.BZ2** | ✅ | ✅ | ✅ | — | Rust 格式库 |
| **RAR (RAR4 / RAR5)** | ✅ | ✅ | — | 支持密码解密 | 独立只读解压支持 |
| **单文件 `.gz` / `.xz` / `.bz2` / `.zst`** | ✅ | ✅ | — | — | 纯 Rust |

### 3. 智能防套娃解压 & 跨平台无坑体验
- **智能解压**：单顶层目录自动直接释放不套娃；散落多文件自动建立同名目录，不再把桌面/下载目录炸满
- **Finder 原生浏览交互**：单击选中（支持 `⌘` / `⇧` 多选与表头全选）、一键提取选中项、双击进入子目录或临时预览单文件（退出自动清理缓存）
- **Windows 中文乱码自动修复**：自动识别并修复 GBK / GB18030 / Big5 / Shift-JIS 编码的 ZIP 文件名
- **macOS 垃圾自动清理**：压缩时默认过滤 `.DS_Store`、`__MACOSX`、`._*`，发给 Windows 同事不再尴尬
- **安全防护**：内置 Zip Slip (`../`) 路径穿越拦截与符号链接安全校验

### 4. 独立访达右键扩展（`ZipoFinderSync.appex`）
- 独立 Bundle ID（`dev.zipo.app.finder-sync`），严格沙盒隔离，与其他访达扩展完全独立运行、互不干扰
- 右键压缩包：预览内容 / 智能解压 / 直接解压 / 解压到指定目录
- 右键文件或文件夹：快速压缩为 ZIP / 加密压缩与更多选项
- 支持「折叠子菜单（Zipo ▶）」与「平铺展开」两种右键样式，可在设置中一键启用与切换

### 5. 原生轻量化设计
- Rust 主程序和原生 AppKit（macOS 26+ 自动启用 Liquid Glass，macOS 13–15 自动降级原生磨砂）
- 零 Electron、零 WebView、零后台常驻进程（关闭所有窗口且无任务时自动退出，不占常驻内存）
- 内置中英双语实时切换、浅色/深色自动跟随系统，以及基于 Ed25519 签名的应用内一键自动更新

---

## 安装方式

### 方式一：Homebrew（推荐，支持 Homebrew 7+）

```bash
brew tap MistRipple/tap
brew trust --cask mistripple/tap/zipo
brew install --cask MistRipple/tap/zipo
xattr -dr com.apple.quarantine /Applications/Zipo.app && open -a Zipo
```

> **说明**：Zipo 当前使用 MistRipple 专属自签名代码签名证书（尚未接入 Apple 开发者公证），因此首次安装或升级后请执行上述 `xattr -dr com.apple.quarantine /Applications/Zipo.app` 清除 macOS 隔离属性。使用自签名证书后，后续更新不会丢失已授予的系统权限。

**升级与彻底卸载**：

```bash
# 升级到最新版本
brew upgrade --cask MistRipple/tap/zipo
xattr -dr com.apple.quarantine /Applications/Zipo.app

# 彻底卸载（含偏好设置与缓存）
brew uninstall --cask --zap MistRipple/tap/zipo
```

### 方式二：手动下载 DMG / ZIP

前往 [GitHub Releases](https://github.com/MistRipple/zipo-releases/releases/latest) 下载最新的 `Zipo-v*-universal.dmg`（或 `.zip`），拖入「应用程序」后在终端运行一次：

```bash
xattr -dr com.apple.quarantine /Applications/Zipo.app && open -a Zipo
```

首次启动后，可在 **偏好设置 → 访达扩展** 中点击「一键注册并启用」，开启 Finder 右键菜单。

---

## English Overview

**Zipo** is a fast, native Rust macOS archive viewer, smart extractor, and AES-256 compressor (macOS 13.0+, Apple Silicon and Intel). Zero Electron, zero background daemon, zero clutter.

- **Pure-Rust Open Archive Engines**: Create, browse, and extract `ZIP` (AES-256), `7z` (AES-256 + optional encrypted filename headers), and `TAR` / `TAR.GZ` / `TAR.ZST` / `TAR.XZ` / `TAR.BZ2`, plus single-file `.gz`/`.xz`/`.bz2`/`.zst`.
- **Read-Only RAR Support**: Preview and extract RAR4 / RAR5 archives (including password-protected RARs).
- **Smart Extract & Partial Extraction**: Prevents double-folder nesting, repairs Windows GBK/Big5/Shift-JIS filename mojibake, strips `.DS_Store`/`__MACOSX` on compression, and blocks Zip Slip path traversal.
- **Standalone Finder Sync Extension (`dev.zipo.app.finder-sync`)**: Right-click any archive or folder in Finder to preview, smart-extract, quick-ZIP, or encrypt—completely isolated from other Finder extensions.
- **Built-in Ed25519 Auto-Updater**: Signed manifest verification, atomic APFS app swap, and bilingual Chinese/English UI with automatic Light/Dark mode.

### Install via Homebrew

```bash
brew tap MistRipple/tap
brew trust --cask mistripple/tap/zipo
brew install --cask MistRipple/tap/zipo
xattr -dr com.apple.quarantine /Applications/Zipo.app && open -a Zipo
```

---

## 问题反馈与建议

欢迎在 [Issues](https://github.com/MistRipple/zipo-releases/issues) 提交 Bug 反馈或功能建议。

主程序使用 Rust 和 AppKit。Finder Sync 扩展通过 Objective-C 桥接系统接口，RAR 解压使用 unrar-ng 和 C++ 运行库。解压先暂存到目标卷，同名文件以新名称保留。关闭窗口或切换归档会取消上一轮浏览与预览。

## Universal 2

The native application targets macOS 13.0 on Apple Silicon and Intel. The first upgrade from an arm64-only release requires a new installer or Homebrew upgrade after publication. Subsequent updates use a single signed Universal 2 archive.

For local development, place the private MistKit v1.0.0 checkout next to this repository. Install the macOS command line tools and Rust 1.91.0, then run `rustup target add aarch64-apple-darwin x86_64-apple-darwin`. The shared Rust library links statically. Build instructions and signing details are in `../MistKit/README.md`.
