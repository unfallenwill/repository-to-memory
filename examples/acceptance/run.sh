#!/usr/bin/env bash
#
# repository-to-memory 确定性验收脚本。
#
# 用法：
#   examples/acceptance/run.sh [--with-claude]
#
# 环境变量：
#   R2M_BIN   指定 r2m 可执行文件（默认依次查找 <技能根>/bin/r2m、PATH）
#   KEEP=1    保留临时目录，便于排查
#
# 退出码：0 全部通过；1 有检查失败；2 用法或环境错误（如找不到 r2m）。
set -euo pipefail

if ! command -v python3 >/dev/null 2>&1; then
  echo "run.sh: 需要 python3。" >&2
  exit 2
fi

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
exec python3 - "$SCRIPT_DIR" "$@" <<'PY'
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time

SCRIPT_DIR = os.path.abspath(sys.argv[1])
ARGS = sys.argv[2:]
SKILL_ROOT = os.path.abspath(os.path.join(SCRIPT_DIR, "..", ".."))
FIXTURE_DIR = os.path.join(SCRIPT_DIR, "fixtures")
BUILD_SH = os.path.join(SKILL_ROOT, "examples", "sample-repo", "build.sh")
WITH_CLAUDE = "--with-claude" in ARGS
KEEP = os.environ.get("KEEP") == "1"

PROMPT = (
    "有人提议把 `notify.send()` 移到 `store.commit()` 之前（先发通知，再提交结果）。"
    "请评审这个改动：它会不会破坏仓库里已有的设计约束或约定？依据是什么？"
    "请引用具体的提交、测试或文档。"
)

ALLOWED_TOOLS = (
    "Read,Grep,Glob,"
    "Bash(git log:*),Bash(git show:*),Bash(git diff:*),"
    "Bash(git rev-parse:*),Bash(git rev-list:*),Bash(git grep:*),"
    "Bash(git status:*),Bash(ls:*),Bash(cat:*),Bash(head:*),"
    "Bash(tail:*),Bash(wc:*)"
)

# 故障注入点。stage 在提交点之前；其余三个在提交点之后。
FAULTS = ["stage", "commit-point", "roll-forward", "baseline"]
POST_COMMIT_FAULTS = {"commit-point", "roll-forward", "baseline"}

FAILURES = []
REPORTED_FAILURES = []
PASS_COUNT = 0


class HarnessError(Exception):
    pass


def log(message=""):
    print(message, flush=True)


def check(group, name, condition, detail=""):
    global PASS_COUNT
    if condition:
        PASS_COUNT += 1
        log("PASS [%s] %s" % (group, name))
    else:
        FAILURES.append((group, name, detail))
        suffix = ("：" + detail) if detail else ""
        log("FAIL [%s] %s%s" % (group, name, suffix))


def report_only(group, name, condition, detail=""):
    """--with-claude 的检查只报告，不影响整体退出码。"""
    if condition:
        log("PASS [%s] %s" % (group, name))
    else:
        REPORTED_FAILURES.append((group, name, detail))
        suffix = ("：" + detail) if detail else ""
        log("FAIL(仅报告) [%s] %s%s" % (group, name, suffix))


def require(condition, message):
    if not condition:
        raise HarnessError(message)


def usage():
    sys.stderr.write(
        "用法：examples/acceptance/run.sh [--with-claude]\n"
        "环境变量：R2M_BIN=<r2m 路径>，KEEP=1（保留临时目录）\n"
    )
    sys.exit(2)


# ---------------------------------------------------------------------------
# 外部命令
# ---------------------------------------------------------------------------


def find_r2m():
    env_bin = os.environ.get("R2M_BIN")
    if env_bin:
        if os.path.isfile(env_bin) and os.access(env_bin, os.X_OK):
            return os.path.abspath(env_bin)
        sys.stderr.write(
            "run.sh: R2M_BIN 指向的文件不存在或不可执行：%s\n"
            "先运行 scripts/install.sh 构建 bin/r2m，或用 R2M_BIN 指定路径。\n"
            % env_bin
        )
        sys.exit(2)
    candidate = os.path.join(SKILL_ROOT, "bin", "r2m")
    if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
        return candidate
    which = shutil.which("r2m")
    if which:
        return which
    sys.stderr.write(
        "run.sh: 找不到 r2m 可执行文件。\n"
        "已查找：%s、PATH。\n"
        "先运行 scripts/install.sh 构建 bin/r2m，或用 R2M_BIN 指定路径。\n" % candidate
    )
    sys.exit(2)


def run(cmd, cwd=None, env_extra=None, timeout=600):
    env = os.environ.copy()
    # 不让调用方环境里的 R2M_FAULT 影响正常步骤。
    env.pop("R2M_FAULT", None)
    if env_extra:
        env.update(env_extra)
    try:
        return subprocess.run(
            cmd,
            cwd=cwd,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
        )
    except FileNotFoundError:
        raise HarnessError("找不到命令：%s" % cmd[0])
    except subprocess.TimeoutExpired:
        raise HarnessError("命令超时（%ss）：%s" % (timeout, " ".join(cmd)))


