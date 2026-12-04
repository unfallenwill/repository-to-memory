# repository-to-memory V1 设计契约

> 本文是实现契约。Rust 工具、验收样例、技能文档三部分都以此为准；需求来源是
> `docs/repository-to-memory-v1-任务书.md`。实现时若发现本文自相矛盾或无法满足，
> 先报告再改，不要默默偏离。

## 0. 架构分工

| 负责方 | 负责什么 |
|---|---|
| Rust 工具 `r2m` | 一切确定性的事：读 Git（git2）、算增量、判定"无变更"、校验引用、渲染 Markdown 与 rules、原子落盘与中断恢复 |
| Claude Code 会话 | 唯一的语义环节：读 `plan.json` 给出的证据，判断哪些值得记、理由是"已记录"还是"推断"，写出 `entries.json` |
| `r2m apply` | 唯一写入记忆的入口 |

工具不调用任何模型；会话不直接编辑记忆文件、索引、rules 或基线。

## 1. 目录布局

### 1.1 本仓库（仓库根目录就是技能目录）

```text
repository-to-memory/
├── SKILL.md                     # 技能入口
├── README.md                    # 安装与使用说明
├── Cargo.toml  Cargo.lock       # crate r2m
├── src/  tests/                 # Rust 源码与测试
├── scripts/
│   ├── build.sh                 # 开发者：cargo build --release → bin/r2m
│   ├── install.sh               # 下载匹配平台的 Release 到用户缓存
│   ├── test-distribution.sh     # 本地模拟 Releases，验证下载、校验与缓存
│   └── r2m                      # 包装脚本：R2M_BIN → bin/r2m → 缓存（自动下载）
├── .github/workflows/           # ci.yml、release.yml
├── bin/r2m                      # 开发构建产物（.gitignore）
├── references/                  # 技能按需加载的参考文档
│   ├── extraction.md            # 提炼标准：收录判断、事实与推断、证据要求
│   ├── entries-schema.md        # plan.json / entries.json 字段说明
│   └── memory-format.md         # 记忆文件、索引、rules 的格式（会话只读）
├── docs/
│   ├── repository-to-memory-v1-任务书.md
│   ├── repository-to-memory-v1-分发任务书.md
│   ├── RELEASE.md               # 发布步骤
│   └── DESIGN.md                # 本文
├── examples/
│   ├── sample-repo/             # 可复现的 Git 验收样例（生成脚本）
│   └── acceptance/              # 验收脚本与 fixture
└── evals/evals.json
```

安装方式：把整个目录复制或克隆到 `~/.claude/skills/repository-to-memory`
（个人）或 `<项目>/.claude/skills/repository-to-memory`（项目）即可。首次运行
`scripts/r2m` 会从 GitHub Releases 下载匹配平台的预编译二进制到用户缓存，不需要
Rust 工具链。技能目录必须自包含，Rust 源码留在其中供开发使用。

### 1.2 目标仓库（工具写入的全部内容）

```text
.claude/
├── rules/
│   ├── repository-to-memory.md          # 常驻查阅入口（无 paths）
│   └── r2m-0001.md                      # 每条现行/待复核记忆一个，文件名即记忆 ID，带 paths
└── repository-to-memory/
    ├── baseline.json                    # 上次成功基线
    ├── memory/
    │   ├── index.md
    │   └── <id>-<slug>.md               # 每条记忆一个文件
    ├── inputs/                          # 用户提供的补充材料（Issue/PR/会话摘录）
    └── work/                            # 运行中间产物（自带 .gitignore，内容为 `*`）
        ├── plan.json  entries.json  diff.patch  history.jsonl
        ├── staging/                     # 待提交文件
        └── commit.json                  # 提交日志；存在即表示已过提交点
```

路径常量（不要散落硬编码）：

| 常量 | 值 |
|---|---|
| `STATE_DIR` | `.claude/repository-to-memory` |
| `MEMORY_DIR` | `.claude/repository-to-memory/memory` |
| `INPUTS_DIR` | `.claude/repository-to-memory/inputs` |
| `WORK_DIR` | `.claude/repository-to-memory/work` |
| `RULES_DIR` | `.claude/rules` |
| `ENTRY_RULE` | `.claude/rules/repository-to-memory.md` |
| `RULE_GLOB` | `r2m-*.md`（工具自有的规则文件；规则文件名就是记忆 ID） |

**受管路径**（不作为证据，也不算作变更）：`STATE_DIR/**`、
`.claude/rules/r2m-*.md`、`.claude/rules/repository-to-memory.md`、
`.claude/skills/repository-to-memory/**`。改名若跨越受管/非受管边界，按一增一删处理。

## 2. 数据格式

### 2.1 记忆文件 `<id>-<slug>.md`

YAML frontmatter 是唯一事实来源，正文由工具按固定模板渲染（会话不写正文）。
`slug` 为空时文件名就是 `<id>.md`。ID 形如 `r2m-0003`，由工具按 `baseline.next_id`
顺序分配，会话不指定 ID。

```yaml
---
id: r2m-0001
slug: notify-after-commit
title: 通知必须在结果提交之后发送
status: active                 # active | needs_review | superseded | retired
scope:
  paths: ["src/pipeline.py", "src/notify.py"]
  symbols: ["Pipeline.run", "Notifier.send"]
decision: 结果提交（store.commit）完成后才发送通知，顺序不可调换。
rationale:
  kind: recorded               # recorded | inferred
  text: 消费者收到通知后会立刻按 job_id 读取结果；通知先于提交时读不到结果。
  quote: 通知若先于 commit 发出，消费者会读不到结果（get 返回 None）
  basis: ["commit"]            # 承载该理由的材料类型：commit/doc/issue/pr/session
  quote_evidence: [0]          # 引文实际出现在哪些证据项中（evidence 下标，按证据顺序）
consequence: 把通知移到提交之前，消费者可能读不到结果，把上游任务误判为失败并重跑。
evidence:
  - kind: commit
    ref: 3f2a1c9d4e5f60718293a4b5c6d7e8f901234567
    note: "fix(pipeline): 通知改到结果提交之后发送"
  - kind: test
    path: tests/test_pipeline.py
    symbol: test_notify_after_commit
    note: 断言通知发生时结果已在存储中
  - kind: file
    path: src/pipeline.py
    lines: "12-18"
    note: run() 中 commit 与 notify 的顺序
supersedes: []
superseded_by: null
review_note: null
baseline: 9f3c2a1b8d7e6f504132231405f6e7d8c9a0b1c2
---
```

正文模板（工具渲染，顺序固定）：

