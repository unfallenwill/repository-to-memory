use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::memory::{
    desired_rules, existing_rule_files, load_memory_docs, load_memory_docs_strict,
    memory_state_digest, render_index, render_memory_file,
};
use crate::model::*;
use crate::repo::{Repo, input_file_path, recompute_planned_extra_inputs};
use crate::transaction::{
    NewCommit, acquire_work_lock, check_managed_layout, commit, commit_file, recover_if_present,
};
use crate::util::{
    PathGlobs, char_len, is_managed_path, is_safe_repo_path, norm_ws, parse_line_range,
    read_to_string_optional, short_sha, symbol_found,
};

pub struct ApplyOptions {
    pub repo: Option<PathBuf>,
    pub entries: Option<PathBuf>,
    pub plan: Option<PathBuf>,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
struct Prepared {
    counts: ApplyEntryCounts,
    create_ids: Vec<Option<String>>,
    refs: BTreeMap<String, String>,
    action_ids: BTreeSet<String>,
    quote_evidence: BTreeMap<String, Vec<usize>>,
    next_id: u32,
}

pub fn run_apply(opts: ApplyOptions) -> Result<ApplyOutput> {
    let repo = Repo::open(opts.repo.as_deref())?;
    if opts.dry_run {
        // 试运行不取锁，但仍执行只读的受管路径检查，保持与真正 apply 相同的拒绝行为。
        check_managed_layout(&repo.root)?;
        if commit_file(&repo.root).exists() {
            return Err(Error::usage(
                "存在未完成的提交（work/commit.json）；请先运行 `r2m recover` 或 `r2m apply` 完成恢复，然后重新运行 `r2m plan` 并重试。",
            ));
        }
    }
    // 试运行必须零写入：不取锁（会创建 work/lock），也不前滚或清理 staging。
    let _lock = if opts.dry_run {
        None
    } else {
        Some(acquire_work_lock(&repo.root)?)
    };
    let recovered = if opts.dry_run {
        None
    } else {
        recover_if_present(&repo)?
    };

    let plan_path = resolve_from_root(&repo.root, opts.plan.as_ref(), WORK_DIR, "plan.json");
    let entries_path =
        resolve_from_root(&repo.root, opts.entries.as_ref(), WORK_DIR, "entries.json");
    let plan_text = read_to_string_optional(&plan_path)?
        .ok_or_else(|| Error::usage(format!("找不到计划文件：{}", plan_path.display())))?;
    let plan: Plan = serde_json::from_str(&plan_text)
        .map_err(|e| Error::env(format!("计划文件 JSON 无效：{e}")))?;
    if plan.schema != PLAN_SCHEMA {
        return Err(Error::validation(format!(
            "计划 schema={} 不受支持（期望 {PLAN_SCHEMA}）",
            plan.schema
        )));
    }

    let entries_text = read_to_string_optional(&entries_path)?;
    let entries: EntriesFile = match entries_text {
        Some(text) => serde_json::from_str(&text)
            .map_err(|e| Error::validation(format!("entries.json JSON 无效：{e}")))?,
        None if plan.status == "no-change" => EntriesFile {
            schema: PLAN_SCHEMA,
            plan_id: None,
            entries: Vec::new(),
        },
        None => {
            return Err(Error::usage(format!(
                "找不到 entries.json：{}",
                entries_path.display()
            )));
        }
    };
    if entries.schema != PLAN_SCHEMA {
        return Err(Error::validation(format!(
            "entries.json schema={} 不受支持（期望 {PLAN_SCHEMA}）",
            entries.schema
        )));
    }

    let current_baseline = repo.read_baseline()?;
    check_plan_current(&repo, &plan, current_baseline.as_ref())?;
    if let Some(plan_id) = entries.plan_id.as_deref() {
        if plan_id != plan.plan_id {
            return Err(Error::validation(format!(
                "entries.json 的 plan_id `{plan_id}` 与计划 `{}` 不一致，请重新运行 plan。",
                plan.plan_id
            )));
        }
    }

    let (docs_for_count, _) = load_memory_docs(&repo.root);
    if plan.status == "no-change" {
        if !entries.entries.is_empty() {
            return Err(Error::validation(
                "计划状态为 no-change，entries 必须为空。".to_string(),
            ));
        }
        let total_untouched = docs_for_count.len();
        return Ok(ApplyOutput {
            status: if opts.dry_run { "dry-run" } else { "no-op" }.to_string(),
            baseline: BaselineChange {
                from: current_baseline
                    .as_ref()
                    .map(|b| b.head.clone())
                    .filter(|head| !head.is_empty()),
                to: plan.head.clone(),
            },
            entries: ApplyEntryCounts::default(),
            writes: ApplyWriteCounts::default(),
            mechanical_renames: Vec::new(),
            auto_needs_review: Vec::new(),
            untouched_memories: total_untouched,
            recovered,
        });
    }

    let mut docs = load_memory_docs_strict(&repo.root)?;
    let mut seen_ids = BTreeSet::new();
    for doc in &docs {
        if !seen_ids.insert(doc.memory.id.clone()) {
            return Err(Error::validation(format!(
                "存在重复的记忆 ID `{}`，拒绝应用。",
                doc.memory.id
            )));
        }
    }

    // 1) 先做机械改名（只在内存中），供 confirm 等校验看到计划中的新路径。
    let mut touched: BTreeSet<String> = BTreeSet::new();
    for rename in &plan.memories.mechanical {
        if let Some(doc) = docs.iter_mut().find(|d| d.memory.id == rename.id) {
            let old = rename.from.as_str();
            let new = rename.to.as_str();
            for path in &mut doc.memory.scope.paths {
                if let Some(rewritten) = crate::util::rewrite_path_reference(path, old, new) {
                    *path = rewritten;
                }
            }
            for ev in &mut doc.memory.evidence {
                if let Some(path) = ev.path.as_mut() {
                    if let Some(rewritten) = crate::util::rewrite_path_reference(path, old, new) {
                        *path = rewritten;
                    }
                }
            }
            doc.memory.baseline = plan.head.clone();
            touched.insert(rename.id.clone());
        }
    }

    let prepared = validate_entries(&repo, &plan, &entries, &docs)?;

    for check in &plan.memories.affected {
        if !check.requires_action || prepared.action_ids.contains(&check.id) {
            continue;
        }
        // 引用整体消失（文件被删、提交不可达、补充材料移除）属于工具可以自动
        // 降级为“待复核”的情况；其余需要语义判断的变化必须在 entries 中出现。
        let auto_handled = check.reasons.iter().all(|r| {
            matches!(
                r.code.as_str(),
                "evidence_missing" | "commit_unreachable" | "input_missing"
            )
        });
        if !auto_handled {
            return Err(Error::validation(format!(
                "计划要求处理记忆 `{}`（{}），但 entries.json 中没有对应动作。",
                check.id,
                check
                    .reasons
                    .iter()
                    .map(|r| r.code.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
    }

    // 2) 按 entries 顺序应用动作。
    for (idx, entry) in entries.entries.iter().enumerate() {
        match entry.action.as_str() {
            "create" => {
                let id = prepared.create_ids[idx]
                    .clone()
                    .ok_or_else(|| Error::env("内部错误：create 未分配 ID"))?;
                let mut memory = memory_from_entry(&id, entry, &plan)?;
                memory.rationale.quote_evidence = prepared
                    .quote_evidence
                    .get(&id)
                    .cloned()
                    .unwrap_or_default();
                let file_rel = memory.memory_file_rel();
                docs.push(MemoryDoc { memory, file_rel });
                touched.insert(id);
            }
            "revise" => {
                let id = required_id(entry)?;
                let doc = docs
                    .iter_mut()
                    .find(|d| d.memory.id == id)
                    .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                let old_slug = doc.memory.slug.clone();
                doc.memory.title = entry.title.clone().unwrap_or_default();
                doc.memory.scope = entry.scope.clone().unwrap_or_default();
                doc.memory.decision = entry.decision.clone().unwrap_or_default();
                doc.memory.rationale = entry.rationale.clone().unwrap_or(Rationale {
                    kind: "inferred".to_string(),
                    text: String::new(),
                    quote: None,
                    basis: Vec::new(),
                    quote_evidence: Vec::new(),
                });
                doc.memory.rationale.quote_evidence =
                    prepared.quote_evidence.get(id).cloned().unwrap_or_default();
                doc.memory.consequence = entry.consequence.clone().unwrap_or_default();
                doc.memory.evidence = entry.evidence.clone().unwrap_or_default();
                doc.memory.details = entry.details.clone();
                doc.memory.slug = entry.slug.clone().unwrap_or(old_slug);
                doc.memory.status = STATUS_ACTIVE.to_string();
                doc.memory.superseded_by = None;
                doc.memory.review_note = None;
                doc.memory.baseline = plan.head.clone();
                touched.insert(id.to_string());
            }
            "confirm" => {
                let id = required_id(entry)?;
                let doc = docs
                    .iter_mut()
                    .find(|d| d.memory.id == id)
                    .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                doc.memory.status = STATUS_ACTIVE.to_string();
                doc.memory.review_note = None;
                doc.memory.baseline = plan.head.clone();
                touched.insert(id.to_string());
            }
            "needs_review" => {
                let id = required_id(entry)?;
                let note = entry.note.clone().unwrap_or_default();
                let doc = docs
                    .iter_mut()
                    .find(|d| d.memory.id == id)
                    .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                doc.memory.status = STATUS_NEEDS_REVIEW.to_string();
                doc.memory.review_note = Some(note);
                doc.memory.baseline = plan.head.clone();
                touched.insert(id.to_string());
            }
            "supersede" => {
                let id = required_id(entry)?;
                let replacement = resolve_superseded_by(&prepared, &docs, entry)?;
                {
                    let doc = docs
                        .iter_mut()
                        .find(|d| d.memory.id == id)
                        .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                    doc.memory.status = STATUS_SUPERSEDED.to_string();
                    doc.memory.superseded_by = Some(replacement.clone());
                    doc.memory.baseline = plan.head.clone();
                }
                if let Some(doc) = docs.iter_mut().find(|d| d.memory.id == replacement) {
                    if !doc.memory.supersedes.iter().any(|x| x == id) {
                        doc.memory.supersedes.push(id.to_string());
                    }
                    doc.memory.baseline = plan.head.clone();
                    touched.insert(replacement.clone());
                }
                touched.insert(id.to_string());
            }
            "retire" => {
                let id = required_id(entry)?;
                let doc = docs
                    .iter_mut()
                    .find(|d| d.memory.id == id)
                    .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                doc.memory.status = STATUS_RETIRED.to_string();
                doc.memory.baseline = plan.head.clone();
                touched.insert(id.to_string());
            }
            other => {
                return Err(Error::validation(format!("未知动作 `{other}`")));
            }
        }
    }

    // 2b) supersede 可能写在 create 之前；等全部动作应用完后统一回填替代者的
    // supersedes，保证条目顺序不影响结果。
    for entry in entries.entries.iter().filter(|e| e.action == "supersede") {
        let id = required_id(entry)?;
        let replacement = resolve_superseded_by(&prepared, &docs, entry)?;
        if let Some(doc) = docs.iter_mut().find(|d| d.memory.id == replacement) {
            if !doc.memory.supersedes.iter().any(|x| x == id) {
                doc.memory.supersedes.push(id.to_string());
            }
            doc.memory.baseline = plan.head.clone();
            touched.insert(replacement.clone());
        }
        touched.insert(id.to_string());
    }

    // 3) 自动待复核：仍是 active 但引用已不可定位的记忆。
    let mut auto_needs_review = Vec::new();
    for doc in docs.iter_mut() {
        if doc.memory.status != STATUS_ACTIVE {
            continue;
        }
        let errors = missing_citation_errors(&repo, &plan, &doc.memory);
        if !errors.is_empty() {
            let note = format!("自动待复核：{}", errors.join("；"));
            doc.memory.status = STATUS_NEEDS_REVIEW.to_string();
            doc.memory.review_note = Some(note.clone());
            doc.memory.baseline = plan.head.clone();
            touched.insert(doc.memory.id.clone());
            auto_needs_review.push(AutoNeedsReview {
                id: doc.memory.id.clone(),
                note,
            });
        }
    }
    auto_needs_review.sort_by(|a, b| a.id.cmp(&b.id));

    // 3b) 提交前兜底：任何 active 记忆的每条 scope 模式都必须仍然匹配至少一个
    // HEAD 非受管文件。目录改名等无法由机械改名修复的失效范围在这里拒绝。
    // needs_review 允许暂时引用已消失的范围，与 verify 保持一致。
    let (active_head_files, _) = repo.list_head_files()?;
    for doc in &docs {
        if doc.memory.status != STATUS_ACTIVE {
            continue;
        }
        for pattern in &doc.memory.scope.paths {
            let globs = PathGlobs::new(std::slice::from_ref(pattern)).map_err(|e| {
                Error::validation(format!(
                    "记忆 `{}` 的 scope 路径 `{pattern}` 的 glob 非法：{e}",
                    doc.memory.id
                ))
            })?;
            if !active_head_files.iter().any(|f| globs.is_match(&f.path)) {
                return Err(Error::validation(format!(
                    "记忆 `{}` 的 scope 路径 `{pattern}` 在 HEAD 中匹配不到任何非受管文件；请修订该记忆的适用范围或恢复相关文件。",
                    doc.memory.id
                )));
            }
        }
    }

    // 4) 生成目标文件内容。
    let mut writes: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut deletes: Vec<String> = Vec::new();
    let mut memory_files_written = 0usize;

    docs.sort_by(|a, b| a.memory.id.cmp(&b.memory.id));
    for doc in &docs {
        if !touched.contains(&doc.memory.id) {
            continue;
        }
        let content = render_memory_file(&doc.memory)?.into_bytes();
        let desired = doc.memory.memory_file_rel();
        if desired != doc.file_rel {
            deletes.push(doc.file_rel.clone());
        }
        let changed = match std::fs::read(repo.root.join(&desired)) {
            Ok(existing) => existing != content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => {
                return Err(Error::env(format!(
                    "读取记忆文件 {} 失败：{e}",
                    repo.root.join(&desired).display()
                )));
            }
        };
        if changed {
            memory_files_written += 1;
            writes.insert(desired, content);
        }
    }

    let final_memories: Vec<Memory> = docs.iter().map(|d| d.memory.clone()).collect();

    // index.md
    let index_rel = format!("{MEMORY_DIR}/index.md");
    let index_content = render_index(&final_memories, &plan.head).into_bytes();
    let mut derived_files_written = 0usize;
    if read_bytes_optional(&repo.root.join(&index_rel))?.as_deref()
        != Some(index_content.as_slice())
    {
        derived_files_written += 1;
        writes.insert(index_rel, index_content);
    }

    // rules
    let desired = desired_rules(&final_memories);
    for (rel, content) in &desired {
        if read_bytes_optional(&repo.root.join(rel))?.as_deref() != Some(content.as_slice()) {
            derived_files_written += 1;
            writes.insert(rel.clone(), content.clone());
        }
    }
    let mut desired_paths: BTreeSet<String> = desired.keys().cloned().collect();
    for rel in existing_rule_files(&repo.root)? {
        if !desired_paths.remove(&rel) {
            deletes.push(rel);
        }
    }

    // baseline.json
    let old_covered = current_baseline
        .as_ref()
        .map(|b| b.covered.clone())
        .unwrap_or_default();
    let covered = if plan.status == "rebuild" {
        dedup_preserve(plan.scope.clone())
    } else {
        let mut merged = old_covered;
        for item in &plan.scope {
            if !merged.contains(item) {
                merged.push(item.clone());
            }
        }
        dedup_preserve(merged)
    };
    let new_baseline = Baseline {
        schema: BASELINE_SCHEMA,
        head: plan.head.clone(),
        covered,
        extra_inputs: plan.extra_inputs.clone(),
        next_id: prepared.next_id,
    };
    let baseline_bytes = serde_json::to_vec_pretty(&new_baseline)?;
    let baseline_current = read_bytes_optional(&repo.root.join(BASELINE_FILE))?;
    if baseline_current.as_deref() != Some(baseline_bytes.as_slice()) {
        derived_files_written += 1;
    }

    for path in writes.keys().chain(deletes.iter()) {
        if !is_managed_path(path) || !is_safe_repo_path(path) {
            return Err(Error::env(format!("拒绝写入受管路径之外的 `{path}`")));
        }
    }
    // 去重删除，且若同一路径本次也写入则不删。
    deletes.sort();
    deletes.dedup();
    deletes.retain(|p| !writes.contains_key(p));
    let memory_files_deleted = deletes
        .iter()
        .filter(|p| {
            p.starts_with(&format!("{MEMORY_DIR}/"))
                && !p.ends_with("/index.md")
                && Path::new(p)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(|n| n != "index.md")
                    .unwrap_or(false)
        })
        .count();

    let untouched_memories = docs
        .iter()
        .filter(|d| !touched.contains(&d.memory.id))
        .count();
    let writes_total = memory_files_written + memory_files_deleted + derived_files_written;
    let output = ApplyOutput {
        status: if opts.dry_run { "dry-run" } else { "committed" }.to_string(),
        baseline: BaselineChange {
            from: current_baseline
                .as_ref()
                .map(|b| b.head.clone())
                .filter(|head| !head.is_empty()),
            to: plan.head.clone(),
        },
        entries: prepared.counts.clone(),
        writes: ApplyWriteCounts {
            memory_files_written,
            memory_files_deleted,
            derived_files_written,
            total: writes_total,
        },
        mechanical_renames: plan.memories.mechanical.clone(),
        auto_needs_review,
        untouched_memories,
        recovered: recovered.clone(),
    };

    if opts.dry_run {
        return Ok(output);
    }

    let summary = serde_json::to_value(&output)?;
    commit(
        &repo.root,
        NewCommit {
            plan_id: &plan.plan_id,
            from: current_baseline
                .as_ref()
                .map(|b| b.head.clone())
                .filter(|head| !head.is_empty()),
            to: plan.head.clone(),
            baseline: new_baseline,
            writes,
            deletes,
            summary,
        },
    )?;
    Ok(output)
}

fn resolve_from_root(
    root: &Path,
    provided: Option<&PathBuf>,
    dir: &str,
    default_name: &str,
) -> PathBuf {
    match provided {
        Some(path) if path.is_absolute() => path.clone(),
        Some(path) => std::env::current_dir()
            .unwrap_or_else(|_| root.to_path_buf())
            .join(path),
        None => root.join(dir).join(default_name),
    }
}

fn check_plan_current(repo: &Repo, plan: &Plan, current: Option<&Baseline>) -> Result<()> {
    if plan.head != repo.head_sha {
        return Err(Error::validation(format!(
            "计划已过期：计划 HEAD {}，当前 HEAD {}。请重新运行 plan。",
            short_sha(&plan.head),
            short_sha(&repo.head_sha)
        )));
    }
    // 计划生成后记忆文件被改动（例如另一个 apply 已提交）时，计划里的状态摘要
    // 与当前 `memory/` 不再一致。
    let actual_digest = memory_state_digest(&repo.root)?;
    if plan.memories.state_digest != actual_digest {
        return Err(Error::validation(
            "计划已过期：记忆在计划生成后被改动，请重新运行 plan。".to_string(),
        ));
    }
    match (&plan.baseline, current) {
        (None, None) => {}
        (Some(planned), Some(actual)) => {
            // 未来 schema 的字段形状未知，plan 已按现有记忆重新推导 next_id；
            // 其余字段无法可靠比较，跳过（重建会覆盖写回当前 schema）。但若计划的
            // 基线摘要来自正常 schema（head 非空），说明基线在计划后变成了未来 schema，
            // 仍按过期处理。
            let future_schema = actual.schema > BASELINE_SCHEMA;
            if future_schema {
                if !planned.head.is_empty() {
                    return Err(Error::validation(
                        "计划已过期：基线已变化，请重新运行 plan。".to_string(),
                    ));
                }
            } else if planned.head != actual.head
                || planned.next_id != actual.next_id
                || planned.covered != actual.covered
                || planned.extra_inputs != actual.extra_inputs
            {
                return Err(Error::validation(
                    "计划已过期：基线已变化，请重新运行 plan。".to_string(),
                ));
            }
        }
        _ => {
            return Err(Error::validation(
                "计划已过期：计划的基线与当前 baseline.json 不一致，请重新运行 plan。".to_string(),
            ));
        }
    }
    let keys: Vec<String> = plan.extra_inputs.keys().cloned().collect();
    let actual_extra = recompute_planned_extra_inputs(&repo.root, &keys)?;
    if actual_extra != plan.extra_inputs {
        return Err(Error::validation(
            "计划已过期：补充材料已变化，请重新运行 plan。".to_string(),
        ));
    }
    Ok(())
}

fn read_bytes_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::env(format!("读取 {} 失败：{e}", path.display()))),
    }
}

fn dedup_preserve(values: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

fn validate_entries(
    repo: &Repo,
    plan: &Plan,
    entries: &EntriesFile,
    docs: &[MemoryDoc],
) -> Result<Prepared> {
    let mut counts = ApplyEntryCounts {
        total: entries.entries.len(),
        ..Default::default()
    };
    let mut next_id = plan
        .baseline
        .as_ref()
        .map(|b| b.next_id)
        .unwrap_or_else(|| {
            docs.iter()
                .filter_map(|d| {
                    d.memory
                        .id
                        .strip_prefix("r2m-")
                        .and_then(|n| n.parse::<u32>().ok())
                })
                .max()
                .unwrap_or(0)
                + 1
        });
    let mut refs: BTreeMap<String, String> = BTreeMap::new();
    let mut create_ids: Vec<Option<String>> = vec![None; entries.entries.len()];
    let mut action_ids: BTreeSet<String> = BTreeSet::new();
    let mut quote_evidence: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let existing_ids: BTreeSet<String> = docs.iter().map(|d| d.memory.id.clone()).collect();
    let mut existing_titles: BTreeSet<String> = docs
        .iter()
        .map(|d| normalize_title(&d.memory.title))
        .collect();
    let (head_files, _) = repo.list_head_files()?;

    for (idx, entry) in entries.entries.iter().enumerate() {
        match entry.action.as_str() {
            "create" => {
                counts.created += 1;
                let reference = entry
                    .reference
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::validation("create 缺少非空 `ref`"))?;
                if refs.contains_key(reference) {
                    return Err(Error::validation(format!(
                        "create 的 ref `{reference}` 重复"
                    )));
                }
                let id = format!("r2m-{next_id:04}");
                next_id += 1;
                refs.insert(reference.to_string(), id.clone());
                create_ids[idx] = Some(id.clone());
                let cited = validate_content(repo, plan, entry, &head_files)?;
                quote_evidence.insert(id, cited);
                if let Some(title) = entry.title.as_deref() {
                    let normalized = normalize_title(title);
                    if !existing_titles.insert(normalized) {
                        return Err(Error::validation(format!(
                            "新建条目标题 `{title}` 与已有记忆或本次其他新建条目重复"
                        )));
                    }
                }
            }
            "revise" => {
                counts.revised += 1;
                let id = required_id(entry)?;
                let doc = docs
                    .iter()
                    .find(|d| d.memory.id == id)
                    .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                require_mutable_status(doc, id, "revise")?;
                if !action_ids.insert(id.to_string()) {
                    return Err(Error::validation(format!("记忆 `{id}` 有多个动作")));
                }
                if entry
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err(Error::validation(format!(
                        "revise `{id}` 缺少非空 `reason`"
                    )));
                }
                let cited = validate_content(repo, plan, entry, &head_files)?;
                quote_evidence.insert(id.to_string(), cited);
            }
            "confirm" => {
                counts.confirmed += 1;
                let id = required_id(entry)?;
                let doc = docs
                    .iter()
                    .find(|d| d.memory.id == id)
                    .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                require_mutable_status(doc, id, "confirm")?;
                if !action_ids.insert(id.to_string()) {
                    return Err(Error::validation(format!("记忆 `{id}` 有多个动作")));
                }
                let errors = missing_citation_errors(repo, plan, &doc.memory);
                if !errors.is_empty() {
                    return Err(Error::validation(format!(
                        "记忆 `{id}` 的引用无法定位，不能 confirm：{}",
                        errors.join("；")
                    )));
                }
            }
            "needs_review" => {
                counts.needs_review += 1;
                let id = required_id(entry)?;
                let doc = docs
                    .iter()
                    .find(|d| d.memory.id == id)
                    .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                require_mutable_status(doc, id, "needs_review")?;
                if !action_ids.insert(id.to_string()) {
                    return Err(Error::validation(format!("记忆 `{id}` 有多个动作")));
                }
                require_note(entry, "needs_review")?;
            }
            "supersede" => {
                counts.superseded += 1;
                let id = required_id(entry)?;
                let doc = docs
                    .iter()
                    .find(|d| d.memory.id == id)
                    .ok_or_else(|| Error::validation(format!("记忆 `{id}` 不存在")))?;
                if doc.memory.status != STATUS_ACTIVE && doc.memory.status != STATUS_NEEDS_REVIEW {
                    return Err(Error::validation(format!(
                        "只能取代 active 或 needs_review 的记忆，`{id}` 当前为 {}",
                        doc.memory.status
                    )));
                }
                if !action_ids.insert(id.to_string()) {
                    return Err(Error::validation(format!("记忆 `{id}` 有多个动作")));
                }
                require_note(entry, "supersede")?;
                let replacement = entry
                    .superseded_by
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::validation("supersede 缺少 `superseded_by`"))?;
                if replacement == id {
                    return Err(Error::validation("记忆不能取代自身"));
                }
            }
            "retire" => {
                counts.retired += 1;
                let id = required_id(entry)?;
                if !existing_ids.contains(id) {
                    return Err(Error::validation(format!("记忆 `{id}` 不存在")));
                }
                if !action_ids.insert(id.to_string()) {
                    return Err(Error::validation(format!("记忆 `{id}` 有多个动作")));
                }
                require_note(entry, "retire")?;
            }
            other => {
                return Err(Error::validation(format!("未知动作 `{other}`")));
            }
        }
    }

    // superseded_by 可能引用本轮后续才出现的 create ref，统一在收集完 refs 后校验。
    for entry in &entries.entries {
        if entry.action != "supersede" {
            continue;
        }
        let id = required_id(entry)?;
        let replacement = entry.superseded_by.as_deref().unwrap_or("");
        let resolved = refs.get(replacement).cloned().or_else(|| {
            existing_ids
                .contains(replacement)
                .then(|| replacement.to_string())
        });
        match resolved {
            Some(target) if target != id => {}
            Some(_) => return Err(Error::validation("记忆不能取代自身")),
            None => {
                return Err(Error::validation(format!(
                    "supersede 的 `superseded_by` `{replacement}` 既不是本轮 ref 也不是已有 ID"
                )));
            }
        }
    }

    Ok(Prepared {
        counts,
        create_ids,
        refs,
        action_ids,
        quote_evidence,
        next_id,
    })
}

fn require_mutable_status(doc: &MemoryDoc, id: &str, action: &str) -> Result<()> {
    if matches!(
        doc.memory.status.as_str(),
        STATUS_ACTIVE | STATUS_NEEDS_REVIEW
    ) {
        Ok(())
    } else {
        Err(Error::validation(format!(
            "只能对 active 或 needs_review 的记忆执行 {action}，`{id}` 当前为 {}（{}）",
            doc.memory.status,
            doc.memory.status_label()
        )))
    }
}

fn required_id(entry: &Entry) -> Result<&str> {
    entry
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::validation(format!("{} 缺少非空 `id`", entry.action)))
}

