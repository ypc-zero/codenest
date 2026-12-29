//! 仅在独立临时目录验证克隆输出。真实 Git 测试也只访问样本内新建的本地仓库。

use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

/// 每例独占含中文和空格的临时父目录，预先保留一份无关文件以检查清理边界。
fn sample() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("克隆 样本 ")
        .tempdir_in(std::env::current_dir().unwrap())
        .unwrap();
    fs::write(dir.path().join("保留"), "原文").unwrap();
    dir
}

/// 模拟 Git 新建并填充工作树，再由调用方读取路径检查已完成的输出。
fn checkout(stage: &Stage, contents: &str) {
    let path = stage.checkout();
    assert!(absent(path).unwrap());
    fs::create_dir(path).unwrap();
    fs::create_dir(path.join(".git")).unwrap();
    fs::write(path.join("说明.txt"), contents).unwrap();
    assert_eq!(stage.checkout(), path);
}

/// 比较预览快照散列，确保上层可以原样纳入确认令牌。
fn hash(destination: &Destination) -> u64 {
    let mut version = DefaultHasher::new();
    destination.hash(&mut version);
    version.finish()
}

/// 完整流程保留普通路径，成功后只余用户原有文件和完整的新工作树。
#[test]
fn publish_moves_only_the_checkout_into_the_requested_unicode_path() {
    let dir = sample();
    let parent = dir.path();
    let target = parent.join("中文 项目 🐾");
    let destination = Destination::inspect(parent, "中文 项目 🐾").unwrap();
    assert_eq!(destination.target(), target);
    assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    let stage = destination.begin().unwrap();
    assert_eq!(stage.root().parent(), Some(parent));
    assert_ne!(stage.root(), target);
    assert!(!stage.checkout().exists());
    checkout(&stage, "完整输出");
    let before = platform::identity(&stage.output().unwrap()).unwrap();
    assert!(!target.exists());
    assert_eq!(stage.publish().unwrap(), target);
    let published = open_directory(&target, Access::Inspect).unwrap();
    assert_eq!(before, platform::identity(&published).unwrap());
    assert_eq!(
        fs::read_to_string(target.join("说明.txt")).unwrap(),
        "完整输出"
    );
    assert!(target.join(".git").is_dir());
    assert_eq!(fs::read_to_string(parent.join("保留")).unwrap(), "原文");
    assert_eq!(fs::read_dir(parent).unwrap().count(), 2);
}

