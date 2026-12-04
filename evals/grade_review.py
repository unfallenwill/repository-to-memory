#!/usr/bin/env python3
"""Prepare blind grading packets for the review evals (7-9) and collect the results.

The review evals are semantic: a grader agent reads the answer and decides whether
each expectation holds. Graders must not know which configuration produced an
answer, so this script copies the report and a readable transcript into a packet
named only A or B, and strips the run directory from every path.

  python3 evals/grade_review.py --iteration 1 --prepare
      -> evals/workspace/iteration-1/_grading/eval-<id>/<A|B>/{report.md,transcript.md,expectations.json,facts.md}
  python3 evals/grade_review.py --iteration 1 --collect
      -> copies each packet's grading.json into the run directory it came from
"""

from __future__ import annotations

import argparse
import json
import random
import re
import shutil
import subprocess
import sys
from pathlib import Path

SKILL = Path(__file__).resolve().parent.parent
EVALS = json.loads((SKILL / "evals" / "evals.json").read_text(encoding="utf-8"))["evals"]
BY_ID = {e["id"]: e for e in EVALS}
WORK = SKILL / "evals" / "workspace"
REVIEW_EVALS = [7, 8, 9]
CONFIGS = ["with_skill", "without_skill"]


def run_dir_for(iter_dir: Path, eval_id: int, config: str) -> Path:
    return iter_dir / f"eval-{eval_id}-{BY_ID[eval_id]['name']}" / config / "run-1"


def sh(cmd: list[str], cwd: Path | None = None) -> str:
    p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=60)
    return p.stdout if p.returncode == 0 else ""


def render_transcript(jsonl: Path, run_dir: Path) -> str:
    """Turn the stream-json transcript into readable markdown, with the run path removed."""
    repo = str(run_dir / "repo")
    out: list[str] = []
    for line in jsonl.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        msg = ev.get("message") or {}
        content = msg.get("content")
        role = ev.get("type")
        if role == "user" and isinstance(content, str):
            out.append(f"## 用户\n\n{content}\n")
            continue
        if not isinstance(content, list):
            continue
        for c in content:
            if not isinstance(c, dict):
                continue
            if role == "assistant" and c.get("type") == "text":
                out.append(f"## 助手\n\n{c.get('text', '')}\n")
            elif role == "assistant" and c.get("type") == "tool_use":
                inp = json.dumps(c.get("input") or {}, ensure_ascii=False, indent=2)
                out.append(f"### 工具调用：{c.get('name')}\n\n```json\n{inp}\n```\n")
            elif role == "user" and c.get("type") == "tool_result":
                body = c.get("content")
                if isinstance(body, list):
                    body = "\n".join(x.get("text", "") for x in body if isinstance(x, dict))
                text = str(body or "")
                if len(text) > 3000:
                    text = text[:3000] + "\n…（已截断）"
                flag = "（出错）" if c.get("is_error") else ""
                out.append(f"#### 工具结果{flag}\n\n```\n{text}\n```\n")
    text = "\n".join(out)
    return text.replace(repo, "<仓库>").replace(str(run_dir), "<运行目录>")


def repo_facts(repo: Path) -> str:
    """What the repository itself contains: history, tests, design docs, and the pipeline source."""
    parts = ["# 仓库事实（评分依据）\n",
             "以下是仓库里客观存在的内容。回答中的事实性陈述应与这里一致。\n",
             "## 提交历史（完整说明）\n", "```", sh(["git", "log", "--reverse", "--format=%h %s%n%b"], repo).strip(), "```\n"]
    tests = []
    for f in sorted(repo.glob("tests/test_*.py")):
        names = re.findall(r"^\s*def (test_\w+)", f.read_text(encoding="utf-8", errors="replace"), re.M)
        tests.append(f"{f.relative_to(repo)}: {', '.join(names) or '（没有测试函数）'}")
    parts += ["## 测试文件与测试函数\n", "```", "\n".join(tests) or "（没有 tests/ 目录）", "```\n"]
    docs = sorted(p for p in repo.glob("docs/**/*.md") if p.is_file())
    if docs:
        parts.append("## 设计文档\n")
        for d in docs:
            parts += [f"### {d.relative_to(repo)}\n", "```", d.read_text(encoding="utf-8", errors="replace").strip(), "```\n"]
    else:
        parts += ["## 设计文档\n", "（仓库里没有 docs/ 下的设计文档）\n"]
    for src in sorted(repo.glob("src/*.py")):
        parts += [f"## 源码 {src.relative_to(repo)}\n", "```python",
                  src.read_text(encoding="utf-8", errors="replace").rstrip(), "```\n"]
    return "\n".join(parts)


