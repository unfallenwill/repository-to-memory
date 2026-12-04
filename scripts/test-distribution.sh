#!/usr/bin/env bash
#
# 用本地 HTTP 服务模拟 GitHub Releases，验证 scripts/r2m 的下载、校验、缓存与版本切换。
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
SKILL_DIR="$(cd -- "$SCRIPT_DIR/.." && pwd)"
LAUNCHER="$SKILL_DIR/scripts/r2m"
INSTALLER="$SKILL_DIR/scripts/install.sh"

TMP="$(mktemp -d "${TMPDIR:-/tmp}/r2m-dist.XXXXXX")"
SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

fail() {
  echo "FAIL: $*" >&2
  exit 1
}
pass() {
  echo "PASS: $*"
}

command -v python3 >/dev/null 2>&1 || fail "需要 python3 启动本地 HTTP 服务"

case "$(uname -s)" in
  Linux) HOST_OS=linux ;;
  Darwin) HOST_OS=darwin ;;
  *) fail "此测试目前只支持 Linux/macOS（当前：$(uname -s)）" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) HOST_ARCH=x86_64 ;;
  aarch64|arm64) HOST_ARCH=aarch64 ;;
  *) fail "不支持的架构：$(uname -m)" ;;
esac
ASSET="r2m_${HOST_OS}_${HOST_ARCH}.tar.gz"

# 在临时目录里复制一份技能脚本，避免仓库里开发构建的 bin/r2m 抢先。
TEST_SKILL="$TMP/skill"
mkdir -p "$TEST_SKILL/scripts"
cp "$LAUNCHER" "$TEST_SKILL/scripts/r2m"
cp "$INSTALLER" "$TEST_SKILL/scripts/install.sh"
LAUNCHER="$TEST_SKILL/scripts/r2m"

sha256_hex() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

make_release() {
  local version="$1"
  local dir="$TMP/serve/$version"
  local pkg="$TMP/pkg-$version"
  mkdir -p "$dir" "$pkg"
  cat > "$pkg/r2m" <<'EOF'
#!/bin/sh
echo "fake-r2m $*"
EOF
  chmod +x "$pkg/r2m"
  tar -czf "$dir/$ASSET" -C "$pkg" r2m
  printf '%s  %s\n' "$(sha256_hex "$dir/$ASSET")" "$ASSET" > "$dir/checksums.txt"
}

start_server() {
  PORT=$(python3 - <<'PY'
import socket
s = socket.socket()
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)
  python3 -m http.server "$PORT" --bind 127.0.0.1 --directory "$TMP/serve" >/dev/null 2>&1 &
  SERVER_PID=$!
  python3 - "$PORT" <<'PY'
import socket, sys, time
port = int(sys.argv[1])
for _ in range(100):
    try:
        s = socket.create_connection(("127.0.0.1", port), 0.2)
        s.close()
        sys.exit(0)
    except OSError:
        time.sleep(0.05)
sys.exit(1)
PY
  BASE_URL="http://127.0.0.1:$PORT"
}

stop_server() {
  if [ -n "$SERVER_PID" ]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
    SERVER_PID=""
  fi
}

run_launcher() {
  local version="$1"
  local cache="$2"
  shift 2
  R2M_RELEASE_BASE_URL="$BASE_URL" R2M_VERSION="$version" R2M_CACHE_DIR="$cache" "$LAUNCHER" "$@"
}

make_release v9.9.9
start_server
CACHE="$TMP/cache"
OUT="$TMP/out.txt"
ERR="$TMP/err.txt"

# 1. 首次运行：下载、校验、执行；安装信息不能混进 stdout。
run_launcher v9.9.9 "$CACHE" hello >"$OUT" 2>"$ERR" || {
  cat "$ERR" >&2
  fail "首次下载运行失败"
}
[ "$(cat "$OUT")" = "fake-r2m hello" ] || fail "stdout 不是假二进制的输出：$(cat "$OUT")"
[ -x "$CACHE/v9.9.9/r2m" ] || fail "缓存中没有 r2m"
[ -f "$CACHE/v9.9.9/.complete" ] || fail "缺少 .complete 标记"
grep -q "下载" "$ERR" || fail "安装器没有在 stderr 报告下载"
pass "首次运行下载并执行"