/// 用真实本地克隆验证目录保护不妨碍 Git 新建工作树、写入对象和验证 HEAD，取消时也不修改来源。
#[test]
fn local_git_can_clone_verify_and_publish_or_discard_under_the_guard() {
    let dir = sample();
    let root = dir.path();
    let source = root.join("来源");
    let git = |cwd: &Path, args: &[&str]| {
        let result = super::super::git_command(cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_CEILING_DIRECTORIES", root)
            .env("GIT_ALLOW_PROTOCOL", "file")
            .args([
                "-c",
                "user.name=Sample",
                "-c",
                "user.email=sample@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}：{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    };
    git(root, &["init", "--template=", "-b", "main", "来源"]);
    fs::write(source.join("说明.txt"), "内容").unwrap();
    git(&source, &["add", "说明.txt"]);
    git(&source, &["commit", "-m", "本地样本"]);
    let head = git(&source, &["rev-parse", "HEAD"]);
    let destination = Destination::inspect(root, "落盘 目录").unwrap();
    for publish in [false, true] {
        let stage = destination.begin().unwrap();
        let temporary = stage.root().to_owned();
        git(
            root,
            &[
                "clone",
                "--no-local",
                "--template=",
                "--",
                source.to_str().unwrap(),
                stage.checkout().to_str().unwrap(),
            ],
        );
        assert_eq!(git(stage.checkout(), &["rev-parse", "HEAD"]), head);
        if publish {
            let target = stage.publish().unwrap();
            assert_eq!(git(&target, &["rev-parse", "HEAD"]), head);
            assert_eq!(fs::read_to_string(target.join("说明.txt")).unwrap(), "内容");
        } else {
            drop(stage);
            assert!(!destination.target().exists());
        }
        assert!(!temporary.exists());
        assert_eq!(git(&source, &["rev-parse", "HEAD"]), head);
    }
}

/// 未启动、过程取消和没有检出目录的失败路径都应清空本次暂存区，保留其他任务。
#[test]
fn cancelled_stages_are_discarded_independently() {
    let dir = sample();
    let destination = Destination::inspect(dir.path(), "新项目").unwrap();
    let first = destination.begin().unwrap();
    let second = destination.begin().unwrap();
    assert_ne!(first.root(), second.root());
    // 进程在复核前被取消，调用方只在启动时取过一次输出路径。
    fs::create_dir_all(first.checkout().join(".git/objects")).unwrap();
    drop(first);
    assert!(second.root().is_dir());
    drop(second);
    assert!(destination.begin().unwrap().publish().is_err());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert!(!destination.target().exists());
}

/// Windows 的最后一个只读句柄关闭前，已标记删除的检出仍占用暂存根。模拟助手晚于主进程释放目录。
#[cfg(windows)]
#[test]
fn windows_cleanup_waits_for_the_last_checkout_reader() {
    let dir = sample();
    let stage = Destination::inspect(dir.path(), "测试清理")
        .unwrap()
        .begin()
        .unwrap();
    checkout(&stage, "已取消的检出");
    let temporary = stage.root().to_owned();
    let reader = open_directory(stage.checkout(), Access::Inspect).unwrap();
    std::thread::scope(|scope| {
        // 进程退出后系统异步收回最后的句柄。此处只持有共享读取权限，不妨碍标记删除。
        let release = scope.spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(reader);
        });
        drop(stage);
        release.join().unwrap();
    });
    assert!(!temporary.exists(), "暂存目录不应在检出释放后残留");
    assert_eq!(fs::read_to_string(dir.path().join("保留")).unwrap(), "原文");
}

/// Windows 助手有时把当前目录设在检出中。在它关闭不共享删除权限的句柄之前不应放弃清理。
#[cfg(windows)]
#[test]
fn windows_cleanup_waits_for_the_checkout_working_directory() {
    let dir = sample();
    let stage = Destination::inspect(dir.path(), "临时占用")
        .unwrap()
        .begin()
        .unwrap();
    let temporary = stage.root().to_owned();
    let path = stage.checkout().to_owned();
    fs::create_dir_all(path.join(".git/objects")).unwrap();
    let reader = open_directory(&path, Access::Pin).unwrap();
    std::thread::scope(|scope| {
        let release = scope.spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(140));
            drop(reader);
        });
        drop(stage);
        release.join().unwrap();
    });
    assert!(!temporary.exists());
    assert_eq!(fs::read_to_string(dir.path().join("保留")).unwrap(), "原文");
}

/// 同一路径移走重建必须作废旧快照。目录里多一个无关文件不应妨碍合法传输。
#[test]
fn snapshot_binds_parent_identity_but_ignores_other_siblings() {
    let dir = sample();
    let parent = dir.path().join("父目录");
    fs::create_dir(&parent).unwrap();
    let old = Destination::inspect(&parent, "项目").unwrap();
    fs::write(parent.join("旁边的文件"), "不变").unwrap();
    let same = Destination::inspect(&parent, "项目").unwrap();
    assert_eq!(old, same);
    assert_eq!(hash(&old), hash(&same));
    fs::rename(&parent, dir.path().join("原目录")).unwrap();
    fs::create_dir(&parent).unwrap();
    let fresh = Destination::inspect(&parent, "项目").unwrap();
    assert_ne!(old, fresh);
    assert_ne!(hash(&old), hash(&fresh));
    assert!(old.begin().is_err());
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
}

