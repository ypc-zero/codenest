//! 仅在一次性临时仓库中创建、检查和移除关联树，不访问开发仓库或已有的用户工作树。

use super::*;
use crate::git::repository;
use std::path::PathBuf;
use tempfile::TempDir;

/// 隔离系统、用户和继承的 Git 配置，所有样本命令限定在本例临时目录内。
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

/// 由同一临时目录持有主树和目标，避免任何测试需要按外部路径清理。
struct Sample {
    /// 析构时仅清理本例所创建的临时数据。
    _dir: TempDir,
    /// 临时仓库的主工作树。
    root: PathBuf,
    /// 与主树并排创建的关联工作树。
    target: PathBuf,
    /// 主工作树当前的写入令牌。
    expected: String,
}

impl Sample {
    /// 保留空格、中文和多级文件名，便于覆盖路径拆分与空目录误判。
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("主 仓库");
        let target = dir.path().join("关联 工作树");
        fs::create_dir_all(root.join("src")).unwrap();
        git(&root, &["init", "-b", "main"]);
        fs::write(root.join("src/file"), "base").unwrap();
        fs::write(root.join(".gitignore"), "ignored\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "base"]);
        git(
            &root,
            &["worktree", "add", "-b", "topic", target.to_str().unwrap()],
        );
        // 工作台从 Git 清单回传完整目标名。Windows 临时目录可能含 8.3 短名，
        // 来源项目保留原拼写，目标模拟 Git 清单使用展开后的工作树根。
        let target = PathBuf::from(git(&target, &["rev-parse", "--show-toplevel"]));
        let expected = repository(&root).unwrap().write_token;
        Self {
            _dir: dir,
            root,
            target,
            expected,
        }
    }

    /// 模拟 IPC 传入的完整目标路径，绝不从环境变量或当前工作目录选树。
    fn path(&self) -> &str {
        self.target.to_str().unwrap()
    }

    /// 使用真实预览入口取得本次确认。
    fn preview(&self) -> Preview {
        preview(&self.root, &self.expected, self.path()).unwrap()
    }
}

/// 普通移除后主树和分支均保留，旧确认不能被再次使用。
#[test]
fn removes_clean_checkout_only() {
    let s = Sample::new();
    let view = s.preview();
    assert_eq!(view.branch.as_deref(), Some("topic"));
    assert_eq!(view.path, s.path());
    assert_eq!(view.oid, git(&s.root, &["rev-parse", "refs/heads/topic"]));
    apply(&s.root, &s.expected, s.path(), &view.token).unwrap();
    assert!(!s.target.exists());
    assert_eq!(git(&s.root, &["rev-parse", "refs/heads/topic"]), view.oid);
    assert_eq!(fs::read(s.root.join("src/file")).unwrap(), b"base");
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
}

/// Git 原生清理不会保护被忽略文件，确认阶段必须重新遍历而非依赖预览状态。
#[test]
fn refuses_ignored_content_after_preview() {
    let s = Sample::new();
    let view = s.preview();
    let file = s.target.join("ignored");
    fs::write(&file, "keep").unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    assert_eq!(fs::read(file).unwrap(), b"keep");
}

/// 拒绝主树、当前树、相对路径、向上跳转、未登记目录、子树和其他仓库。
#[test]
fn rejects_untrusted_or_protected_paths() {
    let s = Sample::new();
    let other = Sample::new();
    let path = s.path();
    let local = repository(&s.target).unwrap().write_token;
    for bad in [
        s.root.to_str().unwrap(),
        "关联 工作树",
        "--force",
        other.path(),
        &format!("{path}/src"),
        &format!("{path}/src/.."),
    ] {
        assert!(preview(&s.root, &s.expected, bad).is_err(), "{bad}");
    }
    for protected in [&s.root, &s.target] {
        assert!(preview(&s.target, &local, protected.to_str().unwrap()).is_err());
    }
    assert!(s.target.join("src/file").is_file());
    assert!(other.target.join("src/file").is_file());
}

/// 同提交的分支切换、原始索引重建和错误确认均使旧令牌失效。
#[test]
fn binds_target_index_branch_and_confirmation() {
    let s = Sample::new();
    let initial = s.preview();
    assert!(apply(&s.root, &s.expected, s.path(), "invalid").is_err());
    let index = Location::discover(&s.target).unwrap().git_dir.join("index");
    let old = index.with_extension("old");
    fs::rename(&index, &old).unwrap();
    fs::copy(&old, &index).unwrap();
    fs::remove_file(&old).unwrap();
    let rebuilt = s.preview();
    assert_ne!(rebuilt.token, initial.token);
    assert!(apply(&s.root, &s.expected, s.path(), &initial.token).is_err());
    git(&s.target, &["switch", "-c", "new"]);
    let switched = s.preview();
    assert_eq!(switched.oid, initial.oid);
    assert_eq!(switched.branch.as_deref(), Some("new"));
    assert!(apply(&s.root, &s.expected, s.path(), &rebuilt.token).is_err());
    assert!(s.target.exists());
}

