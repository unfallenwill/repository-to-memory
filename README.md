# repository-to-memory

从 Git 仓库提炼**设计理据记忆**的 Claude Code 技能。

代码能说明“在做什么”，却常常说不清“为什么必须这样”。后来的人做一次看似合理的优化——把通知挪到提交之前、去掉重试前的状态写入、调整 flush 与 ack 的顺序——就可能破坏团队有意为之的约束。`repository-to-memory` 把这些约束、理由、误改后果和证据提炼成仓库内的 Markdown 记忆，并通过 `.claude/rules/` 按文件路径自动加载，让之后的会话在评审和修改代码时先看到相关决策。

收录标准只有一条：这条信息能否帮助未来的维护者识别一个“看似合理、却会破坏既有约束”的改动。

## 快速开始

1. 安装技能（需要 Node.js 22.20+）：

   ```bash
   npx skills add -g unfallenwill/repository-to-memory -a claude-code
   ```

   `-g` 安装到用户级目录，所有项目可用；`-a claude-code` 指定安装给 Claude Code。仓库中只有一个技能 `repository-to-memory`，命令会自动选中。交互环境按提示确认安装方式即可；脚本或 CI 中可加 `-y` 跳过确认。

2. 重新打开 Claude Code 会话，让技能被发现。

3. 在目标 Git 仓库中运行：

   ```text
   /repository-to-memory
   ```

   目标仓库至少有一个提交；要提炼的改动需要先提交，未提交的工作区改动不会作为证据。

首次运行 `scripts/r2m` 会从 GitHub Releases 下载当前平台的 `r2m`，校验 SHA-256 后缓存。不需要 Rust 工具链。

## 一条记忆包含什么

- **适用范围**：哪些文件、符号受这条约束影响；
- **设计决策**：什么必须成立；
- **理由**：材料里明确写出的原因（`recorded`），或仅从实现推导的推测（`inferred`）；
- **误改后果**：改错时会发生什么；
- **证据**：提交、实现位置、测试、文档、Issue/PR/会话摘录。

记忆不是穷尽代码事实的文档，也不是代码评论。实现细节只作为证据。

## 安装

### 全局安装（推荐）

需要 Node.js 22.20+ 和网络访问 GitHub：

```bash
npx skills add -g unfallenwill/repository-to-memory -a claude-code
```

`skills` 会克隆仓库，把技能安装到 Claude Code 的全局技能目录 `~/.claude/skills/repository-to-memory`（安装时可选择复制或符号链接），所有项目可用。本仓库只有一个技能，安装器会自动选中；如果提示选择安装方式，按默认确认即可。非交互环境（脚本、CI）可加 `-y` 跳过确认：

```bash
npx skills add -g unfallenwill/repository-to-memory -a claude-code -y
```

安装后可以验证包装脚本能否启动：

```bash
~/.claude/skills/repository-to-memory/scripts/r2m --version
```

首次运行会下载二进制。安装或升级后重新打开 Claude Code 会话，让技能被发现。

### 项目安装

去掉 `-g`，把技能装进当前项目：

```bash
npx skills add unfallenwill/repository-to-memory -a claude-code
```

技能写入 `.claude/skills/repository-to-memory`，可随项目提交、与团队共享。项目安装会生成 `skills-lock.json`，建议一并提交；其他人克隆项目后运行 `npx skills install` 即可按锁文件恢复技能。

### 手动安装（没有 Node.js）

技能目录是自包含的，把仓库克隆到技能目录即可，不需要预先编译：

```bash
# 全局安装
git clone https://github.com/unfallenwill/repository-to-memory.git ~/.claude/skills/repository-to-memory

# 项目安装
git clone https://github.com/unfallenwill/repository-to-memory.git .claude/skills/repository-to-memory
```

手动安装不需要 Node.js。无论用哪种方式安装，完成后重新打开 Claude Code 会话。

## 环境要求