```markdown
# {title}

> 由 repository-to-memory 生成，请勿手改。修订请运行 `/repository-to-memory`。

- 状态：现行 | 待复核 | 已替代 | 已停用
- 理由依据：已记录（提交 3f2a1c9） | 推断（仅由实现推导）
- 基线：9f3c2a1

## 适用范围

`src/pipeline.py`、`src/notify.py`；`Pipeline.run`、`Notifier.send`

## 设计决策

{decision}

## 理由（已记录）        ← kind=inferred 时标题为「理由（推断）」，且不出现引文块

{rationale.text}

> 原文依据：「{quote}」（{定位：提交 3f2a1c9 / 文档 docs/adr/… / inputs/issue-12.md}）

## 误改后果

{consequence}

## 证据

| 类型 | 位置 | 说明 |
| --- | --- | --- |
| 提交 | `3f2a1c9` fix(pipeline): 通知改到结果提交之后发送 | … |
| 测试 | `tests/test_pipeline.py::test_notify_after_commit` | … |
| 实现 | `src/pipeline.py:12-18` | … |
| 文档 | `docs/adr/0001-notify-after-commit.md` | … |
| Issue | https://…/issues/12（`inputs/issue-12.md`） | … |

## 补充说明

{details}                  ← 仅在提供 details 时出现
```

`rationale.quote_evidence` 是 `evidence` 数组的下标列表，表示引文实际出现在哪些证据
材料中（提交说明、HEAD 文档、补充材料）。`apply` 在校验 `recorded` 理由时按证据顺序
计算并写入；正文的原文依据括注、rules 的「理由」行与 `rationale_label` 只归属这些
证据项，多个出处用 `；` 分隔。旧记忆文件缺少该字段时回退到第一条 basis 匹配的证据。
`basis` 只列出材料类型，不保证每个类型的那份材料都包含引文，因此不能用于归属。

`status` 的含义：

| 状态 | 含义 | 是否进入现行建议（索引现行区 + rules） |
|---|---|---|
| `active` | 现行 | 是 |
| `needs_review` | 依据变化或消失，尚未复核 | 是，但带待复核标记 |
| `superseded` | 已被另一条记忆替代，`superseded_by` 指向替代者 | 否 |
| `retired` | 依据消失且无替代 | 否 |

### 2.2 索引 `memory/index.md`

工具生成，结构固定：标题与说明、一行概览（基线、现行/待复核/已替代/已停用的条数）、
"现行记忆"表（ID 链接、适用范围、设计决策、理由依据、状态）、"待复核"表（加待复核原因）、
"已替代 / 已停用"表（原决策、替代者）。被替代的条目不出现在现行区。

### 2.3 rules

`ENTRY_RULE`（无 `paths`，每次会话加载，内容固定，不含仓库特定数据）：

```markdown
# 设计理据记忆

本仓库的设计决策记忆保存在 `.claude/repository-to-memory/memory/`（索引：`index.md`）。
每条记忆记录一项"看似合理、却会破坏既有约束"的改动、它的后果和证据。

- 评审或修改代码时，本目录下的 `r2m-*.md` 会按文件路径自动加载，先读到的规则给出该范围的现行决策。
- 标为"推断"的理由不是已记录的事实；标为"待复核"的条目在引用前先核实。
- 记忆由 `/repository-to-memory` 维护，请勿手改。
```

`r2m-0001.md`（文件名就是记忆 ID；`paths` 为该记忆的 `scope.paths`，逐条写成 YAML 列表）：

```markdown
---
paths:
  - "src/pipeline.py"
  - "src/notify.py"
---
# 设计理据记忆 r2m-0001：通知必须在结果提交之后发送

- 决策：结果提交（store.commit）完成后才发送通知，顺序不可调换。
- 误改后果：把通知移到提交之前，消费者可能读不到结果，把上游任务误判为失败并重跑。
- 理由：已记录（提交 `3f2a1c9`）
- 证据：提交 `3f2a1c9`；测试 `tests/test_pipeline.py::test_notify_after_commit`；实现 `src/pipeline.py:12-18`
- 详情：`.claude/repository-to-memory/memory/r2m-0001-notify-after-commit.md`
```

`needs_review` 的规则追加一行 `- ⚠ 待复核：{review_note}`。`superseded` 与 `retired`
不生成规则文件，已有的要删除。理由为推断时，"理由"一行写 `推断`。"理由"一行与正文一致，
只写引文实际来源的材料（§2.1 的 `quote_evidence`），多个出处用 `；` 分隔。

### 2.4 `baseline.json`

```json
{
  "schema": 1,
  "head": "9f3c2a1b8d7e6f504132231405f6e7d8c9a0b1c2",
  "covered": ["**"],
  "extra_inputs": { "inputs/issue-12.md": "sha256:…" },
  "next_id": 4
}
```

- `head`：上次成功处理到的提交。
- `covered`：已被"找过记忆"的文件范围（glob）。全量运行后为 `["**"]`。
- `extra_inputs`：补充材料路径 → 内容 sha256。`inputs/` 下的文件用相对 `STATE_DIR` 的路径，
  `--extra` 传入的文件用规范化后的绝对路径（不随 plan/apply 的当前目录变化）。
- `next_id`：下一个 ID 序号。基线丢失重建时，取现有记忆文件的最大序号 + 1。

记忆与基线的绑定关系不在这里：每条记忆自己的 frontmatter 里有 `baseline`（上次写入或复核时的基线）。

### 2.5 `plan.json`

`r2m plan` 的完整输出，写入 `WORK_DIR/plan.json`。示例（增量运行）：

