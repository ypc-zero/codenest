//! 在隔离仓库中由系统 Git 创建真实搁置，验证清单与补丁使用相同的历史快照。

use super::*;
use std::fs;
use tempfile::TempDir;

/// 样本命令沿用本地只读查询的网络限制，额外隔离系统配置、个人身份和签名设置。
fn git(root: &Path, args: &[&str]) -> String {
    let mut cmd = git_command(root);
    if args.starts_with(&["stash", "push"]) {
        // 样本不向 push 传递路径。Git 2.56.1 内部用 :/ 清理已搁置的未跟踪文件，
        // 仅造样时恢复原生命令的路径语义，避免字面解析使清理静默失效。
        cmd.arg("--no-literal-pathspecs");
    }
    let output = cmd
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Stash Test",
            "-c",
            "user.email=stash@example.invalid",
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
        "{args:?}：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

/// 每例使用独立临时目录，提交一份已跟踪文件作为搁置基准。
fn sample(format: &str) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("搁置 测试")
        .tempdir()
        .unwrap();
    let root = dir.path();
    git(root, &["init", "-b", "main", format]);
    fs::write(root.join("file"), "base\n").unwrap();
    git(root, &["add", "file"]);
    git(root, &["commit", "-m", "base"]);
    dir
}

/// 同一路径暂存后又改回基准，净差异为空，仍须分别保留两次相反的修改及未跟踪文件。
#[test]
fn keeps_opposite_changes_and_previews_the_untracked_snapshot() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let name = "-中文 [1].txt";
    fs::write(root.join("file"), "index\n").unwrap();
    git(root, &["add", "file"]);
    fs::write(root.join("file"), "base\n").unwrap();
    fs::write(root.join(name), "saved\n").unwrap();
    git(root, &["stash", "push", "-u", "-m", "三层"]);
    let oid = git(root, &["rev-parse", "refs/stash"]);
    assert!(!root.join(name).exists());
    fs::write(root.join(name), "current\n").unwrap();
    let changes = files(root, &oid).unwrap();
    assert_eq!(changes.len(), 3);
    for (entry, layer, expected) in [
        (&changes[0], GitLayer::Staged, "-base\n+index"),
        (&changes[1], GitLayer::Unstaged, "-index\n+base"),
        (&changes[2], GitLayer::Untracked, "+saved"),
    ] {
        assert_eq!(entry.layer, layer);
        assert_eq!(entry.original_path, None);
        let patch = diff(root, &oid, entry).unwrap();
        assert_eq!(patch.kind, "patch");
        assert!(patch.content.contains(expected), "{}", patch.content);
        assert!(!patch.content.contains("current"));
    }
    assert_eq!(changes[2].path, name);
    assert_eq!(changes[2].status, '?');
    assert_eq!(fs::read_to_string(root.join(name)).unwrap(), "current\n");
    assert_eq!(git(root, &["rev-parse", "refs/stash"]), oid);
}

/// 双父搁置保留暂存层的改名前后路径，后续编辑属于新路径。改变栈顶或设置替换引用不影响固定对象。
#[test]
fn pins_both_sides_of_a_rename_and_rejects_unverified_selections() {
    let dir = sample("--object-format=sha256");
    let root = dir.path();
    let new = "改名 [一].txt";
    git(root, &["mv", "file", new]);
    fs::write(root.join(new), "edited after rename\n").unwrap();
    git(root, &["stash", "push", "-m", "改名"]);
    let oid = git(root, &["rev-parse", "refs/stash"]);
    assert_eq!(oid.len(), 64);
    git(root, &["tag", "-a", "-m", "tag", "saved", &oid]);
    let tag = git(root, &["rev-parse", "saved"]);
    for invalid in ["stash@{0}", "--help", &oid[..40], &tag] {
        assert!(files(root, invalid).is_err(), "{invalid}");
    }
    fs::write(root.join("file"), "second\n").unwrap();
    git(root, &["stash", "push", "-m", "后来的搁置"]);
    git(root, &["replace", &oid, "HEAD"]);
    let mut changes = files(root, &oid).unwrap();
    assert_eq!(changes.len(), 2);
    let edited = changes.pop().unwrap();
    assert_eq!(edited.layer, GitLayer::Unstaged);
    assert_eq!(edited.path, new);
    assert_eq!(edited.original_path, None);
    assert_eq!(edited.status, 'M');
    let patch = diff(root, &oid, &edited).unwrap();
    assert!(patch.content.contains("-base\n+edited after rename"));
    let mut moved = changes.pop().unwrap();
    assert_eq!(moved.layer, GitLayer::Staged);
    assert_eq!(moved.path, new);
    assert_eq!(moved.status, 'R');
    assert_eq!(moved.original_path.as_deref(), Some("file"));
    let patch = diff(root, &oid, &moved).unwrap();
    assert!(patch.content.contains("rename from file\n"));
    assert!(patch.content.contains(&format!("rename to {new}")));
    assert!(!patch.content.contains("edited after rename"));

    // 前端即使知道真实路径也不能更改状态、来源或比较层，缺少第三父时禁止回退到磁盘。
    moved.status = 'M';
    assert!(diff(root, &oid, &moved).is_err());
    moved.status = 'R';
    moved.original_path = Some("another".into());
    assert!(diff(root, &oid, &moved).is_err());
    moved.original_path = Some("../file".into());
    assert!(diff(root, &oid, &moved).is_err());
    moved.original_path = None;
    moved.layer = GitLayer::Untracked;
    moved.status = '?';
    assert!(diff(root, &oid, &moved).is_err());
}

