use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::util::{sha256_hex, short_sha};

pub const STATE_DIR: &str = ".claude/repository-to-memory";
pub const MEMORY_DIR: &str = ".claude/repository-to-memory/memory";
pub const INPUTS_DIR: &str = ".claude/repository-to-memory/inputs";
pub const WORK_DIR: &str = ".claude/repository-to-memory/work";
pub const BASELINE_FILE: &str = ".claude/repository-to-memory/baseline.json";
pub const RULES_DIR: &str = ".claude/rules";
pub const ENTRY_RULE: &str = ".claude/rules/repository-to-memory.md";
pub const RULE_PREFIX: &str = "r2m-";
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PLAN_SCHEMA: u32 = 1;
pub const BASELINE_SCHEMA: u32 = 1;

pub const ENTRY_RULE_CONTENT: &str = "# 设计理据记忆\n\n本仓库的设计决策记忆保存在 `.claude/repository-to-memory/memory/`（索引：`index.md`）。\n每条记忆记录一项\"看似合理、却会破坏既有约束\"的改动、它的后果和证据。\n\n- 评审或修改代码时，本目录下的 `r2m-*.md` 会按文件路径自动加载，先读到的规则给出该范围的现行决策。\n- 标为\"推断\"的理由不是已记录的事实；标为\"待复核\"的条目在引用前先核实。\n- 记忆由 `/repository-to-memory` 维护，请勿手改。\n";

