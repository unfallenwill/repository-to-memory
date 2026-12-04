use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use git2::Oid;

use crate::error::{Error, Result};
use crate::memory::{load_memory_docs, memory_state_digest, render_memory_body};
use crate::model::*;
use crate::repo::{Repo, compute_extra_inputs};
use crate::transaction::{acquire_work_lock, ensure_work_dir, recover_if_present};
use crate::util::{PathGlobs, atomic_write, file_kind, now_rfc3339, short_sha, symbol_found};

#[derive(Debug, Clone)]
pub struct PlanLimits {
    pub max_commits: usize,
    pub max_commit_message_bytes: usize,
    pub max_patch_lines: usize,
    pub max_patch_bytes: usize,
    pub max_uncovered_files: usize,
}

impl Default for PlanLimits {
    fn default() -> Self {
        Self {
            max_commits: 300,
            max_commit_message_bytes: 512 * 1024,
            max_patch_lines: 400,
            max_patch_bytes: 1024 * 1024,
            max_uncovered_files: 2000,
        }
    }
}

pub struct PlanOptions {
    pub repo: Option<PathBuf>,
    pub scope: Vec<String>,
    pub extra: Vec<PathBuf>,
    pub review_pending: bool,
    pub out: Option<PathBuf>,
    pub limits: PlanLimits,
}

