//! 每例独享临时仓库，使用系统 Git 读回原生搁置，不接触实际项目索引或用户身份。

use super::*;
use crate::git::{repository, transport};

/// 隔离全局和系统配置；样本命令失败时保留参数与 Git 自身的诊断，便于定位平台差异。
fn git(root: &Path, args: &[&str]) -> String {
    let out = transport::isolated(root).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

/// 固定基线与换行规则，生产入口仍使用真实的 Git 发现、互斥及锁检查。
fn sample() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("搁置 样本")
        .tempdir()
        .unwrap();
    let root = dir.path();
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "Test"]);
    git(root, &["config", "user.email", "stash@example.invalid"]);
    git(root, &["config", "core.autocrlf", "false"]);
    for path in ["pick", "keep"] {
        fs::write(root.join(path), "base\n").unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "base"]);
    dir
}

/// 回归 Git 2.56.1 原生按路径 push 仍记录无关暂存项的情形，并验证暂存与工作树可分别还原。
#[test]
fn partial_preserves_unselected_index_and_worktree() {
    let dir = sample();
    let root = dir.path();
    fs::write(root.join("pick"), "stage\n").unwrap();
    fs::write(root.join("keep"), "other stage\n").unwrap();
    git(root, &["add", "."]);
    fs::write(root.join("pick"), "work\n").unwrap();
    fs::write(root.join("keep"), "other work\n").unwrap();
    let expected = repository(root).unwrap().write_token;
    let paths = vec!["pick".to_owned()];
    let view = preview(root, &expected, &paths, "部分").unwrap();
    assert_eq!(
        apply(root, &expected, &paths, "部分", &view.token).unwrap(),
        None
    );
    assert_eq!(git(root, &["show", "refs/stash^2:pick"]), "stage");
    assert_eq!(git(root, &["show", "refs/stash:pick"]), "work");
    assert_eq!(git(root, &["show", "refs/stash^2:keep"]), "base");
    assert_eq!(git(root, &["show", "refs/stash:keep"]), "base");
    assert_eq!(git(root, &["show", ":keep"]), "other stage");
    assert_eq!(
        fs::read_to_string(root.join("keep")).unwrap(),
        "other work\n"
    );
    assert_eq!(fs::read_to_string(root.join("pick")).unwrap(), "base\n");
    // Git 的 --index 恢复会拒绝已有两层改动的工作树。在干净的关联工作树中验证搁置，
    // 同时保证还原检查不会清除之前特意保留的 keep。
    git(root, &["worktree", "add", "--detach", "restore", "HEAD"]);
    let clean = root.join("restore");
    git(&clean, &["stash", "apply", "--index"]);
    assert_eq!(git(&clean, &["show", ":pick"]), "stage");
    assert_eq!(fs::read_to_string(clean.join("pick")).unwrap(), "work\n");
    assert_eq!(git(&clean, &["show", ":keep"]), "base");
    assert_eq!(git(root, &["show", ":keep"]), "other stage");
}

/// 预检复用真实改动清单，传入的是勾选的当前名称；改名前的路径只能由后端补充。
fn save(root: &Path, paths: &[&str], message: &str) -> Preview {
    let paths = paths.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, &paths, message).unwrap();
    assert_eq!(
        apply(root, &expected, &paths, message, &view.token).unwrap(),
        None
    );
    view
}

/// 全选含重命名两端、未暂存修改和删除。精确选择带方括号、中文和空格的未跟踪文件。
#[test]
fn rename_deletion_and_explicit_untracked_round_trip() {
    let dir = sample();
    let root = dir.path();
    let new = "重 命名[1]";
    git(root, &["mv", "pick", new]);
    fs::write(root.join(new), "work after rename\n").unwrap();
    fs::remove_file(root.join("keep")).unwrap();
    fs::create_dir(root.join("目录")).unwrap();
    let path = "目录/-选 [ab]";
    fs::write(root.join(path), b"\0x\xff").unwrap();
    fs::write(root.join("目录/-选 a"), "other").unwrap();
    fs::write(root.join(".git/info/exclude"), "*.secret\n").unwrap();
    fs::write(root.join("private.secret"), "ignored").unwrap();
    let view = save(root, &[new, new, "keep", path], "修复 中文");
    assert_eq!(view.paths.len(), 4);
    assert!(view.paths.contains(&"pick".to_owned()));
    assert!(git(root, &["stash", "list"]).contains("修复 中文"));
    assert_eq!(
        git(root, &["ls-tree", "-r", "--name-only", "refs/stash^3"]),
        path
    );
    assert_eq!(fs::read(root.join("keep")).unwrap(), b"base\n");
    assert_eq!(fs::read(root.join("pick")).unwrap(), b"base\n");
    assert!(!root.join(path).exists() && !root.join(new).exists());
    assert_eq!(fs::read(root.join("目录/-选 a")).unwrap(), b"other");
    assert_eq!(fs::read(root.join("private.secret")).unwrap(), b"ignored");
    git(root, &["stash", "apply", "--index"]);
    assert_eq!(git(root, &["show", &format!(":{new}")]), "base");
    assert_eq!(fs::read(root.join(new)).unwrap(), b"work after rename\n");
    assert_eq!(fs::read(root.join(path)).unwrap(), b"\0x\xff");
    assert!(!root.join("pick").exists() && !root.join("keep").exists());
}

