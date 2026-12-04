# r2m apply --dry-run 任务书

## 1. 产出与使用者

为 `r2m apply` 增加只读试运行开关 `--dry-run`，产出可发布的新版本源码、测试与文档。

使用者是运行 `/repository-to-memory` 的会话：写完 `entries.json` 后，可以先试运行，确认计划未过期、条目能通过全部校验、将写入哪些文件，再正式 `apply`。维护者也可以用它在不改变仓库状态的前提下排查条目错误。

## 2. 目标

1. 命令行形状固定为 `r2m apply --dry-run`，作为 `apply` 的布尔开关，不新增顶层子命令。
2. dry-run 执行与 `apply` 相同的校验，输出将发生的变更，但**不写任何文件、不推进基线**。
3. 保持现有 `apply` 行为完全不变；不带 `--dry-run` 时逐字节与现在一致。
4. 文档与测试覆盖新开关。

## 3. 已核实的现状

- `run_apply` 目前一进入就调用 `acquire_work_lock`（会创建/写入 `work/lock`）和 `recover_if_present`（会前滚 `work/commit.json`、清理 staging），然后读取 `plan.json` 与 `entries.json`，校验，计算写入，最后调用 `commit`（`src/apply.rs:33-37`、`src/apply.rs:478`）。
- `ApplyOptions` 只有 `repo`、`entries`、`plan`（`src/apply.rs:17-21`）。
- `ApplyOutput` 的 `status` 目前为 `"committed"` 或 `"no-op"`；`writes` 是实际写入计数（`src/model.rs:547-556`）。
- `apply_text` 根据 `status` 输出“已提交”或“无操作”（`src/main.rs:382-390`）。
- 错误退出码：校验失败 `1`，用法/环境错误 `2`（`src/error.rs:42-48`）。
- 中断提交以 `work/commit.json` 的存在为准（`src/transaction.rs:19`、`src/transaction.rs:198-218`）。

## 4. 行为规格

### 4.1 命令行

```bash
r2m apply --dry-run [--entries FILE] [--plan FILE]
```

- `--dry-run` 是 `apply` 的开关，帮助文本写清“只校验并报告将写入的内容，不写文件、不推进基线”。
- `ApplyOptions` 增加 `dry_run: bool`。

### 4.2 只读约束

dry-run 必须做到零写入：

- 不获取 `work/lock`（当前取锁会创建或写入该文件）。
- 不调用 `recover_if_present`（当前实现会前滚 `commit.json` 并清理 staging）。
- 不写 `work/staging`、`work/commit.json`、`memory/**`、`index.md`、`rules/**`、`baseline.json`。
- 返回值中的 `recovered` 恒为 `null`。

### 4.3 遇到中断提交

如果 `work/commit.json` 存在，dry-run 不能前滚（前滚是写操作），直接以用法错误退出：

- 退出码 `2`；
- 错误信息包含“存在未完成的提交”并提示先运行 `r2m recover` 或 `r2m apply`；
- `commit.json` 保持原样，不做任何清理。

### 4.4 校验与输出

dry-run 通过时，执行与 `apply` 相同的全部检查，包括：

- 计划未过期：HEAD、baseline 字段、`state_digest`、`extra_inputs`、`plan_id`；
- `no-change` 计划的 entries 必须为空；
- entries 字段、动作、ID/ref、标题重复；
- `requires_action` 覆盖；
- 证据可定位、`recorded` 引文逐字存在、`inferred` 不带 quote/basis；
- `scope.paths` 与 `scope.symbols`；
- 提交前 active 记忆的 scope 兜底。

输出：

- `status` 为 `"dry-run"`（包括 `plan.status == "no-change"` 的情况）。
- `writes` 填“将写入”的计数，语义由 `status` 区分；不新增字段。
- `baseline.from` / `baseline.to`、`entries`、`mechanical_renames`、`auto_needs_review`、`untouched_memories` 与真实 `apply` 的计算一致。
- 文本输出标题为“提交状态：试运行（dry-run，未写入任何文件）”，计数使用“将写入 / 将删除”的措辞。
- 校验通过退出 `0`；校验失败与 `apply` 同样退出 `1`；用法/环境错误退出 `2`。

### 4.5 真实 apply 不受影响

- 不带 `--dry-run` 时，代码路径、输出、写入与当前实现完全一致。
- dry-run 不消耗计划：同一 `plan.json` 在 dry-run 之后仍可被真实 `apply` 使用（前提是没有其他写入改变 HEAD 或记忆状态）。

## 5. 改动范围

### 代码

- `src/apply.rs`：`ApplyOptions` 增加 `dry_run`；跳过锁与恢复；识别 `commit.json`；在 `commit` 前返回 dry-run 输出。
- `src/main.rs`：`Apply` 子命令增加 `--dry-run`；`apply_text` 支持 `"dry-run"`。
- `src/model.rs`：无需改结构；`status` 继续使用字符串。
- `src/transaction.rs`：复用 `commit_file` 判断中断提交，不改提交协议。

### 测试

- `tests/support/mod.rs`：增加 `apply_dry_run(root)` 辅助函数。
- 新增 `tests/dry_run.rs`，至少覆盖：
  1. 合法 entries：退出 0、`status == "dry-run"`、记忆/rules/baseline 逐字节不变、未创建 `work/lock`；随后真实 `apply` 仍成功。
  2. 非法 entries（例如引文不匹配）：退出 1、错误与 `apply` 一致、不写文件。
  3. 存在 `work/commit.json`：退出 2、提示未完成提交、`commit.json` 保持不变。
  4. `no-change` 计划 + 空 entries：退出 0、`status == "dry-run"`、`writes.total == 0`、状态不变。

### 文档

- `docs/DESIGN.md`：CLI 表加入 `--dry-run`；在 §5 说明只读、拒绝中断提交、输出状态。
- `README.md`：在“在目标仓库使用”的一次运行步骤中补充可选的试运行命令与限制。
- `SKILL.md`：第 4 步说明可先运行 `r2m apply --dry-run` 自查，再正式 `apply`。

## 6. 不做

- 不新增 `r2m dry-run` 顶层子命令。
- 不改变不带 `--dry-run` 的 `apply` 语义、输出或写入顺序。
- 不在 dry-run 中前滚、清理 staging 或创建锁文件。
- 不提升版本号、不发布 Release。
- 不修改验收样例或评测框架。

## 7. 验收标准

审阅者可以观察到：

- [ ] `r2m apply --dry-run` 在合法输入上退出 `0`，输出 `status: "dry-run"`。
- [ ] dry-run 前后 `memory/`、`rules/`、`baseline.json` 逐字节一致；不生成 `work/lock`、`work/staging`、`work/commit.json`。
- [ ] dry-run 后真实 `r2m apply` 仍能成功，结果与只跑一次 `apply` 相同。
- [ ] 非法输入退出 `1`，错误信息与 `apply` 一致，且不写文件。
- [ ] 存在 `work/commit.json` 时退出 `2`，提示先运行 `r2m recover` 或 `r2m apply`，不改动该文件。
- [ ] `no-change` 计划下 dry-run 退出 `0`，`status: "dry-run"`，`writes.total == 0`。
- [ ] 不带 `--dry-run` 的现有测试全部通过。
- [ ] 新增测试在 `cargo test` 中通过。
