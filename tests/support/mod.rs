#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

use git2::{Repository, Signature, Time};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

pub const EXE: &str = env!("CARGO_BIN_EXE_r2m");
pub const WORK_DIR: &str = ".claude/repository-to-memory/work";
pub const PLAN_FILE: &str = ".claude/repository-to-memory/work/plan.json";
pub const ENTRIES_FILE: &str = ".claude/repository-to-memory/work/entries.json";
pub const MEMORY_DIR: &str = ".claude/repository-to-memory/memory";
pub const RULES_DIR: &str = ".claude/rules";
pub const BASELINE_FILE: &str = ".claude/repository-to-memory/baseline.json";

pub const QUOTE: &str = "通知若先于 commit 发出，消费者会读不到结果（get 返回 None）";
pub const PIPELINE: &str = r#"from .store import store
from .notify import notifier


def run(job_id, value):
    result = value * 2
    store.commit(job_id, result)
    notifier.send(job_id)
    return result
"#;
pub const TEST_FILE: &str = r#"from src.pipeline import run


def test_notify_after_commit():
    assert run("job", 2) == 4
"#;
pub const DOC: &str = r#"# 设计

结果提交后发送通知。通知若先于 commit 发出，消费者会读不到结果（get 返回 None）。
"#;

pub struct GitRepo {
    pub temp: TempDir,
    pub repo: Repository,
    state: BTreeMap<String, String>,
    clock: i64,
}

impl GitRepo {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().expect("创建临时目录");
        let repo = Repository::init(temp.path()).expect("初始化 Git 仓库");
        {
            let mut config = repo.config().expect("读取 Git 配置");
            config.set_str("user.name", "测试者").unwrap();
            config.set_str("user.email", "tester@example.com").unwrap();
        }
        Self {
            temp,
            repo,
            state: BTreeMap::new(),
            clock: 1_700_000_000,
        }
    }

    pub fn root(&self) -> &Path {
        self.temp.path()
    }

    pub fn commit(&mut self, message: &str, changes: &[(&str, Option<&str>)]) -> String {
        for (path, content) in changes {
            match content {
                Some(content) => {
                    let full = self.root().join(path);
                    if let Some(parent) = full.parent() {
                        fs::create_dir_all(parent).unwrap();
                    }
                    fs::write(&full, content).unwrap();
                    self.state
                        .insert((*path).to_string(), (*content).to_string());
                }
                None => {
                    let full = self.root().join(path);
                    match fs::remove_file(&full) {
                        Ok(()) => {}
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(err) => panic!("删除 {path} 失败：{err}"),
                    }
                    self.state.remove(*path);
                }
            }
        }
        self.commit_state(message, true)
    }

    pub fn orphan_commit(&mut self, message: &str) -> String {
        self.commit_state(message, false)
    }

    fn commit_state(&mut self, message: &str, with_parent: bool) -> String {
        let mut index = self.repo.index().expect("读取索引");
        index.clear().expect("清空索引");
        for path in self.state.keys() {
            index.add_path(Path::new(path)).expect("加入索引");
        }
        index.write().expect("写索引");
        let tree_id = index.write_tree().expect("写树");
        let tree = self.repo.find_tree(tree_id).expect("读取树");
        let sig =
            Signature::new("测试者", "tester@example.com", &Time::new(self.clock, 480)).unwrap();
        self.clock += 60;
        if !with_parent {
            let oid = self
                .repo
                .commit(None, &sig, &sig, message, &tree, &[])
                .expect("创建孤立提交");
            let commit = self.repo.find_commit(oid).expect("读取孤立提交");
            self.repo
                .branch("rewritten", &commit, true)
                .expect("创建重写分支");
            self.repo
                .set_head("refs/heads/rewritten")
                .expect("切换到重写分支");
            return oid.to_string();
        }
        let parent = self
            .repo
            .head()
            .ok()
            .and_then(|head| head.peel_to_commit().ok());
        let parents: Vec<&git2::Commit> = parent.iter().collect();
        self.repo
            .commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)
            .expect("创建提交")
            .to_string()
    }
}

pub fn base_repo() -> (GitRepo, String) {
    let mut repo = GitRepo::new();
    let sha = repo.commit(
        &format!("feat(pipeline): 提交结果后再通知\n\n结果提交完成才发送通知。{QUOTE}。\n"),
        &[
            ("src/pipeline.py", Some(PIPELINE)),
            ("tests/test_pipeline.py", Some(TEST_FILE)),
            ("docs/design.md", Some(DOC)),
        ],
    );
    (repo, sha)
}

pub const ISSUE_CONTENT: &str =
    "# Issue 12\n\n消费者已改为在结果暂不可见时轮询重试（最多 3 次）。\n";

pub fn base_repo_with_issue() -> (GitRepo, String) {
    let mut repo = GitRepo::new();
    let sha = repo.commit(
        &format!("feat(pipeline): 提交结果后再通知\n\n结果提交完成才发送通知。{QUOTE}。\n"),
        &[
            ("src/pipeline.py", Some(PIPELINE)),
            ("tests/test_pipeline.py", Some(TEST_FILE)),
            ("docs/design.md", Some(DOC)),
            (
                ".claude/repository-to-memory/inputs/issue-12.md",
                Some(ISSUE_CONTENT),
            ),
        ],
    );
    (repo, sha)
}