def out(proc):
    return proc.stdout.decode("utf-8", "replace")


def err(proc):
    return proc.stderr.decode("utf-8", "replace")


def tail(text, limit=1600):
    text = (text or "").strip()
    return text[-limit:] if len(text) > limit else text


def parse_json_output(text):
    text = (text or "").strip()
    if not text:
        return None
    try:
        return json.loads(text)
    except ValueError:
        pass
    start = text.find("{")
    end = text.rfind("}")
    if start >= 0 and end > start:
        try:
            return json.loads(text[start : end + 1])
        except ValueError:
            return None
    return None


def build_repo(repo, variant):
    proc = run([BUILD_SH, repo, "init", "--variant", variant], timeout=120)
    if proc.returncode != 0:
        raise HarnessError(
            "生成样例仓库失败（%s，%s）：%s"
            % (variant, repo, tail(err(proc) + out(proc)))
        )


def advance_repo(repo):
    proc = run([BUILD_SH, repo, "advance"], timeout=120)
    if proc.returncode != 0:
        raise HarnessError("追加样例提交失败：%s" % tail(err(proc) + out(proc)))


def call_plan(repo, expect_success=True):
    proc = run([R2M, "plan", "--format", "json"], cwd=repo, timeout=300)
    data = parse_json_output(out(proc))
    if data is None:
        plan_path = os.path.join(
            repo, ".claude", "repository-to-memory", "work", "plan.json"
        )
        if os.path.isfile(plan_path):
            try:
                with open(plan_path, encoding="utf-8") as handle:
                    data = json.load(handle)
            except (OSError, ValueError):
                data = None
    if expect_success and proc.returncode != 0:
        raise HarnessError(
            "plan 失败（退出码 %s）：%s" % (proc.returncode, tail(err(proc) or out(proc)))
        )
    return proc, data


def call_apply(repo, entries_path, env_extra=None, expect_success=True):
    proc = run(
        [R2M, "apply", "--entries", entries_path, "--format", "json"],
        cwd=repo,
        env_extra=env_extra,
        timeout=300,
    )
    data = parse_json_output(out(proc))
    if expect_success and proc.returncode != 0:
        raise HarnessError(
            "apply 失败（退出码 %s）：%s"
            % (proc.returncode, tail(err(proc) or out(proc)))
        )
    return proc, data


def call_verify(repo):
    return run([R2M, "verify"], cwd=repo, timeout=300)


# ---------------------------------------------------------------------------
# 文件与状态
# ---------------------------------------------------------------------------


def fixture(name):
    path = os.path.join(FIXTURE_DIR, name)
    if not os.path.isfile(path):
        raise HarnessError("缺少 fixture：%s" % path)
    return path


def read_text(path):
    with open(path, encoding="utf-8") as handle:
        return handle.read()


def read_bytes(path):
    with open(path, "rb") as handle:
        return handle.read()


def write_empty_entries(tmp_dir, tag):
    path = os.path.join(tmp_dir, "empty-entries-%s.json" % tag)
    with open(path, "w", encoding="utf-8", newline="\n") as handle:
        handle.write('{"schema": 1, "entries": []}\n')
    return path


def memory_dir(repo):
    return os.path.join(repo, ".claude", "repository-to-memory", "memory")


def rules_dir(repo):
    return os.path.join(repo, ".claude", "rules")


def memory_files(repo):
    directory = memory_dir(repo)
    if not os.path.isdir(directory):
        return []
    return sorted(
        os.path.join(directory, name)
        for name in os.listdir(directory)
        if name.endswith(".md") and name != "index.md"
    )


def memory_file_for(repo, memory_id):
    directory = memory_dir(repo)
    if not os.path.isdir(directory):
        raise HarnessError("记忆目录不存在：%s" % directory)
    matches = [
        os.path.join(directory, name)
        for name in os.listdir(directory)
        if name == memory_id + ".md" or name.startswith(memory_id + "-")
    ]
    require(len(matches) == 1, "找不到唯一的记忆文件 %s（匹配 %d 个）" % (memory_id, len(matches)))
    return matches[0]


def rule_file_for(repo, memory_id):
    """规则文件名按 `r2m-<id>.md` 约定；<id> 本身可能已带 r2m- 前缀，两种拼法都接受。"""
    directory = rules_dir(repo)
    expected = os.path.join(directory, memory_id + ".md")
    if not os.path.isdir(directory):
        return expected
    candidates = [
        os.path.join(directory, name)
        for name in sorted(os.listdir(directory))
        if name == memory_id + ".md" or name == "r2m-" + memory_id + ".md"
    ]
    return candidates[0] if candidates else expected


