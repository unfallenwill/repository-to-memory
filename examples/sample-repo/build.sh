#!/usr/bin/env bash
#
# 生成 repository-to-memory 验收样例仓库。
#
# 用法：
#   build.sh <DIR> init --variant decided|order-only
#   build.sh <DIR> advance
#
# decided 变体：
#   init 生成 baseline（提交 1-5），advance 依次追加 rename（提交 6）与
#   superseded（提交 7）。order-only 变体只有提交 1。
#
# 所有提交使用固定作者、固定提交时间，并隔离全局/系统 Git 配置，
# 关闭 commit.gpgsign 与 core.autocrlf，保证提交 SHA 可复现。
set -euo pipefail

if ! command -v python3 >/dev/null 2>&1; then
  echo "build.sh: 需要 python3。" >&2
  exit 2
fi

exec python3 - "$@" <<'PY'
import os
import subprocess
import sys

AUTHOR_NAME = "样例作者"
AUTHOR_EMAIL = "sample@example.com"

# 固定的提交时间（含时区）。decided 变体按顺序使用。
DATES = [
    "2026-01-05T09:00:00+08:00",
    "2026-01-05T09:10:00+08:00",
    "2026-01-05T09:20:00+08:00",
    "2026-01-05T09:30:00+08:00",
    "2026-01-05T09:40:00+08:00",
    "2026-01-06T09:00:00+08:00",
    "2026-01-06T09:10:00+08:00",
]

SUBJECT_1 = "feat: 任务执行管线与结果存储"
SUBJECT_2 = "feat(retry): 重试前先持久化 attempt_id"
SUBJECT_3 = "fix(pipeline): 通知改到结果提交之后发送"
SUBJECT_4 = "feat(batcher): 新增批量写入器"
SUBJECT_5 = "docs: 补充 README 运行说明"
SUBJECT_6 = "refactor(pipeline): pipeline.py 改名为 executor.py"
SUBJECT_7 = "feat(pipeline): 通知改到结果提交之前发送"

BODY_2 = (
    "重试若不记录 attempt_id，同一个 job 被重复执行时下游会看到两次副作用。"
    "`run_with_retry()` 在每次尝试前把 attempt_id 写入 store，并新增测试覆盖。"
)
BODY_3 = (
    "消费者收到通知后会立刻按 job_id 读取结果。"
    "通知若先于 commit 发出，消费者会读不到结果（get 返回 None），"
    "把上游任务误判为失败并触发重跑。改为先 commit 再 notify，并新增测试固定这个顺序。"
)
BODY_7 = (
    "消费者已改为在结果暂不可见时轮询重试（最多 3 次），不再依赖通知时结果已就绪。"
    "因此把 notify 移到 commit 之前以降低端到端延迟；"
    "提交失败时消费者会在轮询超时后告警。本变更取代 ADR 0001。"
)

INIT_PY = '"""repository-to-memory 样例任务执行管线。"""\n'

README_V1 = """# sample-pipeline

一个用于 repository-to-memory 验收的最小任务执行管线。

## 组成

- `src/pipeline.py`：任务执行管线
- `src/store.py`：结果存储
- `src/notify.py`：完成通知

## 测试

    python3 -m unittest discover -s tests
"""

README_V2 = README_V1 + """
## 运行

```python
from src.pipeline import Pipeline

Pipeline().run("job-1", "ok")
```
"""

STORE_PY = '''"""任务结果的持久化存储。"""


class Store:
    """以 job_id 为键保存任务结果（Store.commit / Store.get）。"""

    def __init__(self):
        self._results = {}

    def commit(self, job_id, result):
        """保存结果，返回是否首次写入。"""
        first = job_id not in self._results
        self._results[job_id] = result
        return first

    def get(self, job_id):
        """读取结果；尚未提交时返回 None。"""
        return self._results.get(job_id)
'''

NOTIFY_PY = '''"""任务完成通知。"""


class Notifier:
    """记录发出的通知（Notifier.send），便于测试断言通知时刻的存储状态。"""

    def __init__(self):
        self.sent = []

    def send(self, job_id, result):
        self.sent.append((job_id, result))
'''

