mod support;

use std::fs;

use serde_json::{Value, json};
use support::*;

fn inferred_entry(
    action: &str,
    title: &str,
    slug: &str,
    scope_paths: &[&str],
    evidence_path: &str,
) -> Value {
    json!({
        "action": action,
        "slug": slug,
        "title": title,
        "scope": {"paths": scope_paths},
        "decision": "保持目录约束。",
        "rationale": {"kind": "inferred", "text": "可能是因为目录约定。"},
        "consequence": "偏离目录约定会破坏既有结构。",
        "evidence": [{"kind": "file", "path": evidence_path}]
    })
}

#[test]
fn directory_rename_with_glob_scope_requires_action() {
    let mut repo = GitRepo::new();
    let root = repo.root().to_path_buf();
    repo.commit("base", &[("src/old/a.py", Some("x = 1\n"))]);
    let p = plan(&root);
    let mut entry = inferred_entry(
        "create",
        "目录约束",
        "dirmem",
        &["src/old/**"],
        "src/old/a.py",
    );
    entry["ref"] = json!("m1");
    write_entries(&root, &entries_doc(&p, vec![entry]));
    apply_ok(&root);

    repo.commit(
        "rename dir",
        &[("src/old/a.py", None), ("src/new/a.py", Some("x = 1\n"))],
    );
    let p = plan(&root);
    let affected = p["memories"]["affected"].as_array().unwrap();
    let item = affected
        .iter()
        .find(|item| item["id"] == "r2m-0001")
        .expect("记忆应受影响");
    assert_eq!(item["requires_action"], true, "{item}");
    assert!(
        item["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["code"] == "scope_changed"),
        "应报告 scope_changed：{}",
        item["reasons"]
    );

    write_entries(&root, &entries_doc(&p, vec![]));
    let failed = apply(&root);
    failed.assert_exit(1, "目录改名未处理时 apply");
    assert!(
        failed.stderr.contains("没有对应动作"),
        "错误信息应指出缺少动作：{}",
        failed.stderr
    );

    // 兜底：即使计划被手工删掉了受影响条目，提交前也必须拒绝失效的 active scope。
    let mut tampered: Value = read_json(&root, PLAN_FILE);
    tampered["memories"]["affected"] = json!([]);
    fs::write(
        root.join(PLAN_FILE),
        serde_json::to_vec_pretty(&tampered).unwrap(),
    )
    .unwrap();
    write_entries(&root, &entries_doc(&tampered, vec![]));
    let fallback = apply(&root);
    fallback.assert_exit(1, "计划被篡改后的 scope 兜底");
    assert!(
        fallback.stderr.contains("r2m-0001")
            && fallback.stderr.contains("src/old/**")
            && fallback.stderr.contains("scope 路径")
            && fallback.stderr.contains("请修订"),
        "错误信息应指明记忆、失效模式与修复方式：{}",
        fallback.stderr
    );

    // 兜底拒绝时该记忆可能不在 plan.memories.affected 中（这里模拟计划被删掉条目）；
    // entries 仍必须允许对它执行 revise，否则会话没有修复路径。
    assert_eq!(tampered["memories"]["affected"], json!([]));
    let mut revise = inferred_entry(
        "revise",
        "目录约束",
        "dirmem",
        &["src/new/**"],
        "src/new/a.py",
    );
    revise["id"] = json!("r2m-0001");
    revise["reason"] = json!("目录 src/old 改名为 src/new，更新适用范围");
    write_entries(&root, &entries_doc(&tampered, vec![revise]));
    apply_ok(&root);
    verify_ok(&root);
    assert_eq!(plan(&root)["status"], "no-change");
}

#[test]
fn needs_review_memory_may_keep_stale_glob_scope() {
    let mut repo = GitRepo::new();
    let root = repo.root().to_path_buf();
    repo.commit("base", &[("src/old/a.py", Some("x = 1\n"))]);
    let p = plan(&root);
    let mut entry = inferred_entry(
        "create",
        "目录约束",
        "dirmem",
        &["src/old/**"],
        "src/old/a.py",
    );
    entry["ref"] = json!("m1");
    write_entries(&root, &entries_doc(&p, vec![entry]));
    apply_ok(&root);

    repo.commit(
        "rename dir",
        &[("src/old/a.py", None), ("src/new/a.py", Some("x = 1\n"))],
    );
    let p = plan(&root);
    write_entries(
        &root,
        &entries_doc(
            &p,
            vec![
                json!({"action": "needs_review", "id": "r2m-0001", "note": "目录已改名，范围待确认"}),
            ],
        ),
    );
    apply_ok(&root);
    let memories = dump(&root);
    assert_eq!(memories[0]["status"], "needs_review");
    // needs_review 允许范围暂时失效，apply 兜底与 verify 都不报错。
    verify_ok(&root);
}

#[test]
fn supersede_before_create_still_backfills_supersedes() {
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

    let create = json!({
        "action": "create",
        "ref": "n1",
        "slug": "new-order",
        "title": "新的顺序约束",
        "scope": {"paths": ["src/pipeline.py"], "symbols": ["run"]},
        "decision": "保持新的结果计算顺序。",
        "rationale": {"kind": "inferred", "text": "可能是因为新顺序更稳定。"},
        "consequence": "改回旧顺序会破坏当前行为。",
        "evidence": [{"kind": "file", "path": "src/pipeline.py"}]
    });
    let supersede = json!({
        "action": "supersede",
        "id": "r2m-0001",
        "superseded_by": "n1",
        "note": "新决策取代旧决策"
    });
    // 故意把 supersede 写在 create 之前。
    write_entries(&root, &entries_doc(&p, vec![supersede, create]));
    apply_ok(&root);

    let memories = dump(&root);
    let old = find_memory(&memories, "r2m-0001").unwrap();
    assert_eq!(old["status"], "superseded");
    assert_eq!(old["superseded_by"], "r2m-0002");
    let new = find_memory(&memories, "r2m-0002").unwrap();
    assert_eq!(new["status"], "active");
    assert_eq!(new["supersedes"], json!(["r2m-0001"]));
    verify_ok(&root);
}

#[test]
fn quote_attribution_only_names_materials_that_contain_it() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);

    let mut entry = create_entry(&sha);
    entry["rationale"]["quote"] = json!("结果提交后发送通知。");
    entry["rationale"]["basis"] = json!(["commit", "doc"]);
    entry["evidence"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind": "doc", "path": "docs/design.md"}));
    write_entries(&root, &entries_doc(&p, vec![entry]));
    apply_ok(&root);

    let memories = dump(&root);
    let memory = find_memory(&memories, "r2m-0001").unwrap();
    assert_eq!(
        memory["rationale"]["quote_evidence"],
        json!([3]),
        "引文只出现在文档证据中"
    );

    let name = memory_files(&root)
        .into_iter()
        .find(|name| name.starts_with("r2m-0001"))
        .expect("记忆文件存在");
    let body = read_text(&root, &format!("{MEMORY_DIR}/{name}"));
    let quote_line = body
        .lines()
        .find(|line| line.starts_with("> 原文依据："))
        .expect("应有原文依据行");
    assert!(
        quote_line.contains("文档 docs/design.md"),
        "引文出处应只归属文档：{quote_line}"
    );
    assert!(
        !quote_line.contains("提交 "),
        "引文出处不应归属不含引文的提交：{quote_line}"
    );
    let label_line = body
        .lines()
        .find(|line| line.starts_with("- 理由依据："))
        .expect("应有理由依据行");
    assert!(
        label_line.contains("已记录（文档 docs/design.md）"),
        "{label_line}"
    );

    let rule = read_text(&root, &rule_path("r2m-0001"));
    let rationale_line = rule
        .lines()
        .find(|line| line.starts_with("- 理由："))
        .expect("规则应有理由行");
    assert!(
        rationale_line.contains("文档 docs/design.md") && !rationale_line.contains("提交 "),
        "规则中的理由出处应一致：{rationale_line}"
    );
    verify_ok(&root);
}