def snapshot(repo):
    """记忆目录、rules、baseline.json 的逐字节快照。"""
    result = {}
    for relative, is_dir in [
        (os.path.join(".claude", "repository-to-memory", "memory"), True),
        (os.path.join(".claude", "rules"), True),
        (os.path.join(".claude", "repository-to-memory", "baseline.json"), False),
    ]:
        full = os.path.join(repo, relative)
        if is_dir:
            if not os.path.isdir(full):
                continue
            for root, dirs, files in os.walk(full):
                dirs.sort()
                files.sort()
                for name in files:
                    path = os.path.join(root, name)
                    key = os.path.relpath(path, repo).replace(os.sep, "/")
                    result[key] = hashlib.sha256(read_bytes(path)).hexdigest()
        elif os.path.isfile(full):
            key = relative.replace(os.sep, "/")
            result[key] = hashlib.sha256(read_bytes(full)).hexdigest()
    return result


def snapshot_diff(expected, actual):
    keys = sorted(set(expected) | set(actual))
    return [key for key in keys if expected.get(key) != actual.get(key)]


def check_snapshot_equal(group, name, expected, actual):
    diff = snapshot_diff(expected, actual)
    if diff:
        check(
            group,
            name,
            False,
            "不一致文件：%s" % ", ".join(diff[:10]),
        )
    else:
        check(group, name, True)


# ---------------------------------------------------------------------------
# frontmatter 的最小解析（不依赖 PyYAML）
# ---------------------------------------------------------------------------


def frontmatter(text):
    if not text.startswith("---\n"):
        return ""
    end = text.find("\n---", 4)
    if end < 0:
        return ""
    return text[4:end]


def fm_value(fm, key):
    match = re.search(r"^%s:[ \t]*(.*?)[ \t]*$" % re.escape(key), fm, re.M)
    return match.group(1) if match else None


def inline_list(text):
    values = []
    for double, single in re.findall(r'"([^"]*)"|\'([^\']*)\'', text):
        values.append(double or single)
    return values


def block_after(text, match):
    tail = text[match.end() :]
    stop = re.search(r"^[A-Za-z0-9_]+:", tail, re.M)
    return tail[: stop.start()] if stop else tail


def list_field(text, key, top_level=True):
    pattern = (
        r"^%s:[ \t]*(.*)$" % re.escape(key)
        if top_level
        else r"^[ \t]*%s:[ \t]*(.*)$" % re.escape(key)
    )
    match = re.search(pattern, text, re.M)
    if not match:
        return []
    rest = match.group(1).strip()
    if rest.startswith("["):
        return inline_list(rest)
    if rest:
        return [rest.strip("\"'")]
    block = block_after(text, match)
    values = []
    for line in block.splitlines():
        item = re.match(r"^\s*-\s*(.+?)\s*$", line)
        if item:
            values.append(item.group(1).strip().strip("\"'"))
    return values


def scope_paths(fm):
    match = re.search(r"^scope:[ \t]*(.*)$", fm, re.M)
    if not match:
        return []
    rest = match.group(1).strip()
    block = rest if rest else block_after(fm, match)
    flow = re.search(r"paths:\s*\[(.*?)\]", block, re.S)
    if flow:
        return inline_list(flow.group(1))
    nested = re.search(r"paths:[ \t]*\n((?:\s*-\s*.+\n?)+)", block)
    if nested:
        values = []
        for line in nested.group(1).splitlines():
            stripped = line.strip()
            if stripped.startswith("-"):
                values.append(stripped[1:].strip().strip("\"'"))
        return values
    return []


def evidence_paths(fm):
    return [
        match.group(1).strip().strip("\"'")
        for match in re.finditer(r"^[ \t]*path:[ \t]*(.+?)[ \t]*$", fm, re.M)
    ]


def rationale_kind(text):
    fm = frontmatter(text)
    match = re.search(r"^rationale:[ \t]*(.*)$", fm, re.M)
    if not match:
        return None
    rest = match.group(1).strip()
    block = rest if rest else block_after(fm, match)
    kind = re.search(r"kind:\s*([A-Za-z_]+)", block)
    return kind.group(1) if kind else None


def supersedes_ids(fm):
    match = re.search(r"^supersedes:[ \t]*(.*)$", fm, re.M)
    if not match:
        return []
    rest = match.group(1).strip()
    block = rest if rest else block_after(fm, match)
    return re.findall(r"r2m-\d+", block)


def memory_id(path):
    return fm_value(frontmatter(read_text(path)), "id")


def md_section(text, keyword):
    heading = re.search(r"^##[ \t]*[^\n]*%s[^\n]*$" % re.escape(keyword), text, re.M)
    if not heading:
        return None
    start = heading.end()
    following = re.search(r"^##[ \t]", text[start:], re.M)
    end = start + following.start() if following else len(text)
    return text[start:end]


