use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result, io_context};
use crate::model::{ENTRY_RULE, RULE_PREFIX, RULES_DIR, STATE_DIR};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn norm_ws(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

pub fn char_len(input: &str) -> usize {
    input.chars().count()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub fn sha256_label(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}

pub fn is_hex_prefix(value: &str, min_len: usize) -> bool {
    value.len() >= min_len && value.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn is_safe_repo_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return false;
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return false;
    }
    p.components().all(|c| matches!(c, Component::Normal(_)))
}

pub fn normalize_managed_relative(path: &str) -> &str {
    path.strip_prefix("./").unwrap_or(path)
}

pub fn is_managed_path(path: &str) -> bool {
    let path = normalize_managed_relative(path);
    if path == STATE_DIR || path.starts_with(&format!("{STATE_DIR}/")) {
        return true;
    }
    if path == ENTRY_RULE {
        return true;
    }
    if let Some(name) = path.strip_prefix(&format!("{RULES_DIR}/")) {
        if !name.contains('/') && name.starts_with(RULE_PREFIX) && name.ends_with(".md") {
            return true;
        }
    }
    const SKILL_DIR: &str = ".claude/skills/repository-to-memory";
    path == SKILL_DIR || path.starts_with(&format!("{SKILL_DIR}/"))
}

pub fn rule_rel_path(id: &str) -> String {
    format!("{RULES_DIR}/{id}.md")
}

pub fn memory_rel_path(id: &str, slug: &str) -> String {
    if slug.is_empty() {
        format!("{}/{id}.md", crate::model::MEMORY_DIR)
    } else {
        format!("{}/{id}-{slug}.md", crate::model::MEMORY_DIR)
    }
}

pub fn rewrite_path_reference(path: &str, old_path: &str, new_path: &str) -> Option<String> {
    if path == old_path {
        Some(new_path.to_string())
    } else if let Some(suffix) = path.strip_prefix(&format!("{old_path}/")) {
        Some(format!("{new_path}/{suffix}"))
    } else {
        None
    }
}

pub struct PathGlobs {
    set: GlobSet,
}

impl PathGlobs {
    pub fn new(patterns: &[String]) -> Result<Self> {
        let mut builder = GlobSetBuilder::new();
        for pattern in patterns {
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .backslash_escape(false)
                .build()
                .map_err(|e| Error::usage(format!("非法 glob `{pattern}`：{e}")))?;
            builder.add(glob);
        }
        let set = builder
            .build()
            .map_err(|e| Error::usage(format!("无法构建 glob：{e}")))?;
        Ok(Self { set })
    }

    pub fn is_match(&self, path: &str) -> bool {
        self.set.is_match(path)
    }
}

pub fn parse_line_range(spec: &str) -> Option<(usize, usize)> {
    let (start, end) = match spec.split_once('-') {
        Some((a, b)) => {
            if b.contains('-') {
                return None;
            }
            (a, b)
        }
        None => (spec, spec),
    };
    if start.is_empty() || end.is_empty() {
        return None;
    }
    let start: usize = start.parse().ok()?;
    let end: usize = end.parse().ok()?;
    if start == 0 || end < start {
        return None;
    }
    Some((start, end))
}

pub fn file_kind(path: &str) -> &'static str {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let segments: Vec<&str> = path.split('/').collect();
    if segments
        .iter()
        .any(|s| matches!(*s, "test" | "tests" | "spec" | "specs" | "__tests__"))
    {
        return "test";
    }
    let lower = file_name.to_ascii_lowercase();
    if file_name.starts_with("test_")
        || lower.contains("_test.")
        || lower.contains(".test.")
        || lower.contains(".spec.")
    {
        return "test";
    }
    if let Some((stem, _ext)) = file_name.rsplit_once('.') {
        if stem.ends_with("Test") || stem.ends_with("Tests") {
            return "test";
        }
    }
    let ext = file_name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase());
    if let Some(ext) = ext.as_deref() {
        if matches!(ext, "md" | "mdx" | "rst" | "adoc" | "txt") {
            return "doc";
        }
    }
    if path.starts_with("docs/")
        || path.starts_with("doc/")
        || path.starts_with("adr/")
        || path.starts_with("rfcs/")
        || path.starts_with("design/")
    {
        return "doc";
    }
    if let Some(ext) = ext.as_deref() {
        const CODE_EXTS: &[&str] = &[
            "rs", "py", "pyi", "ts", "tsx", "js", "jsx", "mjs", "cjs", "go", "java", "kt", "kts",
            "c", "h", "cc", "cpp", "cxx", "hpp", "hxx", "cs", "rb", "php", "swift", "scala", "sh",
            "bash", "zsh", "fish", "sql", "lua", "r", "pl", "pm", "ex", "exs", "erl", "hrl", "hs",
            "lhs", "ml", "mli", "clj", "cljs", "cljc", "dart", "vue", "svelte", "html", "htm",
            "css", "scss", "sass", "less", "proto", "graphql", "gql", "sol", "zig", "nim",
            "groovy", "gradle", "cmake", "mk", "asm", "s", "v", "sv", "vhd",
        ];
        if CODE_EXTS.contains(&ext) {
            return "source";
        }
    }
    "config"
}

