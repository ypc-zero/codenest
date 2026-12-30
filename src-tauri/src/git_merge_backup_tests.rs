//! 只在临时 Git 仓库内改写样本，不依赖开发仓库的配置、分支或索引。

use super::*;
use crate::git::git_command;
use serde_json::json;
use tempfile::TempDir;

/// 创建真实索引，并保留与暂存内容不同的本地二进制编辑。
fn sample() -> TempDir {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    fs::write(root.join("data"), b"staged\n").unwrap();
    for args in [&["init", "-q"][..], &["add", "data"]] {
        let result = git_command(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    fs::write(root.join("data"), [0, 255, 13, 10]).unwrap();
    repo
}

/// 使用固定的提交标识模拟已由合并调用方完成的预检，不在备份层创建提交。
fn create(root: &Path, paths: &[&str]) -> Result<Backup, String> {
    Backup::create(
        root,
        &root.join(".git"),
        &"a".repeat(40),
        &"b".repeat(40),
        &"c".repeat(40),
        &paths.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
    )
}

/// 核对恢复所需的全部原文，模拟检出后只核对旧索引、安装新索引、确认成功并清理。
#[test]
fn exact_bytes_missing_empty_and_explicit_finish() {
    let repo = sample();
    let root = repo.path();
    let index = root.join(".git/index");
    let old = fs::read(&index).unwrap();
    let dir = root.join(".git").join(RECOVERY_DIR);
    fs::write(root.join("空 文件"), []).unwrap();
    let backup = create(root, &["data", "gone/file", "空 文件"]).unwrap();
    backup.verify().unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["version"], 2);
    assert_eq!(manifest["head"], "a".repeat(40));
    assert_eq!(manifest["target"], "b".repeat(40));
    assert_eq!(manifest["commit"], "c".repeat(40));
    assert_eq!(fs::read(dir.join("index")).unwrap(), old);
    assert_eq!(fs::read(dir.join("file-0000")).unwrap(), [0, 255, 13, 10]);
    assert_eq!(
        manifest["files"][1],
        json!({"path":"gone/file","backup":null,"missing":true,"size":null})
    );
    assert_eq!(
        manifest["files"][2],
        json!({"path":"空 文件","backup":"file-0002","missing":false,"size":0,
          "sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"})
    );
    assert!(fs::read(dir.join("file-0002")).unwrap().is_empty());
    fs::write(root.join("data"), b"checked out").unwrap();
    backup.verify_index().unwrap();
    fs::write(&index, b"new index").unwrap();
    backup.finish().unwrap();
    assert!(!dir.exists());
    assert_eq!(fs::read(index).unwrap(), b"new index");
    assert_eq!(fs::read(root.join("data")).unwrap(), b"checked out");
}

/// 原件内容、删除及新建都要阻断检出，失败后即使误调 finish 也不能删除备份。
#[test]
fn changed_deleted_and_new_files_are_preserved() {
    for action in ["edit", "delete", "create"] {
        let repo = sample();
        let root = repo.path();
        let backup = create(root, &["data", "new"]).unwrap();
        match action {
            "edit" => fs::write(root.join("data"), b"edit").unwrap(),
            "delete" => fs::remove_file(root.join("data")).unwrap(),
            _ => fs::write(root.join("new"), []).unwrap(),
        }
        assert!(backup.verify().is_err());
        assert!(backup.finish().is_err());
        assert_eq!(
            fs::read(root.join(".git").join(RECOVERY_DIR).join("file-0000")).unwrap(),
            [0, 255, 13, 10]
        );
        assert!(create(root, &["data"]).is_err());
    }
}

/// 真实索引、索引副本以及两者被同时改成相同内容时，都不能用新索引覆盖外部操作。
#[test]
fn index_recheck_detects_changes_on_either_side() {
    for action in ["original", "copy", "both", "removed"] {
        let repo = sample();
        let root = repo.path();
        let index = root.join(".git/index");
        let dir = root.join(".git").join(RECOVERY_DIR);
        let backup = create(root, &["data"]).unwrap();
        backup.verify().unwrap();
        let mut changed = fs::read(&index).unwrap();
        changed[0] ^= 1;
        if action == "removed" {
            fs::remove_file(&index).unwrap();
        }
        if matches!(action, "original" | "both") {
            fs::write(&index, &changed).unwrap();
        }
        if matches!(action, "copy" | "both") {
            fs::write(dir.join("index"), &changed).unwrap();
        }
        assert!(backup.verify_index().is_err());
        drop(backup);
        assert!(dir.join("manifest.json").is_file());
    }
}

/// 成功后的清理只能处理自己的副本。未知内容、缺件、同名替换和篡改都必须在首次删除前被发现。
#[test]
fn cleanup_rejects_unknown_or_replaced_entries_before_deleting_anything() {
    for action in [
        "extra", "subdir", "missing", "replace", "corrupt", "manifest", "hardlink", "swap",
    ] {
        let repo = sample();
        let root = repo.path();
        let dir = root.join(".git").join(RECOVERY_DIR);
        let backup = create(root, &["data"]).unwrap();
        backup.verify().unwrap();
        let data = dir.join("file-0000");
        match action {
            "extra" => fs::write(dir.join("unknown"), b"keep").unwrap(),
            "subdir" => fs::create_dir(dir.join("unknown")).unwrap(),
            "missing" => fs::remove_file(&data).unwrap(),
            "replace" => {
                fs::rename(&data, root.join("old")).unwrap();
                fs::copy(root.join("old"), &data).unwrap();
            }
            "corrupt" => fs::write(&data, b"edit").unwrap(),
            "manifest" => fs::write(dir.join("manifest.json"), b"{}").unwrap(),
            "hardlink" => fs::hard_link(&data, root.join("alias")).unwrap(),
            _ => {
                let old = root.join(".git/old");
                fs::rename(&dir, &old).unwrap();
                fs::create_dir(&dir).unwrap();
                for name in ["manifest.json", "index", "file-0000"] {
                    fs::rename(old.join(name), dir.join(name)).unwrap();
                }
            }
        }
        assert!(backup.finish().is_err(), "{action}");
        assert!(dir.join("index").is_file(), "{action}");
        assert!(dir.join("manifest.json").is_file(), "{action}");
        if action == "extra" {
            assert_eq!(fs::read(dir.join("unknown")).unwrap(), b"keep");
        }
    }
}

/// 目录名和单项原路径均不能影响备份布局。超预算或危险的原件在创建目录前拒绝。
#[test]
fn aliases_escapes_links_and_budget_are_rejected() {
    let repo = sample();
    let root = repo.path();
    let dir = root.join(".git").join(RECOVERY_DIR);
    for path in [
        "",
        "/",
        "../outside",
        "d/./x",
        "a//b",
        "a/",
        ".GiT/index",
        "git~1/index",
        "file.",
        "a ",
        "C:/tmp",
        "a:b",
        "a\\b",
        "NUL.txt",
    ] {
        assert!(create(root, &[path]).is_err(), "{path}");
        assert!(!dir.exists());
    }
    for pair in [["a", "A"], ["a", "a"], ["a", "A/file"]] {
        assert!(create(root, &pair).is_err());
    }
    fs::hard_link(root.join("data"), root.join("alias")).unwrap();
    assert!(create(root, &["data"]).is_err());
    File::create(root.join("large"))
        .unwrap()
        .set_len(LIMIT as u64)
        .unwrap();
    assert!(create(root, &["large"]).is_err());
    assert!(!dir.exists());
    fs::write(&dir, b"keep").unwrap();
    assert!(create(root, &[]).is_err());
    assert_eq!(fs::read(dir).unwrap(), b"keep");
}

/// 在临时仓库内构造目录联接或符号链接，包含失效的恢复入口，不依赖 Windows 开发者模式。
#[test]
fn linked_parent_and_dangling_recovery_are_never_followed() {
    let repo = sample();
    let root = repo.path();
    let target = root.join("target");
    let link = root.join("link");
    let dir = root.join(".git").join(RECOVERY_DIR);
    fs::create_dir(&target).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd.exe")
        .current_dir(root)
        .args(["/d", "/c", "mklink", "/J", "link", "target"])
        .output()
        .unwrap()
        .status
        .success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(create(root, &["link/file"]).is_err());
    fs::rename(link, &dir).unwrap();
    assert!(create(root, &[]).is_err());
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    fs::remove_dir(&target).unwrap();
    assert!(create(root, &[]).is_err());
    assert!(is_link(&fs::symlink_metadata(&dir).unwrap()));
    assert_eq!(
        crate::git::repository(root).unwrap().merge_state,
        Some(crate::git::merge_state::MergeState::Recovery)
    );
}