def prepare(iter_dir: Path) -> None:
    root = iter_dir / "_grading"
    if root.exists():
        shutil.rmtree(root)
    rng = random.Random(iter_dir.name)
    for eval_id in REVIEW_EVALS:
        ev = BY_ID[eval_id]
        order = CONFIGS[:]
        rng.shuffle(order)
        for label, config in zip("AB", order):
            run_dir = run_dir_for(iter_dir, eval_id, config)
            if not (run_dir / "session_meta.json").exists():
                print(f"[{ev['name']}/{config}] 未运行，跳过")
                continue
            packet = root / f"eval-{eval_id}" / label
            packet.mkdir(parents=True)
            (packet / "report.md").write_text(
                (run_dir / "outputs" / "report.md").read_text(encoding="utf-8", errors="replace"), encoding="utf-8")
            (packet / "transcript.md").write_text(
                render_transcript(run_dir / "transcript.jsonl", run_dir), encoding="utf-8")
            (packet / "expectations.json").write_text(
                json.dumps(ev["expectations"], ensure_ascii=False, indent=2), encoding="utf-8")
            (packet / "facts.md").write_text(repo_facts(run_dir / "repo"), encoding="utf-8")
            (packet / "config.txt").write_text(config, encoding="utf-8")  # for --collect only; graders are not told
            print(f"[{ev['name']}/{config}] -> {packet.relative_to(SKILL)}")
    (root / "README.md").write_text(
        "每个 eval 下有 A、B 两个包，顺序随机，评分 agent 不知道哪个来自哪种配置。\n"
        "评分 agent 只读 report.md、transcript.md、expectations.json、facts.md，把结果写到同目录的 grading.json。\n",
        encoding="utf-8")


def collect(iter_dir: Path) -> None:
    root = iter_dir / "_grading"
    for eval_id in REVIEW_EVALS:
        for label in "AB":
            packet = root / f"eval-{eval_id}" / label
            if not (packet / "grading.json").exists():
                print(f"[eval {eval_id}/{label}] 缺少 grading.json")
                continue
            config = (packet / "config.txt").read_text(encoding="utf-8").strip()
            run_dir = run_dir_for(iter_dir, eval_id, config)
            grading = json.loads((packet / "grading.json").read_text(encoding="utf-8"))
            exps = grading.get("expectations") or []
            passed = sum(1 for e in exps if e.get("passed"))
            grading["summary"] = {"passed": passed, "failed": len(exps) - passed, "total": len(exps),
                                  "pass_rate": round(passed / len(exps), 4) if exps else 0.0}
            (run_dir / "grading.json").write_text(json.dumps(grading, ensure_ascii=False, indent=2), encoding="utf-8")
            print(f"[{BY_ID[eval_id]['name']}/{config}] {passed}/{len(exps)}")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--iteration", type=int, required=True)
    ap.add_argument("--prepare", action="store_true")
    ap.add_argument("--collect", action="store_true")
    args = ap.parse_args()
    iter_dir = WORK / f"iteration-{args.iteration}"
    if args.prepare:
        prepare(iter_dir)
    if args.collect:
        collect(iter_dir)
    return 0


if __name__ == "__main__":
    sys.exit(main())