pub fn markdown_cell(input: &str) -> String {
    input.replace('|', "\\|").replace('\n', "<br>")
}

pub fn markdown_inline_code(input: &str) -> String {
    let safe = input.replace('`', "'");
    format!("`{safe}`")
}

pub fn validate_target_path(repo_root: &Path, rel: &str) -> Result<PathBuf> {
    if !is_safe_repo_path(rel) {
        return Err(Error::env(format!("拒绝写入非法路径 `{rel}`")));
    }
    if !is_managed_path(rel) {
        return Err(Error::env(format!("拒绝写入受管路径之外的 `{rel}`")));
    }
    Ok(repo_root.join(rel))
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::env(format!("路径没有父目录：{}", path.display())))?;
    create_dir_all_synced(parent)?;
    let (tmp, mut file) = create_temp_in(parent)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        return Err(io_context(path, "原子写入", err));
    }
    fsync_dir(parent)?;
    Ok(())
}

/// 逐级创建目录，并在每新建一级目录后 fsync 其父目录，保证断电后目录项不丢失。
pub fn create_dir_all_synced(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    let mut missing: Vec<PathBuf> = Vec::new();
    let mut current = path;
    loop {
        match fs::symlink_metadata(current) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                missing.push(current.to_path_buf());
                match current.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() && parent != current => {
                        current = parent;
                    }
                    _ => break,
                }
            }
            Err(e) => return Err(io_context(current, "检查目录", e)),
        }
    }
    for dir in missing.iter().rev() {
        match fs::create_dir(dir) {
            Ok(()) => {
                if let Some(parent) = dir.parent() {
                    fsync_dir(parent)?;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(io_context(dir, "创建目录", e)),
        }
    }
    Ok(())
}

pub fn write_file_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::env(format!("路径没有父目录：{}", path.display())))?;
    create_dir_all_synced(parent)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .map_err(|e| io_context(path, "写入", e))?;
    file.write_all(bytes)
        .map_err(|e| io_context(path, "写入", e))?;
    file.sync_all().map_err(|e| io_context(path, "同步", e))?;
    drop(file);
    fsync_dir(parent)?;
    Ok(())
}

fn create_temp_in(parent: &Path) -> Result<(PathBuf, File)> {
    for _ in 0..100 {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".r2m-tmp-{}-{n}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_context(&tmp, "创建临时文件", e)),
        }
    }
    Err(Error::env(format!(
        "无法在 {} 创建唯一临时文件",
        parent.display()
    )))
}

pub fn fsync_dir(path: &Path) -> Result<()> {
    match File::open(path) {
        Ok(dir) => {
            if let Err(e) = dir.sync_all() {
                // 某些文件系统不支持目录 fsync；不把这种情况当成提交失败。
                if e.kind() != std::io::ErrorKind::InvalidInput {
                    return Err(io_context(path, "同步目录", e));
                }
            }
            Ok(())
        }
        Err(e) => Err(io_context(path, "打开目录", e)),
    }
}

pub fn remove_file_synced(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => {
            if let Some(parent) = path.parent() {
                fsync_dir(parent)?;
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_context(path, "删除", e)),
    }
}

pub fn read_file(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|e| io_context(path, "读取", e))
}

pub fn read_to_string(path: &Path) -> Result<String> {
    let bytes = read_file(path)?;
    String::from_utf8(bytes).map_err(|_| Error::env(format!("文件不是 UTF-8：{}", path.display())))
}

pub fn read_to_string_optional(path: &Path) -> Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| Error::env(format!("文件不是 UTF-8：{}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_context(path, "读取", e)),
    }
}

pub fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

pub fn path_to_slash(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            Component::RootDir => Some(String::new()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// A qualified name such as `Batcher.finish` rarely appears verbatim in source.
/// Treat it as found when every dot-separated part appears somewhere in the
/// given texts, so callers keep pointing at names that really are absent.
pub fn symbol_found(symbol: &str, texts: &[String]) -> bool {
    if texts.iter().any(|text| text.contains(symbol)) {
        return true;
    }
    let mut parts: Vec<&str> = symbol.split('.').filter(|part| !part.is_empty()).collect();
    let Some(last) = parts.pop() else {
        return false;
    };
    let present = |needle: &str| texts.iter().any(|text| text.contains(needle));
    present(last) && parts.into_iter().all(present)
}