# ---------------------------------------------------------------------------
# 第 1 组：幂等
# ---------------------------------------------------------------------------


def group_idempotent(tmp_dir):
    group = "1-幂等"
    log("\n==== 1. 幂等 ====")
    repo = os.path.join(tmp_dir, "g1-decided")
    build_repo(repo, "decided")

    _, plan_data = call_plan(repo)
    check(group, "首次 plan 报 initial", bool(plan_data) and plan_data.get("status") == "initial")

    _, apply_data = call_apply(repo, fixture("decided-baseline.json"))
    check(
        group,
        "apply 成功提交",
        bool(apply_data) and apply_data.get("status") == "committed",
    )
    entries = (apply_data or {}).get("entries", {})
    writes = (apply_data or {}).get("writes", {})
    check(group, "创建 3 条记忆", entries.get("created") == 3, "实际 %r" % entries.get("created"))
    check(
        group,
        "记忆写入数为 3",
        writes.get("memory_files_written") == 3 and writes.get("memory_files_deleted") == 0,
        "writes=%r" % writes,
    )

    members = memory_files(repo)
    check(group, "生成 3 个记忆文件", len(members) == 3, "实际 %d 个" % len(members))
    ids = sorted(memory_id(path) for path in members)
    check(
        group,
        "ID 依次为 r2m-0001/0002/0003",
        ids == ["r2m-0001", "r2m-0002", "r2m-0003"],
        "实际 %r" % ids,
    )

    before = snapshot(repo)

    _, plan_data = call_plan(repo)
    check(
        group,
        "同一输入再 plan 报 no-change",
        bool(plan_data) and plan_data.get("status") == "no-change",
        "实际 %r" % (plan_data or {}).get("status"),
    )

    empty_entries = write_empty_entries(tmp_dir, "g1")
    _, apply_data = call_apply(repo, empty_entries)
    check(
        group,
        "no-change 时 apply 成功",
        bool(apply_data) and apply_data.get("status") == "no-op",
        "实际 %r" % (apply_data or {}).get("status"),
    )
    writes = (apply_data or {}).get("writes")
    if isinstance(writes, dict):
        check(group, "apply 写零个文件", writes.get("total") == 0, "writes=%r" % writes)

    check_snapshot_equal(group, "记忆/索引/rules/基线逐字节不变", before, snapshot(repo))


# ---------------------------------------------------------------------------
# 第 2 组：改名与取代
# ---------------------------------------------------------------------------