fn require_note(entry: &Entry, action: &str) -> Result<()> {
    entry
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|_| ())
        .ok_or_else(|| Error::validation(format!("{action} 缺少非空 `note`")))
}

fn normalize_title(title: &str) -> String {
    title
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

fn validate_content(
    repo: &Repo,
    plan: &Plan,
    entry: &Entry,
    head_files: &[crate::repo::HeadFile],
) -> Result<Vec<usize>> {
    let title = entry.title.as_deref().unwrap_or("").trim();
    if title.is_empty() || char_len(title) > 120 {
        return Err(Error::validation("title 必须非空且不超过 120 字符"));
    }
    let scope = entry
        .scope
        .as_ref()
        .ok_or_else(|| Error::validation("缺少 scope"))?;
    if scope.paths.is_empty() {
        return Err(Error::validation("scope.paths 至少需要一条"));
    }
    for path in &scope.paths {
        if path.trim().is_empty() || !is_safe_repo_path(path) {
            return Err(Error::validation(format!("scope 路径非法：`{path}`")));
        }
        let globs = PathGlobs::new(std::slice::from_ref(path))
            .map_err(|e| Error::validation(format!("scope 路径 `{path}` 的 glob 非法：{e}")))?;
        if !head_files.iter().any(|f| globs.is_match(&f.path)) {
            return Err(Error::validation(format!(
                "scope 路径 `{path}` 在 HEAD 中匹配不到任何非受管文件"
            )));
        }
    }
    if !scope.symbols.is_empty() {
        let globs = PathGlobs::new(&scope.paths)
            .map_err(|e| Error::validation(format!("scope 路径的 glob 非法：{e}")))?;
        let mut texts = Vec::new();
        for file in head_files.iter().filter(|f| globs.is_match(&f.path)) {
            if let Ok(Some(text)) = repo.read_head_text_lossy(&file.path) {
                texts.push(text);
            }
        }
        for symbol in &scope.symbols {
            if !symbol_found(symbol, &texts) {
                return Err(Error::validation(format!(
                    "`scope.symbols` 中的 `{symbol}` 在适用范围文件中找不到（限定名按点拆分后，每一段都要能找到）。请改用源码里真实存在的名字，或删掉这个符号。"
                )));
            }
        }
    }
    let decision = entry.decision.as_deref().unwrap_or("").trim();
    if decision.is_empty() || char_len(decision) > 300 {
        return Err(Error::validation("decision 必须非空且不超过 300 字符"));
    }
    let consequence = entry.consequence.as_deref().unwrap_or("").trim();
    if consequence.is_empty() || char_len(consequence) > 300 {
        return Err(Error::validation("consequence 必须非空且不超过 300 字符"));
    }
    if let Some(slug) = entry.slug.as_deref() {
        if !slug.is_empty() && !valid_slug(slug) {
            return Err(Error::validation(format!(
                "slug `{slug}` 必须匹配 [a-z0-9-]{{1,60}}"
            )));
        }
    }
    let rationale = entry
        .rationale
        .as_ref()
        .ok_or_else(|| Error::validation("缺少 rationale"))?;
    if rationale.text.trim().is_empty() {
        return Err(Error::validation("rationale.text 不能为空"));
    }
    let mut cited: Vec<usize> = Vec::new();
    match rationale.kind.as_str() {
        "inferred" => {
            if rationale.quote.is_some() {
                return Err(Error::validation("inferred 理由不得带 quote"));
            }
            if !rationale.basis.is_empty() {
                return Err(Error::validation("inferred 理由不得带 basis"));
            }
        }
        "recorded" => {
            let quote = rationale
                .quote
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::validation("recorded 理由必须提供非空 quote"))?;
            if rationale.basis.is_empty() {
                return Err(Error::validation("recorded 理由必须提供 basis"));
            }
            let evidence = entry
                .evidence
                .as_deref()
                .ok_or_else(|| Error::validation("缺少 evidence"))?;
            let evidence_kinds: BTreeSet<&str> = evidence.iter().map(|e| e.kind.as_str()).collect();
            for basis in &rationale.basis {
                if !matches!(
                    basis.as_str(),
                    "commit" | "doc" | "issue" | "pr" | "session"
                ) {
                    return Err(Error::validation(format!(
                        "basis `{basis}` 不是 commit/doc/issue/pr/session"
                    )));
                }
                if !evidence_kinds.contains(basis.as_str()) {
                    return Err(Error::validation(format!(
                        "basis `{basis}` 没有对应的证据项"
                    )));
                }
            }
            cited = quote_source_indices(repo, plan, evidence, &rationale.basis, quote);
            if cited.is_empty() {
                return Err(Error::validation(
                    "引文无法在所引的提交、文档或补充材料中找到；请核对引文，或将 rationale.kind 改为 inferred。",
                ));
            }
        }
        other => {
            return Err(Error::validation(format!(
                "rationale.kind `{other}` 只能是 recorded 或 inferred"
            )));
        }
    }
    let evidence = entry
        .evidence
        .as_deref()
        .ok_or_else(|| Error::validation("缺少 evidence"))?;
    if evidence.is_empty() {
        return Err(Error::validation("evidence 至少需要一项"));
    }
    for ev in evidence {
        validate_evidence(repo, plan, ev)?;
    }
    Ok(cited)
}