#[test]
fn actions_on_superseded_memory_are_rejected() {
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
    let create = json!({
        "action": "create",
        "ref": "n1",
        "slug": "new-order",
        "title": "新的顺序约束",
        "scope": {"paths": ["src/pipeline.py"], "symbols": ["run"]},
        "decision": "保持新的结果计算顺序。",
        "rationale": {"kind": "inferred", "text": "可能是因为新顺序更稳定。"},
        "consequence": "改回旧顺序会破坏当前行为。",
        "evidence": [{"kind": "file", "path": "src/pipeline.py"}]
    });
    write_entries(
        &root,
        &entries_doc(
            &p,
            vec![
                create,
                json!({"action": "supersede", "id": "r2m-0001", "superseded_by": "n1", "note": "新决策"}),
            ],
        ),
    );
    apply_ok(&root);

    repo.commit(
        "fix(pipeline): 再次调整结果计算\n",
        &[(
            "src/pipeline.py",
            Some(&PIPELINE.replace("value * 2", "value * 4")),
        )],
    );
    let p = plan(&root);
    assert_eq!(p["status"], "incremental");

    let revise = json!({
        "action": "revise",
        "id": "r2m-0001",
        "reason": "不应允许",
        "title": "不应生效",
        "scope": {"paths": ["src/pipeline.py"]},
        "decision": "不应生效",
        "rationale": {"kind": "inferred", "text": "不应生效"},
        "consequence": "不应生效",
        "evidence": [{"kind": "file", "path": "src/pipeline.py"}]
    });
    let attempts = [
        json!({"action": "confirm", "id": "r2m-0001"}),
        json!({"action": "needs_review", "id": "r2m-0001", "note": "不应允许"}),
        revise,
    ];
    for attempt in attempts {
        let action = attempt["action"].as_str().unwrap().to_string();
        write_entries(&root, &entries_doc(&p, vec![attempt]));
        let failed = apply(&root);
        failed.assert_exit(1, &format!("对 superseded 记忆执行 {action}"));
        assert!(
            failed.stderr.contains("只能对 active 或 needs_review"),
            "{action} 的错误信息应说明目标状态限制：{}",
            failed.stderr
        );
    }
    verify_ok(&root);

    // verify 必须捕获 active 记忆携带 superseded_by 的非法状态。
    let name = memory_files(&root)
        .into_iter()
        .find(|name| name.starts_with("r2m-0001"))
        .expect("记忆文件存在");
    let rel = format!("{MEMORY_DIR}/{name}");
    let text = read_text(&root, &rel).replace("status: superseded", "status: active");
    fs::write(root.join(&rel), text).unwrap();
    let verified = run(&root, &["verify"]);
    verified.assert_exit(1, "active 记忆带 superseded_by 的 verify");
    assert!(
        verified.stdout.contains("superseded_by"),
        "verify 应报告 superseded_by：{}",
        verified.stdout
    );
}

#[test]
fn rename_does_not_emit_stale_symbol_warning() {
    let (mut repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    build_initial(&root, &sha);

    repo.commit(
        "refactor(pipeline): pipeline.py 改名为 engine.py\n",
        &[("src/pipeline.py", None), ("src/engine.py", Some(PIPELINE))],
    );
    let p = plan(&root);
    let warnings = p["warnings"].as_array().unwrap();
    assert!(
        !warnings
            .iter()
            .any(|warning| warning.as_str().unwrap_or("").contains("符号")),
        "改名后的符号仍存在，不应告警：{warnings:?}"
    );
    assert_eq!(p["memories"]["affected"][0]["requires_action"], false);
}
