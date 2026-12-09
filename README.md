# Capo

极致轻量、100% 纯 Rust 编写的原生 macOS 截图、贴图、滚动长截图与录屏套件。

无 Electron、无 WebView、无 Swift 运行时、无 FFmpeg 冗余依赖，原生调用 `ScreenCaptureKit`、`CoreAnimation`、`ImageIO`、`Vision` 与 `AVFoundation`：约 **1.4 MB** 原生二进制，集极速智能框选、像素级取色放大镜、中文输入法友好的矢量标注、局部高亮、截图内离线 OCR 划字取词、桌面置顶贴图（Pin）、通用滚动长截图与硬件加速 MP4/GIF 录屏于一体，内置简体中文 / English 双语与自动浅色 / 深色外观切换。

## 产品截图

| 窗口自动吸附与 15×15 取色放大镜 | 矢量标注、局部高亮与打码（Liquid Glass 工具条） |
| :---: | :---: |
| ![窗口自动吸附与取色放大镜](assets/screenshots/01-smart-snap-loupe.png) | ![矢量标注、局部高亮与打码](assets/screenshots/02-annotations-spotlight.png) |

| 截图内离线 Vision 划字 OCR | 桌面置顶贴图（Pin）与原生偏好设置 |
| :---: | :---: |
| ![截图内离线 Vision 划字 OCR](assets/screenshots/03-live-text-ocr.png) | ![桌面置顶贴图与偏好设置](assets/screenshots/04-pin-and-settings.png) |

## 核心亮点

- **极速零闪烁截屏与窗口智能吸附**：基于 `ScreenCaptureKit` 保真捕获 Display P3 广色域（可选 HDR），自动适配多显示器混合 DPI、刘海屏与全屏空间；移动鼠标自动吸附任意窗口边界，附带零拷贝 15×15 像素放大镜与 RGB / Hex 取色。
- **轻量矢量标注（原生中文输入法支持）**：内置矩形、椭圆、箭头、局部马赛克、高斯模糊、递增序号与文字标注，完整支持中文 IME 选词组合不误触退出，支持撤销 / 重做（`⌘Z` / `⇧⌘Z`）与 3 档线宽、6 色盘切换。
- **桌面置顶贴图（Pin）与本地 Vision OCR**：一键将截图或剪贴板图像钉在桌面最顶层，支持滚轮/触控板无级缩放、透明度调节、鼠标穿透锁定、阴影切换、拖出导出 PNG，以及右键/快捷键直接调用 macOS 本地 `Vision` 离线文字识别。
- **通用滚动长截图**：无需浏览器插件，支持任意可滚动窗口边滚边自动对齐无缝拼接，实时缩略图预览并支持一键复制、保存或贴图。
- **硬件加速 MP4 / GIF 录屏**：直接基于 `ScreenCaptureKit` + `AVAssetWriter` 硬件 H.264 / HEVC 编码，支持原生系统内录音频与麦克风录音、最高 60 FPS，以及高画质 GIF 导出与录后即时悬浮预览。
- **原生双语、外观自适应与安全自更新**：支持自动跟随系统 / 简体中文 / English 即时无重启切换、自动 / 浅色 / 深色原生外观切换、全快捷键自定义，以及零服务器 Ed25519 签名验证的应用内安全更新。

## 安装方式（macOS 13+ / Apple Silicon）

### 方式一：Homebrew 安装（推荐，Homebrew 7+）

```bash
# 1. 添加 Tap 并按最小权限仅信任 capo
brew tap MistRipple/tap
brew trust --cask mistripple/tap/capo

# 2. 安装 Capo
brew install --cask MistRipple/tap/capo

# 3. 移除隔离标记（当前为免费本地签名，未购买 Apple 公证证书）
xattr -dr com.apple.quarantine /Applications/Capo.app
```

**升级：**
```bash
brew update && brew upgrade --cask MistRipple/tap/capo && xattr -dr com.apple.quarantine /Applications/Capo.app
```

**卸载：**
```bash
# 卸载应用并停止后台自启项
brew uninstall --cask capo

# 若需同时清除本地配置与缓存数据
brew uninstall --cask --zap capo
```

### 方式二：手动下载 DMG

前往 [Releases](https://github.com/MistRipple/capo-releases/releases/latest) 下载 `Capo-v*-arm64.dmg`，拖入「应用程序」后执行一次：
```bash
xattr -dr com.apple.quarantine /Applications/Capo.app
```

> **屏幕录制权限说明**：首次截屏、滚动截图或录屏时，macOS 会请求「屏幕与系统音频录制」权限。若未来通过本地签名版本升级后权限失效，请在「系统设置 → 隐私与安全性 → 屏幕与系统音频录制」中取消勾选并重新勾选 **Capo** 即可恢复。

## 默认快捷键（支持在设置中全部自定义）

| 操作 | 默认快捷键 |
| :--- | :--- |
| 区域截图 / 标注 / 取色 | `⌥A` |
| 剪贴板图片直接贴图（Pin） | `⌥S` |
| 滚动长截图 | `⌥L` |
| 区域录屏（MP4 / GIF） | `⌥R` |
| 取色复制 Hex / 切换 RGB | 截图时按 `C` / `Shift` |
| 撤销 / 重做标注 | `⌘Z` / `⇧⌘Z` |
| 确认复制到剪贴板 / 退出 | `Enter`（或双击选区）/ `Esc` |

## 反馈与建议

欢迎在本仓库 [Issues](https://github.com/MistRipple/capo-releases/issues/new/choose) 中提交 Bug 反馈或新功能建议。
