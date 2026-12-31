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
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "测试"]);
    git(root, &["config", "user.email", "stash@example.invalid"]);
    git(root, &["config", "core.autocrlf", "false"]);
    for path in ["[a] 中文", "a 中文", "auto"] {
        fs::write(root.join(path), "base\n").unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "base"]);
    for path in ["[a] 中文", "a 中文", "auto"] {
        fs::write(root.join(path), "stash\n").unwrap();
    }
    git(root, &["stash", "push"]);
    for path in ["[a] 中文", "a 中文"] {
        fs::write(root.join(path), "head\n").unwrap();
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
