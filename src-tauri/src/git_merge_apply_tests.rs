//! 在一次性仓库中走完整预览、确认、写入路径。直接用系统 Git 独立核对引用和文件。
use super::*;
use advance::merge::{apply, Receipt};

/// 临时验收请求。保留预检时签发的端点，不自动刷新任何过期字段。
struct Request {
    /// 用户打开预览时的工作台版本。
    expected: String,
    /// 用户确认的上游范围。
    comparison: advance::Comparison,
    /// 仅能用于普通合并的写入版本。
    token: String,
}

impl Request {
    /// 每个样本从真实仓库读取身份和跟踪设置，预检本身不得写入原仓。
    fn new(root: &Path) -> Self {
        let (expected, view) = inspect(root);
        let before = files(root);
        let result = preview(root, &expected, &view.comparison).unwrap();
        assert!(before == files(root));
        assert_eq!(result.outcome, "clean", "{result:?}");
        let confirmation = result
            .confirmation
            .as_ref()
            .unwrap_or_else(|| panic!("{result:?}"));
        assert_ne!(confirmation.token, view.comparison.version);
        assert!(view.token.is_none());
        Self {
            expected,
            comparison: view.comparison,
            token: confirmation.token.clone(),
        }
    }

    /// 模拟用户点击一次确认按钮，禁止失败后静默重试。
    fn submit(&self, root: &Path) -> Result<Receipt, String> {
        apply(root, &self.expected, &self.comparison, &self.token)
    }
}

/// 普通双亲提交与真实工作树均达到确认的结果，旧确认不能再次执行。
#[test]
fn creates_two_parent_commit_without_touching_upstream() {
    let sample = diverged(false);
    let root = &sample.0;
    let request = Request::new(root);
    let receipt = request.submit(root).unwrap();
    assert!(receipt.warning.is_none(), "{receipt:?}");
    assert_eq!(head(&sample), receipt.commit);
    assert_eq!(
        sample.git(&["rev-parse", "ORIG_HEAD"]).trim(),
        request.comparison.head
    );
    assert_eq!(
        sample.git(&["rev-parse", UPSTREAM]).trim(),
        request.comparison.target
    );
    assert_eq!(
        sample.git(&["log", "-1", "--format=%P"]).trim(),
        format!("{} {}", request.comparison.head, request.comparison.target)
    );
    assert_eq!(
        sample.git(&["log", "-1", "--format=%s"]).trim(),
        "合并 east/next 到 main"
    );
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"incoming\n");
    assert_eq!(fs::read(root.join("local")).unwrap(), b"ours\n");
    assert!(sample.git(&["status", "--porcelain"]).is_empty());
    for entry in [
        "index.lock",
        "HEAD.lock",
        "MERGE_HEAD",
        "codenest-merge-recovery",
    ] {
        assert!(!root.join(".git").join(entry).exists(), "{entry}");
    }
    assert!(request.submit(root).is_err());
    assert_eq!(head(&sample), receipt.commit);
}

/// 确认版本不能替换为只读版本。拒绝操作的路径不能写入文件、对象或管理目录。
#[test]
fn stale_worktree_identity_and_branch_preserve_files() {
    let sample = diverged(false);
    let root = &sample.0;
    let request = Request::new(root);
    let reject = || {
        let before = files(root);
        assert!(request.submit(root).is_err());
        assert!(before == files(root));
    };
    assert!(apply(
        root,
        &request.expected,
        &request.comparison,
        &request.comparison.version
    )
    .is_err());
    let external = root.join("外部编辑");
    fs::write(&external, "未跟踪").unwrap();
    reject();
    sample.git(&["add", "外部编辑"]);
    reject();
    sample.git(&["restore", "--staged", "外部编辑"]);
    fs::remove_file(external).unwrap();
    sample.git(&["config", "user.name", "不同身份"]);
    reject();
    sample.git(&["update-ref", UPSTREAM, "next~1"]);
    reject();
}

/// 冲突、需签名或要求提交钩子的仓库绝不签发可用确认。
#[test]
fn policy_and_conflict_are_preview_only() {
    let conflict = diverged(true);
    assert!(simulate(&conflict.0, "conflict").confirmation.is_none());
    let sample = diverged(false);
    let root = &sample.0;
    sample.git(&["config", "commit.gpgSign", "true"]);
    assert!(simulate(root, "clean").confirmation.is_none());
    sample.git(&["config", "commit.gpgSign", "false"]);
    fs::write(
        root.join(".git/fixture-hooks/commit-msg"),
        "#!/bin/sh\necho unexpected > touched\n",
    )
    .unwrap();
    let result = simulate(root, "clean");
    assert!(result.confirmation.is_none(), "{result:?}");
    assert!(!root.join("touched").exists());
}

