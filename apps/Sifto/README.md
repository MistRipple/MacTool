<div align="center">

# Sifto

**纯粹 Rust 编写的轻量级 macOS 原生全盘极速文件搜索工具**

[![Release](https://img.shields.io/github/v/release/MistRipple/sifto-releases?label=Release&color=0a84ff)](https://github.com/MistRipple/sifto-releases/releases/latest)
[![Platform](https://img.shields.io/badge/macOS-13.0%2B%20Universal%202-black?logo=apple)](https://github.com/MistRipple/sifto-releases)
[![Tech](https://img.shields.io/badge/Rust-Pure%20Native%20AppKit-orange?logo=rust)](https://github.com/MistRipple/sifto-releases)
[![Feedback](https://img.shields.io/badge/Issues-问题反馈与建议-green)](https://github.com/MistRipple/sifto-releases/issues/new/choose)

[中文说明](#中文说明) · [English](#english)

</div>

---

## 产品预览

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/01-search-pinyin-light.png" alt="Sifto 中文拼音检索与详情检查器（浅色外观）" width="100%" />
      <br />
      <sub><b>拼音首字母检索与详情检查器（浅色外观）</b>：实时高亮匹配字 · 多卷在线/离线状态</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/02-filter-syntax-dark.png" alt="Sifto 复合语法筛选与离线卷标记（深色外观）" width="100%" />
      <br />
      <sub><b>复合语法与排序（深色外观）</b>：<code>in:Projects !draft</code> · 离线外接卷标示 · 毫秒级响应</sub>
    </td>
  </tr>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshots/03-inspector-english-light.png" alt="Sifto English UI with ImageIO Thumbnail Inspector" width="100%" />
      <br />
      <sub><b>中英双语与缩略图预览（English）</b>：右侧受控像素缩略图 · 一键访达定位与终端打开</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshots/04-settings-volumes-dark.png" alt="Sifto 偏好设置与本地索引管理" width="100%" />
      <br />
      <sub><b>原生偏好设置</b>：全局快捷键（<code>⌥F</code>）· 完全磁盘访问状态 · 外接卷与 Ed25519 自更新</sub>
    </td>
  </tr>
</table>

---

## 实测性能参数

> **实测环境**：Apple M1 Pro（16 GiB RAM）· macOS 27.3 · Rust 1.91 Release · Darwin `proc_pid_rusage` v4（1 秒采样）。以下数据仅反映本机受控工作负载，实际耗时与占用随文件规模和系统活动而异。

| 测试项目 | 实测结果 | 说明 |
| :--- | ---: | :--- |
| 首次全盘扫描与建索引 | 峰值 **85.1 MiB**（~27 秒完成） | 正式包冷启动扫描全盘挂载卷（读 961 MiB）并原子落盘 `123.8 MiB` `.sidx` 快照，全生命周期峰值 **85.3 MiB** |
| 窗口开启空闲常驻 | **0.075% CPU** / **50.74 MiB** | 连续 75 秒自然空闲，物理读 **0.00 MiB**，物理写 **0.00 MiB** |
| 持续文件变动监控 | **0.066% CPU** / **51.50 MiB** | 8,000 文件监控目录每秒改写 1 次并触发真实 `FSEvents`，物理写 **0.00 MiB** |
| 变动后回归空闲 | **0.061% CPU** / **52.33 MiB** | 无内存爬升，物理写 **0.00 MiB** |
| 100 万条索引快照体积 | **60.93 MiB**（63.9 B/节点） | 列式差分编码 + LZ4 分块压缩，冷 `mmap` 打开 **7 ms**，构建提交 **334 ms** |
| 100 万条查询与增量更新 | **34 µs** / **57 µs** | 收紧输入复用 **34 µs**；12 次连续变更中位增量更新 **57 µs**（对比全量重排 **29.82 ms** 提速 **523×**）；拼音+扩展名（`bx fp ext:pdf`）**2.78 ms** |

<table>
  <tr>
    <td align="center" width="52%">
      <img src="docs/benchmarks/01-resource-lifecycle.png" alt="Sifto 从首次建索引到持续文件监控的资源占用" width="100%" />
      <br />
      <sub><b>连续 285 秒全生命周期监控曲线</b>：首次全盘索引 → 空闲 → 持续文件变动 → 回归空闲</sub>
    </td>
    <td align="center" width="48%">
      <img src="docs/benchmarks/02-million-file-benchmarks.png" alt="Sifto 100 万条文件索引与检索延迟基准" width="100%" />
      <br />
      <sub><b>1,000,000 条文件索引与检索基准</b>：快照体积、冷打开与增量排序延迟</sub>
    </td>
  </tr>
</table>

---

## 中文说明

Sifto 是一款 macOS 本地文件名搜索工具，使用 Rust 2024、AppKit 和 MistKit（零 Electron、零 WebView、零 Swift 运行时）。支持 macOS 13 及以上版本。默认用 `⌥F` 呼出或隐藏窗口，键入文件名、拼音首字母或搜索条件。右上角的问号提供语法示例。

### 使用

| 输入 | 匹配范围 |
| --- | --- |
| `bx fp ext:pdf` | 含“报销发票”等拼音组合的 PDF |
| `in:Downloads !draft` | 位于 Downloads 路径下且名称不含 draft 的项目 |
| `size:>10MB dm:7d` | 过去 7 天内修改且大于 10,000,000 字节的文件 |
| `dm:today`、`dm:thisweek`、`dm:thismonth` | 本地自然日、从周一开始的本周、自然月 |
| `folder:`、`file:`、`A\|B`、`/[0-9]+/` | 只查文件夹、只查文件、任一关键词、正则匹配 |

MB 使用十进制，MiB 使用二进制。结果支持相关性、大小和修改时间排序。首次按全局顺序显示最多 5,000 项，滚动接近底部时继续加载，右上角显示已展示数量和总匹配数。使用方向键选择，按回车打开、`⌘↩` 在访达中显示、空格快速预览、`⌘I` 展开详情。窄窗口会收起次要列，仍可用右键菜单操作。

### 快捷键

| 操作 | 快捷键 |
| --- | --- |
| 全局呼出或隐藏搜索窗口（可在设置中修改） | `⌥F` |
| 打开选中文件 / 在访达中显示 | `↩` / `⌘↩` |
| Quick Look 原生快速预览 | `Space` / `⌘Y` |
| 展开或收起右侧详情检查器 | `⌘I` |
| 关闭窗口（释放视图与缩略图缓存，保留菜单栏与热键） | `⌘W` |

### 安装与卸载（macOS 13+ / Universal 2）

#### 方式一：Homebrew Cask（推荐）

```bash
brew tap MistRipple/tap
brew trust --cask mistripple/tap/sifto
brew install --cask MistRipple/tap/sifto
```

Sifto 使用 MistRipple 自签名，未经 Apple 公证。请核对下载来源和 SHA-256，首次打开时按 macOS 的安全提示操作。

升级与卸载：

```bash
brew upgrade --cask MistRipple/tap/sifto
brew uninstall --cask MistRipple/tap/sifto
# 如需连带清理本地索引快照、缓存与偏好设置，请加 --zap
brew uninstall --cask --zap MistRipple/tap/sifto
```

#### 方式二：手动下载 DMG / ZIP

前往 [Latest Release](https://github.com/MistRipple/sifto-releases/releases/latest) 下载 `Sifto-v<version>-universal.dmg`（或 `.zip`），拖入 `/Applications`。

### 范围与隐私

- 搜索使用本机文件名和元数据。未获得访问权限的目录可能缺失。在设置中查看各卷的索引时间、项目数和受限目录数。授权或接回存储卷后可重建索引。
- 可以添加或移除排除目录，也可以暂停外接卷索引或隐藏离线结果。移除离线索引需单独确认，只删除相应的本地索引文件。断开连接后仍能查找记录并拷贝路径。更改索引规则后，旧规则下的离线卷需要重新连接并完成扫描。
- 不递归符号链接和未下载的云端目录。离线、链接、占位或身份已经变化的项目不执行文件操作。废纸篓操作会在确认前记录文件身份，确认后复核卷、设备、文件编号及变更信息，交给系统废纸篓处理。
- 本地索引保存在 `~/Library/Application Support/Sifto/volumes/`。开发期索引格式 v2 记录文件身份。已有 v1 索引会在卷在线时重新生成，离线卷需先重新连接。
- 如需排查异常读写，打开菜单栏的 Sifto，选择「复制索引诊断摘要」。进程仅在内存中保存最近 64 条记录，包含时间、触发原因、操作、快照编号、待合并量、耗时和结果。记录不含文件名、路径、卷标识、搜索词和原始错误文本，不保存到磁盘，也不上传。退出后清空。只有点击复制时才生成 JSON 并写入剪贴板。

### 工程

后台协调器串行处理扫描、事件回放和合并。两个扫描线程各自复用 128 KiB 内核缓冲区，逐页接收目录项。首次扫描和合并共用一套分块列写入器。数值列在独立块内按差值编码，再用纯 Rust LZ4 压缩。压缩块共用 24 MiB 的驻留预算，超出部分写入立即解除目录链接的临时文件，回读时单独校验。最终输出仍是可直接映射的 v2 索引。预算只涵盖压缩块，窗口、列尾、词表和扫描队列另计。

文件事件先排除再入队。系统过滤八个高频排除路径。精确变动只读取指明的文件，使用同一份元数据解析和增量合并规则。单目录超过 32 个不同名称或全部目录合计超过 8,192 个名称时，将受影响的目录合并为完整列表请求。每批最多更新 128 个目录。系统合并的子树通知只递归复核被标记的范围。卷挂接通知先核对卷、路径和设备。监控根与排除规则未变时，手动扫描、自动恢复和根变动检查都保留同一事件流。需要更换监听时先订阅，再扫描，扫描期间的变动留在有界队列内。某个卷的根目录需完整复核时只调度该卷。系统报告整条事件流丢失或积压超过 8,192 个目录时，只调度当时在线的卷。后来接入的卷不继承旧监听的任务。

每卷独立合并恢复请求，通常在最后一次信号后等待 6 秒，连续信号从首次起最多等待 30 秒。一次扫描完成后的 120 秒内，新的自动恢复请求保留到冷却结束。重挂监听、接入其他卷或更改无关设置不会提前执行。启动时只为保留原基线的在线卷回放已保存的位置。重扫的卷从扫描前启动的实时事件流接收后续变化。读取失败时保留可靠的事件位置并显示索引不完整，修复权限或存储问题后可从菜单手动重建索引。

前台普通事件在首次入队后最多合并 600 毫秒，后台最多合并 6 秒。重新显示窗口时会唤醒待处理任务。系统投递和实际读取时间另计。

搜索任务读取不可变版本。增量列按 256 项分成共享页，更新只复制受影响的页。删除位图、目录修改时间和变更记录按写时复制共享。已删除增量记录的名称、扩展名和拼音随最近 4,096 次编辑历史一起保留，退出该历史后回收。仍在执行的旧查询继续持有自己的不可变页。关窗或内存压力释放历史时也回收对应的删除数据。输入新条件时，只在上次结果完整且条件可证明收紧时复用候选集。

同一查询下的文件变化按卷记录最近 4,096 次编辑，最多缓存 50,000 条有序结果，其中优先多留 256 条用于补位。只对变动的命中重新排序，再与剩余结果归并。时间筛选、记录断档、卷布局变化或候选不足时会重新计算，确保总数和排序准确。窗口完全被遮挡或最小化时继续维护索引，暂停由文件变化触发的查询，重新可见时只取最新版本。可见行根据文件身份和显示内容复用，侧栏及详情仅更新变化的内容。

每卷从当前基线的首次改动单独计时。静默 10 分钟或持续变化达到 2 小时时，原子保存有界增量检查点 `.sdelta`，保持基础 `.sidx` 字节和映射不变。累积 25,000 项或检查点保守估算超过 64 MiB 才完整合并该卷。检查点绑定基础文件指纹，并校验长度、CRC、事件位置、父子关系和有效记录。新基础文件已提交时，残留旧检查点会被识别并清理。损坏检查点保留可验证的基础文件，标示不完整并安排恢复。移除离线索引先删除基础文件，随后回收检查点，中断留下的孤立检查点在下次导入时清理。

等待恢复的卷暂停持久化。新扫描成功会清除旧基线的计时和重试。写入失败保留原文件和增量，60 秒后重试，其他卷按各自的时限处理。退出后未写盘的变更从上次原子提交的事件位置回放，系统报告事件缺失时重新扫描。

从 MacTool 根目录运行以下命令。

```sh
cargo xtask verify sifto
cargo test --locked -p sifto --test events -- --ignored
cargo test --locked -p sifto --lib a_live_stream_reconciles_external_edits_made_during_enumeration -- --ignored
cargo test --locked -p sifto --release --lib benchmark_one_million_files_full_hardware -- --ignored --nocapture
cargo xtask build sifto
```

专项测试使用本地临时卷目录或合成数据。搜索耗时受查询条件、数据分布和结果数量影响，应分开记录扫描、缩小范围和排序耗时。对照[资源生命周期](../../docs/resources.md)分开测量完整应用、文件监听、构建、合并和 UI。系统的物理占用、文件映射和常驻集大小应分别记录。

### 反馈与建议

如遇问题或有功能建议，欢迎在 [GitHub Issues](https://github.com/MistRipple/sifto-releases/issues/new/choose) 提交反馈。

---

## English

Sifto searches local file names and metadata on macOS 13 or later in pure Rust and native AppKit (zero Electron, zero WebView, zero Swift runtime). Press `⌥F` to show or hide the search window, then type a name, Pinyin initials, or filters such as `bx fp ext:pdf`, `size:>10MiB`, `dm:today`, and `in:Downloads !draft`. Calendar dates use local time. A week starts on Monday. MB is decimal and MiB is binary.

Results are globally ordered and expand as you scroll. Press `Return` to open, `⌘↩` to reveal in Finder, `Space` for Quick Look, and `⌘I` for details. Use Settings to review restricted folders, manage exclusions, pause external indexing, or hide offline results. Removing an offline index only removes its local search data. For offline files, symbolic links, and cloud placeholders, copying a path remains available.

### Benchmarks (Apple M1 Pro · macOS 27.3 · Release)

- **Continuous 285s lifecycle (`proc_pid_rusage` v4, 1s sampling)**:
  - **Initial full-volume scan & `.sidx` commit (~27s)**: `85.1 MiB` peak physical footprint (`85.3 MiB` process lifetime peak), `961 MiB` read, `123.8 MiB` snapshot write.
  - **Idle (window open, 75s)**: `0.075%` CPU, `50.74 MiB` physical footprint, `0.00 MiB` disk writes.
  - **Live file changes (1 edit/s in 8,000-file directory, 75s)**: `0.066%` CPU, `51.50 MiB` physical footprint, `0.00 MiB` disk writes.
  - **Post-change idle (75s)**: `0.061%` CPU, `52.33 MiB` physical footprint, `0.00 MiB` disk writes.
- **1,000,000-node index**: `60.93 MiB` (`63.9 B/node`) `.sidx` snapshot via columnar delta + LZ4 block compression; `334 ms` build+commit, `7 ms` cold `mmap` open.
- **Query & incremental latency**: `34 µs` narrowed query, `2.78 ms` Pinyin + extension (`bx fp ext:pdf`), `7.05 ms` full substring scan, and `57 µs` median live incremental update across 12 changes vs `29.82 ms` full re-sort (**523×** faster) with identical top-5,000 hits and totals.

### Installation

#### Homebrew Cask

```bash
brew tap MistRipple/tap
brew trust --cask mistripple/tap/sifto
brew install --cask MistRipple/tap/sifto
```

Sifto is self-signed by MistRipple and has not been notarized by Apple. Verify the download and follow the macOS security prompts on first launch.

#### Manual Download

Download `Sifto-v<version>-universal.dmg` (or `.zip`) from [Latest Release](https://github.com/MistRipple/sifto-releases/releases/latest) and drag `Sifto.app` into `/Applications`.

### Architecture & Guarantees

Scanning and compaction share one bounded block writer and publish an unchanged, memory-mappable v2 file. Exact file events use descriptor-relative metadata reads. A bounded queue combines changes, and restoring the window brings pending work forward. Full and incremental search agree on ordering and counts.

Version 2 snapshots include file identifiers. Read-only mapped snapshots, a bounded event inbox, and a single writer keep disk work separate from the UI. While the window is obscured, file events update the index without rerunning the displayed search. On return, the most recent view is reconciled against the visible rows. Overlay checkpoints wait for ten quiet minutes, with a two-hour maximum. They leave the mapped base unchanged. A full merge occurs at 25,000 changes per drive or when the checkpoint estimate exceeds 64 MiB. Checkpoints bind to the base fingerprint and validate their checksum, cursor, and node relationships before use. Uncommitted changes are replayed from the saved event ID.

Incremental columns share pages of 256 records across immutable query versions. Retired string data is reclaimed when it leaves the bounded 4,096-edit query history. Each mounted volume schedules its own writes and recovery. The live event stream remains attached across scans while its roots and exclusions are unchanged. A replacement stream starts before enumeration. Recovery cooldown begins after the scan completes. A new snapshot clears the previous write timer. An unrelated mount cannot bring a recovery forward. An interrupted write preserves the last good snapshot and retries after 60 seconds. If a read fails, check access and reconnect the drive before choosing Rebuild Index.

Choose **Copy Index Diagnostics** from the Sifto menu to copy up to 64 recent maintenance records as JSON. They stay in memory until exit, exclude paths, volume identifiers, and queries, and are never uploaded.

## Universal 2

The app targets macOS 13.0 or newer on Apple Silicon and Intel. From the [MacTool workspace root](../../README.md), run `cargo xtask build sifto` to create `dist/development/Sifto/Sifto.app` and `cargo xtask verify sifto` for native tests and Universal 2 bundle checks. See [MistKit](../../crates/mistkit/README.md) and the [release guide](../../docs/distribution.md).
