//! 在临时仓库中通过 Git 的真实索引和工作树验证只读接口，独立于用户项目和身份配置。

use super::*;

/// 仅在系统临时目录建立测试样本，目录名覆盖 Windows 中文和空格。
struct Fixture(PathBuf);

impl Fixture {
    /// 使用唯一的空目录，测试互相并行时也不会争用同一个索引。
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("fastproject-git-测试 {}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    /// 所有提交均显式提供测试身份，不读取用户的签名、钩子和换行偏好。
    fn git(&self, args: &[&str]) -> String {
        let mut cmd = git_command(&self.0);
        let output = cmd
            .env("GIT_CONFIG_NOSYSTEM", "1")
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
            ])
            .args(args)
            .output()
            .unwrap();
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
                .starts_with("fastproject-git-测试 ")
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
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
