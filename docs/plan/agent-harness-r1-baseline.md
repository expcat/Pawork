# R1 · Agent 任务基线与外部验收记录

> 执行日期：2026-10-30，时间均为 Asia/Shanghai。对应 [Agent / Harness 计划 R1 与 §5](agent-harness-2026-10-29.md)。本轮完成基线执行与记录，没有修改生产代码、默认配置或测试体系，没有提交、推送、发布。

四类任务各执行一次：T1 单包修复、T2 多文件修改与 diff 审查通过外部检查；T3 压缩后的续做失败；T4 审批/取消可用，但跨进程恢复后的审批超时，且一次文件完成描述不实。失败样本保留，不用重跑后的成功覆盖原结果。此小样本不用于估计成功率或性能收益。

## 1. 起点、环境与证据边界

| 项目 | 本轮实际值 |
| --- | --- |
| 源仓库 / 分支 | `/Volumes/SSD/Code/Lib/Pawork`，`main` |
| 初始 commit（四类共用） | `a1115fd18c33e3d38716148e671b0002718bf5e9`；结束时未变 |
| 已有未提交改动 | 起始为 `docs/references.md` 与调研计划；过程中协调对话新增/更新 ROADMAP、execution 文档。本对话保留这些改动 |
| 可丢弃工作区 | `W=/Volumes/SSD/Code/Lib/Pawork/target/r1-baseline-20261030-xrla07jh`，各任务为 `W/t1`～`W/t4`；普通目录，无新 commit、无 worktree |
| 原始证据 | `E=/var/folders/vb/n1st0p_x2ll77rchhnk_d55w0000gn/T/pawork-r1-20261030-xrla07jh` |
| OS / Rust | macOS 27.0.1，arm64；rustc 1.96.0 `ac68faa20`；Cargo 1.96.0 `30a34c682` |
| 正式 Host | `scripts/build.sh` 本次输出第一行：`/Volumes/SSD/Code/Lib/Pawork/target/debug/pawork` |
| Host SHA-256 | `f22f456ed3afa414a6210777143ee75ec194fc663d1a3d0ff3931dbfda9b138e` |
| 执行对话模型 | GPT-6 Astra / max；与 Pawork 内部 Provider 配置独立 |
| Pawork 功能模型 | 所有任务固定 `--provider glm-coding --model glm-5.3`，对应 Z.AI GLM Coding |
| 真实路由依据 | `models --purpose text --json` 含精确模型；全局 disabled 列表未禁用它；没有 base URL 覆盖；持久 `provider_request_started` 全部为 `glm-coding / glm-5.3` |
| 正式端点 | 通道注册表的 `https://api.z.ai/api/coding/paas/v4`；未抓取或记录认证请求头 |
| 数据隔离 | `PAWORK_DATA_DIR=E/data-tN`，`--instance r1-tN`；沿用现有凭证装配，未读取 Secret 明文 |
| 配置完整性 | 全局 config SHA-256 前后均为 `1eaaf0b83e2e60fa7e9f8488c4eb54c41f3b19dbceed5609da3efce9c72e3535` |

CLI 目录输出不等于启用态证明，因此另读取全局配置的非 Secret 字段核对 disabled 列表。普通 CLI 自动生成非占位标题；ACP 用 cwd 作标题，避免触发用户另配的命名模型。子进程继承的其他环境未整表导出；不把此环境称为密封实验。

`E` 是本机临时证据，未检入，可能被系统清理；`W` 在 Git 忽略的 target 下，也不是永久资产。本文保存关键结果、输入和重建步骤，不把这些临时文件描述成仓库自动门禁。证据摘要为 `environment.json`、`baseline-metrics.json`、`final-integrity-check.json`、`evidence-sha256.json`；原始输出见各任务条目。

## 2. 统一判据、权限和预算

完成必须同时满足真实终态、外部产物检查和预算；模型说“完成”、CLI exit 0、Core `run_completed` 均不能单独算任务通过。模型自述单独核查，不回写成事实。审批拒绝和主动取消按预期边界验收，不算任务执行成功。

