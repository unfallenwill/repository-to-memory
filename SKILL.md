---
name: repository-to-memory
description: 从 Git 仓库提炼可追溯、可增量更新的设计理据记忆：记录哪些约束是团队有意为之、为什么，以及哪些看似合理的改动会破坏它们。记忆以 Markdown 保存在仓库内，并通过 .claude/rules 按路径自动加载，供之后的 Claude Code 会话在评审和修改代码时查阅。仅在用户明确要求为本仓库提炼、刷新或更新设计理据记忆时使用，例如“运行 /repository-to-memory”“从这个仓库提炼设计理据记忆”“刷新设计理据记忆”“给这个仓库建立设计决策记忆”，或英文 “extract design rationale memories from this repo”“refresh the design rationale memories for this repo”“build a design-decision memory for this repo”。用户只是随口提到“记忆”、询问项目背景，或做普通代码评审、代码解释时不要触发。
allowed-tools: Bash("${CLAUDE_SKILL_DIR}/scripts/r2m" *), Read, Grep, Glob, Write
---

# repository-to-memory

把仓库里“说不清为什么、但改错就出事”的设计约束提炼成记忆。工具 `r2m` 负责 Git 增量、校验和落盘；你负责唯一的语义环节：判断记什么、理由是“已记录”还是“推断”。

## 前提

用户明确要求提炼、刷新或更新本仓库的设计理据记忆，或运行了 `/repository-to-memory`。普通代码评审、代码解释或顺口提到“记忆”时不要运行。

## 工具

所有命令都通过包装脚本调用：

```bash
"${CLAUDE_SKILL_DIR}/scripts/r2m" <子命令> [参数]
```

若提示找不到 `r2m`，说明自动安装失败。包装脚本首次运行会从 GitHub Releases 下载与当前平台匹配的 `r2m`，校验 SHA-256 后缓存；之后直接使用缓存，不需要用户安装 Rust 或 cargo。下载失败时把安装器的错误报告给用户并停止，不要让用户安装 Rust 工具链，也不要自行运行 `cargo`、`curl` 或 `wget` 代替工具。开发者可以用 `"${CLAUDE_SKILL_DIR}/scripts/build.sh"` 构建 `bin/r2m`，或用 `R2M_BIN` 指定已有二进制。

## 1. 计算计划

```bash
"${CLAUDE_SKILL_DIR}/scripts/r2m" plan $ARGUMENTS
```

`$ARGUMENTS` 是用户附带的选项，只会是 `--scope <glob>`、`--extra <文件>`，可以原样传给 `plan`。用户用自然语言提出请求、或没有给出这类选项时，就不带任何参数运行 `plan`。`plan` 不接受位置参数：把用户的话本身传进去会以退出码 2 报 `unexpected argument`，白跑一次。

计划默认写到目标仓库的 `.claude/repository-to-memory/work/plan.json`，标准输出是中文摘要。读取计划后按 `status` 分支：

- `no-change`：报告「提炼条目数 0，记忆写入数 0」并结束。不要调用 `apply`。
- `rebuild`：把 `reason` 告诉用户，再按首次运行处理。基线会重置，现有记忆全部进入 `memories.affected`，仍需在 `entries` 中逐条处理，不能只新建。
- `initial` / `incremental`：进入第 2 步。

`plan` 会自动前滚上次中断的提交；`recovered` 不为 null 时，在报告中说明已恢复。`plan` 失败时按错误信息处理；退出码 2 通常表示用法或环境问题（不是 Git 仓库、HEAD 无提交），不要绕过工具继续。

## 2. 打开证据

计划只是入口，不是结论。先看 `warnings`：工作区有未提交改动时，不要把工作区内容当证据，让用户提交后重新 `plan`，或只依据计划中的补丁与已提交内容。然后逐项读实际内容：

- `changes.files[].patch` 与 `artifacts.diff_patch`：改动本身。`patch_truncated` 为 true 时读完整补丁或 HEAD 中的对应文件。
- `changes.commits[]` 与 `artifacts.history`：提交说明和正文，通常是理由的主要出处。
- `memories.affected[]`：相关记忆的 `entry`、`body` 和 `reasons`，先判断原结论是否仍成立。
- `memories.index[]`：全部现行与待复核记忆的摘要，用来找语义关联。
- `uncovered.work_units[]`：尚未找过记忆的范围。

