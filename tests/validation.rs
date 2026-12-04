mod support;

use serde_json::json;
use support::*;

#[test]
fn bad_quote_and_missing_quote_are_rejected() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);
    assert_eq!(p["status"], "initial");

    let mut bad = create_entry(&sha);
    bad["rationale"]["quote"] = json!("这段引文在材料中绝不存在");
    write_entries(&root, &entries_doc(&p, vec![bad]));
    let failed = apply(&root);
    failed.assert_exit(1, "引文不匹配的 apply");
    assert!(
        failed.stderr.contains("引文无法"),
        "错误信息应指出引文无法找到：{}",
        failed.stderr
    );
    assert!(!root.join(BASELINE_FILE).exists());
    assert!(target_snapshot(&root).is_empty());

    let mut missing = create_entry(&sha);
    missing["rationale"]
        .as_object_mut()
        .unwrap()
        .remove("quote");
    write_entries(&root, &entries_doc(&p, vec![missing]));
    let failed = apply(&root);
    failed.assert_exit(1, "recorded 缺少 quote 的 apply");
    assert!(
        failed.stderr.contains("必须提供非空 quote"),
        "错误信息应指出缺少 quote：{}",
        failed.stderr
    );
    assert!(!root.join(BASELINE_FILE).exists());
    assert!(target_snapshot(&root).is_empty());
}

#[test]
fn unlocatable_commit_and_file_refs_are_rejected() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);

    let mut bad_commit = create_entry(&sha);
    bad_commit["rationale"] = json!({"kind": "inferred", "text": "仅从实现推断的理由。"});
    bad_commit["evidence"][0]["ref"] = json!("abcdef0123456789abcdef0123456789abcdef01");
    write_entries(&root, &entries_doc(&p, vec![bad_commit]));
    let failed = apply(&root);
    failed.assert_exit(1, "不可解析提交引用的 apply");
    assert!(
        failed.stderr.contains("无法解析"),
        "错误信息应指出提交引用无法解析：{}",
        failed.stderr
    );

    let mut bad_file = create_entry(&sha);
    bad_file["rationale"] = json!({"kind": "inferred", "text": "仅从实现推断的理由。"});
    bad_file["evidence"][2]["path"] = json!("src/does-not-exist.py");
    write_entries(&root, &entries_doc(&p, vec![bad_file]));
    let failed = apply(&root);
    failed.assert_exit(1, "文件引用不存在的 apply");
    assert!(
        failed.stderr.contains("HEAD 中不存在"),
        "错误信息应指出文件不存在：{}",
        failed.stderr
    );
    assert!(!root.join(BASELINE_FILE).exists());
}

#[test]
fn scope_must_match_head_files() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);

    let mut bad = create_entry(&sha);
    bad["scope"] = json!({"paths": ["src/no-such-file.py"]});
    write_entries(&root, &entries_doc(&p, vec![bad]));
    let failed = apply(&root);
    failed.assert_exit(1, "scope 无匹配的 apply");
    assert!(
        failed.stderr.contains("匹配不到"),
        "错误信息应指出 scope 无匹配：{}",
        failed.stderr
    );
    assert!(!root.join(BASELINE_FILE).exists());
}

#[test]
fn scope_symbols_must_exist_in_scope_files() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);

    let mut bad = create_entry(&sha);
    bad["scope"]["symbols"] = json!(["Pipeline.run", "Notifier.send"]);
    write_entries(&root, &entries_doc(&p, vec![bad]));
    let failed = apply(&root);
    failed.assert_exit(1, "scope.symbols 找不到的 apply");
    assert!(
        failed.stderr.contains("在适用范围文件中找不到"),
        "错误信息应指出符号找不到：{}",
        failed.stderr
    );
    assert!(!root.join(BASELINE_FILE).exists());

    // A qualified name passes when each part exists in the scope files.
    let mut good = create_entry(&sha);
    good["scope"]["symbols"] = json!(["run"]);
    write_entries(&root, &entries_doc(&p, vec![good]));
    apply(&root).assert_exit(0, "符号存在的 apply");
}

#[test]
fn no_change_plan_rejects_non_empty_entries() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    let p = plan(&root);
    assert_eq!(p["status"], "no-change");
    let before = target_snapshot(&root);
    write_entries(&root, &entries_doc(&p, vec![create_entry(&sha)]));
    let failed = apply(&root);
    failed.assert_exit(1, "no-change 携带非空 entries 的 apply");
    assert!(
        failed.stderr.contains("entries 必须为空"),
        "错误信息应指出 entries 必须为空：{}",
        failed.stderr
    );
    let after = target_snapshot(&root);
    assert_same_snapshot(&before, &after, "拒绝非空 entries 时");
}

#[test]
fn affected_memory_without_entry_is_rejected() {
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
    assert_eq!(p["status"], "incremental");
    let affected = p["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 1);
    assert_eq!(affected[0]["requires_action"], true);

    let before = target_snapshot(&root);
    write_entries(&root, &entries_doc(&p, vec![]));
    let failed = apply(&root);
    failed.assert_exit(1, "遗漏受影响记忆的 apply");
    assert!(
        failed.stderr.contains("没有对应动作"),
        "错误信息应指出缺少动作：{}",
        failed.stderr
    );
    let after = target_snapshot(&root);
    assert_same_snapshot(&before, &after, "遗漏受影响记忆时");
}

#[test]
fn confirm_with_missing_citation_is_rejected() {
    let (mut repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    repo.commit(
        "test(pipeline): 删除通知顺序测试\n",
        &[("tests/test_pipeline.py", None)],
    );
    let p = plan(&root);
    assert_eq!(p["status"], "incremental");
    let before = target_snapshot(&root);

    write_entries(
        &root,
        &entries_doc(&p, vec![json!({"action": "confirm", "id": "r2m-0001"})]),
    );
    let failed = apply(&root);
    failed.assert_exit(1, "引用缺失时 confirm");
    assert!(
        failed.stderr.contains("不能 confirm"),
        "错误信息应指出不能 confirm：{}",
        failed.stderr
    );
    let after = target_snapshot(&root);
    assert_same_snapshot(&before, &after, "confirm 被拒绝时");
    let memories = dump(&root);
    assert_eq!(memories[0]["status"], "active");
}
