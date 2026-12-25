# MistRipple MacTool

一个开源 Cargo 工作区维护 9 款独立的 macOS 原生应用（[MIT](LICENSE-MIT) / [Apache-2.0](LICENSE-APACHE) 双许可；第三方依赖说明见 [NOTICE](NOTICE)）。业务代码用 Rust 2024 编写，通过 `objc2` 调用 AppKit。Meno 和 Zipo 的 Finder 扩展使用 Objective-C 桥接，Zipo 通过 UnRAR（[许可说明](NOTICE)）读取 RAR。系统基线为 macOS 13.0，每个正式应用及其扩展均包含 Apple Silicon 和 Intel 两个架构。

> **下载与问题反馈**：普通用户请优先通过 [MistHub](https://github.com/MistRipple/misthub-releases)、[Homebrew Tap](https://github.com/MistRipple/homebrew-tap) 或下方各应用的独立发行页下载官方签名包并提交使用问题；本仓库仅托管源码与工程构建脚手架。

| 应用 | 用途 | Cargo 包名 |
| --- | --- | --- |
| [Capo](apps/Capo/) | 截图、标注、贴图和录屏 | `capo` |
| [Meno](apps/Meno/) | Finder 新建文件 | `meno` |
| [MistHub](apps/MistHub/) | 工具商店、安装与管理 | `misthub` |
| [Pano](apps/Pano/) | 应用启动器 | `pano` |
| [Reko](apps/Reko/) | 剪贴板历史和离线 OCR | `reko` |
| [Sifto](apps/Sifto/) | 全盘极速文件搜索 | `sifto` |
| [Tido](apps/Tido/) | 磁盘分析与清理 | `tido` |
| [Velo](apps/Velo/) | 图片与视频查看器 | `velo` |
| [Zipo](apps/Zipo/) | 压缩、预览和解压 | `zipo` |

## 开发

在 macOS 上安装 Xcode 命令行工具和 rustup。从本目录执行以下命令。CI 使用 Rust 1.91.0。

```bash
rustup toolchain install 1.91.0 --profile minimal --component clippy,rustfmt
rustup override set 1.91.0
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo run --locked -p tido
cargo xtask icon tido
cargo xtask build tido
open dist/development/Tido/Tido.app
```

命令参数使用小写 Cargo 包名。应用目录使用产品名。需要 Finder 扩展、权限或正式 Bundle 身份的操作请用完整应用包测试。开发包使用临时签名。

## 工程与验收

- [MistKit](crates/mistkit/) 提供文件事务、签名验证、更新、偏好设置和按需启用的原生控件。
- [xtask](tools/xtask/) 是工作区唯一的构建、验收及发行工具。`cargo xtask help` 显示命令。
- [资源生命周期与复测](docs/resources.md) 说明窗口、列表、图像、下载和扫描结果的所有权及验证方法。
- [开发与发布指南](docs/distribution.md) 记录验证范围、证书边界、历史包和不可覆盖的正式目录。
- [历史归档](docs/history/history.md) 保留原仓库的分支、标签与提交映射。

```bash
cargo xtask verify all
cargo xtask transactions
cargo xtask audit all
cargo xtask registry
```

`verify all` 在当前主机按产品运行原生测试，并在临时目录构建双架构应用。`transactions` 使用独立测试应用验证更新和回滚。`audit` 读取本机现有的正式包。`registry` 还需要旁边的 `../misthub-registry` 只读检出目录。全新检出可直接运行前两项。

## 产物

| 路径 | 用途 |
| --- | --- |
| `dist/development/<Name>/` | 可重新生成的开发应用和图标预览 |
| `dist/releases/<Name>/v<version>/` | 同一版本唯一的正式 App、ZIP、DMG、清单和摘要 |
| `dist/archive/<Name>/` | 历史构建和过往发布资料 |
| `dist/media/<Name>/` | 宣传视频与配图 |
| `target/` | Cargo 构建缓存 |

这些目录均不纳入 Git。公开下载、Homebrew Tap 和 MistHub 注册表各自独立。推送源码不会触发对外发行；历史旧私库归档保留为只读私有存档。
