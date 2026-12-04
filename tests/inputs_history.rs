mod support;

use serde_json::json;
use support::*;

#[test]
fn extra_inputs_add_modify_remove_are_detected() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    write_input(&root, "issue-12.md", ISSUE_CONTENT);
    let added = plan(&root);
    assert_eq!(added["status"], "incremental");
    assert_eq!(added["reason_code"], "input-changed");
    assert_eq!(
        extra_status(&added, "inputs/issue-12.md").as_deref(),
        Some("A")
    );
    assert_eq!(
        added["extra_inputs"]["inputs/issue-12.md"],
        format!("sha256:{}", sha256_hex(ISSUE_CONTENT.as_bytes()))
    );
    write_entries(&root, &entries_doc(&added, vec![]));
    assert_eq!(apply_ok(&root)["status"], "committed");

    let modified_content = format!("{ISSUE_CONTENT}\n补充：轮询最多三次。\n");
    write_input(&root, "issue-12.md", &modified_content);
    let modified = plan(&root);
    assert_eq!(modified["status"], "incremental");
    assert_eq!(modified["reason_code"], "input-changed");
    assert_eq!(
        extra_status(&modified, "inputs/issue-12.md").as_deref(),
        Some("M")
    );
    write_entries(&root, &entries_doc(&modified, vec![]));
    assert_eq!(apply_ok(&root)["status"], "committed");

    remove_input(&root, "issue-12.md");
    let removed = plan(&root);
    assert_eq!(removed["status"], "incremental");
    assert_eq!(removed["reason_code"], "input-changed");
    assert_eq!(
        extra_status(&removed, "inputs/issue-12.md").as_deref(),
        Some("D")
    );
    write_entries(&root, &entries_doc(&removed, vec![]));
    assert_eq!(apply_ok(&root)["status"], "committed");

    let settled = plan(&root);
    assert_eq!(settled["status"], "no-change");
    let baseline = read_json(&root, BASELINE_FILE);
    assert_eq!(baseline["extra_inputs"], json!({}));
}

#[test]
fn external_extra_files_add_modify_remove_are_detected() {
    let (repo, sha) = base_repo();
    let root = repo.root();
    build_initial(&root, &sha);

    let external = root.join("notes/issue-13.md");
    std::fs::create_dir_all(external.parent().unwrap()).unwrap();
    std::fs::write(&external, "# Issue 13\n\n外部材料。\n").unwrap();
    // `--extra` 以规范化后的绝对路径登记。
    let key = std::fs::canonicalize(&external)
        .unwrap()
        .to_string_lossy()
        .to_string();

    let added = plan_with(&root, &["--extra", "notes/issue-13.md"]);
    assert_eq!(added["status"], "incremental");
    assert_eq!(added["reason_code"], "input-changed");
    assert_eq!(extra_status(&added, &key).as_deref(), Some("A"));
    assert!(added["extra_inputs"][&key].is_string());
    write_entries(&root, &entries_doc(&added, vec![]));
    assert_eq!(apply_ok(&root)["status"], "committed");

    std::fs::write(&external, "# Issue 13\n\n外部材料已更新。\n").unwrap();
    let modified = plan_with(&root, &["--extra", "notes/issue-13.md"]);
    assert_eq!(modified["status"], "incremental");
    assert_eq!(extra_status(&modified, &key).as_deref(), Some("M"));
    write_entries(&root, &entries_doc(&modified, vec![]));
    assert_eq!(apply_ok(&root)["status"], "committed");

    std::fs::remove_file(&external).unwrap();
    let removed = plan(&root);
    assert_eq!(removed["status"], "incremental");
    assert_eq!(removed["reason_code"], "input-changed");
    assert_eq!(extra_status(&removed, &key).as_deref(), Some("D"));
    write_entries(&root, &entries_doc(&removed, vec![]));
    assert_eq!(apply_ok(&root)["status"], "committed");
    assert_eq!(plan(&root)["status"], "no-change");
}