/// 名称不能逃出父目录或触及管理目录。父目录必须真实存在且没有依赖当前盘符的相对片段。
#[test]
fn inspect_rejects_path_boundaries_without_creating_anything() {
    let dir = sample();
    let root = dir.path();
    for folder in [
        "",
        " ",
        ".",
        "..",
        ".git",
        ".GiT",
        ".git.",
        ".git ",
        "a/b",
        "a//b",
        "a/",
        r"a\b",
        r"..\outside",
        "../outside",
        "/absolute",
        r"C:\absolute",
        "C:relative",
        "file:data",
        "x\0y",
        "末尾.",
        "末尾 ",
    ] {
        assert!(Destination::inspect(root, folder).is_err(), "{folder:?}");
    }
    for invalid in ["", ".", "..", "folder", "E:folder", r"\absolute"] {
        assert!(Destination::inspect(Path::new(invalid), "项目").is_err());
    }
    for path in [
        root.join("保留"),
        root.join("缺失"),
        root.join("."),
        root.join(".."),
    ] {
        assert!(Destination::inspect(&path, "项目").is_err(), "{path:?}");
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

/// 只测试纯路径分类，保证 UNC、设备入口和扩展盘符在任何文件系统调用前被拒绝。
#[cfg(windows)]
#[test]
fn windows_rejects_unc_devices_and_verbatim_prefixes_before_io() {
    for raw in [
        r"\\server\share\test",
        "//server/share",
        r"\\.\C:\test",
        r"\\?\C:\test",
        r"\\?\UNC\server\share",
        r"\??\C:\test",
        r"\\.\pipe\test",
        r"C:\test:stream",
    ] {
        assert!(!platform::local(Path::new(raw)), "{raw:?}");
    }
}

/// 在精确位置模拟第三方抢占。即使只是一个空目录，失败后它也必须保持原有身份。
fn occupy(path: &Path, as_directory: bool) -> Option<platform::Identity> {
    if as_directory {
        fs::create_dir(path).unwrap();
        Some(platform::identity(&open_directory(path, Access::Inspect).unwrap()).unwrap())
    } else {
        fs::write(path, "外部文件").unwrap();
        None
    }
}

/// 检查占用者未被改写、填充或替换。
fn unchanged(path: &Path, original: Option<platform::Identity>) {
    if let Some(id) = original {
        assert_eq!(
            platform::identity(&open_directory(path, Access::Inspect).unwrap()).unwrap(),
            id
        );
        assert_eq!(fs::read_dir(path).unwrap().count(), 0);
    } else {
        assert_eq!(fs::read_to_string(path).unwrap(), "外部文件");
    }
}

/// 预览后和传输期间出现的同名文件、空目录分别阻止开始和发布，已验证的暂存内容仍正常清理。
#[test]
fn existing_or_late_target_blocks_each_phase_without_overwrite() {
    for as_directory in [false, true] {
        let dir = sample();
        let destination = Destination::inspect(dir.path(), "项目").unwrap();
        let stage = destination.begin().unwrap();
        let temporary = stage.root().to_owned();
        checkout(&stage, "不应落盘");
        let original = occupy(destination.target(), as_directory);
        assert!(Destination::inspect(dir.path(), "项目").is_err());
        assert!(destination.begin().is_err());
        assert!(stage.publish().is_err());
        assert!(!temporary.exists());
        unchanged(destination.target(), original);
    }
}

/// 直接在最后一次空缺检查之后抢占，跳过上层复核，证明底层改名本身具有禁止替换语义。
#[test]
fn atomic_rename_alone_refuses_even_a_just_created_empty_directory() {
    for as_directory in [false, true] {
        let dir = sample();
        let destination = Destination::inspect(dir.path(), "项目").unwrap();
        let stage = destination.begin().unwrap();
        checkout(&stage, "未移动");
        let output = stage.output().unwrap();
        require_vacant(destination.target()).unwrap();
        let original = occupy(destination.target(), as_directory);
        assert!(platform::rename(&stage, &output).is_err());
        unchanged(destination.target(), original);
        assert_eq!(
            fs::read_to_string(stage.checkout().join("说明.txt")).unwrap(),
            "未移动"
        );
    }
}

/// 两次真实发布并发竞争同一个目标，必须恰好成功一次，保留胜者的完整工作树。
#[test]
fn concurrent_publications_have_exactly_one_winner() {
    let dir = sample();
    let destination = Destination::inspect(dir.path(), "竞争").unwrap();
    let first = destination.begin().unwrap();
    let second = destination.begin().unwrap();
    checkout(&first, "第一份");
    checkout(&second, "第二份");
    let start = std::sync::Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            start.wait();
            first.publish()
        });
        start.wait();
        let second = second.publish();
        (worker.join().unwrap(), second)
    });
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    let winner = if a.is_ok() { "第一份" } else { "第二份" };
    assert_eq!(
        fs::read_to_string(destination.target().join("说明.txt")).unwrap(),
        winner
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

/// 替换已复核的检出目录时，不移动也不递归删除后来出现的目录。
#[test]
fn replaced_checkout_survives_publication_failure_and_cancellation() {
    for publish in [true, false] {
        let dir = sample();
        let destination = Destination::inspect(dir.path(), "项目").unwrap();
        let stage = destination.begin().unwrap();
        checkout(&stage, "原检出");
        let path = stage.checkout().to_owned();
        let saved = dir.path().join("原检出");
        fs::rename(&path, &saved).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("保留"), "后来放入").unwrap();
        if publish {
            assert!(stage.publish().is_err());
        } else {
            drop(stage);
        }
        assert_eq!(fs::read_to_string(path.join("保留")).unwrap(), "后来放入");
        assert_eq!(
            fs::read_to_string(saved.join("说明.txt")).unwrap(),
            "原检出"
        );
        assert!(!destination.target().exists());
    }
}

