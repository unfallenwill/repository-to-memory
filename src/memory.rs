use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::{Error, Result, io_context};
use crate::model::parse_memory_content;
use crate::model::{
    ENTRY_RULE, ENTRY_RULE_CONTENT, MEMORY_DIR, Memory, MemoryDoc, RULES_DIR, STATUS_ACTIVE,
    STATUS_NEEDS_REVIEW, STATUS_RETIRED, STATUS_SUPERSEDED,
};
use crate::util::{
    markdown_cell, markdown_inline_code, norm_ws, rule_rel_path, sha256_hex, short_sha,
};

pub fn load_memory_docs(repo_root: &Path) -> (Vec<MemoryDoc>, Vec<String>) {
    let dir = repo_root.join(MEMORY_DIR);
    let mut docs = Vec::new();
    let mut warnings = Vec::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (docs, warnings),
        Err(e) => {
            warnings.push(format!("无法读取记忆目录 {}：{e}", dir.display()));
            return (docs, warnings);
        }
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            warnings.push("记忆目录中存在非 UTF-8 文件名，已跳过".to_string());
            continue;
        };
        if name == "index.md" || !name.ends_with(".md") {
            continue;
        }
        paths.push((name.to_string(), path));
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path) in paths {
        match fs::read(&path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => match parse_memory_content(&text) {
                    Ok(memory) => docs.push(MemoryDoc {
                        memory,
                        file_rel: format!("{MEMORY_DIR}/{name}"),
                    }),
                    Err(err) => {
                        warnings.push(format!("记忆文件 `{MEMORY_DIR}/{name}` 无法解析：{err}"))
                    }
                },
                Err(_) => {
                    warnings.push(format!("记忆文件 `{MEMORY_DIR}/{name}` 不是 UTF-8，已跳过"))
                }
            },
            Err(e) => warnings.push(format!("记忆文件 `{MEMORY_DIR}/{name}` 无法读取：{e}")),
        }
    }
    docs.sort_by(|a, b| {
        a.memory
            .id
            .cmp(&b.memory.id)
            .then(a.file_rel.cmp(&b.file_rel))
    });
    (docs, warnings)
}

/// `memory/` 下全部记忆文件（`*.md`，不含 `index.md`）的状态摘要：
/// 按文件名排序后对 `(文件名, 内容 sha256)` 数组的规范化 JSON 求 sha256。
/// plan 写入该摘要，apply 在恢复后重算并比对，以识别计划生成后的记忆改动。
pub fn memory_state_digest(repo_root: &Path) -> Result<String> {
    let dir = repo_root.join(MEMORY_DIR);
    let mut entries: Vec<(String, String)> = Vec::new();
    match fs::read_dir(&dir) {
        Ok(list) => {
            for entry in list {
                let entry = entry.map_err(|e| io_context(&dir, "读取目录项", e))?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if name == "index.md" || !name.ends_with(".md") {
                    continue;
                }
                let bytes = fs::read(&path).map_err(|e| io_context(&path, "读取记忆文件", e))?;
                entries.push((name.to_string(), sha256_hex(&bytes)));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_context(&dir, "读取记忆目录", e)),
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical = serde_json::to_vec(&entries)?;
    Ok(sha256_hex(&canonical))
}

pub fn load_memory_docs_strict(repo_root: &Path) -> Result<Vec<MemoryDoc>> {
    let dir = repo_root.join(MEMORY_DIR);
    let mut docs = Vec::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(docs),
        Err(e) => return Err(io_context(&dir, "读取记忆目录", e)),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| io_context(&dir, "读取目录项", e))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str()).ok_or_else(|| {
            Error::env(format!("记忆目录存在非 UTF-8 文件名：{}", path.display()))
        })?;
        if name == "index.md" || !name.ends_with(".md") {
            continue;
        }
        paths.push((name.to_string(), path));
    }
    paths.sort();
    for (name, path) in paths {
        let text = crate::util::read_to_string(&path)?;
        let memory = parse_memory_content(&text).map_err(|e| {
            Error::validation(format!("记忆文件 `{MEMORY_DIR}/{name}` 无法解析：{e}"))
        })?;
        docs.push(MemoryDoc {
            memory,
            file_rel: format!("{MEMORY_DIR}/{name}"),
        });
    }
    Ok(docs)
}

pub fn render_memory_file(memory: &Memory) -> Result<String> {
    let yaml = serde_yaml_ng::to_string(memory)?;
    let yaml = yaml.trim_end_matches('\n');
    Ok(format!(
        "---\n{yaml}\n---\n\n{}",
        render_memory_body(memory)
    ))
}