# 2. 停掉服务后仍从缓存运行。
stop_server
run_launcher v9.9.9 "$CACHE" hello >"$OUT" 2>"$ERR" || {
  cat "$ERR" >&2
  fail "缓存命中失败"
}
[ "$(cat "$OUT")" = "fake-r2m hello" ] || fail "缓存命中输出不对"
pass "停掉服务后仍从缓存运行"

# 3. 篡改资产后校验必须失败，且不能留下可执行文件。
make_release v9.9.8
printf 'corrupt' >> "$TMP/serve/v9.9.8/$ASSET"
start_server
CACHE_BAD="$TMP/cache-bad"
if run_launcher v9.9.8 "$CACHE_BAD" >"$OUT" 2>"$ERR"; then
  fail "篡改资产后仍然成功"
fi
grep -q "校验失败" "$ERR" || {
  cat "$ERR" >&2
  fail "错误信息没有指出校验失败"
}
[ ! -e "$CACHE_BAD/v9.9.8/r2m" ] || fail "校验失败后缓存中出现了可执行文件"
pass "篡改资产被拒绝"

# 4. R2M_NO_DOWNLOAD=1 阻止下载。
CACHE_ND="$TMP/cache-nd"
if R2M_NO_DOWNLOAD=1 R2M_RELEASE_BASE_URL="$BASE_URL" R2M_VERSION=v9.9.9 \
  R2M_CACHE_DIR="$CACHE_ND" "$LAUNCHER" >"$OUT" 2>"$ERR"; then
  fail "R2M_NO_DOWNLOAD=1 仍然下载"
fi
grep -q "禁止下载" "$ERR" || {
  cat "$ERR" >&2
  fail "错误信息没有说明禁止下载"
}
[ ! -e "$CACHE_ND/v9.9.9/r2m" ] || fail "禁止下载时仍写入了缓存"
pass "R2M_NO_DOWNLOAD=1 阻止下载"

# 5. R2M_BIN 直接执行，不创建缓存。
cat > "$TMP/override-r2m" <<'EOF'
#!/bin/sh
echo "override-r2m $*"
EOF
chmod +x "$TMP/override-r2m"
CACHE_BIN="$TMP/cache-bin"
R2M_BIN="$TMP/override-r2m" R2M_CACHE_DIR="$CACHE_BIN" "$LAUNCHER" hi >"$OUT" 2>"$ERR" || {
  cat "$ERR" >&2
  fail "R2M_BIN 执行失败"
}
[ "$(cat "$OUT")" = "override-r2m hi" ] || fail "R2M_BIN 输出不对"
[ ! -e "$CACHE_BIN" ] || fail "R2M_BIN 仍创建了缓存"
pass "R2M_BIN 直接执行"

# 6. 版本隔离：切换版本不覆盖旧版本。
make_release v9.9.10
CACHE_SW="$TMP/cache-switch"
run_launcher v9.9.10 "$CACHE_SW" one >"$OUT" 2>"$ERR" || {
  cat "$ERR" >&2
  fail "新版本下载失败"
}
[ -x "$CACHE_SW/v9.9.10/r2m" ] || fail "新版本没有安装"
run_launcher v9.9.9 "$CACHE_SW" two >"$OUT" 2>"$ERR" || {
  cat "$ERR" >&2
  fail "旧版本下载失败"
}
[ -x "$CACHE_SW/v9.9.9/r2m" ] || fail "旧版本没有安装"
[ -x "$CACHE_SW/v9.9.10/r2m" ] || fail "切换版本覆盖了新版本"
pass "版本隔离"

echo "全部通过"