- 安装：Node.js 22.20+ 仅 `npx skills` 安装器需要；手动 `git clone` 不需要 Node.js。`npx skills add` 需要访问 GitHub。
- Claude Code（技能运行在当前会话中）；
- 首次下载需要 `curl` 或 `wget`、`tar`（Windows 的 zip 资产还需要 `unzip`）和 `sha256sum` 或 `shasum`，并能访问 GitHub Releases 或可用的 `R2M_RELEASE_BASE_URL` 镜像；
- 目标仓库是 Git 仓库，且至少有一个提交；运行验收样例还需要 Git 命令行；
- Bash，用于 `scripts/r2m` 和 `scripts/install.sh`；Windows 上通过 Git Bash 使用同一脚本；
- Rust 工具链仅在从源码开发或运行完整测试时需要；
- Python 3 仅在运行验收样例和分发测试时需要。

`scripts/r2m` 是唯一工具入口。它依次查找 `R2M_BIN` 环境变量、技能目录的 `bin/r2m`（开发者构建）、用户缓存中的对应版本；缓存缺失时自动下载。已有预编译二进制时可以用 `R2M_BIN=/path/to/r2m` 指定，设置后不会下载。下文用 `r2m` 代指这个包装脚本。

## 二进制分发与缓存

- 缓存位置：`R2M_CACHE_DIR`，否则 `${XDG_CACHE_HOME:-$HOME/.cache}/repository-to-memory/<version>/`。删除该目录即可强制重新下载。
- `R2M_VERSION`：选择 Release 版本，默认是技能内置的 `v0.2.0`。升级技能后如果内置版本变化，会自动下载新版本，旧版本缓存保留。
- `R2M_RELEASE_BASE_URL`：镜像或代理地址，默认 `https://github.com/unfallenwill/repository-to-memory/releases/download`。
- `R2M_NO_DOWNLOAD=1`：禁止下载；缓存缺失时直接报错。离线环境可以先在联网机器上运行 `scripts/install.sh`，把缓存目录复制到目标机器，再设置 `R2M_CACHE_DIR` 指向它。
- 下载的资产必须通过 `checksums.txt` 的 SHA-256 校验才会被执行。校验失败、平台不支持或网络失败都会报错并停止，不会退回源码编译。

## 在目标仓库使用

先提交要提炼的改动——记忆只基于已提交快照，工作区未提交的改动不会被当作证据。然后在目标仓库中运行：

```text
/repository-to-memory
```

携带参数：

```text
/repository-to-memory --scope 'src/**' --scope 'lib/**' --extra /tmp/issue-12.md
```

- `--scope <glob>`：可重复。只限制“尚未找过记忆”的文件发现范围；增量运行中的变更文件始终会被处理，因此 `--scope` 必须包含全部变更文件，否则 `plan` 报错。首次运行大仓库时，技能会按未覆盖文件的工作单元自动分多次处理。
- `--extra <文件>`：可重复。登记额外的补充材料（Issue、PR、历史会话摘录等），供 `issue` / `pr` / `session` 证据引用。放在 `.claude/repository-to-memory/inputs/` 下的文件会被自动登记。

不带参数时，按基线做全量或增量提炼。

一次运行：

1. `r2m plan` 计算增量、校验引用、写出计划；
2. 当前 Claude Code 会话读取计划中的提交、补丁、受影响记忆，并打开实际源码、测试和文档；
3. 会话把结果写入 `entries.json`；
4. `r2m apply` 校验并原子写入记忆、索引、rules 和基线；
5. 会话报告条目数、写入数、自动改名、自动待复核、未触及记忆数和基线变化。

写完 `entries.json` 后可以先试运行：

```bash
r2m apply --dry-run
```

它执行与 `apply` 相同的校验（含受管路径的符号链接检查），报告将写入多少文件，但不写文件、不推进基线。存在未完成的提交时会拒绝运行；先执行 `r2m recover` 或正常 `apply` 完成恢复，再重新运行 `r2m plan`。