pub fn render_memory_body(memory: &Memory) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", memory.title));
    out.push_str(
        "> 由 repository-to-memory 生成，请勿手改。修订请运行 `/repository-to-memory`。\n\n",
    );
    out.push_str(&format!("- 状态：{}\n", memory.status_label()));
    out.push_str(&format!("- 理由依据：{}\n", memory.rationale_label(false)));
    out.push_str(&format!("- 基线：{}\n\n", short_sha(&memory.baseline)));

    out.push_str("## 适用范围\n\n");
    let paths = memory
        .scope
        .paths
        .iter()
        .map(|p| format!("`{p}`"))
        .collect::<Vec<_>>()
        .join("、");
    out.push_str(&paths);
    if !memory.scope.symbols.is_empty() {
        let symbols = memory
            .scope
            .symbols
            .iter()
            .map(|s| format!("`{s}`"))
            .collect::<Vec<_>>()
            .join("、");
        out.push_str(&format!("；{symbols}"));
    }
    out.push_str("\n\n");

    out.push_str("## 设计决策\n\n");
    out.push_str(memory.decision.trim());
    out.push_str("\n\n");

    let title = if memory.rationale.kind == "recorded" {
        "## 理由（已记录）"
    } else {
        "## 理由（推断）"
    };
    out.push_str(title);
    out.push_str("\n\n");
    out.push_str(memory.rationale.text.trim());
    out.push('\n');
    if memory.rationale.kind == "recorded" {
        if let Some(quote) = memory.rationale.quote.as_deref() {
            let labels: Vec<String> = memory
                .quote_sources()
                .iter()
                .map(|ev| ev.citation_label())
                .collect();
            if !labels.is_empty() {
                let quote = quote.replace('\n', " ");
                out.push_str(&format!(
                    "\n> 原文依据：「{}」（{}）\n",
                    quote,
                    labels.join("；")
                ));
            }
        }
    }
    out.push('\n');

    out.push_str("## 误改后果\n\n");
    out.push_str(memory.consequence.trim());
    out.push_str("\n\n");

    out.push_str("## 证据\n\n");
    out.push_str("| 类型 | 位置 | 说明 |\n");
    out.push_str("| --- | --- | --- |\n");
    for ev in &memory.evidence {
        out.push_str(&format!(
            "| {} | {} | {} |\n",
            ev.kind_label(),
            markdown_cell(&markdown_inline_code(&ev.location_label())),
            markdown_cell(ev.note.as_deref().unwrap_or(""))
        ));
    }

    if let Some(details) = memory.details_for_body() {
        out.push_str("\n## 补充说明\n\n");
        out.push_str(details.trim());
        out.push('\n');
    }
    out
}

pub fn render_index(memories: &[Memory], baseline_head: &str) -> String {
    let active: Vec<&Memory> = memories
        .iter()
        .filter(|m| m.status == STATUS_ACTIVE)
        .collect();
    let review: Vec<&Memory> = memories
        .iter()
        .filter(|m| m.status == STATUS_NEEDS_REVIEW)
        .collect();
    let archived: Vec<&Memory> = memories
        .iter()
        .filter(|m| m.status == STATUS_SUPERSEDED || m.status == STATUS_RETIRED)
        .collect();

    let mut out = String::new();
    out.push_str("# 设计理据记忆索引\n\n");
    out.push_str(
        "> 由 repository-to-memory 生成，请勿手改。修订请运行 `/repository-to-memory`。\n\n",
    );
    out.push_str(&format!("- 基线：`{}`\n", short_sha(baseline_head)));
    out.push_str(&format!(
        "- 概览：现行 {} 条，待复核 {} 条，已替代 {} 条，已停用 {} 条\n\n",
        active.len(),
        review.len(),
        memories
            .iter()
            .filter(|m| m.status == STATUS_SUPERSEDED)
            .count(),
        memories
            .iter()
            .filter(|m| m.status == STATUS_RETIRED)
            .count()
    ));

    out.push_str("## 现行记忆\n\n");
    out.push_str("| ID | 适用范围 | 设计决策 | 理由依据 | 状态 |\n");
    out.push_str("| --- | --- | --- | --- | --- |\n");
    if active.is_empty() {
        out.push_str("| （无） |  |  |  |  |\n");
    }
    for m in active {
        out.push_str(&format!(
            "| [{}]({}) | {} | {} | {} | {} |\n",
            m.id,
            m.memory_file_rel().rsplit('/').next().unwrap_or(""),
            markdown_cell(&scope_summary(m)),
            markdown_cell(&m.decision),
            if m.rationale.kind == "recorded" {
                "已记录"
            } else {
                "推断"
            },
            m.status_label()
        ));
    }

    out.push_str("\n## 待复核\n\n");
    out.push_str("| ID | 适用范围 | 设计决策 | 理由依据 | 状态 | 待复核原因 |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- |\n");
    if review.is_empty() {
        out.push_str("| （无） |  |  |  |  |  |\n");
    }
    for m in review {
        out.push_str(&format!(
            "| [{}]({}) | {} | {} | {} | {} | {} |\n",
            m.id,
            m.memory_file_rel().rsplit('/').next().unwrap_or(""),
            markdown_cell(&scope_summary(m)),
            markdown_cell(&m.decision),
            if m.rationale.kind == "recorded" {
                "已记录"
            } else {
                "推断"
            },
            m.status_label(),
            markdown_cell(m.review_note.as_deref().unwrap_or(""))
        ));
    }

    out.push_str("\n## 已替代 / 已停用\n\n");
    out.push_str("| ID | 原决策 | 替代者 | 状态 |\n");
    out.push_str("| --- | --- | --- | --- |\n");
    if archived.is_empty() {
        out.push_str("| （无） |  |  |  |\n");
    }
    for m in archived {
        let replacement = m
            .superseded_by
            .as_deref()
            .map(|id| {
                let filename = memories
                    .iter()
                    .find(|target| target.id == id)
                    .map(|target| target.memory_file_rel())
                    .unwrap_or_else(|| format!("{id}.md"))
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .to_string();
                format!("[{id}]({filename})")
            })
            .unwrap_or_else(|| "—".to_string());
        out.push_str(&format!(
            "| [{}]({}) | {} | {} | {} |\n",
            m.id,
            m.memory_file_rel().rsplit('/').next().unwrap_or(""),
            markdown_cell(&m.decision),
            replacement,
            m.status_label()
        ));
    }
    out
}

