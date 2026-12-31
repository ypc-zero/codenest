//! 每例只在新建的临时仓库中操作，包含关联检出和管理目录，退出后由 TempDir 统一回收。

use super::*;
use crate::git::repository;
use std::fs;
use tempfile::TempDir;

/// 样本命令使用独立的 Git 配置和测试身份，避免继承外部签名与钩子。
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

/// 构建两棵共享对象与引用、各自维护 HEAD 和索引的工作树。
fn sample() -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("工作树 测试")
        .tempdir()
        .unwrap();
    git(dir.path(), &["init", "-b", "main", "main"]);
    let main = dir.path().join("main");
    fs::write(main.join("file"), b"base").unwrap();
    git(&main, &["add", "file"]);
    git(&main, &["commit", "-m", "base"]);
    git(
        &main,
        &["worktree", "add", "-b", "feature/one", "../关联 树"],
    );
    dir
}

/// 和工作台一样从当前项目快照取得确认令牌。
fn expected(project: &Path) -> String {
    repository(project).unwrap().write_token
}

/// 在已有未提交和未跟踪内容时锁定和解锁，只改变该树的管理锁。
#[test]
fn locks_and_unlocks_only_the_selected_registration() {
    let dir = sample();
    let main = dir.path().join("main");
    let target = dir.path().join("关联 树");
    let admin = Location::discover(&target).unwrap().git_dir;
    fs::write(target.join("file"), b"staged").unwrap();
    git(&target, &["add", "file"]);
    fs::write(target.join("file"), b"local").unwrap();
    fs::write(target.join("new"), b"untracked").unwrap();
    let index = fs::read(admin.join("index")).unwrap();
    let head = fs::read(admin.join("HEAD")).unwrap();
    let refs = git(&main, &["show-ref"]);
    let key = expected(&main);
    let items = list(&main, &key).unwrap();
    assert_eq!(items.len(), 2);
    assert!(
        items[0].main && items[0].current && items[0].available,
        "{items:?}"
    );
    let item = &items[1];
    assert!(
        !item.main && !item.current && item.available && !item.locked,
        "{item:?}"
    );
    assert_eq!(item.branch.as_deref(), Some("feature/one"));
    assert_eq!(item.oid, items[0].oid);
    let reason = "--保留 离线修改";
    set_locked(&main, &key, &item.path, &item.token, true, reason).unwrap();
    assert!(verify(&main, &key, &item.path, &item.token).is_err());
    let locked = list(&main, &key).unwrap().pop().unwrap();
    assert!(locked.locked && locked.available);
    assert_eq!(locked.reason.as_deref(), Some(reason));
    assert!(
        verify(&main, &key, &locked.path, &locked.token)
            .unwrap()
            .locked
    );
    set_locked(&main, &key, &locked.path, &locked.token, false, "").unwrap();
    assert!(!admin.join("locked").exists());
    assert_eq!(fs::read(admin.join("HEAD")).unwrap(), head);
    assert_eq!(fs::read(admin.join("index")).unwrap(), index);
    assert_eq!(git(&main, &["show-ref"]), refs);
    assert_eq!(fs::read(target.join("file")).unwrap(), b"local");
    assert_eq!(fs::read(target.join("new")).unwrap(), b"untracked");
}
