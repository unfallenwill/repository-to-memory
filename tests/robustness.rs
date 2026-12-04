mod support;

use std::fs;

use serde_json::json;
use support::*;

#[test]
fn stale_plan_is_rejected_after_memory_changes() {
    let (repo, sha) = base_repo_with_issue();
    let root = repo.root().to_path_buf();
    let first = plan(&root);
    write_entries(&root, &entries_doc(&first, vec![create_issue_entry(&sha)]));
    apply_ok(&root);

    write_input(
        &root,
        "issue-12.md",
        &format!("{ISSUE_CONTENT}\n补充：轮询最多三次。\n"),
    );
    let stale = plan(&root);
    assert_eq!(stale["status"], "incremental");
    assert_eq!(stale["reason_code"], "input-changed");
    let affected = stale["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 1);
    assert_eq!(affected[0]["requires_action"], true);

    // 先用同一计划 retire 记忆，再拿旧计划 confirm：必须按“计划已过期”拒绝。
    write_entries(
        &root,
        &entries_doc(
            &stale,
            vec![json!({"action": "retire", "id": "r2m-0001", "note": "依据材料已变化"})],
        ),
    );
    apply_ok(&root);

    write_entries(
        &root,
        &entries_doc(&stale, vec![json!({"action": "confirm", "id": "r2m-0001"})]),
    );
    let failed = apply(&root);
    failed.assert_exit(1, "记忆改动后的旧计划");
    assert!(
        failed.stderr.contains("记忆在计划生成后被改动"),
        "错误信息应说明记忆在计划生成后被改动：{}",
        failed.stderr
    );

    let memories = dump(&root);
    assert_eq!(memories[0]["status"], "retired", "记忆不应复活");
    verify_ok(&root);
}

#[test]
fn external_extra_paths_are_absolute_and_cwd_independent() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    let external = root.join("notes/issue-13.md");
    fs::create_dir_all(external.parent().unwrap()).unwrap();
    fs::write(&external, "# Issue 13\n\n外部材料。\n").unwrap();

    let p = plan_with(&root, &["--extra", "notes/issue-13.md"]);
    assert_eq!(p["status"], "incremental");
    let keys: Vec<String> = p["extra_inputs"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert_eq!(keys.len(), 1);
    assert!(
        keys[0].starts_with('/'),
        "外部 --extra 应登记为绝对路径：{keys:?}"
    );

    write_entries(&root, &entries_doc(&p, vec![]));
    let elsewhere = tempfile::tempdir().expect("创建其他工作目录");
    let repo_arg = root.to_string_lossy().to_string();
    let applied = run_at(
        elsewhere.path(),
        &["--repo", &repo_arg, "--format", "json", "apply"],
    );
    applied.assert_success("在其他 CWD 运行 apply");
    assert_eq!(applied.json()["status"], "committed");
    verify_ok(&root);
}

#[test]
fn future_schema_baseline_triggers_rebuild() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    // 未来 schema 的字段形状与当前结构完全不同，不能按当前结构反序列化。
    fs::write(
        root.join(BASELINE_FILE),
        r#"{"schema": 99, "head": {"nested": true}, "future_only": [1, 2, 3]}"#,
    )
    .unwrap();

    let p = plan(&root);
    assert_eq!(p["status"], "rebuild");
    assert_eq!(p["reason_code"], "schema-upgrade");
    assert_eq!(
        p["baseline"]["next_id"], 2,
        "未来 schema 的 next_id 应按现有记忆重算"
    );

    write_entries(
        &root,
        &entries_doc(&p, vec![json!({"action": "confirm", "id": "r2m-0001"})]),
    );
    apply_ok(&root);
    assert_eq!(read_json(&root, BASELINE_FILE)["schema"], 1);
    verify_ok(&root);
    assert_eq!(plan(&root)["status"], "no-change");
}

