//! 初始化回归只操作新建的一次性目录。真实 Git 样本不写入用户身份、全局配置或其他项目。

use super::*;
use std::io::Write;

/// 每个样本独占系统临时目录中的一个中文路径，覆盖空格、中文分支和并发运行。
struct Fixture(PathBuf);

impl Fixture {
    /// 必须独占创建唯一目录，确保即便名称碰撞也不会复用已有项目。
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("codenest-初始化 {}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// 隔离系统和全局配置，所有命令都在当前临时样本下执行。
    fn git(&self, args: &[&str]) -> String {
        let result = git_command(&self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "样本命令 {args:?} 失败：{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    }
}

impl Drop for Fixture {
    /// 只清理本测试创建的临时树，拒绝跟随被替换的样本根。
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::temp_dir().as_path())
            && self
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("codenest-初始化 ")
            && fs::symlink_metadata(&self.0).is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// 取得真正可用的预览，测试失败时直接显示分类和诊断。
fn plain(path: &Path) -> InitPreview {
    let view = inspect(path).unwrap();
    assert_eq!(view.kind, "plain", "{view:?}");
    assert!(!view.token.is_empty());
    view
}

/// 走桌面命令共用的完整路径。无效模板不得留下 .git，合法模板只初始化，
/// 后续由用户选择暂存、配置本仓库身份、提交，并从唯一的根提交新建分支。
#[test]
fn initialize_stage_set_identity_commit_and_branch() {
    use crate::git::{identity, repository, write, GitLayer};

    let fixture = Fixture::new();
    let project = &fixture.0;
    fs::write(project.join("说明.md"), "本地项目\n").unwrap();
    fs::write(project.join(".env"), "IGNORE=1\n").unwrap();
    let token = plain(project).token;
    assert!(initialize_project(project, &token, "main", Some("unknown")).is_err());
    assert!(!project.join(".git").exists());
    assert_eq!(
        initialize_project(project, &token, "起始", Some("node")).unwrap(),
        None
    );
    assert!(initialize_project(project, &token, "再次", None).is_err());
    // 只配置一次性样本，隔离用户的提交签名和钩子。
    fixture.git(&["config", "--local", "commit.gpgSign", "false"]);
    fixture.git(&["config", "--local", "core.hooksPath", ".git/no-hooks"]);
    let repo = repository(project).unwrap();
    assert_eq!(repo.head_state, "unborn");
    assert_eq!(repo.branch, "起始");
    assert_eq!(repo.changes.len(), 2);
    assert!(repo.changes.iter().all(|c| c.layer == GitLayer::Untracked));
    assert!(repo.changes.iter().any(|c| c.path == ".gitignore"));
    let change = repo.changes.iter().find(|c| c.path == "说明.md").unwrap();
    write::set_staged(project, change, &repo.write_token).unwrap();
    let staged = repository(project).unwrap();
    let original = identity::read(project).unwrap();
    identity::save(
        project,
        &original.token,
        "本地作者",
        "local@example.invalid",
    )
    .unwrap();
    assert_eq!(repository(project).unwrap().write_token, staged.write_token);
    assert_eq!(
        write::commit(
            project,
            &staged.write_token,
            "首次提交",
            &identity::read(project).unwrap().token
        )
        .unwrap(),
        None
    );
    assert_eq!(fixture.git(&["rev-list", "--all", "--count"]).trim(), "1");
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%an <%ae>"]).trim(),
        "本地作者 <local@example.invalid>"
    );
    let committed = repository(project).unwrap();
    assert_eq!(committed.changes.len(), 1);
    assert_eq!(committed.changes[0].path, ".gitignore");
    branches::switch(project, &committed.write_token, "功能/入口", true, None).unwrap();
    let switched = repository(project).unwrap();
    assert_eq!(switched.branch, "功能/入口");
    assert_eq!(switched.head_oid, committed.head_oid);
}

/// 拒绝路径不允许尝试写入可选模板。
fn forbidden(_: &Path) -> Result<(), String> {
    panic!("不应调用忽略文件回调")
}

/// 失效目录链接不能通过 exists 检查。Windows 无创建符号链接特权时使用同样不能
/// 跟随的 NTFS 目录联接，参数都是测试固定的目录名，目标也位于临时样本内。
#[cfg(any(windows, unix))]
fn broken_link(root: &Path, name: &str) {
    let link = root.join(name);
    let missing = root.join("missing");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&missing, &link).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_dir(&missing, &link) {
        use std::os::windows::process::CommandExt;

        /// ERROR_PRIVILEGE_NOT_HELD 表示 Windows 当前不允许创建符号链接。
        const NO_SYMLINK_PRIVILEGE: i32 = 1314;
        /// CREATE_NO_WINDOW 避免在桌面测试中弹出 cmd 窗口。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        assert_eq!(error.raw_os_error(), Some(NO_SYMLINK_PRIVILEGE), "{error}");
        assert!(matches!(name, ".gitignore" | ".git" | "alias"));
        let output = Command::new("cmd.exe")
            .current_dir(root)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/d", "/c", "mklink", "/J", name, "missing"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    assert!(!link.exists());
    assert!(is_link(&fs::symlink_metadata(link).unwrap()));
}

/// 只给本次探测指定不存在的程序，不改变当前进程的 PATH，不影响并行的真实 Git 测试。
#[test]
fn missing_git_is_distinct_from_a_plain_or_inaccessible_directory() {
    let fixture = Fixture::new();
    let mut missing = Command::new(fixture.0.join("missing-git.exe"));
    missing.current_dir(&fixture.0);
    let (kind, message) = probe(missing).unwrap().unwrap();
    assert_eq!(kind, "missingGit");
    assert!(message.contains("未找到 Git"));
    assert!(probe(git_command(&fixture.0)).unwrap().is_none());
}

/// 无目标的 .gitignore 仍然占位。失效 .git 或项目入口也不能被穿透、改写或移除。
#[cfg(any(windows, unix))]
#[test]
fn dangling_links_are_preserved_without_creating_their_targets() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    broken_link(root, ".gitignore");
    let view = plain(root);
    assert!(view.has_ignore);
    assert_eq!(initialize(root, &view.token, "main", forbidden), Ok(None));
    assert!(is_link(
        &fs::symlink_metadata(root.join(".gitignore")).unwrap()
    ));
    assert!(!root.join("missing").exists());

    let blocked = Fixture::new();
    let root = &blocked.0;
    let view = plain(root);
    broken_link(root, ".git");
    broken_link(root, "alias");
    for path in [root.clone(), root.join("alias")] {
        assert_ne!(inspect(&path).unwrap().kind, "plain");
        assert!(initialize(&path, &view.token, "main", forbidden).is_err());
    }
    assert!(is_link(&fs::symlink_metadata(root.join(".git")).unwrap()));
    assert!(!root.join("missing").exists());
}

/// 确定性模拟预检完成后、独占创建前的竞争：外部空目录、指针文件和完整仓库都必须胜出。
#[test]
fn exclusive_creation_refuses_even_the_last_moment_git_directory_race() {
    for state in ["empty", "pointer", "repository"] {
        let fixture = Fixture::new();
        let project = &fixture.0;
        let root = directory(project).unwrap();
        let admin = root.join(".git");
        let view = plain(project);
        match state {
            "empty" => fs::create_dir(&admin).unwrap(),
            "pointer" => fs::write(&admin, b"gitdir: elsewhere\n").unwrap(),
            _ => {
                fixture.git(&["init", "--template=", "-b", "external"]);
            }
        }
        let before = fs::read(admin.join("config")).ok();
        let reason =
            create_repository(project, &root, "new", view.has_ignore, forbidden).unwrap_err();
        assert!(reason.contains("独占新建"), "{reason}");
        assert_eq!(fs::read(admin.join("config")).ok(), before);
        match state {
            "empty" => assert_eq!(fs::read_dir(admin).unwrap().count(), 0),
            "pointer" => assert_eq!(fs::read(admin).unwrap(), b"gitdir: elsewhere\n"),
            _ => assert_eq!(
                fixture.git(&["symbolic-ref", "HEAD"]),
                "refs/heads/external\n"
            ),
        }
    }
}

/// 复核真实工作树时，分支、根目录或索引有任一项不符都不能继续生成忽略文件。
#[test]
fn verification_rejects_a_different_branch_worktree_or_staged_change() {
    let fixture = Fixture::new();
    let project = &fixture.0;
    let root = directory(project).unwrap();
    fixture.git(&["init", "--template=", "-b", "first"]);
    verify(project, &root, "first").unwrap();
    assert!(verify(project, &root, "other").is_err());
    let nested = project.join("nested");
    fs::create_dir(&nested).unwrap();
    assert!(verify(&nested, &directory(&nested).unwrap(), "first").is_err());
    let lock = project.join(".git/index.lock");
    fs::write(&lock, b"external lock").unwrap();
    assert!(verify(project, &root, "first").is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"external lock");
    fs::rename(&lock, project.join("saved-lock")).unwrap();
    fs::write(project.join("file"), b"staged").unwrap();
    fixture.git(&["add", "--", "file"]);
    let index = fs::read(project.join(".git/index")).unwrap();
    assert!(verify(project, &root, "first").is_err());
    assert_eq!(fs::read(project.join(".git/index")).unwrap(), index);
    assert!(!project.join(".gitignore").exists());
}

/// 模拟最后一次预检后才出现的忽略文件，已初始化的仓库应保留，模板不能获得写入机会。
#[test]
fn ignore_created_after_the_final_check_is_not_overwritten() {
    let fixture = Fixture::new();
    let project = &fixture.0;
    let root = directory(project).unwrap();
    let view = plain(project);
    let ignore = root.join(".gitignore");
    fs::write(&ignore, b"user rules\n").unwrap();
    let warning = create_repository(project, &root, "main", view.has_ignore, forbidden)
        .unwrap()
        .unwrap();
    assert!(warning.contains("已初始化") && warning.contains("未创建忽略文件"));
    assert_eq!(fs::read(ignore).unwrap(), b"user rules\n");
    assert_eq!(inspect(project).unwrap().kind, "repository");
    assert!(!root.join(".git/index").exists());
}

/// 结构化预览必须只读，首次初始化可自定义分支，回调只能观察到已核实的空仓库。
#[test]
fn preview_and_initialize_only_create_an_unborn_branch_and_optional_ignore() {
    let fixture = Fixture::new();
    let project = &fixture.0;
    let original = project.join("保留 文件.txt");
    fs::write(&original, b"local content\n").unwrap();
    let view = plain(project);
    let mut cmd = git_command(project);
    cmd.args(["var", "GIT_DEFAULT_BRANCH"]);
    let actual = String::from_utf8(bounded(cmd, ERROR_LIMIT, "初始分支").unwrap()).unwrap();
    assert_eq!(
        serde_json::to_value(&view).unwrap(),
        serde_json::json!({
            "kind": "plain", "path": project, "defaultBranch": actual.trim_end(),
            "hasIgnore": false, "token": view.token, "message": ""
        })
    );
    assert_eq!(plain(project).token, view.token);
    assert!(!occupied(&project.join(".git")).unwrap());
    assert!(!occupied(&project.join(".gitignore")).unwrap());

    let branch = "功能/新项目";
    let result = initialize(project, &view.token, branch, |root| {
        assert_eq!(root, project);
        assert_eq!(inspect(root)?.kind, "repository");
        assert_eq!(
            fixture.git(&["symbolic-ref", "HEAD"]),
            "refs/heads/功能/新项目\n"
        );
        assert!(WriteGuard::worktree(&root.join(".git")).is_err());
        fs::File::create_new(root.join(".gitignore"))
            .and_then(|mut file| file.write_all(b"target/\n"))
            .map_err(|e| e.to_string())
    });
    assert_eq!(result, Ok(None));
    assert!(WriteGuard::worktree(&project.join(".git")).is_ok());
    assert_eq!(fs::read(&original).unwrap(), b"local content\n");
    assert_eq!(fs::read(project.join(".gitignore")).unwrap(), b"target/\n");
    assert!(!project.join(".git/index").exists());
    assert!(fixture.git(&["ls-files", "-z"]).is_empty());
    assert!(fixture.git(&["for-each-ref"]).is_empty());
    let snapshot = super::super::repository(project).unwrap();
    assert_eq!(snapshot.head_state, "unborn");
    assert_eq!(snapshot.branch, branch);
    assert_eq!(snapshot.changes.len(), 2);
    assert!(snapshot.changes.iter().all(|item| item.status == '?'));
}

/// 普通忽略文件或同名目录都必须保留。即使回调本身会写入，也不允许调用。
#[test]
fn existing_ignore_entries_are_preserved_when_using_the_default_branch() {
    for is_directory in [false, true] {
        let fixture = Fixture::new();
        let ignore = fixture.0.join(".gitignore");
        let original = if is_directory {
            fs::create_dir(&ignore).unwrap();
            ignore.join("existing")
        } else {
            ignore
        };
        fs::write(&original, b"\xFF\x00keep\r\n").unwrap();
        let view = plain(&fixture.0);
        assert!(view.has_ignore);
        assert_eq!(
            initialize(&fixture.0, &view.token, &view.default_branch, forbidden),
            Ok(None)
        );
        assert_eq!(fs::read(original).unwrap(), b"\xFF\x00keep\r\n");
        assert_eq!(
            fixture.git(&["symbolic-ref", "HEAD"]).trim_end(),
            format!("refs/heads/{}", view.default_branch)
        );
    }
}

/// 模板失败只报告一次部分成功，禁止用原令牌重新初始化已创建的仓库。
#[test]
fn callback_failure_keeps_verified_repository_and_consumes_the_preview() {
    let fixture = Fixture::new();
    let project = &fixture.0;
    let view = plain(project);
    let warning = initialize(
        project,
        &view.token,
        "trunk",
        |_| Err("模板写入失败".into()),
    )
    .unwrap()
    .unwrap();
    assert!(
        warning.contains("已初始化")
            && warning.contains("未创建")
            && warning.contains("模板写入失败")
    );
    let current = inspect(project).unwrap();
    assert_eq!(current.kind, "repository");
    assert!(current.token.is_empty());
    assert!(initialize(project, &view.token, "other", forbidden).is_err());
    assert_eq!(fixture.git(&["symbolic-ref", "HEAD"]), "refs/heads/trunk\n");
    assert!(!project.join(".gitignore").exists());
    assert!(!project.join(".git/index").exists());
}

/// 分支名按现有本地分支规则校验，拒绝后保留普通目录，且能再次使用仍有效的确认。
#[test]
fn invalid_names_tokens_and_late_ignore_creation_leave_project_untouched() {
    let fixture = Fixture::new();
    let project = &fixture.0;
    let other = Fixture::new();
    let view = plain(project);
    for name in [
        "",
        " ",
        "HEAD",
        "-b",
        "@{-1}",
        "refs/heads/trunk",
        "bad..ref",
        "a.lock",
        "a\0b",
    ] {
        assert!(
            initialize(project, &view.token, name, forbidden).is_err(),
            "{name:?}"
        );
        assert!(!occupied(&project.join(".git")).unwrap());
    }
    for token in ["", "stale", &plain(&other.0).token] {
        assert!(initialize(project, token, "main", forbidden).is_err());
    }
    assert_eq!(plain(project).token, view.token);
    fs::write(project.join(".gitignore"), "external\n").unwrap();
    assert!(initialize(project, &view.token, "main", forbidden).is_err());
    assert_eq!(fs::read(project.join(".gitignore")).unwrap(), b"external\n");
    assert!(!occupied(&project.join(".git")).unwrap());
    assert!(!occupied(&other.0.join(".git")).unwrap());
}

/// 外部 Git 先在本目录或祖先初始化并暂存文件后，过期操作不能改写其配置、索引或引用。
#[test]
fn externally_created_worktree_and_its_children_are_never_initialized_again() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let child = root.join("子 项目");
    fs::create_dir(&child).unwrap();
    let root_view = plain(root);
    let child_view = plain(&child);
    fixture.git(&["init", "--template=", "-b", "external"]);
    fs::write(root.join("file"), b"original\n").unwrap();
    fixture.git(&["add", "--", "file"]);
    fs::write(root.join("file"), b"working copy\n").unwrap();
    let files = [".git/config", ".git/HEAD", ".git/index", "file"];
    let before = files.map(|name| fs::read(root.join(name)).unwrap());
    for (project, view) in [(root, root_view), (&child, child_view)] {
        let current = inspect(project).unwrap();
        assert_eq!(current.kind, "repository");
        assert!(current.token.is_empty());
        assert!(initialize(project, &view.token, "new", forbidden).is_err());
    }
    for dir in [".git", ".git/objects", ".git/refs"] {
        let target = root.join(dir);
        assert_eq!(inspect(&target).unwrap().kind, "blocked");
        assert!(initialize(&target, "x", "new", forbidden).is_err());
        assert!(!target.join(".git").exists());
    }
    assert!(!child.join(".git").exists());
    assert_eq!(files.map(|name| fs::read(root.join(name)).unwrap()), before);
}

