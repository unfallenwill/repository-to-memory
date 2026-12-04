use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, io_context};
use crate::model::{
    BASELINE_FILE, Baseline, INPUTS_DIR, MEMORY_DIR, RULES_DIR, Recovered, STATE_DIR, WORK_DIR,
};
use crate::repo::Repo;
use crate::util::{
    atomic_write, create_dir_all_synced, fsync_dir, remove_file_synced, sha256_hex,
    validate_target_path, write_file_synced,
};

pub const COMMIT_FILE: &str = ".claude/repository-to-memory/work/commit.json";
const STAGING_DIR: &str = ".claude/repository-to-memory/work/staging";
const LOCK_FILE: &str = "lock";
const LOCK_TIMEOUT_ENV: &str = "R2M_LOCK_TIMEOUT_MS";
const DEFAULT_LOCK_TIMEOUT_MS: u64 = 30_000;
const LOCK_POLL_INTERVAL_MS: u64 = 25;

/// 进程级工作目录排他锁。持有期间其他 r2m 进程无法进入写路径。
pub struct WorkLock {
    file: File,
}

impl Drop for WorkLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// 取锁之前与取锁之后都要检查受管目录，防止通过符号链接写到仓库之外。
/// 不取锁的只读命令（`apply --dry-run`）直接调用它，保持与写入路径相同的拒绝行为。
pub fn check_managed_layout(repo_root: &Path) -> Result<()> {
    const DIRS: &[&str] = &[
        ".claude",
        RULES_DIR,
        STATE_DIR,
        MEMORY_DIR,
        INPUTS_DIR,
        WORK_DIR,
        STAGING_DIR,
    ];
    for rel in DIRS {
        let path = repo_root.join(rel);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(Error::env(format!(
                        "受管路径 `{rel}` 是符号链接，拒绝写入或删除；请移除符号链接后重试。"
                    )));
                }
                if !meta.is_dir() {
                    return Err(Error::env(format!(
                        "受管路径 `{rel}` 不是目录，拒绝写入或删除。"
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_context(&path, "检查受管路径", e)),
        }
    }
    Ok(())
}

fn lock_timeout() -> Duration {
    let millis = std::env::var(LOCK_TIMEOUT_ENV)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_LOCK_TIMEOUT_MS);
    Duration::from_millis(millis)
}

fn lock_would_block(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::WouldBlock
}

/// 所有子命令启动时取得 `WORK_DIR/lock` 的排他锁，持有到命令结束。
pub fn acquire_work_lock(repo_root: &Path) -> Result<WorkLock> {
    // 先检查已有目录，避免创建工作目录时穿过符号链接。
    check_managed_layout(repo_root)?;
    let work = work_dir(repo_root);
    create_dir_all_synced(&work)?;
    let lock_path = work.join(LOCK_FILE);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(&lock_path)
        .map_err(|e| io_context(&lock_path, "打开锁文件", e))?;
    let timeout = lock_timeout();
    let start = Instant::now();
    loop {
        match file.try_lock_exclusive() {
            Ok(()) => break,
            Err(e) if lock_would_block(&e) => {
                if start.elapsed() >= timeout {
                    return Err(Error::env(format!(
                        "另一个 r2m 进程正在运行，等待锁超时（{} 毫秒）；请稍后重试。",
                        timeout.as_millis()
                    )));
                }
                std::thread::sleep(Duration::from_millis(LOCK_POLL_INTERVAL_MS));
            }
            Err(e) => return Err(io_context(&lock_path, "锁定", e)),
        }
    }
    // 取到锁之后再检查一遍：此前的进程可能刚创建了符号链接。
    check_managed_layout(repo_root)?;
    ensure_work_dir(repo_root)?;
    Ok(WorkLock { file })
}

pub fn work_dir(repo_root: &Path) -> PathBuf {
    repo_root.join(WORK_DIR)
}

pub fn commit_file(repo_root: &Path) -> PathBuf {
    repo_root.join(COMMIT_FILE)
}