#[test]
fn hex_like_branch_name_is_not_a_commit_prefix() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let head = repo.repo.head().unwrap().peel_to_commit().unwrap();
    repo.repo.branch("deadbee", &head, true).unwrap();

    let p = plan(&root);
    assert_eq!(p["status"], "initial");
    let mut entry = create_entry(&sha);
    entry["rationale"] = json!({"kind": "inferred", "text": "可能是因为顺序有约束。"});
    entry["evidence"][0]["ref"] = json!("deadbee");
    write_entries(&root, &entries_doc(&p, vec![entry]));
    let failed = apply(&root);
    failed.assert_exit(1, "形似十六进制的分支名作为提交引用");
    assert!(
        failed.stderr.contains("并不以该前缀开头"),
        "错误信息应说明分支名不是提交前缀：{}",
        failed.stderr
    );

    // 真正的提交 SHA 前缀仍然可用。
    write_entries(&root, &entries_doc(&p, vec![create_entry(&sha)]));
    apply_ok(&root);
    verify_ok(&root);
}

#[test]
fn symlinked_memory_dir_is_rejected_before_writing() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);
    write_entries(&root, &entries_doc(&p, vec![create_entry(&sha)]));

    let outside = tempfile::tempdir().expect("创建仓库外目录");
    fs::create_dir_all(root.join(".claude/repository-to-memory")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join(MEMORY_DIR)).unwrap();

    let failed = apply(&root);
    failed.assert_exit(2, "受管 memory 目录是符号链接");
    assert!(
        failed.stderr.contains("符号链接"),
        "错误信息应说明符号链接：{}",
        failed.stderr
    );
    assert_eq!(
        fs::read_dir(outside.path()).unwrap().count(),
        0,
        "不得写入仓库外的符号链接目标"
    );
    assert!(!root.join(BASELINE_FILE).exists());
}

#[test]
fn symlinked_rules_dir_is_not_deleted_through() {
    let (mut repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    repo.commit(
        "fix(pipeline): 调整结果计算\n",
        &[(
            "src/pipeline.py",
            Some(&PIPELINE.replace("value * 2", "value * 3")),
        )],
    );
    let p = plan(&root);
    write_entries(
        &root,
        &entries_doc(
            &p,
            vec![json!({"action": "retire", "id": "r2m-0001", "note": "准备删除规则"})],
        ),
    );

    let outside = tempfile::tempdir().expect("创建仓库外目录");
    let outside_rules = outside.path().join("rules-real");
    fs::rename(root.join(RULES_DIR), &outside_rules).unwrap();
    std::os::unix::fs::symlink(&outside_rules, root.join(RULES_DIR)).unwrap();
    let before = fs::read(outside_rules.join("r2m-0001.md")).unwrap();

    let failed = apply(&root);
    failed.assert_exit(2, "受管 rules 目录是符号链接");
    assert!(
        failed.stderr.contains("符号链接"),
        "错误信息应说明符号链接：{}",
        failed.stderr
    );
    assert_eq!(
        fs::read(outside_rules.join("r2m-0001.md")).unwrap(),
        before,
        "不得删除仓库外符号链接目标中的规则文件"
    );
}

#[test]
fn symlinked_work_dir_is_rejected_before_plan_writes() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let _ = sha;

    let outside = tempfile::tempdir().expect("创建仓库外目录");
    fs::create_dir_all(root.join(".claude/repository-to-memory")).unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join(WORK_DIR)).unwrap();

    // plan 也会写 work/plan.json 等文件，必须在取锁前就拒绝符号链接。
    let failed = run(&root, &["--format", "json", "plan"]);
    failed.assert_exit(2, "受管 work 目录是符号链接");
    assert!(
        failed.stderr.contains("符号链接"),
        "错误信息应说明符号链接：{}",
        failed.stderr
    );
    assert_eq!(
        fs::read_dir(outside.path()).unwrap().count(),
        0,
        "不得在仓库外的符号链接目标里创建锁文件或计划"
    );
}

#[test]
fn duplicate_titles_within_one_batch_are_rejected() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);

    let mut first = create_entry(&sha);
    first["title"] = json!("同一批次的记忆");
    let mut second = create_entry(&sha);
    second["ref"] = json!("m2");
    second["slug"] = json!("another-memory");
    second["title"] = json!("同一 批次 的 记忆");
    write_entries(&root, &entries_doc(&p, vec![first, second]));
    let failed = apply(&root);
    failed.assert_exit(1, "批内重名标题");
    assert!(
        failed.stderr.contains("重复"),
        "错误信息应指出标题重复：{}",
        failed.stderr
    );
    assert!(!root.join(BASELINE_FILE).exists());
    assert!(target_snapshot(&root).is_empty());
}
