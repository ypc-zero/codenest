//! 只在隔离的临时目录中构造真实操作，生产代码不发起、继续或中止任何合并。

use super::*;
use crate::git::{git_command, repository};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;
use tempfile::TempDir;

/// 用固定身份和退出码构造样本，不使用日常用户的系统配置、签名或凭据。
fn sample(root: &Path, args: &[&str], code: i32) -> String {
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
        ])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

/// 两端修改同一行，允许关联工作树单独合并，另一工作树保持干净。
fn diverged(format: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sample(
        root,
        &["init", "-b", "main", &format!("--object-format={format}")],
        0,
    );
    sample(root, &["config", "core.autocrlf", "false"], 0);
    for name in ["base", "side", "main"] {
        if name == "side" {
            sample(root, &["switch", "-c", "side"], 0);
        } else if name == "main" {
            sample(root, &["switch", "main"], 0);
        }
        fs::write(root.join("file"), format!("{name}\n")).unwrap();
        sample(root, &["add", "file"], 0);
        sample(root, &["commit", "-m", name], 0);
    }
    dir
}

/// 逐字节比较样本工作区及管理目录中的普通文件，涵盖索引、引用、对象、日志与操作标记。
fn contents(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            files.extend(contents(&path));
        } else if entry.file_type().unwrap().is_file() {
            files.insert(path.clone(), fs::read(path).unwrap());
        }
    }
    files
}

/// 外部编辑不等于索引已解决。选择当前侧后零改动仍需提交，提交完成才撤下提示。
#[test]
fn refresh_tracks_real_index_without_touching_the_scene() {
    let repo = diverged("sha1");
    let root = repo.path();
    let clean = repository(root).unwrap();
    assert!(serde_json::to_value(&clean)
        .unwrap()
        .get("mergeState")
        .is_none());
    sample(root, &["merge", "--no-edit", "side"], 1);
    assert_eq!(
        repository(root).unwrap().merge_state,
        Some(MergeState::Conflicted)
    );
    fs::write(root.join("file"), "external edit\n").unwrap();
    let before = contents(root);
    let wire = serde_json::to_value(repository(root).unwrap()).unwrap();
    assert_eq!(wire["mergeState"], json!({"phase": "conflicted"}));
    assert_eq!(contents(root), before);
    fs::write(root.join("file"), "main\n").unwrap();
    sample(root, &["add", "file"], 0);
    let resolved = repository(root).unwrap();
    assert!(resolved.changes.is_empty());
    assert_eq!(resolved.write_token, clean.write_token);
    assert_eq!(
        serde_json::to_value(&resolved).unwrap()["mergeState"],
        json!({"phase": "pendingCommit"})
    );
    fs::write(root.join("file"), "new external edit\n").unwrap();
    let before = contents(root);
    assert_eq!(
        repository(root).unwrap().merge_state,
        Some(MergeState::PendingCommit)
    );
    assert_eq!(contents(root), before);
    sample(root, &["commit", "-m", "done"], 0);
    assert!(repository(root).unwrap().merge_state.is_none());
}

/// SHA-256 关联工作树必须读自己的管理目录。普通合并和其他操作不能互相污染。
#[test]
fn linked_worktree_and_other_operations_are_distinct() {
    let repo = diverged("sha256");
    let linked = tempfile::tempdir().unwrap();
    let root = linked.path();
    sample(
        repo.path(),
        &[
            "worktree",
            "add",
            "--detach",
            root.to_str().unwrap(),
            "main",
        ],
        0,
    );
    let sub = root.join("子 项目");
    fs::create_dir(&sub).unwrap();
    sample(root, &["merge", "--no-edit", "side"], 1);
    assert_eq!(
        repository(&sub).unwrap().merge_state,
        Some(MergeState::Conflicted)
    );
    assert!(repository(repo.path()).unwrap().merge_state.is_none());
    let dir = PathBuf::from(sample(root, &["rev-parse", "--absolute-git-dir"], 0));
    fs::create_dir(dir.join("rebase-merge")).unwrap();
    assert_eq!(
        repository(&sub).unwrap().merge_state,
        Some(MergeState::Other)
    );
    // 即使创建过程中断、没有清单，恢复目录也优先于已有的冲突及变基标记，且只影响本工作树。
    let recovery = dir.join(RECOVERY_DIR);
    fs::create_dir(&recovery).unwrap();
    assert_eq!(
        serde_json::to_value(repository(&sub).unwrap()).unwrap()["mergeState"],
        json!({"phase": "recovery"})
    );
    assert!(repository(repo.path()).unwrap().merge_state.is_none());
    fs::remove_dir(&recovery).unwrap();
    fs::remove_dir(dir.join("rebase-merge")).unwrap();
    fs::remove_file(dir.join("MERGE_HEAD")).unwrap();
    assert_eq!(
        repository(&sub).unwrap().merge_state,
        Some(MergeState::Unknown)
    );
    sample(repo.path(), &["cherry-pick", "side"], 1);
    assert_eq!(
        repository(repo.path()).unwrap().merge_state,
        Some(MergeState::Other)
    );
}

