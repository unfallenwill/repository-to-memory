use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::error::{Error, Result};
use crate::memory::{
    desired_rules, existing_rule_files, load_memory_docs, load_memory_docs_strict, render_index,
};
use crate::model::*;
use crate::repo::{Repo, input_file_path};
use crate::transaction::{acquire_work_lock, commit_file, recover_if_present};
use crate::util::{PathGlobs, is_managed_path, norm_ws, parse_line_range};

pub struct StatusOptions {
    pub repo: Option<PathBuf>,
}

pub fn run_status(opts: StatusOptions) -> Result<StatusOutput> {
    let repo = Repo::open(opts.repo.as_deref())?;
    let _lock = acquire_work_lock(&repo.root)?;
    let interrupted = commit_file(&repo.root).exists();
    let recovered = recover_if_present(&repo)?;
    let baseline = repo.read_baseline()?;
    let (docs, _) = load_memory_docs(&repo.root);
    let current_memories = docs.iter().filter(|d| d.memory.is_current()).count();
    let pending_review = docs
        .iter()
        .filter(|d| d.memory.status == STATUS_NEEDS_REVIEW)
        .count();

    let (head_files, _) = repo.list_head_files()?;
    let covered = baseline
        .as_ref()
        .map(|b| b.covered.clone())
        .unwrap_or_default();
    let covered_globs = PathGlobs::new(&covered).ok();
    let uncovered_files = head_files
        .iter()
        .filter(|f| {
            !covered_globs
                .as_ref()
                .map(|g| g.is_match(&f.path))
                .unwrap_or(false)
        })
        .count();
    let dirty = repo.is_dirty().unwrap_or(false);

    Ok(StatusOutput {
        status: "ok".to_string(),
        repo_root: repo.root.to_string_lossy().to_string(),
        head: repo.head_sha.clone(),
        head_short: crate::util::short_sha(&repo.head_sha),
        baseline: baseline.as_ref().map(|b| StatusBaseline {
            head: b.head.clone(),
            head_short: crate::util::short_sha(&b.head),
            covered: b.covered.clone(),
            next_id: b.next_id,
        }),
        current_memories,
        pending_review,
        uncovered_files,
        interrupted_commit: interrupted,
        dirty,
        recovered,
    })
}

pub fn run_dump(repo_arg: Option<PathBuf>) -> Result<Vec<Memory>> {
    let repo = Repo::open(repo_arg.as_deref())?;
    let _lock = acquire_work_lock(&repo.root)?;
    recover_if_present(&repo)?;
    let docs = load_memory_docs_strict(&repo.root)?;
    Ok(docs.into_iter().map(|d| d.memory).collect())
}

