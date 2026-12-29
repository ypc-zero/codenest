//! 每个样本拥有自己的仓库和独立配置。仅通过本地引用模拟上次获取的结果，不建立网络连接。

use super::{
    link_upstream::{self, Preview},
    push_wire_tests::fixture,
    *,
};

/// 远端分支名可以不同于当前的本地分支，同时保留嵌套目录和中文。
const OTHER: &str = "发布/准备";
/// 只有这个远端的本地跟踪引用是本组大部分用例的候选来源。
const REMOTE: &str = "origin";

/// 创建保留两个提交、两个远端跟踪位置及一个 HEAD 别名的独立工作树。
fn sample() -> (Fixture, Fixture, String, String) {
    let (work, bare, base, head) = fixture();
    work.git(&["remote", "add", REMOTE, bare.0.to_str().unwrap()]);
    work.git(&["update-ref", "refs/remotes/origin/main", &base]);
    work.git(&["update-ref", &format!("refs/remotes/origin/{OTHER}"), &head]);
    work.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    (work, bare, base, head)
}

/// 根据页面已有的写入版本，在原生侧获取一次独立预览。
fn inspect(root: &Path, name: &str) -> (String, Preview) {
    let expected = repository(root).unwrap().write_token;
    let view = link_upstream::preview(root, &expected, REMOTE, name).unwrap();
    (expected, view)
}

/// 从子项目关联一个异名分支。即使存在分层改动，也只允许本机指定的两项配置变化。
#[test]
fn link_upstream_keeps_files_and_refs_and_allows_different_names() {
    let (work, bare, base, head) = sample();
    let child = work.0.join("子项目");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("文件"), "已经暂存").unwrap();
    work.git(&["add", "."]);
    fs::write(child.join("文件"), "还在修改").unwrap();
    fs::write(child.join("草稿"), "未跟踪").unwrap();
    work.git(&["config", "branch.main.description", "保留备注"]);
    let refs = work.git(&["show-ref"]);
    let index = fs::read(work.0.join(".git/index")).unwrap();
    let config = fs::read(work.0.join(".git/config")).unwrap();
    let (expected, view) = inspect(&child, OTHER);
    assert_eq!(view.head, head);
    assert_eq!(view.target, head);
    assert_eq!((view.ahead, view.behind), (0, 0));
    assert_eq!(view.upstream, format!("origin/{OTHER}"));
    assert_eq!(view.branch, "main");
    assert!(!serde_json::to_string(&view)
        .unwrap()
        .contains(bare.0.file_name().unwrap().to_str().unwrap()));
    assert_eq!(fs::read(work.0.join(".git/config")).unwrap(), config);
    assert_eq!(
        link_upstream::apply(&child, &expected, REMOTE, OTHER, &view.token),
        Ok(None)
    );
    assert_eq!(
        work.git(&["config", "--get-all", "branch.main.remote"])
            .trim(),
        REMOTE
    );
    assert_eq!(
        work.git(&["config", "--get-all", "branch.main.merge"])
            .trim(),
        format!("refs/heads/{OTHER}")
    );
    assert_eq!(
        work.git(&["config", "--get", "branch.main.description"])
            .trim(),
        "保留备注"
    );
    assert_eq!(work.git(&["rev-parse", "@{upstream}"]).trim(), head);
    assert_eq!(
        bare.git(&["show-ref"]).trim(),
        format!("{base} refs/heads/main")
    );
    assert_eq!(work.git(&["show-ref"]), refs);
    assert_eq!(fs::read(work.0.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read_to_string(child.join("文件")).unwrap(), "还在修改");
    assert_eq!(fs::read_to_string(child.join("草稿")).unwrap(), "未跟踪");
    assert!(link_upstream::apply(&child, &expected, REMOTE, OTHER, &view.token).is_err());
    assert!(link_upstream::choices(&child, &expected, REMOTE).is_err());
}

/// 关联时两端不必在同一提交。设置后沿用原有的推送预览，不会擅自发送已领先的提交。
#[test]
fn link_upstream_ahead_branch_reuses_ordinary_push_preview() {
    let (work, bare, base, head) = sample();
    let (expected, view) = inspect(&work.0, "main");
    assert_eq!((view.ahead, view.behind), (1, 0));
    assert_eq!(view.target, base);
    assert_eq!(view.head, head);
    assert_eq!(
        link_upstream::apply(&work.0, &expected, REMOTE, "main", &view.token),
        Ok(None)
    );
    let push = push::preview(&work.0, &expected).unwrap();
    assert_eq!(push.upstream, "origin/main");
    assert_eq!(push.ahead, 1);
    assert!(push.token.is_some(), "{:?}", push.blocked_reason);
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
}