fn validate_evidence(repo: &Repo, plan: &Plan, ev: &Evidence) -> Result<()> {
    match ev.kind.as_str() {
        "commit" => {
            let reference = ev
                .reference
                .as_deref()
                .ok_or_else(|| Error::validation("commit 证据缺少 ref"))?;
            let oid = repo.resolve_commit_prefix(reference)?;
            if !repo.commit_reachable_from_head(oid) {
                return Err(Error::validation(format!(
                    "提交 `{reference}` 不是 HEAD 的祖先或 HEAD 本身"
                )));
            }
            Ok(())
        }
        "file" | "test" | "doc" => {
            let path = ev
                .path
                .as_deref()
                .ok_or_else(|| Error::validation(format!("{} 证据缺少 path", ev.kind)))?;
            if is_managed_path(path) {
                return Err(Error::validation(format!(
                    "{} 证据不能指向受管路径 `{path}`",
                    ev.kind
                )));
            }
            let content = repo
                .read_head_text_lossy(path)?
                .ok_or_else(|| Error::validation(format!("HEAD 中不存在 `{path}`")))?;
            if let Some(lines) = ev.lines.as_deref() {
                let (_, end) = parse_line_range(lines).ok_or_else(|| {
                    Error::validation(format!("行号 `{lines}` 必须形如 N 或 N-M"))
                })?;
                let count = content.lines().count();
                if end > count {
                    return Err(Error::validation(format!(
                        "行号 `{lines}` 超出 `{path}` 的 {count} 行"
                    )));
                }
            }
            if ev.kind == "test" {
                if let Some(symbol) = ev.symbol.as_deref() {
                    if symbol.is_empty() || !content.contains(symbol) {
                        return Err(Error::validation(format!(
                            "测试符号 `{symbol}` 在 `{path}` 中找不到"
                        )));
                    }
                }
            }
            Ok(())
        }
        "issue" | "pr" | "session" => {
            let reference = ev
                .reference
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::validation(format!("{} 证据缺少 ref", ev.kind)))?;
            let _ = reference;
            let input = ev
                .input
                .as_deref()
                .ok_or_else(|| Error::validation(format!("{} 证据缺少 input", ev.kind)))?;
            if !plan.extra_inputs.contains_key(input) {
                return Err(Error::validation(format!(
                    "`{input}` 未在本轮计划登记，不能作为 {} 证据",
                    ev.kind
                )));
            }
            let path = input_file_path(&repo.root, input)
                .ok_or_else(|| Error::validation(format!("无法解析补充材料 `{input}`")))?;
            if !path.is_file() {
                return Err(Error::validation(format!(
                    "补充材料 `{input}` 在 HEAD/工作区中不存在"
                )));
            }
            Ok(())
        }
        other => Err(Error::validation(format!("未知证据类型 `{other}`"))),
    }
}

