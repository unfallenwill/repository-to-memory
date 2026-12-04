# README 重构任务书：npx skills 安装路径

## 1. 产出与使用者

产出一份重构后的仓库根目录 `README.md`。主要读者是第一次接触本仓库的 Claude Code 用户：他们应当能在几分钟内完成安装，并在任意目标仓库中运行 `/repository-to-memory`。

次要读者是只想在单个项目内共享技能的用户，以及没有 Node.js 或需要离线安装的用户。

## 2. 目标

1. 把 `npx skills add -g unfallenwill/repository-to-memory -a claude-code` 确立为**首选安装方式**，并解释每条参数的含义和安装结果。
2. 让读者安装后能正确调用技能，知道目标仓库需要满足什么前提。
3. 保留现有文档中仍然正确、且读者需要的使用说明；只重排和改写，不丢失关键限制。
4. 不虚构 CLI 参数、安装路径或运行行为。

## 3. 已核实的事实（写作依据）

- `npx skills` 属于 `skills` CLI（Vercel Labs），要求 **Node.js 22.20 或更高版本**。
- `-g, --global`：安装到用户目录；对 Claude Code 是 `~/.claude/skills/`。
- `-a, --agent claude-code`：指定安装目标为 Claude Code。
- 本仓库根目录只有一个技能 `repository-to-memory`（`SKILL.md` frontmatter 的 `name`），因此上述命令不需要 `--skill`；`npx skills add unfallenwill/repository-to-memory --list` 已验证只发现这一个技能。
- 在一次性 HOME 中实际执行 `npx skills add -g unfallenwill/repository-to-memory -a claude-code -y`，结果安装到 `~/.claude/skills/repository-to-memory`，为完整仓库副本，`SKILL.md`、`scripts/`、`references/` 均在。
- 非交互环境可加 `-y` 跳过确认；交互环境按提示确认即可。
- 项目级安装（去掉 `-g`）写入 `./.claude/skills/repository-to-memory`，并生成 `skills-lock.json`；该文件可提交，其他机器可用 `npx skills install` 恢复。
- 手动安装仍然可行：把仓库克隆到 `~/.claude/skills/repository-to-memory` 或项目内 `.claude/skills/repository-to-memory`。
- 技能运行不需要 Node.js；首次运行 `scripts/r2m` 会从 GitHub Releases 下载匹配平台的二进制，校验 SHA-256，不需要 Rust 工具链。
- 目标仓库必须是 Git 仓库且至少有一个提交；要提炼的改动必须先提交，工作区改动不会作为证据。

## 4. 范围

### 要做

- 重构 `README.md` 的章节顺序和安装章节。
- 在开头增加“快速开始”，覆盖安装、重新加载 Claude Code、在目标仓库运行 `/repository-to-memory`。
- 把安装拆成：全局安装（主）、项目安装、手动 `git clone`（无 Node.js 的替代）。
- 更新“环境要求”，明确 Node.js 只是 npx 安装器的要求。
- 更新“后续会话如何找到相关决策”中的工具路径示例，同时给出全局安装和项目安装两种路径。
- 保持全文中文，命令可直接复制执行。

### 不做

- 不修改任何代码、脚本、`SKILL.md`、`docs/DESIGN.md` 或其他文档。
- 不新增未经验证的 `skills` CLI 子命令、参数或缓存路径说明。
- 不删除现有 README 中仍然有效的限制说明（离线、平台、未提交改动、重建、符号校验、引文逐字要求等）。
- 不把安装说明写成需要 Rust、cargo 或手动编译。

## 5. 建议结构

1. 标题与一句话定位。
2. 问题背景与收录标准（保留现有内容）。
3. **快速开始**：安装命令 → 重新打开会话 → 目标仓库运行技能。
4. 一条记忆包含什么（保留）。
5. 安装：全局安装 → 项目安装 → 手动安装；安装后验证。
6. 环境要求（补充 Node.js 说明，保留其余要求）。
7. 二进制分发与缓存（保留）。
8. 在目标仓库使用（保留，含参数说明与一次运行的步骤）。
9. 工具会在目标仓库写什么（保留）。
10. 后续会话如何找到相关决策（更新路径示例）。
11. 增量更新与中断恢复（保留）。
12. 验收样例与验收脚本（保留）。
13. 开发（保留）。
14. 已知限制（保留）。

## 6. 验收标准

审阅者应当能在 README 中直接观察到：

- [ ] 第一条安装命令逐字为 `npx skills add -g unfallenwill/repository-to-memory -a claude-code`。
- [ ] 安装章节写明 Node.js 22.20+ 前提、全局安装目录 `~/.claude/skills/repository-to-memory`、安装后需重新打开 Claude Code 会话。
- [ ] 明确说明安装后在目标仓库运行 `/repository-to-memory`，且目标仓库必须是至少有一个提交的 Git 仓库。
- [ ] 保留项目级安装（去掉 `-g`）和手动 `git clone` 两种替代方式，不与 npx 主路径矛盾。
- [ ] 不出现“必须手动复制/克隆整个目录才能安装”这类与 npx 主路径冲突的表述。
- [ ] 原有“记忆包含什么 / 在目标仓库使用 / 工具写什么 / 后续会话 / 增量与恢复 / 验收 / 开发 / 已知限制”的信息仍可找到，关键限制未被删减。
- [ ] 安装章节不要求 Rust、cargo 或手动编译；Node.js 只被描述为 `npx skills` 安装器的要求。
- [ ] 所有命令块可直接复制执行，路径与引号正确。

## 7. 交付物

- 重构后的 `README.md`。
- 一段变更说明：列出重排和改写的章节、保留的内容，以及无法验证因而未写入的内容。