#[test]
fn input_evidence_changed_and_missing_require_actions() {
    let (repo, sha) = base_repo_with_issue();
    let root = repo.root().to_path_buf();
    let p = plan(&root);
    assert_eq!(p["status"], "initial");
    let input_key = p["extra_inputs"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    assert_eq!(input_key, "inputs/issue-12.md");
    assert_eq!(
        p["extra_inputs"][&input_key],
        format!("sha256:{}", sha256_hex(ISSUE_CONTENT.as_bytes()))
    );

    write_entries(&root, &entries_doc(&p, vec![create_issue_entry(&sha)]));
    let applied = apply_ok(&root);
    assert_eq!(applied["entries"]["created"], 1);
    let memories = dump(&root);
    assert_eq!(memories[0]["rationale"]["kind"], "recorded");
    assert_eq!(memories[0]["rationale"]["basis"], json!(["issue"]));

    let modified_content = format!("{ISSUE_CONTENT}\n补充：轮询最多三次。\n");
    write_input(&root, "issue-12.md", &modified_content);
    let changed = plan(&root);
    assert_eq!(changed["status"], "incremental");
    let affected = changed["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 1);
    assert_eq!(affected[0]["requires_action"], true);
    assert!(
        affected[0]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["code"] == "input_changed")
    );
    write_entries(
        &root,
        &entries_doc(
            &changed,
            vec![json!({"action": "confirm", "id": "r2m-0001"})],
        ),
    );
    let confirmed = apply_ok(&root);
    assert_eq!(confirmed["entries"]["confirmed"], 1);
    assert_eq!(dump(&root)[0]["status"], "active");

    remove_input(&root, "issue-12.md");
    let missing = plan(&root);
    assert_eq!(missing["status"], "incremental");
    let affected = missing["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected[0]["requires_action"], true);
    assert!(
        affected[0]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["code"] == "input_missing")
    );
    write_entries(
        &root,
        &entries_doc(
            &missing,
            vec![json!({"action": "confirm", "id": "r2m-0001"})],
        ),
    );
    let failed = apply(&root);
    failed.assert_exit(1, "补充材料缺失时 confirm");
    assert!(
        failed.stderr.contains("不能 confirm"),
        "错误信息应指出不能 confirm：{}",
        failed.stderr
    );

    write_entries(
        &root,
        &entries_doc(
            &missing,
            vec![json!({
                "action": "needs_review",
                "id": "r2m-0001",
                "note": "Issue 12 补充材料被移除，无法核对轮询次数的依据"
            })],
        ),
    );
    let reviewed = apply_ok(&root);
    assert_eq!(reviewed["entries"]["needs_review"], 1);
    let memories = dump(&root);
    assert_eq!(memories[0]["status"], "needs_review");
    assert!(
        memories[0]["review_note"]
            .as_str()
            .unwrap()
            .contains("Issue 12")
    );
    assert_eq!(plan(&root)["status"], "no-change");
}

#[test]
fn history_rewrite_triggers_rebuild() {
    let (mut repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    let new_sha = repo.orphan_commit(&format!(
        "feat(pipeline): 重写历史后重新提交\n\n结果提交完成才发送通知。{QUOTE}。\n"
    ));

    let p = plan(&root);
    assert_eq!(p["status"], "rebuild");
    assert_eq!(p["reason_code"], "history-rewritten");
    assert!(!p["reason"].as_str().unwrap_or("").is_empty());
    let affected = p["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 1);
    assert_eq!(affected[0]["requires_action"], true);
    assert!(
        affected[0]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["code"] == "rebuild")
    );

    let before = target_snapshot(&root);
    write_entries(&root, &entries_doc(&p, vec![]));
    let failed = apply(&root);
    failed.assert_exit(1, "重建计划没有处理任何记忆");
    assert!(
        failed.stderr.contains("没有对应动作"),
        "错误信息应指出缺少动作：{}",
        failed.stderr
    );
    assert_same_snapshot(&before, &target_snapshot(&root), "重建计划被拒绝时");

    let mut revise = create_entry(&new_sha);
    let obj = revise.as_object_mut().unwrap();
    obj.insert("action".to_string(), json!("revise"));
    obj.insert("id".to_string(), json!("r2m-0001"));
    obj.insert(
        "reason".to_string(),
        json!("历史改写后，提交证据需指向新的 HEAD"),
    );
    obj.remove("ref");
    write_entries(&root, &entries_doc(&p, vec![revise]));
    let applied = apply_ok(&root);
    assert_eq!(applied["entries"]["revised"], 1);
    assert_eq!(applied["baseline"]["to"], new_sha);

    let memories = dump(&root);
    assert_eq!(memories[0]["status"], "active");
    assert_eq!(memories[0]["evidence"][0]["ref"], new_sha);
    verify_ok(&root);
    assert_eq!(plan(&root)["status"], "no-change");
}

#[test]
fn review_pending_only_affects_plan_with_flag() {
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
    let changed = plan(&root);
    assert_eq!(changed["status"], "incremental");
    write_entries(
        &root,
        &entries_doc(
            &changed,
            vec![json!({
                "action": "needs_review",
                "id": "r2m-0001",
                "note": "结果计算已调整，需要确认通知顺序约束是否仍成立"
            })],
        ),
    );
    assert_eq!(apply_ok(&root)["entries"]["needs_review"], 1);

    let idle = plan(&root);
    assert_eq!(idle["status"], "no-change");
    assert_eq!(idle["summary"]["affected_memories"], 0);

    let pending = plan_with(&root, &["--review-pending"]);
    assert_eq!(pending["status"], "incremental");
    assert_eq!(pending["reason_code"], "pending-review");
    let affected = pending["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 1);
    assert_eq!(affected[0]["requires_action"], true);
    assert!(
        affected[0]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["code"] == "pending_review")
    );

    write_entries(&root, &entries_doc(&pending, vec![]));
    let failed = apply(&root);
    failed.assert_exit(1, "复核待复核记忆时缺少动作");
    assert!(
        failed.stderr.contains("没有对应动作"),
        "错误信息应指出缺少动作：{}",
        failed.stderr
    );

    write_entries(
        &root,
        &entries_doc(
            &pending,
            vec![json!({"action": "confirm", "id": "r2m-0001"})],
        ),
    );
    let confirmed = apply_ok(&root);
    assert_eq!(confirmed["entries"]["confirmed"], 1);
    let memories = dump(&root);
    assert_eq!(memories[0]["status"], "active");
    assert!(memories[0]["review_note"].is_null());
    verify_ok(&root);
    assert_eq!(plan(&root)["status"], "no-change");
}

#[test]
fn schema_upgrade_and_missing_baseline_commit_trigger_rebuild() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    let mut baseline = read_json(&root, BASELINE_FILE);
    baseline["schema"] = json!(2);
    std::fs::write(
        root.join(BASELINE_FILE),
        serde_json::to_vec_pretty(&baseline).unwrap(),
    )
    .unwrap();
    let upgraded = plan(&root);
    assert_eq!(upgraded["status"], "rebuild");
    assert_eq!(upgraded["reason_code"], "schema-upgrade");
    write_entries(
        &root,
        &entries_doc(
            &upgraded,
            vec![json!({"action": "confirm", "id": "r2m-0001"})],
        ),
    );
    assert_eq!(apply_ok(&root)["status"], "committed");
    assert_eq!(read_json(&root, BASELINE_FILE)["schema"], 1);
    verify_ok(&root);
    assert_eq!(plan(&root)["status"], "no-change");

    let mut baseline = read_json(&root, BASELINE_FILE);
    baseline["head"] = json!("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef");
    std::fs::write(
        root.join(BASELINE_FILE),
        serde_json::to_vec_pretty(&baseline).unwrap(),
    )
    .unwrap();
    let missing = plan(&root);
    assert_eq!(missing["status"], "rebuild");
    assert_eq!(missing["reason_code"], "baseline-commit-missing");
    write_entries(
        &root,
        &entries_doc(
            &missing,
            vec![json!({"action": "confirm", "id": "r2m-0001"})],
        ),
    );
    assert_eq!(apply_ok(&root)["status"], "committed");
    assert_eq!(plan(&root)["status"], "no-change");
    verify_ok(&root);
}
