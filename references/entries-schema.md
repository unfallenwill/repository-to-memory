# 计划与条目格式

`plan.json` 由 `r2m plan` 生成，`entries.json` 由会话写入、`r2m apply` 读取。两者都是 JSON，字段名用英文。除这两个文件外，会话不直接编辑任何工具产物。

## 一、`plan.json`

默认路径：目标仓库的 `.claude/repository-to-memory/work/plan.json`（`--out` 时以该路径为准）。计划是本次运行的完整输入：它记录基线、变更、受影响记忆和证据入口。

### 1. 顶层字段

| 字段 | 类型 | 说明 |
|---|---|---|
| `schema` | number | 格式版本，当前为 `1` |
| `tool_version` | string | 生成计划的工具版本 |
| `plan_id` | string | `sha256(按字段名排序序列化后的 {head, baseline_head, next_id, covered, scope, extra_inputs})` 的前 16 位十六进制 |
| `generated_at` | string | ISO 8601 时间 |
| `repo_root` | string | 目标仓库绝对路径 |
| `status` | string | `initial` \| `incremental` \| `no-change` \| `rebuild` |
| `reason_code` | string \| null | 见下表 |
| `reason` | string \| null | 中文原因说明；`rebuild` 与 `no-change` 时给出 |
| `head` | string | 当前 HEAD 完整 SHA |
| `head_short` | string | HEAD 短 SHA |
| `baseline` | object \| null | 上次成功基线的摘要 `{head, head_short, covered, extra_inputs, next_id}`；无基线时为 `null` |
| `recovered` | object \| null | 本次启动时前滚了中断提交则记 `{from, to, ops}`，否则 `null` |
| `scope` | string[] | 本次生效的 glob；全量运行通常为 `["**"]` |
| `extra_inputs` | object | 本次登记的补充材料：路径 → `sha256:…`。`inputs/` 下的文件用相对路径，`--extra` 传入的外部文件用规范化后的绝对路径 |
| `warnings` | string[] | 中文告警，例如工作区有未提交改动、记忆文件无法解析、已有记忆的 `scope.symbols` 找不到 |
| `summary` | object | 计数摘要，见下 |
| `changes` | object | 提交、文件、补充材料的变化 |
| `uncovered` | object | 尚未找过记忆的文件与工作单元 |
| `memories` | object | `state_digest`（`memory/` 下全部记忆文件的状态摘要，`apply` 用它判断计划是否过期）、现有记忆索引、受影响记忆、机械改名 |
| `artifacts` | object | `plan_file`、`diff_patch`、`history` 的绝对路径 |
| `next` | object | `entries_file`：本次应写入的 `entries.json` 绝对路径 |

`reason_code` 取值：

| 值 | 出现场景 | 含义 |
|---|---|---|
| `history-rewritten` | `rebuild` | 基线提交不在 HEAD 的祖先链上 |
| `baseline-commit-missing` | `rebuild` | 基线提交在仓库中不存在 |
| `schema-upgrade` | `rebuild` | 基线 schema 高于当前工具支持的版本 |
| `uncovered-files` | `incremental` | 还有未覆盖文件 |
| `pending-review` | `incremental` | 本次带 `--review-pending`，需要重审待复核记忆 |
| `input-changed` | `incremental` | 补充材料有新增、修改或移除 |
| `code-changed` | `incremental` | 代码、测试或文档有变化 |
| `null` | 任意 | 无更具体原因 |

`baseline` 对象：`{head, head_short, covered, next_id}`。`head` 是上次成功写入的完整 SHA，`head_short` 是对应的短 SHA；`covered` 是已找过记忆的 glob 列表；`next_id` 是下一条记忆的编号，`apply` 用它做计划新鲜度校验。

### 2. `summary`

| 字段 | 含义 |
|---|---|
| `commits` | `changes.commits` 的条数 |
| `changed_files` | `changes.files` 的条数 |
| `uncovered_files` | `uncovered.count` |
| `extra_inputs_changed` | 补充材料中新增、修改、移除的合计条数 |
| `current_memories` | 现行（`active`）与待复核（`needs_review`）记忆数 |
| `affected_memories` | 进入 `memories.affected` 的记忆数 |
| `requiring_action` | 其中 `requires_action` 为 true 的记忆数 |
| `mechanical_only` | 仅涉及纯改名、无需语义处理的受影响记忆数 |
| `untouched_memories` | 未受本次变更影响的记忆数 |

### 3. `changes`