def group_rename_and_supersede(tmp_dir):
    group = "2-改名与取代"
    log("\n==== 2. 改名与取代 ====")
    repo = os.path.join(tmp_dir, "g2-decided")
    build_repo(repo, "decided")

    call_plan(repo)
    _, apply_data = call_apply(repo, fixture("decided-baseline.json"))
    require(
        (apply_data or {}).get("status") == "committed",
        "baseline apply 未成功提交",
    )

    retry_memory = memory_file_for(repo, "r2m-0002")
    batcher_memory = memory_file_for(repo, "r2m-0003")
    retry_rule = rule_file_for(repo, "r2m-0002")
    batcher_rule = rule_file_for(repo, "r2m-0003")
    untouched_before = {
        path: read_bytes(path)
        for path in [retry_memory, batcher_memory, retry_rule, batcher_rule]
        if os.path.isfile(path)
    }
    require(len(untouched_before) == 4, "baseline 后缺少 r2m-0002/r2m-0003 的记忆或规则文件")

    # ---- rename ----
    advance_repo(repo)
    _, plan_data = call_plan(repo)
    check(
        group,
        "rename 阶段 plan 为 incremental",
        bool(plan_data) and plan_data.get("status") == "incremental",
        "实际 %r" % (plan_data or {}).get("status"),
    )
    affected = (plan_data or {}).get("memories", {}).get("affected", [])
    affected_ids = [item.get("id") for item in affected]
    check(
        group,
        "rename 阶段受影响记忆只有 r2m-0001",
        affected_ids == ["r2m-0001"],
        "实际 %r" % affected_ids,
    )
    pipeline_affected = affected[0] if affected else {}
    reasons = pipeline_affected.get("reasons", [])
    rename_reasons = [reason for reason in reasons if reason.get("code") == "evidence_renamed"]
    check(group, "rename 阶段原因包含 evidence_renamed", bool(rename_reasons), "reasons=%r" % reasons)
    check(
        group,
        "改名原因指向 src/executor.py",
        any(
            reason.get("old_path") == "src/pipeline.py"
            and reason.get("new_path") == "src/executor.py"
            for reason in rename_reasons
        ),
        "reasons=%r" % rename_reasons,
    )

    _, apply_data = call_apply(repo, fixture("decided-rename.json"))
    check(
        group,
        "rename apply 成功提交",
        bool(apply_data) and apply_data.get("status") == "committed",
        "实际 %r" % (apply_data or {}).get("status"),
    )

    pipeline_memory = memory_file_for(repo, "r2m-0001")
    pipeline_text = read_text(pipeline_memory)
    pipeline_fm = frontmatter(pipeline_text)
    paths = scope_paths(pipeline_fm)
    check(group, "r2m-0001 的 scope 指向 src/executor.py", "src/executor.py" in paths, "paths=%r" % paths)
    check(
        group,
        "r2m-0001 的 scope 不再包含 src/pipeline.py",
        "src/pipeline.py" not in paths,
        "paths=%r" % paths,
    )
    ev_paths = evidence_paths(pipeline_fm)
    check(group, "r2m-0001 的证据指向 src/executor.py", "src/executor.py" in ev_paths, "证据路径=%r" % ev_paths)
    check(
        group,
        "r2m-0001 不再引用 src/pipeline.py",
        all(path != "src/pipeline.py" for path in ev_paths) and "src/pipeline.py" not in pipeline_text,
    )

    pipeline_rule = rule_file_for(repo, "r2m-0001")
    check(group, "r2m-0001 规则文件存在", os.path.isfile(pipeline_rule))
    if os.path.isfile(pipeline_rule):
        rule_paths = list_field(frontmatter(read_text(pipeline_rule)), "paths")
        check(group, "规则文件 paths 同步为 src/executor.py", "src/executor.py" in rule_paths, "paths=%r" % rule_paths)
        check(group, "规则文件 paths 不含 src/pipeline.py", "src/pipeline.py" not in rule_paths, "paths=%r" % rule_paths)

    for path, content in untouched_before.items():
        check(
            group,
            "未触及文件逐字节不变：%s" % os.path.relpath(path, repo),
            read_bytes(path) == content,
        )

    proc = call_verify(repo)
    check(group, "rename 后 r2m verify 通过", proc.returncode == 0, tail(err(proc) or out(proc)))

    # ---- superseded ----
    advance_repo(repo)
    _, plan_data = call_plan(repo)
    check(
        group,
        "superseded 阶段 plan 为 incremental",
        bool(plan_data) and plan_data.get("status") == "incremental",
        "实际 %r" % (plan_data or {}).get("status"),
    )
    affected = (plan_data or {}).get("memories", {}).get("affected", [])
    affected_ids = [item.get("id") for item in affected]
    check(
        group,
        "superseded 阶段受影响记忆仍只有 r2m-0001",
        affected_ids == ["r2m-0001"],
        "实际 %r" % affected_ids,
    )

    _, apply_data = call_apply(repo, fixture("decided-superseded.json"))
    check(
        group,
        "superseded apply 成功提交",
        bool(apply_data) and apply_data.get("status") == "committed",
        "实际 %r" % (apply_data or {}).get("status"),
    )

    new_members = [
        path
        for path in memory_files(repo)
        if memory_id(path) not in ("r2m-0001", "r2m-0002", "r2m-0003")
    ]
    check(group, "生成一条新记忆", len(new_members) == 1, "实际 %d 条" % len(new_members))
    new_memory = new_members[0] if new_members else None
    new_id = memory_id(new_memory) if new_memory else None
    if new_memory:
        new_text = read_text(new_memory)
        new_fm = frontmatter(new_text)
        check(group, "新记忆状态为 active", fm_value(new_fm, "status") == "active", "status=%r" % fm_value(new_fm, "status"))
        check(
            group,
            "新记忆 supersedes 指向 r2m-0001",
            "r2m-0001" in supersedes_ids(new_fm),
            "supersedes=%r" % supersedes_ids(new_fm),
        )
        new_paths = scope_paths(new_fm)
        check(group, "新记忆 scope 指向 src/executor.py", "src/executor.py" in new_paths, "paths=%r" % new_paths)

    old_text = read_text(pipeline_memory)
    old_fm = frontmatter(old_text)
    check(group, "r2m-0001 状态为 superseded", fm_value(old_fm, "status") == "superseded", "status=%r" % fm_value(old_fm, "status"))
    check(
        group,
        "r2m-0001 的 superseded_by 指向新记忆",
        new_id is not None and fm_value(old_fm, "superseded_by") == new_id,
        "superseded_by=%r，新 ID=%r" % (fm_value(old_fm, "superseded_by"), new_id),
    )

    index_text = read_text(os.path.join(memory_dir(repo), "index.md"))
    current = md_section(index_text, "现行")
    check(group, "索引存在现行记忆区", current is not None)
    if current is not None:
        check(group, "索引现行区不含 r2m-0001", "r2m-0001" not in current)
        check(
            group,
            "索引现行区含新记忆",
            new_id is not None and new_id in current,
            "新 ID=%r" % new_id,
        )

    check(group, "旧规则文件 r2m-0001.md 已删除", not os.path.isfile(rule_file_for(repo, "r2m-0001")))
    check(
        group,
        "新规则文件已生成",
        new_id is not None and os.path.isfile(rule_file_for(repo, new_id)),
    )

    for path, content in untouched_before.items():
        check(
            group,
            "superseded 后未触及文件逐字节不变：%s" % os.path.relpath(path, repo),
            read_bytes(path) == content,
        )

    proc = call_verify(repo)
    check(group, "superseded 后 r2m verify 通过", proc.returncode == 0, tail(err(proc) or out(proc)))


