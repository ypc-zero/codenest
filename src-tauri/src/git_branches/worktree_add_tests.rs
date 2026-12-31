//! 每个样本同时拥有临时来源仓库和所有目标目录。不访问用户项目、远端或共享测试目录。
use super::*;
use crate::git::repository;
use std::path::PathBuf;

/// 测试期间保留整个临时目录的所有权，仅在样本释放时清理。
struct Sample {
    /// 来源和各工作树的共同父目录。
    home: PathBuf,
    /// 只供本测试使用的来源仓库。
    root: PathBuf,
    /// 用户输入的完整绝对路径，包含空格和中文。
    path: String,
    /// 来源当前确认令牌。
    expected: String,
}

/// 使用离线命令构造和检查样本，避免执行用户配置的钩子或提交签名。
fn git(root: &Path, args: &[&str]) -> String {
    let output = git_command(root)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl Sample {
    /// 保留不同起点的两个分支，避免仅验证分支名而遗漏错误的检出内容。
    fn new() -> Self {
        let home = std::env::temp_dir().join(format!("wt-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir(&home).unwrap();
        let root = home.join("repo");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        fs::write(root.join("file"), "first").unwrap();
        git(&root, &["add", "file"]);
        git(&root, &["commit", "-m", "first"]);
        git(&root, &["branch", "topic"]);
        fs::write(root.join("file"), "second").unwrap();
        git(&root, &["commit", "-am", "second"]);
        let expected = repository(&root).unwrap().write_token;
        let path = home.join("工作 树").to_str().unwrap().to_owned();
        Self {
            home,
            root,
            path,
            expected,
        }
    }

    /// 确认调用只复用预检返回的字段，模拟前端先展示再提交。
    fn confirm(&self, p: &Preview) -> Result<Option<String>, String> {
        apply(
            &self.root,
            &self.expected,
            &p.path,
            &p.branch,
            p.new_branch,
            &p.token,
        )
    }
}

impl Drop for Sample {
    /// 仅清理由本测试独占新建的临时目录。
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

/// 复用已有空闲分支，不移动其指针，不将来源 HEAD 误用作文件起点。
#[test]
fn existing_local_branch() {
    let s = Sample::new();
    let p = preview(&s.root, &s.expected, &s.path, "topic", false).unwrap();
    assert!(!Path::new(&s.path).exists());
    assert_eq!(p.oid, git(&s.root, &["rev-parse", "topic"]));
    assert_eq!(s.confirm(&p).unwrap(), None);
    let target = Path::new(&s.path);
    assert_eq!(git(target, &["branch", "--show-current"]), "topic");
    assert_eq!(fs::read_to_string(target.join("file")).unwrap(), "first");
    assert_eq!(git(target, &["status", "--porcelain"]), "");
    assert_eq!(git(&s.root, &["branch", "--show-current"]), "main");
}

/// 仅目标提交要求 LFS 时也应在新建目录前停止，不能从当前磁盘上的属性推断新工作树。
#[test]
fn preflight_checks_attributes_of_selected_commit() {
    let mut s = Sample::new();
    fs::write(s.root.join(".gitattributes"), "other filter=lfs\n").unwrap();
    // 先写入未配置过滤器的普通内容，再只为目标提交绑定属性。
    fs::write(s.root.join("other"), "content").unwrap();
    git(
        &s.root,
        &[
            "-c",
            "filter.lfs.process=",
            "-c",
            "filter.lfs.clean=",
            "-c",
            "filter.lfs.required=false",
            "add",
            ".gitattributes",
            "other",
        ],
    );
    git(
        &s.root,
        &[
            "-c",
            "filter.lfs.process=",
            "-c",
            "filter.lfs.clean=",
            "-c",
            "filter.lfs.required=false",
            "commit",
            "-m",
            "filtered",
        ],
    );
    git(&s.root, &["branch", "filtered"]);
    git(
        &s.root,
        &[
            "-c",
            "filter.lfs.process=",
            "-c",
            "filter.lfs.clean=",
            "-c",
            "filter.lfs.required=false",
            "switch",
            "topic",
        ],
    );
    s.expected = repository(&s.root).unwrap().write_token;
    let error = preview(&s.root, &s.expected, &s.path, "filtered", false).unwrap_err();
    assert!(error.contains("过滤器"), "{error}");
    assert!(!Path::new(&s.path).exists());
}

/// packed-refs 没有对应的同名目录，仍须拦住大小写近似的同名标签和父子引用冲突。
#[test]
fn reject_packed_name_collisions() {
    let s = Sample::new();
    git(&s.root, &["tag", "Release"]);
    git(&s.root, &["branch", "namespace/child"]);
    git(&s.root, &["pack-refs", "--all", "--no-prune"]);
    for branch in ["release", "NAMESPACE"] {
        assert!(preview(&s.root, &s.expected, &s.path, branch, true).is_err());
    }
    assert!(!Path::new(&s.path).exists());
}

/// 新建分支只取来源提交，不带出暂存、未暂存、未跟踪内容，也不自动关联上游。
#[test]
fn new_branch_keeps_dirty_source() {
    let mut s = Sample::new();
    git(&s.root, &["config", "branch.autoSetupMerge", "always"]);
    fs::write(s.root.join("file"), "staged").unwrap();
    git(&s.root, &["add", "file"]);
    fs::write(s.root.join("file"), "unstaged").unwrap();
    fs::write(s.root.join("extra"), "private").unwrap();
    s.expected = repository(&s.root).unwrap().write_token;
    let p = preview(&s.root, &s.expected, &s.path, "feature/本地", true).unwrap();
    assert_eq!(p.oid, git(&s.root, &["rev-parse", "HEAD"]));
    assert_eq!(git(&s.root, &["branch", "--list", &p.branch]), "");
    assert_eq!(s.confirm(&p).unwrap(), None);
    let target = Path::new(&s.path);
    assert_eq!(git(target, &["branch", "--show-current"]), p.branch);
    assert_eq!(
        git(
            target,
            &["for-each-ref", "--format=%(upstream)", "refs/heads/feature"]
        ),
        ""
    );
    assert_eq!(fs::read_to_string(target.join("file")).unwrap(), "second");
    assert!(!target.join("extra").exists());
    assert_eq!(git(&s.root, &["show", ":file"]), "staged");
    assert_eq!(fs::read_to_string(s.root.join("file")).unwrap(), "unstaged");
    assert_eq!(fs::read_to_string(s.root.join("extra")).unwrap(), "private");
}

/// 预检是纯读取。仓库写入版本、确认版本、目录、分支和创建方式均不能串用。
#[test]
fn confirm_requires_same_intent_and_fresh_references() {
    let s = Sample::new();
    let p = preview(&s.root, &s.expected, &s.path, "topic", false).unwrap();
    let serialized = serde_json::to_value(&p).unwrap();
    assert_eq!(serialized.as_object().unwrap().len(), 5);
    assert_eq!(serialized["newBranch"], false);
    let other = s.home.join("another");
    assert!(apply(
        &s.root,
        &s.expected,
        other.to_str().unwrap(),
        "topic",
        false,
        &p.token
    )
    .is_err());
    assert!(!other.exists());
    assert!(apply(&s.root, &s.expected, &s.path, "another", true, &p.token).is_err());
    assert!(apply(&s.root, &s.expected, &s.path, "topic", false, "stale").is_err());
    assert!(preview(&s.root, "stale", &s.path, "topic", false).is_err());
    git(&s.root, &["update-ref", "refs/heads/topic", "HEAD"]);
    assert!(s.confirm(&p).is_err());
    assert!(!Path::new(&s.path).exists());
    assert_eq!(git(&s.root, &["branch", "--list", "another"]), "");
}

/// 预览与确认之间，父目录身份变化、末级空目录被抢建或用户文件出现都必须原样保留。
#[test]
fn reject_replaced_parent_and_occupied_target() {
    let s = Sample::new();
    let parent = s.home.join("parent");
    fs::create_dir(&parent).unwrap();
    let target = parent.join("output");
    let p = preview(
        &s.root,
        &s.expected,
        target.to_str().unwrap(),
        "fresh",
        true,
    )
    .unwrap();
    fs::rename(&parent, s.home.join("old")).unwrap();
    fs::create_dir(&parent).unwrap();
    assert!(s.confirm(&p).is_err());
    assert!(!target.exists());
    let p = preview(
        &s.root,
        &s.expected,
        target.to_str().unwrap(),
        "fresh",
        true,
    )
    .unwrap();
    fs::create_dir(&target).unwrap();
    assert!(s.confirm(&p).is_err());
    assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
    fs::write(target.join("mine"), "untouched").unwrap();
    assert!(s.confirm(&p).is_err());
    assert_eq!(
        fs::read_to_string(target.join("mine")).unwrap(),
        "untouched"
    );
    assert_eq!(git(&s.root, &["branch", "--list", "fresh"]), "");
}

/// 所有外部路径只查普通目录项，不进入普通仓库、裸仓、管理目录或来源项目内部。
#[test]
fn reject_unsafe_paths() {
    let s = Sample::new();
    let foreign = s.home.join("foreign");
    let bare = s.home.join("bare");
    fs::create_dir(&foreign).unwrap();
    fs::create_dir(&bare).unwrap();
    git(&foreign, &["init", "-b", "main"]);
    git(&bare, &["init", "--bare", "-b", "main"]);
    for path in [
        PathBuf::from("relative"),
        s.home.join("missing/child"),
        s.home.join("foo/../child"),
        s.home.join("child."),
        s.home.join("child:stream"),
        s.home.join("NUL"),
        s.home.join(".git"),
        s.root.join("child"),
        s.root.join(".git/child"),
        foreign.join("child"),
        bare.join("child"),
    ] {
        assert!(
            preview(&s.root, &s.expected, path.to_str().unwrap(), "fresh", true).is_err(),
            "{path:?}"
        );
    }
}

/// 已登记的分支和目录在路径离线后仍保留。禁止通过新建工作树间接整理失效记录。
#[test]
fn occupied_and_missing_worktrees_survive_preflight() {
    let s = Sample::new();
    let target = s.home.join("linked");
    git(
        &s.root,
        &["worktree", "add", target.to_str().unwrap(), "topic"],
    );
    assert!(preview(&s.root, &s.expected, &s.path, "topic", false).is_err());
    fs::rename(&target, s.home.join("unavailable")).unwrap();
    assert!(preview(
        &s.root,
        &s.expected,
        target.to_str().unwrap(),
        "fresh",
        true
    )
    .is_err());
    assert!(preview(&s.root, &s.expected, &s.path, "topic", false).is_err());
    assert!(git(&s.root, &["worktree", "list", "--porcelain"]).contains("branch refs/heads/topic"));
    assert!(!target.exists());
}

/// 标签、符号别名、远端猜测和动态简写均不能代替唯一的本地分支。
#[test]
fn reject_ambiguous_and_symbolic_refs() {
    let s = Sample::new();
    git(&s.root, &["tag", "topic"]);
    git(&s.root, &["config", "core.warnAmbiguousRefs", "false"]);
    git(
        &s.root,
        &["symbolic-ref", "refs/heads/alias", "refs/heads/missing"],
    );
    git(
        &s.root,
        &["update-ref", "refs/remotes/origin/only-remote", "HEAD"],
    );
    for (branch, new) in [
        ("topic", false),
        ("main", false),
        ("alias", true),
        ("only-remote", false),
        ("refs/heads/topic", false),
        ("@{-1}", true),
        ("HEAD", true),
        ("--force", true),
    ] {
        assert!(
            preview(&s.root, &s.expected, &s.path, branch, new).is_err(),
            "{branch}"
        );
    }
    assert!(!Path::new(&s.path).exists());
}

/// 隐式上游、条件包含和可执行配置必须在任何写入之前被识别，即便它们在确认前才出现。
#[test]
fn reject_hidden_configuration_and_hooks() {
    let s = Sample::new();
    let p = preview(&s.root, &s.expected, &s.path, "fresh", true).unwrap();
    for (key, value) in [
        ("branch.fresh.remote", "origin"),
        ("includeIf.onbranch:fresh.path", "missing"),
        ("core.hooksPath", "external"),
        ("hook.mine.command", "false"),
        ("filter.mine.smudge", "false"),
    ] {
        git(&s.root, &["config", key, value]);
        assert!(s.confirm(&p).is_err(), "{key}");
        assert!(
            preview(&s.root, &s.expected, &s.path, "fresh", true).is_err(),
            "{key}"
        );
        git(&s.root, &["config", "--unset", key]);
    }
    fs::write(s.root.join(".git/hooks/post-checkout"), "exit 1").unwrap();
    assert!(s.confirm(&p).is_err());
    assert!(!Path::new(&s.path).exists());
}

/// 目标上级若被改为联接或链接，不能沿地址探测、更不能把工作树写到链接实际指向的目录。
#[test]
fn junction_is_never_followed() {
    let s = Sample::new();
    let alias = s.home.join("alias");
    let real = s.home.join("real");
    fs::create_dir(&real).unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 所有路径都是本测试的固定目录名，不接受任意命令或用户路径。
        let output = Command::new("cmd.exe")
            .current_dir(&s.home)
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .args(["/d", "/c", "mklink", "/J", "alias", "real"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    assert!(preview(
        &s.root,
        &s.expected,
        alias.join("child").to_str().unwrap(),
        "fresh",
        true
    )
    .is_err());
    assert!(preview(&s.root, &s.expected, alias.to_str().unwrap(), "fresh", true).is_err());
    assert_eq!(fs::read_dir(real).unwrap().count(), 0);
}

/// 从已有的关联工作树和项目子目录发起，仓库级互斥仍须覆盖主工作树的写入。
#[test]
fn linked_project_and_shared_guard() {
    let s = Sample::new();
    let linked = s.home.join("linked");
    git(
        &s.root,
        &["worktree", "add", linked.to_str().unwrap(), "topic"],
    );
    let project = linked.join("sub");
    fs::create_dir(&project).unwrap();
    let expected = repository(&project).unwrap().write_token;
    let p = preview(&project, &expected, &s.path, "fresh", true).unwrap();
    assert_eq!(p.oid, git(&s.root, &["rev-parse", "topic"]));
    let confirm = || apply(&project, &expected, &s.path, "fresh", true, &p.token);
    let lock = WriteGuard::worktree(&s.root.join(".git")).unwrap();
    assert!(confirm().is_err());
    assert!(!Path::new(&s.path).exists());
    drop(lock);
    assert_eq!(confirm().unwrap(), None);
    assert_eq!(git(&linked, &["branch", "--show-current"]), "topic");
    assert_eq!(git(Path::new(&s.path), &["rev-parse", "HEAD"]), p.oid);
}

/// 确认后来源 HEAD 已移动时，过期条件不能创建任何目录或分支。
#[test]
fn moved_head_prevents_writes() {
    let s = Sample::new();
    let p = preview(&s.root, &s.expected, &s.path, "fresh", true).unwrap();
    git(&s.root, &["commit", "--allow-empty", "-m", "next"]);
    assert!(s.confirm(&p).is_err());
    assert!(!Path::new(&s.path).exists());
    assert_eq!(git(&s.root, &["branch", "--list", "fresh"]), "");
}

/// 模拟文件检出期间有另一个客户端创建目标分支。保留已经检出的独立工作树与外部引用，
/// 不切换它、不按名字删除文件，也不把其他客户端刚创建的分支强行改到预览提交上。
#[test]
fn concurrent_branch_creation_preserves_partial_worktree() {
    let s = Sample::new();
    let source = Location::discover(&s.root).unwrap();
    let plan = inspect(&s.root, &s.expected, &s.path, "fresh", true, &source).unwrap();
    let target = Path::new(&s.path);
    let directory = create_directory(&plan.parent.directory, target).unwrap();
    git(&s.root, &["branch", "fresh", "topic"]);
    assert!(plan
        .populate(&source, &s.root, &s.expected, directory)
        .is_err());
    assert_eq!(git(target, &["branch", "--show-current"]), "");
    assert_eq!(git(target, &["rev-parse", "HEAD"]), plan.preview.oid);
    assert_eq!(fs::read_to_string(target.join("file")).unwrap(), "second");
    assert_eq!(
        git(&s.root, &["rev-parse", "fresh"]),
        git(&s.root, &["rev-parse", "topic"])
    );
    assert_eq!(git(&s.root, &["branch", "--show-current"]), "main");
}
