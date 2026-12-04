#!/usr/bin/env sh
#
# 从 GitHub Releases 下载并安装 r2m 到用户缓存。
#
# 用法：scripts/install.sh [version]
# 版本默认取 R2M_VERSION，再退回脚本内嵌的 DEFAULT_VERSION。
set -eu

DEFAULT_VERSION="v0.2.0"
REPO="unfallenwill/repository-to-memory"
DEFAULT_RELEASE_BASE_URL="https://github.com/$REPO/releases/download"

err() {
  printf 'install.sh: %s\n' "$*" >&2
}

normalize_version() {
  _version=$1
  case "$_version" in
    v*) ;;
    *) _version="v$_version" ;;
  esac
  case "$_version" in
    v|v.|v..)
      err "版本号无效：$1"
      exit 2
      ;;
  esac
  case "$_version" in
    *[!0-9A-Za-z._-]*)
      err "版本号只能包含字母、数字、点、下划线和连字符：$1"
      exit 2
      ;;
  esac
  printf '%s\n' "$_version"
}

cache_root() {
  if [ -n "${R2M_CACHE_DIR:-}" ]; then
    printf '%s\n' "$R2M_CACHE_DIR"
  elif [ -n "${XDG_CACHE_HOME:-}" ]; then
    printf '%s\n' "$XDG_CACHE_HOME/repository-to-memory"
  elif [ -n "${HOME:-}" ]; then
    printf '%s\n' "$HOME/.cache/repository-to-memory"
  else
    return 1
  fi
}

VERSION=$(normalize_version "${1:-${R2M_VERSION:-$DEFAULT_VERSION}}")
BASE_URL="${R2M_RELEASE_BASE_URL:-$DEFAULT_RELEASE_BASE_URL}"
# 去掉末尾斜杠，避免拼出 //。
while [ "${BASE_URL%/}" != "$BASE_URL" ]; do
  BASE_URL=${BASE_URL%/}
done

if ! CACHE_ROOT=$(cache_root); then
  err "无法确定缓存目录：请设置 R2M_CACHE_DIR、XDG_CACHE_HOME 或 HOME。"
  exit 2
fi

case "$(uname -s)" in
  Linux)
    OS=linux
    ;;
  Darwin)
    OS=darwin
    ;;
  MINGW*|MSYS*|CYGWIN*)
    OS=windows
    ;;
  *)
    err "不支持的操作系统：$(uname -s)。支持 Linux、macOS 和 Windows（Git Bash）。"
    exit 2
    ;;
esac

case "$(uname -m)" in
  x86_64|amd64)
    ARCH=x86_64
    ;;
  aarch64|arm64)
    ARCH=aarch64
    ;;
  *)
    err "不支持的 CPU 架构：$(uname -m)。支持 x86_64 和 aarch64。"
    exit 2
    ;;
esac

if [ "$OS" = "windows" ]; then
  if [ "$ARCH" != "x86_64" ]; then
    err "Windows 目前只提供 x86_64 预编译资产。"
    exit 2
  fi
  EXT="zip"
  BIN_NAME="r2m.exe"
else
  EXT="tar.gz"
  BIN_NAME="r2m"
fi

ASSET="r2m_${OS}_${ARCH}.${EXT}"
VERSION_DIR="$CACHE_ROOT/$VERSION"
BIN="$VERSION_DIR/$BIN_NAME"
MARKER="$VERSION_DIR/.complete"

if [ -x "$BIN" ] && [ -f "$MARKER" ]; then
  err "已安装 r2m $VERSION：$BIN"
  exit 0
fi

if [ "${R2M_NO_DOWNLOAD:-}" = "1" ]; then
  err "已禁止下载（R2M_NO_DOWNLOAD=1），且缓存中没有 r2m $VERSION。"
  exit 2
fi

if command -v curl >/dev/null 2>&1; then
  DOWNLOADER=curl
elif command -v wget >/dev/null 2>&1; then
  DOWNLOADER=wget
else
  err "找不到 curl 或 wget，无法下载 r2m。"
  exit 2
fi

if command -v sha256sum >/dev/null 2>&1; then
  SHA_TOOL=sha256sum
elif command -v shasum >/dev/null 2>&1; then
  SHA_TOOL=shasum
else
  err "找不到 sha256sum 或 shasum，无法校验 r2m。"
  exit 2
fi

download() {
  if [ "$DOWNLOADER" = "curl" ]; then
    curl -fsSL -o "$2" "$1"
  else
    wget -q -O "$2" "$1"
  fi
}

sha256_hex() {
  if [ "$SHA_TOOL" = "sha256sum" ]; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

mkdir -p "$CACHE_ROOT"
TMP=$(mktemp -d "$CACHE_ROOT/.tmp.XXXXXX") || {
  err "无法创建临时目录：$CACHE_ROOT"
  exit 2
}
trap 'rm -rf "$TMP"' 0
trap 'exit 2' 1 2 3 15

ASSET_URL="$BASE_URL/$VERSION/$ASSET"
CHECKSUMS_URL="$BASE_URL/$VERSION/checksums.txt"

err "下载 r2m $VERSION（$OS/$ARCH）……"
if ! download "$ASSET_URL" "$TMP/$ASSET"; then
  err "下载失败：$ASSET_URL"
  exit 2
fi
if ! download "$CHECKSUMS_URL" "$TMP/checksums.txt"; then
  err "下载校验文件失败：$CHECKSUMS_URL"
  exit 2
fi

EXPECTED=$(tr -d '\r' < "$TMP/checksums.txt" | awk -v asset="$ASSET" '$2 == asset { print tolower($1); exit }')
if [ -z "$EXPECTED" ]; then
  err "checksums.txt 中没有 $ASSET 的校验和。"
  exit 2
fi
ACTUAL=$(sha256_hex "$TMP/$ASSET" | tr '[:upper:]' '[:lower:]')
if [ "$EXPECTED" != "$ACTUAL" ]; then
  err "r2m 校验失败（期望 $EXPECTED，实际 $ACTUAL）。"
  exit 2
fi

mkdir -p "$TMP/extract"
case "$EXT" in
  tar.gz)
    if ! command -v tar >/dev/null 2>&1; then
      err "找不到 tar，无法解压 $ASSET。"
      exit 2
    fi
    if ! tar -xzf "$TMP/$ASSET" -C "$TMP/extract" "$BIN_NAME"; then
      err "压缩包中找不到 $BIN_NAME：$ASSET"
      exit 2
    fi
    ;;
  zip)
    if ! command -v unzip >/dev/null 2>&1; then
      err "找不到 unzip，无法解压 $ASSET。"
      exit 2
    fi
    if ! unzip -q "$TMP/$ASSET" "$BIN_NAME" -d "$TMP/extract"; then
      err "压缩包中找不到 $BIN_NAME：$ASSET"
      exit 2
    fi
    ;;
esac

if [ ! -f "$TMP/extract/$BIN_NAME" ]; then
  err "解压后找不到 $BIN_NAME：$ASSET"
  exit 2
fi

chmod +x "$TMP/extract/$BIN_NAME"
mkdir -p "$VERSION_DIR"
mv "$TMP/extract/$BIN_NAME" "$BIN"
printf '%s\n' "$VERSION" > "$TMP/.complete"
mv "$TMP/.complete" "$MARKER"

err "已安装 r2m $VERSION：$BIN"
