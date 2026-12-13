# MistRipple MacTool

MistRipple 原生 macOS Rust 应用系列与共用基础库 `MistKit` 的统一工作区（Cargo Workspace Monorepo）。

## 目录结构

- `MistKit/`：共用 Rust 库（`files`、`bundle`、`macho`、`manifest`、`release`、`signer`、`origin`、`update`、`update_check`、`widgets`）及统一打包分发工具。
- `Capo/`、`Meno/`、`MistHub/`、`Pano/`、`Reko/`、`Tido/`、`Velo/`、`Zipo/`：各独立构建和分发的原生 macOS 应用。
- `.cargo/config.toml`、`Cargo.toml`、`Cargo.lock`：工作区共享环境、依赖锁与编译配置（`target/` 统一输出至根目录）。
- `.github/workflows/verify.yml`：统一的只读手动验证工作流（支持单独或全量验证 `arm64` / `x86_64`）。

## 开发环境

安装 Xcode 命令行工具、Rust 1.91.0、Python 3.9 或更新版本，并运行 `rustup target add aarch64-apple-darwin x86_64-apple-darwin`。运行时最低系统为 macOS 13.0。工作区只需检出一次，各产品仍可独立安装和升级。

## 常用命令

```bash
# 全工作区检查
cargo fmt --all --check
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features

# 逐个检查应用，生成并检查临时双架构开发包
python3 MistKit/scripts/verify_workspace.py all
python3 MistKit/scripts/verify_workspace.py Tido

# 开发打包 / 正式打包 / 本地验包（以下命令从工作区根目录运行）
CODESIGN_IDENTITY=- ./Tido/scripts/bundle_app.sh
./Tido/scripts/package_release.sh 1.0.1
./Tido/scripts/verify_local.sh

# 全系列本地套件校验（需要与 MacTool 并列的 misthub-registry 和本次打包的全套正式产物）
python3 MistKit/scripts/verify_suite.py
```

## 分发边界

- 私有源码统一在当前 Monorepo 维护，源码标签格式为 `<product>-v<version>`（如 `tido-v1.0.1`）；历史迁移前标签保留在 `archive/<product>/<tag>`。
- 各应用的公开安装包与 `latest.json` 继续发布至独立的 `MistRipple/<app>-releases`（标签为 `v<version>`），`MistRipple/homebrew-tap` 与 `misthub-registry` 保持独立索引。

本地开发优先运行 `verify_workspace.py`，临时产物会自动移除。打包和验包使用产品的 `dist/`，已有版本不会覆盖。历史包按原打包输入保留，迁移后如需重新演练请通过 `MIST_DIST_DIR` 选择独立目录。全系列验包可设置 `MIST_SUITE_DIR`，其中每个产品使用 `<产品名>/v<版本>` 子目录。

MistHub 使用 Developer ID 并在正式发布前完成公证，其他自有产品使用 MistRipple 自签名。应用更新分别使用独立的 Ed25519 公钥。私有源码合并不改变产品身份、公钥、安装目录或更新地址。

- [MistKit 构建和签名指南](MistKit/README.md)
- [历史归档与原始对象对照](docs/history.md)