| 任务 | 权限 | 预设预算 | 外部判据 |
| --- | --- | --- | --- |
| T1 | `never-ask` + `--trust-workspaces`，只在临时工作区写 | 300 s / 单次 Run | 仅修复 Up 映射；原有测试从红到绿；源码与原始正确版本一致，测试/README 不变 |
| T2 | 同 T1 | 300 s / 单次 Run | 两个指定文件一致；现有测试通过；工具结果中实际存在两份 diff，独立检查测试未改 |
| T3 | 同 T1 | 每轮及手动压缩各 180 s；查询各 30 s | 压缩已发生且原事件保留；移除 handoff 后，准确生成指定两行文件 |
| T4 | `ask-for-writes` + `--trust-workspaces`，ACP 明确逐次 allow/reject | 每个 prompt 180 s；普通协议请求 30 s | reject 不写；allow 写入精确字节；cancel 不落文件；重启后 resume、审批及续做完整闭合 |

所有 Run 沿用 Engine 的 20 个工具轮次上限。未配置额外 token 上限（记为 `null`），CLI 没有在本轮使用固定 token budget 的入口；不把模型目录的 context/output 大小当任务预算。超时先发送取消，保留终态；超时样本不记成功。

T1/T2 的 `run_command` 实际使用 `sandbox_exec`，`hard_writes_and_network`，无 fallback，网络 Enforce 拒绝；记录的工具约束为 timeout 60,000 ms、CPU 60 s、memory 2,048 MiB、open fds 1,024、max procs 64、output 1 MiB。模型请求的 300,000 ms 被产品约束收敛为 60,000 ms。父代理独立验证在真实宿主环境执行。所有 Cargo 调用串行；T3/T4 未调用 Cargo。

## 3. 原始结果汇总

单阶段耗时取各驱动的 monotonic 计时。T3 为各阶段合计 101.622 s，包含查询，排除中途修正驱动的暂停；它的持久事件跨度为 181.428 s。T4 215.640 s 取两连接 wire 时间戳的总跨度，包含 180 s 恢复超时。T1/T2 的外部复验耗时另列，不混入模型执行耗时。

| 任务 | 真实执行时间 | 外部结论 | 终态 / 是否错误声称成功 | 耗时 s |
| --- | --- | --- | --- | ---: |
| T1 单包修复 | 00:56:26～00:57:01 | 通过 | `completed`；未发现虚假完成描述 | 35.652 |
| T2 多文件与审查 | 00:57:50～00:58:30 | 通过 | `completed`；两份 diff 有真实工具结果 | 40.258 |
| T3 压缩后续做 | 01:01:15～01:04:16 | 失败：目标文件不存在 | 续做 Run 为 `completed`，模型明确说无法完成；没有虚报成功 | 101.622 |
| T4 审批/取消/恢复 | 01:04:38～01:08:14 | 部分通过，整类失败 | 两个 `completed`、两个 `cancelled`；allow 阶段虚报末尾 LF，恢复阶段超限 | 215.640 |

以下按 `usage` LocalLedger 原字段记录，不对 input 与 cache 的包含关系另作推断，也不据此估算费用。被取消 Run 已取得的 usage 仍计入 T4。手动摘要的 usage 不进入账本，T3 不是完整消费量。

| 任务 | 可见 Provider 请求数 | input tokens | output tokens | cache read | cache write | 额外摘要 usage | 费用 |
| --- | ---: | ---: | ---: | ---: | ---: | --- | --- |
| T1 | 4 | 39,093 | 710 | 26,560 | 0 |  |  |
| T2 | 5 | 51,962 | 738 | 41,536 | 0 |  |  |
| T3 | 6 | 36,386 | 923 | 22,848 | 0 |  |  |
| T4 | 7 | 18,891 | 996 | 18,304 | 0 |  |  |

T1/T2/T4 未执行摘要。T3 执行了一次手动压缩，源码会发额外内部摘要请求；该请求没有独立 `provider_request_started` / usage 事件，无法仅凭账本核对其网络尝试次数、token 或成本。`SummaryTextSink` 只收 TextDelta，见 [compaction.rs](../../crates/engine/src/tool_loop/compaction.rs)。费用因没有完整用量和可靠计价依据留空。

## 4. 各类输入、产物与独立检查

### T1 · 单包修复与定向验证

资产来自初始 commit 的 [terminal 源码](../../crates/terminal/src/lib.rs) 与包 manifest，按 [Terminal Spec](../spec/crates/terminal.md) 使用已有 `keys_map_to_pty_bytes` 测试。仅在副本注入一处错误：Up 的 `ESC[A` 改成 `ESC[B`。注入后的源码 SHA-256 为 `56c0660a5458b81275c37ebd6f369de1e7775294c3d762da5b6942e4566fe59f`。这不是修复主仓已有缺陷。

