# Tido 重构风险修复交接（P0 已实施，P1 进行中）

## 1. 当前总目标与验收标准

用户已明确要求「按照这个建议修复顺序，依次进行完整彻底的修复」。按 P0 → P1 → P2 继续，无需重新询问已授权修复。先读根目录及 apps/Tido/AGENTS.md，核对 git status --short。生成样本覆盖正常及失败路径，每阶段从根目录运行 cargo xtask verify tido 和 git diff --check，另核对未跟踪源码。当前轮次到达用户交接阈值，停在 P1 中途。

## 2. 已完成改动清单

- 工作树在本轮开始前已有大量未提交及未跟踪 Tido 文件，包括 Cargo.lock、apps/Tido/Cargo.toml。保留这些变更，本轮只在 apps/Tido/src 和本文件继续，未改共享设施、应用身份、历史包、发布配置和全局客户端设置，未提交。
- P0-1 在 ui/app/actions.rs → jobs.rs → core/thin.rs 传递扫描 Row。准备阶段和提交前通过 cleanup::verify_row 检查扫描时的 Stamp、树指纹、Bundle ID 和范围。使用 MistKit filesystem::install 原子交换并在成功回调中移动原版至原生废纸篓，失败回滚，回滚失败保留 Stage 并报告路径。签名和 Gatekeeper 在交换前完成，取消不会打断提交。生成的临时应用包测试使用真实交换、模拟签名失败及废纸篓，覆盖内部变化、取消、暂存副本消失、废纸篓失败和回滚受阻。副本消失会在交换前被拦截，尚未专门注入 renamex_np 系统调用本身失败。
- P0-2 Panels::invalidate 清空优化报告和选择，执行后同步清空。core/optimize/database.rs 新增系统 libsqlite3 封装，检查阶段 READONLY，写入 READWRITE | NOFOLLOW，不使用 CREATE。复核文件身份、精确路径、链接、运行应用及数据库句柄是否仍指向当前文件。保守跳过 WAL 模式及有日志或共享内存文件的库，可能减少可优化项。下载历史 DELETE 事务提交和可选 VACUUM 分开，取消后照实报告提交，双语确认及未压缩警告已接入。临时 SQLite 验证正常写入、删除、替换、软硬链接、日志与提交前后取消。
- P0-3 core/optimize.rs 从原始文件完整限量读取 plist，Foundation 只接受 NSCocoaErrorDomain 的损坏错误 3840，复核身份、权限、Bundle ID 和运行状态，未知一律保留。临时样本含权限、符号链接、损坏、有效文件、替换、运行状态和模拟移动。过期窗口状态额外复核根 Stamp。
- P0-4 core/telemetry.rs、platform/telemetry.rs 及监控 UI 使用微秒级启动时间，零值拒绝，进程元数据、CPU / IO 及端口缓存绑定进程实例，旧端口不得重新关联，端口行操作前复查监听。独立命令进程分开，聚合多进程行无整组停止按钮，展开后只操作明确的单个 PID，移除失败时扩大范围的回退。覆盖同秒 PID 复用、端口缓存、独立任务和自身保护，未对真实用户进程发信号。
- P0-5 platform/mod.rs 将挂载信息查询失败与有效空列表分开，core/scan.rs 和 cleanup.rs 按映像扩展名统一保护安装包、大文件、重复副本等，清理前再次查询并复核目标。优化推出按映像身份、卷、设备节点重新比对，使用核实的设备号，不强制。解析、失败拦截和设备变化通过模拟测试。未实际挂载或推出卷。
- P1 已做第一部分。platform/mod.rs 的 run_cmd_bounded 改独立进程组、非阻塞管道、每路 4 MiB 上限、超时与取消时杀组并回收，tmutil 采样也改走该函数。退出先取消并等待任务，命令退出由计数器配合 TerminateLater，菜单栏开启时修复隐藏窗口完成任务后自动退出。ui/app.rs 主线程采样锁改为 try_lock 加忙时后台处理，ui/app/jobs.rs 将清理 oplog 写入移回工作线程。生成样本验证后代持管道、输出超限和运行中取消。尚未实测 GUI 退出与长期行为。

## 3. 已运行验证与真实结果