/// 候选只含有效映射的直接提交。失效的符号别名、HEAD、标签、其他远端及被规则排除的引用不能伪装成目标。
#[test]
fn link_upstream_filters_excluded_refs_and_never_contacts_a_remote() {
    let (work, _, base, _) = sample();
    work.git(&[
        "remote",
        "set-url",
        REMOTE,
        "https://example.invalid/private/repository",
    ]);
    work.git(&[
        "remote",
        "add",
        "backup",
        "https://example.invalid/private/other",
    ]);
    work.git(&["update-ref", "refs/remotes/backup/backup-only", &base]);
    // Git 允许这些跟踪引用存在，分支名称歧义不能让其他正常候选一并失效。
    for name in [
        "ORIG_HEAD",
        "m\u{200b}ain",
        "release\u{202e}123",
        "(detached)",
        "refs/heads/sample",
        &"f".repeat(40),
    ] {
        work.git(&["update-ref", &format!("refs/remotes/origin/{name}"), &base]);
    }
    work.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "^refs/heads/blocked/*",
    ]);
    work.git(&["update-ref", "refs/remotes/origin/blocked/one", &base]);
    work.git(&[
        "symbolic-ref",
        "refs/remotes/origin/alias",
        "refs/remotes/origin/blocked/one",
    ]);
    work.git(&["tag", "-a", "sample", "-m", "测试"]);
    work.git(&[
        "update-ref",
        "refs/remotes/origin/annotated",
        "refs/tags/sample",
    ]);
    let expected = repository(&work.0).unwrap().write_token;
    assert_eq!(
        link_upstream::choices(&work.0, &expected, REMOTE).unwrap(),
        ["main", OTHER]
    );
    assert_eq!(
        link_upstream::choices(&work.0, &expected, "backup").unwrap(),
        ["backup-only"]
    );
    for short in [
        "HEAD",
        "alias",
        "blocked/one",
        "backup-only",
        "missing",
        "annotated",
        "../main",
        "@{-1}",
        "m\u{200b}ain",
        "release\u{202e}123",
        "-u",
        "refs/heads/main",
    ] {
        assert!(
            link_upstream::preview(&work.0, &expected, REMOTE, short).is_err(),
            "{short}"
        );
    }
    assert!(link_upstream::choices(&work.0, &expected, "https://example.invalid").is_err());
    let view = link_upstream::preview(&work.0, &expected, REMOTE, "main").unwrap();
    assert!(!serde_json::to_string(&view)
        .unwrap()
        .contains("example.invalid"));
    assert_eq!(
        link_upstream::apply(&work.0, &expected, REMOTE, "main", &view.token),
        Ok(None)
    );
}

/// 确认不可改选同位置的另一分支、另一远端，或在地址变化和引用移动后沿用。
#[test]
fn link_upstream_rejects_swapped_or_stale_targets_and_external_locks() {
    let (work, bare, base, head) = sample();
    let root = &work.0;
    work.git(&["remote", "add", "backup", bare.0.to_str().unwrap()]);
    work.git(&["update-ref", "refs/remotes/backup/main", &base]);
    work.git(&["update-ref", "refs/remotes/origin/alias-tip", &base]);
    let (expected, view) = inspect(root, "main");
    let config = fs::read(root.join(".git/config")).unwrap();
    assert!(link_upstream::apply(root, &expected, "backup", "main", &view.token).is_err());
    assert!(link_upstream::apply(root, &expected, REMOTE, "alias-tip", &view.token).is_err());
    let lock = root.join(".git/config.lock");
    fs::write(&lock, "外部锁").unwrap();
    assert!(link_upstream::apply(root, &expected, REMOTE, "main", &view.token).is_err());
    assert_eq!(fs::read_to_string(&lock).unwrap(), "外部锁");
    fs::remove_file(&lock).unwrap();
    work.git(&["update-ref", "refs/remotes/origin/main", &head, &base]);
    assert!(link_upstream::apply(root, &expected, REMOTE, "main", &view.token).is_err());
    assert_eq!(fs::read(root.join(".git/config")).unwrap(), config);
    let (expected, view) = inspect(root, "main");
    work.git(&[
        "remote",
        "set-url",
        REMOTE,
        "https://example.invalid/private/changed",
    ]);
    assert!(link_upstream::apply(root, &expected, REMOTE, "main", &view.token).is_err());
    assert_eq!(tracking::read(root).unwrap().state, "none");
    assert_eq!(
        work.git(&["rev-parse", "refs/remotes/origin/main"]).trim(),
        head
    );
}

/// 抵御仅部分配置的本地分支、丢失上游的分支、分离 HEAD 和未提交的空分支。
#[test]
fn link_upstream_does_not_repair_or_replace_existing_branch_configuration() {
    let (work, _, _, _) = sample();
    let root = &work.0;
    let (expected, view) = inspect(root, "main");
    work.git(&["config", "branch.main.remote", "origin"]);
    assert!(link_upstream::apply(root, &expected, REMOTE, "main", &view.token).is_err());
    work.git(&["config", "branch.main.merge", "refs/heads/gone"]);
    assert_eq!(tracking::read(root).unwrap().state, "gone");
    assert!(link_upstream::choices(root, &expected, REMOTE).is_err());
    assert_eq!(
        work.git(&["config", "branch.main.merge"]).trim(),
        "refs/heads/gone"
    );
    work.git(&["switch", "--detach"]);
    let expected = repository(root).unwrap().write_token;
    assert!(link_upstream::choices(root, &expected, REMOTE).is_err());
    let empty = Fixture::new();
    empty.init();
    empty.git(&[
        "remote",
        "add",
        REMOTE,
        "https://example.invalid/private/repository",
    ]);
    let expected = repository(&empty.0).unwrap().write_token;
    assert!(link_upstream::preview(&empty.0, &expected, REMOTE, "main").is_err());
}

