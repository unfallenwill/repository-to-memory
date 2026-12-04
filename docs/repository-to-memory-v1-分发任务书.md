# `repository-to-memory` 二进制分发任务书

## 目标

安装技能的用户第一次在目标仓库运行 `/repository-to-memory` 时，由 `scripts/r2m` 自动从 GitHub Releases 下载与当前平台匹配的预编译 `r2m`，校验 SHA-256 后缓存并执行。用户机器上不需要 Rust/cargo，也不需要预装 `r2m`。

完成标准以“没有 cargo 的干净机器上首次运行成功”为准，不以“`scripts/install.sh` 能编译”为准。

## 现状

- 仓库 `unfallenwill/repository-to-memory` 已公开发布，当前版本 `0.1.0`。
- `SKILL.md` 的 `allowed-tools` 只允许调用 `${CLAUDE_SKILL_DIR}/scripts/r2m`，它是技能唯一的工具入口。
- `scripts/r2m` 目前依次查找 `R2M_BIN`、技能目录 `bin/r2m`、`PATH` 中的 `r2m`；都找不到就报错。
- `scripts/install.sh` 目前执行 `cargo build --release`，把产物放到 `bin/r2m`，要求 Rust 工具链。
- `bin/r2m` 与 `target/` 都在 `.gitignore` 中，不随仓库分发。
- `r2m` 已把 libgit2、zlib 静态链接进二进制；Linux 产物只依赖 libc/libgcc（`ldd` 中没有 libgit2/libssl/libz）。单文件分发可行。
- 技能目录可能位于只读位置（插件缓存、系统级安装），也可能随更新整体替换。下载产物必须放在用户缓存目录，不能写回技能目录。

## 参考实现

`unfallenwill/yifang` 已用同一模式分发 Go 二进制。实现时参考了它的脚本（参考副本不随仓库提交）：

| 文件 | 可复用的部分 |
|---|---|
| `install.sh` | 平台识别、`curl`/`wget` 二选一、`checksums.txt` 校验、解压、安装 |
| `launcher.sh` | 版本默认值、`YIFANG_VERSION` 覆盖、缓存目录、`.version` 标记、`exec` |
| `install.ps1` / `launcher.ps1` | Windows PowerShell 对应实现 |
| `release.yml` | tag `v*` 触发、`contents: write`、发布 Release |

改写清单：

- `REPO` → `unfallenwill/repository-to-memory`；
- 版本 → `v0.1.0`；
- 资产前缀 → `r2m_`，架构名用 `x86_64` / `aarch64`（与 Rust 目标三元组一致）；
- 缓存目录 → `repository-to-memory`；
- 环境变量前缀 → `R2M_`；
- 平台识别增加 Git Bash（`MINGW*` / `MSYS*` / `CYGWIN*`）→ `windows`。

`release.yml` 是 Go/goreleaser 流水线，Rust 项目需要替换构建步骤，只保留触发条件、权限和发布结构。参考脚本的用户可见文案是英文；本项目统一用中文（`DESIGN.md` §8），改写时一并翻译。yifang 仓库没有 LICENSE 文件；两个仓库同属一个 GitHub 账号，复制前由维护者确认许可；不想复制时按同一行为重写即可。

## 必须实现的行为

### 1. 发布流水线

新增 `.github/workflows/release.yml`：

- `push` tag `v*` 时构建并发布 GitHub Release；`workflow_dispatch` 只构建并上传 workflow artifacts，用于在打 tag 前验证构建矩阵；
- `permissions: contents: write`；
- 构建目标与资产名必须完全一致：

| 目标 | 资产 |
|---|---|
| `x86_64-unknown-linux-musl` | `r2m_linux_x86_64.tar.gz` |
| `aarch64-unknown-linux-musl` | `r2m_linux_aarch64.tar.gz` |
| `x86_64-apple-darwin` | `r2m_darwin_x86_64.tar.gz` |
| `aarch64-apple-darwin` | `r2m_darwin_aarch64.tar.gz` |
| `x86_64-pc-windows-msvc` | `r2m_windows_x86_64.zip` |