用 Read/Grep/Glob 打开范围内的源码、测试和文档，确认调用顺序、调用方、断言和原文。Grep 或 Glob 不可用时，用 Bash 的 `grep` / `find` 代替，不要反复重试同一个工具。不要只凭补丁或提交标题下结论。

## 3. 提炼

判断或写任何条目前读 `references/extraction.md`。要点：

- 只记录能帮未来维护者识别「看似合理、却会破坏既有约束」的改动；实现事实只作证据，不单独成条。
- 测试证实的是行为，不是理由。理由只有被提交说明、文档、Issue/PR 或会话摘录明确写出时才能标 `recorded` 并附原文 `quote`；从实现推导的动机标 `inferred`，措辞用「可能是因为……」。
- 每条记忆至少一个可定位证据；尽量同时给实现位置和测试，理由有出处时给出处。
- `scope.symbols` 只写源码里真实存在的名字，写之前用 Grep 在范围内文件中确认（Grep 不可用时用 Bash 的 `grep`）；`apply` 会拒绝找不到的符号。`decision` 和 `consequence` 里只写你在证据里实际看到的调用、顺序和断言，不给函数补上材料里没有的语义。
- 把新增或修改的提交说明与文档逐条对照 `memories.index`，找出路径不重叠但语义上被取代的记忆。
- 没有值得记录的变化时，仍要提交空的 `entries`，让基线推进。

`decision` 和 `consequence` 各写一两句话，语言跟随仓库文档和提交说明。收录判断、正反例、变更动作和常见失败见 `references/extraction.md`。

## 4. 写 entries.json 并 apply

把结果写到 `plan.json` 的 `next.entries_file`，格式和字段约束见 `references/entries-schema.md`。只使用契约内的字段，不要添加自定义字段。

```bash
"${CLAUDE_SKILL_DIR}/scripts/r2m" apply --format json
```

提交前可先运行同一命令加 `--dry-run` 自查；它不写文件、不推进基线，存在未完成提交时会拒绝。校验通过后再运行上面的 `apply`。

`apply` 是唯一写入入口，JSON 输出用于第 5 步报告：

- 校验失败时按错误信息修改 `entries.json` 后重试。任何一项校验失败都不会写入文件。
- 提示计划过期（HEAD 或基线已变）时，重新运行第 1 步的 `plan`，不要沿用旧计划。
- 始终不要手改记忆文件、`index.md`、rules 或基线。
- `plan.status` 为 `no-change` 时不要调用 `apply`。

## 5. 报告

结束时用中文报告：

- 提炼条目数：`entries.total`，以及新建 / 修订 / 确认 / 待复核 / 替代 / 停用各项（`created` / `revised` / `confirmed` / `needs_review` / `superseded` / `retired`）；
- 记忆写入数：`writes.memory_files_written + writes.memory_files_deleted`；
- 自动改名：`mechanical_renames`；自动待复核：`auto_needs_review`；未触及记忆数：`untouched_memories`；
- 基线变化：`baseline.from` → `baseline.to`（短 SHA 即可）。

`no-change` 时只报告「提炼条目数 0，记忆写入数 0」。

## 规模

首次运行时若 `uncovered.count` 超过约 150 个文件或 400 KB，不要一次读完。按 `uncovered.work_units` 逐个处理：对每个单元执行 `plan --scope <unit.scope>` → 提炼 → `apply`，直到没有未覆盖文件。分单元只适用于首次全量覆盖；增量运行中 `--scope` 必须包含全部变更文件，否则 `plan` 会报错。

## 参考文件

- `references/extraction.md`：收录标准、事实与推断、证据要求、变更动作选择、常见失败、规模处理、措辞与语言。判断或写任何条目之前读。
- `references/entries-schema.md`：`plan.json` 字段、`entries.json` 的 action 与字段约束、每个 action 的完整示例、`apply` 校验失败的常见改法。写 `entries.json` 和排查校验错误时读。
- `references/memory-format.md`：工具生成的记忆文件、索引和 `.claude/rules` 的格式，以及后续会话如何阅读它们。需要理解现有记忆或向用户解释产物时读；会话对这些文件只读。