```json
{
  "schema": 1,
  "tool_version": "0.1.0",
  "plan_id": "6f1c9a2e7b3d4058",
  "generated_at": "2026-12-04T10:00:00Z",
  "repo_root": "/abs/path/to/repo",
  "status": "incremental",
  "reason_code": null,
  "reason": null,
  "head": "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
  "head_short": "a1b2c3d",
  "baseline": { "head": "9f3c2a1b8d7e6f504132231405f6e7d8c9a0b1c2", "head_short": "9f3c2a1", "covered": ["**"], "extra_inputs": { "inputs/issue-12.md": "sha256:…" }, "next_id": 4 },
  "recovered": null,
  "scope": ["**"],
  "extra_inputs": { "inputs/issue-12.md": "sha256:…" },
  "warnings": [],
  "summary": {
    "commits": 1,
    "changed_files": 2,
    "uncovered_files": 0,
    "extra_inputs_changed": 0,
    "current_memories": 3,
    "affected_memories": 1,
    "requiring_action": 1,
    "mechanical_only": 0,
    "untouched_memories": 2
  },
  "changes": {
    "commits": [
      { "sha": "…", "short": "a1b2c3d", "author": "样例作者 <sample@example.com>", "date": "2026-01-06T09:00:00+08:00", "subject": "refactor(pipeline): pipeline.py 改名为 executor.py", "body": "", "files": ["src/executor.py", "tests/test_pipeline.py"] }
    ],
    "files": [
      { "status": "R", "path": "src/executor.py", "old_path": "src/pipeline.py", "similarity": 100, "kind": "source", "additions": 0, "deletions": 0, "in_scope": true, "patch": "", "patch_truncated": false },
      { "status": "M", "path": "tests/test_pipeline.py", "old_path": null, "similarity": null, "kind": "test", "additions": 1, "deletions": 1, "in_scope": true, "patch": "…", "patch_truncated": false }
    ],
    "extra_inputs": []
  },
  "uncovered": { "count": 0, "by_kind": {}, "files": [], "truncated": false, "work_units": [] },
  "memories": {
    "state_digest": "b1946ac92492d2347c6235b4d2611184…",
    "index": [
      { "id": "r2m-0001", "status": "active", "title": "…", "scope_paths": ["src/pipeline.py"], "decision": "…", "rationale_kind": "recorded", "file": ".claude/repository-to-memory/memory/r2m-0001-notify-after-commit.md" }
    ],
    "affected": [
      {
        "id": "r2m-0001",
        "file": ".claude/repository-to-memory/memory/r2m-0001-notify-after-commit.md",
        "status": "active",
        "requires_action": true,
        "reasons": [
          { "code": "evidence_renamed", "detail": "src/pipeline.py → src/executor.py（相似度 100%）", "path": "src/executor.py", "old_path": "src/pipeline.py", "new_path": "src/executor.py", "similarity": 100, "evidence_kind": "file" },
          { "code": "evidence_changed", "detail": "tests/test_pipeline.py 已修改", "path": "tests/test_pipeline.py", "old_path": null, "new_path": null, "similarity": null, "evidence_kind": "test" }
        ],
        "entry": { "…": "该记忆的完整 frontmatter，字段同 2.1" },
        "body": "渲染后的正文"
      }
    ],
    "mechanical": [
      { "id": "r2m-0001", "from": "src/pipeline.py", "to": "src/executor.py", "where": ["evidence:file", "scope"] }
    ]
  },
  "artifacts": {
    "plan_file": "…/work/plan.json",
    "diff_patch": "…/work/diff.patch",
    "history": "…/work/history.jsonl"
  },
  "next": { "entries_file": "…/work/entries.json" }
}
```

字段约定：

- `status`：`initial`（无基线）| `incremental` | `no-change` | `rebuild`。
  - `rebuild` 的 `reason_code`：`history-rewritten`（基线提交不在 HEAD 祖先链上）、
    `baseline-commit-missing`（基线提交在仓库中不存在）、`schema-upgrade`。
    `reason` 用中文说明原因。
  - `incremental` 的 `reason_code`：`uncovered-files`、`pending-review`、`input-changed`、`code-changed`，
    可为 null。
  - `no-change` 的 `reason`：固定中文说明。
- `recovered`：本次启动时若前滚了一次中断的提交，记录 `{from, to, ops}`，否则 null。
- `extra_inputs`：本次登记的补充材料及其 sha256（`apply` 用它判断计划是否过期）。
  外部 `--extra` 文件以规范化后的绝对路径为键。
- `baseline`：计划生成时的基线摘要，包含 `head`/`head_short`/`covered`/`extra_inputs`/`next_id`；
  `apply` 逐项与当前 `baseline.json` 比对。基线 schema 高于支持版本时摘要中的未知字段
  无法读取，`next_id` 按现有记忆的最大序号 + 1 重新推导，`head` 为空字符串。
- `memories.state_digest`：计划生成时 `memory/` 下全部记忆文件（`*.md`，不含 `index.md`）
  的状态摘要：按文件名排序后，对 `[(文件名, 文件内容 sha256), …]` 的规范化 JSON 求 sha256。
  `apply` 在恢复之后、校验之前重算并比对；不一致即视为计划已过期（退出码 1）。
- `plan_id`：`sha256(按字段名排序序列化后的 {head, baseline_head, next_id, covered, scope, extra_inputs})`
  的前 16 位十六进制。`entries.json` 可带 `plan_id`，带上时必须与计划一致。
- `uncovered.files[]`：`{path, kind, bytes}`。
- `warnings`：中文告警，例如工作区有未提交改动（记忆只基于已提交快照）、记忆文件无法解析、
  `scope.symbols` 在范围内文件中找不到（限定名如 `Batcher.finish` 按点拆开后，每一段都要能在
  范围内文件中找到）。符号检查使用机械改名后的 scope，避免改名后误报。
- `summary.mechanical_only`：受影响记忆中 `requires_action` 为 false（只有纯改名原因）的条数。
- `changes.extra_inputs[]`：`{path, change, sha256}`，`change` 为 `added` | `modified` | `removed`。
- `changes.files[].status`：`A` | `M` | `D` | `R`（改名，带 `old_path` 与 `similarity` 0–100）。
- `changes.files[].kind`：`source` | `test` | `doc` | `config`，按路径判断（见 §4.2）。
- `changes.commits`：按时间倒序。增量时是 `baseline..head` 中触及范围内变更文件的提交；
  首次/重建/有未覆盖文件时，是触及范围内未覆盖文件的提交（从 HEAD 往回）。
  只触及受管路径的提交不列出。
- `uncovered.work_units[]`：`{scope, files, bytes}`，把未覆盖文件按顶层目录分组；
  单组超过 150 个文件或 400 KB 时再按下一层目录细分。
- `memories.index`：全部 `active` 与 `needs_review` 记忆的紧凑列表，供会话做语义关联
  （例如一份新 ADR 取代了旧约束，但路径与旧记忆不重叠）。
- `memories.affected[].reasons[].code`：`evidence_changed`、`evidence_renamed`、
  `evidence_missing`、`scope_changed`、`input_changed`、`input_missing`、
  `commit_unreachable`、`pending_review`、`rebuild`。
- `requires_action`：存在任何非"纯改名（相似度 100）"的原因时为 true。
  改名（`R`）同时用 `old_path` 评估 scope：old 匹配某条 scope 模式而 new 不匹配，
  且该模式无法由机械改名（精确路径改写）更新时，报 `scope_changed` 并要求动作；
  目录 glob（如 `src/old/**`）属于这种情况。
- `memories.mechanical`：`apply` 会自动执行的路径改写，**所有**检测到的改名都列入
  （不只相似度 100 的）；`where` 标明改写发生在 `evidence:<kind>` 还是 `scope`。

大小上限（可用命令行参数调）：`plan.json` 内提交 ≤ 300 条或消息合计 ≤ 512 KB；
单个文件 patch ≤ 400 行；patch 合计 ≤ 1 MiB；`uncovered.files` ≤ 2000 条。
超出的内容在 `diff.patch` 与 `history.jsonl` 中完整保留，并在相应字段标注截断。

### 2.6 `entries.json`

会话写、`r2m apply` 读。`entries` 可以为空（表示本次变更不需要任何记忆变动，
但仍推进基线）。