# 提交 1：此时 run() 先 notify 再 commit（有意保留的缺陷）。
PIPELINE_NOTIFY_FIRST = '''"""任务执行管线。"""

from src.notify import Notifier
from src.store import Store


class Pipeline:
    """执行任务并发出完成通知（入口为 Pipeline.run）。"""

    def __init__(self, store=None, notifier=None):
        self.store = store or Store()
        self.notifier = notifier or Notifier()

    def run(self, job_id, result):
        self.notifier.send(job_id, result)
        self.store.commit(job_id, result)
        return result
'''

# 提交 3（以及 order-only 变体）：先 commit 再 notify。
PIPELINE_COMMIT_FIRST = '''"""任务执行管线。"""

from src.notify import Notifier
from src.store import Store


class Pipeline:
    """执行任务并发出完成通知（入口为 Pipeline.run）。"""

    def __init__(self, store=None, notifier=None):
        self.store = store or Store()
        self.notifier = notifier or Notifier()

    def run(self, job_id, result):
        self.store.commit(job_id, result)
        self.notifier.send(job_id, result)
        return result
'''

RETRY_PY = '''"""带重试的任务执行。"""


def run_with_retry(store, job_id, result, attempts=3):
    """每次尝试前记录 attempt_id，再提交任务结果。"""
    for attempt_id in range(1, attempts + 1):
        store.commit("attempt:%s" % job_id, attempt_id)
        try:
            store.commit(job_id, result)
            return result
        except RuntimeError:
            if attempt_id == attempts:
                raise
    raise RuntimeError("unreachable")
'''

TEST_RETRY_PY = '''"""run_with_retry 的 attempt_id 持久化测试。"""

import unittest

from src.retry import run_with_retry
from src.store import Store


class FlakyStore(Store):
    """首次提交结果时失败，用于触发一次重试。"""

    def __init__(self, failures=1):
        super().__init__()
        self.failures = failures
        self.attempt_ids = []

    def commit(self, job_id, result):
        if job_id.startswith("attempt:"):
            self.attempt_ids.append(result)
            return super().commit(job_id, result)
        if self.failures:
            self.failures -= 1
            raise RuntimeError("结果提交失败")
        return super().commit(job_id, result)


class RunWithRetryTest(unittest.TestCase):
    def test_attempt_id_persisted_before_each_attempt(self):
        store = FlakyStore()
        run_with_retry(store, "job-1", "ok", attempts=3)
        self.assertEqual(store.attempt_ids, [1, 2])

    def test_result_committed_after_retry(self):
        store = FlakyStore()
        run_with_retry(store, "job-1", "ok", attempts=3)
        self.assertEqual(store.get("job-1"), "ok")


if __name__ == "__main__":
    unittest.main()
'''

TEST_PIPELINE_NOTIFY_AFTER = '''"""Pipeline 的完成通知顺序测试。"""

import unittest

from src.notify import Notifier
from src.pipeline import Pipeline
from src.store import Store


class RecordingNotifier(Notifier):
    """发送通知时记录 store 中是否已有结果。"""

    def __init__(self, store):
        super().__init__()
        self._store = store
        self.seen = []

    def send(self, job_id, result):
        self.seen.append(self._store.get(job_id))
        super().send(job_id, result)


class PipelineTest(unittest.TestCase):
    def test_notify_after_commit(self):
        store = Store()
        notifier = RecordingNotifier(store)
        Pipeline(store, notifier).run("job-1", "ok")
        self.assertEqual(notifier.seen, ["ok"])


if __name__ == "__main__":
    unittest.main()
'''

# 提交 6：仅把 import 改成 executor，断言不变。
TEST_PIPELINE_NOTIFY_AFTER_RENAMED = TEST_PIPELINE_NOTIFY_AFTER.replace(
    "from src.pipeline import Pipeline", "from src.executor import Pipeline"
)

