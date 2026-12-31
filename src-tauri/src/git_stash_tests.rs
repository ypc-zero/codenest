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
    // 允许同一根目录的长短名，但项目子目录不能冒充已核对的根目录。
    let nested = root.join("项目");
    fs::create_dir(&nested).unwrap();
    assert!(verify(&nested, &stack.token, 2, &oid).is_err());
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

/// 关联工作树共享搁置日志以及进程内仓库锁，工作树令牌和真正恢复的磁盘文件仍各自独立。
#[test]
fn linked_worktrees_share_stack_and_write_exclusion() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let other = tempfile::tempdir().unwrap();
    let linked = other.path().join("关联");
    git(
        root,
        &["worktree", "add", "-b", "side", linked.to_str().unwrap()],
    );
    push(root, "from main");
    let expected = token(&linked);
    let stack = list(&linked, &expected).unwrap();
    let oid = &stack.entries[0].oid;
    let main = list(root, &token(root)).unwrap();
    assert_eq!(stack.entries, main.entries);
    assert!(verify(&linked, &main.token, 0, oid).is_err());
    let lock = WriteGuard::worktree(&root.join(".git")).unwrap();
    assert!(drop_entry(&linked, &expected, &stack.token, 0, oid).is_err());
    assert!(apply(&linked, &expected, &stack.token, 0, oid, true, false).is_err());
    drop(lock);
    push(root, "another");
    assert!(drop_entry(&linked, &expected, &stack.token, 0, oid).is_err());
    assert!(apply(&linked, &expected, &stack.token, 0, oid, true, false).is_err());
    let fresh = list(&linked, &expected).unwrap();
    assert_eq!(
        apply(&linked, &expected, &fresh.token, 1, oid, true, false).unwrap(),
        None
    );
    assert_eq!(fs::read(linked.join("file")).unwrap(), b"from main");
    assert_eq!(fs::read(root.join("file")).unwrap(), b"base");
    assert_eq!(
        git(root, &["stash", "list", "--format=%gs"]),
        "On main: another"
    );
}

/// 先恢复普通文件再检出第三父提交会留下部分写入。必须在实际应用前拦截被忽略的同名文件。
#[test]
fn protects_ignored_files_in_both_stash_trees() {
    for tracked in [false, true] {
        let dir = sample("--object-format=sha1");
        let root = dir.path();
        fs::write(root.join("file"), "changed").unwrap();
        fs::write(root.join("other"), "saved").unwrap();
        if tracked {
            git(root, &["add", "other"]);
        }
        git(root, &["stash", "push", "-u"]);
        fs::create_dir_all(root.join(".git/info")).unwrap();
        fs::write(root.join(".git/info/exclude"), "other\n").unwrap();
        fs::write(root.join("other"), "local").unwrap();
        let expected = token(root);
        let stack = list(root, &expected).unwrap();
        let oid = &stack.entries[0].oid;
        assert!(apply(root, &expected, &stack.token, 0, oid, true, false).is_err());
        assert_eq!(fs::read(root.join("file")).unwrap(), b"base");
        assert_eq!(fs::read(root.join("other")).unwrap(), b"local");
        verify(root, &stack.token, 0, oid).unwrap();
    }
}

/// 工作树状态令牌不包含所有磁盘内容，未暂存、未跟踪以及被标记为不检查的文件均需额外拦截。
#[test]
fn dirty_or_hidden_changes_and_repository_locks_stop_writes() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    push(root, "saved");
    let expected = token(root);
    let stack = list(root, &expected).unwrap();
    let oid = &stack.entries[0].oid;
    let attempt = || apply(root, &expected, &stack.token, 0, oid, true, false);
    for marker in [
        "refs/stash.lock",
        "logs/refs/stash.lock",
        "index.lock",
        "MERGE_AUTOSTASH",
        "rebase-merge",
    ] {
        let path = root.join(".git").join(marker);
        fs::write(&path, "busy").unwrap();
        assert!(attempt().is_err(), "{marker}");
        assert!(
            drop_entry(root, &expected, &stack.token, 0, oid).is_err(),
            "{marker}"
        );
        assert_eq!(fs::read(&path).unwrap(), b"busy");
        fs::remove_file(path).unwrap();
    }
    fs::write(root.join("untracked"), "local").unwrap();
    assert!(attempt().is_err());
    fs::remove_file(root.join("untracked")).unwrap();
    fs::write(root.join("file"), "local").unwrap();
    assert!(attempt().is_err());
    git(root, &["update-index", "--assume-unchanged", "file"]);
    assert!(attempt().is_err());
    assert_eq!(fs::read(root.join("file")).unwrap(), b"local");
    verify(root, &stack.token, 0, oid).unwrap();
}