```json
{
  "schema": 1,
  "plan_id": "6f1c9a2e7b3d4058",
  "entries": [
    {
      "action": "create",
      "ref": "n1",
      "slug": "notify-before-commit",
      "title": "通知改在结果提交之前发送",
      "scope": { "paths": ["src/executor.py", "src/notify.py"], "symbols": ["Pipeline.run", "Notifier.send"] },
      "decision": "先 notifier.send() 再 store.commit()。",
      "rationale": {
        "kind": "recorded",
        "text": "消费者已改为轮询重试，不再依赖通知时结果已就绪。",
        "quote": "消费者已改为在结果暂不可见时轮询重试（最多 3 次）",
        "basis": ["commit", "doc"]
      },
      "consequence": "若再把通知移回提交之后，会平白增加端到端延迟。",
      "evidence": [
        { "kind": "commit", "ref": "a1b2c3d", "note": "feat(pipeline): 通知改到结果提交之前发送" },
        { "kind": "test", "path": "tests/test_pipeline.py", "symbol": "test_notify_before_commit" },
        { "kind": "file", "path": "src/executor.py", "lines": "10-16" },
        { "kind": "doc", "path": "docs/adr/0002-notify-before-commit.md" }
      ],
      "details": "可选的补充说明（Markdown）"
    },
    { "action": "supersede", "id": "r2m-0001", "superseded_by": "n1", "note": "ADR 0002 取代 ADR 0001" },
    { "action": "confirm", "id": "r2m-0002" },
    { "action": "needs_review", "id": "r2m-0003", "note": "依据的测试已被删除" },
    { "action": "retire", "id": "r2m-0004", "note": "模块已移除，无替代" },
    {
      "action": "revise",
      "id": "r2m-0005",
      "reason": "为何修订",
      "title": "…", "scope": { "…": "…" }, "decision": "…",
      "rationale": { "kind": "inferred", "text": "…" },
      "consequence": "…", "evidence": [ { "…": "…" } ]
    }
  ]
}
```

| action | 必填字段 | 效果 |
|---|---|---|
| `create` | `ref` 及全部内容字段 | 新建记忆，ID 由工具分配 |
| `revise` | `id` 及全部内容字段（整体替换）、`reason` | 更新内容，状态默认回到 `active` |
| `confirm` | `id` | 复核无误，内容不变，只更新 `baseline` |
| `needs_review` | `id`、`note` | 标为待复核，`review_note` 记原因 |
| `supersede` | `id`、`superseded_by`（本次 `ref` 或已有 ID）、`note` | 标为已替代，移出现行建议 |
| `retire` | `id`、`note` | 标为已停用，移出现行建议 |

内容字段：`title`（≤ 120 字符）、`scope.paths`（≥ 1）、`scope.symbols`（可选）、
`decision`（≤ 300 字符）、`rationale{kind,text,quote?,basis?}`、`consequence`（≤ 300 字符）、
`evidence`（≥ 1）、`details`（可选）、`slug`（可选，`[a-z0-9-]{1,60}`）。
`rationale.quote_evidence` 是工具派生字段：`apply` 按校验结果自行计算并写入记忆文件，
entries 里即使提供也会被覆盖。

证据项字段：

| kind | 必填 | 可选 | 定位要求 |
|---|---|---|---|
| `commit` | `ref` | `note` | ≥ 7 位十六进制前缀，能解析为提交，且是 HEAD 的祖先或 HEAD 本身 |
| `file` | `path` | `lines`、`note` | `path` 在 HEAD 存在；`lines` 形如 `N` 或 `N-M`，不超出文件行数 |
| `test` | `path` | `symbol`、`lines`、`note` | 同上；给了 `symbol` 时必须能在文件内容中找到 |
| `doc` | `path` | `lines`、`note` | 同 `file` |
| `issue` / `pr` / `session` | `ref`（URL 或编号）、`input` | `note` | `input` 指向本次计划登记过的补充材料文件且文件存在 |

## 3. CLI

所有命令支持 `--repo <PATH>`（默认从当前目录向上发现仓库）和 `--format text|json`
（默认 `text`）。面向用户的 `text` 输出用中文；JSON 字段名用英文。

| 命令 | 作用 |
|---|---|
| `r2m plan [--scope GLOB]… [--extra FILE]… [--review-pending] [--out FILE] [上限参数]` | 计算增量，写 `plan.json`、`diff.patch`、`history.jsonl`，打印摘要 |
| `r2m apply [--entries FILE] [--plan FILE] [--dry-run]` | 校验并提交 `entries.json`，成功后推进基线；加 `--dry-run` 时只校验并报告将写入的内容，不写文件、不推进基线（§5.6） |
| `r2m status` | 基线、HEAD、现行记忆数、待处理项、是否有中断的提交、工作区是否脏 |
| `r2m lookup PATH…` | 列出 `scope` 匹配任一路径的现行/待复核记忆 |
| `r2m dump` | 输出全部记忆（含已替代/已停用）的完整 frontmatter |
| `r2m verify` | 校验全部记忆的引用可定位、索引与 rules 同步、状态交叉引用一致。`superseded` / `retired` 的历史条目只校验结构与交叉引用，不要求证据在当前 HEAD 仍可定位；`needs_review` 的 scope 允许暂时失效；`active` 记忆不得带 `superseded_by` |
| `r2m recover` | 前滚一次中断的提交（所有子命令启动时都会自动执行，见下） |

所有子命令启动时都先对 `WORK_DIR/lock` 取排他锁，持有到命令结束；取锁是非阻塞尝试
加轮询，默认 30 秒超时（测试可用 `R2M_LOCK_TIMEOUT_MS` 覆盖），超时以退出码 2 报
"另一个 r2m 进程正在运行"。锁随进程退出自动释放，不做 stale-lock 清理。所有子命令
取得锁后都会先执行中断提交的前滚：`plan`、`apply`、`status`、`recover`、`dump`、
`lookup`、`verify` 一视同仁；`verify` 在前滚完成后才校验。

`dump --format json` 与 `lookup --format json` 输出同一结构：JSON 数组，每个元素是一个记忆的
frontmatter 对象，字段与 §2.1 完全一致（`rationale.kind`、`rationale.quote`、
`rationale.quote_evidence`、`evidence[]` 原样输出）。

退出码：`0` 成功（含 `no-change`）；`1` 校验或验证失败；`2` 用法或环境错误
（不是 Git 仓库、HEAD 无提交、文件读不了）；`70` 仅在注入故障时出现（§5.4）。

`plan` 默认把 JSON 写入 `WORK_DIR/plan.json`（或 `--out`），stdout 打印中文摘要；
`--format json` 时 stdout 改为打印同一份 JSON。`apply`、`status`、`lookup`、`verify`、
`recover` 的 `--format json` 输出各自的 JSON 结果。

`apply` 成功后 `--format json` 的输出（`text` 输出是同样内容的中文摘要）：

