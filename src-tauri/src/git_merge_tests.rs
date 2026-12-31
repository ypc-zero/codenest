//! 所有真实写入仅发生在测试创建的临时仓库。检查模拟前后全部文件，包含对象、索引和引用日志。
use super::*;
use advance::merge::{preview, MergePreview};
use std::collections::BTreeMap;

#[path = "git_merge_apply_tests.rs"]
mod apply_tests;

/// 通过序列化后的完整引用预检并执行两种合并，拒绝替换成同提交的其他来源。
#[test]
fn selected_merge_and_conflict_without_tracking() {
    for conflict in [false, true] {
        let fixture = diverged(conflict);
        let root = &fixture.0;
        fixture.git(&["branch", "--unset-upstream"]);
        let config = fs::read(root.join(".git/config")).unwrap();
        let expected = repository(root).unwrap().write_token;
        let oid = fixture.git(&["rev-parse", "next"]).trim().to_owned();
        let view = advance::branch_compare(root, &expected, "refs/heads/next", &oid).unwrap();
        let mut comparison: advance::Comparison =
            serde_json::from_value(serde_json::to_value(view.comparison).unwrap()).unwrap();
        assert_eq!(comparison.reference.as_deref(), Some("refs/heads/next"));
        comparison.reference = Some(UPSTREAM.into());
        assert!(preview(root, &expected, &comparison).is_err());
        comparison.reference = Some("refs/heads/next".into());
        let result = preview(root, &expected, &comparison).unwrap();
        if conflict {
            advance::merge::start::apply_start(
                root,
                &expected,
                &comparison,
                &result.start.unwrap().token,
            )
            .unwrap();
            assert_eq!(fixture.git(&["rev-parse", "MERGE_HEAD"]).trim(), oid);
        } else {
            advance::merge::apply(
                root,
                &expected,
                &comparison,
                &result.confirmation.unwrap().token,
            )
            .unwrap();
            assert_eq!(fixture.git(&["rev-parse", "HEAD^2"]).trim(), oid);
        }
        assert_eq!(fs::read(root.join(".git/config")).unwrap(), config);
    }
}

/// 新入口不能绕过已有引用事务钩子，原有无冲突合并则由事务层执行并复核。
#[test]
fn start_preserves_reference_hook_policy() {
    let sample = diverged(true);
    let root = &sample.0;
    let hooks = root.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    sample.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
    fs::write(hooks.join("reference-transaction"), "#!/bin/sh\nexit 1\n").unwrap();
    let (expected, view) = inspect(root);
    let before = files(root);
    let result = preview(root, &expected, &view.comparison).unwrap();
    assert!(result.start.is_none());
    assert_eq!(files(root), before);
}

/// 跨模块验证真实启动后的现场能直接交给统一复核，手动消除文本标记后无需单独暂存。
#[test]
fn start_then_continue_checks_parents_and_index() {
    use crate::git::merge_flow;
    let sample = diverged(true);
    let root = &sample.0;
    let (expected, view) = inspect(root);
    let result = preview(root, &expected, &view.comparison).unwrap();
    let start = result.start.unwrap();
    advance::merge::start::apply_start(root, &expected, &view.comparison, &start.token).unwrap();
    fs::write(root.join("tracked"), "resolved\n").unwrap();
    let expected = crate::git::repository(root).unwrap().write_token;
    let token = merge_flow::flow(root, &expected).unwrap().token;
    let req = merge_flow::Request {
        expected,
        token,
        choices: vec![],
    };
    let review = merge_flow::review(root, &req).unwrap();
    assert!(!sample.git(&["ls-files", "-u"]).is_empty());
    merge_flow::apply(root, &req, &review.ticket).unwrap();
    assert_eq!(
        sample.git(&["show", "-s", "--format=%P"]).trim(),
        format!("{} {}", result.head, result.target)
    );
    assert_eq!(sample.git(&["show", "HEAD:tracked"]).trim(), "resolved");
    assert!(sample.git(&["ls-files", "-u"]).is_empty());
    assert!(sample.git(&["diff", "--cached", "--name-only"]).is_empty());
}

