mod support;

use serde_json::json;
use support::*;

#[test]
fn initial_apply_no_change_dump_and_lookup() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();

    let (first_plan, applied) = build_initial(&root, &sha);
    assert_eq!(first_plan["schema"], 1);
    assert_eq!(applied["status"], "committed");
    assert_eq!(applied["entries"]["created"], 1);
    assert!(root.join(rule_path("r2m-0001")).is_file());
    assert!(!root.join(".claude/rules/r2m-r2m-0001.md").exists());

    let baseline = read_json(&root, BASELINE_FILE);
    assert!(
        baseline.get("updated_at").is_none(),
        "baseline.json 不得包含 updated_at"
    );
    assert_eq!(baseline["next_id"], 2);

    let memories = dump(&root);
    assert_eq!(memories.len(), 1);
    let memory = &memories[0];
    assert_eq!(memory["id"], "r2m-0001");
    assert_eq!(memory["slug"], "notify-after-commit");
    assert_eq!(memory["status"], "active");
    assert_eq!(memory["rationale"]["kind"], "recorded");
    assert_eq!(memory["rationale"]["quote"], QUOTE);
    assert_eq!(memory["evidence"].as_array().unwrap().len(), 3);
    assert!(memory.get("updated").is_none(), "记忆不得包含 updated");
    assert_eq!(memory["supersedes"], json!([]));
    assert!(memory["superseded_by"].is_null());
    assert!(memory["review_note"].is_null());
    assert_eq!(memory["baseline"], first_plan["head"]);

    let found = lookup(&root, &["src/pipeline.py"]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["id"], "r2m-0001");
    assert!(lookup(&root, &["src/other.py"]).is_empty());

    let second_plan = plan(&root);
    assert_eq!(second_plan["status"], "no-change");
    assert!(second_plan["reason_code"].is_null());
    assert_eq!(second_plan["summary"]["changed_files"], 0);
    assert_eq!(second_plan["summary"]["affected_memories"], 0);

    let before = target_snapshot(&root);
    write_entries(&root, &entries_doc(&second_plan, vec![]));
    let noop = apply_ok(&root);
    assert_eq!(noop["status"], "no-op");
    assert_eq!(noop["writes"]["total"], 0);
    let after = target_snapshot(&root);
    assert_same_snapshot(&before, &after, "no-change apply");

    verify_ok(&root);
}

