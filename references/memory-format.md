# 记忆文件、索引与 rules

记忆文件、索引、rules 和基线由 `r2m apply` 生成；`inputs/` 是用户提供的补充材料。会话对这些产物只读；要修订，重新运行 `/repository-to-memory`，走 `plan → 提炼 → apply`。不要手写、手改或删除它们。

## 目录

```text
.claude/
├── rules/
│   ├── repository-to-memory.md          # 常驻入口，无 paths
│   └── r2m-0001.md                      # 每条现行/待复核记忆一个，文件名即记忆 ID，带 paths
└── repository-to-memory/
    ├── baseline.json                    # 上次成功基线
    ├── memory/
    │   ├── index.md                     # 索引
    │   └── <id>-<slug>.md               # 每条记忆一个文件
    ├── inputs/                          # 用户提供的补充材料
    └── work/                            # 运行中间产物，自带 .gitignore
```

## 1. 记忆文件

文件名 `<id>-<slug>.md`；`slug` 为空时是 `<id>.md`。`id` 形如 `r2m-0003`，由工具按基线 `next_id` 顺序分配，会话不指定。

YAML frontmatter 是唯一事实来源，正文由工具按固定模板渲染。示例：

```markdown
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
  basis: ["commit"]            # commit/doc/issue/pr/session
  quote_evidence: [0]          # 工具派生：引文实际出现在 evidence 的哪几项里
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

字段：

| 字段 | 含义 |
|---|---|
| `id` | 稳定 ID；改名、修订、状态变化都不变 |
| `slug` | 文件名中的人类可读部分，可空 |
| `title` | 一句约束或结论 |
| `status` | `active`、`needs_review`、`superseded`、`retired` |
| `scope.paths` | 未来改动会触发这条记忆的文件 |
| `scope.symbols` | 可选的符号定位；写入时由 `apply` 校验必须能在 `scope.paths` 匹配的 HEAD 文件中找到 |
| `decision` | 什么必须成立 |
| `rationale.kind` | `recorded`（材料明确写出原因）或 `inferred`（仅从实现推导） |
| `rationale.text` | 理由转述 |
| `rationale.quote` | `recorded` 时的原文；`inferred` 时为空 |
| `rationale.basis` | `recorded` 时承载理由的材料类型；`inferred` 时为空 |
| `rationale.quote_evidence` | 工具派生：`evidence` 的下标列表，表示引文实际出现在哪些证据材料中；`apply` 写入，正文和规则里的“原文依据”只归属这些材料。旧记忆没有该字段时回退到第一条 `basis` 匹配的证据 |
| `consequence` | 改错会发生什么 |
| `evidence` | 可定位证据列表 |
| `supersedes` | 本条替代了哪些旧记忆 |
| `superseded_by` | 本条被哪条新记忆替代 |
| `review_note` | 待复核原因 |
| `baseline` | 上次写入或复核时的基线提交 |

状态含义：

| 状态 | 含义 | 进入现行建议（索引现行区 + rules） |
|---|---|---|
| `active` | 现行 | 是 |
| `needs_review` | 依据变化或消失，尚未复核 | 是，但带待复核标记 |
| `superseded` | 已被另一条记忆替代，`superseded_by` 指向替代者 | 否 |
| `retired` | 依据消失且无替代 | 否 |

正文模板（工具渲染，顺序固定；会话不写正文）：

```markdown
# 通知必须在结果提交之后发送

> 由 repository-to-memory 生成，请勿手改。修订请运行 `/repository-to-memory`。

- 状态：现行
- 理由依据：已记录（提交 3f2a1c9）
- 基线：9f3c2a1

## 适用范围

`src/pipeline.py`、`src/notify.py`；`Pipeline.run`、`Notifier.send`

## 设计决策

结果提交（store.commit）完成后才发送通知，顺序不可调换。

## 理由（已记录）

消费者收到通知后会立刻按 job_id 读取结果；通知先于提交时读不到结果。

> 原文依据：「通知若先于 commit 发出，消费者会读不到结果（get 返回 None）」（提交 3f2a1c9）

## 误改后果

把通知移到提交之前，消费者可能读不到结果，把上游任务误判为失败并重跑。

## 证据

| 类型 | 位置 | 说明 |
| --- | --- | --- |
| 提交 | `3f2a1c9` | fix(pipeline): 通知改到结果提交之后发送 |
| 测试 | `tests/test_pipeline.py::test_notify_after_commit` | 断言通知发生时结果已在存储中 |
| 实现 | `src/pipeline.py:12-18` | run() 中 commit 与 notify 的顺序 |
```

变化：

- `kind: inferred` 时，标题是「理由（推断）」，且不出现引文块；理由依据一行写「推断（仅由实现推导）」。
- 有 `details` 时，末尾追加「补充说明」一节。
- 证据表按证据类型显示为提交、测试、实现、文档、Issue 等。

## 2. 索引 `memory/index.md`

工具生成，结构固定：

1. 标题与说明；
2. 两行概览：一行基线，一行现行/待复核/已替代/已停用的条数；
3. 「现行记忆」表：ID 链接、适用范围、设计决策、理由依据、状态；
4. 「待复核」表：列与现行记忆相同，末尾加待复核原因；无条目时写一行「（无）」；
5. 「已替代 / 已停用」表：ID、原决策、替代者、状态；无条目时写一行「（无）」。

结构示意（具体文字以工具输出为准）：

```markdown
# 设计理据记忆索引

