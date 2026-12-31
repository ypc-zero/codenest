//! 真实 Git 隔离仓库专项测试。每例拥有独立的对象、索引及公共管理目录。

use super::*;
use crate::git::repository;
use tempfile::TempDir;

/// 只在临时仓库中运行样本命令，不继承全局身份、签名策略或系统级钩子。
fn git(root: &Path, args: &[&str]) -> String {
    let output = git_command(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "tag.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

/// 固定首个提交及工作树内容，按用例选择对象格式。临时目录析构时只清理本例文件。
fn sample(format: &str) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("标签 测试")
        .tempdir()
        .unwrap();
    let root = dir.path();
    git(root, &["init", "-b", "main", format]);
    fs::write(root.join("file"), b"base").unwrap();
    git(root, &["add", "file"]);
    git(root, &["commit", "-m", "base"]);
    dir
}

/// 和桌面端使用同一入口取得待确认的仓库令牌。
fn token(root: &Path) -> String {
    repository(root).unwrap().write_token
}

/// 轻量标签、两层附注、树和文件对象混排。无论打包与否，只有真正的提交可以定位。
#[test]
fn lists_raw_objects_and_peels_only_to_commits() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let expected = token(root);
    assert!(list(root, &expected).unwrap().is_empty());
    let head = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "a/中文版", "HEAD"]);
    git(root, &["tag", "-m", "inner", "b", "HEAD"]);
    git(root, &["tag", "-m", "outer", "c", "refs/tags/b"]);
    git(root, &["tag", "d", "HEAD:file"]);
    git(root, &["tag", "-m", "tree", "e", "HEAD^{tree}"]);
    git(
        root,
        &["symbolic-ref", "refs/tags/alias", "refs/heads/main"],
    );
    git(
        root,
        &["symbolic-ref", "refs/tags/dangling", "refs/heads/missing"],
    );
    let inner = git(root, &["rev-parse", "refs/tags/b"]);
    let outer = git(root, &["rev-parse", "refs/tags/c"]);
    let blob = git(root, &["rev-parse", "HEAD:file"]);
    let tree_tag = git(root, &["rev-parse", "refs/tags/e"]);
    let rows = serde_json::json!([
        {"name":"a/中文版", "oid":head, "commit":head, "annotated":false},
        {"name":"b", "oid":inner, "commit":head, "annotated":true},
        {"name":"c", "oid":outer, "commit":head, "annotated":true},
        {"name":"d", "oid":blob, "commit":null, "annotated":false},
        {"name":"e", "oid":tree_tag, "commit":null, "annotated":true},
    ]);
    assert_eq!(
        serde_json::to_value(list(root, &expected).unwrap()).unwrap(),
        rows
    );
    git(root, &["pack-refs", "--all"]);
    assert_eq!(
        serde_json::to_value(list(root, &expected).unwrap()).unwrap(),
        rows
    );
    for stale in [&head, &inner] {
        assert!(delete(root, &expected, "c", stale).is_err());
    }
    assert_eq!(delete(root, &expected, "c", &outer).unwrap(), None);
    assert_eq!(delete(root, &expected, "e", &tree_tag).unwrap(), None);
    assert_eq!(git(root, &["rev-parse", "refs/tags/b"]), inner);
}

