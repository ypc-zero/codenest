//! 在临时仓库中通过 Git 的真实索引和工作树验证只读接口，独立于用户项目和身份配置。

use super::*;

#[path = "git_advance_tests.rs"]
mod advance_tests;
#[path = "git_clone_tests.rs"]
mod clone_tests;
#[path = "git_conflict_tests.rs"]
mod conflict_tests;
#[cfg(windows)]
#[path = "git_discard_tests.rs"]
mod discard_tests;
#[path = "git_fetch_tests.rs"]
mod fetch_tests;
#[path = "git_link_upstream_tests.rs"]
mod link_upstream_tests;
#[path = "git_branch_tests.rs"]
mod local_branch_tests;
#[path = "git_write_tests.rs"]
mod local_write_tests;
#[path = "git_partial_tests.rs"]
mod partial_tests;
#[path = "git_publish_tests.rs"]
mod publish_tests;
#[path = "git_push_tests.rs"]
mod push_tests;
#[path = "git_push_wire_tests.rs"]
mod push_wire_tests;
#[path = "git_recovery_tests.rs"]
mod recovery_tests;

/// 仅在系统临时目录建立测试样本，目录名覆盖 Windows 中文和空格。
struct Fixture(PathBuf);

impl Fixture {
    /// 使用唯一的空目录，测试互相并行时也不会争用同一个索引。
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("codenest-git-测试 {}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    /// 所有提交均显式提供测试身份，不读取用户的签名、钩子和换行偏好。
    fn git_command(&self) -> Command {
        let mut cmd = git_command(&self.0);
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args([
                "-c",
                "user.name=Git Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.autocrlf=false",
                "-c",
                "commit.gpgSign=false",
            ]);
        cmd
    }

    /// 运行预期成功的样本命令，需核对非零退出码时直接使用同一隔离环境。
    fn git(&self, args: &[&str]) -> String {
        let output = self.git_command().args(args).output().unwrap();
        assert!(
            output.status.success(),
            "样本 Git 命令失败 {args:?}：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// 初始化确定名称的空分支，并让生产查询使用与样本一致的换行策略。
    fn init(&self) {
        self.git(&["init", "-b", "main"]);
        self.git(&["config", "core.autocrlf", "false"]);
    }
}

impl Drop for Fixture {
    /// 只删除本样本创建的、系统临时根目录下的唯一子目录。
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::temp_dir().as_path())
            && self
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("codenest-git-测试 ")
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// 管理路径过长的诊断只适用于 Git 的明确拒绝。其他错误即使引述同一行也不能被替换。
#[cfg(windows)]
#[test]
fn long_admin_path_provides_specific_read_only_advice() {
    use std::os::windows::process::ExitStatusExt;
    let failure = |code: u32, stderr: &str| GitOutput {
        status: std::process::ExitStatus::from_raw(code),
        stdout: Vec::new(),
        stderr: stderr.to_owned(),
    };
    let message = "fatal: '$GIT_DIR' too big\r\n";
    let advice = failure(128, message).checked().unwrap_err();
    assert!(advice.contains("仓库管理路径") && advice.contains("git status"));
    assert!(!advice.contains("$GIT_DIR"));
    assert!(failure(1, message).directory_hint().is_none());
    let mut with_stdout = failure(128, message);
    with_stdout.stdout = b"partial output".to_vec();
    assert!(with_stdout.directory_hint().is_none());
    assert!(failure(128, &format!("其他诊断\n{message}"))
        .directory_hint()
        .is_none());
}

/// 文件打开入口只接受匹配仓库的当前改动，校验过程不会拉起外部程序。
#[test]
fn open_file_checks_root_and_current_changes() {
    let fixture = Fixture::new();
    fixture.init();
    let name = "新 文件.txt";
    fs::write(fixture.0.join(name), "示例").unwrap();
    let root = repository(&fixture.0).unwrap().root;
    let path = changed_file(&fixture.0, &root, name).unwrap();
    assert_eq!(path, Path::new(&root).join(name));
    assert!(changed_file(&fixture.0, "另一仓库", name).is_err());
    assert!(changed_file(&fixture.0, &root, "../other").is_err());
    assert!(changed_file(&fixture.0, &root, ".git/HEAD").is_err());
    fixture.git(&["add", "--", name]);
    fixture.git(&["commit", "-m", "保存文件"]);
    assert!(changed_file(&fixture.0, &root, name).is_err());
}

/// 外部工具替换同一路径的暂存内容后，旧清单不能展示新补丁；仅修改磁盘内容则不影响暂存预览。
#[test]
fn staged_preview_requires_the_displayed_index_version() {
    let fixture = Fixture::new();
    fixture.init();
    let root = &fixture.0;
    let path = "file.txt";
    fs::write(root.join(path), "first\n").unwrap();
    fixture.git(&["add", "--", path]);
    let old = repository(root).unwrap();
    fs::write(root.join(path), "second version\n").unwrap();
    fixture.git(&["add", "--", path]);
    let current = repository(root).unwrap();
    assert_eq!(old.changes, current.changes);
    let index = fs::read(root.join(".git/index")).unwrap();
    let preview = |token| file_diff(root, GitLayer::Staged, path, None, token);
    assert!(preview(None).unwrap_err().contains("请刷新"));
    assert!(preview(Some(&old.write_token))
        .unwrap_err()
        .contains("请刷新"));
    fs::write(root.join(path), "only in working tree\n").unwrap();
    let staged = preview(Some(&current.write_token)).unwrap();
    assert!(staged.content.contains("+second version"));
    assert!(!staged.content.contains("only in working tree"));
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

/// 测试一个文件同时有两层改动，含特殊字符的重命名、删除和未跟踪预览；读操作保持索引和引用一致。
#[test]
fn real_worktree_layers_and_previews_preserve_index_and_head() {
    let fixture = Fixture::new();
    fixture.init();
    assert_eq!(repository(&fixture.0).unwrap().head_state, "unborn");
    let path = "代码 [1].txt";
    fs::write(fixture.0.join(path), "base\n").unwrap();
    fs::write(fixture.0.join("old.txt"), "renamed unchanged\n").unwrap();
    fs::write(fixture.0.join("removed.txt"), "removed line\n").unwrap();
    fs::write(fixture.0.join("binary.bin"), [1, 0, 2]).unwrap();
    fixture.git(&["add", "--", "."]);
    fixture.git(&["commit", "-m", "测试初始状态"]);
    fs::write(fixture.0.join(path), "staged\n").unwrap();
    fixture.git(&["add", "--", path]);
    fs::write(fixture.0.join(path), "worktree\n").unwrap();
    fixture.git(&["mv", "old.txt", "新 名字.txt"]);
    fs::remove_file(fixture.0.join("removed.txt")).unwrap();
    fs::write(fixture.0.join("binary.bin"), [2, 0, 3, 4]).unwrap();
    fs::create_dir(fixture.0.join("子目录")).unwrap();
    fs::write(fixture.0.join("子目录/未跟踪.txt"), "文本预览\n").unwrap();
    fs::write(fixture.0.join("零字节.bin"), [1, 0]).unwrap();
    fs::write(fixture.0.join("大文件.txt"), vec![b'x'; PREVIEW_LIMIT + 1]).unwrap();

    let index_before = fs::read(fixture.0.join(".git/index")).unwrap();
    let refs_before = fixture.git(&["show-ref"]);
    let head_before = fs::read(fixture.0.join(".git/HEAD")).unwrap();
    let snapshot = repository(&fixture.0.join("子目录")).unwrap();
    assert_eq!(
        fs::canonicalize(&snapshot.root).unwrap(),
        fs::canonicalize(&fixture.0).unwrap()
    );
    assert_eq!(snapshot.branch, "main");
    assert_eq!(snapshot.head_state, "branch");
    for layer in [GitLayer::Staged, GitLayer::Unstaged] {
        assert!(snapshot
            .changes
            .iter()
            .any(|c| c.path == path && c.layer == layer && c.status == 'M'));
    }
    let staged = file_diff(
        &fixture.0,
        GitLayer::Staged,
        path,
        None,
        Some(&snapshot.write_token),
    )
    .unwrap();
    assert!(staged.content.contains("-base\n+staged"), "{:?}", staged);
    let unstaged = file_diff(&fixture.0, GitLayer::Unstaged, path, None, None).unwrap();
    assert!(unstaged.content.contains("-staged\n+worktree"));
    let rename = snapshot.changes.iter().find(|c| c.status == 'R').unwrap();
    assert_eq!(rename.original_path.as_deref(), Some("old.txt"));
    assert!(file_diff(
        &fixture.0,
        rename.layer,
        &rename.path,
        rename.original_path.as_deref(),
        Some(&snapshot.write_token),
    )
    .unwrap()
    .content
    .contains("rename from old.txt"));
    assert!(
        file_diff(&fixture.0, GitLayer::Unstaged, "removed.txt", None, None)
            .unwrap()
            .content
            .contains("-removed line")
    );
    assert_eq!(
        file_diff(&fixture.0, GitLayer::Unstaged, "binary.bin", None, None)
            .unwrap()
            .kind,
        "binary"
    );
    assert_eq!(
        file_diff(
            &fixture.0,
            GitLayer::Untracked,
            "子目录/未跟踪.txt",
            None,
            None
        )
        .unwrap()
        .content,
        "文本预览\n"
    );
    assert_eq!(
        file_diff(&fixture.0, GitLayer::Untracked, "零字节.bin", None, None)
            .unwrap()
            .kind,
        "binary"
    );
    assert_eq!(
        file_diff(&fixture.0, GitLayer::Untracked, "大文件.txt", None, None)
            .unwrap()
            .kind,
        "large"
    );
    assert_eq!(
        file_diff(&fixture.0, GitLayer::Untracked, path, None, None)
            .unwrap()
            .kind,
        "notice"
    );
    assert!(file_diff(&fixture.0, GitLayer::Untracked, ".git/config", None, None).is_err());
    assert!(file_diff(&fixture.0, GitLayer::Untracked, "../outside", None, None).is_err());
    assert_eq!(
        fs::read(fixture.0.join(".git/index")).unwrap(),
        index_before
    );
    assert_eq!(fs::read(fixture.0.join(".git/HEAD")).unwrap(), head_before);
    assert_eq!(fixture.git(&["show-ref"]), refs_before);
    assert_eq!(
        fs::read_to_string(fixture.0.join(path)).unwrap(),
        "worktree\n"
    );
}

/// 同一仓库中的关联工作树保留各自分支和改动，并区分普通目录、失效路径和分离 HEAD。
#[test]
fn recognizes_detached_linked_and_missing_directories() {
    let fixture = Fixture::new();
    let outside = Fixture::new();
    assert!(repository(&outside.0)
        .unwrap_err()
        .contains("不属于 Git 仓库"));
    assert!(repository(&outside.0.join("不存在"))
        .unwrap_err()
        .contains("无法访问"));
    fixture.init();
    let tracked = "[根目录文件].txt";
    fs::write(fixture.0.join(tracked), "base\n").unwrap();
    fixture.git(&["add", "--", tracked]);
    fixture.git(&["commit", "-m", "initial"]);
    let checkout = outside.0.join("关联工作树");
    fixture.git(&[
        "worktree",
        "add",
        "-b",
        "feature",
        checkout.to_str().unwrap(),
        "HEAD",
    ]);
    fs::write(checkout.join("feature.txt"), "feature").unwrap();
    let nested = checkout.join("子目录");
    fs::create_dir(&nested).unwrap();
    fs::write(checkout.join(tracked), "linked index\n").unwrap();
    fixture.git(&["-C", checkout.to_str().unwrap(), "add", "--", tracked]);
    fs::write(checkout.join(tracked), "linked worktree\n").unwrap();
    let linked = repository(&checkout).unwrap();
    assert_eq!(linked.branch, "feature");
    assert!(linked
        .changes
        .iter()
        .any(|change| change.path == "feature.txt"));
    // 项目位于关联工作树的子目录时，两份补丁仍应分别使用该工作树自己的索引和根路径。
    let staged = file_diff(
        &nested,
        GitLayer::Staged,
        tracked,
        None,
        Some(&linked.write_token),
    )
    .unwrap();
    assert!(staged.content.contains("-base\n+linked index"));
    let unstaged = file_diff(&nested, GitLayer::Unstaged, tracked, None, None).unwrap();
    assert!(unstaged.content.contains("-linked index\n+linked worktree"));
    assert!(repository(&fixture.0).unwrap().changes.is_empty());
    fixture.git(&["checkout", "--detach"]);
    let detached = repository(&fixture.0).unwrap();
    assert_eq!(detached.head_state, "detached");
    assert!(fixture
        .git(&["rev-parse", "HEAD"])
        .starts_with(&detached.branch));
    let bare = outside.0.join("裸仓库.git");
    fixture.git(&["init", "--bare", bare.to_str().unwrap()]);
    assert!(repository(&bare)
        .unwrap_err()
        .contains("没有可查看的 Git 工作树"));
}

/// 大补丁按预算结束子进程；具有相似名字的文件不能被路径通配意外纳入。
#[test]
fn large_patch_and_pathspec_are_bounded() {
    let fixture = Fixture::new();
    fixture.init();
    for path in ["[a].txt", "a.txt"] {
        fs::write(fixture.0.join(path), "base\n").unwrap();
    }
    fixture.git(&["add", "--", "."]);
    fixture.git(&["commit", "-m", "base"]);
    fixture.git(&["config", "diff.noprefix", "true"]);
    fixture.git(&["config", "diff.orderFile", "不存在的排序文件"]);
    fixture.git(&["config", "diff.external", "未安装的比较工具"]);
    fs::write(fixture.0.join("a.txt"), "unrelated\n").unwrap();
    fs::write(fixture.0.join("[a].txt"), "selected\n").unwrap();
    let diff = file_diff(&fixture.0, GitLayer::Unstaged, "[a].txt", None, None).unwrap();
    assert!(diff.content.contains("+selected"));
    assert!(diff.content.contains("--- a/"));
    assert!(!diff.content.contains("unrelated"));
    fs::write(fixture.0.join("[a].txt"), vec![b'x'; PREVIEW_LIMIT + 128]).unwrap();
    assert_eq!(
        file_diff(&fixture.0, GitLayer::Unstaged, "[a].txt", None, None)
            .unwrap()
            .kind,
        "large"
    );
}

/// 从空仓库创建两条分支、合并、标签和仅远端可达的根提交，核对固定起点的分页、节点关系与各父补丁。
#[test]
fn history_pages_and_parent_diffs_use_fixed_objects() {
    let fixture = Fixture::new();
    fixture.init();
    let root = &fixture.0;
    assert!(history::refs(root).unwrap().head.is_none());
    assert!(history::page(root, &[], 0, 2).unwrap().commits.is_empty());
    let base_file = "原始 [1].txt";
    fs::write(root.join(base_file), "初始内容\n").unwrap();
    fixture.git(&["add", "--", base_file]);
    fixture.git(&["commit", "-m", "初始提交", "-m", "详细正文"]);
    let base = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fixture.git(&["switch", "-c", "feature"]);
    fs::write(root.join("分支.txt"), "功能改动\n").unwrap();
    fixture.git(&["add", "--", "分支.txt"]);
    fixture.git(&["commit", "-m", "功能提交"]);
    let feature = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fixture.git(&["switch", "main"]);
    fixture.git(&["mv", base_file, "新名 [1].txt"]);
    fixture.git(&["commit", "-m", "主线改名"]);
    let main = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fixture.git(&["merge", "--no-ff", "-m", "双父合并", "feature"]);
    let merge = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fixture.git(&["tag", "-a", "v1", "-m", "附注标签"]);
    let remote = fixture
        .git(&["commit-tree", "HEAD^{tree}", "-m", "远端独有"])
        .trim()
        .to_owned();
    fixture.git(&["update-ref", "refs/remotes/origin/only", &remote]);
    let refs = history::refs(root).unwrap();
    assert_eq!(refs.head.as_deref(), Some(merge.as_str()));
    assert!(refs
        .refs
        .iter()
        .any(|item| item.kind == "tag" && item.label == "v1" && item.oid == merge));
    assert!(refs.refs.iter().any(|item| item.kind == "remote"
        && item.name == "refs/remotes/origin/only"
        && item.oid == remote));
    let tips = [merge.clone()];
    let first = history::page(root, &tips, 0, 2).unwrap();
    assert!(first.has_more);
    assert_eq!(first.commits[0].parents, [main.clone(), feature.clone()]);
    assert_eq!(first.commits[0].subject, "双父合并");
    assert_eq!(first.commits[0].author, "Git Test");
    // 在两次分页之间移动真实分支，已有页面仍沿用原来的提交标识。
    fixture.git(&["commit", "--allow-empty", "--allow-empty-message", "-m", ""]);
    let new_tip = history::refs(root).unwrap().head.unwrap();
    assert!(history::page(root, std::slice::from_ref(&new_tip), 0, 1)
        .unwrap()
        .commits[0]
        .subject
        .is_empty());
    assert!(history::detail(root, &new_tip, None)
        .unwrap()
        .message
        .is_empty());
    let second = history::page(root, &tips, 2, 2).unwrap();
    assert!(!second.has_more);
    let rows = first
        .commits
        .iter()
        .chain(&second.commits)
        .map(|item| item.oid.clone())
        .collect::<Vec<_>>();
    assert_eq!(rows.first(), Some(&merge));
    assert_eq!(rows.last(), Some(&base));
    assert_eq!(rows.iter().collect::<BTreeSet<_>>().len(), 4);
    let all = history::page(
        root,
        &[remote.clone(), merge.clone(), feature.clone()],
        0,
        10,
    )
    .unwrap();
    assert_eq!(all.commits.len(), 5);
    assert!(all.commits.iter().any(|c| c.oid == remote));
    assert_eq!(
        history::page(root, std::slice::from_ref(&feature), 0, 10)
            .unwrap()
            .commits
            .len(),
        2
    );
    let head_before = fixture.git(&["rev-parse", "HEAD"]);
    let index_before = fs::read(root.join(".git/index")).unwrap();
    let refs_before = fixture.git(&["show-ref"]);
    let subdir = root.join("项目 子目录");
    fs::create_dir(&subdir).unwrap();
    let from_main = history::detail(&subdir, &merge, None).unwrap();
    assert_eq!(from_main.parent.as_deref(), Some(main.as_str()));
    assert_eq!(from_main.files.len(), 1);
    assert_eq!(from_main.files[0].path, "分支.txt");
    assert!(
        history::commit_diff(&subdir, &merge, Some(&main), "分支.txt", None)
            .unwrap()
            .content
            .contains("+功能改动")
    );
    let from_feature = history::detail(&subdir, &merge, Some(&feature)).unwrap();
    assert_eq!(from_feature.files[0].status, 'R');
    assert_eq!(
        from_feature.files[0].original_path.as_deref(),
        Some(base_file)
    );
    let renamed = history::commit_diff(
        &subdir,
        &merge,
        Some(&feature),
        "新名 [1].txt",
        Some(base_file),
    )
    .unwrap();
    assert!(renamed.content.contains("rename from"));
    let initial = history::detail(root, &base, None).unwrap();
    assert!(initial.parent.is_none());
    assert_eq!(initial.message, "初始提交\n\n详细正文");
    assert_eq!(initial.files[0].status, 'A');
    assert!(history::commit_diff(root, &base, None, base_file, None)
        .unwrap()
        .content
        .contains("+初始内容"));
    assert!(history::commit_diff(root, &merge, Some(&base), "分支.txt", None).is_err());
    assert!(history::commit_diff(root, &merge, Some(&main), "../其他项目", None).is_err());
    assert!(history::detail(root, "HEAD", None).is_err());
    assert!(history::page(root, &tips, 0, 0).is_err());
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head_before);
    assert_eq!(fixture.git(&["show-ref"]), refs_before);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index_before);
    fixture.git(&["switch", "--detach", &feature]);
    assert_eq!(history::refs(root).unwrap().head, Some(feature));
}

/// 多个互不相连的分支经 stdin 传入，Windows 命令行长度不会限制“全部分支”的分页。
#[test]
fn many_history_tips_are_read_from_stdin() {
    let fixture = Fixture::new();
    fixture.init();
    let mut import = git_command(&fixture.0);
    import.args(["fast-import", "--quiet"]);
    let mut stream = String::new();
    for number in 0..80 {
        // 让每个分支的根提交时间唯一，得到多个不同的对象标识。
        let timestamp = 1700000000 + number;
        stream.push_str(&format!("commit refs/heads/branch-{number}\ncommitter Sample <sample@example.invalid> {timestamp} +0000\ndata 4\nitem\n\n"));
    }
    run_with_input(&mut import, 4096, Some(stream.into_bytes()))
        .unwrap()
        .checked()
        .unwrap();
    let tips = history::refs(&fixture.0)
        .unwrap()
        .refs
        .into_iter()
        .map(|r| r.oid)
        .collect::<Vec<_>>();
    assert_eq!(tips.len(), 80);
    let first = history::page(&fixture.0, &tips, 0, 50).unwrap();
    let last = history::page(&fixture.0, &tips, 50, 50).unwrap();
    assert!(first.has_more);
    assert!(!last.has_more);
    let unique = first
        .commits
        .iter()
        .chain(&last.commits)
        .map(|c| &c.oid)
        .collect::<BTreeSet<_>>();
    assert_eq!(unique.len(), 80);
}

/// 深度一的本地克隆不会把浅边界显示成整棵树的首次新增，且读取历史不触发补取父对象。
#[test]
fn shallow_boundary_is_not_reported_as_a_root_diff() {
    let source = Fixture::new();
    source.init();
    fs::write(source.0.join("首个.txt"), "先前已存在").unwrap();
    source.git(&["add", "--", "首个.txt"]);
    source.git(&["commit", "-m", "真实根"]);
    source.git(&["commit", "--allow-empty", "-m", "浅边界"]);
    let scratch = Fixture::new();
    let checkout = scratch.0.join("浅克隆");
    let mut clone = git_command(&scratch.0);
    clone
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args(["clone", "--no-local", "--no-checkout", "--depth", "1", "--"])
        .arg(&source.0)
        .arg(&checkout);
    run(clone, 4096).unwrap().checked().unwrap();
    let subdir = checkout.join("项目目录");
    fs::create_dir(&subdir).unwrap();
    let oid = history::refs(&subdir).unwrap().head.unwrap();
    let page = history::page(&subdir, std::slice::from_ref(&oid), 0, 10).unwrap();
    assert_eq!(page.commits.len(), 1);
    assert!(page.commits[0].parents.is_empty());
    let error = history::detail(&subdir, &oid, None).unwrap_err();
    assert!(error.contains("缺少比较所需的对象"), "{error}");
}