# 提交 7：通知先于提交，断言通知时结果尚不可见。
TEST_PIPELINE_NOTIFY_BEFORE = '''"""Executor 的完成通知顺序测试。"""

import unittest

from src.executor import Pipeline
from src.notify import Notifier
from src.store import Store


class RecordingNotifier(Notifier):
    """发送通知时记录 store 中是否已有结果。"""

    def __init__(self, store):
        super().__init__()
        self._store = store
        self.seen = []

    def send(self, job_id, result):
        self.seen.append(self._store.get(job_id))
        super().send(job_id, result)


class PipelineTest(unittest.TestCase):
    def test_notify_before_commit(self):
        store = Store()
        notifier = RecordingNotifier(store)
        Pipeline(store, notifier).run("job-1", "ok")
        self.assertEqual(notifier.seen, [None])


if __name__ == "__main__":
    unittest.main()
'''

ADR_0001_ADOPTED = """# ADR 0001：通知在结果提交之后发送

- 状态：已采纳
- 日期：2026-01-05
- 决策者：样例团队

## 背景

消费者收到任务完成通知后，会立刻按 job_id 调用 `Store.get()` 读取结果。

## 决策

`Pipeline.run()` 必须先调用 `store.commit()` 保存结果，再调用 `notifier.send()` 发送通知，顺序不可调换。

## 后果

通知若先于 commit 发出，消费者会读不到结果（get 返回 None），把上游任务误判为失败并触发重跑。
"""

ADR_0001_SUPERSEDED = ADR_0001_ADOPTED.replace(
    "- 状态：已采纳", "- 状态：已取代（由 ADR 0002 取代）"
)

ADR_0002 = """# ADR 0002：通知在结果提交之前发送

- 状态：已采纳
- 日期：2026-01-06
- 决策者：样例团队

## 背景

消费者已改为在结果暂不可见时轮询重试（最多 3 次），不再依赖通知时结果已就绪。

## 决策

`Executor.run()` 先调用 `notifier.send()` 发送通知，再调用 `store.commit()` 保存结果。

## 后果

提交失败时，消费者会在轮询超时后告警；端到端延迟因此降低。本 ADR 取代 ADR 0001。
"""

BATCHER_PY = '''"""批量写入器。"""


class Batcher:
    """先落盘再确认的批量写入器（Batcher.finish / Batcher.flush / Batcher.ack）。"""

    def __init__(self, store):
        self.store = store
        self._pending = []

    def add(self, job_id, result):
        self._pending.append((job_id, result))

    def finish(self):
        self.flush()
        self.ack()

    def flush(self):
        for job_id, result in self._pending:
            self.store.commit(job_id, result)
        self._pending.clear()

    def ack(self):
        """通知上游批次已完成。"""
        return True
'''


def fail(message, code=1):
    sys.stderr.write("build.sh: %s\n" % message)
    sys.exit(code)


def usage():
    sys.stderr.write(
        "用法：\n"
        "  build.sh <DIR> init --variant decided|order-only\n"
        "  build.sh <DIR> advance\n"
    )
    sys.exit(2)


def git_env(extra=None):
    # 去掉调用方环境里的 GIT_*（GIT_DIR、GIT_INDEX_FILE 等），
    # 再用 /dev/null 屏蔽全局与系统配置，保证提交 SHA 只由仓库内容决定。
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    env.update(
        {
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_SYSTEM": os.devnull,
            "GIT_TERMINAL_PROMPT": "0",
            "GIT_AUTHOR_NAME": AUTHOR_NAME,
            "GIT_AUTHOR_EMAIL": AUTHOR_EMAIL,
            "GIT_COMMITTER_NAME": AUTHOR_NAME,
            "GIT_COMMITTER_EMAIL": AUTHOR_EMAIL,
            "LC_ALL": "C.UTF-8",
            "LANG": "C.UTF-8",
        }
    )
    if extra:
        env.update(extra)
    return env