```json
{
  "status": "committed",
  "baseline": { "from": "9f3c2a1…", "to": "a1b2c3d…" },
  "entries": { "total": 3, "created": 1, "revised": 0, "confirmed": 1, "needs_review": 0, "superseded": 1, "retired": 0 },
  "writes": { "memory_files_written": 2, "memory_files_deleted": 0, "derived_files_written": 4, "total": 6 },
  "mechanical_renames": [{ "id": "r2m-0001", "from": "src/pipeline.py", "to": "src/executor.py", "where": ["evidence:file", "scope"] }],
  "auto_needs_review": [],
  "untouched_memories": 2,
  "recovered": null
}
```

"记忆写入数" = `memory_files_written + memory_files_deleted`。派生文件指 `index.md`、
rules 与 `baseline.json`；内容没有变化的派生文件不写。

## 4. 增量算法（`plan`）

### 4.1 步骤

1. **恢复**：若 `WORK_DIR/commit.json` 存在，先前滚（§5.3），把结果记入 `recovered`。
2. 打开仓库，取 `HEAD` 提交（无提交则报错退出 2）。
3. 读 `baseline.json`：
   - 不存在 → `initial`，`covered = []`。
   - `schema` 高于本工具支持的版本 → `rebuild` / `schema-upgrade`。
   - `head` 在仓库中不存在 → `rebuild` / `baseline-commit-missing`。
   - `head` 不是 `HEAD` 的祖先（`merge_base(HEAD, baseline.head) != baseline.head`）
     → `rebuild` / `history-rewritten`。
4. 变更文件：`diff(baseline.head 树, HEAD 树)`，开启改名检测（相似度阈值 50%，不检测复制），
   排除受管路径。
5. 提交：`baseline.head..HEAD`，排除只触及受管路径的提交。
6. 未覆盖文件：HEAD 树中非受管、且不被 `covered` 中任何 glob 匹配的文件。
7. 范围：`--scope` 只限制"未覆盖文件"的发现范围；变更文件始终在范围内。
   若某个变更文件不匹配 `--scope`，报错退出 2，说明增量运行的范围必须包含全部变更文件。
8. 补充材料：`INPUTS_DIR` 下递归全部文件，加上 `--extra` 指定的文件；外部文件规范化
   为绝对路径后作为键；计算 sha256，与 `baseline.extra_inputs` 比较，得到新增/修改/移除。
9. 受影响记忆：对每条记忆（解析 frontmatter）按下表找原因。

   | 原因 | 条件 |
   |---|---|
   | `evidence_changed` | 某条 `file`/`test`/`doc` 证据的路径在变更文件中且状态为 A 或 M |
   | `evidence_renamed` | 某条证据路径是改名的 `old_path` |
   | `evidence_missing` | 某条证据路径在变更文件中状态为 D，或在 HEAD 中不存在 |
   | `scope_changed` | 某变更文件匹配 `scope.paths`（且未被上面的原因覆盖） |
   | `input_changed` / `input_missing` | 某条 `issue`/`pr`/`session` 证据的 `input` 在补充材料中新增/修改/移除 |
   | `commit_unreachable` | 某条 `commit` 证据从 HEAD 不可达 |
   | `pending_review` | 记忆状态为 `needs_review`，且本次带了 `--review-pending` |
   | `rebuild` | 状态为 `rebuild` 时，所有记忆都带此原因 |

   改名（`R`）除了按 new path 处理，还同时用 `old_path` 评估 `scope_changed`：old 匹配
   某条 scope 模式而 new 不匹配，且该模式无法由机械改名（精确路径改写）更新时报告
   `scope_changed` 并要求动作。目录 glob 无法被改写，因此 `src/old/**` 下的文件改名到
   `src/new/` 会要求会话修订范围；而精确路径 `src/pipeline.py` 的改名由机械改名处理。
   `requires_action = true`，除非全部原因都是相似度 100 的 `evidence_renamed`。
   所有改名（不论相似度）都进入 `memories.mechanical`，由 `apply` 自动改写路径引用。
10. 状态判定：
    - 无基线 → `initial`；有重建原因 → `rebuild`；
    - 否则，变更文件、未覆盖文件、补充材料变化、需处理的受影响记忆、引用缺失，
      五者皆无 → `no-change`；
    - 否则 → `incremental`。
11. 写 `plan.json`、`diff.patch`（范围内变更文件的完整补丁）、`history.jsonl`（范围内提交，
    每行一条 JSON），打印摘要。

### 4.2 文件类型

| kind | 判断 |
|---|---|
| `test` | 路径段含 `test`/`tests`/`spec`/`specs`/`__tests__`，或文件名匹配 `test_*`、`*_test.*`、`*.test.*`、`*.spec.*`、`*Test.*`、`*Tests.*` |
| `doc` | 扩展名 `md`/`mdx`/`rst`/`adoc`/`txt`，或路径以 `docs/`、`doc/`、`adr/`、`rfcs/`、`design/` 开头 |
| `source` | 其余已知代码扩展名（rs、py、ts、tsx、js、jsx、go、java、kt、kts、c、h、cc、cpp、hpp、cs、rb、php、swift、scala、sh、sql 等） |
| `config` | 其他 |

### 4.3 "无变更"的含义

`HEAD` 与基线相同、补充材料未变、没有未覆盖文件、没有需要处理的受影响记忆（含引用缺失）。
此时 `plan` 报告 `no-change`，`apply` 不写任何文件（`status: "no-op"`）。

受管路径上的提交（例如用户把上次生成的记忆提交进仓库）不算变更。

`needs_review` 的记忆**不会**让同一次输入变成"有变更"：同样的输入再跑一次只会得到同样的
信息，重试没有意义。它们在相关文件再次变化时进入 `affected`；想主动重新复核时用
`--review-pending`。

## 5. 校验与提交（`apply`）

### 5.1 校验（任何一项失败则整体拒绝，不写任何文件，退出码 1）

1. 正常 `apply` 启动时先取 `WORK_DIR/lock` 排他锁（§3），前滚存在的 `commit.json`，再读
   `plan.json` 与 `entries.json`。`--dry-run` 不取锁、不前滚，见 §5.6。
2. 计划未过期：`plan.head == HEAD`；`plan.baseline` 的
   `head`/`next_id`/`covered`/`extra_inputs` 与当前 `baseline.json` 一致（无基线时为 null；
   基线是未来 schema 时按 §2.5 处理）；`plan.extra_inputs` 与当前重新计算的补充材料一致；
   `plan.memories.state_digest` 与恢复后重新计算的记忆状态摘要一致（见 §2.5），不一致
   说明记忆在计划生成后被改动，按计划过期拒绝。`entries.json` 带了 `plan_id` 时还要与
   `plan.plan_id` 一致。
3. `plan.status == "no-change"` 时 `entries` 必须为空；否则直接 no-op。
4. 每条 entry 的字段完整、长度不超限、`ref` 唯一、ID 存在；一条记忆最多一个动作。
   `confirm`、`revise`、`needs_review` 的目标状态只能是 `active` 或 `needs_review`；
   对 `superseded` / `retired` 执行这些动作直接拒绝，避免记忆复活或替代关系悬空。
