mod support;

use std::collections::BTreeSet;
use std::fs;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use support::*;

fn infer_create(ref_: &str, slug: &str, title: &str) -> Value {
    json!({
        "action": "create",
        "ref": ref_,
        "slug": slug,
        "title": title,
        "scope": {"paths": ["src/pipeline.py"], "symbols": ["run"]},
        "decision": "保持既有顺序。",
        "rationale": {"kind": "inferred", "text": "可能是因为顺序有约束。"},
        "consequence": "顺序改变会破坏既有行为。",
        "evidence": [{"kind": "file", "path": "src/pipeline.py"}]
    })
}

#[test]
fn concurrent_applies_do_not_both_commit() {
    let (repo, _sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);
    assert_eq!(p["status"], "initial");
    let entries: Vec<Value> = (0..150)
        .map(|i| {
            infer_create(
                &format!("n{i}"),
                &format!("slug-{i:03}"),
                &format!("并发记忆 {i:03}"),
            )
        })
        .collect();
    write_entries(&root, &entries_doc(&p, entries));

    let spawn = || {
        Command::new(EXE)
            .current_dir(&root)
            .args(["--format", "json", "apply"])
            .env_remove("R2M_FAULT")
            .env_remove("R2M_LOCK_TIMEOUT_MS")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("启动并发 apply")
    };
    let first = spawn();
    let second = spawn();
    let first = first.wait_with_output().expect("等待 apply A");
    let second = second.wait_with_output().expect("等待 apply B");
    let codes = [
        first.status.code().unwrap_or(-1),
        second.status.code().unwrap_or(-1),
    ];
    assert_eq!(
        codes.iter().filter(|code| **code == 0).count(),
        1,
        "两个并发 apply 只能有一个成功：{codes:?}\nA stderr:\n{}\nB stderr:\n{}",
        String::from_utf8_lossy(&first.stderr),
        String::from_utf8_lossy(&second.stderr)
    );

    let memories = dump(&root);
    assert_eq!(memories.len(), 150, "应恰好写入 150 条记忆");
    let ids: BTreeSet<&str> = memories.iter().filter_map(|m| m["id"].as_str()).collect();
    assert_eq!(ids.len(), 150, "不应出现重复 ID");
    verify_ok(&root);
}