/// 保留损坏、缺对象、非提交、多头和外部操作现场，不向界面透出标记原文或对象号。
#[test]
fn malformed_or_inconsistent_markers_are_not_ready_to_commit() {
    let repo = diverged("sha1");
    let root = repo.path();
    let marker = root.join(".git/MERGE_HEAD");
    let target = sample(root, &["rev-parse", "side"], 0);
    for bad in [
        "PRIVATE-MARKER".into(),
        "0".repeat(40),
        sample(root, &["rev-parse", "HEAD:file"], 0),
        sample(root, &["rev-parse", "HEAD"], 0),
        format!("{target}\n{target}\n"),
    ] {
        fs::write(&marker, &bad).unwrap();
        let wire = serde_json::to_value(repository(root).unwrap()).unwrap();
        assert_eq!(wire["mergeState"], json!({"phase": "unknown"}));
        assert!(!wire.to_string().contains(&bad));
    }
    fs::write(&marker, format!("{target}\r\n")).unwrap();
    fs::write(root.join(".git/CHERRY_PICK_HEAD"), &target).unwrap();
    assert_eq!(
        repository(root).unwrap().merge_state,
        Some(MergeState::Other)
    );
}

/// Git 可在没有冲突时停留在待提交阶段。已有暂存项或外部编辑都不能被只读识别改写。
#[test]
fn clean_no_commit_merge_is_pending_and_read_only() {
    let repo = diverged("sha1");
    let root = repo.path();
    sample(root, &["merge", "--no-commit", "-Xours", "side"], 0);
    let before = contents(root);
    assert_eq!(
        repository(root).unwrap().merge_state,
        Some(MergeState::PendingCommit)
    );
    assert_eq!(contents(root), before);
}

/// 旧页面的暂存和取消暂存请求可能在外部合并开始后才抵达，此时普通路径也必须保持只读。
#[test]
fn pending_merge_rejects_both_index_directions() {
    let repo = diverged("sha1");
    let root = repo.path();
    sample(root, &["merge", "--no-commit", "-Xours", "side"], 0);
    fs::write(root.join("external"), "staged").unwrap();
    sample(root, &["add", "external"], 0);
    fs::write(root.join("external"), "unstaged").unwrap();
    let snapshot = repository(root).unwrap();
    let before = contents(root);
    let changes: Vec<_> = snapshot
        .changes
        .iter()
        .filter(|row| row.path == "external")
        .collect();
    assert_eq!(changes.len(), 2);
    for row in changes {
        let reason = crate::git::write::set_staged(root, row, &snapshot.write_token).unwrap_err();
        assert!(reason.contains("只读"), "{reason}");
        assert_eq!(contents(root), before);
    }
}

/// 模拟应用退出后重新读取，已有副本、未知内容和异常入口都不能被刷新改写或当作正常状态。
#[test]
fn recovery_survives_drop_and_abnormal_entries() {
    let repo = diverged("sha1");
    let root = repo.path();
    let git_dir = root.join(".git");
    let dir = git_dir.join(RECOVERY_DIR);
    let head = sample(root, &["rev-parse", "HEAD"], 0);
    let target = sample(root, &["rev-parse", "side"], 0);
    let backup = crate::git::merge_backup::Backup::create(
        root,
        &git_dir,
        &head,
        &target,
        &"c".repeat(40),
        &["file".into()],
    )
    .unwrap();
    drop(backup);
    fs::write(root.join("file"), "new external edit").unwrap();
    let before = contents(root);
    assert_eq!(
        repository(root).unwrap().merge_state,
        Some(MergeState::Recovery)
    );
    assert_eq!(contents(root), before);
    fs::rename(&dir, git_dir.join("saved")).unwrap();
    fs::write(&dir, "private").unwrap();
    fs::write(git_dir.join("MERGE_HEAD"), "broken").unwrap();
    let wire = serde_json::to_value(repository(root).unwrap()).unwrap();
    assert_eq!(wire["mergeState"], json!({"phase": "recovery"}));
    assert!(!wire.to_string().contains("private"));
    assert_eq!(fs::read(&dir).unwrap(), b"private");
}
