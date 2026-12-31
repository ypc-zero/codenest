//! 仅在一次性临时仓库中创建、检查和移除关联树，不访问开发仓库或已有的用户工作树。

use super::*;
use crate::git::repository;
use std::path::PathBuf;
use tempfile::TempDir;

/// 隔离系统、用户和继承的 Git 配置，所有样本命令限定在本例临时目录内。
fn git(root: &Path, args: &[&str]) -> String {
    let output = git_command(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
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
        output.status.success(),
        "{args:?}：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

/// 由同一临时目录持有主树和目标，避免任何测试需要按外部路径清理。
struct Sample {
    /// 析构时仅清理本例所创建的临时数据。
    _dir: TempDir,
    /// 临时仓库的主工作树。
    root: PathBuf,
    /// 与主树并排创建的关联工作树。
    target: PathBuf,
    /// 主工作树当前的写入令牌。
    expected: String,
}

impl Sample {
    /// 保留空格、中文和多级文件名，便于覆盖路径拆分与空目录误判。
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("主 仓库");
        let target = dir.path().join("关联 工作树");
        fs::create_dir_all(root.join("src")).unwrap();
        git(&root, &["init", "-b", "main"]);
        fs::write(root.join("src/file"), "base").unwrap();
        fs::write(root.join(".gitignore"), "ignored\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "base"]);
        git(
            &root,
            &["worktree", "add", "-b", "topic", target.to_str().unwrap()],
        );
        // 工作台从 Git 清单回传完整目标名。Windows 临时目录可能含 8.3 短名，
        // 来源项目保留原拼写，目标模拟 Git 清单使用展开后的工作树根。
        let target = PathBuf::from(git(&target, &["rev-parse", "--show-toplevel"]));
        let expected = repository(&root).unwrap().write_token;
        Self {
            _dir: dir,
            root,
            target,
            expected,
        }
    }

    /// 模拟 IPC 传入的完整目标路径，绝不从环境变量或当前工作目录选树。
    fn path(&self) -> &str {
        self.target.to_str().unwrap()
    }

    /// 使用真实预览入口取得本次确认。
    fn preview(&self) -> Preview {
        preview(&self.root, &self.expected, self.path()).unwrap()
    }
}

/// 普通移除后主树和分支均保留，旧确认不能被再次使用。
#[test]
fn removes_clean_checkout_only() {
    let s = Sample::new();
    let view = s.preview();
    assert_eq!(view.branch.as_deref(), Some("topic"));
    assert_eq!(view.path, s.path());
    assert_eq!(view.oid, git(&s.root, &["rev-parse", "refs/heads/topic"]));
    apply(&s.root, &s.expected, s.path(), &view.token).unwrap();
    assert!(!s.target.exists());
    assert_eq!(git(&s.root, &["rev-parse", "refs/heads/topic"]), view.oid);
    assert_eq!(fs::read(s.root.join("src/file")).unwrap(), b"base");
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
}

/// Git 原生清理不会保护被忽略文件，确认阶段必须重新遍历而非依赖预览状态。
#[test]
fn refuses_ignored_content_after_preview() {
    let s = Sample::new();
    let view = s.preview();
    let file = s.target.join("ignored");
    fs::write(&file, "keep").unwrap();
    assert!(apply(&s.root, &s.expected, s.path(), &view.token).is_err());
    assert_eq!(fs::read(file).unwrap(), b"keep");
}
