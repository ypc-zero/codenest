//! 隔离本机配置、钩子与远端，在临时仓库用真实 Git 制造冲突并逐项核对结果。

use super::*;
use crate::git::{repository, transport};
use std::fs;

/// 样本命令不继承用户身份、签名、钩子或网络许可。
fn git(root: &Path, args: &[&str]) -> String {
    let out = transport::isolated(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?} {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// 两个文件在同一行产生冲突，另一项可自动合入。先不登记，验证 U 行本身没有授权作用。
fn sample() -> tempfile::TempDir {
    sample_with_contents(b"base\n", b"stash\n", b"head\n")
}

/// 保留相同的提交关系和路径，以不同原始字节覆盖文本及真实二进制冲突。
fn sample_with_contents(base: &[u8], stash: &[u8], head: &[u8]) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "测试"]);
    git(root, &["config", "user.email", "stash@example.invalid"]);
    git(root, &["config", "core.autocrlf", "false"]);
    for path in ["[a] 中文", "a 中文", "auto"] {
        fs::write(root.join(path), base).unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "base"]);
    for path in ["[a] 中文", "a 中文", "auto"] {
        fs::write(root.join(path), stash).unwrap();
    }
    git(root, &["stash", "push"]);
    for path in ["[a] 中文", "a 中文"] {
        fs::write(root.join(path), head).unwrap();
    }
    git(root, &["commit", "-am", "head"]);
    conflict(root);
    tmp
}

/// 只有实际应用失败且确实留下冲突阶段才允许后续登记。
fn conflict(root: &Path) {
    let output = transport::isolated(root)
        .args(["stash", "apply"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!git(root, &["ls-files", "-u"]).is_empty());
}

/// 普通暂存仍关闭。单文件确认不触碰同名通配项、自动合入项、工作区、提交或搁置。
#[test]
fn explicit_resolution_updates_only_one_index_path() {
    let tmp = sample();
    let root = tmp.path();
    let path = "[a] 中文";
    let repo = repository(root).unwrap();
    let expected = &repo.write_token;
    let head = git(root, &["rev-parse", "HEAD", "refs/stash"]);
    let before = git(root, &["ls-files", "-s", "--", "a 中文", "auto"]);
    assert!(!available(&repo));
    assert!(preview(root, expected, path).is_err());
    remember(&repo);
    assert!(available(&repo));
    assert!(preview(root, expected, path)
        .unwrap_err()
        .contains("冲突标记"));
    fs::write(root.join(path), "外部编辑\n").unwrap();
    let result = preview(root, expected, path).unwrap();
    assert!(!result.deleted && !result.binary);
    assert!(preview(root, expected, "auto").is_err());
    assert!(write::set_staged(
        root,
        repo.changes.iter().find(|c| c.path == path).unwrap(),
        expected
    )
    .is_err());
    apply(root, expected, path, &result.token).unwrap();
    assert_eq!(git(root, &["show", ":[a] 中文"]), "外部编辑\n");
    assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "外部编辑\n");
    assert_eq!(
        before,
        git(root, &["ls-files", "-s", "--", "a 中文", "auto"])
    );
    assert!(available(&repository(root).unwrap()));
    assert!(apply(root, expected, path, &result.token).is_err());

    // 删除改变工作区模式，刷新后仍允许处理本进程记录中的第二个路径。
    fs::remove_file(root.join("a 中文")).unwrap();
    let after = repository(root).unwrap();
    assert!(available(&after));
    let deleted = preview(root, &after.write_token, "a 中文").unwrap();
    assert!(deleted.deleted && !deleted.binary);
    apply(root, &after.write_token, "a 中文", &deleted.token).unwrap();
    assert!(git(root, &["ls-files", "--", "a 中文"]).is_empty());
    assert!(!root.join("a 中文").exists());
    assert!(!available(&repository(root).unwrap()));
    assert_eq!(head, git(root, &["rev-parse", "HEAD", "refs/stash"]));
}