/// 预计冲突时只提供独立的发起确认。真实执行后按 Git 标记和索引核对，保留原始备份且不能重放。
#[test]
fn start_conflict_is_separate_and_preserves_originals() {
    let sample = diverged(true);
    let root = &sample.0;
    let (expected, view) = inspect(root);
    let before = files(root);
    let preview = preview(root, &expected, &view.comparison).unwrap();
    assert!(preview.confirmation.is_none());
    let start = preview
        .start
        .as_ref()
        .unwrap_or_else(|| panic!("{preview:?}"));
    assert_eq!(start.paths, ["tracked"]);
    assert_eq!(before, files(root));
    let submit =
        || advance::merge::start::apply_start(root, &expected, &view.comparison, &start.token);
    submit().unwrap();
    assert_eq!(head(&sample), preview.head);
    assert_eq!(
        sample.git(&["rev-parse", "MERGE_HEAD"]).trim(),
        preview.target
    );
    assert_eq!(
        fs::read(start.backup.join("index")).unwrap(),
        before[&root.join(".git/index")]
    );
    assert_eq!(fs::read(start.backup.join("file-0000")).unwrap(), b"ours\n");
    assert_eq!(sample.git(&["ls-files", "-u"]).lines().count(), 3);
    let after = files(root);
    assert!(submit().is_err());
    assert_eq!(after, files(root));
}

/// 确认期间被编辑或加锁时绝不能创建备份、写入对象或改动操作标记。
#[test]
fn start_conflict_rejects_stale_and_locked_checkout() {
    let sample = diverged(true);
    let root = &sample.0;
    let (expected, view) = inspect(root);
    for name in [".git/index.lock", "tracked"] {
        let start = preview(root, &expected, &view.comparison)
            .unwrap()
            .start
            .unwrap();
        fs::write(root.join(name), "edit\n").unwrap();
        let before = files(root);
        assert!(advance::merge::start::apply_start(
            root,
            &expected,
            &view.comparison,
            &start.token
        )
        .is_err());
        assert_eq!(before, files(root));
        if name.ends_with(".lock") {
            fs::remove_file(root.join(name)).unwrap();
        }
    }
}

/// 从普通快进样本派生分叉，选择互不干涉的编辑或同一行竞争。
fn diverged(conflict: bool) -> Fixture {
    let fixture = sample();
    fs::write(
        fixture.0.join(if conflict { "tracked" } else { "local" }),
        "ours\n",
    )
    .unwrap();
    fixture.git(&["commit", "-am", "本地提交"]);
    fixture
}

/// 逐字节记录真实文件，包括隐藏的 Git 目录。仅对本测试生成的不含链接的样本调用。
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut result = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            result.extend(files(&path));
        } else {
            result.insert(path.clone(), fs::read(path).unwrap());
        }
    }
    result
}

/// 经过与桌面端相同的序列化边界，并在返回结果之前核对工作树与对象库。
fn simulate(root: &Path, outcome: &str) -> MergePreview {
    let (expected, view) = inspect(root);
    let comparison =
        serde_json::from_value(serde_json::to_value(&view.comparison).unwrap()).unwrap();
    let before = files(root);
    let result = preview(root, &expected, &comparison).unwrap();
    assert!(before == files(root), "预检改变了原仓库");
    assert_eq!(result.outcome, outcome, "{result:?}");
    assert_eq!(result.target, view.comparison.target);
    assert_eq!(result.base, view.comparison.base);
    assert!(!result.truncated);
    result
}

/// 模拟与真实双亲合并的净变化一致，且本地独有路径不会被误列。
#[test]
fn clean_tree_matches_real_merge() {
    let fixture = diverged(false);
    let result = simulate(&fixture.0, "clean");
    assert_eq!(result.paths, ["tracked"]);
    fixture.git(&["merge", "--no-edit", &result.target]);
    assert_eq!(
        fixture
            .git(&["diff", "--name-only", &result.head, "HEAD"])
            .trim(),
        "tracked"
    );
    assert_eq!(
        fixture.git(&["show", "-s", "--format=%P"]).trim(),
        format!("{} {}", result.head, result.target)
    );
}