/// 明确选择旧提交，即使存在同名分支、未提交文件、签名配置与引用钩子也只写轻量标签。
#[test]
fn creates_at_history_without_touching_branch_index_or_files() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let old = git(root, &["rev-parse", "HEAD"]);
    git(root, &["commit", "--allow-empty", "-m", "next"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let name = "版本/一组/发布";
    git(root, &["branch", name]);
    git(root, &["config", "tag.gpgSign", "true"]);
    git(root, &["config", "core.hooksPath", ".git/hooks"]);
    git(root, &["config", "hook.block.command", "exit 1"]);
    git(
        root,
        &["config", "hook.block.event", "reference-transaction"],
    );
    let hook = root.join(".git/hooks/reference-transaction");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(root.join("file"), b"staged").unwrap();
    git(root, &["add", "file"]);
    fs::write(root.join("file"), b"unstaged").unwrap();
    let expected = token(root);
    let index = fs::read(root.join(".git/index")).unwrap();
    assert_eq!(create(root, &expected, name, &old).unwrap(), None);
    let tags = list(root, &expected).unwrap();
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0].oid, old);
    assert!(!tags[0].annotated);
    assert!(create(root, &expected, name, &head).is_err());
    assert!(delete(root, &expected, name, &head).is_err());
    assert_eq!(delete(root, &expected, name, &old).unwrap(), None);
    assert!(list(root, &expected).unwrap().is_empty());
    assert_eq!(git(root, &["rev-parse", "refs/heads/版本/一组/发布"]), head);
    assert_eq!(git(root, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(root.join("file")).unwrap(), b"unstaged");
}

/// 完整对象校验必须区分 40 位 SHA-256 缩写、附注对象和真实的提交。
#[test]
fn rejects_revisions_non_commits_and_sha256_abbreviations() {
    let dir = sample("--object-format=sha256");
    let root = dir.path();
    let expected = token(root);
    git(root, &["tag", "-m", "annotated", "source"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(head.len(), 64);
    for invalid in [
        "HEAD",
        "--help",
        &head[..40],
        &"1".repeat(64),
        &git(root, &["rev-parse", "HEAD^{tree}"]),
        &git(root, &["rev-parse", "HEAD:file"]),
        &git(root, &["rev-parse", "refs/tags/source"]),
    ] {
        assert!(
            create(root, &expected, "release", invalid).is_err(),
            "{invalid}"
        );
    }
    assert_eq!(create(root, &expected, "release", &head).unwrap(), None);
    assert!(list(root, &expected)
        .unwrap()
        .iter()
        .all(|tag| tag.commit.as_ref() == Some(&head)));
    assert!(delete(root, &expected, "release", &head[..40]).is_err());
    assert_eq!(delete(root, &expected, "release", &head).unwrap(), None);
}

/// 拒绝写入符号引用、悬空别名、锁名、完整引用和其他不明确短名，不触及其分支。
#[test]
fn rejects_symbolic_refs_and_ambiguous_names() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let expected = token(root);
    let head = git(root, &["rev-parse", "HEAD"]);
    for (alias, branch) in [("live", "refs/heads/main"), ("missing", "refs/heads/gone")] {
        let full = format!("refs/tags/{alias}");
        git(root, &["symbolic-ref", &full, branch]);
        assert!(create(root, &expected, alias, &head).is_err());
        assert!(delete(root, &expected, alias, &head).is_err());
        assert_eq!(git(root, &["symbolic-ref", &full]), branch);
    }
    for name in [
        "",
        "-",
        "--help",
        "refs/heads/main",
        "refs/tags/v1",
        "HEAD",
        "@{-1}",
        "v..1",
        "../main",
        "a.lock",
        "a.LoCk/b",
        "release\ncommit",
        "x\u{202e}y",
        "a//b",
        &head,
    ] {
        assert!(create(root, &expected, name, &head).is_err(), "{name}");
    }
    assert!(list(root, &expected).unwrap().is_empty());
    assert_eq!(git(root, &["rev-parse", "refs/heads/main"]), head);
}

/// 名称必须逐字匹配。即使两个附注指向同一提交，重新打过的标签也不能被旧确认删除。
#[test]
fn rejects_case_aliases_moved_tags_and_stale_tokens() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let expected = token(root);
    let head = git(root, &["rev-parse", "HEAD"]);
    git(root, &["tag", "-m", "one", "Release/V1"]);
    let original = git(root, &["rev-parse", "refs/tags/Release/V1"]);
    #[cfg(windows)]
    assert!(create(root, &expected, "release/V2", &head).is_err());
    assert_eq!(list(root, &expected).unwrap().len(), 1);
    git(root, &["pack-refs", "--all"]);
    assert!(create(root, &expected, "release/v1", &head).is_err());
    assert!(delete(root, &expected, "release/v1", &original).is_err());
    git(root, &["tag", "-f", "-m", "two", "Release/V1"]);
    let moved = git(root, &["rev-parse", "refs/tags/Release/V1"]);
    assert_ne!(original, moved);
    assert!(delete(root, &expected, "Release/V1", &original).is_err());
    fs::write(root.join("file"), b"changed").unwrap();
    git(root, &["add", "file"]);
    assert!(list(root, &expected).is_err());
    assert!(create(root, &expected, "new", &head).is_err());
    assert!(delete(root, &expected, "Release/V1", &moved).is_err());
    assert_eq!(git(root, &["rev-parse", "refs/tags/Release/V1"]), moved);
}