/// 原生钩子测试仅写一次性样本的专用钩子目录，不读取用户配置。
fn hook(sample: &Fixture, name: &str, body: &str) {
    let path = sample.0.join(".git/fixture-hooks").join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// 引用事务准备后工作树被其他程序写入，重新检查必须保留原分支和外部内容。
#[test]
fn concurrent_edit_before_checkout_is_not_overwritten() {
    let sample = diverged(false);
    let root = &sample.0;
    hook(
        &sample,
        "reference-transaction",
        "if test \"$1\" = prepared; then printf external > tracked; fi\nexit 0",
    );
    let request = Request::new(root);
    let index = fs::read(root.join(".git/index")).unwrap();
    assert!(request.submit(root).is_err());
    assert_eq!(head(&sample), request.comparison.head);
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"external");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert!(!root.join(".git/codenest-merge-recovery").exists());
}

/// 合并后外部修改不能被恢复覆盖，保留备份和现场，阻止第二次普通写入。
#[test]
fn post_merge_edit_keeps_recovery_after_refresh() {
    let sample = diverged(false);
    let root = &sample.0;
    hook(&sample, "post-merge", "printf external > tracked\nexit 0");
    let request = Request::new(root);
    let receipt = request.submit(root).unwrap();
    assert_eq!(head(&sample), receipt.commit);
    assert!(receipt.warning.unwrap().contains("codenest-merge-recovery"));
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"external");
    let observed = repository(root).unwrap();
    assert_eq!(
        serde_json::to_value(&observed).unwrap()["mergeState"]["phase"],
        "recovery"
    );
    assert!(write::set_staged(root, &observed.changes[0], &observed.write_token).is_err());
    assert!(root.join(".git/codenest-merge-recovery").is_dir());
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"external");
}

/// 关联工作树的管理目录和原始索引彼此独立。真实验证本地上游、SHA-256、改名、删除和空文件。
#[test]
fn linked_sha256_preserves_primary_index_and_checks_renames() {
    let fixture = Fixture::new();
    let root = &fixture.0;
    fixture.git(&["init", "--object-format=sha256", "-b", "main"]);
    for (key, value) in [
        ("user.name", "合并样本"),
        ("user.email", "test@example.invalid"),
        ("core.autocrlf", "false"),
        ("commit.gpgSign", "false"),
    ] {
        fixture.git(&["config", key, value]);
    }
    fs::write(root.join("old"), b"\0\xff").unwrap();
    fs::write(root.join("delete"), "要删除").unwrap();
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-m", "base"]);
    fixture.git(&["branch", "topic"]);
    fs::write(root.join("local"), "保留").unwrap();
    fixture.git(&["add", "local"]);
    fixture.git(&["commit", "-m", "ours"]);
    fixture.git(&["switch", "topic"]);
    fixture.git(&["mv", "old", "新 文件"]);
    fixture.git(&["rm", "delete"]);
    fs::write(root.join("empty"), []).unwrap();
    fixture.git(&["add", "empty"]);
    fixture.git(&["commit", "-m", "theirs"]);
    fixture.git(&["worktree", "add", "linked", "main"]);
    fixture.git(&["branch", "--set-upstream-to=topic", "main"]);
    let primary_index = fs::read(root.join(".git/index")).unwrap();
    let primary_head = head(&fixture);
    let linked = root.join("linked");
    let request = Request::new(&linked);
    let receipt = request.submit(&linked).unwrap();
    assert!(receipt.warning.is_none(), "{receipt:?}");
    assert_eq!(receipt.commit.len(), 64);
    assert_eq!(fs::read(linked.join("新 文件")).unwrap(), b"\0\xff");
    assert_eq!(fs::read(linked.join("local")).unwrap(), "保留".as_bytes());
    assert!(fs::read(linked.join("empty")).unwrap().is_empty());
    assert!(!linked.join("delete").exists());
    assert!(!linked.join("old").exists());
    assert_eq!(primary_head, head(&fixture));
    assert_eq!(primary_index, fs::read(root.join(".git/index")).unwrap());
}
