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

/// 从关联树的子目录发起查询，主树与当前树都可定位，但均不可锁定或解锁。
#[test]
fn protects_main_and_current_from_a_nested_project() {
    let dir = sample();
    let main = dir.path().join("main");
    let project = dir.path().join("关联 树").join("子目录");
    fs::create_dir(&project).unwrap();
    git(&main, &["worktree", "lock", "../关联 树"]);
    let key = expected(&project);
    let items = list(&project, &key).unwrap();
    assert!(items[0].main && !items[0].current);
    assert!(!items[1].main && items[1].current && items[1].locked);
    assert_eq!(items[1].reason, None);
    for item in items {
        let checked = verify(&project, &key, &item.path, &item.token).unwrap();
        assert_eq!(checked.token, item.token);
        assert!(set_locked(&project, &key, &item.path, &item.token, !item.locked, "").is_err());
    }
    assert!(list(&project, &key).unwrap()[1].locked);
}

/// 原生相对指针与绝对路径都能定位。分离 HEAD 不得伪装成同一提交上某个分支。
#[test]
fn recognizes_detached_and_relative_links() {
    let dir = sample();
    let main = dir.path().join("main");
    git(
        &main,
        &[
            "worktree",
            "add",
            "--relative-paths",
            "--detach",
            "../detached",
        ],
    );
    let key = expected(&main);
    let item = list(&main, &key)
        .unwrap()
        .into_iter()
        .find(|e| e.branch.is_none())
        .unwrap();
    assert!(
        item.available && !item.main && !item.current && !item.bare,
        "{item:?}"
    );
    assert_eq!(item.oid, Some(git(&main, &["rev-parse", "HEAD"])));
    set_locked(&main, &key, &item.path, &item.token, true, "").unwrap();
    let locked = list(&main, &key)
        .unwrap()
        .into_iter()
        .find(|e| e.path == item.path)
        .unwrap();
    assert!(locked.locked && locked.reason.is_none());
    assert!(set_locked(&main, &key, &locked.path, &locked.token, true, "更改").is_err());
}

/// 从裸仓库的关联树查看，首条只代表仓库。未出生分支有名称，没有有效提交号。
#[test]
fn distinguishes_bare_main_and_unborn_branch() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "--bare", "-b", "base", "bare.git"]);
    git(
        &dir.path().join("bare.git"),
        &["worktree", "add", "--orphan", "-b", "empty", "../empty"],
    );
    let project = dir.path().join("empty");
    let key = expected(&project);
    let items = list(&project, &key).unwrap();
    assert!(items[0].bare && items[0].main && !items[0].available && !items[0].current);
    assert!(verify(&project, &key, &items[0].path, &items[0].token).is_err());
    assert!(items[1].current && items[1].available, "{items:?}");
    assert_eq!(items[1].branch.as_deref(), Some("empty"));
    assert_eq!(items[1].oid, None);
    verify(&project, &key, &items[1].path, &items[1].token).unwrap();
}

/// 缺失的登记仍展示。锁住后离线的工作树不能解锁，未锁定的也不能自动清理。
#[test]
fn preserves_missing_and_locked_offline_registrations() {
    let dir = sample();
    let main = dir.path().join("main");
    git(&main, &["worktree", "add", "--detach", "../offline"]);
    let reason = "保留\nbranch refs/heads/伪字段";
    git(
        &main,
        &["worktree", "lock", "--reason", reason, "../offline"],
    );
    for name in ["offline", "关联 树"] {
        fs::rename(
            dir.path().join(name),
            dir.path().join(format!("{name}-moved")),
        )
        .unwrap();
    }
    let key = expected(&main);
    let items = list(&main, &key).unwrap();
    assert_eq!(items.len(), 3);
    for item in &items[1..] {
        assert!(!item.available && !item.current && !item.main);
        if item.locked {
            assert_eq!(item.reason.as_deref(), Some(reason));
            assert!(item.branch.is_none() && !item.prunable);
        } else {
            assert!(item.prunable && item.reason.is_none());
        }
        assert!(verify(&main, &key, &item.path, &item.token).is_err());
        assert!(set_locked(&main, &key, &item.path, &item.token, !item.locked, "").is_err());
    }
    assert_eq!(list(&main, &key).unwrap().len(), 3);
}