/// 不允许跨越仓库级写互斥，也不能复用来源 HEAD 或暂存内容已失效的写入令牌。
#[test]
fn checks_source_snapshot_and_repository_guard() {
    let s = Sample::new();
    let view = s.preview();
    let dir = Location::discover(&s.target).unwrap().git_dir;
    let guard = WriteGuard::worktree(&dir).unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token)
        .unwrap_err()
        .contains("其他 Git 写入"));
    drop(guard);
    fs::write(s.root.join("src/file"), "staged").unwrap();
    git(&s.root, &["add", "src/file"]);
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    assert!(s.target.is_dir());
}

/// 即使 Git 的默认未跟踪显示已关闭，也不能接受额外文件、空目录、嵌套仓库或改动。
#[test]
fn rejects_untracked_nested_dirty_and_staged_files() {
    let s = Sample::new();
    git(&s.root, &["config", "status.showUntrackedFiles", "no"]);
    let extra = s.target.join("src/untracked");
    fs::write(&extra, "keep").unwrap();
    assert!(preview(&s.root, &s.expected, s.path()).is_err());
    fs::remove_file(&extra).unwrap();
    fs::create_dir(&extra).unwrap();
    assert!(preview(&s.root, &s.expected, s.path()).is_err());
    fs::remove_dir(&extra).unwrap();
    fs::write(s.target.join("src/file"), "work").unwrap();
    assert!(preview(&s.root, &s.expected, s.path()).is_err());
    git(&s.target, &["add", "src/file"]);
    assert!(preview(&s.root, &s.expected, s.path()).is_err());
    git(&s.target, &["commit", "-m", "edited"]);
    git(&s.target.join("src"), &["init", "-b", "nested"]);
    assert!(preview(&s.root, &s.expected, s.path()).is_err());
    assert!(s.target.join("src/.git").is_dir());
}

/// 索引隐藏标记无论有没有实际修改都阻止移除，不给后续编辑留下误删窗口。
#[test]
fn rejects_hidden_index_flags_and_gitlinks() {
    let s = Sample::new();
    for flag in ["assume-unchanged", "skip-worktree"] {
        git(
            &s.target,
            &["update-index", &format!("--{flag}"), "src/file"],
        );
        assert!(preview(&s.root, &s.expected, s.path()).is_err());
        git(
            &s.target,
            &["update-index", &format!("--no-{flag}"), "src/file"],
        );
    }
    let oid = git(&s.root, &["rev-parse", "HEAD"]);
    git(
        &s.target,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{oid},module"),
        ],
    );
    git(&s.target, &["commit", "-m", "gitlink"]);
    assert!(preview(&s.root, &s.expected, s.path()).is_err());
}

/// 即使当前没有文件差异，锁和暂未结束的操作也必须留下现场。
#[test]
fn rejects_locks_in_progress_operations_and_unknown_admin_data() {
    let s = Sample::new();
    let view = s.preview();
    git(&s.root, &["worktree", "lock", "--reason", "保留", s.path()]);
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    git(&s.root, &["worktree", "unlock", s.path()]);
    let loc = Location::discover(&s.target).unwrap();
    for marker in [
        "index.lock",
        "HEAD.lock",
        "REBASE_HEAD",
        "BISECT_LOG",
        "MERGE_HEAD",
        "MERGE_AUTOSTASH",
        "CHERRY_PICK_HEAD",
        "unknown.backup",
    ] {
        let file = loc.git_dir.join(marker);
        fs::write(&file, "keep").unwrap();
        assert!(preview(&s.root, &s.expected, s.path()).is_err(), "{marker}");
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        fs::remove_file(file).unwrap();
    }
    let lock = loc.common.join("refs/heads/topic.lock");
    fs::write(&lock, "keep").unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    assert!(lock.exists() && s.target.exists());
}

/// 过期登记不会触发清理。手动改名后仍必须能找到管理目录和原文件。
#[test]
fn leaves_stale_registration_in_place() {
    let s = Sample::new();
    let view = s.preview();
    let admin = Location::discover(&s.target).unwrap().git_dir;
    let moved = s.target.with_file_name("原目录");
    fs::rename(&s.target, &moved).unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    assert!(admin.join("gitdir").is_file());
    assert_eq!(fs::read(moved.join("src/file")).unwrap(), b"base");
}