/// Git 即使跳过损坏的 .git 继续向上查找，也不能把其本身或子目录判为普通项目。
#[test]
fn invalid_git_files_and_directories_block_the_entire_subtree() {
    for is_directory in [false, true] {
        let fixture = Fixture::new();
        let root = &fixture.0;
        let child = root.join("child");
        fs::create_dir(&child).unwrap();
        let view = plain(root);
        let nested = plain(&child);
        let admin = root.join(".git");
        let sentinel = if is_directory {
            fs::create_dir(&admin).unwrap();
            admin.join("config")
        } else {
            admin.clone()
        };
        fs::write(&sentinel, b"do not overwrite\n").unwrap();
        for (project, preview) in [(root, view), (&child, nested)] {
            let state = inspect(project).unwrap();
            assert_eq!(state.kind, "blocked", "{state:?}");
            assert!(state.token.is_empty() && !state.message.is_empty());
            assert!(initialize(project, &preview.token, "new", forbidden).is_err());
        }
        assert_eq!(fs::read(&sentinel).unwrap(), b"do not overwrite\n");
        assert!(!child.join(".git").exists());
        assert!(!admin.join("HEAD").exists());
    }
}

/// 裸仓库及其内部目录即使缺失 HEAD，也必须拒绝初始化并原样保留已有配置。
#[test]
fn bare_and_damaged_bare_repositories_are_protected() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let view = plain(root);
    fixture.git(&["init", "--bare", "--template=", "-b", "bare"]);
    let config = fs::read(root.join("config")).unwrap();
    assert_eq!(inspect(root).unwrap().kind, "bare");
    for damaged in [false, true] {
        if damaged {
            fs::rename(root.join("HEAD"), root.join("saved-head")).unwrap();
        }
        for project in [root.clone(), root.join("objects")] {
            let current = inspect(&project).unwrap();
            assert!(matches!(current.kind, "bare" | "blocked"), "{current:?}");
            assert!(initialize(&project, &view.token, "main", forbidden).is_err());
            assert!(!project.join(".git").exists());
        }
    }
    assert_eq!(fs::read(root.join("config")).unwrap(), config);
    assert_eq!(
        fs::read(root.join("saved-head")).unwrap(),
        b"ref: refs/heads/bare\n"
    );
}