/// 真实冲突与隔离检查一致，第二次预检不会覆盖未解决的索引。
#[test]
fn conflict_matches_unmerged_index() {
    let fixture = diverged(true);
    let result = simulate(&fixture.0, "conflict");
    assert_eq!(result.paths, ["tracked"]);
    let output = fixture
        .git_command()
        .args(["merge", "--no-edit", &result.target])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        fixture
            .git(&["diff", "--name-only", "--diff-filter=U"])
            .trim(),
        "tracked"
    );
    simulate(&fixture.0, "blocked");
}

/// 同一对象换上游、反向请求、变动的上游与过期索引都要失效。
#[test]
fn stale_or_reversed_is_rejected() {
    let fixture = diverged(false);
    let root = &fixture.0;
    let (expected, view) = inspect(root);
    assert!(preview(root, &expected, view.reverse.as_ref().unwrap()).is_err());
    fixture.git(&["branch", "--set-upstream-to=next"]);
    assert!(preview(root, &expected, &view.comparison).is_err());
    fixture.git(&["branch", "--set-upstream-to=east/next"]);
    fixture.git(&["update-ref", UPSTREAM, "next~1"]);
    assert!(preview(root, &expected, &view.comparison).is_err());
    fixture.git(&["update-ref", UPSTREAM, "next"]);
    fs::write(root.join("local"), "staged").unwrap();
    fixture.git(&["add", "local"]);
    assert!(preview(root, &expected, &view.comparison).is_err());
    simulate(root, "blocked");
}

/// 未暂存变化、隐藏索引标记、外部锁、自动搁置及驱动都不能产生干净结论。
#[test]
fn guard_preserves_pending_work() {
    let fixture = diverged(true);
    let root = &fixture.0;
    for name in ["untracked", ".git/index.lock", ".git/MERGE_AUTOSTASH"] {
        fs::write(root.join(name), "test").unwrap();
        simulate(root, "blocked");
        fs::remove_file(root.join(name)).unwrap();
    }
    fixture.git(&["update-index", "--assume-unchanged", "tracked"]);
    simulate(root, "blocked");
    fixture.git(&["update-index", "--no-assume-unchanged", "tracked"]);
    fixture.git(&["config", "merge.example.driver", "echo secret > touched"]);
    fs::write(root.join(".git/info/attributes"), "tracked merge=example\n").unwrap();
    let message = simulate(root, "blocked").reason.unwrap();
    assert!(!message.contains("secret"));
    assert!(!root.join("touched").exists());
}

/// 被忽略路径虽然不会出现在状态清单中，也不应把覆盖它的合并展示为干净。
#[test]
fn ignored_destination_blocks_merge() {
    let fixture = diverged(false);
    fixture.git(&["update-ref", UPSTREAM, "next~1"]);
    fs::write(fixture.0.join(".git/info/exclude"), "temp\n").unwrap();
    fs::write(fixture.0.join("temp"), "keep").unwrap();
    assert!(simulate(&fixture.0, "blocked")
        .reason
        .unwrap()
        .contains("忽略"));
}

/// 关联工作树复用公共对象目录，SHA-256 二进制冲突不能退化为文本合并。
#[test]
fn linked_sha256_binary() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    fixture.git(&["init", "--object-format=sha256", "-b", "main"]);
    fixture.git(&["config", "core.autocrlf", "false"]);
    fs::write(root.join(".gitattributes"), "*.bin binary\n").unwrap();
    let path = root.join("文件 1.bin");
    fs::write(&path, "a\nb\nc\n").unwrap();
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-m", "base"]);
    fixture.git(&["branch", "topic"]);
    fs::write(&path, "A\nb\nc\n").unwrap();
    fixture.git(&["commit", "-am", "first"]);
    fixture.git(&["switch", "topic"]);
    fs::write(&path, "a\nb\nC\n").unwrap();
    fixture.git(&["commit", "-am", "last"]);
    fixture.git(&["worktree", "add", "linked", "main"]);
    fixture.git(&["branch", "--set-upstream-to=topic", "main"]);
    let before = files(root);
    assert_eq!(
        simulate(&root.join("linked"), "conflict").paths,
        ["文件 1.bin"]
    );
    assert!(before == files(root));
}
