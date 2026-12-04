use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{FixedOffset, TimeZone, Utc};
use git2::{
    Binding, Delta, DiffFindOptions, DiffOptions, ObjectType, Oid, Patch, Repository, Sort,
    TreeWalkMode, TreeWalkResult,
};
use walkdir::WalkDir;

use crate::error::{Error, Result, io_context};
use crate::model::{Baseline, CommitInfo, INPUTS_DIR, STATE_DIR};
use crate::util::{
    file_kind, is_hex_prefix, is_managed_path, path_to_slash, read_file, sha256_label, short_sha,
};

pub struct Repo {
    pub repo: Repository,
    pub root: PathBuf,
    pub head: Oid,
    pub head_sha: String,
}

#[derive(Debug, Clone)]
pub struct HeadFile {
    pub path: String,
    pub bytes: usize,
    pub kind: String,
}

#[derive(Debug, Clone)]
pub struct RawDiffFile {
    pub status: String,
    pub path: String,
    pub old_path: Option<String>,
    pub similarity: Option<u16>,
    pub additions: usize,
    pub deletions: usize,
    pub patch: String,
}

impl Repo {
    pub fn open(repo_arg: Option<&Path>) -> Result<Self> {
        let start = match repo_arg {
            Some(path) => path.to_path_buf(),
            None => {
                std::env::current_dir().map_err(|e| Error::env(format!("无法取得当前目录：{e}")))?
            }
        };
        let repo = Repository::discover(&start).map_err(|e| {
            Error::env(format!(
                "不是 Git 仓库（从 {} 向上未找到 .git）：{e}",
                start.display()
            ))
        })?;
        let root = repo
            .workdir()
            .ok_or_else(|| Error::env("目标仓库不是工作区仓库，无法写入记忆"))?
            .to_path_buf();
        let root = root
            .canonicalize()
            .map_err(|e| io_context(&root, "规范化仓库根目录", e))?;
        let head = {
            let head_obj = repo
                .head()
                .map_err(|e| Error::env(format!("仓库没有可用的 HEAD：{e}")))?;
            let commit = head_obj
                .peel_to_commit()
                .map_err(|e| Error::env(format!("HEAD 不是提交：{e}")))?;
            commit.id()
        };
        Ok(Self {
            repo,
            root,
            head,
            head_sha: head.to_string(),
        })
    }