pub const STATUS_ACTIVE: &str = "active";
pub const STATUS_NEEDS_REVIEW: &str = "needs_review";
pub const STATUS_SUPERSEDED: &str = "superseded";
pub const STATUS_RETIRED: &str = "retired";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Baseline {
    pub schema: u32,
    pub head: String,
    #[serde(default)]
    pub covered: Vec<String>,
    #[serde(default)]
    pub extra_inputs: BTreeMap<String, String>,
    pub next_id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BaselineSummary {
    pub head: String,
    pub head_short: String,
    pub covered: Vec<String>,
    #[serde(default)]
    pub extra_inputs: BTreeMap<String, String>,
    pub next_id: u32,
}

impl BaselineSummary {
    pub fn from_baseline(b: &Baseline) -> Self {
        Self {
            head: b.head.clone(),
            head_short: short_sha(&b.head),
            covered: b.covered.clone(),
            extra_inputs: b.extra_inputs.clone(),
            next_id: b.next_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct Scope {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rationale {
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub basis: Vec<String>,
    /// 引文实际出现在哪些证据项中（`evidence` 的下标，按证据顺序）。
    /// 由 apply 校验时计算，渲染理由出处时只归属这些证据项。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quote_evidence: Vec<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Evidence {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Evidence {
    pub fn location_label(&self) -> String {
        match self.kind.as_str() {
            "commit" => self.reference.as_deref().map(short_sha).unwrap_or_default(),
            "test" => match (self.path.as_deref(), self.symbol.as_deref()) {
                (Some(p), Some(s)) => format!("{p}::{s}"),
                (Some(p), None) => p.to_string(),
                _ => String::new(),
            },
            "file" | "doc" => match (self.path.as_deref(), self.lines.as_deref()) {
                (Some(p), Some(l)) => format!("{p}:{l}"),
                (Some(p), None) => p.to_string(),
                _ => String::new(),
            },
            "issue" => match (self.reference.as_deref(), self.input.as_deref()) {
                (Some(r), Some(i)) => format!("{r}（`{i}`）"),
                (Some(r), None) => r.to_string(),
                _ => String::new(),
            },
            "pr" => match (self.reference.as_deref(), self.input.as_deref()) {
                (Some(r), Some(i)) => format!("{r}（`{i}`）"),
                (Some(r), None) => r.to_string(),
                _ => String::new(),
            },
            "session" => match (self.reference.as_deref(), self.input.as_deref()) {
                (Some(r), Some(i)) => format!("{r}（`{i}`）"),
                (Some(r), None) => r.to_string(),
                _ => String::new(),
            },
            _ => self.path.clone().unwrap_or_default(),
        }
    }

    pub fn citation_label(&self) -> String {
        match self.kind.as_str() {
            "commit" => format!(
                "提交 {}",
                self.reference.as_deref().map(short_sha).unwrap_or_default()
            ),
            "doc" => format!("文档 {}", self.path.as_deref().unwrap_or("")),
            "issue" => format!(
                "Issue {}{}",
                self.reference.as_deref().unwrap_or(""),
                self.input
                    .as_ref()
                    .map(|i| format!("（`{i}`）"))
                    .unwrap_or_default()
            ),
            "pr" => format!(
                "PR {}{}",
                self.reference.as_deref().unwrap_or(""),
                self.input
                    .as_ref()
                    .map(|i| format!("（`{i}`）"))
                    .unwrap_or_default()
            ),
            "session" => format!(
                "会话 {}{}",
                self.reference.as_deref().unwrap_or(""),
                self.input
                    .as_ref()
                    .map(|i| format!("（`{i}`）"))
                    .unwrap_or_default()
            ),
            "test" => match (self.path.as_deref(), self.symbol.as_deref()) {
                (Some(p), Some(s)) => format!("{p}::{s}"),
                (Some(p), None) => p.to_string(),
                _ => String::new(),
            },
            "file" => match (self.path.as_deref(), self.lines.as_deref()) {
                (Some(p), Some(l)) => format!("{p}:{l}"),
                (Some(p), None) => p.to_string(),
                _ => String::new(),
            },
            _ => self.path.clone().unwrap_or_default(),
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind.as_str() {
            "commit" => "提交",
            "test" => "测试",
            "file" => "实现",
            "doc" => "文档",
            "issue" => "Issue",
            "pr" => "PR",
            "session" => "会话",
            _ => "证据",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    #[serde(default)]
    pub slug: String,
    pub title: String,
    pub status: String,
    pub scope: Scope,
    pub decision: String,
    pub rationale: Rationale,
    pub consequence: String,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub review_note: Option<String>,
    pub baseline: String,
    /// entries.json 提供的补充说明。它只出现在正文中，不属于 frontmatter。
    #[serde(skip)]
    pub details: Option<String>,
}

impl Memory {
    pub fn is_current(&self) -> bool {
        self.status == STATUS_ACTIVE || self.status == STATUS_NEEDS_REVIEW
    }

    pub fn status_label(&self) -> &'static str {
        status_label(&self.status)
    }

    pub fn rationale_label(&self, markdown_commit: bool) -> String {
        if self.rationale.kind == "inferred" {
            return if markdown_commit {
                "推断".to_string()
            } else {
                "推断（仅由实现推导）".to_string()
            };
        }
        let labels: Vec<String> = self
            .quote_sources()
            .iter()
            .map(|ev| {
                if ev.kind == "commit" {
                    let sha = short_sha(ev.reference.as_deref().unwrap_or(""));
                    if markdown_commit {
                        format!("提交 `{sha}`")
                    } else {
                        format!("提交 {sha}")
                    }
                } else {
                    ev.citation_label()
                }
            })
            .collect();
        if labels.is_empty() {
            "已记录".to_string()
        } else {
            format!("已记录（{}）", labels.join("；"))
        }
    }

    /// 引文实际来源的证据项（按 `evidence` 顺序）。新记忆使用 apply 写入的
    /// `rationale.quote_evidence`；旧记忆没有该字段时回退到第一条 basis 匹配的证据。
    pub fn quote_sources(&self) -> Vec<&Evidence> {
        if self.rationale.kind != "recorded" {
            return Vec::new();
        }
        if !self.rationale.quote_evidence.is_empty() {
            let out: Vec<&Evidence> = self
                .rationale
                .quote_evidence
                .iter()
                .filter_map(|idx| self.evidence.get(*idx))
                .collect();
            if !out.is_empty() {
                return out;
            }
        }
        self.evidence
            .iter()
            .filter(|ev| self.rationale.basis.iter().any(|b| b == &ev.kind))
            .take(1)
            .collect()
    }

    pub fn memory_file_rel(&self) -> String {
        crate::util::memory_rel_path(&self.id, &self.slug)
    }

    pub fn details_for_body(&self) -> Option<&str> {
        self.details.as_deref().filter(|d| !d.trim().is_empty())
    }
}

pub fn status_label(status: &str) -> &'static str {
    match status {
        STATUS_ACTIVE => "现行",
        STATUS_NEEDS_REVIEW => "待复核",
        STATUS_SUPERSEDED => "已替代",
        STATUS_RETIRED => "已停用",
        _ => "未知",
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryDoc {
    pub memory: Memory,
    pub file_rel: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EntriesFile {
    pub schema: u32,
    #[serde(default)]
    pub plan_id: Option<String>,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Entry {
    pub action: String,
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub scope: Option<Scope>,
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default)]
    pub rationale: Option<Rationale>,
    #[serde(default)]
    pub consequence: Option<String>,
    #[serde(default)]
    pub evidence: Option<Vec<Evidence>>,
    #[serde(default)]
    pub details: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recovered {
    pub from: Option<String>,
    pub to: String,
    pub ops: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlanSummary {
    pub commits: usize,
    pub changed_files: usize,
    pub uncovered_files: usize,
    pub extra_inputs_changed: usize,
    pub current_memories: usize,
    pub affected_memories: usize,
    pub requiring_action: usize,
    pub mechanical_only: usize,
    pub untouched_memories: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitInfo {
    pub sha: String,
    pub short: String,
    pub author: String,
    pub date: String,
    pub subject: String,
    pub body: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChange {
    pub status: String,
    pub path: String,
    pub old_path: Option<String>,
    pub similarity: Option<u16>,
    pub kind: String,
    pub additions: usize,
    pub deletions: usize,
    pub in_scope: bool,
    pub patch: String,
    pub patch_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtraChange {
    pub path: String,
    pub status: String,
    pub old_sha256: Option<String>,
    pub new_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlanChanges {
    pub commits: Vec<CommitInfo>,
    pub files: Vec<FileChange>,
    pub extra_inputs: Vec<ExtraChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UncoveredFile {
    pub path: String,
    pub kind: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkUnit {
    pub scope: String,
    pub files: usize,
    pub bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Uncovered {
    pub count: usize,
    pub by_kind: BTreeMap<String, usize>,
    pub files: Vec<UncoveredFile>,
    pub truncated: bool,
    pub work_units: Vec<WorkUnit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactMemory {
    pub id: String,
    pub status: String,
    pub title: String,
    pub scope_paths: Vec<String>,
    pub decision: String,
    pub rationale_kind: String,
    pub file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reason {
    pub code: String,
    pub detail: String,
    pub path: Option<String>,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub similarity: Option<u16>,
    pub evidence_kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AffectedMemory {
    pub id: String,
    pub file: String,
    pub status: String,
    pub requires_action: bool,
    pub reasons: Vec<Reason>,
    pub entry: Memory,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MechanicalRename {
    pub id: String,
    pub from: String,
    pub to: String,
    pub r#where: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlanMemories {
    /// 生成计划时 `memory/` 下全部记忆文件的状态摘要，`apply` 据此判断计划是否过期。
    #[serde(default)]
    pub state_digest: String,
    pub index: Vec<CompactMemory>,
    pub affected: Vec<AffectedMemory>,
    pub mechanical: Vec<MechanicalRename>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifacts {
    pub plan_file: String,
    pub diff_patch: String,
    pub history: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanNext {
    pub entries_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub schema: u32,
    pub tool_version: String,
    pub plan_id: String,
    pub generated_at: String,
    pub repo_root: String,
    pub status: String,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub head: String,
    pub head_short: String,
    pub baseline: Option<BaselineSummary>,
    pub recovered: Option<Recovered>,
    pub scope: Vec<String>,
    pub extra_inputs: BTreeMap<String, String>,
    pub warnings: Vec<String>,
    pub summary: PlanSummary,
    pub changes: PlanChanges,
    pub uncovered: Uncovered,
    pub memories: PlanMemories,
    pub artifacts: Artifacts,
    pub next: PlanNext,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BaselineChange {
    pub from: Option<String>,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ApplyEntryCounts {
    pub total: usize,
    pub created: usize,
    pub revised: usize,
    pub confirmed: usize,
    pub needs_review: usize,
    pub superseded: usize,
    pub retired: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ApplyWriteCounts {
    pub memory_files_written: usize,
    pub memory_files_deleted: usize,
    pub derived_files_written: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoNeedsReview {
    pub id: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyOutput {
    pub status: String,
    pub baseline: BaselineChange,
    pub entries: ApplyEntryCounts,
    pub writes: ApplyWriteCounts,
    pub mechanical_renames: Vec<MechanicalRename>,
    pub auto_needs_review: Vec<AutoNeedsReview>,
    pub untouched_memories: usize,
    pub recovered: Option<Recovered>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoverOutput {
    pub status: String,
    pub recovered: Option<Recovered>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusBaseline {
    pub head: String,
    pub head_short: String,
    pub covered: Vec<String>,
    pub next_id: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusOutput {
    pub status: String,
    pub repo_root: String,
    pub head: String,
    pub head_short: String,
    pub baseline: Option<StatusBaseline>,
    pub current_memories: usize,
    pub pending_review: usize,
    pub uncovered_files: usize,
    pub interrupted_commit: bool,
    pub dirty: bool,
    pub recovered: Option<Recovered>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyOutput {
    pub ok: bool,
    pub checked: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn plan_id_for(
    head: &str,
    baseline_head: Option<&str>,
    next_id: u32,
    covered: &[String],
    scope: &[String],
    extra_inputs: &BTreeMap<String, String>,
) -> String {
    let value = serde_json::json!({
        "head": head,
        "baseline_head": baseline_head,
        "next_id": next_id,
        "covered": covered,
        "scope": scope,
        "extra_inputs": extra_inputs,
    });
    let text = serde_json::to_string(&value).unwrap_or_default();
    sha256_hex(text.as_bytes())[..16].to_string()
}

pub fn parse_memory_content(content: &str) -> std::result::Result<Memory, String> {
    let normalized = content.strip_prefix('\u{feff}').unwrap_or(content);
    let after_first = if let Some(rest) = normalized.strip_prefix("---\n") {
        rest
    } else if let Some(rest) = normalized.strip_prefix("---\r\n") {
        rest
    } else {
        return Err("缺少 YAML frontmatter 起始行 `---`".to_string());
    };
    let mut yaml_end = None;
    let mut offset = 0usize;
    for line in after_first.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" {
            yaml_end = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let (yaml_end_start, body_start) =
        yaml_end.ok_or_else(|| "YAML frontmatter 缺少结束行 `---`".to_string())?;
    let yaml = &after_first[..yaml_end_start];
    let body = &after_first[body_start..];
    let memory: Memory =
        serde_yaml_ng::from_str(yaml).map_err(|e| format!("YAML 解析失败：{e}"))?;
    if memory.title.trim().is_empty() {
        return Err("title 为空".to_string());
    }
    if memory.id.trim().is_empty() {
        return Err("id 为空".to_string());
    }
    if !matches!(
        memory.status.as_str(),
        STATUS_ACTIVE | STATUS_NEEDS_REVIEW | STATUS_SUPERSEDED | STATUS_RETIRED
    ) {
        return Err(format!("未知状态 `{}`", memory.status));
    }
    if !body.trim_start().starts_with('#') {
        return Err("正文缺少一级标题".to_string());
    }
    let mut memory = memory;
    if let Some(pos) = body.find("## 补充说明") {
        let rest = &body[pos + "## 补充说明".len()..];
        let rest = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
            .unwrap_or(rest);
        let details = rest.trim();
        if !details.is_empty() {
            memory.details = Some(details.to_string());
        }
    }
    Ok(memory)
}