- 每个压缩包根部是 `r2m`（Windows 为 `r2m.exe`），tar 包保留可执行位；
- 发布 `checksums.txt`，`sha256sum` 格式（`<hex>  <asset>`），覆盖全部资产；
- 构建使用 `--locked`；每次构建后至少运行一次 `r2m --version` 验证产物能启动。能原生运行的平台必须实际运行；跨平台构建至少用 `file` 确认架构；
- 发布前校验 tag 与 `Cargo.toml` 的版本一致，不一致则失败；
- 不要求代码签名、公证或 SBOM。

Linux 用 musl 静态链接，避免用户机器的 glibc 版本差异。macOS 两个架构可以都从 `macos-14` 交叉构建；Windows 用 `windows-latest` 原生构建。aarch64 Linux 可用 `cross`（Docker）或等价方案。实现方式不限，验收只要求资产存在、架构正确、可运行。

### 2. 启动器 `scripts/r2m`

这是技能唯一入口。重写为 POSIX `sh`（不要用 bash 数组、`[[ ]]`、`BASH_SOURCE`），按以下顺序解析：

1. `R2M_BIN` 非空：直接执行；文件不存在或不可执行则报错，不下载。
2. `<技能目录>/bin/r2m` 可执行：执行（开发者构建，仅开发机存在）。
3. 缓存中有目标版本且完整：执行。
4. 否则下载、校验、安装到缓存，再执行。
5. 任何一步失败：中文错误写到 stderr，非零退出。不要回退到 `cargo build`，也不要手写 git 命令。

不再使用 `PATH` 中的 `r2m`。需要指定已有二进制时用 `R2M_BIN`。

**版本。**

- 脚本内嵌 `DEFAULT_VERSION="v0.1.0"`，必须与 `Cargo.toml` 的版本一致；
- `R2M_VERSION` 可覆盖，接受 `0.1.0` 和 `v0.1.0` 两种写法；
- 版本字符串只允许 `[0-9A-Za-z._-]`，且不能是 `.` 或 `..`、不能包含路径分隔符，防止通过 `R2M_VERSION` 构造目录逃逸。

**缓存。**

- 根目录：`R2M_CACHE_DIR`，否则 `${XDG_CACHE_HOME:-$HOME/.cache}/repository-to-memory`；
- 按版本隔离，例如 `<root>/<version>/r2m`，同目录写 `.complete` 标记，只有标记存在才视为安装完成；
- 下载和解压在 `<root>` 下的临时目录进行，校验通过后整体 `mv` 到版本目录，最后写 `.complete`；
- 中途失败或被中断不能留下可执行的半成品；两次并发首次运行最终都要得到完整、可执行的二进制；
- `HOME`、`XDG_CACHE_HOME`、`R2M_CACHE_DIR` 都不可用时明确报错，不要落到共享的 `/tmp`。

**平台识别。**

| `uname -s` | `uname -m` | 资产 |
|---|---|---|
| `Linux` | `x86_64` / `amd64` | `r2m_linux_x86_64.tar.gz` |
| `Linux` | `aarch64` / `arm64` | `r2m_linux_aarch64.tar.gz` |
| `Darwin` | `x86_64` / `amd64` | `r2m_darwin_x86_64.tar.gz` |
| `Darwin` | `aarch64` / `arm64` | `r2m_darwin_aarch64.tar.gz` |
| `MINGW*` / `MSYS*` / `CYGWIN*` | `x86_64` / `amd64` | `r2m_windows_x86_64.zip` |

其他组合明确报“不支持的平台”，列出支持范围，不尝试下载。

**下载与校验。**

- 基地址：`R2M_RELEASE_BASE_URL`，默认 `https://github.com/unfallenwill/repository-to-memory/releases/download`；
- 下载 `$base/$version/<asset>` 与 `$base/$version/checksums.txt`；
- `curl -fsSL` 或 `wget -q`，两者都没有则报错；
- `sha256sum` 或 `shasum -a 256`，两者都没有则报错；不允许跳过校验；
- `checksums.txt` 中必须能找到该资产的 SHA-256，找不到即失败；解析时去掉 `\r`，按文件名精确匹配；
- 解压只取压缩包根部的 `r2m` / `r2m.exe`，`chmod +x` 后再执行；
- 校验失败时删除下载内容，不把任何东西放进版本目录。

**环境变量。**