/// 用真实 gitfile 模拟独立管理目录，确保既不覆写指针，也不在管理目录中嵌套仓库。
#[test]
fn separate_git_directory_and_gitfile_are_preserved() {
    let fixture = Fixture::new();
    fixture.git(&[
        "init",
        "--template=",
        "--separate-git-dir=admin",
        "-b",
        "initial",
        "tree",
    ]);
    let worktree = fixture.0.join("tree");
    let admin = fixture.0.join("admin");
    let pointer = fs::read(worktree.join(".git")).unwrap();
    assert_eq!(inspect(&worktree).unwrap().kind, "repository");
    for project in [&worktree, &admin, &admin.join("objects")] {
        assert_ne!(inspect(project).unwrap().kind, "plain");
        assert!(initialize(project, "invalid", "new", forbidden).is_err());
    }
    assert_eq!(fs::read(worktree.join(".git")).unwrap(), pointer);
    assert!(!admin.join(".git").exists());
}

/// 路径消失、变成文件、同名目录被替换三种情况均不能复用旧的确认令牌。
#[test]
fn missing_file_and_replaced_directories_reject_stale_confirmation() {
    let fixture = Fixture::new();
    let project = fixture.0.join("project");
    let saved = fixture.0.join("old");
    fs::create_dir(&project).unwrap();
    let view = plain(&project);
    fs::rename(&project, &saved).unwrap();
    assert_eq!(inspect(&project).unwrap().kind, "unavailable");
    assert!(initialize(&project, &view.token, "main", forbidden).is_err());
    assert!(!project.exists());
    fs::write(&project, b"existing file").unwrap();
    assert_eq!(inspect(&project).unwrap().kind, "unavailable");
    assert!(initialize(&project, &view.token, "main", forbidden).is_err());
    assert_eq!(fs::read(&project).unwrap(), b"existing file");
    fs::rename(&project, fixture.0.join("file")).unwrap();
    fs::create_dir(&project).unwrap();
    assert_ne!(plain(&project).token, view.token);
    assert!(initialize(&project, &view.token, "main", forbidden).is_err());
    assert!(!project.join(".git").exists() && !saved.join(".git").exists());
}

/// 真实线程在回调内重入同一目录及其上级时必须立即失败，初始化结束后自动释放登记。
#[test]
fn concurrent_requests_for_same_or_overlapping_directories_are_exclusive() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    let child = root.join("nested");
    fs::create_dir(&child).unwrap();
    let parent_view = plain(root);
    let view = plain(&child);
    let result = initialize(&child, &view.token, "first", |_| {
        std::thread::scope(|scope| {
            for (project, token) in [(&child, &view.token), (root, &parent_view.token)] {
                scope.spawn(move || {
                    let reason = initialize(project, token, "second", forbidden).unwrap_err();
                    assert!(reason.contains("正在初始化"), "{reason}");
                });
            }
        });
        Ok(())
    });
    assert_eq!(result, Ok(None));
    assert!(InitGuard::acquire(directory(root).unwrap()).is_ok());
    assert!(!root.join(".git").exists());
    assert_eq!(
        fixture.git(&["-C", "nested", "symbolic-ref", "HEAD"]),
        "refs/heads/first\n"
    );
}