`changes` 对象（片段）：

```json
"changes": {
  "commits": [
    {
      "sha": "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
      "short": "a1b2c3d",
      "author": "样例作者 <sample@example.com>",
      "date": "2026-01-06T09:00:00+08:00",
      "subject": "refactor(pipeline): pipeline.py 改名为 executor.py",
      "body": "",
      "files": ["src/executor.py", "tests/test_pipeline.py"]
    }
  ],
  "files": [
    {
      "status": "R",
      "path": "src/executor.py",
      "old_path": "src/pipeline.py",
      "similarity": 100,
      "kind": "source",
      "additions": 0,
      "deletions": 0,
      "in_scope": true,
      "patch": "",
      "patch_truncated": false
    }
  ],
  "extra_inputs": []
}
```

- `commits` 按时间倒序。增量时是 `baseline..HEAD` 中触及范围内变更文件的提交；首次、重建或存在未覆盖文件时，是触及范围内未覆盖文件的提交（从 HEAD 往回）。只触及受管路径的提交不列。
- `files[].status`：`A` 新增、`M` 修改、`D` 删除、`R` 改名。改名时带 `old_path` 与 `similarity`（0–100）。
- `files[].kind`：`source`、`test`、`doc`、`config`。按路径判断：测试路径段含 `test`/`tests`/`spec`/`specs`/`__tests__` 或文件名匹配测试模式；文档扩展名 `md`/`mdx`/`rst`/`adoc`/`txt` 或以 `docs/`、`doc/`、`adr/`、`rfcs/`、`design/` 开头；已知代码扩展名为 `source`；其余为 `config`。
- `patch` 是该文件的补丁；`patch_truncated` 为 true 时到 `artifacts.diff_patch` 看完整内容。
- `changes.extra_inputs`：本次补充材料的新增、修改、移除记录；没有变化时为空数组。
- 受管路径（`.claude/repository-to-memory/**`、`.claude/rules/r2m-*.md`、`.claude/rules/repository-to-memory.md`、`.claude/skills/repository-to-memory/**`）不作为证据，也不算变更。

### 4. `uncovered`

`uncovered` 对象（片段）：

```json
"uncovered": {
  "count": 0,
  "by_kind": {},
  "files": [],
  "truncated": false,
  "work_units": []
}
```

- `files[]`：`{path, kind, bytes}`。
- `by_kind`：按 `kind` 统计的文件数。
- `work_units[]`：`{scope, files, bytes}`，按顶层目录分组；单组超过 150 个文件或 400 KB 时按下一层目录继续细分。
- `files` 最多列 2000 条；`truncated` 为 true 时以 `work_units` 和实际文件为准。

### 5. `memories`

`memories.index[]`：全部 `active` 与 `needs_review` 记忆的紧凑列表：

```json
{
  "id": "r2m-0001",
  "status": "active",
  "title": "通知必须在结果提交之后发送",
  "scope_paths": ["src/pipeline.py"],
  "decision": "结果提交（store.commit）完成后才发送通知。",
  "rationale_kind": "recorded",
  "file": ".claude/repository-to-memory/memory/r2m-0001-notify-after-commit.md"
}
```

用它做语义关联：新 ADR 可能取代一条路径完全不重叠的旧记忆。

`memories.affected[]`：

```json
{
  "id": "r2m-0001",
  "file": ".claude/repository-to-memory/memory/r2m-0001-notify-after-commit.md",
  "status": "active",
  "requires_action": true,
  "reasons": [
    {
      "code": "evidence_renamed",
      "detail": "src/pipeline.py → src/executor.py（相似度 100%）",
      "path": "src/executor.py",
      "old_path": "src/pipeline.py",
      "new_path": "src/executor.py",
      "similarity": 100,
      "evidence_kind": "file"
    }
  ],
  "entry": { "…": "该记忆的完整 frontmatter，字段同记忆文件" },
  "body": "渲染后的正文"
}
```

`reasons[].code` 与处理方式：

