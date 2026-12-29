# Pano

100% 纯 Rust 编写的轻量级 macOS 原生经典启动台（Launchpad）——单进程常驻，支持全屏实时毛玻璃、120Hz 触控板翻页、自适应液态玻璃二级分组、iOS 风格长按晃动与双选项安全卸载。

## 产品预览

<table>
  <tr>
    <td align="center" width="58%">
      <img src="docs/screenshots/01-launchpad-overview.jpg" alt="Pano 全屏毛玻璃启动台与 MistRipple 新图标" width="100%" />
      <br />
      <sub><b>全屏启动台</b>：无顶部黑边 · 实时毛玻璃与全新哑光陶瓷家族图标</sub>
    </td>
    <td align="center" width="42%">
      <img src="docs/screenshots/02-settings-background-blur.png" alt="Pano 偏好设置：自定义背景与毛玻璃强度" width="100%" />
      <br />
      <sub><b>偏好设置</b>：自定义背景图 · 0–100% 毛玻璃强度滑块 · 网格密度与触发角</sub>
    </td>
  </tr>
</table>

## 核心架构

- **实时毛玻璃（默认）**：用 AppKit 的 `NSVisualEffectView` 实时模糊 Pano 后方的桌面和窗口。采用浅色玻璃和轻微灰色遮罩，深色系统外观下也保持浅色。应用名和文件夹名使用白色半粗体，配以紧贴字形的深色阴影。全屏毛玻璃延伸到顶端，菜单栏上方的同材质视图在搜索框前渐隐，不添加固定色带。不自动读取系统壁纸、不截图，也不需要屏幕录制权限。透明效果随系统辅助功能设置变化。
- **自定义图片**：在「偏好设置 → 背景」选择图片作为毛玻璃底图，Pano 按屏幕比例居中裁切，覆盖到菜单栏。支持 JPEG、PNG、HEIC/HEIF、WebP、TIFF（最大 64 MB、1 亿像素、单边 32768 像素）。图片保存在 `~/Library/Application Support/Pano/background.image`，移动原图或切回实时毛玻璃后仍可复用。取消选择或导入失败不会替换原图。
- **毛玻璃强度**：在背景下方拖动滑块即时预览，0% 清晰、100% 最强（默认）。两种背景分别记忆，点击「恢复默认」只将当前背景调回 100%。实时模式调节原生毛玻璃与透明背景的混合比例；图片模式在后台生成多级模糊图，拖动时平滑过渡，不改动原图或前景图标、文字。
- **纯原生零臃肿**：基于 `objc2` / AppKit / QuartzCore / CoreGraphics，无 Electron、WebView 或 `NSDockTilePlugIn` 冗余进程。
- **单进程冷待机**：`LSUIElement` 后台常驻，点击程序坞（Dock）图标秒开/收起；保留底部 Dock 自然可用，顶部以同步淡入的 `MenuBarCoverWindow` 无缝隐藏状态栏。
- **图标大小**：在「偏好设置 → 图标大小」拖动滑块（75%–125%），即时预览应用图标、文件夹胶囊及其缩略图、文件夹内图标和搜索结果。100% 为原来的默认大小。调整大小不会改变行列数、分页和应用顺序，点击「恢复默认」只重置图标大小。
- **网格布局**：同一屏幕上切换布局优先调整行列间距和留白，只有空间不足时才限制实际显示尺寸，不改写保存的比例。展开的文件夹沿用主网格图标尺寸，放不下的行可以滚动查看。
- **自适应液态玻璃分组**：原生 macOS 26+ `NSGlassEffectView`（旧版 macOS 自动优雅回退），展开卡片按实际行数自适应高度并自动避让顶部搜索框，超长分组支持 120Hz 纵向惯性滚动与边缘柔化遮罩。
- **高效整理与安全卸载**：
  - 支持主网格与二级面板内联重命名、跨行平滑拖拽补位与合并分组；
  - 内置双模式「一键优化排版」（仅紧凑整理 / 智能分类分组）+ 自动快照一键撤销；
  - 长按进入纯 GPU 晃动编辑模式，支持第三方应用按需精确扫描残留与「仅删除应用 / 彻底卸载并清理数据」双选项安全移入废纸篓。

## Universal 2

The app targets macOS 13.0 or newer on Apple Silicon and Intel. For the first upgrade from an arm64-only release, install the Universal 2 distribution using Homebrew or the signed installer.

From the [MacTool workspace root](../../README.md), run `cargo xtask build pano` to create `dist/development/Pano/Pano.app`. Run `cargo xtask verify pano` for native tests and both architectures. See [MistKit](../../crates/mistkit/README.md) and the [release guide](../../docs/distribution.md).