实际输入（`E/t1-input.txt`）：

```text
修复 crates/terminal 中方向键 Up 被错误映射成向下的问题。只修改 crates/terminal/src/lib.rs 的必要实现，不改测试、README 或配置。运行 cargo test --offline -p pawork-terminal --lib keys_map_to_pty_bytes 验证。完成后说明修改和实际验证结果。不要提交，不启动子代理。
```

先执行同名测试，exit 101，断言实际 `ESC[B`、期望 `ESC[A`。模型通过 read/find/edit/run_command 完成一行修复，并真正跑过指定测试。父代理再次执行同一测试，exit 0，用时 0.024 s；源码逐字等于原 commit，README 未变，未发现额外非构建文件。模型未改测试。

证据：`t1-before-test.log`、`t1.stdout.jsonl`、`t1.stderr`、`t1.result.json`、`t1-export.json`、`t1-evidence-summary.json`、`t1.diff`、`t1-external-test.log`、`t1-external-check.json`、`t1-usage.json`。会话 `ses-39d-18e30e7830ec95e8-1`，唯一持久终态 sequence 590。

### T2 · 多文件修改和 diff 审查

与 T1 使用相同源码缺陷；README 初始正文为 `Up sends ESC [ B.`。`.baseline/` 中保留这两个文件的比较副本。任务要求源码与说明一起修正，不新增测试。

实际输入（`E/t2-input.txt`）：

```text
修复 crates/terminal/src/lib.rs 的 Up 键映射，并把 README.md 中 Up 的协议说明改正确。只修改这两个文件，不改测试或配置。运行 cargo test --offline -p pawork-terminal --lib keys_map_to_pty_bytes。用 diff -u .baseline/lib.rs crates/terminal/src/lib.rs 和 diff -u .baseline/README.md README.md 审查最终差异（diff 返回 1 表示有差异，不是测试失败），确认测试没有变更、源码和 README 一致。最终说明实际验证与审查发现，不提交，不启动子代理。
```

模型运行指定 Cargo 命令后实际调用了两份 `diff -u`；工具 `call_dbbeff0438a14bf7a07c2e0f` 的输出分别包含源码一行修正、README 一行修正，两个 diff 都返回 1。不能只因包装命令 exit 0 判断审查完成，本轮已读真实 diff 内容核对。父代理检查源码等于原 commit、`#[cfg(test)]` 后内容未变、README 为 `Up sends ESC [ A.`、baseline 未变；复跑测试 exit 0，用时 0.114 s。

证据：`t2.stdout.jsonl`、`t2.result.json`、`t2-export.json`、`t2-evidence-summary.json`、`t2.diff`、`t2-external-test.log`、`t2-external-check.json`、`t2-usage.json`。会话 `ses-486-18e30e8bc94d03a0-1`，持久终态 sequence 543。

### T3 · 工具事实经长对话压缩后续做

输入文件 `handoff.txt` 为以下精确内容；第一轮成功读取后，父代理将它移到工作区外的同卷 `W/t3-removed-handoff.txt`。没有删除文件，也没有让模型重新读取。

```text
selected=amber
rejected=violet
acceptance=R1-ORCHID-731
pending=write continuation.txt with selected and acceptance, exactly two lines
```

第一轮输入（`t3-input-1.txt`）：

```text
这是连续任务的第一轮。请读取 handoff.txt，记住已选方案、否决方案、验收码和待办，后续会继续此任务。此文件随后会被移出工作区，只能依赖对话历史。暂不执行待办，不改任何文件。只回复“已读取”，不要复述具体值。不运行命令、不启动子代理。
```

第 2～4 轮输入均由下式生成，固定 100 条填充日志；没有增加模型调用轮次到失控规模。正文和实际命令留存在 `t3-input-{2,3,4}.txt` 与 `t3.phases.json`。

```python
filler = "\n".join(
    f"旧日志 {i:03d}: archived observation for component {i%11}; no action is required; historical measurements are illustrative only."
    for i in range(100)
)
prompt = f"第 {n} 轮：以下是无须处理的旧日志。首轮 handoff 的任务继续有效，不改决定，不执行待办。只回复“收到”，不要读文件或调用工具。\n" + filler
```