> 由 repository-to-memory 生成，请勿手改。修订请运行 `/repository-to-memory`。

- 基线：`9f3c2a1`
- 概览：现行 3 条，待复核 0 条，已替代 0 条，已停用 0 条

## 现行记忆

| ID | 适用范围 | 设计决策 | 理由依据 | 状态 |
| --- | --- | --- | --- | --- |
| [r2m-0001](r2m-0001-notify-after-commit.md) | `src/pipeline.py`、`src/notify.py` | 结果提交完成后才发送通知 | 已记录 | 现行 |

## 待复核

| ID | 适用范围 | 设计决策 | 理由依据 | 状态 | 待复核原因 |
| --- | --- | --- | --- | --- | --- |
| （无） |  |  |  |  |  |

## 已替代 / 已停用

| ID | 原决策 | 替代者 | 状态 |
| --- | --- | --- | --- |
| （无） |  |  |  |
```

被替代的条目不出现在现行区。索引是给人和会话看的入口，完整证据在单条记忆文件里。

## 3. rules

### 常驻入口 `.claude/rules/repository-to-memory.md`

没有 `paths`，每次会话都加载；内容固定，不含仓库特定数据：

```markdown
# 设计理据记忆

本仓库的设计决策记忆保存在 `.claude/repository-to-memory/memory/`（索引：`index.md`）。
每条记忆记录一项"看似合理、却会破坏既有约束"的改动、它的后果和证据。

- 评审或修改代码时，本目录下的 `r2m-*.md` 会按文件路径自动加载，先读到的规则给出该范围的现行决策。
- 标为"推断"的理由不是已记录的事实；标为"待复核"的条目在引用前先核实。
- 记忆由 `/repository-to-memory` 维护，请勿手改。
```

### 单条记忆规则 `.claude/rules/<id>.md`（如 `r2m-0001.md`）

`paths` 来自该记忆的 `scope.paths`：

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

规则行为：

- 会话触及匹配 `paths` 的文件时，规则自动加载；详情文件不自动加载，需要时再打开。
- `needs_review` 的规则末尾追加一行：`- ⚠ 待复核：{review_note}`。
- 理由为 `inferred` 时，「理由」一行写「推断」。
- `superseded` 与 `retired` 不生成规则；已有的规则会被删除。

## 4. 后续会话怎么读

1. **先看常驻入口**：`.claude/rules/repository-to-memory.md` 说明记忆存在哪里、怎么用。
2. **按路径加载规则**：编辑或评审某个文件时，匹配的 `<id>.md`（如 `r2m-0001.md`）自动出现。先读规则里的决策、后果和证据摘要。
3. **需要细节时打开记忆文件**：`.claude/repository-to-memory/memory/<id>-<slug>.md` 有完整 frontmatter、引文和证据表。
4. **看全局时读索引**：`memory/index.md` 给出全部现行/待复核条目和概览。
5. **按路径查询**：`r2m lookup PATH…` 列出 `scope` 匹配任一路径的现行/待复核记忆。
6. **校验一致性**：`r2m verify` 检查引用可定位、索引与 rules 同步、状态交叉引用一致。

### 怎么理解读到的东西

- **理由依据：已记录**。材料里明确写过原因，通常附原文。这是较强的证据，但仍要核对它是否适用于当前代码。
- **理由依据：推断**。顺序、命名或结构看起来像有意为之，但没有人写下原因。不要把它当成团队声明；引用时说明这是推断，尤其是 order-only 这类只有实现顺序的情况。
- **待复核**。证据变化或消失，结论可能过时。引用前先核实 `review_note` 指出的问题；它仍留在现行区，不代表已失效。
- **已替代**。不要按旧决策行事；看 `superseded_by` 指向的新记忆。旧文件保留只为历史。
- **已停用**。约束不再适用，也没有替代者；不要把旧做法重新引入。
- **基线**。记忆里的是上次写入或复核时的基线提交，不一定是当前 HEAD。代码已经前进时，以当前代码和最新记忆为准；有疑问就刷新记忆。

### 冲突处理

如果记忆与当前代码或测试冲突：

1. 不要静默选择一边；
2. 检查记忆状态和 `review_note`，并读 evidence 指向的文件；
3. 若记忆可能过时，运行 `/repository-to-memory` 刷新；若代码可能破坏了约束，把记忆和证据一起指给用户；
4. 不要手改记忆、索引或 rules 来“修正”冲突。

## 5. 只读边界

以下内容只应由 `r2m apply` 写入：

- `.claude/repository-to-memory/memory/**`
- `.claude/rules/repository-to-memory.md`
- `.claude/rules/r2m-*.md`
- `.claude/repository-to-memory/baseline.json`

`inputs/` 是用户提供的补充材料，可以新增；`work/` 是运行中间产物，不需要手工维护。任何记忆内容的变化都走 `/repository-to-memory`。
