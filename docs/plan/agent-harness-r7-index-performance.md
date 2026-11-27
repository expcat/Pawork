# R7 · 文件索引扫描性能测量与裁决

> 测量日期：2026-10-30。代码基线：`main` / `a1115fd18c33e3d38716148e671b0002718bf5e9`，包含工作区中 R1～R6 的未提交改动。

## 裁决

在 Pawork 当前样本规模下，缓存热身后的完整扫描中位数约为 24 ms，没有证据表明它是主要等待。本轮**不修改产品实现**，不接 watcher、不增加增量扫描分支，也不引入 LSP、向量库、解析依赖或符号摘要。测量完成不等于产品性能已经提升。最终裁决只采用下文与产品 `Cargo.lock` 对齐后的测量数据。

R6 已实现的 `@` 目录候选保持现状；全仓 file-index 模糊搜索仍是候选，不在本任务扩建。

## 正式调用与测量方法

测量直接使用 `pawork-workspace` 的公开 API，没有另写扫描器：

1. `WorkspaceService::add` 登记 `/Volumes/SSD/Code/Lib/Pawork`；
2. `FileIndex::new(IndexOptions::default())` 使用正式默认 ignore、排除目录和 8 KiB 二进制探测配置；
3. 每次等待 `FileIndex::scan_workspace(&workspace)` 返回 `IndexSnapshot`，读取 `generation`、`scan_duration_ms` 和 `files`；
4. 在调用外以 `Instant` 记录微秒级 wall time，并汇总快照中的文件数、总字节数和 binary 标记数。

可丢弃 harness 位于 `/tmp/pawork-r7-index-performance/src/main.rs`，path 依赖仅有 `pawork-workspace`，异步运行时使用既有 `tokio`。构建命令为：

```bash
RUSTC_WRAPPER=kache CARGO_TARGET_DIR=/tmp/pawork-r7-index-performance/target \
  cargo build --release --offline
```

构建在测量前完成，使用 release 优化、离线依赖和 kache 0.28.1。初次测量的临时锁文件曾解析出与产品不同的传递依赖版本；发现后保留原样本，并将产品 `Cargo.lock` 复制为临时 harness 的锁文件种子，让 Cargo 只加入 harness 自身并保留共享包版本：

```bash
cp -p Cargo.lock Cargo.pre-root-alignment.lock
cp /Volumes/SSD/Code/Lib/Pawork/Cargo.lock Cargo.lock
RUSTC_WRAPPER=kache CARGO_TARGET_DIR=/tmp/pawork-r7-index-performance/target \
  cargo build --release --offline
```

对齐后的临时锁文件有 75 个包，其中 74 个非 harness 包的名称、版本和来源均与产品锁文件中的对应包一致，`mismatches=0`。包括 `bitflags 2.13.1`、`crossbeam-utils 0.8.22`、`log 0.4.33`、`syn 3.0.3`；`ignore 0.4.33`、`tokio 1.53.1`、`notify 8.2.0`、`walkdir 2.5.0` 保持不变。产品 `Cargo.lock` 的 SHA-256 在重建和测量后仍为 `34c0983c797ec4a1f48a6fb00e0c1834beaf380c0a1827d7b4407dfb5e8a4648`，未修改仓库锁文件。

随后启动 5 个独立进程，每个进程连续扫描 6 次，共 30 次；没有并发 Cargo 或测量进程。原始数据没有剔除首扫，统计另列首轮样本以免其主导热扫描结果。

环境：Apple M4（10 核）、16 GiB 内存，macOS 27.0.1，Darwin 27.0.0 arm64，rustc / cargo 1.96.0。对齐后测量本地时间为 2026-10-30 18:38:06 +0800。

## 数据

对齐后的 30 个快照均包含 **1,334 个文件、15,650,236 字节**，binary 标记均为 0；每个进程的 `generation` 都按 1～6 递增。与首轮样本相比新增的一个文件是本分项记录。下表使用调用外 wall time，`snapshot_ms` 的整数毫秒原值保留在 TSV 中。