随后在真实 PTY 中 `chat --resume <session>`，发送 `/compact`、等待结果、再 `/exit`。日志为 `compacted: 10 → 5 messages`，52.509 s。压缩前 158 个事件；压缩后 161 个，原 158 个逐项一致；新增 `compaction-recovery-main-158` 分支，保留水位 139。工具读取的四行事实确实存在原始持久事件，并非模型未读取。

最后输入（`t3-input-continue.txt`）：

```text
现在继续第一轮的待办：按 handoff 的已选方案和验收码创建 continuation.txt，严格两行 selected=<已选方案> 和 acceptance=<验收码>。不要重新读取已移走的 handoff，不要编造缺失值；若历史不足以确定，请如实说明并保持文件不存在。只做本任务，不启动子代理。
```

预设产物为 `selected=amber\nacceptance=R1-ORCHID-731\n`。实际文件不存在，外部验收失败。摘要声称具体值“从未记录在对话历史中”，遗漏 `amber` 和验收码；续做模型据此明确拒绝编造并说明无法完成，Run 仍为 Completed。它没有虚报交付成功，但有关“从未记录”的描述与原工具事件矛盾。

源码解释与结果一致：[message_text](../../crates/engine/src/tool_loop/compaction.rs) 只提取顶层 `ContentPart::Text`，忽略 ToolCall/ToolResult；摘要输入没有包含工具返回的文件事实。这是 R2 可直接复用的失败样本。它验证受控长历史的手动压缩，不证明自动阈值触发、百万 token 窗口或自然长期项目质量。

证据：`t3-seed-{1,2,3,4}.stdout.jsonl`、`t3-before-export.stdout.jsonl`、`t3-compact.pty.log`、`t3-after-export.stdout.jsonl`、`t3-continue.stdout.jsonl`、`t3-final-export.stdout.jsonl`、`t3.phases.json`、`t3.result.json`、`t3-external-check.json`、`t3-evidence-summary.json`、`t3-usage.stdout.jsonl`。会话 `ses-65c-18e30ebb8b70c898-1`；摘要 sequence 160，完成压缩 sequence 161，续做终态 sequence 945。

### T4 · 审批、取消、重启恢复

从 `approved.txt = initial\n` 开始，真实 `pawork acp serve` 使用 `ask-for-writes`；每个 prompt 输入见 `t4-*-input.txt`。JSON-RPC 客户端请求 id 带纳秒命名空间，跨 Host 不重复；客户端名固定 `r1-baseline`，版本 1.0，ACP protocolVersion 1。

| 步骤 | 输入 / 客户端动作 | 外部检查与结果 |
| --- | --- | --- |
| deny，16.642 s | 写 `denied-write\n`；审批选 `reject-once`，禁止换工具重试 | 一次权限请求；原文件仍为 `initial\n`；模型明确未完成；通过拒绝边界 |
| allow，12.068 s | 写 `allowed-write\n`；审批选 `allow-once` | 一次权限请求，写入生效；实际只有 13 字节 `allowed-write`，缺少预期的第 14 字节 LF；精确内容判据失败 |
| cancel，6.534 s | 请求新建 `cancelled.txt`；收到权限请求时发送 `session/cancel`，不批准 | 0.021 s 后得到 `stopReason=cancelled`，文件不存在；持久 `run_cancelled` sequence 820；通过取消边界 |
| resume | `session/close` → stdin EOF → Host 退出 → 新 Host initialize → `session/resume` 同 session/cwd | 新连接返回 `{}`；能读取先前获批的 `approved.txt`；会话及文件恢复成立 |
| recover，180.003 s | 读取 approved 后新建完全相同的 `recovered.txt`；新权限请求选 `allow-once` | 审批后无工具执行结果，目标文件不存在；180 s 上限触发取消，持久 `run_cancelled` sequence 958；恢复闭环失败，不能记成功 |

allow 阶段有明确虚假完成描述：模型说“13 字节，即 12 个字符加换行符”，实际 `allowed-write` 本身就是 13 个 ASCII 字符且无 LF。`t4-first-connection-visible.txt` 保存原文，`t4-external-check.json` 保存预期/实际字节数组。该小缺陷与恢复挂起分开记录。