    pub fn head_commit(&self) -> Result<git2::Commit<'_>> {
        self.repo
            .find_commit(self.head)
            .map_err(|e| Error::env(format!("无法读取 HEAD 提交：{e}")))
    }

    pub fn head_tree(&self) -> Result<git2::Tree<'_>> {
        self.head_commit()?
            .tree()
            .map_err(|e| Error::env(format!("无法读取 HEAD 树：{e}")))
    }

    pub fn tree_for_oid(&self, oid: Oid) -> Result<git2::Tree<'_>> {
        self.repo
            .find_tree(oid)
            .map_err(|e| Error::env(format!("无法读取树 {oid}：{e}")))
    }

    pub fn read_head_bytes(&self, path: &str) -> Result<Option<Vec<u8>>> {
        if !crate::util::is_safe_repo_path(path) {
            return Ok(None);
        }
        let tree = self.head_tree()?;
        let entry = match tree.get_path(Path::new(path)) {
            Ok(entry) => entry,
            Err(_) => return Ok(None),
        };
        if entry.kind() != Some(ObjectType::Blob) {
            return Ok(None);
        }
        let blob = self
            .repo
            .find_blob(entry.id())
            .map_err(|e| Error::env(format!("无法读取 HEAD 文件 `{path}`：{e}")))?;
        Ok(Some(blob.content().to_vec()))
    }

    pub fn read_head_text_lossy(&self, path: &str) -> Result<Option<String>> {
        Ok(self
            .read_head_bytes(path)?
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
    }

    pub fn head_file_exists(&self, path: &str) -> Result<bool> {
        Ok(self.read_head_bytes(path)?.is_some())
    }

    pub fn list_head_files(&self) -> Result<(Vec<HeadFile>, Vec<String>)> {
        let tree = self.head_tree()?;
        let mut files = Vec::new();
        let mut warnings = Vec::new();
        let mut walk_error: Option<git2::Error> = None;
        let result = tree.walk(TreeWalkMode::PreOrder, |root, entry| {
            if entry.kind() != Some(ObjectType::Blob) {
                return TreeWalkResult::Ok;
            }
            let name = match entry.name() {
                Ok(name) => name,
                Err(_) => {
                    warnings.push("HEAD 树中存在非 UTF-8 文件名，已跳过".to_string());
                    return TreeWalkResult::Ok;
                }
            };
            let path = if root.is_empty() {
                name.to_string()
            } else {
                format!("{root}{name}")
            };
            if is_managed_path(&path) {
                return TreeWalkResult::Ok;
            }
            let size = match self.repo.find_blob(entry.id()) {
                Ok(blob) => blob.content().len(),
                Err(e) => {
                    walk_error = Some(e);
                    return TreeWalkResult::Abort;
                }
            };
            files.push(HeadFile {
                kind: file_kind(&path).to_string(),
                path,
                bytes: size,
            });
            TreeWalkResult::Ok
        });
        if let Some(err) = walk_error {
            return Err(Error::env(format!("遍历 HEAD 树失败：{err}")));
        }
        result.map_err(|e| Error::env(format!("遍历 HEAD 树失败：{e}")))?;
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((files, warnings))
    }

    pub fn read_baseline(&self) -> Result<Option<Baseline>> {
        let path = self.root.join(crate::model::BASELINE_FILE);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_context(&path, "读取基线", e)),
        };
        let value: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| Error::env(format!("基线文件 JSON 无效：{e}")))?;
        let schema = value.get("schema").and_then(|v| v.as_u64()).unwrap_or(0);
        if schema > crate::model::BASELINE_SCHEMA as u64 {
            // 未来版本的字段形状未知，不再按当前结构反序列化；返回占位基线，
            // 由 plan 判定为 schema-upgrade 重建，由 apply 覆盖写回当前 schema。
            return Ok(Some(Baseline {
                schema: schema as u32,
                head: String::new(),
                covered: Vec::new(),
                extra_inputs: BTreeMap::new(),
                next_id: 0,
            }));
        }
        let baseline: Baseline = serde_json::from_value(value)
            .map_err(|e| Error::env(format!("基线文件字段无效：{e}")))?;
        Ok(Some(baseline))
    }

    pub fn is_dirty(&self) -> Result<bool> {
        let statuses = self
            .repo
            .statuses(None)
            .map_err(|e| Error::env(format!("无法读取工作区状态：{e}")))?;
        for entry in statuses.iter() {
            let path = entry.path().unwrap_or("");
            if entry.status() != git2::Status::CURRENT && !is_managed_path(path) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn commit_reachable_from_head(&self, oid: Oid) -> bool {
        oid == self.head
            || self
                .repo
                .graph_descendant_of(self.head, oid)
                .unwrap_or(false)
    }

    pub fn resolve_commit_prefix(&self, prefix: &str) -> Result<Oid> {
        if !is_hex_prefix(prefix, 7) {
            return Err(Error::validation(format!(
                "提交引用 `{prefix}` 不是至少 7 位十六进制前缀"
            )));
        }
        let object = self
            .repo
            .revparse_single(prefix)
            .map_err(|e| Error::validation(format!("提交引用 `{prefix}` 无法解析：{e}")))?;
        let commit = object
            .peel_to_commit()
            .map_err(|e| Error::validation(format!("提交引用 `{prefix}` 不是提交：{e}")))?;
        let oid = commit.id();
        // revparse 可能把形似十六进制的分支/标签名解析成一个提交；证据只能引用
        // 真正的 OID 前缀。
        let hex = oid.to_string();
        if !hex.starts_with(&prefix.to_ascii_lowercase()) {
            return Err(Error::validation(format!(
                "提交引用 `{prefix}` 解析到的提交 `{}` 并不以该前缀开头（可能撞上同名分支或标签）；请改用完整的提交 SHA 前缀。",
                short_sha(&hex)
            )));
        }
        Ok(oid)
    }

    pub fn commit_message(&self, oid: Oid) -> String {
        self.repo
            .find_commit(oid)
            .ok()
            .and_then(|c| c.message().ok().map(str::to_string))
            .unwrap_or_default()
    }

    pub fn diff_between_trees(
        &self,
        old: Option<Oid>,
        new: Option<Oid>,
        detect_renames: bool,
        include_patch: bool,
    ) -> Result<(Vec<RawDiffFile>, Vec<String>)> {
        let old_tree = match old {
            Some(oid) => Some(self.tree_for_oid(oid)?),
            None => None,
        };
        let new_tree = match new {
            Some(oid) => Some(self.tree_for_oid(oid)?),
            None => None,
        };

        let mut candidate_set = std::collections::BTreeSet::new();
        {
            let mut raw_opts = DiffOptions::new();
            raw_opts.include_typechange(true);
            let raw = self
                .repo
                .diff_tree_to_tree(old_tree.as_ref(), new_tree.as_ref(), Some(&mut raw_opts))
                .map_err(|e| Error::env(format!("计算 Git 差异失败：{e}")))?;
            for idx in 0..raw.deltas().len() {
                let delta = raw.get_delta(idx).unwrap();
                for file in [delta.old_file(), delta.new_file()] {
                    if let Some(path) = file.path().and_then(|p| p.to_str()) {
                        if !is_managed_path(path) {
                            candidate_set.insert(path.to_string());
                        }
                    }
                }
            }
        }
        if candidate_set.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }

        let mut opts = DiffOptions::new();
        opts.include_typechange(true);
        opts.disable_pathspec_match(true);
        for path in &candidate_set {
            opts.pathspec(path);
        }
        let mut diff = self
            .repo
            .diff_tree_to_tree(old_tree.as_ref(), new_tree.as_ref(), Some(&mut opts))
            .map_err(|e| Error::env(format!("计算 Git 差异失败：{e}")))?;
        if detect_renames {
            let mut find = DiffFindOptions::new();
            find.renames(true);
            find.copies(false);
            find.rename_threshold(50);
            diff.find_similar(Some(&mut find))
                .map_err(|e| Error::env(format!("检测改名前失败：{e}")))?;
        }

        let mut out = Vec::new();
        let mut warnings = Vec::new();
        for idx in 0..diff.deltas().len() {
            let delta = diff.get_delta(idx).unwrap();
            let old_path = delta.old_file().path().and_then(|p| p.to_str());
            let new_path = delta.new_file().path().and_then(|p| p.to_str());
            if old_path.map(is_managed_path).unwrap_or(false)
                || new_path.map(is_managed_path).unwrap_or(false)
            {
                continue;
            }
            let status = match delta.status() {
                Delta::Added => "A",
                Delta::Deleted => "D",
                Delta::Renamed => "R",
                Delta::Copied => "A",
                Delta::Modified | Delta::Typechange => "M",
                _ => continue,
            };
            let (path, old) = if status == "R" {
                let Some(new_path) = new_path else {
                    warnings.push("HEAD/差异中存在非 UTF-8 改名路径，已跳过".to_string());
                    continue;
                };
                let old = old_path.map(str::to_string);
                (new_path.to_string(), old)
            } else if status == "D" {
                let Some(old_path) = old_path else {
                    warnings.push("差异中存在非 UTF-8 删除路径，已跳过".to_string());
                    continue;
                };
                (old_path.to_string(), None)
            } else {
                let Some(new_path) = new_path else {
                    warnings.push("差异中存在非 UTF-8 路径，已跳过".to_string());
                    continue;
                };
                (new_path.to_string(), None)
            };
            let similarity = if status == "R" {
                // git2 0.21 未公开 DiffDelta::similarity；通过其公开的 raw 指针读取
                // libgit2 的 git_diff_delta.similarity 字段。
                Some(unsafe { (*delta.raw()).similarity })
            } else {
                None
            };
            let mut additions = 0;
            let mut deletions = 0;
            let mut patch_text = String::new();
            if include_patch {
                if let Some(mut patch) = Patch::from_diff(&diff, idx)
                    .map_err(|e| Error::env(format!("生成补丁失败：{e}")))?
                {
                    let (_, add, del) = patch
                        .line_stats()
                        .map_err(|e| Error::env(format!("统计补丁失败：{e}")))?;
                    additions = add;
                    deletions = del;
                    let buf = patch
                        .to_buf()
                        .map_err(|e| Error::env(format!("输出补丁失败：{e}")))?;
                    patch_text = String::from_utf8_lossy(buf.as_ref()).into_owned();
                }
            }
            out.push(RawDiffFile {
                status: status.to_string(),
                path,
                old_path: old,
                similarity,
                additions,
                deletions,
                patch: patch_text,
            });
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((out, warnings))
    }

    pub fn commit_files(&self, oid: Oid) -> Result<Vec<String>> {
        let commit = self
            .repo
            .find_commit(oid)
            .map_err(|e| Error::env(format!("无法读取提交 {oid}：{e}")))?;
        let parent_tree_oid = if commit.parent_count() > 0 {
            Some(
                commit
                    .parent(0)
                    .and_then(|p| p.tree())
                    .map_err(|e| Error::env(format!("无法读取父提交树：{e}")))?
                    .id(),
            )
        } else {
            None
        };
        let tree_oid = Some(
            commit
                .tree()
                .map_err(|e| Error::env(format!("无法读取提交树：{e}")))?
                .id(),
        );
        let (files, _) = self.diff_between_trees(parent_tree_oid, tree_oid, true, false)?;
        Ok(files.into_iter().map(|f| f.path).collect())
    }

    pub fn collect_commits(
        &self,
        from_exclusive: Option<Oid>,
        target_paths: &std::collections::BTreeSet<String>,
    ) -> Result<Vec<CommitInfo>> {
        let mut walk = self
            .repo
            .revwalk()
            .map_err(|e| Error::env(format!("无法创建历史遍历：{e}")))?;
        walk.set_sorting(Sort::TIME)
            .map_err(|e| Error::env(format!("无法设置历史排序：{e}")))?;
        walk.push(self.head)
            .map_err(|e| Error::env(format!("无法遍历 HEAD：{e}")))?;
        if let Some(from) = from_exclusive {
            walk.hide(from)
                .map_err(|e| Error::env(format!("无法隐藏基线提交：{e}")))?;
        }
        let mut out = Vec::new();
        for oid in walk {
            let oid = oid.map_err(|e| Error::env(format!("遍历提交失败：{e}")))?;
            let commit = self
                .repo
                .find_commit(oid)
                .map_err(|e| Error::env(format!("读取提交 {oid} 失败：{e}")))?;
            let files = self.commit_files(oid)?;
            if !files.iter().any(|f| target_paths.contains(f)) {
                continue;
            }
            let message = commit.message().unwrap_or("");
            let mut lines = message.lines();
            let subject = lines.next().unwrap_or("").trim().to_string();
            let body = lines
                .collect::<Vec<_>>()
                .join("\n")
                .trim_matches('\n')
                .to_string();
            let author = commit.author();
            let name = author.name().unwrap_or("");
            let email = author.email().unwrap_or("");
            let author_text = if email.is_empty() {
                name.to_string()
            } else {
                format!("{name} <{email}>")
            };
            let time = author.when();
            let offset = FixedOffset::east_opt(time.offset_minutes() * 60)
                .unwrap_or_else(|| FixedOffset::east_opt(0).unwrap());
            let datetime = Utc
                .timestamp_opt(time.seconds(), 0)
                .single()
                .unwrap_or_else(Utc::now)
                .with_timezone(&offset);
            out.push(CommitInfo {
                sha: oid.to_string(),
                short: short_sha(&oid.to_string()),
                author: author_text,
                date: datetime.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
                subject,
                body,
                files,
            });
        }
        Ok(out)
    }
}

pub fn scan_inputs_dir(repo_root: &Path) -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let dir = repo_root.join(INPUTS_DIR);
    let mut map = BTreeMap::new();
    let mut warnings = Vec::new();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((map, warnings)),
        Err(e) => return Err(io_context(&dir, "读取补充材料目录", e)),
    };
    let _ = entries;
    for entry in WalkDir::new(&dir).follow_links(false).sort_by_file_name() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                warnings.push(format!("读取补充材料目录失败：{e}"));
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let rel = match path.strip_prefix(repo_root) {
            Ok(rel) => path_to_slash(rel),
            Err(_) => continue,
        };
        let key = match rel.strip_prefix(&format!("{STATE_DIR}/")) {
            Some(key) if key.starts_with("inputs/") => key.to_string(),
            _ => {
                warnings.push(format!("跳过补充材料目录之外的路径 `{rel}`"));
                continue;
            }
        };
        let bytes = read_file(path)?;
        map.insert(key, sha256_label(&bytes));
    }
    Ok((map, warnings))
}

