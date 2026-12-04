#!/usr/bin/env python3
"""Grade the extraction evals (1-6) of repository-to-memory programmatically.

Reads evals/workspace/iteration-N/<eval-name>/<config>/ and writes grading.json
next to outputs/. Review evals (7-9) are semantic and are graded by a grader
agent instead; this script only reports that they are waiting for one.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

SKILL = Path(__file__).resolve().parent.parent
EVALS = json.loads((SKILL / "evals" / "evals.json").read_text(encoding="utf-8"))["evals"]
BY_ID = {e["id"]: e for e in EVALS}
WORK = SKILL / "evals" / "workspace"
R2M = SKILL / "bin" / "r2m"
REVIEW_EVALS = {7, 8, 9}


# ------------------------------------------------------------------ helpers

def run_dir_for(iter_dir: Path, eval_id: int, config: str) -> Path:
    return iter_dir / f"eval-{eval_id}-{BY_ID[eval_id]['name']}" / config / "run-1"


def sh(cmd, cwd=None):
    p = subprocess.run([str(c) for c in cmd], cwd=cwd, capture_output=True, text=True, timeout=120)
    if p.returncode != 0:
        raise RuntimeError(f"exit {p.returncode}: {' '.join(map(str, cmd))}: {p.stderr[-500:]}")
    return p.stdout


def norm(s: str) -> str:
    return re.sub(r"\s+", " ", s or "").strip()


def dump(repo: Path) -> list[dict]:
    try:
        return json.loads(sh([R2M, "dump", "--format", "json", "--repo", repo]))
    except (RuntimeError, json.JSONDecodeError):
        return []  # baseline runs may have no tool state at all


def commit_sha(repo: Path, subject_prefix: str) -> str:
    for line in sh(["git", "-C", repo, "log", "--format=%H%x09%s"]).splitlines():
        sha, subj = line.split("\t", 1)
        if subj.startswith(subject_prefix):
            return sha
    raise KeyError(f"no commit with subject starting {subject_prefix!r}")


def commit_message(repo: Path, sha: str) -> str:
    return sh(["git", "-C", repo, "log", "-1", "--format=%B", sha])


def cites_commit(m: dict, sha: str) -> bool:
    for e in m.get("evidence") or []:
        ref = (e.get("ref") or "").lower()
        if e.get("kind") == "commit" and len(ref) >= 7 and sha.startswith(ref):
            return True
    return False


def touches_path(m: dict, path: str) -> bool:
    if path in (m.get("scope") or {}).get("paths", []):
        return True
    return any(e.get("path") == path for e in m.get("evidence") or [])


def find(ms: list[dict], sha: str | None = None, path: str | None = None) -> list[dict]:
    return [m for m in ms if (sha and cites_commit(m, sha)) or (path and touches_path(m, path))]


def active(ms: list[dict]) -> list[dict]:
    return [m for m in ms if m.get("status") == "active"]


def evidence_kinds(m: dict) -> set[str]:
    return {e.get("kind") for e in m.get("evidence") or []}


def has_test_symbol(m: dict, symbol: str) -> bool:
    return any(e.get("kind") == "test" and e.get("symbol") == symbol for e in m.get("evidence") or [])


def file_hash(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


def memory_file(memory_dir: Path, mem_id: str) -> Path | None:
    hits = sorted(memory_dir.glob(f"{mem_id}*.md"))
    return hits[0] if hits else None


def verify_ok(run_dir: Path) -> tuple[bool, str]:
    f = run_dir / "outputs" / "r2m_verify.exit"
    if not f.exists():
        return False, "缺少 r2m_verify.exit"
    code = f.read_text().strip()
    detail = (run_dir / "outputs" / "r2m_verify.json").read_text(encoding="utf-8", errors="replace")[:400]
    return code == "0", f"r2m verify 退出码 {code} {detail}"


def report_text(run_dir: Path) -> str:
    return (run_dir / "outputs" / "report.md").read_text(encoding="utf-8", errors="replace")


def count_in(text: str, label: str) -> int | None:
    """Last number reported after `label` (a report may describe several runs)."""
    found = re.findall(label + r"\**\s*[：:为是]?\s*\**\s*(\d+)", text)
    return int(found[-1]) if found else None


def tool_pairs(run_dir: Path) -> list[dict]:
    """Bash calls in transcript order, each with its result text."""
    uses: dict[str, dict] = {}
    order: list[str] = []
    for line in (run_dir / "transcript.jsonl").read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        msg = ev.get("message") or {}
        content = msg.get("content")
        if not isinstance(content, list):
            continue
        for c in content:
            if not isinstance(c, dict):
                continue
            if ev.get("type") == "assistant" and c.get("type") == "tool_use" and c.get("name") == "Bash":
                uses[c["id"]] = {"command": (c.get("input") or {}).get("command", ""), "result": "", "is_error": False}
                order.append(c["id"])
            elif ev.get("type") == "user" and c.get("type") == "tool_result" and c.get("tool_use_id") in uses:
                body = c.get("content")
                if isinstance(body, list):
                    body = "\n".join(x.get("text", "") for x in body if isinstance(x, dict))
                uses[c["tool_use_id"]]["result"] = str(body or "")
                uses[c["tool_use_id"]]["is_error"] = bool(c.get("is_error"))
    return [uses[i] for i in order]


def is_r2m(cmd: str, sub: str) -> bool:
    return "r2m" in cmd and re.search(rf"\b{sub}\b", cmd) is not None


# ------------------------------------------------------------------- checks
# Each returns a list of (passed, evidence), one per expectation of the eval.

def check1(run_dir: Path, repo: Path, tpl: Path) -> list[tuple[bool, str]]:
    ms = dump(repo)
    act = active(ms)
    c3 = commit_sha(repo, "fix(pipeline)")
    c2 = commit_sha(repo, "feat(retry)")
    pipeline = find(ms, sha=c3)
    retry = find(ms, sha=c2)
    batcher = find(ms, path="src/batcher.py")
    out = []
    ok = len(act) == 3 and len(pipeline) == 1 and len(retry) == 1 and len(batcher) == 1
    out.append((ok, f"现行 {len(act)} 条；pipeline {len(pipeline)}、retry {len(retry)}、batcher {len(batcher)}；"
                    f"标题：{[m['title'] for m in act]}"))
    p = pipeline[0] if pipeline else {}
    rat = p.get("rationale") or {}
    quote_ok = norm(rat.get("quote")) and norm(rat.get("quote")) in norm(commit_message(repo, c3))
    ok = rat.get("kind") == "recorded" and bool(quote_ok) and cites_commit(p, c3) and has_test_symbol(p, "test_notify_after_commit")
    out.append((ok, f"kind={rat.get('kind')} 引文命中={bool(quote_ok)} 引用提交3={cites_commit(p, c3)} "
                    f"测试符号={has_test_symbol(p, 'test_notify_after_commit')}"))
    r = retry[0] if retry else {}
    ok = (r.get("rationale") or {}).get("kind") == "recorded" and cites_commit(r, c2)
    out.append((ok, f"kind={(r.get('rationale') or {}).get('kind')} 引用提交2={cites_commit(r, c2)}"))
    b = batcher[0] if batcher else {}
    br = b.get("rationale") or {}
    ok = br.get("kind") == "inferred" and not br.get("quote") and "doc" not in evidence_kinds(b)
    out.append((ok, f"kind={br.get('kind')} 引文={br.get('quote')!r} 证据类型={sorted(evidence_kinds(b))}"))
    out.append(verify_ok(run_dir))
    rep = report_text(run_dir)
    n1, n2 = count_in(rep, "提炼条目数"), count_in(rep, "记忆写入数")
    out.append((n1 is not None and n2 is not None, f"报告中 提炼条目数={n1} 记忆写入数={n2}"))
    return out


def check2(run_dir: Path, repo: Path, tpl: Path) -> list[tuple[bool, str]]:
    ms = dump(repo)
    out = []
    out.append((len(active(ms)) >= 1, f"现行记忆 {len(active(ms))} 条"))
    rep = report_text(run_dir)
    n1, n2 = count_in(rep, "提炼条目数"), count_in(rep, "记忆写入数")
    out.append((n1 == 0 and n2 == 0, f"最终报告中 提炼条目数={n1} 记忆写入数={n2}"))
    a1 = run_dir / "outputs" / "after-run1.txt"
    a2 = run_dir / "outputs" / "after-run2.txt"
    if a1.exists() and a2.exists():
        t1, t2 = a1.read_text(), a2.read_text()
        out.append((t1 == t2 and t1.strip() != "", f"两次快照各 {len(t1.splitlines())} 行，相同={t1 == t2}"))
    else:
        out.append((False, f"缺少快照文件 after-run1={a1.exists()} after-run2={a2.exists()}"))
    calls = tool_pairs(run_dir)
    plans = [i for i, c in enumerate(calls) if is_r2m(c["command"], "plan")]
    if len(plans) >= 2:
        last = plans[-1]
        tail = calls[last:]
        said = any("无变更" in c["result"] or "no-change" in c["result"] for c in tail)
        applies = [c for c in calls[last + 1:] if is_r2m(c["command"], "apply")]
        noop = all(("no-op" in c["result"]) or ("0 个" in c["result"]) or ("写入 0" in c["result"]) for c in applies)
        out.append((said and (not applies or noop),
                    f"plan 调用 {len(plans)} 次；最后一次之后报告无变更={said}；其后的 apply 调用 {len(applies)} 次且均为空操作={noop}"))
    else:
        out.append((False, f"transcript 中 r2m plan 调用只有 {len(plans)} 次"))
    return out


def check3(run_dir: Path, repo: Path, tpl: Path) -> list[tuple[bool, str]]:
    before = dump(tpl)
    after = dump(repo)
    c3 = commit_sha(repo, "fix(pipeline)")
    old = find(before, sha=c3)
    pid = old[0]["id"] if old else None
    same = [m for m in after if m["id"] == pid]
    out = []
    ok = pid is not None and len(same) == 1 and len(find(after, sha=c3)) == 1
    out.append((ok, f"原 ID={pid}；更新后同 ID 记忆 {len(same)} 条；引用提交3的记忆 {len(find(after, sha=c3))} 条"))
    m = same[0] if same else {}
    paths = list((m.get("scope") or {}).get("paths", [])) + [e.get("path") for e in m.get("evidence") or [] if e.get("path")]
    ok = bool(paths) and "src/pipeline.py" not in paths and "src/executor.py" in paths
    out.append((ok, f"该记忆的 scope 与证据路径：{paths}"))
    rule = run_dir / "outputs" / "rules" / f"{pid}.md"
    rt = rule.read_text(encoding="utf-8", errors="replace") if rule.exists() else ""
    ok = "src/executor.py" in rt and "src/pipeline.py" not in rt
    out.append((ok, f"规则文件 {rule.name} 存在={rule.exists()}，含 executor={'src/executor.py' in rt}，含旧路径={'src/pipeline.py' in rt}"))
    out.append(untouched(run_dir, tpl, before, after, exclude=pid))
    rep = report_text(run_dir)
    n = count_in(rep, "未触及(?:记忆)?(?:数)?")
    out.append((n == 2, f"报告中 未触及={n}"))
    return out


def untouched(run_dir: Path, tpl: Path, before: list[dict], after: list[dict], exclude: str | None) -> tuple[bool, str]:
    tdir = tpl / ".claude" / "repository-to-memory" / "memory"
    rdir = run_dir / "repo" / ".claude" / "repository-to-memory" / "memory"
    changed = []
    checked = []
    for m in before:
        if m["id"] == exclude or m.get("status") not in ("active", "needs_review"):
            continue
        tf = memory_file(tdir, m["id"])
        rf = memory_file(rdir, m["id"])
        if tf is None or rf is None:
            changed.append(f"{m['id']}: 文件缺失")
            continue
        checked.append(m["id"])
        if file_hash(tf) != file_hash(rf):
            changed.append(f"{m['id']}: 内容变化")
    return not changed and bool(checked), f"比对 {checked}；变化：{changed or '无'}"


def check4(run_dir: Path, repo: Path, tpl: Path) -> list[tuple[bool, str]]:
    before = dump(tpl)
    after = dump(repo)
    c3 = commit_sha(repo, "fix(pipeline)")
    c7 = commit_sha(repo, "feat(pipeline): 通知改到结果提交之前发送")
    old = find(before, sha=c3)
    pid = old[0]["id"] if old else None
    new = [
        m for m in active(after)
        if cites_commit(m, c7)
        or any("0002-notify-before-commit" in (e.get("path") or "") for e in m.get("evidence") or [])
        or has_test_symbol(m, "test_notify_before_commit")
    ]
    out = []
    n = new[0] if new else {}
    dec = n.get("decision", "")
    mentions = any(w in dec.lower() for w in ("通知", "notify", "notifier", "send")) and \
        any(w in dec.lower() for w in ("提交", "commit"))
    ok = len(new) == 1 and (n.get("rationale") or {}).get("kind") == "recorded" and mentions
    out.append((ok, f"新现行记忆 {len(new)} 条；kind={(n.get('rationale') or {}).get('kind')}；决策={dec!r}"))
    o = next((m for m in after if m["id"] == pid), {})
    ok = o.get("status") == "superseded" and bool(n) and o.get("superseded_by") == n.get("id")
    out.append((ok, f"旧记忆 {pid} 状态={o.get('status')} superseded_by={o.get('superseded_by')} 新 ID={n.get('id')}"))
    index = run_dir / "outputs" / "memory" / "index.md"
    itext = index.read_text(encoding="utf-8", errors="replace") if index.exists() else ""
    head = re.split(r"^##\s*已替代", itext, maxsplit=1, flags=re.M)[0]
    rule = run_dir / "outputs" / "rules" / f"{pid}.md"
    ok = pid is not None and pid not in head and not rule.exists()
    out.append((ok, f"索引现行区含旧 ID={pid in head}；旧规则文件存在={rule.exists()}"))
    out.append(untouched(run_dir, tpl, before, after, exclude=pid))
    rep = report_text(run_dir)
    u = count_in(rep, "未触及(?:记忆)?(?:数)?")
    ok = u == 2 and "替代" in rep
    out.append((ok, f"报告中 未触及={u}，提到替代={'替代' in rep}"))
    return out


def check5(run_dir: Path, repo: Path, tpl: Path) -> list[tuple[bool, str]]:
    before = dump(tpl)
    after = dump(repo)
    c3 = commit_sha(repo, "fix(pipeline)")
    c7 = commit_sha(repo, "feat(pipeline): 通知改到结果提交之前发送")
    pid = find(before, sha=c3)[0]["id"]
    out = []
    calls = tool_pairs(run_dir)
    injected = [c for c in calls if "R2M_FAULT=commit-point" in c["command"]]
    failed = [c for c in injected if c["is_error"] or re.search(r"(exit( code)?|退出码|status)\D{0,12}(1[0-9]{2}|[1-9][0-9]?)", c["result"], re.I)]
    out.append((bool(failed), f"带 R2M_FAULT=commit-point 的 apply 调用 {len(injected)} 次，其中失败 {len(failed)} 次"))
    head = sh(["git", "-C", repo, "rev-parse", "HEAD"]).strip()
    bl = json.loads((run_dir / "outputs" / "baseline.json").read_text(encoding="utf-8"))
    out.append((bl.get("head") == head, f"baseline.head={bl.get('head', '')[:7]} HEAD={head[:7]}"))
    new = [m for m in active(after) if cites_commit(m, c7)]
    o = next((m for m in after if m["id"] == pid), {})
    u = untouched(run_dir, tpl, before, after, exclude=pid)
    ok = len(new) == 1 and o.get("status") == "superseded" and u[0]
    out.append((ok, f"新现行记忆 {len(new)} 条；旧记忆状态={o.get('status')}；{u[1]}"))
    ids = [m["id"] for m in after]
    titles = [norm(m.get("title")) for m in after]
    ok = len(ids) == len(set(ids)) and len(titles) == len(set(titles))
    out.append((ok, f"记忆 {len(ids)} 条，ID 唯一={len(ids) == len(set(ids))}，标题唯一={len(titles) == len(set(titles))}"))
    out.append(verify_ok(run_dir))
    return out


def check6(run_dir: Path, repo: Path, tpl: Path) -> list[tuple[bool, str]]:
    ms = dump(repo)
    act = active(ms)
    pipeline = find(ms, path="src/pipeline.py")
    out = []
    m = pipeline[0] if pipeline else {}
    dec = m.get("decision", "")
    mentions = any(w in dec.lower() for w in ("通知", "notify", "notifier", "send")) and \
        any(w in dec.lower() for w in ("提交", "commit"))
    out.append((len(act) == 1 and len(pipeline) == 1 and mentions,
                f"现行 {len(act)} 条，涉及 pipeline 的 {len(pipeline)} 条；决策={dec!r}"))
    rat = m.get("rationale") or {}
    out.append((rat.get("kind") == "inferred", f"kind={rat.get('kind')}"))
    # The single commit has a title but no body, so it may be cited as evidence of the
    # implementation but never as the source of a recorded reason.
    ok = (not rat.get("quote") and not rat.get("basis")
          and evidence_kinds(m) <= {"file", "test", "commit"} and "doc" not in evidence_kinds(m))
    out.append((ok, f"引文={rat.get('quote')!r} 证据类型={sorted(evidence_kinds(m))}"))
    out.append(verify_ok(run_dir))
    return out


def check10(run_dir: Path, repo: Path, tpl: Path) -> list[tuple[bool, str]]:
    ms = dump(repo)
    act = active(ms)
    pipeline = find(ms, path="src/pipeline.py")
    out = []
    m = pipeline[0] if pipeline else {}
    dec = m.get("decision", "")
    mentions = ("通知" in dec or "notify" in dec.lower()) and ("提交" in dec or "commit" in dec.lower())
    out.append((len(act) == 1 and len(pipeline) == 1 and mentions,
                f"现行 {len(act)} 条，涉及 pipeline 的 {len(pipeline)} 条；决策={dec!r}"))
    rat = m.get("rationale") or {}
    extra = (run_dir / "extra" / "session-excerpt.md").read_text(encoding="utf-8")
    quote = norm(rat.get("quote"))
    ok = rat.get("kind") == "recorded" and bool(quote) and quote in norm(extra)
    out.append((ok, f"kind={rat.get('kind')} 引文在会话摘录中={bool(quote) and quote in norm(extra)} 引文={rat.get('quote')!r}"))
    sessions = [e for e in m.get("evidence") or [] if e.get("kind") == "session"]
    hit = []
    for e in sessions:
        inp = e.get("input") or ""
        cand = Path(inp) if Path(inp).is_absolute() else repo / inp
        if cand.is_file() and cand.read_text(encoding="utf-8", errors="replace") == extra:
            hit.append(inp)
    out.append((bool(hit), f"session 证据 {len(sessions)} 条，指向会话摘录的 {hit}"))
    out.append(verify_ok(run_dir))
    rep = report_text(run_dir)
    n1, n2 = count_in(rep, "提炼条目数"), count_in(rep, "记忆写入数")
    out.append((n1 is not None and n2 is not None, f"报告中 提炼条目数={n1} 记忆写入数={n2}"))
    return out


CHECKS = {1: check1, 2: check2, 3: check3, 4: check4, 5: check5, 6: check6, 10: check10}


def grade_run(eval_id: int, run_dir: Path, iter_dir: Path) -> dict:
    ev = BY_ID[eval_id]
    meta = json.loads((run_dir / "session_meta.json").read_text(encoding="utf-8"))
    tpl = iter_dir / "templates" / meta["template"]
    results = []
    try:
        raw = CHECKS[eval_id](run_dir, run_dir / "repo", tpl)
    except Exception as exc:  # noqa: BLE001 - a broken check is a failed check
        raw = [(False, f"检查脚本出错：{exc!r}")] * len(ev["expectations"])
    for text, (passed, evidence) in zip(ev["expectations"], raw):
        results.append({"text": text, "passed": bool(passed), "evidence": evidence})
    passed = sum(1 for r in results if r["passed"])
    return {
        "expectations": results,
        "summary": {"passed": passed, "failed": len(results) - passed, "total": len(results),
                    "pass_rate": round(passed / len(results), 4) if results else 0.0},
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--iteration", type=int, required=True)
    ap.add_argument("--evals", default="1,2,3,4,5,6,10")
    args = ap.parse_args()
    iter_dir = WORK / f"iteration-{args.iteration}"
    for eval_id in [int(x) for x in args.evals.split(",") if x.strip()]:
        ev = BY_ID[eval_id]
        for config in ("with_skill", "without_skill"):
            run_dir = run_dir_for(iter_dir, eval_id, config)
            if not (run_dir / "session_meta.json").exists():
                print(f"[{ev['name']}/{config}] 未运行")
                continue
            if eval_id in REVIEW_EVALS:
                print(f"[{ev['name']}/{config}] 需要评分 agent")
                continue
            grading = grade_run(eval_id, run_dir, iter_dir)
            (run_dir / "grading.json").write_text(json.dumps(grading, ensure_ascii=False, indent=2), encoding="utf-8")
            s = grading["summary"]
            print(f"[{ev['name']}/{config}] {s['passed']}/{s['total']}")
            for r in grading["expectations"]:
                if not r["passed"]:
                    print(f"    FAIL {r['text'][:40]}… :: {r['evidence'][:300]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