fn valid_slug(slug: &str) -> bool {
    let len = slug.chars().count();
    (1..=60).contains(&len)
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// 返回 `evidence` 中真正包含引文的证据项下标（按证据顺序）。只有 basis 列出的
/// 材料类型参与匹配。
fn quote_source_indices(
    repo: &Repo,
    plan: &Plan,
    evidence: &[Evidence],
    basis: &[String],
    quote: &str,
) -> Vec<usize> {
    let needle = norm_ws(quote);
    if needle.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (idx, ev) in evidence.iter().enumerate() {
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
                if !plan.extra_inputs.contains_key(input) {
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
                out.push(idx);
            }
        }
    }
    out
}

fn missing_citation_errors(repo: &Repo, plan: &Plan, memory: &Memory) -> Vec<String> {
    let mut errors = Vec::new();
    for ev in &memory.evidence {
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
                if !plan.extra_inputs.contains_key(input) {
                    errors.push(format!("补充材料 `{input}` 未登记"));
                } else {
                    match input_file_path(&repo.root, input) {
                        Some(path) if path.is_file() => {}
                        _ => errors.push(format!("补充材料 `{input}` 不存在")),
                    }
                }
            }
            _ => {}
        }
    }
    errors
}

fn memory_from_entry(id: &str, entry: &Entry, plan: &Plan) -> Result<Memory> {
    Ok(Memory {
        id: id.to_string(),
        slug: entry.slug.clone().unwrap_or_default(),
        title: entry.title.clone().unwrap_or_default(),
        status: STATUS_ACTIVE.to_string(),
        scope: entry.scope.clone().unwrap_or_default(),
        decision: entry.decision.clone().unwrap_or_default(),
        rationale: entry
            .rationale
            .clone()
            .ok_or_else(|| Error::validation("create 缺少 rationale"))?,
        consequence: entry.consequence.clone().unwrap_or_default(),
        evidence: entry.evidence.clone().unwrap_or_default(),
        supersedes: Vec::new(),
        superseded_by: None,
        review_note: None,
        baseline: plan.head.clone(),
        details: entry.details.clone(),
    })
}

fn resolve_superseded_by(prepared: &Prepared, docs: &[MemoryDoc], entry: &Entry) -> Result<String> {
    let replacement = entry.superseded_by.as_deref().unwrap_or("").trim();
    if let Some(id) = prepared.refs.get(replacement) {
        return Ok(id.clone());
    }
    if docs.iter().any(|d| d.memory.id == replacement) {
        return Ok(replacement.to_string());
    }
    Err(Error::validation(format!(
        "supersede 的 `superseded_by` `{replacement}` 无法解析"
    )))
}