#[test]
fn lock_timeout_reports_another_process() {
    let (repo, _sha) = base_repo();
    let root = repo.root().to_path_buf();
    let work = root.join(WORK_DIR);
    fs::create_dir_all(&work).unwrap();
    let lock_path = work.join("lock");
    fs::write(&lock_path, b"").unwrap();
    let ready = root.join("flock-ready");

    let mut holder = Command::new("flock")
        .arg("-x")
        .arg(&lock_path)
        .arg("-c")
        .arg(format!(
            "touch {}; sleep 5",
            ready.to_string_lossy().replace('\'', "'\\''")
        ))
        .spawn()
        .expect("启动 flock 持锁进程");
    for _ in 0..100 {
        if ready.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(ready.exists(), "flock 未能及时取得锁");

    let busy = run_with_env(
        &root,
        &["--format", "json", "status"],
        &[("R2M_LOCK_TIMEOUT_MS", "200")],
    );
    busy.assert_exit(2, "锁被占用时的 status");
    assert!(
        busy.stderr.contains("另一个 r2m 进程正在运行"),
        "错误信息应说明另一个进程持有锁：{}",
        busy.stderr
    );

    let _ = holder.kill();
    let _ = holder.wait();
    run(&root, &["--format", "json", "status"]).assert_success("锁释放后的 status");
}

#[test]
fn plan_waits_for_apply_instead_of_deleting_staging() {
    let (repo, _sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);
    let entries: Vec<Value> = (0..250)
        .map(|i| {
            infer_create(
                &format!("n{i}"),
                &format!("slug-{i:03}"),
                &format!("竞态记忆 {i:03}"),
            )
        })
        .collect();
    write_entries(&root, &entries_doc(&p, entries));

    let mut apply = Command::new(EXE)
        .current_dir(&root)
        .args(["--format", "json", "apply"])
        .env_remove("R2M_FAULT")
        .env_remove("R2M_LOCK_TIMEOUT_MS")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 apply");

    // 等 apply 取得锁并开始 staging，再启动 plan；否则 plan 可能先写掉
    // plan.json，使 apply 的 entries.plan_id 不匹配。
    let staging = root.join(WORK_DIR).join("staging");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let staged = fs::read_dir(&staging)
            .map(|entries| entries.count())
            .unwrap_or(0);
        let finished = apply.try_wait().expect("查询 apply 状态").is_some();
        if staged > 0 || finished || std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }

    for _ in 0..5 {
        let planner = run(&root, &["--format", "json", "plan"]);
        planner.assert_success("与 apply 并发的 plan");
        let value = planner.json();
        assert!(
            value["status"] == "no-change" || value["status"] == "incremental",
            "plan 状态异常：{}",
            value["status"]
        );
    }
    let output = apply.wait_with_output().expect("等待 apply");
    assert_eq!(
        output.status.code(),
        Some(0),
        "apply 应成功：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!has_commit_json(&root), "提交完成后不应残留 commit.json");
    let staging = root.join(WORK_DIR).join("staging");
    let leftover = fs::read_dir(&staging)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(leftover, 0, "提交完成后 staging 应为空");
    assert_eq!(dump(&root).len(), 250);
    verify_ok(&root);
}

#[test]
fn recovery_reports_missing_staged_file() {
    let (repo, sha) = base_repo();
    let root = repo.root().to_path_buf();
    let p = plan(&root);
    write_entries(&root, &entries_doc(&p, vec![create_entry(&sha)]));
    apply_with_fault(&root, "commit-point").assert_exit(70, "注入 commit-point 故障");
    assert!(has_commit_json(&root));

    let staging = root.join(WORK_DIR).join("staging");
    let first = fs::read_dir(&staging)
        .unwrap()
        .next()
        .expect("应有暂存文件")
        .unwrap()
        .path();
    fs::remove_file(&first).unwrap();

    let broken = run(&root, &["--format", "json", "status"]);
    broken.assert_exit(2, "暂存文件缺失时的恢复");
    assert!(
        broken.stderr.contains("提交无法前滚：暂存文件缺失"),
        "错误信息应说明暂存文件缺失：{}",
        broken.stderr
    );
    let recover = run(&root, &["--format", "json", "recover"]);
    recover.assert_exit(2, "暂存文件缺失时的 recover");
    assert!(
        recover.stderr.contains("提交无法前滚：暂存文件缺失"),
        "recover 也应给出明确错误：{}",
        recover.stderr
    );
    assert!(has_commit_json(&root), "无法前滚时应保留 commit.json");
}

#[test]
fn dump_lookup_and_verify_recover_before_reading() {
    let (base, sha) = base_repo();
    for command in ["dump", "lookup", "verify"] {
        let dir = copy_repo(base.root());
        let root = dir.path();
        let p = plan(root);
        write_entries(root, &entries_doc(&p, vec![create_entry(&sha)]));
        apply_with_fault(root, "baseline")
            .assert_exit(70, &format!("[{command}] 注入 baseline 故障"));
        assert!(has_commit_json(root));
        assert!(!root.join(BASELINE_FILE).exists());

        match command {
            "dump" => {
                let memories = dump(root);
                assert_eq!(memories.len(), 1, "[dump] 前滚后应读到记忆");
            }
            "lookup" => {
                let found = lookup(root, &["src/pipeline.py"]);
                assert_eq!(found.len(), 1, "[lookup] 前滚后应找到记忆");
            }
            "verify" => {
                verify_ok(root);
            }
            _ => unreachable!(),
        }
        assert!(
            !has_commit_json(root),
            "[{command}] 启动时应已前滚并删除 commit.json"
        );
        assert!(
            root.join(BASELINE_FILE).is_file(),
            "[{command}] 前滚后应写入基线"
        );
    }
}
