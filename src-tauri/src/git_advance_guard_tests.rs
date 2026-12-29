//! 用离线、一次性的真实仓库验证快进预检。测试只创建本地提交，不配置远端，也不执行快进。

use super::*;
use crate::git::repository;
use tempfile::TempDir;

/// 在独立临时目录运行样本命令，禁用系统和用户配置、签名、网络及仓库外钩子。
fn git(root: &Path, args: &[&str]) -> String {
    let output = git_command(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Advance Test",
            "-c",
            "user.email=advance@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/disabled-hooks",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "样本命令失败 {args:?}：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// 只在样本目录下准备磁盘内容，自动创建目标文件需要的各级目录。
fn write(root: &Path, path: &str, content: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

/// 主分支和其后继提交固定在同一个临时仓库，便于在不移动 HEAD 的情况下逐次改变本地状态。
struct Fixture {
    /// 独占的临时仓库根目录，样本销毁时连同管理目录一并清理。
    dir: TempDir,
    /// 主分支的完整提交标识，所有预检都从这里开始。
    head: String,
    /// 仅由本地样本命令创建的后继提交标识，不依赖远端或动态分支名。
    target: String,
}

impl Fixture {
    /// 在固定的初始文件上应用调用方指定的目标变更，随后回到原分支模拟快进前的状态。
    fn new(prepare: impl FnOnce(&Path)) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("快进 测试")
            .tempdir()
            .unwrap();
        let root = dir.path();
        git(root, &["init", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        for path in ["tracked", "other", "项目 CodeNest/文档"] {
            write(root, path, "原内容\n");
        }
        git(root, &["add", "--", "."]);
        git(root, &["commit", "-m", "初始提交"]);
        let head = git(root, &["rev-parse", "HEAD"]);
        git(root, &["switch", "-c", "next"]);
        prepare(root);
        git(root, &["add", "-A", "--", "."]);
        git(root, &["commit", "-m", "本地目标提交"]);
        let target = git(root, &["rev-parse", "HEAD"]);
        git(root, &["switch", "main"]);
        Self { dir, head, target }
    }

    /// 直接向临时仓库的索引写入对象路径，构造 Windows 磁盘上无法同时检出的大小写变体。
    /// 只检出原有文件，不检出后继提交。预检前恢复起点的索引，并核实对象树确实包含所有输入路径。
    #[cfg(windows)]
    fn with_target_paths(existing: &[&str], additions: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-b", "main"]);
        for path in existing {
            write(root, path, "已有文件");
        }
        git(root, &["add", "--", "."]);
        git(root, &["commit", "--allow-empty", "-m", "初始工作树"]);
        let head = git(root, &["rev-parse", "HEAD"]);
        let blob = git(root, &["hash-object", "-w", "--stdin"]);
        for path in additions {
            git(
                root,
                &[
                    "-c",
                    "core.ignoreCase=false",
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{blob},{path}"),
                ],
            );
        }
        let tree = git(root, &["write-tree"]);
        let target = git(root, &["commit-tree", &tree, "-p", &head, "-m", "目标路径"]);
        git(root, &["read-tree", &head]);
        let names = git(root, &["ls-tree", "-r", "--name-only", "-z", &target]);
        assert_eq!(
            names.split_terminator('\0').collect::<BTreeSet<_>>(),
            existing.iter().chain(additions).copied().collect()
        );
        assert!(repository(root).unwrap().changes.is_empty());
        Self { dir, head, target }
    }

    /// 对比成功或拒绝前后的真实索引、分支和 HEAD，确保预检不会写入或擅自清除现有索引锁。
    fn check(&self, project: &Path) -> Result<(), String> {
        let root = self.dir.path();
        let snapshot = repository(project).unwrap();
        let read_state = || {
            [
                ".git/index",
                ".git/index.lock",
                ".git/HEAD",
                ".git/refs/heads/main",
                ".git/ORIG_HEAD",
            ]
            .map(|path| fs::read(root.join(path)).ok())
        };
        let before = read_state();
        let result = check(project, root, &snapshot, &self.head, &self.target);
        assert_eq!(read_state(), before);
        result
    }
}

/// 快进只更新另一条路径时，允许保留未暂存修改、删除、未跟踪和忽略文件，包含同级目录下的内容。
#[test]
fn permits_unrelated_local_changes_and_keeps_a_surviving_project() {
    let fixture = Fixture::new(|root| {
        write(root, "tracked", "目标修改\n");
        write(root, "项目 CodeNest/新文件", "新增内容\n");
    });
    let root = fixture.dir.path();
    write(root, ".git/info/exclude", "/项目 CodeNest/忽略\n");
    write(root, "项目 CodeNest/文档", "编辑中的内容\n");
    write(root, "项目 CodeNest/忽略", "保留\n");
    write(root, "项目 CodeNest/新增", "未跟踪\n");
    fs::remove_file(root.join("other")).unwrap();
    fixture.check(&root.join("项目 CodeNest")).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("tracked")).unwrap(),
        "原内容\n"
    );
    assert!(!root.join("other").exists());
    assert!(!root.join("项目 CodeNest/新文件").exists());
    assert_eq!(
        fs::read_to_string(root.join("项目 CodeNest/文档")).unwrap(),
        "编辑中的内容\n"
    );
}

/// 目标无论修改还是删除文件，都不能吞掉未保存的编辑。已有暂存内容时即使路径无关也先阻止快进。
#[test]
fn rejects_dirty_deleted_and_staged_files_without_restoring_them() {
    let fixture = Fixture::new(|root| {
        write(root, "tracked", "目标修改\n");
        fs::remove_file(root.join("other")).unwrap();
    });
    let root = fixture.dir.path();
    for path in ["tracked", "other"] {
        write(root, path, "未保存\n");
        let reason = fixture.check(root).unwrap_err();
        assert!(reason.contains("覆盖") && reason.contains(path), "{reason}");
        assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "未保存\n");
        write(root, path, "原内容\n");
    }
    fs::remove_file(root.join("tracked")).unwrap();
    let reason = fixture.check(root).unwrap_err();
    assert!(
        reason.contains("删除") && reason.contains("tracked"),
        "{reason}"
    );
    assert!(!root.join("tracked").exists());
    write(root, "tracked", "原内容\n");
    write(root, "无关文件", "仅暂存\n");
    git(root, &["add", "--", "无关文件"]);
    assert!(fixture.check(root).unwrap_err().contains("暂存区"));
}

/// 重命名的两端都要检查，即使忽略规则隐藏了整层目录，或快照生成后才新建了同名文件。
#[test]
fn rejects_renames_over_untracked_or_ignored_files_and_dirty_sources() {
    let fixture = Fixture::new(|root| {
        fs::create_dir(root.join("缓存")).unwrap();
        fs::rename(root.join("tracked"), root.join("缓存/本地 数据")).unwrap();
    });
    let root = fixture.dir.path();
    let snapshot = repository(root).unwrap();
    let path = "缓存/本地 数据";
    write(root, path, "本地记录\n");
    let reason = fixture.check(root).unwrap_err();
    assert!(
        reason.contains("未跟踪") && reason.contains(path),
        "{reason}"
    );
    write(root, ".git/info/exclude", "/缓存/\n");
    assert!(repository(root).unwrap().changes.is_empty());
    let reason = fixture.check(root).unwrap_err();
    assert!(reason.contains("忽略") && reason.contains(path), "{reason}");
    assert!(check(root, root, &snapshot, &fixture.head, &fixture.target).is_err());
    assert_eq!(fs::read_to_string(root.join(path)).unwrap(), "本地记录\n");
    fs::remove_file(root.join(path)).unwrap();
    write(root, "tracked", "仍在修改源文件\n");
    assert!(fixture.check(root).unwrap_err().contains("tracked"));
}

/// 上级为被忽略的普通文件、同名目录中只有被忽略的内容时，单靠状态或比较文件全名都无法发现冲突。
#[test]
fn rejects_ignored_ancestor_files_and_directories_with_hidden_contents() {
    let fixture = Fixture::new(|root| {
        write(root, "父级/中间/文件", "目标\n");
        write(root, "目标文件", "目标\n");
    });
    let root = fixture.dir.path();
    write(root, ".git/info/exclude", "/父级/\n/目标文件/\n");
    write(root, "父级/中间", "本地文件\n");
    assert!(repository(root).unwrap().changes.is_empty());
    let reason = fixture.check(root).unwrap_err();
    assert!(
        reason.contains("上级") && reason.contains("中间"),
        "{reason}"
    );
    assert_eq!(
        fs::read_to_string(root.join("父级/中间")).unwrap(),
        "本地文件\n"
    );
    fs::remove_file(root.join("父级/中间")).unwrap();
    write(root, "目标文件/隐藏/本地", "不应被清除\n");
    assert!(repository(root).unwrap().changes.is_empty());
    let reason = fixture.check(root).unwrap_err();
    assert!(
        reason.contains("目录") && reason.contains("目标文件"),
        "{reason}"
    );
    assert_eq!(
        fs::read_to_string(root.join("目标文件/隐藏/本地")).unwrap(),
        "不应被清除\n"
    );
}

/// 路径层级发生互换时，即便旧路径完全受跟踪，也保留原目录及其可能包含的本地文件。
#[test]
fn rejects_tracked_file_directory_exchanges_in_both_directions() {
    let file_to_dir = Fixture::new(|root| {
        fs::remove_file(root.join("tracked")).unwrap();
        write(root, "tracked/子文件", "目标内容\n");
    });
    let root = file_to_dir.dir.path();
    assert!(file_to_dir.check(root).unwrap_err().contains("tracked"));
    assert!(root.join("tracked").is_file());

    let dir_to_file = Fixture::new(|root| {
        fs::remove_file(root.join("项目 CodeNest/文档")).unwrap();
        fs::remove_dir(root.join("项目 CodeNest")).unwrap();
        write(root, "项目 CodeNest", "目标内容\n");
    });
    let root = dir_to_file.dir.path();
    assert!(dir_to_file
        .check(root)
        .unwrap_err()
        .contains("项目 CodeNest"));
    assert!(root.join("项目 CodeNest/文档").is_file());
}

/// 从子项目发起快进时，删除最后一个已跟踪文件会导致当前项目入口消失；根目录和无关本地目录仍可操作。
#[test]
fn protects_the_selected_project_but_allows_unrelated_directories() {
    let fixture = Fixture::new(|root| {
        fs::remove_file(root.join("项目 CodeNest/文档")).unwrap();
    });
    let root = fixture.dir.path();
    let reason = fixture.check(&root.join("项目 CodeNest")).unwrap_err();
    assert!(
        reason.contains("仓库根目录") && reason.contains("项目 CodeNest"),
        "{reason}"
    );
    // Windows 上从不同大小写的已保存路径打开同一目录时，不能绕过项目入口保护。
    #[cfg(windows)]
    if root.join("项目 codenest").is_dir() {
        let reason = fixture.check(&root.join("项目 codenest")).unwrap_err();
        assert!(reason.contains("仓库根目录"), "{reason}");
    }
    let local = root.join("纯本地目录");
    fs::create_dir(&local).unwrap();
    fixture.check(&local).unwrap();
    fixture.check(root).unwrap();
    assert!(root.join("项目 CodeNest/文档").is_file());
}

/// 跳过状态检测的索引标记不能掩盖同路径编辑，其他路径的标记则不应妨碍快进。
#[test]
fn refuses_to_overwrite_changes_hidden_by_index_flags() {
    let fixture = Fixture::new(|root| write(root, "tracked", "目标修改\n"));
    let root = fixture.dir.path();
    git(root, &["update-index", "--assume-unchanged", "other"]);
    write(root, "other", "本地无关编辑\n");
    fixture.check(root).unwrap();
    for flag in ["assume-unchanged", "skip-worktree"] {
        git(root, &["update-index", &format!("--{flag}"), "tracked"]);
        write(root, "tracked", "状态不可见的改动\n");
        assert!(repository(root).unwrap().changes.is_empty());
        let reason = fixture.check(root).unwrap_err();
        assert!(
            reason.contains("tracked") && reason.contains("索引"),
            "{reason}"
        );
        assert_eq!(
            fs::read_to_string(root.join("tracked")).unwrap(),
            "状态不可见的改动\n"
        );
        git(root, &["update-index", &format!("--no-{flag}"), "tracked"]);
        write(root, "tracked", "原内容\n");
    }
}

/// 关联工作树使用独立管理目录。预检后才出现的合并、变基、拣选和锁文件也必须原样保留并阻止执行。
#[test]
fn rechecks_active_operations_in_the_linked_worktrees_own_git_directory() {
    let fixture = Fixture::new(|root| write(root, "tracked", "目标修改\n"));
    let root = fixture.dir.path();
    let linked = tempfile::tempdir().unwrap();
    let project = linked.path();
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "linked",
            project.to_str().unwrap(),
            "main",
        ],
    );
    let snapshot = repository(project).unwrap();
    let git_dir = git_directory(project, "--absolute-git-dir").unwrap();
    let preflight = || check(project, project, &snapshot, &fixture.head, &fixture.target);
    preflight().unwrap();
    for (name, expected) in [
        ("MERGE_HEAD", "合并"),
        ("CHERRY_PICK_HEAD", "拣选"),
        ("REVERT_HEAD", "还原"),
        ("REBASE_HEAD", "变基"),
        ("BISECT_START", "二分"),
        ("index.lock", "锁定"),
        ("HEAD.lock", "更新 HEAD"),
        ("ORIG_HEAD.lock", "ORIG_HEAD"),
    ] {
        let marker = git_dir.join(name);
        fs::write(&marker, &fixture.head).unwrap();
        let reason = preflight().unwrap_err();
        assert!(reason.contains(expected), "{name}：{reason}");
        assert_eq!(fs::read_to_string(&marker).unwrap(), fixture.head);
        fs::remove_file(marker).unwrap();
    }
    for name in ["rebase-merge", "rebase-apply", "sequencer"] {
        let marker = git_dir.join(name);
        fs::create_dir(&marker).unwrap();
        assert!(preflight().unwrap_err().contains("正在进行"));
        fs::remove_dir(marker).unwrap();
    }
    // 关联工作树的当前分支引用仍属于公共管理目录，其他分支的锁不应妨碍本次快进。
    let other = root.join(".git/refs/heads/main.lock");
    fs::write(&other, "另一分支占用").unwrap();
    preflight().unwrap();
    let marker = root.join(".git/refs/heads/linked.lock");
    fs::write(&marker, "当前分支占用").unwrap();
    assert!(preflight().unwrap_err().contains("当前分支"));
    assert_eq!(fs::read_to_string(&marker).unwrap(), "当前分支占用");
    fs::remove_file(marker).unwrap();
    fs::remove_file(other).unwrap();
    preflight().unwrap();
}