/// 仅有第三父的文件发生改动时，全部条目都必须保留，空文件仍有新增文件头。
/// 字面路径中含方括号，同时放入可被该表达式匹配的邻居，确保补丁不会串入相邻文件。
#[test]
fn handles_empty_binary_large_and_literal_untracked_files_without_writes() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    fs::write(root.join("空"), b"").unwrap();
    fs::write(root.join("binary"), [0, 1, 2, 3]).unwrap();
    fs::write(
        root.join("large"),
        vec![b'x'; super::super::PREVIEW_LIMIT + 1],
    )
    .unwrap();
    fs::write(root.join("-[1]"), "literal\n").unwrap();
    fs::write(root.join("-1"), "other\n").unwrap();
    git(root, &["stash", "push", "-u"]);
    let oid = git(root, &["rev-parse", "refs/stash"]);
    assert_eq!(git(root, &["status", "--porcelain"]), "");

    // 预览不应受工作树新属性、外部比较器和当前暂存内容的影响。
    fs::write(root.join(".gitattributes"), "* -diff\n").unwrap();
    fs::write(root.join("file"), "live index\n").unwrap();
    git(root, &["add", "file"]);
    git(
        root,
        &[
            "config",
            "diff.external",
            "codenest-missing-external-driver",
        ],
    );
    let index = fs::read(root.join(".git/index")).unwrap();
    let refs = git(root, &["show-ref"]);
    let objects = git(root, &["cat-file", "--batch-all-objects", "--batch-check"]);
    let changes = files(root, &oid).unwrap();
    assert_eq!(changes.len(), 5);
    for change in &changes {
        assert_eq!(change.layer, GitLayer::Untracked);
        assert_eq!(change.status, '?');
        let patch = diff(root, &oid, change).unwrap();
        match change.path.as_str() {
            "binary" => assert_eq!(patch.kind, "binary"),
            "large" => assert_eq!(patch.kind, "large"),
            "空" => {
                assert_eq!(patch.kind, "patch");
                assert!(patch.content.contains("new file mode"));
            }
            "-[1]" => {
                assert!(patch.content.contains("+literal"));
                assert!(!patch.content.contains("+other"));
            }
            "-1" => assert!(patch.content.contains("+other")),
            path => panic!("意外的未跟踪路径：{path}"),
        }
        assert!(!root.join(&change.path).exists());
    }
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(git(root, &["show-ref"]), refs);
    assert_eq!(
        git(root, &["cat-file", "--batch-all-objects", "--batch-check"]),
        objects
    );
}

/// 用 Git 构造与真实搁置仅在父关系上不同的提交。消息文字不参与结构判断。
fn commit_with_parents(root: &Path, parents: &[&str]) -> String {
    let mut args = vec!["commit-tree", "HEAD^{tree}", "-m", "WIP on main"];
    for parent in parents {
        args.extend(["-p", parent]);
    }
    git(root, &args)
}

/// 普通提交、错误的第二父、非根第三父和多余的第四父都不能成为可预览的搁置。
#[test]
fn rejects_invalid_parent_topologies_even_at_a_shallow_boundary() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    let base = git(root, &["rev-parse", "HEAD"]);
    let index = commit_with_parents(root, &[&base]);
    let child = commit_with_parents(root, &[&index]);
    let unrelated = commit_with_parents(root, &[]);
    let merge = commit_with_parents(root, &[&base, &unrelated]);
    let invalid = [
        base.clone(),
        index.clone(),
        merge.clone(),
        commit_with_parents(root, &[&base, &child]),
        commit_with_parents(root, &[&base, &merge]),
        commit_with_parents(root, &[&base, &index, &child]),
        commit_with_parents(root, &[&base, &index, &unrelated, &child]),
    ];
    // 浅边界能隐藏 child 的父节点，但不能把它当作存放未跟踪文件的根提交。
    fs::write(root.join(".git/shallow"), format!("{child}\n")).unwrap();
    for oid in invalid {
        assert!(files(root, &oid).is_err(), "{oid}");
    }
}

/// 从本例的临时仓库中移出一个松散对象，保留原始字节，模拟本地对象不完整。
fn detach_object(root: &Path, oid: &str) {
    let source = root.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
    fs::rename(source, root.join(oid)).unwrap();
}

/// 文件清单只依赖树，缺少正文时必须拒绝补丁，缺少整层时必须拒绝整份清单。
#[test]
fn missing_objects_never_fall_back_to_disk_or_return_a_partial_list() {
    let dir = sample("--object-format=sha1");
    let root = dir.path();
    fs::write(root.join("file"), "tracked\n").unwrap();
    fs::write(root.join("new"), "saved\n").unwrap();
    git(root, &["stash", "push", "-u"]);
    let oid = git(root, &["rev-parse", "refs/stash"]);
    let third = git(root, &["rev-parse", "refs/stash^3"]);
    let blob = git(root, &["rev-parse", "refs/stash^3:new"]);
    let changes = files(root, &oid).unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[1].layer, GitLayer::Untracked);
    fs::write(root.join("new"), "live\n").unwrap();
    detach_object(root, &blob);
    assert_eq!(files(root, &oid).unwrap(), changes);
    assert!(diff(root, &oid, &changes[1]).is_err());
    assert!(diff(root, &oid, &changes[0])
        .unwrap()
        .content
        .contains("+tracked"));
    detach_object(root, &third);
    assert!(files(root, &oid).is_err());
    assert!(diff(root, &oid, &changes[0]).is_err());
    assert_eq!(fs::read_to_string(root.join("new")).unwrap(), "live\n");
    assert!(!root.join(".git/FETCH_HEAD").exists());
}
