# MistKit 1.0.0

MistRipple 八个独立 macOS 应用共用的 Rust 库与构建工具。应用静态链接所需模块。用户只安装应用本身，无需安装 MistKit、常驻服务或脚本运行时。

## 目录与依赖

本目录与八个应用位于同一 Cargo Workspace Monorepo（`MacTool`）下，各自作为独立成员（如 `MistKit`、`MistHub`、`Tido`），共享根目录 `Cargo.toml`（`resolver = "3"`、统一 `[profile.*]`）、`Cargo.lock` 与 `target/`。各应用通过 `workspace = true` 继承根清单中的 MistKit 精确版本和本地路径，无需单独同步多份锁文件。开发机需要 macOS、Xcode 命令行工具、Rust 1.91.0、Python 3.9 及以上版本。最终产物从 macOS 13.0 开始支持两种架构。

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin
export MACOSX_DEPLOYMENT_TARGET=13.0
cargo fmt --check
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo test --locked --all-features
python3 scripts/test_update.py
```

最后一条命令在临时目录里创建独立的测试应用，使用公开固定的测试种子和临时签名。测试覆盖构建号、系统版本、主程序和扩展的错误声明，以及取消、拒绝退出、启动失败回滚与成功替换。运行这组启动测试需要可用的图形会话。

## 模块边界

- `files` 负责目录项身份、文件树复查、同卷私有暂存、独占提交及带回滚的应用交换。旧版恢复失败时保留备份，并通过错误消息给出路径。
- `bundle` 和 `macho` 检查应用归属、Info.plist、可执行文件、Mach-O 架构及加载命令、系统版本、扩展和签名。多个副本或无法确认归属时保护关联数据。
- `manifest` 解析更新清单，`release` 定义签名覆盖的字段，`signer` 供各应用的离线签名命令使用。分发工具、更新器和应用商店使用同一套解析、摘要与包校验逻辑。更新说明仅用于显示。
- `origin` 根据卷属性、应用路径以及标准 Homebrew Caskroom 里的具体应用条目判断来源。只有记录实际指向当前副本才判作 Homebrew 安装。
- `update` 运行同一可执行文件的临时子进程。准备成功后等宿主明确提交并实际退出。启动检查要求新版本进程在同一路径完成启动并持续存活。启动失败时尝试恢复原件。
- `update_check` 共用更新偏好和检查间隔。每个应用沿用自己的偏好域和原有时间戳。
- `background` 负责后台工作和回到主线程。`widgets` 功能提供原生 AppKit 控件。应用自己管理业务状态、菜单及本地化。

## 构建和校验

在应用目录执行以下命令，以 Tido 为例。每个版本的构建目录和打包目录相互独立，已有目录会阻止覆盖。需要重新演练时可将 `MIST_DIST_DIR` 指向另一个空目录。

```bash
cd ../Tido
CODESIGN_IDENTITY=- ./scripts/bundle_app.sh
./scripts/package_release.sh 1.0.1
./scripts/verify_local.sh
```

`bundle_app.sh` 输出 `dist/build/v1.0.1/Tido.app`。`package_release.sh` 输出 `dist/v1.0.1/`，包含应用、Universal 2 ZIP 和 DMG、签名清单、校验文件、构建输入摘要及 Homebrew Cask 草案。Rust 主程序和 Finder 扩展分别构建两个架构，由 lipo 合并后从内向外签名。Zipo 和 Meno 的 Finder 扩展有 Objective-C 桥接，Zipo 的 UnRAR 库还链接 C++ 运行库。

`verify_local.sh` 校验构建输入摘要、程序标识、版本、签名、两种架构的系统依赖与最低系统版本、更新清单及 Cask。ZIP 解包和 DMG 只读挂载后都与原应用逐文件比较。`SOURCE.sha256` 用于检出打包后的本地改动，不作为远程信任凭据。

8 个版本目录和本地 `misthub-registry` 都就绪后，从 MistKit 目录执行 `python3 scripts/verify_suite.py`。该命令使用本地依赖缓存，逐个核对各产品标准 dist 目录和 7 个商店条目的标识、公钥、来源及安装地址，不安装或发布。

## 签名与升级

每个应用只包含自己的公开验证密钥 `assets/update-public-key.hex`。签名密钥由打包机管理，默认位置为 `~/.config/<小写产品名>/update_signing.key`，可通过相应的 `TIDO_UPDATE_KEY` 等变量指定。不要提交私钥。对已有产品保持公钥连续性。只有新产品初始化才使用 `keygen`。

```bash
cargo run --locked --bin tido-sign -- keygen --out "$NEW_KEY"
cargo run --locked --bin tido-sign -- pubkey --key "$NEW_KEY"
```

CI 仅在构建检查时显式启用临时签名。正式打包拒绝临时签名。MistHub 默认选择唯一的 Developer ID Application 身份，其余应用默认使用 MistRipple Code Signing。开发包默认使用临时签名。正式包会拒绝跨产品使用签名身份。自签名通过本地验证仍可能需要用户确认信任。仅在已获准为 MistHub 进行 Apple 公证时，打包前设置 Developer ID 和钥匙串中已配置的 `MIST_NOTARY_PROFILE`，生成带时间戳的签名并装订应用与 DMG。该操作会向 Apple 提交文件。

发布需要单独授权。`./scripts/release.sh <version>` 只发布已验证的版本目录，要求目标应用、`MistKit` 及工作区根清单/锁文件已提交且干净，且 HEAD 与私有 `MistRipple/MacTool` 的 `main` 一致。MistHub 还会校验公证票据。脚本检查标签与发布冲突，向私有源码 Monorepo 推送 `<product>-v<version>` 标签并创建镜像 Release，同时向公开 `MistRipple/<app>-releases` 创建 `v<version>` Release，下载比对后再更新 Tap。多仓库操作无法形成一个原子事务，遇到网络错误先核对已完成的远端步骤。注册表应在对应公开归档可用后更新。

旧 arm64 版本首次切换到 Universal 2 需要手动安装，或在新版 Cask 发布后通过 Homebrew 升级。后续独立安装版沿用签名清单。通过 Homebrew 安装的副本建议继续使用 Homebrew 更新，以保持安装记录同步。

## CI 与实机验收

根目录 `.github/workflows/verify.yml` 为统一手动工作流，可选择验证单个或全部应用，在 `arm64` 和 `x86_64` runner 上分别执行原生测试和 Clippy，Apple Silicon 节点再为每款产品独立构建一份 Universal 2 应用，同时校验两个切片。单仓库内直接检出即可同时测试 `MistKit` 与各应用，不再需要跨仓拉取与读取令牌。工作流没有发布权限。用 `python3 scripts/verify_workspace.py all` 从本目录运行同一套检查，将 `all` 换成产品目录名可单独验收。

Mach-O 检查只证明存在对应的可加载架构与声明。真实硬件仍需验收 Finder 扩展注册、Vision、输入与录屏权限、编码能力、慢卷、大目录和升级回滚。不同机器的编码能力与吞吐量可能有差异。