/// 第三父提交检出时需要不存在的必需过滤器。Git 已恢复普通文件再失败，不得回滚或删除原记录。
#[test]
fn partial_untracked_restore_never_drops() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    fs::write(root.join("file"), "saved").unwrap();
    fs::write(root.join("extra"), "untracked").unwrap();
    git(root, &["stash", "push", "-u"]);
    // 测试命令继承 --literal-pathspecs 时，部分 Git 版本会将 extra 留在磁盘。
    // 先核对第三父提交，再移除仅本例建立的副本，确保进入真实应用而非提前被脏工作树拦下。
    assert_eq!(git(root, &["show", "refs/stash^3:extra"]), "untracked");
    if root.join("extra").exists() {
        fs::remove_file(root.join("extra")).unwrap();
    }
    fs::create_dir_all(root.join(".git/info")).unwrap();
    fs::write(root.join(".git/info/attributes"), "extra filter=missing\n").unwrap();
    git(root, &["config", "filter.missing.smudge", ""]);
    git(root, &["config", "filter.missing.required", "true"]);
    assert!(repository(root).unwrap().changes.is_empty());
    let expected = token(root);
    let stack = list(root, &expected).unwrap();
    let oid = &stack.entries[0].oid;
    let result = apply(root, &expected, &stack.token, 0, oid, true, false).unwrap_err();
    assert!(
        result.contains("部分文件") && result.contains("原记录已保留"),
        "{result}"
    );
    assert_eq!(fs::read(root.join("file")).unwrap(), b"saved");
    assert_eq!(git(root, &["show", &format!("{oid}^3:extra")]), "untracked");
    verify(root, &stack.token, 0, oid).unwrap();
}

/// 隔离的 gitlink 指向当前本地提交，无需联网或创建真实远程子模块。
#[test]
fn submodule_pointer_is_never_treated_as_a_regular_file() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    push(root, "saved");
    let head = git(root, &["rev-parse", "HEAD"]);
    git(
        root,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},child"),
        ],
    );
    git(root, &["commit", "-m", "link"]);
    fs::create_dir_all(root.join("child")).unwrap();
    fs::write(root.join("child/local"), "protected").unwrap();
    let expected = token(root);
    let stack = list(root, &expected).unwrap();
    let oid = &stack.entries[0].oid;
    assert!(apply(root, &expected, &stack.token, 0, oid, true, false).is_err());
    assert_eq!(fs::read(root.join("child/local")).unwrap(), b"protected");
    assert_eq!(fs::read(root.join("file")).unwrap(), b"base");
    verify(root, &stack.token, 0, oid).unwrap();
}

/// 模拟另一个客户端在 apply 成功和第二阶段删除之间清掉较旧记录。
/// 即使当前序号和栈顶 OID 都没变，也不得把一次过期确认继续用于删除。
#[test]
fn changed_log_after_success_blocks_second_phase() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    push(root, "older");
    push(root, "selected");
    let stack = list(root, &token(root)).unwrap();
    let oid = &stack.entries[0].oid;
    git(root, &["stash", "apply", oid]);
    git(root, &["stash", "drop", "refs/stash@{1}"]);
    let location = Location::discover(root).unwrap();
    let expected = token(root);
    assert!(remove::one(root, &location, &expected, &stack.token, 0, oid).is_err());
    assert_eq!(git(root, &["rev-parse", "refs/stash"]), *oid);
    assert_eq!(fs::read(root.join("file")).unwrap(), b"selected");
}

/// 保存后目录被改名，Git 可以将新增文件迁移至新目录。保护要检查合并树实际目标。
#[test]
fn renamed_directory_cannot_overwrite_ignored_target() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    fs::create_dir(root.join("old")).unwrap();
    git(root, &["mv", "file", "old/file"]);
    git(root, &["commit", "-m", "directory"]);
    fs::write(root.join("old/new"), "saved").unwrap();
    git(root, &["add", "old/new"]);
    git(root, &["stash", "push"]);
    git(root, &["mv", "old", "moved"]);
    git(root, &["commit", "-m", "rename"]);
    git(root, &["config", "merge.directoryRenames", "true"]);
    fs::create_dir_all(root.join(".git/info")).unwrap();
    fs::write(root.join(".git/info/exclude"), "moved/new\n").unwrap();
    fs::write(root.join("moved/new"), "protected").unwrap();
    let expected = token(root);
    let stack = list(root, &expected).unwrap();
    let oid = &stack.entries[0].oid;
    let error = apply(root, &expected, &stack.token, 0, oid, true, false).unwrap_err();
    assert!(error.contains("覆盖"), "{error}");
    assert_eq!(fs::read(root.join("moved/new")).unwrap(), b"protected");
    assert!(!root.join("old/new").exists());
    verify(root, &stack.token, 0, oid).unwrap();
}