#[derive(Debug)]
pub struct RunResult {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl RunResult {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|err| {
            panic!(
                "输出不是合法 JSON：{err}\nstdout:\n{}\nstderr:\n{}",
                self.stdout, self.stderr
            )
        })
    }

    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn assert_success(&self, what: &str) {
        assert!(
            self.success(),
            "{what} 应成功，实际退出码 {:?}\nstdout:\n{}\nstderr:\n{}",
            self.code,
            self.stdout,
            self.stderr
        );
    }

    pub fn assert_exit(&self, expected: i32, what: &str) {
        assert_eq!(
            self.code,
            Some(expected),
            "{what} 退出码错误\nstdout:\n{}\nstderr:\n{}",
            self.stdout,
            self.stderr
        );
    }
}

pub fn run(root: &Path, args: &[&str]) -> RunResult {
    run_with_env(root, args, &[])
}

pub fn run_with_env(root: &Path, args: &[&str], envs: &[(&str, &str)]) -> RunResult {
    let mut command = Command::new(EXE);
    command
        .current_dir(root)
        .args(args)
        .env_remove("R2M_FAULT")
        .env_remove("R2M_LOCK_TIMEOUT_MS");
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command.output().expect("运行 r2m");
    RunResult {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// 在指定目录运行 r2m（用于验证 `--repo` 与相对路径不依赖当前目录）。
pub fn run_at(cwd: &Path, args: &[&str]) -> RunResult {
    let output = Command::new(EXE)
        .current_dir(cwd)
        .args(args)
        .env_remove("R2M_FAULT")
        .env_remove("R2M_LOCK_TIMEOUT_MS")
        .output()
        .expect("运行 r2m");
    RunResult {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

pub fn run_with_fault(root: &Path, args: &[&str], fault: &str) -> RunResult {
    let output = Command::new(EXE)
        .current_dir(root)
        .args(args)
        .env("R2M_FAULT", fault)
        .output()
        .expect("运行 r2m");
    RunResult {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

pub fn plan(root: &Path) -> Value {
    plan_with(root, &[])
}

pub fn plan_with(root: &Path, extra_args: &[&str]) -> Value {
    let mut args = vec!["--format", "json", "plan"];
    args.extend_from_slice(extra_args);
    let result = run(root, &args);
    result.assert_success("plan");
    result.json()
}

pub fn entries_doc(plan: &Value, entries: Vec<Value>) -> Value {
    json!({
        "schema": 1,
        "plan_id": plan["plan_id"],
        "entries": entries,
    })
}

pub fn write_entries(root: &Path, doc: &Value) {
    let path = root.join(ENTRIES_FILE);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_vec_pretty(doc).unwrap()).unwrap();
}

pub fn apply(root: &Path) -> RunResult {
    run(root, &["--format", "json", "apply"])
}

pub fn apply_dry_run(root: &Path) -> RunResult {
    run(root, &["--format", "json", "apply", "--dry-run"])
}

pub fn apply_ok(root: &Path) -> Value {
    let result = apply(root);
    result.assert_success("apply");
    result.json()
}

pub fn apply_with_fault(root: &Path, fault: &str) -> RunResult {
    run_with_fault(root, &["--format", "json", "apply"], fault)
}

pub fn create_entry(commit_sha: &str) -> Value {
    json!({
        "action": "create",
        "ref": "m1",
        "slug": "notify-after-commit",
        "title": "通知必须在结果提交之后发送",
        "scope": {
            "paths": ["src/pipeline.py"],
            "symbols": ["run"]
        },
        "decision": "先调用 store.commit 提交结果，再调用 notifier.send 发送通知。",
        "rationale": {
            "kind": "recorded",
            "text": "消费者收到通知后会立刻读取结果；通知先于提交时读不到结果。",
            "quote": QUOTE,
            "basis": ["commit"]
        },
        "consequence": "通知先于提交时消费者读不到结果，可能把任务误判为失败并重跑。",
        "evidence": [
            {"kind": "commit", "ref": commit_sha, "note": "结果提交后再通知"},
            {"kind": "test", "path": "tests/test_pipeline.py", "symbol": "test_notify_after_commit"},
            {"kind": "file", "path": "src/pipeline.py", "lines": "7-8"}
        ]
    })
}

pub fn create_issue_entry(_commit_sha: &str) -> Value {
    json!({
        "action": "create",
        "ref": "m1",
        "slug": "poll-on-missing-result",
        "title": "结果不可见时消费者最多轮询三次",
        "scope": {
            "paths": ["src/pipeline.py"],
            "symbols": ["run"]
        },
        "decision": "消费者在结果暂不可见时轮询重试，最多三次。",
        "rationale": {
            "kind": "recorded",
            "text": "Issue 明确说明消费者已改为轮询重试。",
            "quote": "消费者已改为在结果暂不可见时轮询重试（最多 3 次）",
            "basis": ["issue"]
        },
        "consequence": "若删除轮询，通知与提交之间的短暂窗口会让消费者直接失败。",
        "evidence": [
            {"kind": "issue", "ref": "12", "input": "inputs/issue-12.md", "note": "轮询重试的决定"},
            {"kind": "file", "path": "src/pipeline.py", "lines": "7-8"},
            {"kind": "test", "path": "tests/test_pipeline.py", "symbol": "test_notify_after_commit"}
        ]
    })
}

pub fn build_initial(root: &Path, commit_sha: &str) -> (Value, Value) {
    let p = plan(root);
    assert_eq!(p["status"], "initial");
    write_entries(root, &entries_doc(&p, vec![create_entry(commit_sha)]));
    let applied = apply_ok(root);
    (p, applied)
}

pub fn dump(root: &Path) -> Vec<Value> {
    let result = run(root, &["--format", "json", "dump"]);
    result.assert_success("dump");
    result.json().as_array().expect("dump 应返回数组").clone()
}

pub fn lookup(root: &Path, paths: &[&str]) -> Vec<Value> {
    let mut args = vec!["--format", "json", "lookup"];
    args.extend_from_slice(paths);
    let result = run(root, &args);
    result.assert_success("lookup");
    result.json().as_array().expect("lookup 应返回数组").clone()
}

pub fn find_memory<'a>(memories: &'a [Value], id: &str) -> Option<&'a Value> {
    memories
        .iter()
        .find(|memory| memory["id"].as_str() == Some(id))
}

pub fn verify_ok(root: &Path) {
    let result = run(root, &["--format", "json", "verify"]);
    result.assert_success("verify");
    let value = result.json();
    assert_eq!(value["ok"], true, "verify 应通过：{value}");
}

pub fn read_text(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|err| panic!("读取 {rel} 失败：{err}"))
}

pub fn read_json(root: &Path, rel: &str) -> Value {
    serde_json::from_str(&read_text(root, rel)).expect("JSON 解析失败")
}

pub fn has_commit_json(root: &Path) -> bool {
    root.join(WORK_DIR).join("commit.json").is_file()
}

pub fn target_snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    collect_dir(root, MEMORY_DIR, &mut files);
    collect_dir(root, RULES_DIR, &mut files);
    let baseline = root.join(BASELINE_FILE);
    if baseline.is_file() {
        files.insert(BASELINE_FILE.to_string(), fs::read(baseline).unwrap());
    }
    files
}

fn collect_dir(root: &Path, rel: &str, files: &mut BTreeMap<String, Vec<u8>>) {
    let dir = root.join(rel);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => panic!("读取 {} 失败：{err}", dir.display()),
    };
    for entry in entries {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let child_rel = format!("{rel}/{name}");
        let ty = entry.file_type().unwrap();
        if ty.is_dir() {
            collect_dir(root, &child_rel, files);
        } else if ty.is_file() {
            files.insert(child_rel, fs::read(entry.path()).unwrap());
        }
    }
}