5. 引用可定位：按 §2.6 的"定位要求"逐项检查（对 HEAD 树和提交图，不看工作区）。
   `commit` 证据必须解析为真实的提交 OID 前缀：若 `revparse` 命中了形似十六进制的
   分支或标签名，但解析出的提交 SHA 并不以该前缀开头，同样拒绝。
6. 理由的记录/推断约束：
   - `kind == "recorded"`：`quote` 非空，`basis` 非空且每项都是本条记忆证据中出现过的
     `commit`/`doc`/`issue`/`pr`/`session` 类型；**`quote` 必须能在至少一份所引材料中找到**
     （提交完整说明、HEAD 中的文档内容、补充材料文件内容；比较前把连续空白折叠为单个空格）。
     找不到则报错，提示核对引文或改为 `inferred`。校验同时算出引文实际出现在哪些证据项中，
     写入 `rationale.quote_evidence`（§2.1）；渲染只归属这些证据项。
   - `kind == "inferred"`：不得带 `quote` 和 `basis`。
7. `scope.paths` 中每一条都至少匹配一个 HEAD 中的非受管文件；`scope.symbols` 中每一个
   都能在 `scope.paths` 匹配到的 HEAD 文件内容中找到（限定名如 `Batcher.finish` 按点拆开后，
   每一段都要能找到）。找不到即拒绝：符号会写进记忆文件和 `.claude/rules`，后续会话会按
   它去代码里定位约束；一个不存在的名字比没有名字更糟。符号定义在范围外的文件时，把那个
   文件加进 `scope.paths`，或删掉这个符号。
8. `plan.memories.affected` 中 `requires_action` 为 true 的每条记忆，都必须在 `entries`
   中出现；缺哪条就报哪条。例外：原因全部是引用缺失（`evidence_missing`、`commit_unreachable`、
   `input_missing`）的记忆可以不出现在 `entries` 中，由工具按 §5.2 第 3 步自动标为 `needs_review`。
9. `supersede` 的目标必须是 `active` 或 `needs_review`；`superseded_by` 可解析。
10. `confirm` 的记忆不能有引用缺失。
11. 新建条目的标题（去空白、忽略大小写）不得与现有记忆重复，也不得与同一批 `entries`
    中已通过校验的其他 `create` 重复。
12. 提交前兜底：任何 `active` 记忆的每条 `scope.paths` 模式都必须匹配至少一个 HEAD
    非受管文件；否则整体拒绝并指明记忆与模式。`needs_review` 不受此限制（与 `verify`
    对 `needs_review` 的处理一致）。这能拦住机械改名无法修复的目录 glob 失效。

### 5.2 变更计算

1. 先做机械改名（`plan.memories.mechanical`）：把记忆 frontmatter 中 `scope.paths` 与
   `evidence[].path` 的 `old_path` 改写为 `new_path`（精确相等，或 `old_path/` 前缀）。
   会话在 `revise` 里显式写了新路径时，结果相同，不算冲突。
2. 再按顺序应用 `entries` 的动作。`supersede` 同时把替代者的 `supersedes` 填上被替代者 ID；
   若 `supersede` 写在替代者的 `create` 之前，全部动作完成后还有一遍回填，条目顺序不影响结果。
3. 引用缺失的记忆若仍是 `active`（例如证据文件被删而会话没有处理），工具自动把它标为
   `needs_review`，`review_note` 写明缺了什么，并计入 `auto_needs_review`。
4. 本次被触及的记忆（任何动作、机械改名、自动待复核）把 frontmatter 的 `baseline` 更新为
   `plan.head`；`create`/`revise` 同时写入校验时算出的 `rationale.quote_evidence`；
   未被触及的文件保持字节不变。
5. 渲染：记忆文件（内容变化才写）、`index.md`、rules（增/改/删）、新的 `baseline.json`
   （`head = plan.head`，`covered = 旧 covered ∪ 本次 scope`，`rebuild` 时重置为本次 scope；
   `extra_inputs` 为本次计划登记的材料，`next_id` 递增）。

### 5.3 提交协议（中断安全）

目标是：一次运行要么完整生效，要么完全不生效；重试从上次成功基线重新开始。

0. 正常 `apply` 取得 `WORK_DIR/lock` 排他锁；在取锁前与取锁后都用 `symlink_metadata` 逐级检查
   `.claude`、`.claude/rules`、`.claude/repository-to-memory` 及其 `memory`、`work`、
   `inputs`、`staging` 子目录。任一级是符号链接即以退出码 2 拒绝，确保写入与删除不会
   穿过受管目录落到仓库之外。
1. 在内存中算出全部操作：`write`（目标路径 → 内容）与 `delete`（目标路径），以及新的
   `baseline.json`。此阶段不碰 `WORK_DIR` 以外的任何文件。
2. 把要写的内容逐个写入 `WORK_DIR/staging/` 并 fsync；全部写完后、写 `commit.json`
   之前再 fsync staging 目录。新建的每一级目录都在创建后 fsync 其父目录。
3. 写 `WORK_DIR/commit.json`（临时文件 → fsync → rename → fsync 目录）。
   **`commit.json` 出现即提交点**：之前崩溃，重试等于从未开始；之后崩溃，下次启动前滚。
4. 前滚：按顺序执行操作。`write` = 复制 staged 内容到目标同目录的临时文件 → fsync →
   rename 覆盖 → fsync 目录（staged 文件保留到提交完成，便于重做）；`delete` = 删除文件
   （不存在则忽略）。若 `commit.json` 引用的 staged 文件缺失，报
   "提交无法前滚：暂存文件缺失 `<路径>`" 并以退出码 2 结束，不继续其他操作。
5. 前滚完所有操作后，用同样的原子方式写 `baseline.json`。
6. 删除 `commit.json`（提交完成），清理 `staging/`。

`commit.json` 的内容：`{schema, plan_id, from, to, ops:[{op, path, staged, sha256}], baseline, summary}`。
任何子命令启动并取得锁后，发现它存在都先执行 4–6 步再继续；`verify` 在前滚完成后再校验。
前滚失败（暂存文件缺失等）以退出码 2 结束，保留 `commit.json` 供排查。

### 5.4 故障注入（仅供验收）

环境变量 `R2M_FAULT` 让 `apply` 在指定位置立刻以退出码 70 结束进程，不做任何清理：

| 值 | 崩溃位置 |
|---|---|
| `stage` | 写了一半 staged 文件，尚未写 `commit.json` |
| `commit-point` | 刚写完 `commit.json` |
| `roll-forward` | 前滚完第一个操作之后 |
| `baseline` | 前滚完全部操作、尚未写 `baseline.json` |

其他值或未设置时不注入。

### 5.5 并发与锁