/// 不能将另一条记录的令牌拼接给目标，不能将根路径缩写成文件夹名或改为任意已存在目录。
#[test]
fn refuses_wrong_project_path_token_and_busy_repository() {
    let dir = sample();
    let main = dir.path().join("main");
    let target = dir.path().join("关联 树");
    let key = expected(&main);
    let items = list(&main, &key).unwrap();
    let item = &items[1];
    assert!(verify(&main, &key, &item.path, &items[0].token).is_err());
    for path in [
        "关联 树",
        dir.path().to_str().unwrap(),
        &format!("{}/.", item.path),
    ] {
        assert!(verify(&main, &key, path, &item.token).is_err());
    }
    assert!(list(&main, "过期").is_err());
    assert!(set_locked(&main, &key, &item.path, "伪造", true, "").is_err());
    let admin = Location::discover(&target).unwrap().git_dir;
    let _guard = WriteGuard::worktree(&admin).unwrap();
    assert!(set_locked(&main, &key, &item.path, &item.token, true, "").is_err());
    assert!(!admin.join("locked").exists());
}

/// 同提交切换分支、同分支前移和外部锁原因变动都让旧选择失效。
#[test]
fn rejects_changed_branch_head_and_lock_reason() {
    let dir = sample();
    let main = dir.path().join("main");
    let target = dir.path().join("关联 树");
    let key = expected(&main);
    let first = list(&main, &key).unwrap().pop().unwrap();
    git(&target, &["switch", "-c", "other"]);
    assert!(verify(&main, &key, &first.path, &first.token).is_err());
    let next = list(&main, &key).unwrap().pop().unwrap();
    git(&target, &["commit", "--allow-empty", "-m", "next"]);
    assert!(set_locked(&main, &key, &next.path, &next.token, true, "").is_err());
    git(
        &main,
        &["worktree", "lock", "--reason", "外部锁", &next.path],
    );
    let locked = list(&main, &key).unwrap().pop().unwrap();
    git(&main, &["worktree", "unlock", &next.path]);
    git(
        &main,
        &["worktree", "lock", "--reason", "新原因", &next.path],
    );
    assert!(set_locked(&main, &key, &locked.path, &locked.token, false, "").is_err());
    assert_eq!(
        list(&main, &key).unwrap()[1].reason.as_deref(),
        Some("新原因")
    );
}

/// 路径和 .git 指针完全相同，目录身份变化也必须使已有确认失效。换成独立仓库后，
/// 即便旧管理登记仍存在，也不能凭该条目打开或锁定这棵无关的树。
#[test]
fn rejects_recreated_root_and_unrelated_repository() {
    let dir = sample();
    let main = dir.path().join("main");
    let target = dir.path().join("关联 树");
    let saved = dir.path().join("saved");
    let key = expected(&main);
    let old = list(&main, &key).unwrap().pop().unwrap();
    fs::rename(&target, &saved).unwrap();
    fs::create_dir(&target).unwrap();
    fs::copy(saved.join(".git"), target.join(".git")).unwrap();
    assert!(verify(&main, &key, &old.path, &old.token).is_err());
    fs::rename(target.join(".git"), target.join("old-gitfile")).unwrap();
    git(&target, &["init", "-b", "other"]);
    let other = list(&main, &key).unwrap().pop().unwrap();
    assert!(!other.available);
    assert!(verify(&main, &key, &other.path, &other.token).is_err());
    assert!(set_locked(&main, &key, &other.path, &other.token, true, "").is_err());
    assert_eq!(git(&target, &["symbolic-ref", "HEAD"]), "refs/heads/other");
}