/// 真实 reftable 仓库用表清单锁保护分支，不能把 refs/heads 占位文件当成目录。
/// 不识别 init.defaultRefFormat 的旧版 Git 仍使用普通引用，此时复核含层级的分支锁。
#[test]
fn respects_the_repository_reference_storage_lock() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(
        root,
        &[
            "-c",
            "init.defaultRefFormat=reftable",
            "init",
            "-b",
            "feature/local",
        ],
    );
    git(root, &["commit", "--allow-empty", "-m", "初始提交"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let snapshot = repository(root).unwrap();
    let preflight = || check(root, root, &snapshot, &head, &head);
    preflight().unwrap();
    let lock = if root.join(".git/reftable/tables.list").is_file() {
        root.join(".git/reftable/tables.list.lock")
    } else {
        root.join(".git/refs/heads/feature/local.lock")
    };
    fs::write(&lock, "外部写入占用").unwrap();
    let reason = preflight().unwrap_err();
    assert!(reason.contains("当前分支"), "{reason}");
    assert_eq!(fs::read_to_string(&lock).unwrap(), "外部写入占用");
}

/// 即使分支在清单中只出现一次，持有者也可能已变为另一棵工作树。旧快照必须失效，新持有者仍可预检。
#[test]
fn rejects_an_exclusive_branch_owner_at_another_worktree_path() {
    let fixture = Fixture::new(|root| write(root, "tracked", "目标内容\n"));
    let root = fixture.dir.path();
    let snapshot = repository(root).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let linked = outside.path().join("关联 工作树");
    git(root, &["switch", "--detach", "HEAD"]);
    git(root, &["worktree", "add", linked.to_str().unwrap(), "main"]);
    let reason = check(root, root, &snapshot, &fixture.head, &fixture.target).unwrap_err();
    assert!(reason.contains("关联工作树"), "{reason}");
    let current = repository(&linked).unwrap();
    check(&linked, &linked, &current, &fixture.head, &fixture.target).unwrap();
    // 相同根目录可以有不同的字面写法，关联工作树的路径应按磁盘上的实际目录核对。
    let alias = linked.join("项目 CodeNest").join("..");
    check(&alias, &alias, &current, &fixture.head, &fixture.target).unwrap();
    assert_eq!(git(root, &["rev-parse", "HEAD"]), fixture.head);
    assert_eq!(git(&linked, &["rev-parse", "HEAD"]), fixture.head);
}

/// 外部工具强制重复检出后，Windows 上仅改变符号引用的大小写仍可能读写同一个松散引用文件。
#[cfg(windows)]
#[test]
fn rejects_forced_checkouts_of_the_same_branch_with_different_case() {
    let fixture = Fixture::new(|root| write(root, "tracked", "目标内容\n"));
    let root = fixture.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let linked = outside.path().join("强制检出");
    git(
        root,
        &[
            "worktree",
            "add",
            "--force",
            linked.to_str().unwrap(),
            "main",
        ],
    );
    assert!(fixture.check(root).unwrap_err().contains("关联工作树"));
    git(&linked, &["symbolic-ref", "HEAD", "refs/heads/MAIN"]);
    assert_eq!(git(&linked, &["symbolic-ref", "HEAD"]), "refs/heads/MAIN");
    // 在默认不区分大小写的卷上，两个符号引用确实能解析到同一个本地分支提交。
    if root.join(".git/refs/heads/MAIN").is_file() {
        assert_eq!(git(&linked, &["rev-parse", "HEAD"]), fixture.head);
    }
    let reason = fixture.check(root).unwrap_err();
    assert!(reason.contains("关联工作树"), "{reason}");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), fixture.head);
    assert_eq!(
        fs::read_to_string(linked.join("tracked")).unwrap(),
        "原内容\n"
    );
}