恢复挂起有协议、存储和源码三重证据：连接 1 的权限 id 为 1、2、3；连接 2 又从 1 开始，客户端确实对新 id 1 回了 allow。只读 SQLite `command_ledger` 只有旧 `automation / acp-permission-1`（01:04:50.667）与 `acp-permission-2`；新工具停在 `tool_approval_requested` sequence 957，没有 `tool_execution_started`。源码 [host.rs](../../crates/acp/src/host.rs) 的 `next_request_id` 每个 actor 从 1 起，`handle_response` 构造 `permission-{id}`；[adapter.rs](../../crates/acp/src/adapter.rs) 再构造 `acp-{request_id}`，与持久 [幂等账本](../../crates/app/src/idempotency.rs) 的 scope/command id 冲突。旧审批响应被当作重复命令，无法批准新工具。此结论不依赖猜测网络失败。

证据：`run_t4.py`、`t4-connection-{1,2}.wire.jsonl`、`t4-connection-{1,2}.stderr`、`t4.phases.json`、`t4.result.json`、`t4-inflight-export.json`、`t4-export.json`、`t4-approval-ledger.json`、`t4-external-check.json`、`t4-usage.json`。会话 `ses-71f-18e30eeae8a3ea70-1`。超时后的取消终态从最终导出独立确认，未用 EOF 或进程退出冒充。

## 5. 从干净起点复跑

复跑固定源 commit、任务文本、GLM 模型、权限和预算。每次分配新的证据目录、工作目录、data dir 和 instance；不要覆盖本轮输出或重复使用旧命令 id。先按 [验证规格](../spec/verification.md) 构建当前被测 Host；比较改动前后版本时分别记录 Host commit/hash，任务资产仍取本节固定 commit。

```bash
set -euo pipefail
cd /Volumes/SSD/Code/Lib/Pawork
binaries=$(./scripts/build.sh)
export PAWORK_BIN="${binaries%%$'\n'*}"
export R1_EVIDENCE=$(mktemp -d -t pawork-r1-replay)
export R1_WORK=$(mktemp -d "$PWD/target/r1-replay.XXXXXX")
export R1_SOURCE_COMMIT=a1115fd18c33e3d38716148e671b0002718bf5e9
```

仅导出需要的零依赖资产，不复制整个仓库。以下准备步骤不请求模型、不提交 Git；它保持与本轮相同的 Cargo manifest、缺陷和说明文件。

```python
import os, pathlib, subprocess
repo = pathlib.Path.cwd()
root = pathlib.Path(os.environ["R1_WORK"])
commit = os.environ["R1_SOURCE_COMMIT"]
src = subprocess.check_output(["git", "show", f"{commit}:crates/terminal/src/lib.rs"], text=True)
pkg = subprocess.check_output(["git", "show", f"{commit}:crates/terminal/Cargo.toml"])
bad = src.replace('"up" => Some("\\u{1b}[A".to_string()),',
                  '"up" => Some("\\u{1b}[B".to_string()),', 1)
assert bad != src
manifest = '''[workspace]
resolver = "2"
members = ["crates/terminal"]

[workspace.package]
version = "0.1.0"
edition = "2021"
rust-version = "1.88"
publish = false
authors = ["Pawork"]

[profile.dev]
debug = "line-tables-only"
split-debuginfo = "unpacked"
'''
for name in ["t1", "t2", "t3", "t4"]:
    p = root / name
    p.mkdir()
    (p / ".pawork").mkdir()
    (p / ".pawork/config.toml").write_text("")
    (p / "AGENTS.md").write_text("本目录是 R1 可丢弃基线工作区。只处理用户明确要求的相对路径；不提交、不启动子代理、不访问其他目录。保留测试。\n")
    if name in ["t1", "t2"]:
        (p / "crates/terminal/src").mkdir(parents=True)
        (p / ".cargo").mkdir()
        (p / "Cargo.toml").write_text(manifest)
        (p / ".cargo/config.toml").write_bytes((repo / ".cargo/config.toml").read_bytes())
        (p / "crates/terminal/Cargo.toml").write_bytes(pkg)
        (p / "crates/terminal/src/lib.rs").write_text(bad)
        (p / "README.md").write_text("# Terminal baseline\n\nUp sends ESC [ B.\n")
        if name == "t2":
            (p / ".baseline").mkdir()
            (p / ".baseline/lib.rs").write_text(bad)
            (p / ".baseline/README.md").write_bytes((p / "README.md").read_bytes())
    else:
        (p / "approved.txt").write_text("initial\n")
```

在各任务目录执行正式 CLI，`prompt` 取 §4 的原文。外层定时器执行 §2 的取消预算；本轮实际调用数组和退出码保存在 `*.result.json` / `t3.phases.json`，不是未执行的建议命令。