/// 仅用复制的 gitfile 冒充另一棵受信任的工作树时，来源和目标两个方向都必须拒绝。
#[test]
fn rejects_broken_pointers_and_forged_source() {
    let s = Sample::new();
    let loc = Location::discover(&s.target).unwrap();
    let fake = s.target.with_file_name("伪造来源");
    fs::create_dir(&fake).unwrap();
    fs::copy(s.target.join(".git"), fake.join(".git")).unwrap();
    assert!(ownership::current(&fake).is_err());
    let view = s.preview();
    let reverse = loc.git_dir.join("gitdir");
    let original = fs::read(&reverse).unwrap();
    fs::write(&reverse, format!("{}\n", fake.join(".git").display())).unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    fs::write(&reverse, original).unwrap();
    let other = Sample::new();
    fs::copy(other.target.join(".git"), s.target.join(".git")).unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    assert!(s.target.is_dir() && other.target.is_dir());
}

/// 目录联接或符号链接即使指向内容一致的普通目录，也不能跟随或递归移除。
#[test]
fn rejects_directory_links_without_touching_contents() {
    let s = Sample::new();
    let view = s.preview();
    fs::rename(s.target.join("src"), s.target.with_file_name("real")).unwrap();
    #[cfg(windows)]
    assert!(Command::new("cmd.exe")
        .current_dir(&s.target)
        .args(["/d", "/c", "mklink", "/J", "src", r"..\real"])
        .output()
        .unwrap()
        .status
        .success());
    #[cfg(unix)]
    std::os::unix::fs::symlink("../real", s.target.join("src")).unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    assert_eq!(
        fs::read(s.target.with_file_name("real").join("file")).unwrap(),
        b"base"
    );
}

/// 分离 HEAD 仍由本地分支保留时可以移除。若出现仅由该 HEAD 定位的新提交，
/// 应先创建分支保留它，不能把干净的 status 当作可恢复的保证。
#[test]
fn protects_unreferenced_detached_commits() {
    let s = Sample::new();
    git(&s.target, &["switch", "--detach"]);
    let view = s.preview();
    assert!(view.branch.is_none());
    git(&s.target, &["commit", "--allow-empty", "-m", "detached"]);
    assert!(preview(&s.root, &s.expected, s.path()).is_err());
    git(&s.target, &["branch", "kept"]);
    let kept = s.preview();
    assert_ne!(view.oid, kept.oid);
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    apply(&s.root, &s.expected, s.path(), &kept.token).unwrap();
    assert_eq!(git(&s.root, &["rev-parse", "refs/heads/kept"]), kept.oid);
}

/// 从另一棵关联树的项目子目录出发，核对相对登记和主树边界。
#[test]
fn allows_linked_source_subdirectory_and_relative_pointers() {
    let s = Sample::new();
    let sibling = s.target.with_file_name("另一棵树");
    git(
        &s.root,
        &[
            "worktree",
            "add",
            "--relative-paths",
            "-b",
            "other",
            sibling.to_str().unwrap(),
        ],
    );
    let project = sibling.join("src");
    let token = repository(&project).unwrap().write_token;
    let view = preview(&project, &token, s.path()).unwrap();
    apply(&project, &token, s.path(), &view.token).unwrap();
    assert!(project.join("file").is_file());
    assert!(s.root.join("src/file").is_file());
    assert!(!s.target.exists());
}

/// 即使本机工作树文件与索引一致，缺失的 blob 也意味着无法从提交恢复文件。
#[test]
fn rejects_missing_local_blob() {
    let s = Sample::new();
    let view = s.preview();
    let oid = git(&s.target, &["rev-parse", "HEAD:src/file"]);
    let object = s.root.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
    fs::rename(object, s.target.with_file_name("临时对象")).unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    assert_eq!(fs::read(s.target.join("src/file")).unwrap(), b"base");
}

/// Windows 上用只共享读写的句柄阻止 Git 删除已跟踪文件。部分失败必须明确告知，
/// 即使 Git 同时删掉了管理目录，也不能重试、补删文件或删除对应分支。
#[cfg(windows)]
#[test]
fn warns_if_git_cannot_finish_removing_files() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let s = Sample::new();
    let view = s.preview();
    let file = s.target.join("src/file");
    let _guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(&file)
        .unwrap();
    let error = apply(&s.root, &s.expected, s.path(), &view.token).unwrap_err();
    assert!(error.contains(PARTIAL), "{error}");
    assert_eq!(fs::read(file).unwrap(), b"base");
    assert_eq!(git(&s.root, &["rev-parse", "refs/heads/topic"]), view.oid);
}

/// 两棵工作树同时指向同一分支时，即使提交恰好相同，也不能认定占用归属。
#[test]
fn refuses_duplicate_branch_occupation() {
    let s = Sample::new();
    let view = s.preview();
    git(&s.root, &["symbolic-ref", "HEAD", "refs/heads/topic"]);
    let expected = repository(&s.root).unwrap().write_token;
    assert!(preview(&s.root, &expected, s.path()).is_err());
    assert!(apply(&s.root, &expected, s.path(), &view.token).is_err());
    assert!(s.target.exists() && s.root.exists());
}