pub fn run_plan(opts: PlanOptions) -> Result<Plan> {
    let repo = Repo::open(opts.repo.as_deref())?;
    let _lock = acquire_work_lock(&repo.root)?;
    let recovered = recover_if_present(&repo)?;
    ensure_work_dir(&repo.root)?;
    let state_digest = memory_state_digest(&repo.root)?;

    let mut warnings = Vec::new();
    let dirty = repo.is_dirty().unwrap_or(false);
    if dirty {
        warnings.push("工作区存在未提交改动；记忆只基于已提交的 HEAD 快照。".to_string());
    }

    let baseline = repo.read_baseline()?;
    let baseline_head = baseline.as_ref().map(|b| b.head.clone());
    let mut status = if baseline.is_none() {
        "initial"
    } else {
        "incremental"
    };
    let mut reason_code: Option<String> = None;
    let mut reason: Option<String> = None;

    let schema_high = baseline
        .as_ref()
        .map(|b| b.schema > BASELINE_SCHEMA)
        .unwrap_or(false);
    let schema_low = baseline.as_ref().map(|b| b.schema < 1).unwrap_or(false);
    if schema_low {
        return Err(Error::env(format!(
            "基线 schema={} 无效（支持 schema={BASELINE_SCHEMA}）",
            baseline.as_ref().map(|b| b.schema).unwrap_or_default()
        )));
    }

    let baseline_oid = baseline.as_ref().and_then(|b| Oid::from_str(&b.head).ok());
    let baseline_commit = baseline_oid.and_then(|oid| repo.repo.find_commit(oid).ok());
    let baseline_missing = baseline.is_some() && baseline_commit.is_none();
    let rewritten = if let Some(commit) = baseline_commit {
        !repo.commit_reachable_from_head(commit.id())
    } else {
        false
    };

    if schema_high {
        status = "rebuild";
        reason_code = Some("schema-upgrade".to_string());
        reason = Some("基线 schema 高于本工具支持的版本，需要重建。".to_string());
    } else if baseline_missing {
        status = "rebuild";
        reason_code = Some("baseline-commit-missing".to_string());
        reason = Some("基线提交在仓库中不存在，需要重建。".to_string());
    } else if rewritten {
        status = "rebuild";
        reason_code = Some("history-rewritten".to_string());
        reason = Some("基线提交不在 HEAD 的祖先链上，历史可能被改写，需要重建。".to_string());
    }
    let rebuild = status == "rebuild";

    let mut scope = opts.scope.clone();
    if scope.is_empty() {
        scope.push("**".to_string());
    }
    let mut seen = BTreeSet::new();
    scope.retain(|s| {
        if s.trim().is_empty() {
            false
        } else {
            seen.insert(s.clone())
        }
    });
    if scope.is_empty() {
        return Err(Error::usage("--scope 不能为空"));
    }
    let scope_globs = PathGlobs::new(&scope)?;

    let (head_files, head_warnings) = repo.list_head_files()?;
    warnings.extend(head_warnings);

    // 未覆盖文件：增量使用基线 covered；首次/重建没有可信的 covered。
    let covered_globs = if status == "incremental" {
        match baseline.as_ref() {
            Some(b) => match PathGlobs::new(&b.covered) {
                Ok(globs) => Some(globs),
                Err(e) => {
                    warnings.push(format!("基线 covered 无法解析，按未覆盖处理：{e}"));
                    None
                }
            },
            None => None,
        }
    } else {
        None
    };
    let uncovered_all: Vec<&crate::repo::HeadFile> = head_files
        .iter()
        .filter(|f| {
            scope_globs.is_match(&f.path)
                && !covered_globs
                    .as_ref()
                    .map(|g| g.is_match(&f.path))
                    .unwrap_or(false)
        })
        .collect();

    let (current_extra_inputs, extra_warnings) = compute_extra_inputs(&repo.root, &opts.extra)?;
    warnings.extend(extra_warnings);

    let mut extra_changes = Vec::new();
    if status == "incremental" {
        if let Some(b) = baseline.as_ref() {
            for (path, hash) in &current_extra_inputs {
                match b.extra_inputs.get(path) {
                    None => extra_changes.push(ExtraChange {
                        path: path.clone(),
                        status: "A".to_string(),
                        old_sha256: None,
                        new_sha256: Some(hash.clone()),
                    }),
                    Some(old) if old != hash => extra_changes.push(ExtraChange {
                        path: path.clone(),
                        status: "M".to_string(),
                        old_sha256: Some(old.clone()),
                        new_sha256: Some(hash.clone()),
                    }),
                    _ => {}
                }
            }
            for (path, hash) in &b.extra_inputs {
                if !current_extra_inputs.contains_key(path) {
                    extra_changes.push(ExtraChange {
                        path: path.clone(),
                        status: "D".to_string(),
                        old_sha256: Some(hash.clone()),
                        new_sha256: None,
                    });
                }
            }
        }
    }
    extra_changes.sort_by(|a, b| a.path.cmp(&b.path));

    let mut changes = PlanChanges {
        commits: Vec::new(),
        files: Vec::new(),
        extra_inputs: extra_changes,
    };
    let mut full_patches: Vec<(String, String)> = Vec::new();
    let mut changed_by_path: BTreeMap<String, FileChange> = BTreeMap::new();
    let mut renames_by_old: BTreeMap<String, FileChange> = BTreeMap::new();

    if status == "incremental" {
        if baseline_oid.is_some() {
            let baseline_tree = baseline_oid
                .and_then(|oid| repo.repo.find_commit(oid).ok())
                .and_then(|c| c.tree().ok())
                .map(|t| t.id());
            let head_tree = Some(repo.head_tree()?.id());
            let (raw_files, diff_warnings) =
                repo.diff_between_trees(baseline_tree, head_tree, true, true)?;
            warnings.extend(diff_warnings);
            for raw in raw_files {
                for path in std::iter::once(&raw.path).chain(raw.old_path.as_ref()) {
                    if !scope_globs.is_match(path) {
                        return Err(Error::usage(format!(
                            "变更文件 `{path}` 不匹配 --scope；增量运行的范围必须包含全部变更文件。"
                        )));
                    }
                }
                let fc = FileChange {
                    status: raw.status,
                    path: raw.path.clone(),
                    old_path: raw.old_path.clone(),
                    similarity: raw.similarity,
                    kind: file_kind(&raw.path).to_string(),
                    additions: raw.additions,
                    deletions: raw.deletions,
                    in_scope: true,
                    patch: String::new(),
                    patch_truncated: false,
                };
                if let Some(old) = &raw.old_path {
                    renames_by_old.insert(old.clone(), fc.clone());
                }
                changed_by_path.insert(raw.path.clone(), fc.clone());
                full_patches.push((raw.path, raw.patch));
                changes.files.push(fc);
            }
            changes.files.sort_by(|a, b| a.path.cmp(&b.path));
        }
    }

    // 提交历史。
    let use_uncovered_commits = status != "incremental" || !uncovered_all.is_empty();
    let (from_oid, target_paths): (Option<Oid>, BTreeSet<String>) = if use_uncovered_commits {
        (None, uncovered_all.iter().map(|f| f.path.clone()).collect())
    } else {
        let mut set = BTreeSet::new();
        for f in &changes.files {
            set.insert(f.path.clone());
            if let Some(old) = &f.old_path {
                set.insert(old.clone());
            }
        }
        (baseline_oid, set)
    };
    let all_commits = if target_paths.is_empty() {
        Vec::new()
    } else {
        repo.collect_commits(from_oid, &target_paths)?
    };
    let history_text = all_commits
        .iter()
        .map(|c| serde_json::to_string(c).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
        + if all_commits.is_empty() { "" } else { "\n" };
    let (limited_commits, commits_truncated) = limit_commits(&all_commits, &opts.limits);
    changes.commits = limited_commits;
    if commits_truncated {
        warnings
            .push("提交列表超过 plan.json 上限，已截断；完整历史见 history.jsonl。".to_string());
    }

    // 未覆盖文件输出与分组。
    let uncovered = build_uncovered(&uncovered_all, &opts.limits);

    let (docs, memory_warnings) = load_memory_docs(&repo.root);
    warnings.extend(memory_warnings);
    let mut seen_ids = BTreeSet::new();
    for doc in &docs {
        if !seen_ids.insert(doc.memory.id.clone()) {
            warnings.push(format!(
                "存在重复的记忆 ID `{}`，请运行 verify 检查。",
                doc.memory.id
            ));
        }
    }

    let next_id = if schema_high {
        // 未来 schema 的 next_id 字段形状未知，不能信任，按现有记忆重新计算。
        next_id_from_docs(&docs)
    } else {
        baseline
            .as_ref()
            .map(|b| b.next_id)
            .unwrap_or_else(|| next_id_from_docs(&docs))
    };
    let plan_head = repo.head_sha.clone();
    let plan_id = plan_id_for(
        &plan_head,
        baseline_head.as_deref(),
        next_id,
        baseline
            .as_ref()
            .map(|b| b.covered.as_slice())
            .unwrap_or(&[]),
        &scope,
        &current_extra_inputs,
    );

    let mut affected = Vec::new();
    let mut mechanical = Vec::new();
    let rebuild_reason = reason.clone();
    for doc in &docs {
        let memory = &doc.memory;
        let mut wheres: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for rename in renames_by_old.values() {
            let old = rename.old_path.as_deref().unwrap_or("");
            let mut where_set = BTreeSet::new();
            for ev in &memory.evidence {
                if matches!(ev.kind.as_str(), "file" | "test" | "doc") {
                    if let Some(path) = ev.path.as_deref() {
                        if crate::util::rewrite_path_reference(path, old, &rename.path).is_some() {
                            where_set.insert(format!("evidence:{}", ev.kind));
                        }
                    }
                }
            }
            for path in &memory.scope.paths {
                if crate::util::rewrite_path_reference(path, old, &rename.path).is_some() {
                    where_set.insert("scope".to_string());
                }
            }
            if !where_set.is_empty() {
                wheres
                    .entry(rename.path.clone())
                    .or_default()
                    .extend(where_set);
            }
        }
        for (to, where_set) in wheres {
            let from = renames_by_old
                .values()
                .find(|r| r.path == to)
                .and_then(|r| r.old_path.clone())
                .unwrap_or_default();
            mechanical.push(MechanicalRename {
                id: memory.id.clone(),
                from,
                to,
                r#where: where_set.into_iter().collect(),
            });
        }

        if rebuild {
            let mut reasons = Vec::new();
            reasons.push(Reason {
                code: "rebuild".to_string(),
                detail: rebuild_reason
                    .clone()
                    .unwrap_or_else(|| "需要重建记忆。".to_string()),
                path: None,
                old_path: None,
                new_path: None,
                similarity: None,
                evidence_kind: None,
            });
            affected.push(AffectedMemory {
                id: memory.id.clone(),
                file: doc.file_rel.clone(),
                status: memory.status.clone(),
                requires_action: true,
                reasons,
                entry: memory.clone(),
                body: render_memory_body(memory),
            });
            continue;
        }

        if !memory.is_current() {
            continue;
        }

        let mut reasons: Vec<Reason> = Vec::new();
        let mut covered_paths: BTreeSet<String> = BTreeSet::new();
        let mut renamed_old_paths: BTreeSet<String> = BTreeSet::new();

        // 改名优先于“已修改/已删除”。
        for ev in &memory.evidence {
            if !matches!(ev.kind.as_str(), "file" | "test" | "doc") {
                continue;
            }
            let Some(path) = ev.path.as_deref() else {
                continue;
            };
            if let Some(rename) = renames_by_old.get(path) {
                renamed_old_paths.insert(path.to_string());
                covered_paths.insert(rename.path.clone());
                reasons.push(Reason {
                    code: "evidence_renamed".to_string(),
                    detail: format!(
                        "{} → {}（相似度 {}%）",
                        path,
                        rename.path,
                        rename.similarity.unwrap_or(0)
                    ),
                    path: Some(rename.path.clone()),
                    old_path: Some(path.to_string()),
                    new_path: Some(rename.path.clone()),
                    similarity: rename.similarity,
                    evidence_kind: Some(ev.kind.clone()),
                });
                continue;
            }
            if let Some(fc) = changed_by_path.get(path) {
                if fc.status == "A" || fc.status == "M" {
                    covered_paths.insert(path.to_string());
                    reasons.push(Reason {
                        code: "evidence_changed".to_string(),
                        detail: if fc.status == "A" {
                            format!("{path} 在 HEAD 中新增")
                        } else {
                            format!("{path} 已修改")
                        },
                        path: Some(fc.path.clone()),
                        old_path: None,
                        new_path: None,
                        similarity: None,
                        evidence_kind: Some(ev.kind.clone()),
                    });
                } else if fc.status == "D" {
                    covered_paths.insert(path.to_string());
                    if memory.status == STATUS_ACTIVE {
                        reasons.push(Reason {
                            code: "evidence_missing".to_string(),
                            detail: format!("{path} 已被删除"),
                            path: Some(path.to_string()),
                            old_path: None,
                            new_path: None,
                            similarity: None,
                            evidence_kind: Some(ev.kind.clone()),
                        });
                    }
                }
            } else if !renamed_old_paths.contains(path)
                && !repo.head_file_exists(path)?
                && memory.status == STATUS_ACTIVE
            {
                covered_paths.insert(path.to_string());
                reasons.push(Reason {
                    code: "evidence_missing".to_string(),
                    detail: format!("{path} 在 HEAD 中不存在"),
                    path: Some(path.to_string()),
                    old_path: None,
                    new_path: None,
                    similarity: None,
                    evidence_kind: Some(ev.kind.clone()),
                });
            }
        }

        // scope 变化（精确路径的改名由机械改写处理；目录 glob 无法改写时要求动作）。
        for fc in &changes.files {
            if fc.status == "R" {
                let Some(old) = fc.old_path.as_deref() else {
                    continue;
                };
                if scope_matches_memory(&memory.scope, old)
                    && !scope_matches_memory(&memory.scope, &fc.path)
                    && !scope_rename_covered(&memory.scope, old, &fc.path)
                {
                    reasons.push(Reason {
                        code: "scope_changed".to_string(),
                        detail: format!(
                            "{old} → {} 不再匹配记忆的适用范围（目录 glob 无法由机械改名更新）",
                            fc.path
                        ),
                        path: Some(fc.path.clone()),
                        old_path: Some(old.to_string()),
                        new_path: Some(fc.path.clone()),
                        similarity: fc.similarity,
                        evidence_kind: None,
                    });
                    covered_paths.insert(fc.path.clone());
                    covered_paths.insert(old.to_string());
                }
                continue;
            }
            if covered_paths.contains(&fc.path) {
                continue;
            }
            if scope_matches_memory(&memory.scope, &fc.path) {
                reasons.push(Reason {
                    code: "scope_changed".to_string(),
                    detail: format!("{} 匹配记忆的适用范围", fc.path),
                    path: Some(fc.path.clone()),
                    old_path: None,
                    new_path: None,
                    similarity: None,
                    evidence_kind: None,
                });
                covered_paths.insert(fc.path.clone());
            }
        }

        // 补充材料。
        for ev in &memory.evidence {
            if !matches!(ev.kind.as_str(), "issue" | "pr" | "session") {
                continue;
            }
            let Some(input) = ev.input.as_deref() else {
                continue;
            };
            if let Some(change) = changes.extra_inputs.iter().find(|c| c.path == input) {
                let (code, detail) = match change.status.as_str() {
                    "A" => ("input_changed", format!("补充材料 `{input}` 新增")),
                    "M" => ("input_changed", format!("补充材料 `{input}` 已修改")),
                    "D" => ("input_missing", format!("补充材料 `{input}` 已移除")),
                    _ => continue,
                };
                reasons.push(Reason {
                    code: code.to_string(),
                    detail,
                    path: Some(input.to_string()),
                    old_path: None,
                    new_path: None,
                    similarity: None,
                    evidence_kind: Some(ev.kind.clone()),
                });
            }
        }

        // commit 不可达（待复核条目不再重复要求动作）。
        if memory.status == STATUS_ACTIVE {
            for ev in &memory.evidence {
                if ev.kind != "commit" {
                    continue;
                }
                let reference = ev.reference.as_deref().unwrap_or("");
                let reachable = repo
                    .resolve_commit_prefix(reference)
                    .map(|oid| repo.commit_reachable_from_head(oid))
                    .unwrap_or(false);
                if !reachable {
                    reasons.push(Reason {
                        code: "commit_unreachable".to_string(),
                        detail: format!("提交 `{reference}` 从 HEAD 不可达"),
                        path: None,
                        old_path: None,
                        new_path: None,
                        similarity: None,
                        evidence_kind: Some("commit".to_string()),
                    });
                }
            }
        }

        if memory.status == STATUS_NEEDS_REVIEW && opts.review_pending {
            reasons.push(Reason {
                code: "pending_review".to_string(),
                detail: "使用 --review-pending 请求复核。".to_string(),
                path: None,
                old_path: None,
                new_path: None,
                similarity: None,
                evidence_kind: None,
            });
        }

        if reasons.is_empty() {
            continue;
        }
        let requires_action = !reasons
            .iter()
            .all(|r| r.code == "evidence_renamed" && r.similarity == Some(100));
        affected.push(AffectedMemory {
            id: memory.id.clone(),
            file: doc.file_rel.clone(),
            status: memory.status.clone(),
            requires_action,
            reasons,
            entry: memory.clone(),
            body: render_memory_body(memory),
        });
    }
    affected.sort_by(|a, b| a.id.cmp(&b.id).then(a.file.cmp(&b.file)));
    mechanical.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then(a.from.cmp(&b.from))
            .then(a.to.cmp(&b.to))
    });

    // 先用最终状态计算出概况，再决定是否 no-change。
    let current_memories = docs.iter().filter(|d| d.memory.is_current()).count();
    let requiring_action = affected.iter().filter(|a| a.requires_action).count();
    let mechanical_only = affected.iter().filter(|a| !a.requires_action).count();
    let affected_current = affected
        .iter()
        .filter(|a| {
            docs.iter()
                .any(|d| d.memory.id == a.id && d.memory.is_current())
        })
        .count();
    let untouched_memories = current_memories.saturating_sub(affected_current);

    if status == "incremental" {
        let needs_action = !changes.files.is_empty()
            || !uncovered_all.is_empty()
            || !changes.extra_inputs.is_empty()
            || affected.iter().any(|a| a.requires_action)
            || requiring_action > 0;
        if !needs_action {
            status = "no-change";
            reason_code = None;
            reason = Some("输入未变化，无需提炼。".to_string());
        } else {
            status = "incremental";
            if !uncovered_all.is_empty() {
                reason_code = Some("uncovered-files".to_string());
                reason = Some(format!("发现 {} 个尚未提炼的文件。", uncovered_all.len()));
            } else if affected
                .iter()
                .any(|a| a.reasons.iter().any(|r| r.code == "pending_review"))
            {
                reason_code = Some("pending-review".to_string());
                reason = Some("存在通过 --review-pending 请求复核的记忆。".to_string());
            } else if !changes.extra_inputs.is_empty() {
                reason_code = Some("input-changed".to_string());
                reason = Some("补充材料发生变化。".to_string());
            } else if !changes.files.is_empty() || !affected.is_empty() {
                reason_code = Some("code-changed".to_string());
                reason = Some("代码或证据发生变化。".to_string());
            } else {
                reason_code = None;
                reason = Some("存在需要处理的变化。".to_string());
            }
        }
    }

    // 记忆索引只包含现行/待复核条目。
    let index = docs
        .iter()
        .filter(|d| d.memory.is_current())
        .map(|d| CompactMemory {
            id: d.memory.id.clone(),
            status: d.memory.status.clone(),
            title: d.memory.title.clone(),
            scope_paths: d.memory.scope.paths.clone(),
            decision: d.memory.decision.clone(),
            rationale_kind: d.memory.rationale.kind.clone(),
            file: d.file_rel.clone(),
        })
        .collect();

    add_symbol_warnings(&repo, &docs, &mechanical, &mut warnings);

    let summary = PlanSummary {
        commits: changes.commits.len(),
        changed_files: changes.files.len(),
        uncovered_files: uncovered.count,
        extra_inputs_changed: changes.extra_inputs.len(),
        current_memories,
        affected_memories: affected.len(),
        requiring_action,
        mechanical_only,
        untouched_memories,
    };

    // 截断 plan.json 中的 patch；diff.patch 保留完整补丁。
    let mut patch_budget = opts.limits.max_patch_bytes;
    let mut any_patch_truncated = false;
    for (path, full) in &full_patches {
        if let Some(fc) = changes.files.iter_mut().find(|f| &f.path == path) {
            let (mut text, mut truncated) = truncate_lines(full, opts.limits.max_patch_lines);
            if text.len() > patch_budget {
                let cut = floor_char_boundary(&text, patch_budget);
                text.truncate(cut);
                truncated = true;
            }
            patch_budget = patch_budget.saturating_sub(text.len());
            if truncated {
                any_patch_truncated = true;
            }
            fc.patch = text;
            fc.patch_truncated = truncated;
        }
    }
    if any_patch_truncated {
        warnings.push(
            "部分文件补丁超过上限，已在 plan.json 中截断；完整补丁见 diff.patch。".to_string(),
        );
    }

    let full_diff = full_patches
        .iter()
        .map(|(_, p)| p.as_str())
        .collect::<String>();

    let plan_file = match opts.out.as_ref() {
        Some(path) if path.is_absolute() => path.clone(),
        Some(path) => std::env::current_dir()
            .map_err(|e| Error::env(format!("无法取得当前目录：{e}")))?
            .join(path),
        None => repo.root.join(WORK_DIR).join("plan.json"),
    };
    let diff_file = repo.root.join(WORK_DIR).join("diff.patch");
    let history_file = repo.root.join(WORK_DIR).join("history.jsonl");
    let entries_file = repo.root.join(WORK_DIR).join("entries.json");

    let baseline_summary = baseline.as_ref().map(|b| {
        let mut summary = BaselineSummary::from_baseline(b);
        if schema_high {
            // 未来 schema 的 next_id 不可信，计划里给出按现有记忆重算的值，
            // apply 会据此分配新 ID。
            summary.next_id = next_id;
        }
        summary
    });
    let plan = Plan {
        schema: PLAN_SCHEMA,
        tool_version: TOOL_VERSION.to_string(),
        plan_id,
        generated_at: now_rfc3339(),
        repo_root: repo.root.to_string_lossy().to_string(),
        status: status.to_string(),
        reason_code,
        reason,
        head: plan_head.clone(),
        head_short: short_sha(&plan_head),
        baseline: baseline_summary,
        recovered,
        scope,
        extra_inputs: current_extra_inputs,
        warnings,
        summary,
        changes,
        uncovered,
        memories: PlanMemories {
            state_digest,
            index,
            affected,
            mechanical,
        },
        artifacts: Artifacts {
            plan_file: plan_file.to_string_lossy().to_string(),
            diff_patch: diff_file.to_string_lossy().to_string(),
            history: history_file.to_string_lossy().to_string(),
        },
        next: PlanNext {
            entries_file: entries_file.to_string_lossy().to_string(),
        },
    };

    let plan_json = serde_json::to_vec_pretty(&plan)?;
    atomic_write(&diff_file, full_diff.as_bytes())?;
    atomic_write(&history_file, history_text.as_bytes())?;
    atomic_write(&plan_file, &plan_json)?;
    Ok(plan)
}

