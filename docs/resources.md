# 资源生命周期与复测

应用以窗口、任务和数据的实际使用者为单位管理资源。原件、编辑草稿和用户正在复核的操作需要明确的所有者。允许回收的内容应能从原始数据重新构建。

## 产品约束

| 应用 | 代码入口 | 释放条件与回归检查 |
| --- | --- | --- |
| Zipo | [任务守卫](../apps/Zipo/src/ui/mod.rs) · [归档目录](../apps/Zipo/src/ui/archive_window.rs) | 目录行引用原列表的索引和路径边界。每窗只保留一个运行中的筛选和最新请求，按顺序读取归档目录。ZIP、7z、RAR、TAR 的目录数组与路径、压缩方式字符串合计限 256 MiB，超限时明确报错。该限制覆盖应用自己的目录数据，第三方解析器有独立的内存开销。用十万条目反复搜索、进出目录，测试非 ASCII 路径。最后一个任务返回后复核可见窗口、最小化窗口与后继任务。验证取消、密码交接和重新打开。 |
| Velo | [解码请求与缓存](../apps/Velo/src/decode/cache.rs) | 每个窗口声明当前图与邻图。注销后保留其他窗口仍需要的图。压力时取消邻图，过时结果不回填。测试十窗缩至一窗、再只留欢迎页。 |
| Meno | [文件类型行](../apps/Meno/src/ui/settings_window/rows.rs) · [模板](../apps/Meno/src/core/templates.rs) | 复用视口附近的控件，按过滤后的原始索引绑定按钮。核对筛选、滚动、排序和空状态。模板从普通文件复制到私有暂存，验证不同大小文件的内容和链接拒绝。 |
| Tido | [报告](../apps/Tido/src/core/mod.rs) · [面板](../apps/Tido/src/ui/app.rs) | 按容量估算报告及树的持有成本，共享保留文件只计一次。重复文件在紧凑候选数组中按大小、前缀与哈希筛选，短文件不重复计算全文哈希，仍须逐字节复核。48 MiB 为报告软预算。先淘汰最久未访问的后台结果。活动、勾选、复核、运行中的面板受保护。回收后保留路径和筛选条件，重新扫描产生新结果。 |
| MistHub | [目录](../apps/MistHub/src/ui/hub_window/catalog_view.rs) · [截图](../apps/MistHub/src/ui/hub_window/screenshots.rs) | 目录仅挂载视口与缓冲区，离屏同步撤销反馈和进度引用。详情最多五张预览。大图按屏幕比例解码当前及相邻项，单图按行跨度乘高度限制为 12 MiB。核对快速返回、末项加载与任务进度。 |
| Reko | [数据库投影](../apps/Reko/src/core/db.rs) · [历史视图](../apps/Reko/src/ui/history_view.rs) | 列表后台查询正文和 OCR 各最多 4096 个字符，搜索仍使用完整数据。全文按记录身份读取，异步回调校验选择和代次。验证末尾搜索、编辑和拖出、重新打开草稿和重排。 |
| Capo | [贴图窗口](../apps/Capo/src/ui/pin_window.rs) | 使用图层绘制回调显示像素。关闭时解除委托和计时器，原件仍供有效导出与识别使用。分别测试小图、大选区与全屏，区分可清空区域、交换和物理占用。 |
| Pano | [文件夹图层](../apps/Pano/src/ui/launchpad_view/tiles.rs) | 只挂载可见行、上下缓冲和仍在拖动的来源。使用真实索引验证首尾、不完整末行、回弹与快速反向滚动。 |

## 共享组件

- [MistKit 内存管理](../crates/mistkit/src/memory.rs) 统一系统压力事件、带成本的图像缓存和空闲页归还。空闲页归还只用于对象所有权已经释放后的分配器回收。
- [ImageIO 缩略图](../crates/mistkit/src/thumbnail.rs) 按像素限制解码。解码失败时显示失败状态，禁止默默退回全尺寸读取。
- [网络传输](../crates/mistkit/src/updater/transfer.rs) 对清单和元数据限制响应大小，二进制下载写入[私有暂存文件](../crates/mistkit/src/updater/archive.rs)，同步计算摘要。更新子进程再次验证，取消、截断和错误路径回收文件。安装流程的签名、版本、架构、原子替换与回滚约束见[分发指南](distribution.md)。

## 验收

在工作区运行 `cargo xtask verify all` 和 `cargo xtask transactions`。十万级文件专项使用 `cargo test --locked -p tido --lib review_wide_directory_retains_partial_results -- --ignored` 和 `cargo test --locked -p zipo --test archive_engine large_directory_cancels_and_reopens -- --ignored`。避免批量启用全部忽略测试，其中有面向公开仓库的真实写操作。

同机同负载重复至少三轮。分别记录进程物理占用、峰值、空闲、在用堆和存活对象。使用合成样本及独立用户目录。记录真实载入的条数、图像和字节数，核对取消、错误和再次使用。在有异步工作的场景区分事件提交与数据就绪时间。原生实体机、交叉编译、诊断副本和安装版应分开陈述。