/// 暂存根出现无关内容或检出变成普通文件时，整个现场都保留，不猜测文件归属。
#[test]
fn unexpected_stage_contents_are_left_intact() {
    let dir = sample();
    let destination = Destination::inspect(dir.path(), "项目").unwrap();
    let stage = destination.begin().unwrap();
    checkout(&stage, "内容");
    let temporary = stage.root().to_owned();
    fs::write(temporary.join("他人文件"), "保留").unwrap();
    assert!(stage.publish().is_err());
    assert!(temporary.join("他人文件").is_file());
    assert!(temporary.join(CHECKOUT).join("说明.txt").is_file());
    let stage = destination.begin().unwrap();
    let path = stage.checkout().to_owned();
    fs::write(&path, "普通文件").unwrap();
    assert!(stage.publish().is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "普通文件");
}

/// 样本中仅建立指向隔离目录内的链接。Windows 用本地目录联接覆盖没有符号链接权限的环境。
fn link(root: &Path, name: &str, target: &str) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, root.join(name)).unwrap();
    #[cfg(windows)]
    {
        use std::{os::windows::process::CommandExt, process::Command};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        // 传给命令解释器的参数仅来自本文件中的固定相对名称，不含用户路径或命令片段。
        assert!(matches!(name, "alias" | "missing" | "checkout" | "nested"));
        assert!(matches!(
            target,
            "origin" | "absent" | "../origin" | "../../origin"
        ));
        let output = Command::new("cmd.exe")
            .current_dir(root)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/d", "/c", "mklink", "/J", name, &target.replace('/', "\\")])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    assert!(is_link(&fs::symlink_metadata(root.join(name)).unwrap()));
}