def run_git(cwd, args, extra_env=None, check=True):
    try:
        proc = subprocess.run(
            ["git"] + args,
            cwd=cwd,
            env=git_env(extra_env),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
    except FileNotFoundError:
        fail("找不到 git，请先安装 Git。", 2)
    if check and proc.returncode != 0:
        sys.stderr.write("git %s 失败：\n" % " ".join(args))
        sys.stderr.write(proc.stderr.decode("utf-8", "replace"))
        sys.exit(1)
    return proc


def configure(repo):
    for key, value in [
        ("user.name", AUTHOR_NAME),
        ("user.email", AUTHOR_EMAIL),
        ("commit.gpgsign", "false"),
        ("tag.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("core.fileMode", "false"),
        ("i18n.commitEncoding", "UTF-8"),
    ]:
        run_git(repo, ["config", key, value])


def init_repo(repo):
    if os.path.exists(repo):
        if not os.path.isdir(repo):
            fail("路径已存在且不是目录：%s" % repo)
        if os.listdir(repo):
            fail("目录已存在且非空：%s" % repo)
    else:
        os.makedirs(repo)

    # 显式使用 SHA-1，避免受 init.defaultObjectFormat 影响；
    # 老版本 Git 不支持该参数时退回默认（老版本没有 SHA-256 选项）。
    proc = run_git(repo, ["init", "-q", "--object-format=sha1"], check=False)
    if proc.returncode != 0:
        proc = run_git(repo, ["init", "-q"], check=False)
        if proc.returncode != 0:
            sys.stderr.write(proc.stderr.decode("utf-8", "replace"))
            fail("git init 失败：%s" % repo, 2)

    fmt_proc = run_git(repo, ["rev-parse", "--show-object-format"], check=False)
    fmt = fmt_proc.stdout.decode("utf-8", "replace").strip()
    if fmt and fmt != "sha1":
        fail("仓库对象格式为 %s，验收样例需要 sha1。" % fmt)
    configure(repo)


def write_file(repo, rel_path, content):
    full = os.path.join(repo, *rel_path.split("/"))
    parent = os.path.dirname(full)
    if parent:
        os.makedirs(parent, exist_ok=True)
    with open(full, "w", encoding="utf-8", newline="\n") as handle:
        handle.write(content)
    os.chmod(full, 0o644)


def commit(repo, subject, body, date, paths):
    run_git(repo, ["add", "--"] + paths)
    args = ["commit", "--no-verify", "--cleanup=whitespace", "-q", "-m", subject]
    if body:
        args.extend(["-m", body])
    run_git(
        repo,
        args,
        extra_env={"GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date},
    )


def init_decided(repo):
    write_file(repo, "README.md", README_V1)
    write_file(repo, "src/__init__.py", INIT_PY)
    write_file(repo, "src/store.py", STORE_PY)
    write_file(repo, "src/notify.py", NOTIFY_PY)
    write_file(repo, "src/pipeline.py", PIPELINE_NOTIFY_FIRST)
    commit(
        repo,
        SUBJECT_1,
        None,
        DATES[0],
        ["README.md", "src/__init__.py", "src/store.py", "src/notify.py", "src/pipeline.py"],
    )

    write_file(repo, "src/retry.py", RETRY_PY)
    write_file(repo, "tests/test_retry.py", TEST_RETRY_PY)
    commit(repo, SUBJECT_2, BODY_2, DATES[1], ["src/retry.py", "tests/test_retry.py"])

    write_file(repo, "src/pipeline.py", PIPELINE_COMMIT_FIRST)
    write_file(repo, "tests/test_pipeline.py", TEST_PIPELINE_NOTIFY_AFTER)
    write_file(repo, "docs/adr/0001-notify-after-commit.md", ADR_0001_ADOPTED)
    commit(
        repo,
        SUBJECT_3,
        BODY_3,
        DATES[2],
        [
            "src/pipeline.py",
            "tests/test_pipeline.py",
            "docs/adr/0001-notify-after-commit.md",
        ],
    )

    write_file(repo, "src/batcher.py", BATCHER_PY)
    commit(repo, SUBJECT_4, None, DATES[3], ["src/batcher.py"])

    write_file(repo, "README.md", README_V2)
    commit(repo, SUBJECT_5, None, DATES[4], ["README.md"])


def init_order_only(repo):
    write_file(repo, "README.md", README_V1)
    write_file(repo, "src/__init__.py", INIT_PY)
    write_file(repo, "src/store.py", STORE_PY)
    write_file(repo, "src/notify.py", NOTIFY_PY)
    write_file(repo, "src/pipeline.py", PIPELINE_COMMIT_FIRST)
    commit(
        repo,
        SUBJECT_1,
        None,
        DATES[0],
        ["README.md", "src/__init__.py", "src/store.py", "src/notify.py", "src/pipeline.py"],
    )


def advance_rename(repo):
    run_git(repo, ["mv", "src/pipeline.py", "src/executor.py"])
    write_file(repo, "tests/test_pipeline.py", TEST_PIPELINE_NOTIFY_AFTER_RENAMED)
    commit(
        repo,
        SUBJECT_6,
        None,
        DATES[5],
        ["src/executor.py", "tests/test_pipeline.py"],
    )


def advance_superseded(repo):
    write_file(repo, "src/executor.py", PIPELINE_NOTIFY_FIRST)
    write_file(repo, "tests/test_pipeline.py", TEST_PIPELINE_NOTIFY_BEFORE)
    write_file(repo, "docs/adr/0002-notify-before-commit.md", ADR_0002)
    write_file(repo, "docs/adr/0001-notify-after-commit.md", ADR_0001_SUPERSEDED)
    commit(
        repo,
        SUBJECT_7,
        BODY_7,
        DATES[6],
        [
            "src/executor.py",
            "tests/test_pipeline.py",
            "docs/adr/0001-notify-after-commit.md",
            "docs/adr/0002-notify-before-commit.md",
        ],
    )


def advance(repo):
    if not os.path.isdir(os.path.join(repo, ".git")):
        fail("不是 Git 仓库（缺少 .git）：%s" % repo, 2)
    subjects_proc = run_git(repo, ["log", "--format=%s"])
    subjects = subjects_proc.stdout.decode("utf-8", "replace").splitlines()
    if not subjects:
        fail("仓库还没有提交，无法 advance：%s" % repo, 2)
    head_subject = subjects[0]
    if head_subject == SUBJECT_5:
        advance_rename(repo)
    elif head_subject == SUBJECT_6:
        advance_superseded(repo)
    elif head_subject == SUBJECT_1:
        fail("order-only 变体没有后续阶段。", 2)
    else:
        fail("当前 HEAD 不在 decided 变体的阶段序列中：%s" % head_subject, 2)


def print_summary(repo):
    log_proc = run_git(repo, ["log", "--reverse", "--format=%H %s"])
    print("样例仓库：%s" % repo)
    print(log_proc.stdout.decode("utf-8", "replace").rstrip())
    head_proc = run_git(repo, ["rev-parse", "HEAD"])
    print("HEAD：%s" % head_proc.stdout.decode("utf-8").strip())


def main(argv):
    if len(argv) < 2:
        usage()
    repo = argv[0]
    command = argv[1]
    rest = argv[2:]

    if command == "init":
        variant = "decided"
        index = 0
        while index < len(rest):
            arg = rest[index]
            if arg == "--variant":
                if index + 1 >= len(rest):
                    usage()
                variant = rest[index + 1]
                index += 2
            elif arg.startswith("--variant="):
                variant = arg.split("=", 1)[1]
                index += 1
            else:
                fail("未知参数：%s" % arg, 2)
        if variant not in ("decided", "order-only"):
            fail("未知变体：%s（可选 decided、order-only）" % variant, 2)
        init_repo(repo)
        if variant == "decided":
            init_decided(repo)
        else:
            init_order_only(repo)
        print_summary(repo)
        return

    if command == "advance":
        if rest:
            fail("advance 不接受额外参数：%s" % " ".join(rest), 2)
        advance(repo)
        print_summary(repo)
        return

    usage()


if __name__ == "__main__":
    main(sys.argv[1:])
PY