/// 两份工作树共享 refs/stash，拥有各自的索引和冲突。相同文件、相同 HEAD 也不能互相授权。
#[test]
fn linked_worktrees_require_separate_permission_and_confirmation() {
    let tmp = sample();
    let root = tmp.path();
    let other = tempfile::tempdir().unwrap();
    let linked = other.path().join("关联工作树");
    git(
        root,
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    conflict(&linked);
    let left = repository(root).unwrap();
    let right = repository(&linked).unwrap();
    remember(&left);
    assert!(available(&left));
    assert!(!available(&right));
    let path = "a 中文";
    fs::write(root.join(path), "left\n").unwrap();
    fs::write(linked.join(path), "right\n").unwrap();
    assert!(preview(&linked, &right.write_token, path).is_err());
    remember(&right);
    assert!(available(&right));
    let left_ticket = preview(root, &left.write_token, path).unwrap();
    let sub = linked.join("项目");
    fs::create_dir(&sub).unwrap();
    let right_ticket = preview(&sub, &right.write_token, path).unwrap();
    assert!(apply(&sub, &right.write_token, path, &left_ticket.token).is_err());
    apply(&sub, &right.write_token, path, &right_ticket.token).unwrap();
    assert_eq!(git(&linked, &["show", ":a 中文"]), "right\n");
    assert_eq!(
        git(root, &["ls-files", "-u", "--", path]).lines().count(),
        3
    );
    apply(root, &left.write_token, path, &left_ticket.token).unwrap();
    assert_eq!(git(root, &["show", ":a 中文"]), "left\n");
}

/// 手工修改与删除反转不会改变冲突阶段。预检必须比较磁盘原文，失败的确认也不得复用。
#[test]
fn same_git_blob_different_bytes_and_recreated_deletion_are_stale() {
    let tmp = sample();
    let root = tmp.path();
    let path = "a 中文";
    let file = root.join(path);
    let index = fs::read(root.join(".git/index")).unwrap();
    fs::write(root.join(".git/info/attributes"), "* text eol=lf\n").unwrap();
    fs::write(&file, b"done\n").unwrap();
    let repo = repository(root).unwrap();
    remember(&repo);
    let expected = &repo.write_token;
    let token = preview(root, expected, path).unwrap().token;
    let oid = git(root, &["hash-object", "--", path]);
    fs::write(&file, b"done\r\n").unwrap();
    assert_eq!(oid, git(root, &["hash-object", "--", path]));
    assert_eq!(*expected, repository(root).unwrap().write_token);
    assert!(apply(root, expected, path, &token).is_err());
    assert_eq!(fs::read(&file).unwrap(), b"done\r\n");
    fs::write(&file, b"done\n").unwrap();
    assert!(apply(root, expected, path, &token).is_err());

    fs::remove_file(&file).unwrap();
    let deleted = repository(root).unwrap();
    let token = preview(root, &deleted.write_token, path).unwrap().token;
    fs::write(&file, b"").unwrap();
    assert!(apply(root, &deleted.write_token, path, &token).is_err());
    let empty = preview(root, expected, path).unwrap();
    assert!(!empty.deleted && !empty.binary);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert!(!root.join(".git/index.lock").exists());
}

/// 只有最近一次预检有效。二进制必须整份确认，临时索引写入不能执行 post-index-change。
#[test]
fn binary_selection_needs_fresh_path_specific_confirmation_and_skips_hooks() {
    let tmp = sample_with_contents(b"base\0", b"stash\0", b"head\0");
    let root = tmp.path();
    let repo = repository(root).unwrap();
    remember(&repo);
    let path = "a 中文";
    let expected = &repo.write_token;
    let file = root.join(path);
    fs::write(&file, b"resolved\0data").unwrap();
    let preview1 = preview(root, expected, path).unwrap();
    assert!(preview1.binary && !preview1.deleted);
    assert_eq!(
        serde_json::to_value(&preview1).unwrap(),
        serde_json::json!({"token": preview1.token, "binary": true, "deleted": false})
    );
    let preview2 = preview(root, expected, path).unwrap();
    assert!(apply(root, expected, path, &preview1.token).is_err());
    assert!(apply(root, expected, "[a] 中文", &preview2.token).is_err());
    assert!(apply(root, expected, path, &preview2.token).is_err());
    let changed = preview(root, expected, path).unwrap();
    fs::write(&file, b"resolved\0next").unwrap();
    assert!(apply(root, expected, path, &changed.token).is_err());
    git(root, &["config", "hook.probe.event", "post-index-change"]);
    git(
        root,
        &["config", "hook.probe.command", "echo called > hook-called"],
    );
    let latest = preview(root, expected, path).unwrap();
    apply(root, expected, path, &latest.token).unwrap();
    assert_eq!(fs::read(file).unwrap(), b"resolved\0next");
    assert_eq!(
        git(root, &["show", ":a 中文"]).as_bytes(),
        b"resolved\0next"
    );
    assert!(!root.join("hook-called").exists());
}

/// 插入新的操作标记、持有互斥或索引锁，均不得安装临时索引或清理别人的锁。
#[test]
fn foreign_operations_and_locks_block_installation() {
    let tmp = sample();
    let root = tmp.path();
    let path = "a 中文";
    let dir = root.join(".git");
    let index = fs::read(dir.join("index")).unwrap();
    fs::write(root.join(path), "resolved\n").unwrap();
    let repo = repository(root).unwrap();
    remember(&repo);
    let expected = &repo.write_token;
    let ticket = preview(root, expected, path).unwrap();
    let guard = WriteGuard::worktree(&dir).unwrap();
    assert!(apply(root, expected, path, &ticket.token).is_err());
    drop(guard);

    let ticket = preview(root, expected, path).unwrap();
    let lock = dir.join("index.lock");
    fs::write(&lock, "foreign").unwrap();
    assert!(!available(&repo));
    assert!(preview(root, expected, path).is_err());
    assert!(apply(root, expected, path, &ticket.token).is_err());
    assert_eq!(fs::read_to_string(&lock).unwrap(), "foreign");
    fs::remove_file(&lock).unwrap();
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "REBASE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
        "BISECT_START",
        "BISECT_LOG",
        "MERGE_AUTOSTASH",
        merge_backup::RECOVERY_DIR,
    ] {
        let ticket = preview(root, expected, path).unwrap();
        let foreign = dir.join(marker);
        fs::write(&foreign, "invalid").unwrap();
        assert!(!available(&repo), "{marker}");
        assert!(
            apply(root, expected, path, &ticket.token).is_err(),
            "{marker}"
        );
        assert_eq!(fs::read_to_string(&foreign).unwrap(), "invalid");
        fs::remove_file(&foreign).unwrap();
    }
    assert_eq!(fs::read(dir.join("index")).unwrap(), index);
    assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "resolved\n");
}