| 变量 | 作用 |
|---|---|
| `R2M_BIN` | 指定已有二进制，设置后不下载 |
| `R2M_VERSION` | 选择 Release 版本，默认 `v0.1.0` |
| `R2M_CACHE_DIR` | 缓存根目录 |
| `R2M_RELEASE_BASE_URL` | 镜像或测试服务器地址 |
| `R2M_NO_DOWNLOAD` | 设为 `1` 时禁止下载；缓存缺失直接报错 |

**输出。**

安装器的进度和信息一律写 stderr，stdout 留给 `r2m` 本身，避免污染 `plan` / `apply --format json` 的输出。不要求交互确认，Claude Code 的 Bash 没有 TTY。

### 3. 安装脚本与开发者构建

- `scripts/install.sh` 改为下载安装器：可选参数为版本；默认安装到缓存；进度和结果写 stderr。启动器必须复用它，不要在 `scripts/r2m` 里再写一份下载逻辑。
- 新增 `scripts/build.sh`：`cargo build --release --locked`，复制到 `bin/r2m`，供开发和验收使用。
- 更新所有旧引用：
  - `SKILL.md` 中“找不到 r2m 就运行 install.sh（需要 cargo）”的说明；
  - `README.md` 的安装、环境要求、使用、样例、开发各节；
  - `examples/acceptance/run.sh` 与 `evals/run.py` 中“先运行 scripts/install.sh 构建 bin/r2m”的提示，改为 `scripts/build.sh`；
  - `docs/DESIGN.md` 的目录树和安装说明。
- Windows 原生 PowerShell 启动器（`scripts/r2m.ps1`、`scripts/install.ps1`）可作为可选项复制 yifang 的实现；Claude Code 在 Windows 上通过 Git Bash 运行 `scripts/r2m`，这是必须支持的路径。PowerShell 版本不计入验收。

### 4. 版本与发布

- `Cargo.toml` 保持 `0.1.0`，`DEFAULT_VERSION` 为 `v0.1.0`，发布 tag 为 `v0.1.0`；
- 发布流程：修改版本 → 提交 → 打 tag `v0.1.0` → 推送 tag → CI 产出 5 个资产和 `checksums.txt` → 在无 cargo 的环境用真实网络验证；
- 已发布的 tag 和资产不可移动；出问题发布新的 patch 版本并更新 `DEFAULT_VERSION`，不要覆盖旧资产；
- 打 tag、推送、创建 Release 属于对外发布动作，执行者先完成实现和本地测试，**得到用户明确授权后再执行**。

### 5. 文档

- `README.md`：安装改为“克隆/复制技能目录后直接使用，首次运行自动下载”；明确不需要 Rust 工具链；首次下载需要 `curl` 或 `wget`、`tar`/`unzip`、SHA-256 工具；说明缓存位置、清理方法、镜像与离线用法；开发构建改用 `scripts/build.sh`；
- `SKILL.md`：工具段说明首次调用会自动下载；下载失败时报告安装器错误并停止，不要让用户安装 Rust，也不要自行调用 cargo 或 curl；Windows 使用 Git Bash；
- `docs/DESIGN.md`：更新 §1.1 的脚本说明和安装段；新增“二进制分发”一节，写清资产命名、缓存、版本、环境变量、失败模式和安全边界（DESIGN 是契约，不能与实现不符）；

### 6. 测试与 CI

新增 `scripts/test-distribution.sh`，用本地 HTTP 服务模拟 Releases，不访问外网：

1. 构造假资产：一个打印自身参数的 `r2m` shell 脚本，按宿主平台打成对应资产，生成正确的 `checksums.txt`；
2. 全新缓存、`R2M_RELEASE_BASE_URL=http://127.0.0.1:<port>`、`R2M_VERSION=v9.9.9`，首次调用应下载、校验并执行；stdout 只能有假二进制自己的输出；
3. 停掉 HTTP 服务后再次调用：命中缓存，正常执行，不发起下载；
4. 篡改资产：全新缓存，非零退出，stderr 说明校验失败，版本目录中没有可执行文件；
5. `R2M_NO_DOWNLOAD=1` 且缓存为空：非零退出，说明禁止下载；
6. `R2M_BIN` 指向假二进制：直接执行，不创建缓存；
7. 切换到另一个版本：重新下载，两个版本目录互不覆盖；
8. 可选：并发两次首次调用，最终二进制可执行、无残留临时文件。

