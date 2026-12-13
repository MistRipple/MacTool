# Velo

极速、沉浸式、100% 纯 Rust 编写的 macOS 原生照片查看器。

像 Win11 之前的经典照片查看器一样顺手：双击目录里的任意一张图片秒开，左右键连贯翻阅同目录所有照片，零白闪、无图库负担、不打扰画面。

## 核心特性

- **打开即连贯**：双击单张图片自动扫描所在目录并按自然排序（`img2.jpg` 在 `img10.jpg` 前）组织，左右方向键秒切。
- **零白闪极速翻图**：多线程后台异步预解码相邻图片（`±2` 张）+ LRU 内存缓存；切换时直接 GPU 合成层零延迟替换。
- **多窗对比与可配窗口策略**：默认双击新文件自动开新窗口错位并排对比（若已有窗口正在显示同一文件则直接前置不重复开窗），支持一次多选同时打开；可在菜单栏 **Velo →「打开文件时新建窗口」** 一键切换为单窗口复用模式，所有窗口共享全局 2 线程解码池与 256 MB LRU 缓存。
- **原生 macOS 色彩与格式**：直连系统 `ImageIO` 原生解码（支持 JPG / PNG / WebP / GIF 动图 / HEIC / AVIF / TIFF / BMP / PSD / 相机 RAW，自动校正 EXIF 方向并保留 Display P3 广色域），并集成系统 `AVFoundation` 硬件解码无缝播放同目录 `.mp4` / `.mov` / `.m4v` 常规视频。
- **沉浸式极简界面**：深色无边框全尺寸画布，默认不遮挡画面；鼠标靠近底部或左右边缘时平滑浮现毛玻璃操作栏与翻页箭头。
- **丝滑缩放与平移**：按住 `Control` 滚动滑轮以光标为中心无级缩放、触控板双指捏合缩放、放大后左键拖动或滚动平移、400% 以上自动切换像素锐利模式。
- **纯 Rust 轻量体积**：无需 Xcode / Swift / WebView，纯 `cargo` 构建，独立 `.app` 安装包体积仅数 MB。

## 快捷键

| 操作 | 快捷键 / 手势 |
| :--- | :--- |
| 上一张 / 下一张 | `←` / `→`（照片或视频暂停时）、`⌘←` / `⌘→`、`A` / `D`、`K` / `J`、`PageUp` / `PageDown` |
| 第一张 / 最后一张 | `Home` / `End` |
| 放大 / 缩小 | `Control + 滚轮`、触控板双指捏合、`+` / `-`、`↑` / `↓` |
| 适应窗口 / 实际大小 (100%) | `0` 或 `Space`（照片） / `1` / 双击画面切换 |
| 播放 / 暂停（视频） | `Space` 或点击中央播放按钮（切到视频默认不自动播放，播完停在末尾） |
| 快退 / 快进 5 秒（视频播放中） | `←` / `→` |
| 静音 / 取消静音（视频） | `M` |
| 拖动画面 / 拖动窗口 | 放大后左键拖动平移；适应窗口时左键拖动移动窗口 |
| 顺时针 / 逆时针旋转 90° | `R` / `Shift+R`（或 `L`） |
| 移到废纸篓并自动下一张 | `Delete` / `Backspace` |
| 固定 / 自动隐藏顶部信息栏 | `I`（或 `⌘I`） |
| 复制图片 / 复制路径 | `⌘C` / `⌘⇧C` |
| 在访达中显示 | `⌘R` 或 `⌘Return` |
| 新建窗口 / 打开图片或文件夹 | `⌘N` / `⌘O`（或直接拖入窗口） |
| 全屏 / 退出 | `F`（或 `⌃⌘F`） / `Esc` |

## 安装与发版

### 方式一：通过 Homebrew 安装（推荐，适用于 Homebrew 7+）

```bash
# 1. 添加 Tap 并按最小权限仅信任 velo 这一个 Cask
brew tap MistRipple/tap
brew trust --cask mistripple/tap/velo

# 2. 安装（Homebrew 7 已移除 --no-quarantine 参数）
brew install --cask MistRipple/tap/velo

# 3. 必做：移除隔离标记（当前版本为本地签名，未购买 Apple 公证证书）
xattr -dr com.apple.quarantine /Applications/Velo.app
```

**升级与卸载：**
```bash
# 升级（升级后若重新出现隔离标记，顺手执行一次 xattr 即可）
brew upgrade --cask velo && xattr -dr com.apple.quarantine /Applications/Velo.app

# 卸载（如曾设为默认打开方式，建议先恢复系统默认再卸载）
./scripts/set_default_app.sh restore
brew uninstall --cask velo
```

### 方式二：从源码构建安装

```bash
# 运行单元测试
cargo test

# 打包为 macOS 原生 Velo.app（位于 dist/build/v0.1.8/Velo.app）
./scripts/bundle_app.sh

# 打开本地构建
open dist/build/v0.1.8/Velo.app
```

### 本地打包

```bash
# 构建和验证本地分发包
./scripts/package_release.sh 0.1.8
```

### 设为默认照片与视频查看器

```bash
# 一键将常见图片和视频格式设为默认由 Velo 打开
./scripts/set_default_app.sh all

# 仅图片设为 Velo / 恢复系统默认（预览 + QuickTime）
./scripts/set_default_app.sh images
./scripts/set_default_app.sh restore
```

## Universal 2

The native application targets macOS 13.0 on Apple Silicon and Intel. The first upgrade from an arm64-only release requires a new installer or Homebrew upgrade after publication. Subsequent updates use a single signed Universal 2 archive.

For local development, place the private MistKit v1.0.0 checkout next to this repository. Install the macOS command line tools and Rust 1.91.0, then run `rustup target add aarch64-apple-darwin x86_64-apple-darwin`. The shared Rust library links statically. Build instructions and signing details are in `../MistKit/README.md`.