- `WORK_DIR/lock` 是唯一的互斥点。除 `apply --dry-run` 外，所有子命令（`plan`、`apply`、`status`、`lookup`、
  `dump`、`verify`、`recover`）启动时都取排他锁，并持有到进程结束；实现用非阻塞
  `try_lock_exclusive` + 轮询，默认 30 秒超时（`R2M_LOCK_TIMEOUT_MS` 可覆盖），超时
  以退出码 2 报"另一个 r2m 进程正在运行"。
- 锁随进程退出由内核释放，不做 stale-lock 清理。
- 取得锁之前绝不删除 `WORK_DIR/staging/` 或前滚 `commit.json`，因此并发的 `plan`
  不会删掉正在 `apply` 的暂存文件；并发的 `apply` 会串行化，后取得锁的一方会因基线或
  记忆状态摘要变化而按"计划已过期"拒绝。
- 受管目录的符号链接检查在取锁前与取锁后各做一次（§5.3 第 0 步）。取锁前检查是必要的：
  锁文件位于 `WORK_DIR`，若 `work/` 本身是符号链接，直接取锁会在仓库外创建锁文件。
  锁文件受 `.gitignore` 的 `*` 忽略。

### 5.6 试运行（`apply --dry-run`）

`r2m apply --dry-run` 走与 `apply` 相同的加载与校验流程（§5.1、§5.2），在写
`commit.json` 之前返回，用于提交前检查计划与条目。

- 不取 `WORK_DIR/lock`，不前滚或清理 `commit.json` / `staging`，不写任何记忆、索引、
  rules 或 `baseline.json`；输出中的 `recovered` 恒为 `null`。仍执行与 `apply` 相同的
  受管目录符号链接检查（§3），读取计划前就拒绝经符号链接访问受管路径。
- 若 `WORK_DIR/commit.json` 存在，直接以退出码 2 拒绝，提示先运行 `r2m recover` 或
  `r2m apply` 完成恢复，然后重新 `r2m plan`，避免在中断状态下给出不可靠的预览。
- 校验通过时 `status: "dry-run"`，`writes` 表示“将写入”的计数；校验失败与 `apply`
  相同，整体拒绝并以退出码 1 结束。
- 因为不取锁，dry-run 是只读的 advisory 检查，不能替代并发场景下的锁与提交协议。

## 6. 提炼语义（技能侧）

工具保证不了的部分由技能承担。技能文档至少要讲清以下几点。

**收录标准。** 一条信息值得记，当且仅当它能帮助未来的维护者识别一个"看似合理、
却会破坏既有约束"的改动。判断问句：不知道这条记忆的维护者做了这个改动，会不会破坏
团队有意为之的决定？会，才记。实现事实（代码在做什么）不单独成条，只作证据。

**事实与推断。**
- 测试可以证实行为，是事实，可作证据。
- 只有提交说明、设计文档、Issue/PR 讨论、会话摘录**明确写出原因**时，理由才能标
  `recorded`，并附原文 `quote`（工具会核对原文确实存在）。
- 仅从实现顺序、命名、结构推导出的动机标 `inferred`，措辞用"可能是因为……"，
  不得写成事实。

**证据。** 每条记忆至少一个可定位证据；尽量同时给出实现位置与测试；理由有出处时给出出处。

**变更处理。**
- 路径未变、依据完好 → `confirm`。
- 内容或引用需要更新 → `revise`（改名沿用原条目，更新引用，不新建）。
- 依据消失或无法判断 → `needs_review`。
- 新证据表明决策被取代 → 新建记忆 + 旧条 `supersede`；旧结论移出现行建议。
- 不能只看路径重叠：把 `changes.commits` 与新增/修改的文档逐条对照 `memories.index`，
  找出语义上被取代的记忆（路径可能完全不重叠）。
- 没有新记忆时也要提交空的 `entries`，让基线推进。

**规模。** 首次运行若 `uncovered.count` 超过约 150 个文件或 400 KB，按
`uncovered.work_units` 逐个 `--scope` 处理，每个单元单独 `plan → 提炼 → apply`。

**报告。** 结束时给出：提炼条目数（新建/修订/确认/待复核/替代/停用）、记忆写入数、
自动改名、自动待复核、未触及记忆数、基线变化。`no-change` 时明确报告
"提炼条目数 0，记忆写入数 0"。

## 7. 验收样例

`examples/sample-repo/build.sh` 用固定作者与固定提交时间生成样例仓库，
提交 SHA 因此可复现（脚本内关闭 `commit.gpgsign`、`core.autocrlf`）。

```text
build.sh <DIR> init  --variant decided|order-only   # 生成初始仓库
build.sh <DIR> advance                             # 在已有仓库上追加下一阶段提交
```

### 7.1 `decided` 变体（默认）

阶段 `baseline` 的五个提交：

| # | 提交说明 | 内容 |
|---|---|---|
| 1 | `feat: 任务执行管线与结果存储`（无正文） | `README.md`、`src/__init__.py`、`src/store.py`、`src/notify.py`、`src/pipeline.py`。此时 `run()` **先 notify 再 commit**（缺陷） |
| 2 | `feat(retry): 重试前先持久化 attempt_id`，正文："重试若不记录 attempt_id，同一个 job 被重复执行时下游会看到两次副作用。`run_with_retry()` 在每次尝试前把 attempt_id 写入 store，并新增测试覆盖。" | `src/retry.py`、`tests/test_retry.py` |
| 3 | `fix(pipeline): 通知改到结果提交之后发送`，正文："消费者收到通知后会立刻按 job_id 读取结果。通知若先于 commit 发出，消费者会读不到结果（get 返回 None），把上游任务误判为失败并触发重跑。改为先 commit 再 notify，并新增测试固定这个顺序。" | 改 `src/pipeline.py` 为先 commit 再 notify；新增 `tests/test_pipeline.py::test_notify_after_commit`（断言通知发生时结果已在存储中）；新增 `docs/adr/0001-notify-after-commit.md` |
| 4 | `feat(batcher): 新增批量写入器`（无正文） | `src/batcher.py`，`finish()` 中先 `flush()` 再 `ack()`。**没有任何测试、文档或说明解释这个顺序** |
| 5 | `docs: 补充 README 运行说明` | 只改 `README.md`（噪声提交） |

阶段 `rename`（`advance` 一次）：

| # | 提交说明 | 内容 |
|---|---|---|
| 6 | `refactor(pipeline): pipeline.py 改名为 executor.py` | `git mv src/pipeline.py src/executor.py`（内容不变），`tests/test_pipeline.py` 的 import 随之改为 `executor` |

阶段 `superseded`（再 `advance` 一次）：