fn limit_commits(commits: &[CommitInfo], limits: &PlanLimits) -> (Vec<CommitInfo>, bool) {
    let mut out = Vec::new();
    let mut bytes = 0usize;
    for commit in commits {
        let size = commit.subject.len() + commit.body.len();
        if out.len() >= limits.max_commits || bytes + size > limits.max_commit_message_bytes {
            return (out, true);
        }
        bytes += size;
        out.push(commit.clone());
    }
    (out, false)
}

fn truncate_lines(text: &str, max_lines: usize) -> (String, bool) {
    if max_lines == 0 {
        return (String::new(), !text.is_empty());
    }
    let mut out = String::new();
    let mut lines = 0usize;
    for part in text.split_inclusive('\n') {
        if lines >= max_lines {
            return (out, true);
        }
        out.push_str(part);
        lines += 1;
    }
    let truncated = lines > max_lines;
    (out, truncated)
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn scope_matches_memory(scope: &Scope, path: &str) -> bool {
    match PathGlobs::new(&scope.paths) {
        Ok(globs) => globs.is_match(path),
        Err(_) => false,
    }
}

/// 改名后不再匹配的 scope 模式是否全部能由机械改名更新为 `new_path`。
/// 精确文件路径可以；目录 glob（如 `src/old/**`）不可以。
fn scope_rename_covered(scope: &Scope, old_path: &str, new_path: &str) -> bool {
    let mut stale = 0usize;
    for pattern in &scope.paths {
        let Ok(globs) = PathGlobs::new(std::slice::from_ref(pattern)) else {
            return false;
        };
        if !globs.is_match(old_path) || globs.is_match(new_path) {
            continue;
        }
        stale += 1;
        if crate::util::rewrite_path_reference(pattern, old_path, new_path).is_none() {
            return false;
        }
    }
    stale > 0
}

fn next_id_from_docs(docs: &[MemoryDoc]) -> u32 {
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
}

fn build_uncovered(files: &[&crate::repo::HeadFile], limits: &PlanLimits) -> Uncovered {
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    for f in files {
        *by_kind.entry(f.kind.clone()).or_insert(0) += 1;
    }
    let truncated = files.len() > limits.max_uncovered_files;
    let shown = files
        .iter()
        .take(limits.max_uncovered_files)
        .map(|f| UncoveredFile {
            path: f.path.clone(),
            kind: f.kind.clone(),
            bytes: f.bytes,
        })
        .collect();
    let tuples: Vec<(String, usize)> = files.iter().map(|f| (f.path.clone(), f.bytes)).collect();
    let work_units = build_work_units(&tuples);
    Uncovered {
        count: files.len(),
        by_kind,
        files: shown,
        truncated,
        work_units,
    }
}

fn build_work_units(files: &[(String, usize)]) -> Vec<WorkUnit> {
    if files.is_empty() {
        return Vec::new();
    }
    let mut units = Vec::new();
    split_units("", files, &mut units);
    units.sort_by(|a, b| a.scope.cmp(&b.scope));
    units
}

fn split_units(prefix: &str, files: &[(String, usize)], units: &mut Vec<WorkUnit>) {
    let total_bytes: usize = files.iter().map(|(_, b)| *b).sum();
    if files.len() <= 150 && total_bytes <= 400 * 1024 {
        units.push(WorkUnit {
            scope: if prefix.is_empty() {
                "**".to_string()
            } else {
                format!("{prefix}/**")
            },
            files: files.len(),
            bytes: total_bytes,
        });
        return;
    }
    let prefix_with_slash = if prefix.is_empty() {
        String::new()
    } else {
        format!("{prefix}/")
    };
    let mut direct: Vec<(String, usize)> = Vec::new();
    let mut groups: BTreeMap<String, Vec<(String, usize)>> = BTreeMap::new();
    for (path, bytes) in files {
        let rest = path.strip_prefix(&prefix_with_slash).unwrap_or(path);
        match rest.split_once('/') {
            Some((dir, _)) => groups
                .entry(dir.to_string())
                .or_default()
                .push((path.clone(), *bytes)),
            None => direct.push((path.clone(), *bytes)),
        }
    }
    if !direct.is_empty() {
        let direct_bytes: usize = direct.iter().map(|(_, b)| *b).sum();
        if direct.len() > 150 || direct_bytes > 400 * 1024 {
            for (path, bytes) in &direct {
                units.push(WorkUnit {
                    scope: path.clone(),
                    files: 1,
                    bytes: *bytes,
                });
            }
        } else {
            units.push(WorkUnit {
                scope: if prefix.is_empty() {
                    "*".to_string()
                } else {
                    format!("{prefix}/*")
                },
                files: direct.len(),
                bytes: direct_bytes,
            });
        }
    }
    if groups.is_empty() && direct.is_empty() {
        let total_bytes: usize = files.iter().map(|(_, b)| *b).sum();
        units.push(WorkUnit {
            scope: if prefix.is_empty() {
                "**".to_string()
            } else {
                format!("{prefix}/**")
            },
            files: files.len(),
            bytes: total_bytes,
        });
        return;
    }
    for (dir, group) in groups {
        let child = if prefix.is_empty() {
            dir
        } else {
            format!("{prefix}/{dir}")
        };
        split_units(&child, &group, units);
    }
}

fn add_symbol_warnings(
    repo: &Repo,
    docs: &[MemoryDoc],
    mechanical: &[MechanicalRename],
    warnings: &mut Vec<String>,
) {
    if docs.is_empty() {
        return;
    }
    let Ok((files, _)) = repo.list_head_files() else {
        return;
    };
    for doc in docs {
        if doc.memory.scope.symbols.is_empty() {
            continue;
        }
        // 符号检查必须针对机械改名后的 scope，否则改名后的文件会被误判为不存在。
        let mut effective_paths = doc.memory.scope.paths.clone();
        for rename in mechanical.iter().filter(|r| r.id == doc.memory.id) {
            for path in &mut effective_paths {
                if let Some(rewritten) =
                    crate::util::rewrite_path_reference(path, &rename.from, &rename.to)
                {
                    *path = rewritten;
                }
            }
        }
        let Ok(globs) = PathGlobs::new(&effective_paths) else {
            continue;
        };
        let mut texts: Vec<String> = Vec::new();
        for file in &files {
            if !globs.is_match(&file.path) {
                continue;
            }
            if let Ok(Some(text)) = repo.read_head_text_lossy(&file.path) {
                texts.push(text);
            }
        }
        for symbol in &doc.memory.scope.symbols {
            if !symbol_found(symbol, &texts) {
                warnings.push(format!(
                    "记忆 {} 的符号 `{symbol}` 在适用范围文件中找不到。",
                    doc.memory.id
                ));
            }
        }
    }
}