pub fn staging_dir(repo_root: &Path) -> PathBuf {
    repo_root.join(STAGING_DIR)
}

pub fn ensure_work_dir(repo_root: &Path) -> Result<()> {
    let dir = work_dir(repo_root);
    create_dir_all_synced(&dir)?;
    let gitignore = dir.join(".gitignore");
    let desired = b"*\n";
    match fs::read(&gitignore) {
        Ok(existing) if existing == desired => {}
        _ => atomic_write(&gitignore, desired)?,
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitOp {
    pub op: String,
    pub path: String,
    pub staged: Option<String>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitRecord {
    pub schema: u32,
    pub plan_id: String,
    pub from: Option<String>,
    pub to: String,
    pub ops: Vec<CommitOp>,
    pub baseline: Baseline,
    pub summary: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultPoint {
    Stage,
    CommitPoint,
    RollForward,
    Baseline,
}

impl FaultPoint {
    pub fn from_env() -> Option<Self> {
        match std::env::var("R2M_FAULT").as_deref() {
            Ok("stage") => Some(Self::Stage),
            Ok("commit-point") => Some(Self::CommitPoint),
            Ok("roll-forward") => Some(Self::RollForward),
            Ok("baseline") => Some(Self::Baseline),
            _ => None,
        }
    }
}

fn injected(point: FaultPoint) -> bool {
    FaultPoint::from_env() == Some(point)
}

fn fault_exit() -> ! {
    // DESIGN 要求用崩溃模拟中断；这里显式使用 §3 约定的注入故障退出码 70，
    // 不执行任何清理，效果与 abort 相同（提交点之前的临时产物由下次启动清掉）。
    std::process::exit(70)
}

pub fn cleanup_staging(repo_root: &Path) {
    let dir = staging_dir(repo_root);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
}

pub fn recover_if_present(repo: &Repo) -> Result<Option<Recovered>> {
    let path = commit_file(&repo.root);
    if !path.exists() {
        cleanup_staging(&repo.root);
        return Ok(None);
    }
    let text = crate::util::read_to_string(&path)?;
    let record: CommitRecord = serde_json::from_str(&text)
        .map_err(|e| Error::env(format!("提交日志 commit.json 无效：{e}")))?;
    if record.schema != 1 {
        return Err(Error::env(format!(
            "提交日志 schema={} 不受支持（期望 1）",
            record.schema
        )));
    }
    apply_operations(&repo.root, &record.ops)?;
    atomic_write(
        &repo.root.join(BASELINE_FILE),
        &serde_json::to_vec_pretty(&record.baseline)?,
    )?;
    remove_file_synced(&path)?;
    cleanup_staging(&repo.root);
    Ok(Some(Recovered {
        from: record.from,
        to: record.to,
        ops: record.ops.len(),
    }))
}

fn apply_operations(repo_root: &Path, ops: &[CommitOp]) -> Result<()> {
    for op in ops {
        match op.op.as_str() {
            "write" => {
                let staged_rel = op
                    .staged
                    .as_deref()
                    .ok_or_else(|| Error::env("提交日志中的 write 操作缺少 staged 路径"))?;
                if !crate::util::is_safe_repo_path(staged_rel)
                    || !staged_rel.starts_with(&format!("{WORK_DIR}/staging/"))
                {
                    return Err(Error::env(format!(
                        "提交日志中的 staged 路径非法：{staged_rel}"
                    )));
                }
                let staged = repo_root.join(staged_rel);
                let bytes = match fs::read(&staged) {
                    Ok(bytes) => bytes,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(Error::env(format!(
                            "提交无法前滚：暂存文件缺失 `{staged_rel}`。中断提交的暂存内容已被删除，请确认提交内容后重新运行 plan。"
                        )));
                    }
                    Err(e) => return Err(io_context(&staged, "读取暂存文件", e)),
                };
                if let Some(expected) = op.sha256.as_deref() {
                    let actual = sha256_hex(&bytes);
                    if actual != expected {
                        return Err(Error::env(format!(
                            "暂存文件 `{staged_rel}` 校验失败（期望 {expected}，实际 {actual}）"
                        )));
                    }
                }
                let target = validate_target_path(repo_root, &op.path)?;
                atomic_write(&target, &bytes)?;
            }
            "delete" => {
                let target = validate_target_path(repo_root, &op.path)?;
                remove_file_synced(&target)?;
            }
            other => return Err(Error::env(format!("提交日志中存在未知操作 `{other}`"))),
        }
    }
    Ok(())
}

pub struct NewCommit<'a> {
    pub plan_id: &'a str,
    pub from: Option<String>,
    pub to: String,
    pub baseline: Baseline,
    pub writes: BTreeMap<String, Vec<u8>>,
    pub deletes: Vec<String>,
    pub summary: serde_json::Value,
}

/// 执行完整的提交协议。返回时基线已经落盘、commit.json 已删除。
pub fn commit(repo_root: &Path, new_commit: NewCommit<'_>) -> Result<()> {
    ensure_work_dir(repo_root)?;
    cleanup_staging(repo_root);
    let staging = staging_dir(repo_root);
    create_dir_all_synced(&staging)?;

    let mut ops = Vec::new();
    let write_count = new_commit.writes.len();
    let half = if write_count == 0 {
        0
    } else {
        write_count.div_ceil(2)
    };
    for (idx, (target, bytes)) in new_commit.writes.iter().enumerate() {
        if !crate::util::is_safe_repo_path(target) || !crate::util::is_managed_path(target) {
            return Err(Error::env(format!("拒绝写入受管路径之外的 `{target}`")));
        }
        let staged_rel = format!("{STAGING_DIR}/{idx:05}.stage");
        let staged_abs = repo_root.join(&staged_rel);
        write_file_synced(&staged_abs, bytes)?;
        ops.push(CommitOp {
            op: "write".to_string(),
            path: target.clone(),
            staged: Some(staged_rel),
            sha256: Some(sha256_hex(bytes)),
        });
        if injected(FaultPoint::Stage) && idx + 1 >= half {
            fault_exit();
        }
    }
    if write_count == 0 && injected(FaultPoint::Stage) {
        fault_exit();
    }
    // 提交点之前把所有暂存文件所在的目录项持久化，避免断电后 commit.json 已存在
    // 而 staged 文件丢失。
    fsync_dir(&staging)?;
    for target in new_commit.deletes {
        if !crate::util::is_safe_repo_path(&target) || !crate::util::is_managed_path(&target) {
            return Err(Error::env(format!("拒绝删除受管路径之外的 `{target}`")));
        }
        // 同一个路径如果本次也要写入，则以写入为准。
        if new_commit.writes.contains_key(&target) {
            continue;
        }
        ops.push(CommitOp {
            op: "delete".to_string(),
            path: target,
            staged: None,
            sha256: None,
        });
    }

    let record = CommitRecord {
        schema: 1,
        plan_id: new_commit.plan_id.to_string(),
        from: new_commit.from,
        to: new_commit.to,
        ops,
        baseline: new_commit.baseline,
        summary: new_commit.summary,
    };
    let commit_json = serde_json::to_vec_pretty(&record)?;
    let commit_path = commit_file(repo_root);
    atomic_write(&commit_path, &commit_json)?;
    if injected(FaultPoint::CommitPoint) {
        fault_exit();
    }

    for (idx, op) in record.ops.iter().enumerate() {
        apply_operations(repo_root, std::slice::from_ref(op))?;
        if idx == 0 && injected(FaultPoint::RollForward) {
            fault_exit();
        }
    }
    if injected(FaultPoint::RollForward) && record.ops.is_empty() {
        fault_exit();
    }
    if injected(FaultPoint::Baseline) {
        fault_exit();
    }
    atomic_write(
        &repo_root.join(BASELINE_FILE),
        &serde_json::to_vec_pretty(&record.baseline)?,
    )?;
    remove_file_synced(&commit_path)?;
    if let Some(parent) = commit_path.parent() {
        fsync_dir(parent)?;
    }
    cleanup_staging(repo_root);
    Ok(())
}