## 工具会在目标仓库写什么

```text
.claude/
├── rules/
│   ├── repository-to-memory.md          # 常驻入口，无 paths，每次会话加载
│   └── r2m-0001.md                      # 每条现行/待复核记忆一个，文件名即记忆 ID，按 paths 自动加载
└── repository-to-memory/
    ├── baseline.json                    # 上次成功基线
    ├── memory/
    │   ├── index.md                     # 索引
    │   └── <id>-<slug>.md               # 每条记忆一个文件
    ├── inputs/                          # 用户提供的补充材料
    └── work/                            # 运行中间产物，自带 .gitignore（内容为 *）
        ├── plan.json  entries.json  diff.patch  history.jsonl
        ├── staging/
        └── commit.json                  # 提交日志；存在即表示已过提交点
```

- `rules/`、`memory/`、`baseline.json` 由 `r2m apply` 生成，不要手改。
- `work/` 是临时目录，不需要提交。
- 工具不会自动 `git commit`。建议把 `.claude/rules/`、`.claude/repository-to-memory/memory/`、`.claude/repository-to-memory/baseline.json` 提交进仓库，让团队和后续会话共享；`inputs/` 是否提交按材料敏感性决定。

## 后续会话如何找到相关决策

- 每次会话加载 `.claude/rules/repository-to-memory.md`，知道记忆存在。
- 会话触及某个文件时，匹配 `scope.paths` 的 `.claude/rules/<id>.md`（如 `r2m-0001.md`）自动加载，给出该范围的决策、误改后果和证据摘要。
- 需要完整证据时，打开 `.claude/repository-to-memory/memory/<id>-<slug>.md`。
- 全局浏览读 `.claude/repository-to-memory/memory/index.md`；按路径查询可用：

```bash
# 全局安装
~/.claude/skills/repository-to-memory/scripts/r2m lookup src/pipeline.py

# 项目安装
.claude/skills/repository-to-memory/scripts/r2m lookup src/pipeline.py
```

- 读取时注意理由依据：**已记录**是材料里写明的原因；**推断**不是团队声明，引用时要说明。**待复核**的条目在引用前先核实；**已替代**和**已停用**的条目不再进入现行建议。

## 增量更新与中断恢复

- 第二次运行比较上次成功基线（`baseline.json` 的 `head`）与当前 `HEAD`，只处理期间的提交、文件增删改名、测试/文档变化和补充材料变化。
- 文件改名沿用原记忆条目，证据和 `scope` 指向新路径，不新建；无关模块的记忆不需要重新提炼，文件保持不变。
- 新证据可修订已有记忆；决策被取代时新建记忆并把旧条标为已替代；依据消失时标为待复核或停用。
- 同样输入再运行一次会报告“无变更”：提炼条目数 0，记忆写入数 0，记忆、索引、rules 和基线逐字节不变。
- 写入采用“staging → commit.json → 前滚 → baseline.json”的提交协议。任何命令启动时都会自动前滚未完成的提交（也可手动运行 `r2m recover`）；中断后重试从上次成功基线继续，最终条目无遗漏、无重复。
- 同一仓库同一时刻只允许一个 `r2m` 进程：所有子命令启动时对 `work/lock` 取排他锁，其他进程先等待，约 30 秒后报“另一个 r2m 进程正在运行”。并发的 `apply` 因此串行化，后取得锁的一方会因计划已过期被拒绝，不会互相覆盖。
- 历史改写导致基线无法比较时，`plan` 报 `rebuild` 并说明原因（基线提交丢失、不在 HEAD 祖先链上或 schema 升级）。此时按首次运行处理：基线重置，现有记忆全部进入待处理列表，逐条复核或修订。
- `r2m status` 查看基线、HEAD、现行记忆数、待处理项、是否有中断的提交以及工作区是否脏；`r2m verify` 校验引用、索引和 rules 是否同步。

## 验收样例与验收脚本

