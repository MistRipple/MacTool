# Pano

100% 纯 Rust 编写的轻量级 macOS 原生经典启动台（Launchpad）——极速、丝滑、单进程常驻（冷待机 ~11 MB / 展开激活 ~35 MB），还原经典全屏壁纸柔焦、120Hz 触控板翻页、自适应液态玻璃二级分组、iOS 风格长按晃动与双选项安全卸载体验。

## 核心架构

- **纯原生零臃肿**：基于 `objc2` / AppKit / QuartzCore / CoreGraphics / ImageIO，关闭全部无关框架特性，仅链接 6 个纯核心系统框架；无 Electron、无 WebView、无 `CoreImage`/`Metal` 显存峰值、无 `NSDockTilePlugIn` 冗余进程。
- **单进程冷待机**：`LSUIElement` 后台常驻，点击程序坞（Dock）图标秒开/收起；保留底部 Dock 自然可用，顶部以同步淡入的 `MenuBarCoverWindow` 无缝隐藏状态栏。
- **自适应液态玻璃分组**：原生 macOS 26+ `NSGlassEffectView`（旧版 macOS 自动优雅回退），展开卡片按实际行数自适应高度并自动避让顶部搜索框，超长分组支持 120Hz 纵向惯性滚动与边缘柔化遮罩。
- **高效整理与安全卸载**：
  - 支持主网格与二级面板内联重命名、跨行平滑拖拽补位与合并分组；
  - 内置双模式「一键优化排版」（仅紧凑整理 / 智能分类分组）+ 自动快照一键撤销；
  - 长按进入纯 GPU 晃动编辑模式，支持第三方应用按需精确扫描残留与「仅删除应用 / 彻底卸载并清理数据」双选项安全移入废纸篓。

## 本地开发与发版

详见 [AGENTS.md](./AGENTS.md)。

```bash
# 运行单元测试
cargo test

# 本地编译并由内而外签名 dist/build/v0.1.15/Pano.app
./scripts/bundle_app.sh

# 构建和验证本地分发包
./scripts/package_release.sh 0.1.15
```

## Universal 2

The native application targets macOS 13.0 on Apple Silicon and Intel. The first upgrade from an arm64-only release requires a new installer or Homebrew upgrade after publication. Subsequent updates use a single signed Universal 2 archive.

For local development, use the `Pano/` member of the private [MacTool workspace](../README.md). Install the macOS command line tools and Rust 1.91.0, then run `rustup target add aarch64-apple-darwin x86_64-apple-darwin`. The shared Rust library links statically. Build instructions and signing details are in [MistKit](../MistKit/README.md).
