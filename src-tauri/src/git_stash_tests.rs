//! 搁置专项验收。临时仓库只执行本地 Git，不复用开发仓库的引用、索引或用户身份。

use super::*;
use crate::git::{repository, transport};
use std::fs;
use tempfile::TempDir;

/// 每条样本命令都使用独立的身份和空的全局配置，保留本例写入仓库的局部设置。
fn git(root: &Path, args: &[&str]) -> String {
    let output = transport::isolated(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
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

/// 创建含普通文件的初始提交，可分别覆盖两种对象长度。
fn sample(format: &str) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("搁置 测试")
        .tempdir()
        .unwrap();
    let root = dir.path();
    git(root, &["init", "-b", "main", "--template=", format]);
    fs::write(root.join("file"), b"base").unwrap();
    git(root, &["add", "file"]);
    git(root, &["commit", "-m", "base"]);
    dir
}

/// 由真实 Git 生成记录，保留默认的分支前缀。
fn push(root: &Path, data: &str) {
    fs::write(root.join("file"), data).unwrap();
    git(root, &["stash", "push", "-m", data]);
}

/// 和工作台一样，使用同一工作树当前的写入令牌。
fn token(root: &Path) -> String {
    repository(root).unwrap().write_token
}

/// 原生命令行、旧对象重复入栈和中间项删除都必须保留真实序号及日志说明。
#[test]
fn native_entries_bind_the_entire_log() {
    let dir = sample("--object-format=sha256");
    let root = dir.path();
    let expected = token(root);
    assert!(list(root, &expected).unwrap().entries.is_empty());
    push(root, "中文 : {1}");
    let oid = git(root, &["rev-parse", "refs/stash"]);
    push(root, "中间");
    git(root, &["stash", "store", "-m", "再次入栈", &oid]);
    git(root, &["config", "log.date", "relative"]);
    let stack = list(root, &expected).unwrap();
    assert_eq!(stack.entries.len(), 3);
    assert_eq!(stack.entries[0].oid, oid);
    assert_eq!(stack.entries[0].subject, "再次入栈");
    assert_eq!(stack.entries[2].subject, "On main: 中文 : {1}");
    assert_eq!(stack.entries[2].oid.len(), 64);
    assert!(stack.entries[2].date.contains('T'));
    verify(root, &stack.token, 2, &oid).unwrap();
    assert!(verify(root, &stack.token, 1, &oid).is_err());
    assert!(verify(root, &stack.token, u32::MAX, &oid).is_err());
    assert!(verify(root, &stack.token, 0, "refs/stash").is_err());
    git(root, &["stash", "drop", "refs/stash@{1}"]);
    assert!(verify(root, &stack.token, 0, &oid).is_err());
    assert!(list(root, "过期").is_err());
}

/// 即使格式化后的对象和说明看似正常，缺失序号、字段或末尾分隔符都不得签发确认。
#[test]
fn rejects_partial_records() {
    let oid = "a".repeat(40);
    for record in [
        format!("refs/stash@{{1}}\0{oid}\0date\0subject\0"),
        format!("refs/stash@{{0}}\0{oid}\0date\0"),
        format!("refs/stash@{{0}}\0{oid}\0date\0subject"),
    ] {
        assert!(parse(record.as_bytes()).is_err());
    }
}

/// 真正删除栈中间、顶部、最后一条。清空后再入栈须正常工作，且不能改动本地文件。
#[test]
fn remove_only_the_confirmed_entry() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    for name in ["old", "middle", "new"] {
        push(root, name);
    }
    fs::write(root.join("file"), "local").unwrap();
    let expected = token(root);
    git(root, &["pack-refs", "--all"]);
    for (i, remaining) in [
        (1, vec!["On main: new", "On main: old"]),
        (0, vec!["On main: old"]),
        (0, vec![]),
    ] {
        let stack = list(root, &expected).unwrap();
        let oid = &stack.entries[i].oid;
        assert_eq!(
            drop_entry(root, &expected, &stack.token, i as u32, oid).unwrap(),
            None
        );
        let current = list(root, &expected).unwrap();
        assert_eq!(
            current
                .entries
                .iter()
                .map(|e| e.subject.as_str())
                .collect::<Vec<_>>(),
            remaining
        );
        assert_eq!(fs::read(root.join("file")).unwrap(), b"local");
    }
    push(root, "fresh");
    assert_eq!(list(root, &expected).unwrap().entries.len(), 1);
}

/// 即使配置默认要求恢复索引，未勾选时也只按普通 apply 还原修改。勾选后保留两层字节。
#[test]
fn restore_index_is_explicit() {
    for restore in [false, true] {
        let dir = sample("--object-format=sha1");
        let root = dir.path();
        git(root, &["config", "stash.index", "true"]);
        fs::write(root.join("file"), "staged").unwrap();
        git(root, &["add", "file"]);
        push(root, "working");
        let expected = token(root);
        let stack = list(root, &expected).unwrap();
        let result = apply(
            root,
            &expected,
            &stack.token,
            0,
            &stack.entries[0].oid,
            restore,
            restore,
        )
        .unwrap();
        assert_eq!(result, None);
        assert_eq!(
            git(root, &["show", ":file"]),
            if restore { "staged" } else { "base" }
        );
        assert_eq!(fs::read(root.join("file")).unwrap(), b"working");
        assert_eq!(git(root, &["stash", "list"]).is_empty(), restore);
    }
}

/// 两侧提交修改同一行。应用后删除也必须停在冲突现场，保留原日志和索引阶段。
#[test]
fn conflicts_keep_original_and_stages() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    push(root, "stash");
    fs::write(root.join("file"), "current").unwrap();
    git(root, &["commit", "-am", "changed"]);
    let expected = token(root);
    let stack = list(root, &expected).unwrap();
    let oid = &stack.entries[0].oid;
    let reason = apply(root, &expected, &stack.token, 0, oid, true, false).unwrap_err();
    // 必须经真实应用路径登记，不能仅依赖单独构造的冲突索引。
    assert!(repository(root).unwrap().stash_conflict);
    assert!(
        reason.contains("改动页") && reason.contains("冲突"),
        "{reason}"
    );
    assert_eq!(git(root, &["show", ":2:file"]), "current");
    assert_eq!(git(root, &["show", ":3:file"]), "stash");
    assert!(!root.join(".git/MERGE_HEAD").exists());
    verify(root, &stack.token, 0, oid).unwrap();
}
