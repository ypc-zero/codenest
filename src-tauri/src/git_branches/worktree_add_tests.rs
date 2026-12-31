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