| code | 触发条件 | 会话要做什么 |
|---|---|---|
| `evidence_changed` | 某项 `file`/`test`/`doc` 证据的路径被新增或修改 | 重读证据，判断结论是否仍成立 |
| `evidence_renamed` | 某项证据路径是改名的 `old_path` | 检查改名后的内容；相似度 100 时通常无需条目 |
| `evidence_missing` | 证据路径被删除或在 HEAD 中不存在 | 找替代证据，或 `revise` / `needs_review` |
| `scope_changed` | 变更文件匹配 `scope.paths` | 检查约束是否仍成立 |
| `input_changed` | 某条 `issue`/`pr`/`session` 证据的补充材料新增或修改 | 重读材料，判断理由是否变化 |
| `input_missing` | 补充材料被移除 | 更新证据，或 `needs_review` |
| `commit_unreachable` | 某条提交证据从 HEAD 不可达 | 重新评估；历史改写常伴随 `rebuild` |
| `pending_review` | 带 `--review-pending` 且记忆为 `needs_review` | 主动重审 |
| `rebuild` | 计划为 `rebuild` | 所有记忆都要逐条处理 |

`requires_action`：只要存在任何非“纯改名（相似度 100）”的原因就为 true。为 true 的记忆必须出现在 `entries` 中，否则 `apply` 拒绝。

`memories.mechanical[]`：`apply` 会自动执行的路径改写，**所有**检测到的改名都列入：

```json
{ "id": "r2m-0001", "from": "src/pipeline.py", "to": "src/executor.py", "where": ["evidence:file", "scope"] }
```

`where` 标明改写发生在 `evidence:<kind>` 还是 `scope`。会话不需要为纯机械改名写条目；在 `revise` 里显式写新路径结果相同，不算冲突。

### 6. 上限与截断

| 内容 | 默认上限 |
|---|---|
| `changes.commits` | 300 条，或消息合计 512 KB |
| 单个文件 `patch` | 400 行 |
| 全部 `patch` 合计 | 1 MiB |
| `uncovered.files` | 2000 条 |

超出部分在 `artifacts.diff_patch` 与 `artifacts.history` 中完整保留，并在对应字段标注截断。上限可通过命令行参数调整。

### 7. 计划的有效期

`apply` 会校验：

- `plan.head == HEAD`；
- `plan.baseline` 的 `head`、`next_id`、`covered`、`extra_inputs` 与当前 `baseline.json` 一致（无基线时为 `null`）；
- `plan.memories.state_digest` 与当前 `memory/` 下记忆文件重新计算的摘要一致——记忆在 `plan` 之后被改动（例如另一个会话已经 `apply` 过）即视为过期；
- `plan.extra_inputs` 与当前重新计算的补充材料一致；
- `entries.json` 带了 `plan_id` 时与 `plan.plan_id` 一致。

任何一项不符都说明计划已过期，必须重新运行 `plan`。

## 二、`entries.json`

路径：`plan.next.entries_file`。顶层结构：

```json
{
  "schema": 1,
  "plan_id": "6f1c9a2e7b3d4058",
  "entries": []
}
```

- `schema`：必填，当前为 `1`。
- `plan_id`：可选；建议填写。带了就必须与 `plan.plan_id` 一致。
- `entries`：可以为空。空数组表示本次不需要任何记忆变动，但仍会推进基线。

### 1. 动作

| `action` | 必填字段 | 效果 |
|---|---|---|
| `create` | `ref` 及全部内容字段 | 新建记忆，ID 由工具分配 |
| `revise` | `id`、`reason` 及全部内容字段（整体替换） | 更新内容，状态默认回到 `active` |
| `confirm` | `id` | 复核无误，内容不变，只更新 `baseline` |
| `needs_review` | `id`、`note` | 标为待复核，`review_note` 记原因 |
| `supersede` | `id`、`superseded_by`、`note` | 标为已替代，移出现行建议 |
| `retire` | `id`、`note` | 标为已停用，移出现行建议 |

约束：

- 同一条记忆在一次运行里最多一个动作。
- `ref` 只在 `create` 中使用，在本次文件内唯一；`supersede.superseded_by` 可以是本次的 `ref` 或已有 ID。
- `supersede` 的目标必须是 `active` 或 `needs_review` 的记忆。
- `confirm` 的记忆不能有引用缺失。

### 2. 内容字段

| 字段 | 必填 | 约束 |
|---|---|---|
| `slug` | 否 | `[a-z0-9-]{1,60}`；文件名 `<id>-<slug>.md`，为空时 `<id>.md` |
| `title` | 是 | ≤ 120 字符；新建时不得与现有标题重复（去空白、忽略大小写） |
| `scope` | 是 | `{paths: string[], symbols?: string[]}`；`paths` ≥ 1，每条至少匹配一个 HEAD 中的非受管文件；`symbols` 必须能在 `paths` 匹配到的 HEAD 文件内容中找到（跨文件查找，不要求同一文件） |
| `decision` | 是 | ≤ 300 字符 |
| `rationale` | 是 | `{kind, text, quote?, basis?}`，见下。`quote_evidence` 由工具派生，不要写进 `entries.json` |
| `consequence` | 是 | ≤ 300 字符 |
| `evidence` | 是 | ≥ 1 项，见下 |
| `details` | 否 | Markdown 补充说明 |