/// 只搁置未跟踪路径时，两个主树均等于 HEAD，原始索引字节也不变。空白说明使用默认值。
#[test]
fn untracked_only_keeps_real_index_and_existing_stash() {
    let dir = sample();
    let root = dir.path();
    fs::write(root.join("pick"), "old").unwrap();
    git(root, &["stash", "push", "-m", "before"]);
    let previous = git(root, &["rev-parse", "refs/stash"]);
    fs::write(root.join("keep"), "stage").unwrap();
    git(root, &["add", "keep"]);
    let before = fs::read(root.join(".git/index")).unwrap();
    fs::write(root.join("-new [ab]"), b"").unwrap();
    save(root, &["-new [ab]"], "  ");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
    assert_eq!(git(root, &["rev-parse", "stash@{1}"]), previous);
    assert_eq!(
        git(root, &["diff", "--name-only", "HEAD", "refs/stash"]),
        ""
    );
    assert_eq!(
        git(root, &["diff", "--name-only", "HEAD", "refs/stash^2"]),
        ""
    );
    assert!(!root.join("-new [ab]").exists());
    assert!(git(root, &["stash", "list"]).contains("CodeNest"));
}

/// 搁置令牌拒绝同长度改写、修改选择或说明，以及 Git 状态摘要未覆盖的原始索引变化。
#[test]
fn preview_is_read_only_and_binds_bytes_selection_message_and_index() {
    let dir = sample();
    let root = dir.path();
    fs::write(root.join("pick"), "1111").unwrap();
    fs::write(root.join("new"), "2222").unwrap();
    let expected = repository(root).unwrap().write_token;
    let paths = vec!["pick".into(), "new".into()];
    let before = fs::read(root.join(".git/index")).unwrap();
    let objects = git(root, &["count-objects", "-v"]);
    let view = preview(root, &expected, &paths, "msg").unwrap();
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
    assert_eq!(git(root, &["count-objects", "-v"]), objects);
    let reject = |selection: &[String], msg: &str| {
        assert!(apply(root, &expected, selection, msg, &view.token).is_err());
        assert!(!root.join(".git/index.lock").exists());
    };
    reject(&paths[..1], "msg");
    reject(&paths, "edit");
    fs::write(root.join("pick"), "3333").unwrap();
    reject(&paths, "msg");
    fs::write(root.join("pick"), "1111").unwrap();
    fs::write(root.join("new"), "4444").unwrap();
    reject(&paths, "msg");
    fs::write(root.join("new"), "2222").unwrap();
    git(root, &["update-index", "--index-version", "4"]);
    assert_ne!(fs::read(root.join(".git/index")).unwrap(), before);
    reject(&paths, "msg");
    assert_eq!(git(root, &["stash", "list"]), "");
    assert_eq!(fs::read(root.join("new")).unwrap(), b"2222");
}

/// 在不改变栈顶及工作树的情况下删除旧记录。原确认不能追加写入变化后的栈。
#[test]
fn replacing_an_older_stash_invalidates_confirmation() {
    let dir = sample();
    let root = dir.path();
    for text in ["one", "two"] {
        fs::write(root.join("pick"), text).unwrap();
        git(root, &["stash", "push", "-m", text]);
    }
    fs::write(root.join("pick"), "new").unwrap();
    let paths = vec!["pick".into()];
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, &paths, "").unwrap();
    let old = git(root, &["rev-parse", "refs/stash"]);
    git(root, &["stash", "drop", "stash@{1}"]);
    assert!(apply(root, &expected, &paths, "", &view.token).is_err());
    assert_eq!(git(root, &["rev-parse", "refs/stash"]), old);
    assert_eq!(fs::read(root.join("pick")).unwrap(), b"new");
}

/// 未跟踪必须明确勾选。禁止用目录、通配模式或额外同名文件扩大范围，故意伪造的参数也应失败。
#[test]
fn excludes_ignored_paths_and_refuses_hidden_collisions() {
    let dir = sample();
    let root = dir.path();
    fs::write(root.join(".git/info/exclude"), "*.secret\npick\n").unwrap();
    fs::write(root.join("a.secret"), "ignored").unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    fs::write(root.join("folder/new"), "private").unwrap();
    git(root, &["rm", "pick"]);
    fs::write(root.join("pick"), "replaced and ignored").unwrap();
    let expected = repository(root).unwrap().write_token;
    for path in ["a.secret", "folder", "folder/*", "../pick", "pick"] {
        assert!(
            preview(root, &expected, &[path.into()], "").is_err(),
            "{path}"
        );
    }
    assert!(preview(root, &expected, &[], "").is_err());
    assert_eq!(
        fs::read(root.join("pick")).unwrap(),
        b"replaced and ignored"
    );
    assert_eq!(git(root, &["stash", "list"]), "");
}