`examples/sample-repo/build.sh` 用固定作者和固定提交时间生成可复现的 Git 样例，提交 SHA 稳定：

```bash
# decided 变体：pipeline、retry、batcher 三条记忆的完整历史
examples/sample-repo/build.sh /tmp/r2m-sample init --variant decided

# order-only 变体：只有实现顺序，没有测试、ADR 或说明
examples/sample-repo/build.sh /tmp/r2m-sample init --variant order-only

# 每次 advance 追加下一阶段：第一次 rename，第二次 superseded
examples/sample-repo/build.sh /tmp/r2m-sample advance
```

样例用 Python 标准库和 `unittest`，在样例仓库根目录运行：

```bash
cd /tmp/r2m-sample
python3 -m unittest discover -s tests
```

先运行 `scripts/build.sh` 构建开发版工具（或让首次运行自动下载 Release），然后可以在样例仓库中启动 Claude Code 并执行 `/repository-to-memory`，观察首次提炼、再次运行无变更、改名和取代四个阶段。

`examples/acceptance/` 提供验收脚本与 fixture，覆盖任务书的四个场景：新会话识别通知顺序约束、同一输入连续运行、改名与决策取代、中断后重试。中断场景通过 `R2M_FAULT=stage|commit-point|roll-forward|baseline` 在四个崩溃点注入故障，重试后与未中断的运行比较。构建好工具后运行 `examples/acceptance/run.sh`；默认跑确定性场景，加 `--with-claude` 再跑需要 Claude Code 的评审场景。脚本会自行创建临时样例并断言预期结果。用 `R2M_BIN=/path/to/r2m` 指定二进制，`KEEP=1` 保留临时目录便于排查。

## 开发

```bash
cargo build                    # 调试构建
cargo test                     # 单元测试与集成测试
scripts/build.sh               # release 构建，产物到 bin/r2m
scripts/test-distribution.sh   # 用本地 HTTP 服务验证下载、校验与缓存
```

集成测试用 `git2` 在临时目录造仓库，覆盖无变更、纯改名、非纯改名、取代、引用缺失自动待复核、故障注入和引用校验失败。验收脚本在 `examples/acceptance/`，样例生成器在 `examples/sample-repo/`。

发布预编译二进制、打 tag 和创建 Release 的完整步骤见 `docs/RELEASE.md`；这些动作需要维护者授权。

## 已知限制

- 仅支持 Claude Code 技能体系；语义提炼依赖当前会话，工具本身不调用任何模型。
- 首次使用需要联网下载 `r2m`；离线安装和镜像配置见「二进制分发与缓存」。
- 预编译资产目前覆盖 Linux x86_64/aarch64、macOS x86_64/arm64、Windows x86_64（Git Bash）；其他平台需要从源码构建。
- 只处理已提交快照。工作区有未提交改动时会告警，这些改动不进入记忆。
- 非 UTF-8 路径会被跳过并告警。
- 首次运行大型仓库需要分单元处理：未覆盖文件超过约 150 个或 400 KB 时，技能按 `uncovered.work_units` 逐个 `--scope` 运行；每个单元单独 `plan → 提炼 → apply`。
- `scope.symbols` 中新建或修订记忆写出的每个符号，都必须能在 `scope.paths` 匹配到的 HEAD 文件内容里找到，否则 `apply` 以退出码 1 拒绝整份条目、不写文件；已有记忆的符号消失时，`plan` 只告警。
- `recorded` 理由要求逐字引文。团队只在口头或聊天中解释过、没有留下文字材料时，只能标为推断或待复核。
- 历史改写会触发基线重建；重建后需要重新复核现有记忆。
- V1 一条记忆承载一个决策。高度耦合的多个约束应拆成多条，或只记录最关键、最容易误改的那条。
- 记忆是辅助，不替代测试和人工评审；它帮助发现“看起来合理”的破坏性改动，不保证覆盖所有设计意图。
