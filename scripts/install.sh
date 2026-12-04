#!/usr/bin/env bash
#
# 构建并安装 r2m 到技能目录的 bin/r2m。
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
SKILL_DIR="$(cd -- "$SCRIPT_DIR/.." && pwd)"

if ! command -v cargo >/dev/null 2>&1; then
  echo "install.sh: 找不到 cargo，请先安装 Rust 工具链。" >&2
  exit 2
fi

echo "构建 r2m（release）……"
cargo build --release --manifest-path "$SKILL_DIR/Cargo.toml"

mkdir -p "$SKILL_DIR/bin"
install -m 0755 "$SKILL_DIR/target/release/r2m" "$SKILL_DIR/bin/r2m"
echo "已安装：$SKILL_DIR/bin/r2m"