#[test]
fn pure_rename_is_rewritten_without_action() {
    let (mut repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    let rename_sha = repo.commit(
        "refactor(pipeline): pipeline.py 改名为 engine.py\n",
        &[("src/pipeline.py", None), ("src/engine.py", Some(PIPELINE))],
    );

    let p = plan(&root);
    assert_eq!(p["status"], "incremental");
    let affected = p["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 1);
    assert_eq!(affected[0]["id"], "r2m-0001");
    assert_eq!(affected[0]["requires_action"], false);
    let reason = &affected[0]["reasons"][0];
    assert_eq!(reason["code"], "evidence_renamed");
    assert_eq!(reason["similarity"], 100);
    assert_eq!(reason["old_path"], "src/pipeline.py");
    assert_eq!(reason["new_path"], "src/engine.py");
    assert_eq!(p["memories"]["mechanical"].as_array().unwrap().len(), 1);
    assert_eq!(p["memories"]["mechanical"][0]["from"], "src/pipeline.py");
    assert_eq!(p["memories"]["mechanical"][0]["to"], "src/engine.py");

    write_entries(&root, &entries_doc(&p, vec![]));
    let applied = apply_ok(&root);
    assert_eq!(applied["status"], "committed");
    assert_eq!(applied["mechanical_renames"].as_array().unwrap().len(), 1);

    let memories = dump(&root);
    let memory = find_memory(&memories, "r2m-0001").expect("记忆存在");
    assert_eq!(memory["scope"]["paths"], json!(["src/engine.py"]));
    assert_eq!(memory["evidence"][2]["path"], "src/engine.py");
    assert_eq!(memory["baseline"], rename_sha);
    assert!(root.join(rule_path("r2m-0001")).is_file());
    assert!(!root.join(".claude/rules/r2m-r2m-0001.md").exists());
    verify_ok(&root);

    let next = plan(&root);
    assert_eq!(next["status"], "no-change");
}

#[test]
fn non_pure_rename_requires_an_action() {
    let (mut repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    let modified = format!("{PIPELINE}\n# 改名时补充的说明\ndef helper():\n    return 42\n");
    repo.commit(
        "refactor(pipeline): pipeline.py 改名为 engine.py 并增加辅助函数\n",
        &[
            ("src/pipeline.py", None),
            ("src/engine.py", Some(&modified)),
        ],
    );

    let p = plan(&root);
    assert_eq!(p["status"], "incremental");
    let affected = p["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 1);
    assert_eq!(affected[0]["requires_action"], true);
    let reason = affected[0]["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .find(|reason| reason["code"] == "evidence_renamed")
        .expect("应有 evidence_renamed");
    let similarity = reason["similarity"].as_u64().unwrap();
    assert!(similarity < 100 && similarity >= 50, "相似度 {similarity}");

    let before = target_snapshot(&root);
    write_entries(&root, &entries_doc(&p, vec![]));
    let failed = apply(&root);
    failed.assert_exit(1, "非纯改名未处理时 apply");
    assert!(
        failed.stderr.contains("没有对应动作"),
        "错误信息应说明缺少动作：{}",
        failed.stderr
    );
    let after = target_snapshot(&root);
    assert_same_snapshot(&before, &after, "校验失败前后的目标文件");

    let mut revise = create_entry(&sha);
    let obj = revise.as_object_mut().unwrap();
    obj.insert("action".to_string(), json!("revise"));
    obj.insert("id".to_string(), json!("r2m-0001"));
    obj.insert(
        "reason".to_string(),
        json!("pipeline.py 改名为 engine.py，且内容有修改"),
    );
    obj.remove("ref");
    revise["scope"] = json!({"paths": ["src/engine.py"], "symbols": ["run"]});
    revise["evidence"][2]["path"] = json!("src/engine.py");
    write_entries(&root, &entries_doc(&p, vec![revise]));
    let applied = apply_ok(&root);
    assert_eq!(applied["entries"]["revised"], 1);
    assert_eq!(applied["entries"]["created"], 0);

    let memories = dump(&root);
    let memory = find_memory(&memories, "r2m-0001").expect("记忆存在");
    assert_eq!(memory["scope"]["paths"], json!(["src/engine.py"]));
    assert_eq!(memory["evidence"][2]["path"], "src/engine.py");
    assert!(root.join(rule_path("r2m-0001")).is_file());
    verify_ok(&root);
}

#[test]
fn supersede_moves_old_memory_out_of_current_view() {
    let (mut repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    let changed = format!("{PIPELINE}\n# 通知不再承担结果可见性保证\n");
    let new_sha = repo.commit(
        "feat(pipeline): 消费者改为轮询重试，通知改到提交之前发送\n\n消费者改为轮询重试，通知不再承担结果可见性保证。\n",
        &[
            ("src/pipeline.py", Some(&changed)),
            (
                "docs/adr/0002-notify-before-commit.md",
                Some("# ADR 0002\n\n消费者改为轮询重试。\n"),
            ),
        ],
    );

    let p = plan(&root);
    assert_eq!(p["status"], "incremental");
    let old_affected = p["memories"]["affected"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == "r2m-0001")
        .expect("旧记忆应受影响");
    assert_eq!(old_affected["requires_action"], true);

    let new_entry = json!({
        "action": "create",
        "ref": "n1",
        "slug": "notify-before-commit",
        "title": "通知改在结果提交之前发送",
        "scope": {
            "paths": ["src/pipeline.py"],
            "symbols": ["run"]
        },
        "decision": "先调用 notifier.send 再调用 store.commit，消费者自行轮询结果。",
        "rationale": {
            "kind": "recorded",
            "text": "消费者已改为轮询重试，通知不再承担结果可见性保证。",
            "quote": "消费者改为轮询重试，通知不再承担结果可见性保证。",
            "basis": ["commit"]
        },
        "consequence": "若把通知移回提交之后，会平白增加端到端延迟。",
        "evidence": [
            {"kind": "commit", "ref": new_sha, "note": "通知改到提交之前"},
            {"kind": "test", "path": "tests/test_pipeline.py", "symbol": "test_notify_after_commit"},
            {"kind": "file", "path": "src/pipeline.py", "lines": "7-8"}
        ]
    });
    let supersede = json!({
        "action": "supersede",
        "id": "r2m-0001",
        "superseded_by": "n1",
        "note": "ADR 0002 取代旧决策：消费者改为轮询重试"
    });
    write_entries(&root, &entries_doc(&p, vec![new_entry, supersede]));
    let applied = apply_ok(&root);
    assert_eq!(applied["entries"]["created"], 1);
    assert_eq!(applied["entries"]["superseded"], 1);

    let memories = dump(&root);
    assert_eq!(memories.len(), 2);
    let old = find_memory(&memories, "r2m-0001").expect("旧记忆仍保留");
    assert_eq!(old["status"], "superseded");
    assert_eq!(old["superseded_by"], "r2m-0002");
    let new = find_memory(&memories, "r2m-0002").expect("新记忆存在");
    assert_eq!(new["status"], "active");
    assert_eq!(new["supersedes"], json!(["r2m-0001"]));

    assert!(root.join(rule_path("r2m-0002")).is_file());
    assert!(!root.join(rule_path("r2m-0001")).exists());
    assert!(!root.join(".claude/rules/r2m-r2m-0001.md").exists());

    let current = lookup(&root, &["src/pipeline.py"]);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0]["id"], "r2m-0002");
    verify_ok(&root);

    let next = plan(&root);
    assert_eq!(next["status"], "no-change");
}

#[test]
fn missing_citation_auto_marks_needs_review() {
    let (mut repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    repo.commit(
        "test(pipeline): 删除通知顺序测试\n",
        &[("tests/test_pipeline.py", None)],
    );

    let p = plan(&root);
    assert_eq!(p["status"], "incremental");
    let affected = p["memories"]["affected"].as_array().unwrap();
    assert_eq!(affected.len(), 1);
    assert_eq!(affected[0]["requires_action"], true);
    assert!(
        affected[0]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["code"] == "evidence_missing")
    );

    write_entries(&root, &entries_doc(&p, vec![]));
    let applied = apply_ok(&root);
    assert_eq!(applied["status"], "committed");
    let auto = applied["auto_needs_review"].as_array().unwrap();
    assert_eq!(auto.len(), 1);
    assert_eq!(auto[0]["id"], "r2m-0001");

    let memories = dump(&root);
    let memory = find_memory(&memories, "r2m-0001").expect("记忆存在");
    assert_eq!(memory["status"], "needs_review");
    assert!(
        memory["review_note"]
            .as_str()
            .unwrap()
            .contains("tests/test_pipeline.py"),
        "复核原因应包含缺失路径：{}",
        memory["review_note"]
    );

    let next = plan(&root);
    assert_eq!(next["status"], "no-change");
    write_entries(&root, &entries_doc(&next, vec![]));
    let noop = apply_ok(&root);
    assert_eq!(noop["status"], "no-op");
}

#[test]
fn status_reports_baseline_and_recover_is_clean_without_interruption() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    let status = run(&root, &["--format", "json", "status"]);
    status.assert_success("status");
    let value = status.json();
    assert_eq!(value["status"], "ok");
    assert_eq!(value["baseline"]["head"], sha);
    assert_eq!(value["baseline"]["next_id"], 2);
    assert_eq!(value["current_memories"], 1);
    assert_eq!(value["pending_review"], 0);
    assert_eq!(value["interrupted_commit"], false);
    assert_eq!(value["dirty"], false);

    std::fs::write(
        root.join("src/pipeline.py"),
        format!("{PIPELINE}\n# 未提交改动\n"),
    )
    .unwrap();
    let dirty = run(&root, &["--format", "json", "status"]);
    dirty.assert_success("脏工作区 status");
    assert_eq!(dirty.json()["dirty"], true);

    let recovered = run(&root, &["--format", "json", "recover"]);
    recovered.assert_success("recover");
    let value = recovered.json();
    assert_eq!(value["status"], "clean");
    assert!(value["recovered"].is_null());
}