`scope.symbols` 可选，但一旦写出就必须真实存在：`apply` 会读取 `scope.paths` 匹配到的所有 HEAD 文件内容，逐个查找每个符号；任一符号找不到就以退出码 1 拒绝整份条目，不写任何文件。限定名按 `.` 拆分，每一段都要能找到（`Batcher.finish` 要求 `Batcher` 和 `finish` 都出现）。写之前用 Grep 在范围内文件确认（Grep 不可用时用 Bash 的 `grep`）；拿不准就留空。符号定义在范围外的文件时，把那个文件加进 `scope.paths`，或删掉这个符号。`plan` 对已有记忆消失的符号只告警，不阻断。

`rationale`：

- `kind`：`recorded` 或 `inferred`。
- `text`：理由的转述，必填。
- `recorded` 时必须带非空 `quote` 和非空 `basis`；`quote` 必须能在至少一份所引材料中找到（比较前把连续空白折叠为单个空格）。
- `basis` 取值 `commit`、`doc`、`issue`、`pr`、`session`，每一项都必须在本条 `evidence` 中有对应类型。
- `inferred` 时不得带 `quote` 和 `basis`。

`apply` 校验 `recorded` 时会算出引文实际出现在 `evidence` 的哪几项里，写进记忆的 `rationale.quote_evidence`；正文和规则里的“原文依据”只归属这些证据项。`basis` 只是材料类型，不保证该类型的每份材料都包含引文。

`slug`、`title`、`decision`、`consequence` 等文本字段按字符数计。

### 3. 证据项

| `kind` | 必填 | 可选 | 定位要求 |
|---|---|---|---|
| `commit` | `ref` | `note` | ≥ 7 位十六进制前缀，能解析为提交，且是 HEAD 的祖先或 HEAD 本身 |
| `file` | `path` | `lines`、`note` | `path` 在 HEAD 存在；`lines` 形如 `N` 或 `N-M`，不超出文件行数 |
| `test` | `path` | `symbol`、`lines`、`note` | 同 `file`；给了 `symbol` 时必须能在文件内容中找到 |
| `doc` | `path` | `lines`、`note` | 同 `file` |
| `issue` / `pr` / `session` | `ref`、`input` | `note` | `input` 指向本次计划登记过的补充材料文件且文件存在 |

路径都相对于仓库根目录，`lines` 以 HEAD 中的文件为准。`input` 使用计划 `extra_inputs` 中的键，例如 `inputs/issue-12.md`。`issue` / `pr` / `session` 的 `ref` 是 URL 或编号，`note` 可写摘要。

### 4. 每个动作的完整示例

以下示例取自验收样例的模块与决策，各自独立，假设的仓库状态不同。示例中的 SHA、ID 和行号仅作示意，实际值从计划与 HEAD 文件中取。

#### `create`

```json
{
  "action": "create",
  "ref": "n1",
  "slug": "notify-before-commit",
  "title": "通知改在结果提交之前发送",
  "scope": {
    "paths": ["src/executor.py", "src/notify.py"],
    "symbols": ["Pipeline.run", "Notifier.send"]
  },
  "decision": "先 notifier.send() 再 store.commit()。",
  "rationale": {
    "kind": "recorded",
    "text": "消费者已改为轮询重试，不再依赖通知时结果已就绪。",
    "quote": "消费者已改为在结果暂不可见时轮询重试（最多 3 次）",
    "basis": ["commit", "doc"]
  },
  "consequence": "若再把通知移回提交之后，会平白增加端到端延迟。",
  "evidence": [
    {
      "kind": "commit",
      "ref": "a1b2c3d",
      "note": "feat(pipeline): 通知改到结果提交之前发送"
    },
    {
      "kind": "test",
      "path": "tests/test_pipeline.py",
      "symbol": "test_notify_before_commit"
    },
    {
      "kind": "file",
      "path": "src/executor.py",
      "lines": "10-16"
    },
    {
      "kind": "doc",
      "path": "docs/adr/0002-notify-before-commit.md"
    }
  ],
  "details": "可选的补充说明（Markdown）"
}
```

