# 开发、验收与发行

## 工程边界

从 MacTool 根目录运行 `cargo xtask`。工作区通过 Cargo 元数据识别 `apps/<Name>`。包名为目录名的小写形式，每款产品独立声明版本、Bundle ID、更新公钥、权限、Cask 描述和清理路径。添加产品时以现有应用的 `[package.metadata.distribution]` 为例。应用图标的唯一构建输入为带透明边缘和安全留白的 `assets/AppIcon.png`，尺寸为 1024 × 1024。截图放入 `docs/screenshots/`。Finder 扩展保留 `extension/` 和对应 plist、entitlements。

## 本地验证

| 目标 | 从根目录执行 |
| --- | --- |
| 生成开发图标 | `cargo xtask icon tido` |
| 构建开发应用 | `cargo xtask build tido` |
| 格式、严格 Clippy 和各成员原生测试 | `cargo xtask verify all --stage native` |
| 双切片应用、扩展、签名、动态库和最低系统 | `cargo xtask verify all --stage bundles` |
| 连续运行前两组验证 | `cargo xtask verify all` |
| 用临时测试应用验证拒绝、取消、回滚及升级 | `cargo xtask transactions` |
| 复核已有版本文件与清单 | `cargo xtask audit tido` 或 `cargo xtask audit all` |
| 同时比对同级公开注册表检出目录 | `cargo xtask registry` |
| 核对本地离线密钥与内置公钥 | `cargo xtask check-key tido` |

`verify` 可将 `all` 改为单个产品包名。手动工作流 `verify.yml` 在两个原生 macOS runner 上分别运行测试，由 arm64 runner 完成两种切片的构建。默认测试排除标注为忽略的专项测试。需要硬件验收时，在具体型号上复测权限、Finder、录屏、启动、升级和业务操作，记录系统版本、CPU 及安装包摘要。禁止用目标架构编译结果代替硬件验收。

## 签名与产物

应用签名证明包的签名身份。每款产品另有独立的 Ed25519 公钥校验更新清单，SHA-256 校验归档内容。身份、签名域、版本、构建号与下载来源必须一致。保管好 `~/.config/<slug>/update_signing.key`，也可通过 `<SLUG>_UPDATE_KEY` 指定路径。仅首次接入新工具时使用 `cargo xtask keygen <新文件>`，以 `cargo xtask pubkey <文件>` 读取公钥。不要为已上线产品随意换钥。

1. 同步成员 Cargo 版本、根锁文件、主程序和扩展的 `CFBundleShortVersionString`。递增 `CFBundleVersion`。用 `RELEASE_NOTES` 设置更新说明。
2. `cargo xtask package tido` 使用稳定自签身份 `MistRipple Code Signing`。其他独立工具同样使用该身份。勿设置公证配置。MistHub 需要 Developer ID Application、`MIST_NOTARY_PROFILE` 和明确的 Apple 送审授权。多张证书时用 `CODESIGN_IDENTITY` 指定。打包 MistHub 会向 Apple 送审并装订 App 和 DMG。
3. 正式目录 `dist/releases/<Name>/v<version>/` 只允许新建。工具先在同卷临时目录验证，成功后独占发布到该路径。`SOURCE.sha256` 绑定根配置、Cargo 锁文件、目标应用、MistKit 和 xtask 的构建输入。旧包的原始摘要必须保留。`audit` 可独立复核已交付的字节。源码或 Cask 模板变化后，旧包不具备再发布资格。
4. 仅在用户明确授权发布时，从干净且已经推送到 `MistRipple/MacTool` 的主分支运行 `cargo xtask release tido <准确版本>`。该命令验证已有包，创建源码库 `tido-v<version>` 标签和 Release、公开 `v<version>` Release，回下载对比四件资产后更新 Tap。网络操作途中失败时先核对远端状态，避免重新创建或覆盖已存在的发布。
5. 实际发行后复查公开 latest.json、Homebrew 下载和 MistHub 注册表。更新说明、注册表和公开页面要按授权分别处理。Cask 不自动解除隔离，第三方应用的本地操作由用户在 MistHub 中确认。

`cargo xtask default-app velo all|images|restore` 与 `cargo xtask default-app zipo all|restore` 修改当前用户的默认打开方式。仅在用户要求时选择其中一个模式。恢复模式分别使用预览、QuickTime Player 和归档实用工具。