/// 新增路径之前都不存在于磁盘。完整文件名、父目录和多级路径的大小写冲突都必须在写入前发现。
#[cfg(windows)]
#[test]
fn rejects_case_collisions_between_incoming_files_and_directory_prefixes() {
    for (first, second) in [
        ("Assets/logo.svg", "assets/logo.svg"),
        ("Foo", "foo/bar"),
        ("foo", "Foo/bar"),
        ("项目/A/图标", "项目/a/图标/内容"),
    ] {
        let fixture = Fixture::with_target_paths(&[], &[first, second]);
        let root = fixture.dir.path();
        let reason = fixture.check(root).unwrap_err();
        assert!(
            reason.contains(first) && reason.contains(second),
            "{reason}"
        );
        assert!(!root.join(first).exists() && !root.join(second).exists());
    }
}

/// 已在本地删除、上游仍保留的文件既不在磁盘上也不在两次提交的差异中，新增路径不能借大小写变体占用它。
#[cfg(windows)]
#[test]
fn protects_locally_deleted_files_still_present_in_the_target_tree() {
    for (existing, added) in [("Assets/logo.svg", "assets/logo.svg"), ("Foo", "foo/bar")] {
        let fixture = Fixture::with_target_paths(&[existing], &[added]);
        let root = fixture.dir.path();
        fs::remove_file(root.join(existing)).unwrap();
        let reason = fixture.check(root).unwrap_err();
        assert!(
            reason.contains(existing) && reason.contains(added),
            "{reason}"
        );
        assert!(!root.join(existing).exists());
    }
}