pub fn assert_same_snapshot(
    expected: &BTreeMap<String, Vec<u8>>,
    actual: &BTreeMap<String, Vec<u8>>,
    context: &str,
) {
    let expected_names: Vec<&String> = expected.keys().collect();
    let actual_names: Vec<&String> = actual.keys().collect();
    assert_eq!(expected_names, actual_names, "{context} 的受管文件集合不同");
    for (name, bytes) in expected {
        assert_eq!(
            bytes, &actual[name],
            "{context} 的 `{name}` 内容不是逐字节相同"
        );
    }
}

pub fn copy_repo(src: &Path) -> TempDir {
    let dest = tempfile::tempdir().expect("创建副本目录");
    copy_dir_all(src, dest.path());
    dest
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        let target = dst.join(entry.file_name());
        let ty = entry.file_type().unwrap();
        if ty.is_dir() {
            copy_dir_all(&path, &target);
        } else if ty.is_file() {
            fs::copy(&path, &target).unwrap();
        }
    }
}

pub fn memory_files(root: &Path) -> Vec<String> {
    let dir = root.join(MEMORY_DIR);
    let mut out = Vec::new();
    for entry in fs::read_dir(&dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if name.ends_with(".md") && name != "index.md" {
            out.push(name);
        }
    }
    out.sort();
    out
}

pub fn rule_path(id: &str) -> String {
    format!("{RULES_DIR}/{id}.md")
}

pub fn write_input(root: &Path, name: &str, content: &str) {
    let path = root.join(".claude/repository-to-memory/inputs").join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

pub fn remove_input(root: &Path, name: &str) {
    fs::remove_file(root.join(".claude/repository-to-memory/inputs").join(name)).unwrap();
}

pub fn extra_status(plan: &Value, path: &str) -> Option<String> {
    plan["changes"]["extra_inputs"]
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item["path"].as_str() == Some(path))
                .and_then(|item| item["status"].as_str())
                .map(str::to_string)
        })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}