/// 将临时仓库的检出目录原样移到联接后方。即使 Git 仍识别为同一检出，也不能打开或改锁。
#[test]
fn rejects_junction_even_if_checkout_still_resolves() {
    let dir = sample();
    let main = dir.path().join("main");
    let target = dir.path().join("关联 树");
    let admin = Location::discover(&target).unwrap().git_dir;
    let key = expected(&main);
    let old = list(&main, &key).unwrap().pop().unwrap();
    let moved = dir.path().join("moved");
    fs::rename(&target, &moved).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd.exe")
        .current_dir(dir.path())
        .args(["/d", "/c", "mklink", "/J", "关联 树", "moved"])
        .output()
        .unwrap()
        .status
        .success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(&moved, &target).unwrap();
    assert!(verify(&main, &key, &old.path, &old.token).is_err());
    let changed = list(&main, &key).unwrap().pop().unwrap();
    assert!(!changed.available);
    assert!(set_locked(&main, &key, &changed.path, &changed.token, true, "").is_err());
    assert!(!admin.join("locked").exists());
    assert_eq!(fs::read(moved.join("file")).unwrap(), b"base");
}

/// 不信任损坏的记录、同一路径的多个登记或非本地 HEAD，仍按 NUL 正确读取换行和空格。
#[test]
fn parses_only_complete_unambiguous_records() {
    let location = Location {
        root: "project".into(),
        git_dir: "project/.git".into(),
        common: "project/.git".into(),
    };
    let oid = "a".repeat(64);
    let record = format!("worktree path\nwith space\0HEAD {oid}\0detached\0\0");
    assert!(parse(&record[..record.len() - 1], &location).is_err());
    let duplicate = parse(&record.repeat(2), &location).unwrap();
    assert_eq!(duplicate[0].path, "path\nwith space");
    assert_eq!(duplicate[0].oid.as_ref(), Some(&oid));
    assert!(duplicate.iter().all(|item| !item.available));
    let unusual = record.replace("detached", "branch refs/tags/release");
    let item = parse(&unusual, &location).unwrap().pop().unwrap();
    assert!(!item.available && item.branch.is_none());
}

/// 即使原因文本相同，替换为另一把锁后也需重新确认。硬链接会让管理文件归属不明。
#[test]
fn rejects_replaced_lock_and_shared_file() {
    let dir = sample();
    let main = dir.path().join("main");
    let admin = Location::discover(&dir.path().join("关联 树"))
        .unwrap()
        .git_dir;
    let lock = admin.join("locked");
    git(
        &main,
        &["worktree", "lock", "--reason", "保留", "../关联 树"],
    );
    let key = expected(&main);
    let old = list(&main, &key).unwrap().pop().unwrap();
    let replacement = admin.join("replacement");
    fs::copy(&lock, &replacement).unwrap();
    fs::rename(&replacement, &lock).unwrap();
    assert!(set_locked(&main, &key, &old.path, &old.token, false, "").is_err());
    assert!(lock.is_file());
    fs::hard_link(&lock, &replacement).unwrap();
    let shared = list(&main, &key).unwrap().pop().unwrap();
    assert!(shared.locked && !shared.available);
    assert!(set_locked(&main, &key, &shared.path, &shared.token, false, "").is_err());
    assert_eq!(fs::read(&lock).unwrap(), fs::read(&replacement).unwrap());
}

/// 禁止不可见字符或写出后无法完整读取的锁原因，也不把解锁请求当作状态反转操作。
#[test]
fn rejects_ambiguous_reason_and_repeated_unlock() {
    let dir = sample();
    let main = dir.path().join("main");
    let key = expected(&main);
    let item = list(&main, &key).unwrap().pop().unwrap();
    for reason in ["原因\0隐藏", "\u{202e}反向", &"x".repeat(ERROR_LIMIT)] {
        assert!(set_locked(&main, &key, &item.path, &item.token, true, reason).is_err());
    }
    assert!(set_locked(&main, &key, &item.path, &item.token, false, "").is_err());
    assert!(!list(&main, &key).unwrap()[1].locked);
}