/// 锁或未完成操作在预检后才出现，同样要拒绝；调用方留下的文件绝不由本模块代为清理。
#[test]
fn locks_operations_and_hidden_index_entries_stop_before_writes() {
    let dir = sample();
    let root = dir.path();
    fs::write(root.join("pick"), "edited").unwrap();
    let paths = vec!["pick".into()];
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, &paths, "").unwrap();
    for marker in [
        "index.lock",
        "refs/stash.lock",
        "HEAD.lock",
        "MERGE_HEAD",
        "BISECT_START",
        "MERGE_AUTOSTASH",
    ] {
        let lock = root.join(".git").join(marker);
        fs::write(&lock, b"other").unwrap();
        assert!(
            apply(root, &expected, &paths, "", &view.token).is_err(),
            "{marker}"
        );
        assert_eq!(fs::read(&lock).unwrap(), b"other");
        fs::remove_file(lock).unwrap();
    }
    let _guard = WriteGuard::repository(&root.join(".git")).unwrap();
    assert!(apply(root, &expected, &paths, "", &view.token).is_err());
    drop(_guard);
    git(root, &["update-index", "--assume-unchanged", "keep"]);
    fs::write(root.join("keep"), "hidden").unwrap();
    assert!(preview(root, &expected, &paths, "").is_err());
    assert_eq!(fs::read(root.join("pick")).unwrap(), b"edited");
    assert_eq!(fs::read(root.join("keep")).unwrap(), b"hidden");
    assert_eq!(git(root, &["stash", "list"]), "");
}

/// 仓库设置的外部 clean 不能执行，也不允许通过不可逆的换行转换悄悄改变原文。
#[test]
fn rejects_filters_and_non_roundtripping_bytes() {
    let dir = sample();
    let root = dir.path();
    let attrs = root.join(".git/info/attributes");
    let paths = vec!["pick".into()];
    fs::write(root.join("pick"), b"work\r\n").unwrap();
    let expected = repository(root).unwrap().write_token;
    fs::write(&attrs, "pick filter=example\n").unwrap();
    git(
        root,
        &[
            "config",
            "filter.example.clean",
            "echo invoked > executed; cat",
        ],
    );
    assert!(preview(root, &expected, &paths, "").is_err());
    assert!(!root.join("executed").exists());
    fs::write(&attrs, "pick text eol=lf\n").unwrap();
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, &paths, "").unwrap();
    assert!(apply(root, &expected, &paths, "", &view.token).is_err());
    assert_eq!(fs::read(root.join("pick")).unwrap(), b"work\r\n");
    assert_eq!(git(root, &["stash", "list"]), "");
}

/// 在关联工作树中单独搁置，实际索引锁与变更只属于本工作树，普通工作树能看到同一个栈。
#[test]
fn linked_checkout_keeps_other_worktree_untouched() {
    let dir = sample();
    let root = dir.path();
    git(root, &["worktree", "add", "--detach", "linked", "HEAD"]);
    let linked = root.join("linked");
    fs::write(root.join("pick"), "outside").unwrap();
    fs::write(linked.join("pick"), "inside").unwrap();
    git(&linked, &["add", "pick"]);
    let original = fs::read(root.join(".git/index")).unwrap();
    save(&linked, &["pick"], "linked");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), original);
    assert_eq!(fs::read(root.join("pick")).unwrap(), b"outside");
    assert_eq!(fs::read(linked.join("pick")).unwrap(), b"base\n");
    assert_eq!(git(root, &["show", "refs/stash:pick"]), "inside");
    assert_eq!(git(&linked, &["status", "--porcelain"]), "");
}

/// 模拟编辑器只共享读取。记录创建后清理失败必须保留记录、文件、原索引，并明确提示部分完成。
#[cfg(windows)]
#[test]
fn access_denied_after_publish_returns_recoverable_warning() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let dir = sample();
    let root = dir.path();
    fs::write(root.join("pick"), "pending").unwrap();
    git(root, &["add", "pick"]);
    let paths = vec!["pick".into()];
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, &paths, "").unwrap();
    let _editor = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(root.join("pick"))
        .unwrap();
    let warning = apply(root, &expected, &paths, "", &view.token)
        .unwrap()
        .unwrap();
    assert!(warning.contains("清理未全部完成"));
    assert!(warning.contains(&git(root, &["rev-parse", "refs/stash"])));
    assert_eq!(git(root, &["show", "refs/stash:pick"]), "pending");
    assert_eq!(git(root, &["show", ":pick"]), "pending");
    assert_eq!(fs::read(root.join("pick")).unwrap(), b"pending");
    assert!(!root.join(".git/index.lock").exists());
}