/// 用户在外部暂存其他路径，即使目标冲突的三阶段完整不变也必须重新归入只读。
#[test]
fn unrelated_index_changes_and_same_content_replacements_revoke_permission() {
    let tmp = sample();
    let root = tmp.path();
    let path = "a 中文";
    let file = root.join(path);
    fs::write(&file, "resolved\n").unwrap();
    let repo = repository(root).unwrap();
    remember(&repo);
    let ticket = preview(root, &repo.write_token, path).unwrap();
    let index = root.join(".git/index");
    let copy = root.join(".git/external-copy");
    fs::copy(&index, &copy).unwrap();
    fs::rename(&copy, &index).unwrap();
    let same = repository(root).unwrap();
    assert_eq!(repo.write_token, same.write_token);
    assert!(!available(&same));
    assert!(apply(root, &repo.write_token, path, &ticket.token).is_err());
    assert!(preview(root, &same.write_token, path).is_err());

    // 新一轮登记只用于独立验证另一种外部索引变化。
    remember(&same);
    let ticket = preview(root, &same.write_token, path).unwrap();
    let before = git(root, &["ls-files", "-u"]);
    fs::write(root.join("extra"), "external\n").unwrap();
    git(root, &["add", "--", "extra"]);
    let external = fs::read(&index).unwrap();
    let changed = repository(root).unwrap();
    assert_eq!(before, git(root, &["ls-files", "-u"]));
    assert!(!available(&changed));
    assert!(apply(root, &same.write_token, path, &ticket.token).is_err());
    assert!(preview(root, &changed.write_token, path).is_err());
    assert_eq!(fs::read(index).unwrap(), external);
    assert_eq!(fs::read_to_string(file).unwrap(), "resolved\n");
}