/// 当前分支的锁和关联工作树的特殊 HEAD 都会阻止写入。普通同名分支仍不受影响。
#[test]
fn protects_current_branch_lock_and_another_worktrees_symbolic_head() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let expected = token(root);
    let head = git(root, &["rev-parse", "HEAD"]);
    let lock = root.join(".git/refs/heads/main.lock");
    fs::write(&lock, b"busy").unwrap();
    assert!(create(root, &expected, "busy", &head).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"busy");
    fs::remove_file(lock).unwrap();
    git(root, &["tag", "busy"]);
    git(root, &["worktree", "add", "--detach", "linked", "HEAD"]);
    let linked = root.join("linked");
    git(&linked, &["symbolic-ref", "HEAD", "refs/tags/busy"]);
    assert!(delete(root, &expected, "busy", &head).is_err());
    assert_eq!(git(&linked, &["rev-parse", "HEAD"]), head);
}

/// reftable 通过表清单加锁，不能假设 refs/heads 一定是目录或标签必须有松散文件。
#[test]
fn respects_reftable_lock_without_loose_refs() {
    let dir = sample("--ref-format=reftable");
    let root = dir.path();
    let expected = token(root);
    let head = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(create(root, &expected, "group/tag", &head).unwrap(), None);
    let lock = root.join(".git/reftable/tables.list.lock");
    fs::write(&lock, b"busy").unwrap();
    assert!(delete(root, &expected, "group/tag", &head).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"busy");
    fs::remove_file(lock).unwrap();
    assert_eq!(list(root, &expected).unwrap()[0].oid, head);
    assert_eq!(delete(root, &expected, "group/tag", &head).unwrap(), None);
}

/// 标签跨工作树共享。操作标识在发起工作树检查，引用锁和写入互斥则按真实公共目录判断。
#[test]
fn linked_worktree_obeys_shared_guard_locks_and_own_operation() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    git(root, &["worktree", "add", "--detach", "关联", "HEAD"]);
    let linked = root.join("关联/子项目");
    fs::create_dir(&linked).unwrap();
    let location = Location::discover(&linked).unwrap();
    let expected = token(&linked);
    let head = git(root, &["rev-parse", "HEAD"]);
    assert!(list(&linked, &token(root)).is_err());
    let guard = WriteGuard::worktree(&root.join(".git")).unwrap();
    assert!(create(&linked, &expected, "test", &head).is_err());
    drop(guard);
    assert_eq!(create(&linked, &expected, "test", &head).unwrap(), None);
    assert_eq!(list(root, &token(root)).unwrap()[0].name, "test");
    for marker in [
        location.git_dir.join("index.lock"),
        location.git_dir.join("HEAD.lock"),
        location.git_dir.join("CHERRY_PICK_HEAD"),
        location.git_dir.join("BISECT_LOG"),
        location.common.join("config.lock"),
        location.common.join("packed-refs.lock"),
        location.common.join("refs/tags/test.lock"),
    ] {
        fs::create_dir_all(marker.parent().unwrap()).unwrap();
        fs::write(&marker, &head).unwrap();
        assert!(
            delete(&linked, &expected, "test", &head).is_err(),
            "{marker:?}"
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), head);
        fs::remove_file(&marker).unwrap();
    }
    assert_eq!(delete(&linked, &expected, "test", &head).unwrap(), None);
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
}