新增 `.github/workflows/ci.yml`（push / pull_request）：`cargo test --locked`、`scripts/test-distribution.sh`、`scripts/build.sh` 后运行 `examples/acceptance/run.sh`（不带 `--with-claude`）。release workflow 的 `workflow_dispatch` 用于验证 5 个构建目标。

现有测试不能回归：`cargo test` 39 个通过，`examples/acceptance/run.sh` 通过。

## 验收标准

| # | 场景 | 通过条件 |
|---|---|---|
| 1 | 没有 cargo 的 Linux x86_64 机器，清空缓存，首次运行 | `scripts/r2m --version` 下载 `r2m_linux_x86_64.tar.gz`，校验通过，输出 `r2m 0.1.0`；`cargo` 不在 `PATH` 也不影响 |
| 2 | 同一缓存第二次运行，断网或停掉本地服务 | 直接使用缓存二进制，不发起下载 |
| 3 | 篡改资产或 `checksums.txt` | 非零退出，错误指出校验失败，缓存中没有该版本的可执行文件 |
| 4 | `R2M_NO_DOWNLOAD=1` 且缓存为空 | 非零退出，说明禁止下载，不发起网络请求 |
| 5 | `R2M_RELEASE_BASE_URL` 指向本地 HTTP 服务 | 从该地址下载并通过校验 |
| 6 | 切换 `R2M_VERSION` | 下载对应版本；切回旧版本时使用旧缓存，不串版本 |
| 7 | `R2M_BIN` 指向已有二进制 | 直接执行，不下载 |
| 8 | 开发者构建 | `scripts/build.sh` 产物 `bin/r2m` 可执行，启动器优先使用它 |
| 9 | 推送 tag `v0.1.0` | Release 含 5 个资产和 `checksums.txt`；Linux x86_64 与 Windows 资产能运行 `--version`；校验和与实际文件一致 |
| 10 | 现有功能 | `cargo test` 39 个通过；`examples/acceptance/run.sh` 通过 |

第 9 项需要推送 tag 和创建 Release；未获授权时，执行者用 `workflow_dispatch` 验证构建矩阵，并把第 9 项标记为“待维护者发布”。

## 非目标

- 不做 Homebrew、npm、`cargo install` 等包管理器分发；
- 不做自动升级检查（不请求“最新版本”）；只在版本标记不匹配时下载；
- 不做代码签名、公证、SBOM；
- 不把二进制提交进仓库；
- 不修改 `r2m` 的业务逻辑，除版本号和分发所需的构建配置外；
- 不要求原生 PowerShell 启动器；
- 未获授权不推送 tag、不创建 Release。

## 交付物

- `.github/workflows/release.yml`、`.github/workflows/ci.yml`
- `scripts/r2m`（重写）、`scripts/install.sh`（重写）、`scripts/build.sh`（新增）
- `scripts/test-distribution.sh`（新增）
- `README.md`、`SKILL.md`、`docs/DESIGN.md` 更新
- 可选：`scripts/r2m.ps1`、`scripts/install.ps1`
- `v0.1.0` 发布步骤记录（实际发布需授权）

## 风险与注意事项

- **写路径**：技能目录可能只读，缓存必须落在用户缓存目录；不要假设 `$CLAUDE_SKILL_DIR` 可写。
- **输出污染**：首次下载的提示必须走 stderr，否则 `apply --format json` 的 JSON 前面会混入文字，模型解析失败。
- **供应链**：校验和来自同一个 Release，能防传输损坏和误放，但不防 Release 被篡改；默认走 HTTPS 和官方 GitHub 地址，自定义镜像属于用户信任的输入。
- **版本漂移**：`DEFAULT_VERSION`、`Cargo.toml`、tag 三处必须一致，CI 要卡住不一致的发布。
- **网络受限环境**：必须能用 `R2M_RELEASE_BASE_URL` 指向镜像；离线环境用 `R2M_NO_DOWNLOAD=1` 配合预置缓存，错误信息要说明缺什么。
- **macOS Gatekeeper**：`curl` 下载的文件通常不带 quarantine 属性；不做签名和公证，README 说明即可。