/// 分叉仍可以选择上游。关联只设置比较目标，不解决分叉、自动合并、改动任一端或假设可以推送。
#[test]
fn link_upstream_allows_diverged_histories_and_refuses_in_progress_merges() {
    let (work, _bare, base, head) = sample();
    work.git(&["switch", "-c", "peer", &base]);
    work.git(&["commit", "--allow-empty", "-m", "同伴提交"]);
    let peer = work.git(&["rev-parse", "HEAD"]).trim().to_owned();
    work.git(&["switch", "main"]);
    work.git(&["update-ref", "refs/remotes/origin/main", &peer, &base]);
    let before = work.git(&["show-ref"]);
    let (expected, view) = inspect(&work.0, "main");
    assert_eq!((view.ahead, view.behind), (1, 1));
    assert_eq!(view.head, head);
    assert_eq!(view.target, peer);
    let merge = work.0.join(".git/MERGE_HEAD");
    fs::write(&merge, format!("{peer}\n")).unwrap();
    assert!(link_upstream::apply(&work.0, &expected, REMOTE, "main", &view.token).is_err());
    assert_eq!(fs::read_to_string(&merge).unwrap().trim(), peer);
    fs::remove_file(merge).unwrap();
    let (expected, view) = inspect(&work.0, "main");
    assert_eq!(
        link_upstream::apply(&work.0, &expected, REMOTE, "main", &view.token),
        Ok(None)
    );
    assert_eq!(work.git(&["show-ref"]), before);
    assert_eq!(work.git(&["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(work.git(&["rev-parse", "@{upstream}"]).trim(), peer);
    let result = push::preview(&work.0, &expected).unwrap();
    assert!(result.token.is_none());
}

/// 关联工作树使用主仓库配置和互斥锁。等待手动重试后仍然只更新当前检出分支的跟踪关系。
#[test]
fn link_upstream_linked_worktree_honors_shared_write_lock() {
    let (work, _bare, base, head) = sample();
    let sibling = Fixture::new();
    let linked = sibling.0.join("关联工作树");
    work.git(&[
        "worktree",
        "add",
        "-b",
        "qa/topic",
        linked.to_str().unwrap(),
        "main",
    ]);
    let config = fs::read(work.0.join(".git/config")).unwrap();
    let (expected, view) = inspect(&linked, "main");
    assert_eq!(view.branch, "qa/topic");
    assert_eq!(view.head, head);
    let guard = write::WriteGuard::worktree(&work.0.join(".git")).unwrap();
    assert!(
        link_upstream::apply(&linked, &expected, REMOTE, "main", &view.token)
            .unwrap_err()
            .contains("其他 Git 写入")
    );
    assert_eq!(fs::read(work.0.join(".git/config")).unwrap(), config);
    drop(guard);
    assert_eq!(
        link_upstream::apply(&linked, &expected, REMOTE, "main", &view.token),
        Ok(None)
    );
    assert_eq!(
        work.git(&["config", "--get-all", "branch.qa/topic.merge"])
            .trim(),
        "refs/heads/main"
    );
    assert_eq!(tracking::read(&work.0).unwrap().state, "none");
    assert_eq!(
        work.git(&["-C", linked.to_str().unwrap(), "rev-parse", "@{upstream}"])
            .trim(),
        base
    );
}

/// 没有缓存时返回空清单；其他远端的映射侵入该命名空间时，连已有的确认也不能继续生效。
#[test]
fn link_upstream_requires_one_mapping_and_a_known_branch() {
    let (work, bare, base, _) = sample();
    let (expected, view) = inspect(&work.0, "main");
    work.git(&["remote", "add", "backup", bare.0.to_str().unwrap()]);
    assert!(link_upstream::choices(&work.0, &expected, "backup")
        .unwrap()
        .is_empty());
    work.git(&[
        "config",
        "--add",
        "remote.backup.fetch",
        "+refs/heads/main:refs/remotes/origin/main",
    ]);
    let config = fs::read(work.0.join(".git/config")).unwrap();
    assert!(link_upstream::choices(&work.0, &expected, REMOTE).is_err());
    assert!(link_upstream::apply(&work.0, &expected, REMOTE, "main", &view.token).is_err());
    assert_eq!(
        work.git(&["rev-parse", "refs/remotes/origin/main"]).trim(),
        base
    );
    assert_eq!(fs::read(work.0.join(".git/config")).unwrap(), config);
}