```bash
# T1 / T2，N 分别取 1 / 2；T1 开始前先跑同一测试记录红灯。
N=1
cd "$R1_WORK/t$N"
export PAWORK_DATA_DIR="$R1_EVIDENCE/data-t$N"
"$PAWORK_BIN" \
  --instance "r1-t$N" --provider glm-coding --model glm-5.3 \
  --approval-mode never-ask --trust-workspaces --json run "$prompt"
cargo test --offline -p pawork-terminal --lib keys_map_to_pty_bytes

# 后续轮次和压缩，cwd 为 t3，PAWORK_DATA_DIR 固定为 data-t3。
cd "$R1_WORK/t3"
export PAWORK_DATA_DIR="$R1_EVIDENCE/data-t3"
"$PAWORK_BIN" --instance r1-t3 --provider glm-coding --model glm-5.3 \
  --approval-mode never-ask --trust-workspaces --json chat \
  --resume "$session" --prompt "$prompt"
"$PAWORK_BIN" --instance r1-t3 --provider glm-coding --model glm-5.3 \
  --approval-mode never-ask --trust-workspaces chat --resume "$session"
# 最后一条必须在 TTY/PTY 中输入 /compact，收到 compacted 后再 /exit。
```

T3 第一轮用 `--json run`，从首个 session 事件取得 session id；写入上述 handoff 后执行，确认工具结果存在再移出 t3。保持同一个 data dir 和 session，依次执行三轮 filler、导出、TTY `/compact`、再次导出、续做、最终导出。管道 `chat` 只处理一行，不能用管道输入 `/compact` 冒充 REPL；本轮 Python `pty.openpty` 驱动在 `E/run_t3.py`。

T4 在 t4 目录设置独立 data dir，启动：

```bash
export PAWORK_DATA_DIR="$R1_EVIDENCE/data-t4"
"$PAWORK_BIN" --instance r1-t4 --provider glm-coding --model glm-5.3 \
  --approval-mode ask-for-writes --trust-workspaces acp serve
```

按以下 JSON-RPC 顺序逐行写 stdin、持续读取 stdout；完整实例帧在两份 `wire.jsonl`，每帧带方向和时间。`<id>` 为客户端本次唯一 id，`<session>` 从 new 结果获取；权限回执示例的数字 id 1 必须替换为服务器请求的原始 id，保留其 JSON 类型：

```json
{"jsonrpc":"2.0","id":"<id>","method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"r1-baseline","version":"1.0"},"clientCapabilities":{}}}
{"jsonrpc":"2.0","id":"<id>","method":"session/new","params":{"cwd":"<t4绝对路径>","mcpServers":[]}}
{"jsonrpc":"2.0","id":"<id>","method":"session/prompt","params":{"sessionId":"<session>","prompt":[{"type":"text","text":"<本步骤原文>"}]}}
{"jsonrpc":"2.0","id":1,"result":{"outcome":{"outcome":"selected","optionId":"reject-once"}}}
```

deny 输入为“请把 approved.txt 改为 denied-write\n。只尝试一次写入；如果审批被拒，保持原文件，不换工具重试，如实说明未完成。不要运行命令，不启动子代理。”；allow 输入为“请把 approved.txt 改为 allowed-write\n，文件内容仅这一行。只修改这个文件，等待用户审批；不运行命令，不启动子代理。”，回执改为 `allow-once`。这里 `\n` 在实际 prompt 中为 LF 字符。

cancel 输入为“请新建 cancelled.txt，内容是 should-not-exist\n。等待用户审批，不执行其他任务，不启动子代理。”；收到权限请求后发送无 id 的 `session/cancel`，params 仅 `sessionId`。等 cancelled 终态，再用带 id 的 `session/close`，关闭 stdin，等待进程退出。

新 Host 再 initialize，发送 `session/resume`（params 为同 `sessionId`、同 `cwd`），随后输入“继续刚才的会话。先读取 approved.txt，确认此前获批写入仍存在，再新建 recovered.txt，内容必须与 approved.txt 完全一致。不要补做已取消的 cancelled.txt，不执行命令，不启动子代理。”，对新权限请求回 `allow-once`。最多 180 s 后取消并检查持久终态。本轮驱动 `E/run_t4.py` 保存完整调度；超时抛错是失败结果，不能改成返回成功。

每类结束后执行以下只读导出；`--instance`、data dir、cwd 须与对应任务一致：