/// 普通双头合并即使产生相同路径的 U 行，也不能通过搁置入口授权。
#[test]
fn real_merge_and_unregistered_unmerged_index_remain_read_only() {
    let tmp = sample();
    let root = tmp.path();
    let path = "a 中文";
    git(
        root,
        &[
            "restore",
            "--staged",
            "--worktree",
            "--source=HEAD",
            "--",
            ".",
        ],
    );
    let out = transport::isolated(root)
        .args(["merge", "--no-commit", "refs/stash"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let repo = repository(root).unwrap();
    assert_eq!(repo.merge_state, Some(merge_state::MergeState::Conflicted));
    remember(&repo);
    assert!(!available(&repo));
    git(root, &["merge", "--quit"]);
    let unknown = repository(root).unwrap();
    assert_eq!(unknown.merge_state, Some(merge_state::MergeState::Unknown));
    fs::write(root.join(path), "resolved\n").unwrap();
    assert!(!available(&unknown));
    assert!(preview(root, &unknown.write_token, path).is_err());
    assert!(apply(root, &unknown.write_token, path, "invented").is_err());
}

/// 路径别名、目录、硬链接、外部过滤器以及非默认宽度的残留标记均需用户先在外部处理。
#[test]
fn unsafe_paths_filters_and_partial_markers_are_rejected() {
    let tmp = sample();
    let root = tmp.path();
    let path = "a 中文";
    let file = root.join(path);
    let repo = repository(root).unwrap();
    remember(&repo);
    let expected = &repo.write_token;
    let attrs = root.join(".git/info/attributes");
    fs::write(&attrs, "* conflict-marker-size=4\n").unwrap();
    for marker in [
        "\u{feff}<<<< ours\n",
        "text\n  |||| old\n",
        "====\r\n",
        ">>>> theirs\n",
    ] {
        fs::write(&file, marker).unwrap();
        let err = preview(root, expected, path).unwrap_err();
        assert!(err.contains("冲突标记"), "{err}");
    }
    fs::write(&file, "resolved\n").unwrap();
    for bad in [
        ".git/index",
        "../a 中文",
        "A 中文",
        "a 中文/.",
        "a 中文:stream",
    ] {
        assert!(preview(root, expected, bad).is_err(), "{bad}");
    }
    fs::write(&attrs, "* filter=probe\n").unwrap();
    git(
        root,
        &[
            "config",
            "filter.probe.clean",
            "echo called > filter-called; cat",
        ],
    );
    assert!(preview(root, expected, path).is_err());
    assert!(!root.join("filter-called").exists());
    fs::remove_file(&attrs).unwrap();
    let link = root.join("link");
    fs::hard_link(&file, &link).unwrap();
    assert!(preview(root, expected, path).is_err());
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    fs::write(file.join("child"), "untouched").unwrap();
    let changed = repository(root).unwrap();
    assert!(preview(root, &changed.write_token, path).is_err());
    assert_eq!(
        git(root, &["ls-files", "-u", "--", path]).lines().count(),
        3
    );
}