/// 已从磁盘移除的隐藏索引条目不会进入 Git 状态清单，但只要目标树仍保留它，就不能写入同名别名或子项。
#[cfg(windows)]
#[test]
fn protects_hidden_index_paths_against_incoming_aliases() {
    for (skip, existing, added) in [
        ("--skip-worktree", "Assets/logo.svg", "assets/logo.svg"),
        ("--assume-unchanged", "Foo", "foo/bar"),
    ] {
        let fixture = Fixture::with_target_paths(&[existing], &[added]);
        let root = fixture.dir.path();
        git(root, &["update-index", skip, "--", existing]);
        fs::remove_file(root.join(existing)).unwrap();
        assert!(repository(root).unwrap().changes.is_empty());
        let reason = fixture.check(root).unwrap_err();
        assert!(
            reason.contains(existing) && reason.contains(added),
            "{reason}"
        );
        assert!(!root.join(added).exists());
    }
    let unrelated = Fixture::with_target_paths(&["隐藏"], &["正常新增"]);
    let root = unrelated.dir.path();
    git(root, &["update-index", "--skip-worktree", "--", "隐藏"]);
    fs::remove_file(root.join("隐藏")).unwrap();
    unrelated.check(root).unwrap();
}

/// 保留完整的路径分量边界，文件名的共同前缀、同一目录下的不同文件都可以正常快进。
#[cfg(windows)]
#[test]
fn allows_distinct_target_files_with_shared_names_or_directories() {
    let fixture = Fixture::with_target_paths(&[], &["Foo", "foo-new/bar", "Assets/a", "Assets/b"]);
    fixture.check(fixture.dir.path()).unwrap();
}