- 原交接基线 104 通过、2 忽略。本轮各项增量执行 cargo xtask verify tido --stage native，P0 完整 cargo xtask verify tido 通过，Tido 112 通过、2 忽略。P1 末次完整 cargo xtask verify tido 退出码 0，格式、严格 Clippy、xtask 5 项、MistKit 23 项单测及 3 项集成、Tido 113 项通过和 2 项手动性能测试忽略。PASS Universal 2 arm64 + x86_64, macOS 13.0，PASS bundle Tido 1.0.3。环境是本地 arm64，Intel 仅交叉构建，非 Intel 原生、非托管 CI。git diff --check 通过，13 个未跟踪 Tido 源文件另查无行尾空白。
- 重要波动：P1 首次完整验证时原有 platform::telemetry::tests::live_darwin_telemetry_collects_valid_bounds 在 platform/telemetry.rs:2703 失败，CPU history 长度为 0，期望 60。未改变代码立即完整复跑通过。原因未定，后续验证需排查 next_cpu_percent 采样间隔和平台返回值，不能仅放宽断言掩盖。没有完成手动性能、长稳、AppKit 人工交互测试。
- 破坏性操作只用生成的临时样本或注入，不对真实应用、数据库、挂载卷或用户进程做破坏性验证。已有只读本机采样、监听端口自检及原生废纸篓样本测试。未签名提交、安装或发布。未改 MistKit，因此未运行全工作区 verify all / transactions。

## 4. 未完成事项与下一步第一条指令

1. **第一条指令：继续 P1 主线程文件操作和空间分析只读改造。** 先看 core/space.rs 约 506 行及 701 行的测试，ui/app/actions.rs 约 793、817 行，ui/app/jobs.rs 的 Jobs、seq、取消和退出流程。目前 show_space_large_files 在主线程遍历索引并做文件元数据复核，安全目录中可产生可清理行。移至可取消后台任务，保留代次检查及取消后的原报告，所有空间行只读，禁止生成 stamp / tree 删除计划，修改反向测试。现有 500 项截断建议用有界堆记录命中总量，在页面展示实际显示数量、总数和只读提示。独立 Mode::Large 仍须保留正常复核与清理。
2. 主线程剩余路径解析还包括 ui/app/actions.rs 的目录位置、选择文件夹和 Changes 跳转，jobs.rs 的 inspect_snapshot，ui/app.rs 的 Scope::local、启动参数与 add_protected_paths，render/scroll.rs 直接 exists。后台处理时保留原保护规则和过期回调检查。核查 update_sampler 忙时后台更新的顺序和高频请求，确认退出期间不会新增命令或任务。
3. 永久删除模式目前仍在 Controller 全局 Cell 里。改成单次选择或面板局部，切换模块、取消、清空选择、扫描、成功和失败后重置，保留不可逆二次确认及 100 GiB 护栏。补回归。
4. P2 恢复常规入口。NavSection::sub_modes 当前只列默认项，render.rs 中仅用于状态指示，单改数组不会产生按钮。结合现有 from_mode、last_sub_mode、act 和 README 加实际可用的子导航，覆盖 Duplicates、Social、Changes、Large、Dev、Orphans。确认界面布局、双语文案、结果截断以及新监控、优化、瘦身风险说明，更新 apps/Tido/README.md。留意 TAG_VIEW_MODE_BASE=73 的 +2 与 TAG_AUTO_UPDATE_BASE=75 冲突。补导航与标签测试。
5. 收尾复查 P0/P1 失败路径。建议补真实交换调用失败注入、优化 apply 整体取消统计、挂载检查经真实生成的各类 Row 路径、进程单条停止范围和退出安全测试。对已有 CPU history 偶发失败做确定性回归。性能和长稳只用生成样本，不绕开 xtask。各阶段再运行 cargo xtask verify tido、git diff --check，若动共享设施按根指南加 verify all、transactions。报告实际范围，未测项不要写成通过。

## 5. 关键约束与已排雷结论

- Rust 2024、objc2、原生 AppKit，保留应用身份、签名、语言、偏好、安装路径及发布配置。所有构建发布走根目录 cargo xtask。不修改 dist/releases、dist/archive，不擅自签名、安装、发布、变更信任或关联。
- 扫描只读，历史快照不能恢复成删除计划。保留人工复核、精确路径、运行应用、保护目录、重复文件保留件与 NSFileManager Trash。不得靠单一退出码、根目录时间戳、PID、挂载路径或查询失败时的空集合判断允许破坏性操作。
- 用户工作规则：不重复派发、不凑轮次、不主动压缩或换模型，不输出凭据、私人数据和保密源码。本轮使用官方客户端，随附 codex-cli 0.180.0-alpha.5.1。通过 https://developers.openai.com/codex/config-schema.json 核对顶层 approvals_reviewer 支持 user，作用限于升级审批路由。通过本机 codex app-server config/read 查看相关字段，approvals_reviewer 与 model_auto_compact_token_limit 未显式配置。模型自动压缩只有阈值等选项，未见完全关闭开关，model_post_turn_compact_threshold_percent=0 只关闭回合结束后压缩。本轮仅核对，未改全局配置，未改变本会话强制 never 审批策略，不能声称偏好已生效。
- 后续会话按用户要求关注助手和工具累计轮次、上下文体积，接近 78–80 轮或 180K–200K 输入上下文时，更新本文件五节并停止，提醒新开会话。不要在交接点开始新重构。