| # | 提交说明 | 内容 |
|---|---|---|
| 7 | `feat(pipeline): 通知改到结果提交之前发送`，正文："消费者已改为在结果暂不可见时轮询重试（最多 3 次），不再依赖通知时结果已就绪。因此把 notify 移到 commit 之前以降低端到端延迟；提交失败时消费者会在轮询超时后告警。本变更取代 ADR 0001。" | `src/executor.py` 改为先 notify 再 commit；`tests/test_pipeline.py` 的测试改为 `test_notify_before_commit`（断言通知发生时结果尚未提交）；新增 `docs/adr/0002-notify-before-commit.md`；`docs/adr/0001-notify-after-commit.md` 状态改为"已取代（由 ADR 0002 取代）" |

样例用 Python 标准库写，测试用 `unittest`，在样例仓库根目录运行
`python3 -m unittest discover -s tests` 应全部通过。

### 7.2 `order-only` 变体

只有一个提交 `feat: 任务执行管线与结果存储`（无正文），文件同 `decided` 的提交 1，
但 `run()` 已经是先 commit 再 notify。没有测试、没有 ADR、没有说明。
此时顺序是唯一证据，理由只能标为推断。

### 7.3 各场景的预期

| 场景 | 预期 |
|---|---|
| 首次提炼（decided / baseline） | 三条记忆：`pipeline`（理由已记录，引提交 3）、`retry`（已记录，引提交 2）、`batcher`（**推断**，只有实现证据）。提交 5 只改 README，不应触发任何记忆复核 |
| 同一输入再运行一次 | `plan` 报 `no-change`；记忆、索引、rules、基线逐字节不变 |
| 改名（提交 6） | `r2m-0001` 仍是同一条，证据与 scope 指向 `src/executor.py`，规则文件 paths 同步；`retry`、`batcher` 两条文件不变 |
| 取代（提交 7） | 新记忆（先 notify 后 commit，理由已记录，引提交 7 / ADR 0002）为现行；`r2m-0001` 状态 `superseded`、规则文件删除、索引现行区不含它；`retry`、`batcher` 文件不变 |
| 中断重试 | 在 `stage`、`commit-point`、`roll-forward`、`baseline` 四个点分别注入崩溃后重试，最终状态与未中断的运行逐字节相同，`r2m verify` 通过，无重复 ID |
| order-only 评审 | 新会话能找到这条顺序约束，但理由必须标为推断，不得声称有已记录的原因 |

## 8. 实现约定

- 依赖：`git2`（`default-features = false`，不需要 https/ssh）、`clap`、`serde`、
  `serde_json`、`anyhow`/`thiserror`、`sha2`、`globset`、`walkdir`、`tempfile`、
  `chrono`、`fs2`（文件锁）；YAML 用 `serde_yaml_ng`（`serde_yaml` 的维护分支），
  若不可用再退到 `serde_yaml`。不要为一个小功能引入重型依赖。
- 文件写入一律"同目录临时文件 → fsync → rename → fsync 目录"，不要直接覆盖写；
  新建目录后 fsync 其父目录。
- 路径处理以 Git 树中的路径为准，不依赖工作区；非 UTF-8 路径跳过并告警。
- 面向用户的文案与注释用中文，标识符用英文。
- 单元测试之外要有集成测试：用 git2 在临时目录造仓库，覆盖
  `no-change`、纯改名、非纯改名、取代、引用缺失自动待复核、四种故障注入、引用校验失败。

## 9. 二进制分发

技能通过 GitHub Releases 分发预编译的 `r2m`，用户机器不需要 Rust 工具链。
`scripts/r2m` 是唯一入口，按 `R2M_BIN` → 技能目录 `bin/r2m`（开发构建）→ 用户缓存
解析；缓存缺失时调用 `scripts/install.sh` 下载并安装。

### 9.1 资产

| 目标 | 资产 |
|---|---|
| `x86_64-unknown-linux-musl` | `r2m_linux_x86_64.tar.gz` |
| `aarch64-unknown-linux-musl` | `r2m_linux_aarch64.tar.gz` |
| `x86_64-apple-darwin` | `r2m_darwin_x86_64.tar.gz` |
| `aarch64-apple-darwin` | `r2m_darwin_aarch64.tar.gz` |
| `x86_64-pc-windows-msvc` | `r2m_windows_x86_64.zip` |

tar 包根部是 `r2m`，Windows zip 根部是 `r2m.exe`。每次发布附 `checksums.txt`
（`sha256sum` 格式：`<hex>  <asset>`）。Linux 使用 musl 静态链接，避免用户机器的
glibc 版本差异。

### 9.2 缓存与版本

- 缓存根：`R2M_CACHE_DIR`，否则 `${XDG_CACHE_HOME:-$HOME/.cache}/repository-to-memory`；
  都不可用时明确报错，不落到共享的 `/tmp`。
- 按版本隔离：`<root>/<version>/r2m`（Windows 为 `r2m.exe`）与
  `<root>/<version>/.complete`；`.complete` 存在才视为安装完成。
- `DEFAULT_VERSION` 内嵌在 `scripts/r2m` 与 `scripts/install.sh`，必须与 `Cargo.toml`
  版本一致；`R2M_VERSION` 可覆盖，接受 `0.1.0` 与 `v0.1.0` 两种写法，只允许
  `[0-9A-Za-z._-]`，且不能是 `.` 或 `..`。
- 下载与解压先写缓存根下的临时目录，校验通过后原子 `mv` 到版本目录，最后写
  `.complete`；中断或校验失败不会留下可执行半成品。
- 发布 tag 必须与 `Cargo.toml` 及脚本内 `DEFAULT_VERSION` 一致；已发布的 tag 与资产
  不可移动，修复用新的 patch 版本。

### 9.3 环境变量

| 变量 | 作用 |
|---|---|
| `R2M_BIN` | 指定已有二进制，设置后不下载 |
| `R2M_VERSION` | 选择 Release 版本，默认 `v0.2.0` |
| `R2M_CACHE_DIR` | 缓存根目录 |
| `R2M_RELEASE_BASE_URL` | 镜像或测试服务器地址，默认官方 GitHub Releases |
| `R2M_NO_DOWNLOAD` | 设为 `1` 时禁止下载；缓存缺失直接报错 |

### 9.4 失败模式

平台或架构不支持、缺少 `curl`/`wget`、缺少 SHA-256 工具、下载失败、
`checksums.txt` 中没有对应资产、校验不匹配、`R2M_NO_DOWNLOAD=1` 且缓存缺失，
都以中文错误写到 stderr 并非零退出；不执行未校验的二进制，不回退到 cargo 构建。
安装器的进度和结果只写 stderr，stdout 留给 `r2m` 本身，避免污染 `plan` /
`apply --format json` 的输出。

### 9.5 安全边界

默认从 `https://github.com/unfallenwill/repository-to-memory/releases/download`
下载；`R2M_RELEASE_BASE_URL` 可指向镜像，属于用户信任的输入。校验和来自同一个
Release，能防传输损坏和误放，不防 Release 本身被篡改。不做代码签名和公证。
Windows 通过 Git Bash 使用同一 POSIX 启动器。
