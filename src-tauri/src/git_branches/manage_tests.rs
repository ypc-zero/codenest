//! 每个测试独占一个临时仓库，不访问网络或用户项目。
use crate::git::{branches::manage, git_command};
use std::{fs, path::PathBuf};

/// 保存待操作分支和界面确认时的两个快照标识。
struct Sample {
    /// 本测试独占的临时目录。
    root: PathBuf,
    /// 初始提交。
    oid: String,
    /// 当前工作树令牌。
    token: String,
}

impl Sample {
    /// 仅构造本地样本，显式指定身份并禁用签名。
    fn git(&self, args: &[&str]) -> String {
        let out = git_command(&self.root)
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
            out.status.success(),
            "{args:?} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }
    /// 两个分支从同一个提交出发。
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("分支管理-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let mut s = Self {
            root,
            oid: String::new(),
            token: String::new(),
        };
        s.git(&["init", "-b", "main"]);
        s.git(&["commit", "--allow-empty", "-m", "base"]);
        s.git(&["branch", "topic"]);
        s.oid = s.git(&["rev-parse", "HEAD"]);
        s.token = crate::git::repository(&s.root).unwrap().write_token;
        s
    }
    /// 使用同一份确认参数验证拒绝后不会移动原引用。
    fn reject(&self, new: Option<&str>, reason: &str) {
        let error = manage(&self.root, &self.token, "topic", &self.oid, new).unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert_eq!(self.git(&["rev-parse", "topic"]), self.oid);
    }
}

impl Drop for Sample {
    /// 只清理本次创建的仓库及其内部工作树。
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// 没有上游时允许删除已合入的分支，保留当前 HEAD 和索引。
#[test]
fn delete_without_upstream() {
    let s = Sample::new();
    let index = s.git(&["write-tree"]);
    assert_eq!(
        manage(&s.root, &s.token, "topic", &s.oid, None).unwrap(),
        None
    );
    assert_eq!(s.git(&["rev-parse", "HEAD"]), s.oid);
    assert_eq!(s.git(&["write-tree"]), index);
}

/// 验证改名迁移配置，安全删除只清理本地分支。
#[test]
fn rename_then_delete() {
    let s = Sample::new();
    s.git(&["remote", "add", "origin", "https://example.invalid/repo"]);
    s.git(&["update-ref", "refs/remotes/origin/topic", &s.oid]);
    s.git(&["branch", "--set-upstream-to=origin/topic", "topic"]);
    assert_eq!(
        manage(&s.root, &s.token, "topic", &s.oid, Some("group/new")).unwrap(),
        None
    );
    assert_eq!(s.git(&["config", "branch.group/new.remote"]), "origin");
    assert_eq!(
        manage(&s.root, &s.token, "group/new", &s.oid, None).unwrap(),
        None
    );
    assert_eq!(s.git(&["branch", "--format=%(refname)"]), "refs/heads/main");
    assert_eq!(s.git(&["rev-parse", "refs/remotes/origin/topic"]), s.oid);
}

/// 缺失的上游绝不能回退到 HEAD，已合入上游也不能绕过当前分支检查。
#[test]
fn require_both_histories() {
    let mut s = Sample::new();
    s.git(&["remote", "add", "origin", "https://example.invalid/repo"]);
    s.git(&["config", "branch.topic.remote", "origin"]);
    s.git(&["config", "branch.topic.merge", "refs/heads/topic"]);
    s.reject(None, "上游");
    let next = s.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "next"]);
    s.git(&["update-ref", "refs/heads/topic", &next]);
    s.git(&["update-ref", "refs/remotes/origin/topic", &next]);
    assert!(manage(&s.root, &s.token, "topic", &s.oid, Some("new")).is_err());
    s.oid = next;
    s.reject(None, "合入");
    s.git(&["update-ref", "refs/remotes/origin/topic", "HEAD"]);
    s.git(&["merge", "--ff-only", "topic"]);
    s.token = crate::git::repository(&s.root).unwrap().write_token;
    s.reject(None, "合入");
}

/// 覆盖同名、配置残留、锁、操作中、占用和未跟踪文件。
#[test]
fn refuse_unsafe_state() {
    let s = Sample::new();
    assert!(manage(&s.root, &s.token, "main", &s.oid, None).is_err());
    assert!(manage(&s.root, "stale", "topic", &s.oid, None).is_err());
    s.reject(Some("main"), "已存在");
    s.git(&["config", "branch.new.description", "keep"]);
    s.reject(Some("new"), "残留");
    for (file, reason) in [
        (".git/config.lock", "锁"),
        (".git/refs/heads/topic.lock", "锁"),
        (".git/BISECT_LOG", "二分"),
        ("dirty", "改动"),
    ] {
        fs::write(s.root.join(file), "test").unwrap();
        s.reject(None, reason);
        fs::remove_file(s.root.join(file)).unwrap();
    }
    s.git(&["worktree", "add", "linked", "topic"]);
    fs::write(s.root.join(".git/info/exclude"), "linked/\n").unwrap();
    s.reject(Some("renamed"), "占用");
    s.reject(None, "占用");
}