fn scope_summary(memory: &Memory) -> String {
    memory
        .scope
        .paths
        .iter()
        .map(|p| format!("`{p}`"))
        .collect::<Vec<_>>()
        .join("、")
}

pub fn render_rule(memory: &Memory) -> String {
    let mut out = String::new();
    out.push_str("---\npaths:\n");
    for path in &memory.scope.paths {
        out.push_str(&format!(
            "  - {}\n",
            serde_json::to_string(path).unwrap_or_else(|_| "\"\"".to_string())
        ));
    }
    out.push_str("---\n");
    out.push_str(&format!(
        "# 设计理据记忆 {}：{}\n\n",
        memory.id,
        norm_ws(&memory.title)
    ));
    out.push_str(&format!("- 决策：{}\n", norm_ws(&memory.decision)));
    out.push_str(&format!("- 误改后果：{}\n", norm_ws(&memory.consequence)));
    out.push_str(&format!("- 理由：{}\n", memory.rationale_label(true)));
    let evidence = memory
        .evidence
        .iter()
        .map(|ev| {
            format!(
                "{} {}",
                ev.kind_label(),
                markdown_inline_code(&ev.location_label())
            )
        })
        .collect::<Vec<_>>()
        .join("；");
    out.push_str(&format!("- 证据：{}\n", evidence));
    out.push_str(&format!(
        "- 详情：{}\n",
        markdown_inline_code(&memory.memory_file_rel())
    ));
    if memory.status == STATUS_NEEDS_REVIEW {
        out.push_str(&format!(
            "- ⚠ 待复核：{}\n",
            memory
                .review_note
                .as_deref()
                .unwrap_or("依据已变化，请先核实")
        ));
    }
    out
}

/// 全部现行/待复核规则文件，以及固定入口规则。
pub fn desired_rules(memories: &[Memory]) -> BTreeMap<String, Vec<u8>> {
    let mut map = BTreeMap::new();
    map.insert(
        ENTRY_RULE.to_string(),
        ENTRY_RULE_CONTENT.as_bytes().to_vec(),
    );
    for memory in memories {
        if memory.is_current() {
            map.insert(rule_rel_path(&memory.id), render_rule(memory).into_bytes());
        }
    }
    map
}

pub fn existing_rule_files(repo_root: &Path) -> Result<Vec<String>> {
    let dir = repo_root.join(RULES_DIR);
    let mut out = Vec::new();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(io_context(&dir, "读取 rules 目录", e)),
    };
    for entry in entries {
        let entry = entry.map_err(|e| io_context(&dir, "读取 rules 目录项", e))?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with("r2m-") && name.ends_with(".md") {
            out.push(format!("{RULES_DIR}/{name}"));
        }
    }
    out.sort();
    Ok(out)
}