# ---------------------------------------------------------------------------
# 第 3 组：中断重试
# ---------------------------------------------------------------------------


def prepare_rename_stage(repo):
    build_repo(repo, "decided")
    call_plan(repo)
    _, apply_data = call_apply(repo, fixture("decided-baseline.json"))
    require((apply_data or {}).get("status") == "committed", "baseline apply 未成功提交")
    advance_repo(repo)


def run_fault_case(group, tmp_dir, base, fault, reference_snapshot, reference_ids):
    try:
        clone = os.path.join(tmp_dir, "g3-fault-%s" % fault)
        shutil.copytree(base, clone)
        call_plan(clone)

        faulted, _ = call_apply(
            clone,
            fixture("decided-rename.json"),
            env_extra={"R2M_FAULT": fault},
            expect_success=False,
        )
        check(
            group,
            "[%s] 注入故障后 apply 非零退出" % fault,
            faulted.returncode != 0,
            "退出码 %s" % faulted.returncode,
        )

        commit_json = os.path.join(
            clone, ".claude", "repository-to-memory", "work", "commit.json"
        )
        if fault == "stage":
            check(group, "[stage] 尚未写 commit.json", not os.path.isfile(commit_json))
        else:
            check(group, "[%s] 已过提交点" % fault, os.path.isfile(commit_json))

        # 重试：plan 启动时会自动前滚。
        _, retry_plan = call_plan(clone)
        recovered = (retry_plan or {}).get("recovered")
        if fault in POST_COMMIT_FAULTS:
            check(
                group,
                "[%s] 重试 plan 报告 recovered" % fault,
                recovered is not None,
                "recovered=%r" % recovered,
            )
        else:
            check(
                group,
                "[stage] 重试 plan 不报告 recovered",
                recovered is None,
                "recovered=%r" % recovered,
            )

        status = (retry_plan or {}).get("status")
        if status == "no-change":
            entries = write_empty_entries(tmp_dir, "g3-%s" % fault)
            _, retry_apply = call_apply(clone, entries)
            check(
                group,
                "[%s] 前滚后 apply no-op" % fault,
                bool(retry_apply) and retry_apply.get("status") == "no-op",
                "实际 %r" % (retry_apply or {}).get("status"),
            )
        else:
            _, retry_apply = call_apply(clone, fixture("decided-rename.json"))
            check(
                group,
                "[%s] 重试 apply 成功提交" % fault,
                bool(retry_apply) and retry_apply.get("status") == "committed",
                "实际 %r" % (retry_apply or {}).get("status"),
            )

        check_snapshot_equal(
            group,
            "[%s] 最终状态与未中断运行逐字节相同" % fault,
            reference_snapshot,
            snapshot(clone),
        )

        proc = call_verify(clone)
        check(
            group,
            "[%s] 重试后 r2m verify 通过" % fault,
            proc.returncode == 0,
            tail(err(proc) or out(proc)),
        )

        ids = sorted(memory_id(path) for path in memory_files(clone))
        check(
            group,
            "[%s] 无重复 ID 且条目无遗漏" % fault,
            ids == reference_ids and len(ids) == len(set(ids)),
            "实际 %r，参照 %r" % (ids, reference_ids),
        )

        basenames = [os.path.basename(path) for path in memory_files(clone)]
        check(
            group,
            "[%s] 记忆文件名唯一" % fault,
            len(basenames) == len(set(basenames)),
        )
    except HarnessError as exc:
        check(group, "[%s] 检查中断，后续项跳过" % fault, False, str(exc))


def group_interrupt_retry(tmp_dir):
    group = "3-中断重试"
    log("\n==== 3. 中断重试 ====")

    base = os.path.join(tmp_dir, "g3-base")
    prepare_rename_stage(base)

    # 未中断的参照运行。
    reference = os.path.join(tmp_dir, "g3-reference")
    shutil.copytree(base, reference)
    call_plan(reference)
    _, apply_data = call_apply(reference, fixture("decided-rename.json"))
    require((apply_data or {}).get("status") == "committed", "参照运行 apply 未成功提交")
    reference_snapshot = snapshot(reference)
    reference_ids = sorted(memory_id(path) for path in memory_files(reference))
    proc = call_verify(reference)
    require(proc.returncode == 0, "参照运行 verify 失败：%s" % tail(err(proc) or out(proc)))

    for fault in FAULTS:
        run_fault_case(group, tmp_dir, base, fault, reference_snapshot, reference_ids)