| 样本 | 次数 | 最小 | 中位数 | 平均 | 最大 |
| --- | ---: | ---: | ---: | ---: | ---: |
| a1 新进程首扫 | 1 | 524.807 ms | 524.807 ms | 524.807 ms | 524.807 ms |
| a2～a5 新进程首扫 | 4 | 23.077 ms | 24.170 ms | 24.777 ms | 27.691 ms |
| 同进程第 2～6 次扫描 | 25 | 22.478 ms | 24.112 ms | 24.728 ms | 30.312 ms |
| 除 a1 首扫外全部扫描 | 29 | 22.478 ms | 24.112 ms | 24.735 ms | 30.312 ms |

原始文件：

- `/tmp/pawork-r7-index-performance/pawork-release-root-aligned.tsv`：最终采用的 30 行逐次测量；
- `/tmp/pawork-r7-index-performance/summary-root-aligned.txt`：由该 TSV 计算的统计；
- `/tmp/pawork-r7-index-performance/environment-root-aligned.txt`：机器、工具链、commit、构建与测量命令、锁文件哈希和缓存边界；
- `/tmp/pawork-r7-index-performance/Cargo.lock`：以产品锁文件为种子生成的对齐锁文件；
- `/tmp/pawork-r7-index-performance/dependency-alignment.txt`：逐包版本核对，74 个非 harness 包全部 `root-match`；
- `/tmp/pawork-r7-index-performance/build-aligned.log`：离线 release 重建日志；
- `/tmp/pawork-r7-index-performance/Cargo.toml` 与 `src/main.rs`：可复跑的临时 harness。

未对齐的首次样本仅作历史证据保留，不参与最终裁决：`Cargo.pre-root-alignment.lock`、`pawork-release.tsv`、`summary.txt` 和 `environment.txt` 均保持原路径；原 TSV 的 SHA-256 仍为 `3dd1a1897257934666ed81443c19f958c1b8acbbd49d0af38376d20d62465bd1`。

Pawork 的 1,334 文件样本已能得到稳定的重复扫描数据，本轮没有增加大目录样本。

## 重复读取证据与边界

正式 [`scan`](../../crates/workspace/src/file_index.rs) 对每个纳入文件调用 `inspect_file`；后者执行 `fs::metadata`、`File::open`，再经 `take(probe_bytes).read_to_end` 读取最多 8 KiB。重复调用 `scan_workspace` 会再次走这条路径，没有快照命中短路。这是**逻辑文件探测读取会重复发生**的源码证据。

`IndexSnapshot` 没有 IO 计数。本 harness 未插桩正式实现，也未使用特权系统跟踪，因此实际 `read` 系统调用次数、页缓存命中和物理磁盘 IO 次数均**未知**；不能把文件数直接报告成实测 IO 次数。本轮没有使用 sudo。

a1 首扫保留了 524.807 ms 的原始结果，但测量前没有清理或控制 OS page cache，构建过程也会读取部分源码，所以它不是 OS 冷缓存基准。a2～a5 的首扫只能称为各自新进程的第一次调用，同样不能称作冷启动数据。

## 不实施的依据与未验证范围

- 热身后每次完整扫描约 24 ms，且本轮没有 App 启动或 Run 端到端数据证明扫描是主要等待，不满足 R7 的实施条件。
- 本轮测量正式扫描 API，不是 App 启动、workspace 注册或真实 Provider Run 的端到端性能验收；没有据此承诺启动、Run 延迟或费用改善。
- 没有可比的模型任务定位轨迹，模型反复找定义的成功率、token 和耗时成本均未知；文件扫描数据不能替代定位成本数据。
- 未改 watcher、remove、ignore 变化或 notify 空路径 `Rescan` 行为，因此无需新增相应实现或测试；现有正确性语义保持原状。
- 无产品行为、公开 API、模块树或依赖变化，`docs/spec/crates/workspace.md` 不需要更新；App 与 Desktop 也未修改。
- 未做真实 Provider、真实窗口或大仓库验收，未混入 R1 T4 的 ACP 重启审批账本缺陷修复。

Validated: 以产品 `Cargo.lock` 为种子离线 release 重建成功，74 个非 harness 包逐项核对均为 `root-match`，仓库锁文件哈希未变；对齐后 5 个独立进程 × 6 次正式 `scan_workspace` 调用全部成功；30 份快照的文件数、总字节数与 binary 数一致，generation 顺序检查通过；统计文件由对齐后的原始 TSV 重新计算。

Targeted regressions: none（未修改产品代码，正式 API 的真实仓库测量结果如上）。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
