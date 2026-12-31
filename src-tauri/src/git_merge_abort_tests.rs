//! 独立仓库中的中止回归。
use super::*;
use std::path::PathBuf;

/// 在构建目录内创建唯一隔离仓库，不复用开发工作树的索引。
struct Repo(PathBuf);
impl Repo {
    /// 显式测试身份和换行，隔离外部钩子及签名偏好。
    fn run(&self, args: &[&str]) -> std::process::Output {
        super::super::git_command(&self.0)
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
            ])
            .args(args)
            .output()
            .unwrap()
    }
    /// 只允许样本初始化和断言命令成功退出。
    fn git(&self, args: &[&str]) -> Vec<u8> {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?} {output:?}");
        output.stdout
    }
    /// 用外部 Git 发起冲突，同时自动合入新增文件和删除项。
    fn new() -> Self {
        let root = std::env::current_dir()
            .unwrap()
            .join("target")
            .join(format!("中止 测试-{}", Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let r = Self(root);
        r.git(&["init", "-b", "main"]);
        r.git(&["config", "core.autocrlf", "false"]);
        r.write("a", "base");
        r.write("gone", "old");
        r.git(&["add", "."]);
        r.git(&["commit", "-m", "base"]);
        r.git(&["checkout", "-b", "topic"]);
        r.write("a", "topic");
        r.write("added", "new");
        r.git(&["rm", "gone"]);
        r.git(&["add", "."]);
        r.git(&["commit", "-m", "topic"]);
        r.git(&["checkout", "main"]);
        r.write("a", "ours");
        r.git(&["commit", "-am", "ours"]);
        assert_eq!(r.run(&["merge", "topic"]).status.code(), Some(1));
        r.write("a", "edit");
        r.write("local", "private");
        r
    }
    /// 模拟编辑器直接保存。
    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap()
    }
    /// 复用生产入口生成页面请求凭证。
    fn token(&self) -> String {
        super::super::repository(&self.0).unwrap().write_token
    }
    /// 所有拒绝分支均应保留索引、合并记录和两个本地文件。
    fn unchanged(&self, index: &[u8], edit: &str) {
        assert_eq!(fs::read(self.0.join(".git/index")).unwrap(), index);
        assert!(self.0.join(".git/MERGE_HEAD").is_file());
        assert_eq!(fs::read_to_string(self.0.join("a")).unwrap(), edit);
        assert_eq!(fs::read_to_string(self.0.join("local")).unwrap(), "private");
    }
}
impl Drop for Repo {
    /// 清理范围限定为本用例的唯一临时目录。
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::current_dir().unwrap().join("target").as_path())
            && self
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("中止 测试-")
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[test]
/// 取消无副作用；确认后核对实际分支、阶段、工作树以及可独立恢复的原件。
fn external_merge() {
    let r = Repo::new();
    let token = r.token();
    let index = fs::read(r.0.join(".git/index")).unwrap();
    let p = review(&r.0, &token).unwrap();
    assert_eq!(p.files, ["a", "added", "gone"]);
    assert!(!Path::new(&p.backup).exists());
    r.unchanged(&index, "edit");
    apply(&r.0, &token, &p.ticket).unwrap();
    let dir = Path::new(&p.backup);
    assert_eq!(fs::read(dir.join("index")).unwrap(), index);
    assert_eq!(fs::read(dir.join("work-0")).unwrap(), b"edit");
    assert_eq!(fs::read(dir.join("work-1")).unwrap(), b"new");
    assert!(dir.join("manifest.json").is_file());
    assert_eq!(
        fs::read_to_string(dir.join("MERGE_HEAD")).unwrap().trim(),
        p.target
    );
    assert_eq!(r.git(&["branch", "--show-current"]), b"main\n");
    assert!(r.git(&["ls-files", "-u"]).is_empty());
    assert_eq!(fs::read(r.0.join("a")).unwrap(), b"ours");
    assert_eq!(fs::read(r.0.join("gone")).unwrap(), b"old");
    assert_eq!(fs::read(r.0.join("local")).unwrap(), b"private");
    assert!(!r.0.join("added").exists());
    assert!(apply(&r.0, &token, &p.ticket).is_err());
}

#[test]
/// 同长度变化、已有锁、备份名占用及未跟踪路径冲突都必须在执行前停止。
fn stale_locks_and_backup_failure() {
    let r = Repo::new();
    let token = r.token();
    let index = fs::read(r.0.join(".git/index")).unwrap();
    let p = review(&r.0, &token).unwrap();
    r.write("a", "late");
    assert!(apply(&r.0, &token, &p.ticket).is_err());
    r.unchanged(&index, "late");
    r.write("a", "edit");
    assert!(apply(&r.0, &token, &p.ticket).is_err());
    for lock in [
        "index.lock",
        "HEAD.lock",
        "MERGE_HEAD.lock",
        "MERGE_AUTOSTASH",
    ] {
        let path = r.0.join(".git").join(lock);
        let p = review(&r.0, &token).unwrap();
        fs::write(&path, "held").unwrap();
        assert!(apply(&r.0, &token, &p.ticket).is_err());
        r.unchanged(&index, "edit");
        fs::remove_file(path).unwrap();
    }
    let p = review(&r.0, &token).unwrap();
    fs::write(&p.backup, "occupied").unwrap();
    assert!(apply(&r.0, &token, &p.ticket)
        .unwrap_err()
        .contains("备份失败"));
    assert_eq!(fs::read(&p.backup).unwrap(), b"occupied");
    r.write("gone", "untracked");
    assert!(review(&r.0, &r.token()).is_err());
    r.unchanged(&index, "edit");
}

#[test]
/// 已暂存内容和后续编辑各自保留。Git 拒绝覆盖时返回副本位置，不重试。
fn staged_and_edited() {
    let r = Repo::new();
    r.git(&["add", "a"]);
    let oid = String::from_utf8(r.git(&["rev-parse", ":a"])).unwrap();
    r.write("a", "later");
    let token = r.token();
    let p = review(&r.0, &token).unwrap();
    let err = apply(&r.0, &token, &p.ticket).unwrap_err();
    assert!(err.contains(&p.backup), "{err}");
    let dir = Path::new(&p.backup);
    assert_eq!(
        fs::read(dir.join(format!("blob-{}", oid.trim()))).unwrap(),
        b"edit"
    );
    assert_eq!(fs::read(dir.join("work-0")).unwrap(), b"later");
    assert_eq!(fs::read(r.0.join("a")).unwrap(), b"later");
    assert!(r.0.join(".git/MERGE_HEAD").is_file());
}

#[test]
/// 任何外层操作、过滤器和引用钩子都会阻止普通合并中止。
fn rejects_unknown_operation_and_drivers() {
    let r = Repo::new();
    let token = r.token();
    let index = fs::read(r.0.join(".git/index")).unwrap();
    for path in [".git/CHERRY_PICK_HEAD", ".git/hooks/reference-transaction"] {
        fs::create_dir_all(r.0.join(path).parent().unwrap()).unwrap();
        r.write(path, "blocked");
        assert!(review(&r.0, &token).is_err());
        fs::remove_file(r.0.join(path)).unwrap();
    }
    r.git(&["config", "filter.demo.clean", "false"]);
    assert!(review(&r.0, &token).is_err());
    r.unchanged(&index, "edit");
}