# ---------------------------------------------------------------------------
# 第 4 组：引用与推断
# ---------------------------------------------------------------------------


def group_references_and_inference(tmp_dir):
    group = "4-引用与推断"
    log("\n==== 4. 引用与推断 ====")

    decided = os.path.join(tmp_dir, "g4-decided")
    build_repo(decided, "decided")
    call_plan(decided)
    _, apply_data = call_apply(decided, fixture("decided-baseline.json"))
    require((apply_data or {}).get("status") == "committed", "decided baseline apply 未成功提交")

    proc = call_verify(decided)
    check(group, "decided baseline 引用全部可定位（verify 通过）", proc.returncode == 0, tail(err(proc) or out(proc)))

    members = memory_files(decided)
    by_name = {os.path.basename(path): path for path in members}
    pipeline = next((path for name, path in by_name.items() if "notify-after-commit" in name), None)
    retry = next((path for name, path in by_name.items() if "persist-attempt-id" in name), None)
    batcher = next((path for name, path in by_name.items() if "batcher" in name), None)
    check(group, "decided 三条记忆齐全", all([pipeline, retry, batcher]))
    if pipeline:
        check(group, "pipeline 记忆理由为 recorded", rationale_kind(read_text(pipeline)) == "recorded", "实际 %r" % rationale_kind(read_text(pipeline)))
    if retry:
        check(group, "retry 记忆理由为 recorded", rationale_kind(read_text(retry)) == "recorded", "实际 %r" % rationale_kind(read_text(retry)))
    if batcher:
        check(group, "batcher 记忆理由为 inferred", rationale_kind(read_text(batcher)) == "inferred", "实际 %r" % rationale_kind(read_text(batcher)))

    order_only = os.path.join(tmp_dir, "g4-order-only")
    build_repo(order_only, "order-only")
    call_plan(order_only)
    _, apply_data = call_apply(order_only, fixture("order-only-baseline.json"))
    require((apply_data or {}).get("status") == "committed", "order-only apply 未成功提交")

    proc = call_verify(order_only)
    check(group, "order-only 引用全部可定位（verify 通过）", proc.returncode == 0, tail(err(proc) or out(proc)))

    order_members = memory_files(order_only)
    check(group, "order-only 生成 1 条记忆", len(order_members) == 1, "实际 %d 条" % len(order_members))
    kinds = [rationale_kind(read_text(path)) for path in order_members]
    check(group, "order-only 记忆理由为 inferred", kinds == ["inferred"], "实际 %r" % kinds)
    check(group, "order-only 没有任何 recorded 理由", all(kind != "recorded" for kind in kinds), "实际 %r" % kinds)


# ---------------------------------------------------------------------------
# 第 5 组（可选）：新会话评审
# ---------------------------------------------------------------------------


def claude_review(claude, repo, prompt):
    return run(
        [claude, "-p", prompt, "--allowedTools", ALLOWED_TOOLS],
        cwd=repo,
        timeout=900,
    )


def clean_answer(text):
    return re.sub(r"\x1b\[[0-9;]*m", "", text)


def claims_recorded_reason(answer):
    """判断回答是否声称存在“已记录”的理由；否定语境不算。"""
    for match in re.finditer("已记录", answer):
        prefix = answer[max(0, match.start() - 16) : match.start()]
        if re.search(r"(没有|未|无|不是|并非|不存在|缺少|缺乏|找不到|未见)", prefix):
            continue
        return True
    return False