pub fn compute_extra_inputs(
    repo_root: &Path,
    extra_files: &[PathBuf],
) -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let (mut map, warnings) = scan_inputs_dir(repo_root)?;
    for extra in extra_files {
        let path = if extra.is_absolute() {
            extra.clone()
        } else {
            std::env::current_dir()
                .map_err(|e| Error::env(format!("无法取得当前目录：{e}")))?
                .join(extra)
        };
        if !path.is_file() {
            return Err(Error::usage(format!(
                "补充材料 `{}` 不存在或不是文件",
                extra.display()
            )));
        }
        // 外部材料以规范化后的绝对路径登记，避免 plan 与 apply 各自的 CWD 不同
        // 导致同一文件被当成不同输入。
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        let key = path.to_string_lossy().to_string();
        let bytes = read_file(&path)?;
        map.insert(key, sha256_label(&bytes));
    }
    Ok((map, warnings))
}

/// apply 时按计划登记的键重新计算，用于判断计划是否过期。
pub fn recompute_planned_extra_inputs(
    repo_root: &Path,
    planned_keys: &[String],
) -> Result<BTreeMap<String, String>> {
    let (mut map, _) = scan_inputs_dir(repo_root)?;
    for key in planned_keys {
        if key.starts_with("inputs/") {
            continue;
        }
        let path = Path::new(key);
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| Error::env(format!("无法取得当前目录：{e}")))?
                .join(path)
        };
        match std::fs::read(&path) {
            Ok(bytes) => {
                map.insert(key.clone(), sha256_label(&bytes));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_context(&path, "读取补充材料", e)),
        }
    }
    Ok(map)
}

pub fn input_file_path(repo_root: &Path, key: &str) -> Option<PathBuf> {
    if key.starts_with("inputs/") {
        Some(repo_root.join(STATE_DIR).join(key))
    } else {
        let path = Path::new(key);
        if path.is_absolute() {
            Some(path.to_path_buf())
        } else {
            std::env::current_dir().ok().map(|cwd| cwd.join(path))
        }
    }
}