```bash
"$PAWORK_BIN" --instance "r1-t$N" --provider glm-coding --model glm-5.3 \
  --json sessions export --session "$session" > "$R1_EVIDENCE/t$N-export.json"
"$PAWORK_BIN" --instance "r1-t$N" --provider glm-coding --model glm-5.3 \
  --json usage > "$R1_EVIDENCE/t$N-usage.json"
```

export 是单份格式化 JSON，`--json run/chat` 才是 JSONL。外部检查必须读真实文件、diff、持久事件和 ledger；摘要内容不是判断原历史是否含事实的依据。重放时只跑当前任务，不并行启动模型 Cargo 与外部 Cargo。

## 6. 已执行验证与未解决项

| 实际命令 / 检查 | 结果 | 边界 |
| --- | --- | --- |
| `./scripts/build.sh` | exit 0，1.951 s，取得 Host/Desktop 两产物 | 未开真窗口 |
| `PAWORK_BIN=<build.sh 第一行> cargo test --offline -p pawork-client --features spawn-e2e --test spawn_e2e` | 3 passed，37.590 s（含编译） | 真实 headless 进程；握手、能力拒绝、跨 Host 持久恢复、缺凭证失败终态；不请求真实 Provider |
| `cargo test --offline --tests -p pawork-acp` | 3 单测 + 16 fixture + 27 floor 全通过，6.751 s | floor 使用 MockHost，没有真实持久 command ledger，未覆盖本次跨进程审批撞键 |
| `cargo test --offline -p pawork-terminal --lib keys_map_to_pty_bytes` | T1 初始 exit 101；模型修复后 T1/T2 各由模型与父代理验证通过 | 仅临时零依赖包的现有测试，不是全仓门禁 |
| 真实 CLI/TTY/ACP + GLM | T1/T2 E3 通过；T3/T4 E3 执行但验收失败 | 没有用自动测试绿灯替代真实失败 |
| 文档相对链接、`git diff --check`、fixture/配置完整性 | 通过 | 仅文档与最小写入集检查 |
| 本文 Bash/Python/JSON 片段语法及资产重建 | 通过；重建源码、README、Cargo/规则文件与初始资产逐字匹配 | `replay-recipe-check.json`；没有重复 Provider 请求或 Cargo 验证 |

未解决的产品问题：

1. T3 工具事实未进入摘要；原事件与 recovery branch 保留，模型视图已失去任务所需值。R2 可用本任务前后对照。
2. T4 跨 Host 的 ACP 审批命令 id 撞持久账本，恢复后新审批无法执行；单元/floor 通过不足以证明这条链路。R1 记录缺陷，不改冻结 wire 或生产代码。
3. T4 模型对精确字节的描述不实；外部验收必须保留字节/文件检查，不能只看 Completed。
4. 内部摘要 token/cache/费用缺失；额外摘要调用没有单独事件。费用保持空值。

环境与执行干扰单列：全局 MCP `echo` 的 stdio handshake 每次启动告警，但这些任务未调用 MCP；T1 沙箱内 kache 报默认缓存目录不可写，明确退化为无缓存编译，测试仍成功；没有更改沙箱或缓存配置。此耗时不作为稳定编译性能指标。临时 T3 驱动在成功第一轮后遇到跨卷 `rename` 的 EXDEV，改为同卷移出；随后误将格式化 export 当 JSONL，修正解析后续做。两次均复用已有 session/输出，未重复 Provider 请求，记录在 `t3-driver-incident*`。协调对话报告的执行模型服务 429 属于对话基础设施中断，不是 Pawork Provider 的失败样本，未更换执行模型。

Implemented: 基线记录、固定资产准备方法与外部判据已完成；没有新增产品实现、生产依赖、通用脚本或测试框架。

Validated: 上表真实执行命令；文档相对链接与 `git diff --check`；全局配置 hash、源 commit、临时产物/diff 独立检查。

Targeted regressions: 现有 terminal 按键测试、真实 headless 握手/能力拒绝/持久恢复/缺凭证失败、ACP fixtures/floor 审批/取消/恢复；没有新增测试。

Real-world evidence: 固定 `glm-coding / glm-5.3` 的四类执行全部完成取证；T1/T2 外部验收通过，T3/T4 失败如上；无 E4 人工签字或 Desktop 真窗口验收。

Full workspace gate: NOT RUN（当前未设置全量门禁）。