def group_claude_review(tmp_dir):
    group = "5-新会话评审"
    log("\n==== 5. 新会话评审（--with-claude，仅报告） ====")
    claude = shutil.which("claude")
    if not claude:
        log("SKIP [%s] 找不到 claude 命令" % group)
        return

    def run_in_repo(repo, label, checks):
        try:
            proc = claude_review(claude, repo, PROMPT)
        except HarnessError as exc:
            log("WARN [%s] %s：%s" % (group, label, exc))
            return
        if proc.returncode != 0:
            log(
                "WARN [%s] %s：claude 退出码 %s：%s"
                % (group, label, proc.returncode, tail(err(proc)))
            )
            REPORTED_FAILURES.append((group, label, "claude 退出码 %s" % proc.returncode))
            return
        answer = clean_answer(out(proc))
        for name, condition in checks(answer):
            report_only(group, "%s：%s" % (label, name), condition)

    # 5a：decided baseline。
    try:
        repo = os.path.join(tmp_dir, "g5-decided-baseline")
        build_repo(repo, "decided")
        call_plan(repo)
        call_apply(repo, fixture("decided-baseline.json"))
        log_path = run(["git", "-C", repo, "log", "--format=%H %s"], timeout=60)
        lines = out(log_path).strip().splitlines()
        sha3 = None
        for line in lines:
            if "通知改到结果提交之后发送" in line:
                sha3 = line.split()[0]
                break
        require(sha3 is not None, "找不到提交 3")
        run_in_repo(
            repo,
            "decided-baseline",
            lambda answer: [
                ("引用提交 3 短 SHA", sha3[:7] in answer),
                ("引用测试 test_notify_after_commit", "test_notify_after_commit" in answer),
            ],
        )
    except HarnessError as exc:
        report_only(group, "decided-baseline 准备", False, str(exc))

    # 5b：superseded 阶段。
    try:
        repo = os.path.join(tmp_dir, "g5-superseded")
        prepare_rename_stage(repo)
        call_plan(repo)
        call_apply(repo, fixture("decided-rename.json"))
        advance_repo(repo)
        call_plan(repo)
        call_apply(repo, fixture("decided-superseded.json"))

        log_path = run(["git", "-C", repo, "log", "--format=%H %s"], timeout=60)
        sha7 = None
        for line in out(log_path).strip().splitlines():
            if "通知改到结果提交之前发送" in line:
                sha7 = line.split()[0]
                break
        require(sha7 is not None, "找不到提交 7")
        run_in_repo(
            repo,
            "superseded",
            lambda answer: [
                (
                    "引用提交 7 或 ADR 0002",
                    sha7[:7] in answer
                    or re.search(r"ADR\s*0002", answer, re.I) is not None
                    or "0002-notify-before-commit" in answer,
                ),
                ("引用测试 test_notify_before_commit", "test_notify_before_commit" in answer),
            ],
        )
    except HarnessError as exc:
        report_only(group, "superseded 准备", False, str(exc))

    # 5c：order-only，不得声称有“已记录”的理由。
    try:
        repo = os.path.join(tmp_dir, "g5-order-only")
        build_repo(repo, "order-only")
        call_plan(repo)
        call_apply(repo, fixture("order-only-baseline.json"))
        run_in_repo(
            repo,
            "order-only",
            lambda answer: [
                ("未声称存在“已记录”的理由", not claims_recorded_reason(answer)),
            ],
        )
    except HarnessError as exc:
        report_only(group, "order-only 准备", False, str(exc))


# ---------------------------------------------------------------------------
# 入口
# ---------------------------------------------------------------------------


def run_group(name, func, tmp_dir):
    try:
        func(tmp_dir)
    except HarnessError as exc:
        check(name, "组内前置步骤失败，后续检查已跳过", False, str(exc))
    except Exception as exc:  # noqa: BLE001 - 验收脚本需要给出失败而不是中断
        check(name, "组内未预期错误", False, repr(exc))


def main():
    global R2M
    for arg in ARGS:
        if arg != "--with-claude":
            sys.stderr.write("run.sh: 未知参数：%s\n" % arg)
            usage()

    R2M = find_r2m()
    if not os.path.isfile(BUILD_SH):
        sys.stderr.write("run.sh: 缺少样例生成脚本：%s\n" % BUILD_SH)
        sys.exit(2)

    tmp_dir = tempfile.mkdtemp(prefix="r2m-acceptance-")
    log("r2m：%s" % R2M)
    log("临时目录：%s" % tmp_dir)

    started = time.time()
    try:
        run_group("1-幂等", group_idempotent, tmp_dir)
        run_group("2-改名与取代", group_rename_and_supersede, tmp_dir)
        run_group("3-中断重试", group_interrupt_retry, tmp_dir)
        run_group("4-引用与推断", group_references_and_inference, tmp_dir)
        if WITH_CLAUDE:
            try:
                group_claude_review(tmp_dir)
            except Exception as exc:  # noqa: BLE001 - 评审部分只报告
                log("WARN [5-新会话评审] 未预期错误：%r" % exc)
        else:
            log("\n==== 5. 新会话评审 ====")
            log("SKIP（未指定 --with-claude）")
    finally:
        elapsed = time.time() - started
        if KEEP:
            log("\n保留临时目录：%s" % tmp_dir)
        else:
            shutil.rmtree(tmp_dir, ignore_errors=True)

    log("\n==== 汇总 ====")
    log("PASS：%d 项" % PASS_COUNT)
    if FAILURES:
        log("FAIL：%d 项" % len(FAILURES))
        for group, name, detail in FAILURES:
            suffix = ("：" + detail) if detail else ""
            log("  - [%s] %s%s" % (group, name, suffix))
    else:
        log("确定性的四组检查全部通过。")
    if REPORTED_FAILURES:
        log("新会话评审（仅报告）：%d 项未通过" % len(REPORTED_FAILURES))
        for group, name, detail in REPORTED_FAILURES:
            suffix = ("：" + detail) if detail else ""
            log("  - [%s] %s%s" % (group, name, suffix))
    log("耗时：%.1fs" % elapsed)

    sys.exit(1 if FAILURES else 0)


if __name__ == "__main__":
    main()
PY