pub fn run_lookup(repo_arg: Option<PathBuf>, paths: &[String]) -> Result<Vec<Memory>> {
    if paths.is_empty() {
        return Err(Error::usage("lookup 至少需要一个 PATH"));
    }
    let repo = Repo::open(repo_arg.as_deref())?;
    let _lock = acquire_work_lock(&repo.root)?;
    recover_if_present(&repo)?;
    let docs = load_memory_docs_strict(&repo.root)?;
    let mut out = Vec::new();
    for doc in docs {
        if !doc.memory.is_current() {
            continue;
        }
        let mut matched = false;
        for lookup in paths {
            let lookup = lookup.strip_prefix("./").unwrap_or(lookup);
            for pattern in &doc.memory.scope.paths {
                if let Ok(globs) = PathGlobs::new(std::slice::from_ref(pattern)) {
                    if globs.is_match(lookup)
                        || (lookup != "." && pattern.starts_with(&format!("{lookup}/")))
                    {
                        matched = true;
                        break;
                    }
                }
            }
            if matched {
                break;
            }
        }
        if matched {
            out.push(doc.memory);
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

pub fn run_recover(repo_arg: Option<PathBuf>) -> Result<RecoverOutput> {
    let repo = Repo::open(repo_arg.as_deref())?;
    let _lock = acquire_work_lock(&repo.root)?;
    let recovered = recover_if_present(&repo)?;
    Ok(RecoverOutput {
        status: if recovered.is_some() {
            "recovered".to_string()
        } else {
            "clean".to_string()
        },
        recovered,
    })
}

pub fn run_verify(repo_arg: Option<PathBuf>) -> Result<VerifyOutput> {
    let repo = Repo::open(repo_arg.as_deref())?;
    let _lock = acquire_work_lock(&repo.root)?;
    recover_if_present(&repo)?;
    let baseline = repo.read_baseline()?;
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    if commit_file(&repo.root).exists() {
        errors.push("存在未完成的中断提交（commit.json）；请先运行 recover。".to_string());
    }
    let docs = match load_memory_docs_strict(&repo.root) {
        Ok(docs) => docs,
        Err(e) => {
            return Ok(VerifyOutput {
                ok: false,
                checked: 0,
                errors: vec![e.message],
                warnings,
            });
        }
    };
    let checked = docs.len();
    let (head_files, head_warnings) = repo.list_head_files()?;
    warnings.extend(head_warnings);

    let mut by_id: BTreeMap<String, &Memory> = BTreeMap::new();
    for doc in &docs {
        if by_id.insert(doc.memory.id.clone(), &doc.memory).is_some() {
            errors.push(format!("重复的记忆 ID `{}`", doc.memory.id));
        }
    }
    let extras = baseline
        .as_ref()
        .map(|b| b.extra_inputs.clone())
        .unwrap_or_default();
    for doc in &docs {
        let m = &doc.memory;
        let historical = matches!(m.status.as_str(), STATUS_SUPERSEDED | STATUS_RETIRED);
        if m.id.trim().is_empty() || !m.id.starts_with("r2m-") {
            errors.push(format!("`{}` 的 ID 不符合 r2m-<数字> 格式", doc.file_rel));
        }
        if m.title.trim().is_empty() || crate::util::char_len(&m.title) > 120 {
            errors.push(format!("`{}` 的 title 为空或超过 120 字符", m.id));
        }
        if m.scope.paths.is_empty() {
            errors.push(format!("`{}` 的 scope.paths 为空", m.id));
        }
        // needs_review 的记忆允许范围暂时失效（与 apply 的提交前兜底一致）；
        // superseded/retired 是历史条目，不再要求范围仍可匹配。
        if m.status == STATUS_ACTIVE {
            for pattern in &m.scope.paths {
                match PathGlobs::new(std::slice::from_ref(pattern)) {
                    Ok(globs) => {
                        if !head_files.iter().any(|f| globs.is_match(&f.path)) {
                            errors.push(format!(
                                "`{}` 的 scope 路径 `{pattern}` 在 HEAD 中匹配不到非受管文件",
                                m.id
                            ));
                        }
                    }
                    Err(e) => {
                        errors.push(format!("`{}` 的 scope 路径 `{pattern}` 非法：{e}", m.id))
                    }
                }
            }
        }
        if m.evidence.is_empty() {
            errors.push(format!("`{}` 没有证据", m.id));
        } else if !historical {
            let mut evidence_errors = Vec::new();
            for ev in &m.evidence {
                verify_evidence(&repo, &extras, ev, &mut evidence_errors);
            }
            for err in evidence_errors {
                errors.push(format!("`{}`：{err}", m.id));
            }
        }
        match m.rationale.kind.as_str() {
            "recorded" => {
                if m.rationale
                    .quote
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    errors.push(format!("`{}` 的 recorded 理由缺少 quote", m.id));
                }
                if m.rationale.basis.is_empty() {
                    errors.push(format!("`{}` 的 recorded 理由缺少 basis", m.id));
                }
                let kinds: BTreeSet<&str> = m.evidence.iter().map(|e| e.kind.as_str()).collect();
                for basis in &m.rationale.basis {
                    if !matches!(
                        basis.as_str(),
                        "commit" | "doc" | "issue" | "pr" | "session"
                    ) {
                        errors.push(format!("`{}` 的 basis `{basis}` 非法", m.id));
                    } else if !kinds.contains(basis.as_str()) {
                        errors.push(format!("`{}` 的 basis `{basis}` 没有对应证据", m.id));
                    }
                }
                if !historical {
                    let quote = m.rationale.quote.as_deref().unwrap_or("");
                    if !quote_available(&repo, &extras, &m.evidence, &m.rationale.basis, quote) {
                        errors.push(format!(
                            "`{}` 的引文无法在所引材料中找到，请核对 quote 或改为 inferred",
                            m.id
                        ));
                    }
                }
            }
            "inferred" => {
                if m.rationale.quote.is_some() {
                    errors.push(format!("`{}` 的 inferred 理由带 quote", m.id));
                }
                if !m.rationale.basis.is_empty() {
                    errors.push(format!("`{}` 的 inferred 理由带 basis", m.id));
                }
            }
            other => errors.push(format!("`{}` 的 rationale.kind `{other}` 非法", m.id)),
        }

        if let Some(by) = m.superseded_by.as_deref() {
            match by_id.get(by) {
                None => errors.push(format!("`{}` 的 superseded_by `{by}` 不存在", m.id)),
                Some(target) => {
                    if !target.supersedes.contains(&m.id) {
                        errors.push(format!(
                            "`{}` 的 superseded_by `{by}` 未回填 supersedes",
                            m.id
                        ));
                    }
                }
            }
        }
        if m.status == STATUS_ACTIVE && m.superseded_by.is_some() {
            errors.push(format!(
                "`{}` 为现行记忆但带有 superseded_by；请将其状态改为 superseded 或清除该字段",
                m.id
            ));
        }
        if m.status == STATUS_SUPERSEDED && m.superseded_by.is_none() {
            errors.push(format!("`{}` 已替代但缺少 superseded_by", m.id));
        }
        for old in &m.supersedes {
            match by_id.get(old) {
                None => errors.push(format!("`{}` 的 supersedes `{old}` 不存在", m.id)),
                Some(target) => {
                    if target.superseded_by.as_deref() != Some(m.id.as_str()) {
                        errors.push(format!("`{}` 与 `{old}` 的替代关系不一致", m.id));
                    }
                }
            }
        }
    }

    let has_state = baseline.is_some()
        || !docs.is_empty()
        || repo.root.join(MEMORY_DIR).join("index.md").exists();
    if has_state {
        let memories: Vec<Memory> = docs.iter().map(|d| d.memory.clone()).collect();
        let baseline_head = baseline.as_ref().map(|b| b.head.as_str()).unwrap_or("");
        let expected_index = render_index(&memories, baseline_head);
        let index_path = repo.root.join(MEMORY_DIR).join("index.md");
        match std::fs::read_to_string(&index_path) {
            Ok(actual) if actual == expected_index => {}
            Ok(_) => errors.push("`memory/index.md` 与工具渲染结果不一致".to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                errors.push("缺少 `memory/index.md`".to_string())
            }
            Err(e) => errors.push(format!("无法读取 `memory/index.md`：{e}")),
        }

        let desired = desired_rules(&memories);
        for (rel, content) in &desired {
            match std::fs::read(repo.root.join(rel)) {
                Ok(actual) if &actual == content => {}
                Ok(_) => errors.push(format!("规则文件 `{rel}` 内容不同步")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    errors.push(format!("缺少规则文件 `{rel}`"))
                }
                Err(e) => errors.push(format!("无法读取规则文件 `{rel}`：{e}")),
            }
        }
        match existing_rule_files(&repo.root) {
            Ok(files) => {
                for rel in files {
                    if !desired.contains_key(&rel) {
                        errors.push(format!("存在多余的规则文件 `{rel}`"));
                    }
                }
            }
            Err(e) => errors.push(e.message),
        }
    }

    Ok(VerifyOutput {
        ok: errors.is_empty(),
        checked,
        errors,
        warnings,
    })
}

fn verify_evidence(
    repo: &Repo,
    extras: &BTreeMap<String, String>,
    ev: &Evidence,
    errors: &mut Vec<String>,
) {
    match ev.kind.as_str() {
        "commit" => {
            let reference = ev.reference.as_deref().unwrap_or("");
            match repo.resolve_commit_prefix(reference) {
                Ok(oid) => {
                    if !repo.commit_reachable_from_head(oid) {
                        errors.push(format!("提交 `{reference}` 从 HEAD 不可达"));
                    }
                }
                Err(_) => errors.push(format!("提交 `{reference}` 无法解析")),
            }
        }
        "file" | "test" | "doc" => {
            let path = ev.path.as_deref().unwrap_or("");
            if is_managed_path(path) {
                errors.push(format!("证据指向受管路径 `{path}`"));
                return;
            }
            match repo.read_head_text_lossy(path) {
                Ok(Some(content)) => {
                    if let Some(lines) = ev.lines.as_deref() {
                        match parse_line_range(lines) {
                            Some((_, end)) if end <= content.lines().count() => {}
                            _ => errors.push(format!("`{path}` 的行号 `{lines}` 无法定位")),
                        }
                    }
                    if ev.kind == "test" {
                        if let Some(symbol) = ev.symbol.as_deref() {
                            if !content.contains(symbol) {
                                errors.push(format!("`{path}` 中找不到测试符号 `{symbol}`"));
                            }
                        }
                    }
                }
                Ok(None) => errors.push(format!("HEAD 中不存在 `{path}`")),
                Err(_) => errors.push(format!("无法读取 `{path}`")),
            }
        }
        "issue" | "pr" | "session" => {
            let input = ev.input.as_deref().unwrap_or("");
            if !extras.contains_key(input) {
                errors.push(format!("补充材料 `{input}` 未在基线中登记"));
            } else {
                match input_file_path(&repo.root, input) {
                    Some(path) if path.is_file() => {}
                    _ => errors.push(format!("补充材料 `{input}` 不存在")),
                }
            }
        }
        other => errors.push(format!("未知证据类型 `{other}`")),
    }
}

fn quote_available(
    repo: &Repo,
    extras: &BTreeMap<String, String>,
    evidence: &[Evidence],
    basis: &[String],
    quote: &str,
) -> bool {
    let needle = norm_ws(quote);
    if needle.is_empty() {
        return false;
    }
    for ev in evidence {
        if !basis.iter().any(|b| b == &ev.kind) {
            continue;
        }
        let material = match ev.kind.as_str() {
            "commit" => ev
                .reference
                .as_deref()
                .and_then(|r| repo.resolve_commit_prefix(r).ok())
                .map(|oid| repo.commit_message(oid)),
            "doc" => ev
                .path
                .as_deref()
                .and_then(|p| repo.read_head_text_lossy(p).ok().flatten()),
            "issue" | "pr" | "session" => ev.input.as_deref().and_then(|input| {
                if !extras.contains_key(input) {
                    return None;
                }
                let path = input_file_path(&repo.root, input)?;
                std::fs::read(path)
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
            }),
            _ => None,
        };
        if let Some(material) = material {
            if norm_ws(&material).contains(&needle) {
                return true;
            }
        }
    }
    false
}

pub fn dump_text(memories: &[Memory]) -> String {
    if memories.is_empty() {
        return "没有记忆。\n".to_string();
    }
    let mut out = String::new();
    for m in memories {
        out.push_str(&format!(
            "{} [{}] {}（{}）\n",
            m.id,
            m.status_label(),
            m.title,
            m.memory_file_rel()
        ));
    }
    out
}

pub fn lookup_text(memories: &[Memory]) -> String {
    if memories.is_empty() {
        return "没有匹配的记忆。\n".to_string();
    }
    let mut out = String::new();
    for m in memories {
        out.push_str(&format!(
            "{} [{}] {}\n  适用范围：{}\n  决策：{}\n",
            m.id,
            m.status_label(),
            m.title,
            m.scope.paths.join("、"),
            m.decision
        ));
        if m.status == STATUS_NEEDS_REVIEW {
            out.push_str(&format!(
                "  待复核：{}\n",
                m.review_note.as_deref().unwrap_or("")
            ));
        }
    }
    out
}

pub fn status_text(s: &StatusOutput) -> String {
    let mut out = String::new();
    out.push_str(&format!("仓库：{}\n", s.repo_root));
    out.push_str(&format!("HEAD：{} ({})\n", s.head_short, s.head));
    match &s.baseline {
        Some(b) => out.push_str(&format!(
            "基线：{} ({}), 已覆盖范围：{}\n",
            b.head_short,
            b.head,
            b.covered.join(", ")
        )),
        None => out.push_str("基线：尚未建立\n"),
    }
    out.push_str(&format!(
        "记忆：现行/待复核 {} 条，其中待复核 {} 条\n",
        s.current_memories, s.pending_review
    ));
    out.push_str(&format!("未覆盖文件：{} 个\n", s.uncovered_files));
    out.push_str(&format!(
        "中断的提交：{}\n",
        if s.interrupted_commit {
            "有（已尝试前滚）"
        } else {
            "无"
        }
    ));
    out.push_str(&format!(
        "工作区未提交改动：{}\n",
        if s.dirty { "有" } else { "无" }
    ));
    if let Some(r) = &s.recovered {
        out.push_str(&format!(
            "已前滚中断提交：{} → {}（{} 个操作）\n",
            r.from
                .as_deref()
                .map(crate::util::short_sha)
                .unwrap_or_else(|| "无".to_string()),
            crate::util::short_sha(&r.to),
            r.ops
        ));
    }
    out
}

pub fn verify_text(v: &VerifyOutput) -> String {
    let mut out = String::new();
    out.push_str(&format!("检查记忆：{} 条\n", v.checked));
    if v.ok {
        out.push_str("验证通过。\n");
    } else {
        out.push_str("验证失败：\n");
        for e in &v.errors {
            out.push_str(&format!("- {e}\n"));
        }
    }
    for w in &v.warnings {
        out.push_str(&format!("告警：{w}\n"));
    }
    out
}
