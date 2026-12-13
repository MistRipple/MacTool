# Capo

极致轻量、100% 纯 Rust 编写的原生 macOS 截图、贴图、滚动长截图与录屏套件。

无 Electron、无 WebView、无 Swift 运行时、无 FFmpeg 冗余依赖，原生调用 `ScreenCaptureKit`、`CoreAnimation`、`ImageIO`、`Vision`、`AVFoundation` 与 `AVKit`：约 **1.8 MB** 原生二进制，集极速智能框选、像素级取色放大镜、中文输入法友好的矢量标注、局部高亮、截图内离线 OCR 划字取词、桌面置顶贴图（Pin）、通用滚动长截图与硬件加速 MP4/GIF 录屏于一体，内置简体中文 / English 双语与自动浅色 / 深色外观切换。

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
- **区域录屏**默认生成适合分享的 H.264 MP4，最高 1080p、30 fps。录制结束后可先预览，再复制到聊天窗口或另存文件。需要保留 Retina 文字细节或高速画面时，可切换到原画质 MP4，按选区原始分辨率录制，最高 60 fps。另支持无声 GIF 动图。
- **原生双语、外观自适应与安全自更新**支持语言和外观跟随系统，也可即时切换简体中文或 English、浅色或深色外观。应用内更新使用 Ed25519 验证签名。

## 安装方式（macOS 13+ / Apple Silicon 和 Intel）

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

前往 [Releases](https://github.com/MistRipple/capo-releases/releases/latest) 下载 `Capo-v*-universal.dmg`，拖入「应用程序」后执行一次：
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

## 录屏、预览与分享

按 `⌥R` 选择录制区域。工具条默认避开选区显示在框外；全屏录制时可通过左侧把手/空白区拖移，也可直接点击隐藏图标（或从顶部菜单栏录屏红点中）隐藏/恢复工具条。点「暂停」可暂时中断录制，再点「继续录制」接着录；录制中或暂停时点「结束并预览」（或直接按 `⌥R`）即可打开可自由缩放的原生录制预览（支持 `Enter` / `⌘C` 复制视频、`⌘S` 另存并在访达中定位、`Esc` 关闭或确认放弃）。

- **复制视频**把临时分享文件放到剪贴板，可直接粘贴到支持文件粘贴的聊天窗口或访达。文件独立于预览草稿，关闭预览后仍可粘贴。选用原画质时，Capo 会在后台准备 H.264 分享副本，原片仍可另存。
- **另存为**可选择文件名和位置，保留本次录制的分辨率、帧率和编码。只需要分享时，复制后直接关闭预览即可。放弃未复制、未保存的录制时，Capo 会请你确认。

录制期间，Capo 将视频写入自己的临时草稿。剪贴板仍指向分享副本时，退出并重新打开 Capo 后仍可粘贴。Capo 检测到剪贴板内容已替换后，会再保留该副本至少 24 小时，供已开始粘贴的应用读取。

在「偏好设置 → 屏幕录制与 GIF」中可选择录制模式。两种 MP4 模式均可录制系统音频，macOS 15 及以上还可录制麦克风。

| 模式 | 分辨率 | 帧率与编码 |
| --- | --- | --- |
| 分享 MP4（默认） | 保持比例，横屏最高 1920 × 1080，竖屏最高 1080 × 1920，小选区保留原尺寸 | 30 fps，H.264 |
| 原画质 MP4 | 选区原始分辨率，超出编码器上限时等比缩小 | 可选 15、30 或 60 fps，H.264 或 HEVC |
| GIF 动图 | 长边最多 1280 像素 | 最高 15 fps，无声 |

录制前会检查当前设备能否初始化所选编码参数。系统音频要求 macOS 13 或更新版本，麦克风录制要求 macOS 15 或更新版本。实际录制帧率还受显示器和机器负载影响。 编码器繁忙时优先保留最近的画面。预览会提示因编码过载跳过的帧数。发生采集中断或缺少音轨时，预览会优先提示该问题。可缩小录制区域或降低帧率后重试。

## 反馈与建议

欢迎在本仓库 [Issues](https://github.com/MistRipple/capo-releases/issues/new/choose) 中提交 Bug 反馈或新功能建议。

## Universal 2

The native application targets macOS 13.0 on Apple Silicon and Intel. The first upgrade from an arm64-only release requires a new installer or Homebrew upgrade after publication. Subsequent updates use a single signed Universal 2 archive.

For local development, place the private MistKit v1.0.0 checkout next to this repository. Install the macOS command line tools and Rust 1.91.0, then run `rustup target add aarch64-apple-darwin x86_64-apple-darwin`. The shared Rust library links statically. Build instructions and signing details are in `../MistKit/README.md`.
