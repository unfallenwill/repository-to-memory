# 发布步骤记录：v0.1.0

这份记录说明如何把仓库里的实现发布成 GitHub Release，让没有 Rust 工具链的用户在首次运行
`scripts/r2m` 时自动下载对应平台的二进制。**打 tag、推送 tag、创建 Release 都是对外发布动作，
执行前必须得到维护者明确授权。**

## 0. 发布物清单

一次 `v0.1.0` 发布包含 5 个平台资产和 1 个校验文件：

| 资产 | 平台 | 构建方式 |
|---|---|---|
| `r2m_linux_x86_64.tar.gz` | Linux x86_64（静态 musl） | 原生构建 |
| `r2m_linux_aarch64.tar.gz` | Linux aarch64（静态 musl） | `cross` |
| `r2m_darwin_x86_64.tar.gz` | macOS Intel | 原生构建 |
| `r2m_darwin_aarch64.tar.gz` | macOS Apple Silicon | 原生构建 |
| `r2m_windows_x86_64.zip` | Windows x86_64 | 原生构建 |
| `checksums.txt` | 以上 5 个文件的 SHA-256 | `sha256sum` 格式 |

## 1. 发布前本地检查

在仓库根目录执行，全部通过才进入发布：

```bash
cargo fmt --all -- --check
cargo test --locked
bash scripts/test-distribution.sh
bash scripts/build.sh
bash examples/acceptance/run.sh
```

可选但推荐：用 actionlint 检查 workflow 语法；在 Docker 里复现 Linux x86_64 musl 构建：

```bash
docker run --rm -v "$PWD":/src:ro -w /tmp rust:1.98-bookworm bash -c '
  set -euo pipefail
  apt-get update -qq && apt-get install -y -qq musl-tools file >/dev/null
  mkdir -p /tmp/src && tar -C /src --exclude=target --exclude=bin --exclude=.git -cf - . | tar -C /tmp/src -xf -
  cd /tmp/src
  rustup target add x86_64-unknown-linux-musl >/dev/null
  # 只指定 C 依赖的编译器；不要设置 CARGO_TARGET_..._LINKER=musl-gcc，
  # 那会产出依赖 /lib/ld-musl-x86_64.so.1 的动态二进制，运行时段错误。
  CC_x86_64_unknown_linux_musl=musl-gcc \
    cargo build --release --locked --target x86_64-unknown-linux-musl
  file target/x86_64-unknown-linux-musl/release/r2m
  ./target/x86_64-unknown-linux-musl/release/r2m --version
'
```

预期：`file` 显示 `ELF ... static-pie linked`（`ldd` 报告 `statically linked`），版本输出 `r2m 0.1.0`。

## 2. 版本一致性

三处必须一致，CI 的 `validate` job 会卡住不一致的发布：

```bash
grep '^version' Cargo.toml                       # version = "0.1.0"
grep 'DEFAULT_VERSION=' scripts/r2m              # v0.1.0
grep 'DEFAULT_VERSION=' scripts/install.sh       # v0.1.0
```

发布 tag 为 `v0.1.0`（带 `v` 前缀）。

## 3. 推送代码（需授权）

确认工作区只包含本次要发布的改动，然后提交并推送 `main`：

```bash
git status
git add -A
git commit -m "feat: binary distribution for r2m"
git push origin main
```

## 4. 先验证构建矩阵（可选，推荐）

在打 tag 前，用 `workflow_dispatch` 跑一次完整构建矩阵。这一步只上传 workflow artifacts，不创建 Release：

```bash
gh workflow run release.yml --ref main
gh run watch
```

5 个 build job 全绿再继续。任何平台失败都先修代码，不要带着坏矩阵打 tag。

## 5. 打 tag 并发布（需授权）

```bash
git tag -a v0.1.0 -m "v0.1.0"
git push origin v0.1.0
```

推送 tag 后 `Release` workflow 自动执行：

1. `validate`：校验 tag 与 `Cargo.toml` 版本一致；
2. `build`：5 个平台分别构建、冒烟测试、打包、上传 artifact；
3. `release`：下载全部 artifact，确认恰好 5 个资产，生成 `checksums.txt`，创建 GitHub Release。

成功后检查：

```bash
gh release view v0.1.0
gh release download v0.1.0 --dir /tmp/r2m-release --clobber
cd /tmp/r2m-release && sha256sum -c checksums.txt
```

## 6. 发布后验收（无 cargo 环境）

找一台没有 Rust 工具链的 Linux x86_64 机器（或在 Docker 里用非 Rust 镜像），用真实网络走一遍用户路径：

```bash
git clone https://github.com/unfallenwill/repository-to-memory /tmp/r2m-skill
rm -rf ~/.cache/repository-to-memory
/tmp/r2m-skill/scripts/r2m --version        # 预期：r2m 0.1.0
# 第二次运行应直接命中缓存，不再下载
/tmp/r2m-skill/scripts/r2m --version
```

Windows 在 Git Bash 里执行同样两条命令，预期下载 `r2m_windows_x86_64.zip` 并输出 `r2m 0.1.0`。
macOS 分别在 Intel / Apple Silicon 上验证对应资产。

## 7. 出问题时的处理

- **tag 已推送但构建失败**：不要移动或删除已发布的 tag。修复后发布新的 patch 版本
  （`0.1.1`），同时把 `Cargo.toml`、`scripts/r2m`、`scripts/install.sh` 的版本一起更新。
- **资产内容有误**：同样发布新版本，不覆盖旧资产；`DEFAULT_VERSION` 指向新版本后，旧缓存不会被复用。
- **只想验证不发布**：用 `workflow_dispatch`，不要推 tag。
- **用户离线/网络受限**：设置 `R2M_RELEASE_BASE_URL` 指向镜像，或预置缓存后设置
  `R2M_CACHE_DIR`；`R2M_NO_DOWNLOAD=1` 可强制只读缓存。

## 8. 当前状态

### v0.2.0（2026-12-04）

`v0.2.0` 已发布，新增 `r2m apply --dry-run`：https://github.com/unfallenwill/repository-to-memory/releases/tag/v0.2.0

| 项 | 状态 |
|---|---|
| Release workflow 构建矩阵（5 平台） | 全部通过 |
| 发布资产校验 | 5 个资产 + `checksums.txt`，`sha256sum -c` 通过 |
| Linux x86_64 资产实际运行 | `r2m 0.2.0`，`apply --help` 含 `--dry-run` |
| 现有测试 | `cargo test --locked` 45 个通过（新增 `tests/dry_run.rs` 6 个） |

### v0.1.0（2026-12-04）

`v0.1.0` 已于 2026-12-04 发布：https://github.com/unfallenwill/repository-to-memory/releases/tag/v0.1.0

| 项 | 状态 |
|---|---|
| Release workflow 构建矩阵（5 平台） | 全部通过 |
| Linux x86_64 资产实际运行 | `r2m 0.1.0`，static-pie，`ldd` 报告 statically linked |
| 发布资产校验 | 5 个资产 + `checksums.txt`，`sha256sum -c` 全部 OK |
| 真实网络自动下载 | 已验证：空缓存首次下载并校验，第二次命中缓存且无输出 |
| `scripts/test-distribution.sh` | 本地 6 项全部通过 |
| 现有测试 | `cargo test` 39 个通过；验收脚本 87 项通过 |
| 推送 tag / 创建 Release | 已完成 `v0.1.0` |