#### `revise`

整体替换：除 `id` 和 `reason` 外，所有内容字段都要重写，不能只写变化的部分。

```json
{
  "action": "revise",
  "id": "r2m-0002",
  "reason": "tests/test_retry.py 重构，测试符号与行号已变化",
  "slug": "persist-attempt-id-before-retry",
  "title": "重试前必须先持久化 attempt_id",
  "scope": {
    "paths": ["src/retry.py"],
    "symbols": ["run_with_retry"]
  },
  "decision": "run_with_retry() 在每次尝试前把 attempt_id 写入 store，再执行尝试。",
  "rationale": {
    "kind": "recorded",
    "text": "不先记录 attempt_id 就重试，同一个 job 被重复执行时下游会看到两次副作用。",
    "quote": "重试若不记录 attempt_id，同一个 job 被重复执行时下游会看到两次副作用。",
    "basis": ["commit"]
  },
  "consequence": "若把 attempt_id 的记录移到尝试之后，重复执行时无法识别同一 job，下游会收到两次副作用。",
  "evidence": [
    {
      "kind": "commit",
      "ref": "b2c3d4e",
      "note": "feat(retry): 重试前先持久化 attempt_id"
    },
    {
      "kind": "test",
      "path": "tests/test_retry.py",
      "symbol": "test_attempt_id_persisted_before_run"
    },
    {
      "kind": "file",
      "path": "src/retry.py",
      "lines": "8-20"
    }
  ]
}
```

#### `confirm`

```json
{ "action": "confirm", "id": "r2m-0002" }
```

#### `needs_review`

```json
{
  "action": "needs_review",
  "id": "r2m-0003",
  "note": "src/batcher.py 的 finish() 已重写，无法从现有证据确认 flush 先于 ack 的约束是否仍成立"
}
```

#### `supersede`

```json
{
  "action": "supersede",
  "id": "r2m-0001",
  "superseded_by": "n1",
  "note": "ADR 0002 明确取代 ADR 0001：消费者改为轮询重试"
}
```

`superseded_by` 也可以直接写已有记忆的 ID。工具会在替代者的 `supersedes` 里自动记下被替代者的 ID。

#### `retire`

```json
{
  "action": "retire",
  "id": "r2m-0003",
  "note": "batcher 模块已移除，且没有替代决策"
}
```

