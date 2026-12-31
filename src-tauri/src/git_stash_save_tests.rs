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
