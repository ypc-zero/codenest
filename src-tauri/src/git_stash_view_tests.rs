//! 在隔离仓库中由系统 Git 创建真实搁置，验证清单与补丁使用相同的历史快照。

use super::*;
use std::fs;
use tempfile::TempDir;

/// 样本命令沿用本地只读查询的网络限制，额外隔离系统配置、个人身份和签名设置。
fn git(root: &Path, args: &[&str]) -> String {
    let output = git_command(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Stash Test",
            "-c",
            "user.email=stash@example.invalid",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgSign=false",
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

/// 每例使用独立临时目录，提交一份已跟踪文件作为搁置基准。
fn sample(format: &str) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("搁置 测试")
        .tempdir()
        .unwrap();
    let root = dir.path();
    git(root, &["init", "-b", "main", format]);
    fs::write(root.join("file"), "base\n").unwrap();
    git(root, &["add", "file"]);
    git(root, &["commit", "-m", "base"]);
    dir
}

/// 同一路径暂存后又改回基准，净差异为空，仍须分别保留两次相反的修改及未跟踪文件。
#[test]
fn keeps_opposite_changes_and_previews_the_untracked_snapshot() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let name = "-中文 [1].txt";
    fs::write(root.join("file"), "index\n").unwrap();
    git(root, &["add", "file"]);
    fs::write(root.join("file"), "base\n").unwrap();
    fs::write(root.join(name), "saved\n").unwrap();
    git(root, &["stash", "push", "-u", "-m", "三层"]);
    let oid = git(root, &["rev-parse", "refs/stash"]);
    fs::write(root.join(name), "current\n").unwrap();
    let changes = files(root, &oid).unwrap();
    assert_eq!(changes.len(), 3);
    for (entry, layer, expected) in [
        (&changes[0], GitLayer::Staged, "-base\n+index"),
        (&changes[1], GitLayer::Unstaged, "-index\n+base"),
        (&changes[2], GitLayer::Untracked, "+saved"),
    ] {
        assert_eq!(entry.layer, layer);
        assert_eq!(entry.original_path, None);
        let patch = diff(root, &oid, entry).unwrap();
        assert_eq!(patch.kind, "patch");
        assert!(patch.content.contains(expected), "{}", patch.content);
        assert!(!patch.content.contains("current"));
    }
    assert_eq!(changes[2].path, name);
    assert_eq!(changes[2].status, '?');
    assert_eq!(fs::read_to_string(root.join(name)).unwrap(), "current\n");
    assert_eq!(git(root, &["rev-parse", "refs/stash"]), oid);
}