/// 父目录、祖先或目标被换成有效或失效的链接时，不探测后续子项，也不向链接目标落盘。
#[test]
fn links_in_the_parent_chain_and_dangling_target_entries_are_rejected() {
    let dir = sample();
    let root = dir.path();
    let origin = root.join("origin");
    fs::create_dir_all(origin.join("deep")).unwrap();
    let late = Destination::inspect(root, "alias")
        .unwrap()
        .begin()
        .unwrap();
    checkout(&late, "已检出");
    link(root, "alias", "origin");
    link(root, "missing", "absent");
    assert!(late.publish().is_err());
    assert!(Destination::inspect(root, "alias").is_err());
    assert!(Destination::inspect(root, "missing").is_err());
    assert!(Destination::inspect(&root.join("alias"), "项目").is_err());
    assert!(Destination::inspect(&root.join("alias/"), "项目").is_err());
    assert!(Destination::inspect(&root.join("alias/deep"), "项目").is_err());
    assert!(Destination::inspect(&root.join("missing"), "项目").is_err());
    assert!(is_link(
        &fs::symlink_metadata(root.join("missing")).unwrap()
    ));
    assert!(!root.join("absent").exists());
    assert_eq!(fs::read_dir(origin).unwrap().count(), 1);
}

/// 检出入口本身为链接时保留现场；检出内部正常携带的链接在取消时不得穿透到外部目录。
#[test]
fn linked_checkout_is_preserved_and_nested_link_never_deletes_its_target() {
    let dir = sample();
    let origin = dir.path().join("origin");
    fs::create_dir(&origin).unwrap();
    fs::write(origin.join("保留"), "来源").unwrap();
    let destination = Destination::inspect(dir.path(), "项目").unwrap();
    let stage = destination.begin().unwrap();
    let path = stage.checkout().to_owned();
    link(stage.root(), CHECKOUT, "../origin");
    assert!(stage.publish().is_err());
    assert!(is_link(&fs::symlink_metadata(path).unwrap()));
    let stage = destination.begin().unwrap();
    checkout(&stage, "部分检出");
    let temporary = stage.root().to_owned();
    link(stage.checkout(), "nested", "../../origin");
    drop(stage);
    assert!(!temporary.exists());
    assert!(!destination.target().exists());
    assert_eq!(fs::read_to_string(origin.join("保留")).unwrap(), "来源");
}

/// Windows 的保护句柄须覆盖整个传输期，释放后又能正常移动父目录。
#[cfg(windows)]
#[test]
fn windows_pins_staging_directory_parent_and_ancestors_until_drop() {
    let dir = sample();
    let ancestor = dir.path().join("上层");
    let parent = ancestor.join("父目录");
    fs::create_dir_all(&parent).unwrap();
    let stage = Destination::inspect(&parent, "项目")
        .unwrap()
        .begin()
        .unwrap();
    let moved = dir.path().join("改名");
    for path in [stage.root(), parent.as_path(), ancestor.as_path()] {
        assert!(fs::rename(path, &moved).is_err(), "{path:?}");
        assert!(!moved.exists());
    }
    drop(stage);
    fs::rename(&ancestor, &moved).unwrap();
}

/// Unix 允许移动已打开的目录，换入同名普通目录后发布和析构都不能碰新旧两份内容。
#[cfg(unix)]
#[test]
fn unix_replacement_of_stage_or_parent_preserves_both_trees() {
    for replace_parent in [false, true] {
        let dir = sample();
        let parent = dir.path().join("父目录");
        fs::create_dir(&parent).unwrap();
        let stage = Destination::inspect(&parent, "项目")
            .unwrap()
            .begin()
            .unwrap();
        checkout(&stage, "原文");
        let saved = dir.path().join("移走");
        let path = stage.checkout().to_owned();
        let displaced = if replace_parent {
            parent.as_path()
        } else {
            stage.root()
        };
        let old = saved.join(path.strip_prefix(displaced).unwrap());
        fs::rename(displaced, &saved).unwrap();
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("外部文件"), "保留").unwrap();
        assert!(stage.publish().is_err());
        assert_eq!(fs::read_to_string(old.join("说明.txt")).unwrap(), "原文");
        assert_eq!(fs::read_to_string(path.join("外部文件")).unwrap(), "保留");
        assert!(!parent.join("项目").exists());
    }
}