#### 组合：创建并替代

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
      "scope": { "paths": ["src/executor.py", "src/notify.py"] },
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
      ]
    },
    {
      "action": "supersede",
      "id": "r2m-0001",
      "superseded_by": "n1",
      "note": "ADR 0002 明确取代 ADR 0001：消费者改为轮询重试"
    }
  ]
}
```

#### 空 `entries`

```json
{ "schema": 1, "plan_id": "6f1c9a2e7b3d4058", "entries": [] }
```

用于本次变更不需要任何记忆变动，但仍要推进基线的情况。

## 三、`apply` 成功输出

`apply` 成功后 `--format json` 返回：

```json
{
  "status": "committed",
  "baseline": { "from": "9f3c2a1…", "to": "a1b2c3d…" },
  "entries": {
    "total": 3,
    "created": 1,
    "revised": 0,
    "confirmed": 1,
    "needs_review": 0,
    "superseded": 1,
    "retired": 0
  },
  "writes": {
    "memory_files_written": 2,
    "memory_files_deleted": 0,
    "derived_files_written": 4,
    "total": 6
  },
  "mechanical_renames": [],
  "auto_needs_review": [],
  "untouched_memories": 2,
  "recovered": null
}
```

- “记忆写入数” = `memory_files_written + memory_files_deleted`。
- `derived_files_written` 统计 `index.md`、rules 与 `baseline.json`；内容没有变化的派生文件不写。
- `mechanical_renames`：本次自动执行的路径改写。
- `auto_needs_review`：会话没有处理、但仍为 `active` 的引用缺失记忆；工具自动把它们标为待复核。
- `untouched_memories`：本次没有发生任何动作、机械改名或自动待复核的记忆数。
- `recovered`：本次启动时前滚的中断提交；没有则为 `null`。
- `no-change` 计划下调用 `apply` 不写文件，`status` 为 `no-op`。

## 四、`apply` 校验失败的常见改法

`apply` 的任何一项校验失败都会整体拒绝，不写任何文件，退出码 1。按错误信息定位到条目后修改 `entries.json` 重试；不要绕过工具。

| 错误大意 | 原因 | 改法 |
|---|---|---|
| 计划已过期 / `plan_id` 不一致 | HEAD、基线、补充材料在 `plan` 之后变了，或记忆在 `plan` 之后被改动（另一个会话已 `apply`） | 重新运行 `plan`，基于新计划重写条目 |
| `no-change` 计划的 `entries` 必须为空 | 对无变更计划提交了条目 | 不要对 `no-change` 调用 `apply`；重新运行 `plan` |
| 缺少 `title` / `scope` / `decision` / `consequence` / `evidence` | 内容字段不完整 | 按上表补齐；`revise` 要写全量内容 |
| 字段超长 | `title` > 120 或 `decision`/`consequence` > 300 字符 | 精简措辞 |
| `scope.paths` 不匹配任何文件 | 路径写错、文件不在 HEAD、或指向受管路径 | 改成 HEAD 中真实存在的非受管文件 |
| `kind=recorded` 缺少 `quote` 或 `basis` | 已记录理由没有原文或出处 | 补原文和 `basis`；找不到原文就改 `inferred` |
| `kind=inferred` 不得带 `quote`/`basis` | 推断条目混入了原文或出处 | 删除这两个字段，把措辞改成“可能是因为……” |
| 引文在所引材料中找不到 | 引文被改写、材料没登记、或 `basis` 与证据不对应 | 逐字复制原文；确认材料在 `extra_inputs` 中；补上对应类型的证据 |
| 提交无法解析 / 不可达 | `ref` 太短、不是提交、或不是 HEAD 祖先 | 用 ≥ 7 位、HEAD 可达的完整/短 SHA |
| 文件在 HEAD 中不存在 | 引用了工作区文件、已删除文件或错误路径 | 先提交，再重新 `plan`；路径以 HEAD 为准 |
| 行号超出文件范围 | 抄了补丁行号或旧版本行号 | 以 HEAD 文件重新定位 |
| 测试 `symbol` 找不到 | 测试函数改名或写错 | 更新 `symbol`，或去掉 `symbol` 只留路径 |
| `scope.symbols` 中的符号找不到 | 符号写错、文件不在 HEAD，或限定名的某一段不存在 | 用 Grep（或 Bash 的 `grep`）在 `scope.paths` 匹配的 HEAD 文件中确认；改成真实存在的名字，或删掉该符号 |
| 补充材料未登记 / `input` 文件不存在 | 材料在 `plan` 之后才加入，或路径写错 | 把材料放入 `inputs/` 或用 `--extra`，重新 `plan`；`input` 必须照抄计划 `extra_inputs` 里的键（外部文件是绝对路径） |
| 记忆 `X` 的 scope 路径 `…` 在 HEAD 中匹配不到任何非受管文件 | 目录改名等让某条 `active` 记忆的适用范围失效，机械改名又改不了目录 glob | 对该记忆写 `revise`，把 `scope.paths` 改成新路径；确实无法确定新范围就写 `needs_review` |
| 动作只能作用于 active 或 needs_review 的记忆 | 对 `superseded` / `retired` 的记忆写了 `confirm` / `revise` / `needs_review` | 已替代或已停用的记忆不再处理；需要新的现行决策就 `create` |
| 提交 `ref` 不是真实提交 SHA 的前缀 | 写了形似十六进制的分支名或标签名 | 用提交的真实 SHA（≥ 7 位），不要用引用名 |
| 标题与本次其他 `create` 重复 | 同一批里两条记忆题目相同 | 合并成一条，或改掉其中一个标题 |
| 缺少对某条记忆的处理 | `requires_action` 的记忆没有动作 | 为每个缺失 ID 补 `confirm`/`revise`/`needs_review`/`supersede`/`retire` |
| 同一记忆存在多个动作 | 一条记忆写了两个 entry | 合并为一个动作 |
| `ref` 重复或未定义 | 两个 `create` 用了同一 `ref`，或 `superseded_by` 指向不存在的 ID | 保证 `ref` 唯一；`superseded_by` 用本次 `ref` 或已有 ID |
| 标题与现有记忆重复 | 新建了已有标题的记忆 | 改用 `revise` 更新原条，或调整标题 |
| `supersede` 目标状态不允许 | 目标已是 `superseded` 或 `retired` | 选择现行或待复核的记忆 |
| `confirm` 的记忆仍有引用缺失 | 证据文件被删但未处理 | 先 `revise` 更新证据，或标 `needs_review` |
