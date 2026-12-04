mod support;

use support::*;

#[test]
fn four_fault_points_recover_to_identical_state() {
    let (base, sha) = base_repo();

    let expected_dir = copy_repo(base.root());
    let expected_root = expected_dir.path();
    let expected_plan = plan(expected_root);
    assert_eq!(expected_plan["status"], "initial");
    write_entries(
        expected_root,
        &entries_doc(&expected_plan, vec![create_entry(&sha)]),
    );
    let expected_apply = apply_ok(expected_root);
    assert_eq!(expected_apply["status"], "committed");
    let expected = target_snapshot(expected_root);
    assert!(!expected.is_empty());

    for fault in ["stage", "commit-point", "roll-forward", "baseline"] {
        let dir = copy_repo(base.root());
        let root = dir.path();
        let p = plan(root);
        assert_eq!(p["status"], "initial", "[{fault}] 初始计划");
        write_entries(root, &entries_doc(&p, vec![create_entry(&sha)]));

        let failed = apply_with_fault(root, fault);
        failed.assert_exit(70, &format!("[{fault}] 注入故障"));
        let partial = target_snapshot(root);
        match fault {
            "stage" => {
                assert!(
                    !has_commit_json(root),
                    "[stage] 提交点之前不应有 commit.json"
                );
                assert!(partial.is_empty(), "[stage] 不应对目标文件产生写入");
                assert!(!root.join(BASELINE_FILE).exists());
            }
            "commit-point" => {
                assert!(has_commit_json(root), "[commit-point] 应已写 commit.json");
                assert!(partial.is_empty(), "[commit-point] 前滚前不应写目标文件");
            }
            "roll-forward" => {
                assert!(has_commit_json(root), "[roll-forward] 应已写 commit.json");
                assert!(!partial.is_empty(), "[roll-forward] 应已前滚至少一个操作");
                assert_ne!(partial, expected, "[roll-forward] 故障时应处于部分提交状态");
            }
            "baseline" => {
                assert!(has_commit_json(root), "[baseline] 应已写 commit.json");
                assert_eq!(
                    memory_files(root).len(),
                    1,
                    "[baseline] 记忆文件应已全部前滚"
                );
                assert!(
                    !root.join(BASELINE_FILE).exists(),
                    "[baseline] 故障时基线尚未写入"
                );
            }
            _ => unreachable!(),
        }

        let retry = plan(root);
        if fault == "stage" {
            assert!(
                retry["recovered"].is_null(),
                "[stage] 提交点之前没有可前滚日志"
            );
            assert_eq!(retry["status"], "initial");
            write_entries(root, &entries_doc(&retry, vec![create_entry(&sha)]));
        } else {
            assert!(
                !retry["recovered"].is_null(),
                "[{fault}] 重试 plan 应报告 recovered"
            );
            assert_eq!(retry["status"], "no-change");
            write_entries(root, &entries_doc(&retry, vec![]));
        }

        let applied = apply_ok(root);
        if fault == "stage" {
            assert_eq!(applied["status"], "committed");
        } else {
            assert_eq!(applied["status"], "no-op");
        }

        let actual = target_snapshot(root);
        assert_same_snapshot(&expected, &actual, &format!("[{fault}] 重试后的最终状态"));
        assert_eq!(memory_files(root).len(), 1, "[{fault}] 不应有重复记忆文件");
        let memories = dump(root);
        assert_eq!(memories.len(), 1, "[{fault}] 不应有重复或遗漏的记忆");
        assert_eq!(memories[0]["id"], "r2m-0001");
        assert!(root.join(rule_path("r2m-0001")).is_file());
        assert!(!root.join(".claude/rules/r2m-r2m-0001.md").exists());
        verify_ok(root);
    }
}
