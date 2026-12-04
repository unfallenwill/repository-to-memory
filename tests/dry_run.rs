mod support;

use serde_json::json;
use std::fs;
use support::*;

#[test]
fn dry_run_validates_without_writing() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let plan_doc = plan(&root);
    write_entries(&root, &entries_doc(&plan_doc, vec![create_entry(&sha)]));

    let before = target_snapshot(&root);
    let lock = root.join(WORK_DIR).join("lock");
    let _ = fs::remove_file(&lock);
    let staging = root.join(WORK_DIR).join("staging");
    fs::create_dir_all(&staging).unwrap();
    let sentinel = staging.join("sentinel.stage");
    fs::write(&sentinel, b"keep-me").unwrap();

    let result = apply_dry_run(&root);
    result.assert_success("apply --dry-run");
    let output = result.json();
    assert_eq!(output["status"], "dry-run");
    assert_eq!(output["writes"]["memory_files_written"], 1);
    assert_same_snapshot(&before, &target_snapshot(&root), "dry-run");
    assert!(!lock.exists(), "dry-run 不得创建 work/lock");
    assert_eq!(
        fs::read(&sentinel).expect("dry-run 不得删除已有 staging 文件"),
        b"keep-me".to_vec(),
        "dry-run 不得清理已有 staging"
    );
    assert!(
        !root.join(WORK_DIR).join("commit.json").exists(),
        "dry-run 不得创建 commit.json"
    );
    assert!(!root.join(BASELINE_FILE).exists(), "dry-run 不得写基线");

    // 试运行不消耗计划，随后真实 apply 仍能提交。
    let applied = apply_ok(&root);
    assert_eq!(applied["status"], "committed");
    assert_eq!(applied["entries"]["created"], 1);
    verify_ok(&root);
}

#[test]
fn dry_run_reports_validation_errors_without_writing() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let plan_doc = plan(&root);
    let mut bad = create_entry(&sha);
    bad["rationale"]["quote"] = json!("这段引文在材料中绝不存在");
    write_entries(&root, &entries_doc(&plan_doc, vec![bad]));

    let result = apply_dry_run(&root);
    result.assert_exit(1, "非法条目的 apply --dry-run");
    assert!(
        result.stderr.contains("引文无法"),
        "错误信息应指出引文无法找到：{}",
        result.stderr
    );
    assert!(target_snapshot(&root).is_empty(), "校验失败不得写文件");
    assert!(!root.join(BASELINE_FILE).exists());
}

#[test]
fn dry_run_refuses_interrupted_commit() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let plan_doc = plan(&root);
    write_entries(&root, &entries_doc(&plan_doc, vec![create_entry(&sha)]));
    let journal = root.join(WORK_DIR).join("commit.json");
    fs::write(&journal, b"{}").unwrap();

    let result = apply_dry_run(&root);
    result.assert_exit(2, "存在中断提交时的 apply --dry-run");
    assert!(
        result.stderr.contains("存在未完成的提交"),
        "错误信息应指出未完成的提交：{}",
        result.stderr
    );
    assert!(
        result.stderr.contains("重新运行 `r2m plan`"),
        "错误信息应提示恢复后重新计划：{}",
        result.stderr
    );
    assert!(journal.exists(), "dry-run 不得改动 commit.json");
    assert!(target_snapshot(&root).is_empty());
}

#[test]
fn dry_run_rejects_symlinked_managed_dir() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let plan_doc = plan(&root);
    write_entries(&root, &entries_doc(&plan_doc, vec![create_entry(&sha)]));

    let outside = tempfile::tempdir().expect("创建仓库外目录");
    fs::create_dir_all(root.join(".claude/repository-to-memory")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join(MEMORY_DIR)).unwrap();

    let result = apply_dry_run(&root);
    result.assert_exit(2, "受管 memory 目录是符号链接时的 apply --dry-run");
    assert!(
        result.stderr.contains("符号链接"),
        "错误信息应说明符号链接：{}",
        result.stderr
    );
    assert!(!root.join(BASELINE_FILE).exists());
}

#[test]
fn dry_run_text_output_reports_hypothetical_writes() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let plan_doc = plan(&root);
    write_entries(&root, &entries_doc(&plan_doc, vec![create_entry(&sha)]));

    let result = run(&root, &["apply", "--dry-run"]);
    result.assert_success("apply --dry-run 文本输出");
    assert!(
        result.stdout.contains("试运行（dry-run，未写入任何文件）"),
        "文本输出应标明试运行：{}",
        result.stdout
    );
    assert!(
        !result.stdout.contains("已提交"),
        "试运行不得显示已提交：{}",
        result.stdout
    );
    assert!(
        result
            .stdout
            .contains("将写入记忆文件：1（新建/改写 1，删除 0）"),
        "应报告将写入的记忆文件数：{}",
        result.stdout
    );
    assert!(
        result.stdout.contains("将写入派生文件：4；合计：5 个文件"),
        "应报告将写入的派生文件数与合计：{}",
        result.stdout
    );
    assert!(
        result.stdout.contains("未触及记忆：0 条"),
        "应报告未触及记忆数：{}",
        result.stdout
    );
}

#[test]
fn dry_run_on_no_change_plan_reports_zero_writes() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let _ = build_initial(&root, &sha);
    let plan_doc = plan(&root);
    assert_eq!(plan_doc["status"], "no-change");
    write_entries(&root, &entries_doc(&plan_doc, vec![]));
    let before = target_snapshot(&root);

    let result = apply_dry_run(&root);
    result.assert_success("no-change 的 apply --dry-run");
    let output = result.json();
    assert_eq!(output["status"], "dry-run");
    assert_eq!(output["writes"]["total"], 0);
    assert_same_snapshot(&before, &target_snapshot(&root), "no-change dry-run");
}
