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

- **截屏与窗口自动吸附**使用 `ScreenCaptureKit` 捕获 Display P3 广色域，macOS 15 及以上可选 HDR，支持多显示器混合 DPI、刘海屏与全屏空间。启动截图时会框出鼠标下最前面的窗口，鼠标停在空桌面时会框出当前屏幕。直接按 `⌘C` 即可复制框内画面，也可移动鼠标切换目标，或用 15×15 像素放大镜读取 RGB / Hex 颜色。
- **截图标注**支持矩形、椭圆、箭头、画笔、马赛克、模糊、聚光、序号和文字，可用 `1` 至 `9` 切换。颜色栏有 8 色，线宽有 3 档，文字输入支持中文输入法，`⌘Z` 和 `⇧⌘Z` 可撤销、重做。
- **截图内划字复制**用鼠标框选截图后，点工具栏的 OCR 或按 `⌘O`。识别框出现后，在文字上拖动选择片段，按 `⌘C` 复制。单击文字可选一行，`⌘A` 可全选。需要在普通文本中继续选择时，点「文本窗口」。识别由本机 macOS Vision 完成，支持简体中文、繁体中文和英文。等待时可按 `Esc` 返回截图。
- **桌面置顶贴图（Pin）与本地 Vision OCR**：一键将截图或剪贴板图像钉在桌面最顶层，支持滚轮/触控板无级缩放、透明度调节、鼠标穿透锁定、阴影切换、拖出导出 PNG，以及右键/快捷键直接调用 macOS 本地 `Vision` 离线文字识别。
- **通用滚动长截图**：无需浏览器插件，支持任意可滚动窗口边滚边自动对齐无缝拼接，实时缩略图预览并支持一键复制、保存或贴图。
- **硬件加速 MP4 / GIF 录屏**：直接基于 `ScreenCaptureKit` + `AVAssetWriter` 硬件 H.264 / HEVC 编码，MP4 支持系统内录音频、最高 60 FPS，以及 macOS 15 及以上的麦克风录音。也可导出动画 GIF，录制结束后可在悬浮窗预览。
- **原生双语、外观自适应与安全自更新**支持语言和外观跟随系统，也可即时切换简体中文或 English、浅色或深色外观。应用内更新使用 Ed25519 验证签名。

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

## 快捷键

在设置中可以更改这四个全局快捷键。

| 操作 | 默认快捷键 |
| :--- | :--- |
| 区域截图 | `⌥A` |
| 将剪贴板图片或文字贴到桌面 | `⌥S` |
| 滚动长截图 | `⌥L` |
| 区域录屏（MP4 / GIF） | `⌥R` |

截图窗口内使用固定快捷键。

| 操作 | 快捷键 |
| :--- | :--- |
| 复制截图 / 保存图片 / 将图片贴到桌面 | `⌘C` / `⌘S` / `⌘P` |
| 复制当前颜色 / 切换取色格式 | `C` / `Shift` |
| 在光标下的重叠窗口间切换 | `Tab` |
| 开启或退出截图 OCR | `⌘O` |
| 在 OCR 模式中全选文字 / 复制文字 | `⌘A` / `⌘C` |
| 撤销 / 重做标注 | `⌘Z` / `⇧⌘Z` |
| 确认当前操作 / 退出当前模式 | `Enter` / `Esc` |

默认也可以双击选区复制图像，这一行为可在设置中关闭。

## 反馈与建议

欢迎在本仓库 [Issues](https://github.com/MistRipple/capo-releases/issues/new/choose) 中提交 Bug 反馈或新功能建议。
