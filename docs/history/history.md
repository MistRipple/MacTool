# 历史归档与追溯

2026-12-13 从 9 个独立私库导入。各库主线在导入时直接作为合并提交的父提交，保留原始树和提交对象。旧提交中的路径仍然相对原项目根目录。新开发统一在 MacTool 的主线和功能分支进行。

| 原私库 | 导入时的 main | 分支数 | 标签数 |
|---|---|---:|---:|
| [MistKit](https://github.com/MistRipple/MistKit) | `896c76127dfc467f7d60262b3da6f149adb5ed69` | 1 | 1 |
| [Capo](https://github.com/MistRipple/Capo) | `037ff225b07375f364d84f54c38f4e0df34a4613` | 1 | 7 |
| [Meno](https://github.com/MistRipple/Meno) | `17a920d63809217353b4705162e4035fd3bb8d88` | 2 | 15 |
| [MistHub](https://github.com/MistRipple/MistHub) | `815ee5f5463fda99f4755bbfc510239f8f7bc0fd` | 2 | 14 |
| [Pano](https://github.com/MistRipple/Pano) | `ed97f56bf64d887c4d207cfa087fd43d76e58965` | 1 | 16 |
| [Reko](https://github.com/MistRipple/Reko) | `7574f465c9e5dbbc3c8b109f7a96521730a99883` | 1 | 3 |
| [Tido](https://github.com/MistRipple/Tido) | `fa80c23e9d53e424e17c0c932349fd7dbba5dc11` | 1 | 2 |
| [Velo](https://github.com/MistRipple/Velo) | `ccd921ddcdf73ddc4ba01997590ca9235023eeed` | 1 | 9 |
| [Zipo](https://github.com/MistRipple/Zipo) | `7a3d40df3cce16472afb46b917ed3276430a178f` | 2 | 2 |

9 个仓库共 106 个不同的历史提交。原有 12 个分支对应 `archive/<小写产品名>/<原分支>`，包括 3 个 `intel-mac-pilot` 试验分支。69 个标签使用同一命名规则。61 个附注标签保留原始标签对象、消息和作者。原标签对象内部的名字未重写。

[逐项对照表](archive-refs.json) 记录每个完整引用及其原始对象 ID。取回远端分支和标签后可这样查看历史。

```bash
git fetch origin --tags
git log origin/archive/misthub/main -- src/core/updater.rs
git log origin/archive/zipo/intel-mac-pilot
git cat-file -p refs/tags/archive/mistkit/v1.0.0
git ls-remote --refs origin 'refs/heads/archive/*' 'refs/tags/archive/*'
```

归档分支用于追溯，请保留其原始指针。需要恢复单个文件时先核对旧树中的路径，避免将原独立项目根目录直接合并到新工作区根目录。公开发行仓库、原有 Release、商店注册表和 Homebrew 索引保持独立。

本次工作区目录整理在原主线之上进行。应用当前位于 `apps/<Name>/`，共享 crate 位于 `crates/mistkit/`，开发工具位于 `tools/xtask/`。使用 `git log --follow -- apps/Tido/src/main.rs` 可查看文件移动前的提交。旧正式发行文件保留在本机 `dist/releases/<Name>/v<version>/`。旧源码指纹反映当时的工程输入，不能根据新路径重新生成。
