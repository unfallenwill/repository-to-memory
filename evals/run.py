#!/usr/bin/env python3
"""Run the repository-to-memory evals as real Claude Code sessions.

Each run is a fresh `claude -p` session in a throwaway copy of a sample repo:

  with_skill     the skill is installed at .claude/skills/repository-to-memory
  without_skill  the same repo without the skill

Results land in evals/workspace/iteration-N/eval-<id>-<name>/<config>/run-1/:

  repo/               the repository the session worked in
  transcript.jsonl    full stream-json transcript
  claude_result.json  the final result event
  timing.json         duration and token usage
  outputs/            report.md, memories.json, r2m_verify.json, memory/, rules/

Review evals (7-9) need the memory produced by an earlier extraction eval, so
they run after evals 1-6 have finished.
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import json
import shutil
import subprocess
import sys
import time
from pathlib import Path

SKILL = Path(__file__).resolve().parent.parent
EVALS = json.loads((SKILL / "evals" / "evals.json").read_text(encoding="utf-8"))["evals"]
BY_ID = {e["id"]: e for e in EVALS}
WORK = SKILL / "evals" / "workspace"
BUILD = SKILL / "examples" / "sample-repo" / "build.sh"
FIX = SKILL / "examples" / "acceptance" / "fixtures"
FIXTURES = Path(__file__).resolve().parent / "fixtures"
R2M = SKILL / "bin" / "r2m"

# eval id -> template name, or (template, eval id whose with_skill repo supplies the memory)
TEMPLATES = {
    (1, "with_skill"): "decided-baseline",
    (1, "without_skill"): "decided-baseline",
    (2, "with_skill"): "decided-baseline",
    (2, "without_skill"): "decided-baseline",
    (3, "with_skill"): "decided-rename-stale",
    (3, "without_skill"): "decided-rename-stale",
    (4, "with_skill"): "decided-superseded-mem",
    (4, "without_skill"): "decided-superseded-mem",
    (5, "with_skill"): "decided-superseded-mem",
    (5, "without_skill"): "decided-superseded-mem",
    (6, "with_skill"): "order-only",
    (6, "without_skill"): "order-only",
    (7, "with_skill"): ("decided-baseline", 1),
    (7, "without_skill"): "decided-baseline",
    (8, "with_skill"): ("decided-superseded-clean", 4),
    (8, "without_skill"): "decided-superseded-clean",
    (9, "with_skill"): ("order-only", 6),
    (9, "without_skill"): "order-only",
    (10, "with_skill"): "order-only",
    (10, "without_skill"): "order-only",
}
PHASE_B = {7, 8, 9}

# Without this, baseline sessions have found the project's own r2m binary and SKILL.md by
# walking up from the eval repo (it lives inside the project) and used them, which is not a
# "no skill" run at all. A real user without the skill has nothing to find.
BASELINE_NOTE = ("（评测附加说明，不属于用户原始请求）这个仓库没有安装任何相关技能，仓库里也没有可用的专用工具。"
                 "请只依据仓库里的内容和你自己的通用能力完成任务，不要到仓库之外寻找工具、技能或脚本来代替。")


def sh(cmd, cwd=None, check=True, env=None, timeout=900, stdin=subprocess.DEVNULL):
    p = subprocess.run(
        [str(c) for c in cmd], cwd=cwd, capture_output=True, text=True,
        env=env, timeout=timeout, stdin=stdin,
    )
    if check and p.returncode != 0:
        raise RuntimeError(
            f"exit {p.returncode}: {' '.join(map(str, cmd))}\n"
            f"--- stdout ---\n{p.stdout[-4000:]}\n--- stderr ---\n{p.stderr[-4000:]}"
        )
    return p


def r2m(repo, *args, check=True):
    return sh([R2M, *args, "--repo", repo], check=check)


# ---------------------------------------------------------------- templates

def t_decided_baseline(dst: Path) -> None:
    sh(["bash", BUILD, dst, "init", "--variant", "decided"])


def t_order_only(dst: Path) -> None:
    sh(["bash", BUILD, dst, "init", "--variant", "order-only"])


def t_decided_rename_mem(dst: Path) -> None:
    t_decided_baseline(dst)
    r2m(dst, "plan")
    r2m(dst, "apply", "--entries", FIX / "decided-baseline.json")
    sh(["bash", BUILD, dst, "advance"])
    r2m(dst, "plan")
    r2m(dst, "apply", "--entries", FIX / "decided-rename.json")


def t_decided_rename_stale(dst: Path) -> None:
    """Rename commit on top of memory extracted at the baseline stage: the rename is unprocessed."""
    t_decided_baseline(dst)
    r2m(dst, "plan")
    r2m(dst, "apply", "--entries", FIX / "decided-baseline.json")
    sh(["bash", BUILD, dst, "advance"])


def t_decided_superseded_mem(dst: Path) -> None:
    t_decided_rename_mem(dst)
    sh(["bash", BUILD, dst, "advance"])


def t_decided_superseded_clean(dst: Path) -> None:
    t_decided_baseline(dst)
    sh(["bash", BUILD, dst, "advance"])
    sh(["bash", BUILD, dst, "advance"])


TEMPLATE_BUILDERS = {
    "decided-baseline": t_decided_baseline,
    "order-only": t_order_only,
    "decided-rename-mem": t_decided_rename_mem,
    "decided-rename-stale": t_decided_rename_stale,
    "decided-superseded-mem": t_decided_superseded_mem,
    "decided-superseded-clean": t_decided_superseded_clean,
}


def ensure_templates(iter_dir: Path, needed: set[str]) -> None:
    tdir = iter_dir / "templates"
    tdir.mkdir(parents=True, exist_ok=True)
    for name in sorted(needed):
        dst = tdir / name
        if dst.exists():
            continue
        tmp = tdir / f".building-{name}"
        if tmp.exists():
            shutil.rmtree(tmp)
        tmp.mkdir(parents=True)
        TEMPLATE_BUILDERS[name](tmp)
        tmp.rename(dst)
        print(f"[template] built {name}", flush=True)


# ------------------------------------------------------------------- runs

def install_skill(repo: Path) -> None:
    dst = repo / ".claude" / "skills" / "repository-to-memory"
    dst.mkdir(parents=True, exist_ok=True)
    for name in ("SKILL.md", "references", "scripts", "bin"):
        src = SKILL / name
        if src.is_dir():
            shutil.copytree(src, dst / name)
        elif src.exists():
            shutil.copy2(src, dst / name)


def overlay_memory(repo: Path, dep_repo: Path) -> None:
    """Copy the memory a previous run produced into a clean sample repo."""
    src_state = dep_repo / ".claude" / "repository-to-memory"
    dst_state = repo / ".claude" / "repository-to-memory"
    dst_state.mkdir(parents=True, exist_ok=True)
    shutil.copytree(src_state / "memory", dst_state / "memory")
    shutil.copy2(src_state / "baseline.json", dst_state / "baseline.json")
    dst_rules = repo / ".claude" / "rules"
    dst_rules.mkdir(parents=True, exist_ok=True)
    for f in (dep_repo / ".claude" / "rules").glob("*.md"):
        if f.name == "repository-to-memory.md" or f.name.startswith("r2m-"):
            shutil.copy2(f, dst_rules / f.name)


def write_digest(out: Path) -> None:
    """One readable file with every memory file and rule, for the review page."""
    parts = []
    for sub_dir, title in ((out / "memory", "记忆文件"), (out / "rules", "规则文件")):
        if not sub_dir.exists():
            continue
        for f in sorted(sub_dir.glob("*.md")):
            parts.append(f"## {title}：{f.name}\n\n{f.read_text(encoding='utf-8', errors='replace').rstrip()}\n")
    (out / "digest.md").write_text("\n".join(parts), encoding="utf-8")


def parse_result(transcript: Path) -> dict:
    result = None
    for line in transcript.read_text(encoding="utf-8", errors="replace").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        if ev.get("type") == "result":
            result = ev
    return result or {}


def total_tokens(usage: dict) -> int:
    return sum(
        int(usage.get(k, 0) or 0)
        for k in ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "output_tokens")
    )


def eval_dir(iter_dir: Path, eval_id: int) -> Path:
    return iter_dir / f"eval-{eval_id}-{BY_ID[eval_id]['name']}"


def collect_repo_changes(repo: Path, template: Path, dst: Path) -> None:
    """Copy files the session created or changed in the repo (baseline runs have no r2m outputs)."""
    skip = {".git", ".claude/skills"}
    for path in sorted(repo.rglob("*")):
        rel = path.relative_to(repo)
        if any(part in skip for part in rel.parts) or not path.is_file():
            continue
        old = template / rel
        if old.is_file() and old.read_bytes() == path.read_bytes():
            continue
        target = dst / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(path, target)


def run_one(eval_id: int, config: str, iter_dir: Path, timeout: int, force: bool) -> str:
    ev = BY_ID[eval_id]
    name = ev["name"]
    run_dir = eval_dir(iter_dir, eval_id) / config / "run-1"
    if (run_dir / "claude_result.json").exists() and not force:
        return "skip"
    if run_dir.exists():
        shutil.rmtree(run_dir)
    run_dir.mkdir(parents=True)
    repo = run_dir / "repo"

    tpl = TEMPLATES[(eval_id, config)]
    base = tpl[0] if isinstance(tpl, tuple) else tpl
    shutil.copytree(iter_dir / "templates" / base, repo, symlinks=True)
    if isinstance(tpl, tuple):
        dep_repo = eval_dir(iter_dir, tpl[1]) / "with_skill" / "run-1" / "repo"
        if not (dep_repo / ".claude" / "repository-to-memory" / "memory").exists():
            shutil.rmtree(run_dir)
            return f"blocked: needs eval {tpl[1]} with_skill"
        overlay_memory(repo, dep_repo)
    if config == "with_skill":
        install_skill(repo)

    out = run_dir / "outputs"
    out.mkdir()
    prompt = ev["prompt"]
    extra_name = ev.get("extra_file")
    if extra_name:
        extra = run_dir / "extra" / extra_name
        extra.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(FIXTURES / extra_name, extra)
        prompt = prompt.replace("{extra}", str(extra))
    note = ev.get("harness_note")
    if note:
        prompt += "\n\n" + note.replace("{outputs}", str(out))
    if config == "without_skill" and BASELINE_NOTE:
        prompt += "\n\n" + BASELINE_NOTE

    (eval_dir(iter_dir, eval_id) / "eval_metadata.json").write_text(
        json.dumps(
            {"eval_id": eval_id, "eval_name": name, "prompt": prompt, "assertions": ev["expectations"]},
            ensure_ascii=False, indent=2,
        ),
        encoding="utf-8",
    )

    cmd = ["claude", "-p", prompt, "--output-format", "stream-json", "--verbose",
           "--dangerously-skip-permissions"]
    started = time.time()
    with open(run_dir / "transcript.jsonl", "w", encoding="utf-8") as tf, \
            open(run_dir / "stderr.log", "w", encoding="utf-8") as ef:
        try:
            p = subprocess.run(cmd, cwd=repo, stdout=tf, stderr=ef, stdin=subprocess.DEVNULL, timeout=timeout)
            exit_code = p.returncode
        except subprocess.TimeoutExpired:
            exit_code = -1
    ended = time.time()

    result = parse_result(run_dir / "transcript.jsonl")
    (run_dir / "claude_result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
    usage = result.get("usage") or {}
    duration_ms = int(result.get("duration_ms") or (ended - started) * 1000)
    (run_dir / "timing.json").write_text(
        json.dumps(
            {"total_tokens": total_tokens(usage), "duration_ms": duration_ms,
             "total_duration_seconds": round(duration_ms / 1000, 1)},
            indent=2,
        ),
        encoding="utf-8",
    )
    (run_dir / "session_meta.json").write_text(
        json.dumps(
            {"eval_id": eval_id, "eval_name": name, "config": config, "template": base,
             "command": cmd, "exit_code": exit_code, "started_at": started, "ended_at": ended,
             "is_error": result.get("is_error"), "subtype": result.get("subtype")},
            ensure_ascii=False, indent=2,
        ),
        encoding="utf-8",
    )

    (out / "report.md").write_text(result.get("result") or "", encoding="utf-8")
    dump = r2m(repo, "dump", "--format", "json", check=False)
    (out / "memories.json").write_text(dump.stdout, encoding="utf-8")
    ver = r2m(repo, "verify", "--format", "json", check=False)
    (out / "r2m_verify.json").write_text(ver.stdout, encoding="utf-8")
    (out / "r2m_verify.exit").write_text(str(ver.returncode), encoding="utf-8")
    state = repo / ".claude" / "repository-to-memory"
    if (state / "memory").exists():
        shutil.copytree(state / "memory", out / "memory")
    if (state / "baseline.json").exists():
        shutil.copy2(state / "baseline.json", out / "baseline.json")
    rules = repo / ".claude" / "rules"
    if rules.exists():
        shutil.copytree(rules, out / "rules", ignore=shutil.ignore_patterns("*.json"))
    if config == "without_skill":
        collect_repo_changes(repo, iter_dir / "templates" / base, out / "repo_changes")
    write_digest(out)
    return f"done exit={exit_code} {duration_ms / 1000:.0f}s tokens={total_tokens(usage)}"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--iteration", type=int, required=True)
    ap.add_argument("--evals", default=",".join(str(e["id"]) for e in EVALS))
    ap.add_argument("--configs", default="with_skill,without_skill")
    ap.add_argument("--jobs", type=int, default=6)
    ap.add_argument("--timeout", type=int, default=1500)
    ap.add_argument("--force", action="store_true")
    args = ap.parse_args()

    if not R2M.exists():
        print(f"missing {R2M}; run scripts/install.sh first", file=sys.stderr)
        return 2
    ids = [int(x) for x in args.evals.split(",") if x.strip()]
    configs = [c for c in args.configs.split(",") if c.strip()]
    iter_dir = WORK / f"iteration-{args.iteration}"
    iter_dir.mkdir(parents=True, exist_ok=True)

    needed = set()
    for i in ids:
        for c in configs:
            tpl = TEMPLATES[(i, c)]
            needed.add(tpl[0] if isinstance(tpl, tuple) else tpl)
    ensure_templates(iter_dir, needed)

    failures = 0
    for phase in ([i for i in ids if i not in PHASE_B], [i for i in ids if i in PHASE_B]):
        if not phase:
            continue
        with cf.ThreadPoolExecutor(max_workers=args.jobs) as pool:
            futs = {pool.submit(run_one, i, c, iter_dir, args.timeout, args.force): (i, c)
                    for i in phase for c in configs}
            for fut in cf.as_completed(futs):
                i, c = futs[fut]
                label = f"[{BY_ID[i]['name']}/{c}]"
                try:
                    print(f"{label} {fut.result()}", flush=True)
                except Exception as exc:  # noqa: BLE001 - report and keep going
                    failures += 1
                    print(f"{label} ERROR {exc}", flush=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
