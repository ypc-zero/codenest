//! 初始化向导的模板回归测试。所有写入均限于当前用例独占的一次性临时仓库。

use super::*;
use std::{path::PathBuf, sync::Barrier, thread};

/// 以独立的中文路径隔离用例，避免读取用户仓库或共享测试数据。
struct Repository {
    /// 本次测试新建的临时仓库根目录。
    root: PathBuf,
}

impl Repository {
    /// 先初始化空仓库，再模拟受保护回调。禁用 Git 模板以免带入系统忽略规则或钩子。
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("codenest-ignore-测试 {}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let repo = Self { root };
        repo.git(&["init", "--template=", "-b", "main"]);
        repo
    }

    /// 沿用生产环境的 Git 进程隔离，同时禁用全局配置和用户目录下的忽略清单。
    fn git(&self, args: &[&str]) -> String {
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let output = super::super::git_command(&self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null)
            .arg("-c")
            .arg(format!("core.excludesFile={null}"))
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "样本命令失败 {args:?}：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

impl Drop for Repository {
    /// 仅清理临时根目录中由本用例独占创建的子目录，绝不递归清理传入的外部路径。
    fn drop(&mut self) {
        if self.root.parent() == Some(std::env::temp_dir().as_path())
            && self
                .root
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("codenest-ignore-测试 "))
        {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

/// 默认无模板，不自动选择第一项。未知标识、路径和带空白的变体在两次检查中都被拒绝。
#[test]
fn no_default_and_only_exact_ids_are_allowed() {
    let repo = Repository::new();
    let missing = repo.root.join("不存在");
    validate(None).unwrap();
    create(&repo.root, None).unwrap();
    create(&missing, None).unwrap();
    assert!(create(&missing, Some("node")).is_err());
    assert!(!missing.exists());
    for id in [
        "",
        "go",
        "Node",
        " rust",
        "java\n",
        "python\0",
        "../node",
        ".git/config",
    ] {
        assert!(validate(Some(id)).is_err(), "{id:?}");
        assert!(create(&repo.root, Some(id)).is_err(), "{id:?}");
    }
    assert!(!repo.root.join(IGNORE_FILE).exists());
    assert!(repo.git(&["status", "--porcelain"]).is_empty());
}

/// 直接核对共享预览原文，用真实 Git 判断敏感文件、常见产物、示例、锁文件和源码的取舍。
#[test]
fn preview_matches_untracked_file_and_real_git_rules() {
    let previews: Vec<Template> = serde_json::from_str(TEMPLATES).unwrap();
    assert_eq!(previews.len(), 4);
    for preview in previews {
        let id = preview.id.as_str();
        let (ignored, kept): (&[&str], &[&str]) = match id {
            "node" => (
                &[
                    "node_modules/lib/index.js",
                    "dist/app.js",
                    ".next/cache/data",
                ],
                &[
                    "package-lock.json",
                    "pnpm-lock.yaml",
                    "yarn.lock",
                    "bun.lock",
                    "src/build/app.ts",
                ],
            ),
            "python" => (
                &[
                    ".venv/bin/python",
                    "pkg/__pycache__/main.pyc",
                    "dist/pkg.whl",
                ],
                &[
                    "uv.lock",
                    "poetry.lock",
                    "Pipfile.lock",
                    "src/build/main.py",
                ],
            ),
            "rust" => (
                &[
                    "target/debug/app",
                    ".cargo/credentials.toml",
                    ".cargo/registry/data",
                ],
                &["Cargo.lock", ".cargo/config.toml", "src/target/mod.rs"],
            ),
            "java" => (
                &[
                    ".gradle/cache/data",
                    "target/main.jar",
                    "build/Main.class",
                    "signing.jks",
                ],
                &[
                    "gradle.lockfile",
                    "gradle/wrapper/gradle-wrapper.jar",
                    "src/main/java/build/App.java",
                ],
            ),
            _ => panic!("未知的预览标识：{id}"),
        };
        validate(Some(id)).unwrap();
        let repo = Repository::new();
        create(&repo.root, Some(id)).unwrap();
        assert_eq!(
            fs::read(repo.root.join(IGNORE_FILE)).unwrap(),
            preview.content.as_bytes()
        );
        assert_eq!(repo.git(&["status", "--porcelain"]), "?? .gitignore\n");
        assert!(repo.git(&["ls-files", "--stage"]).is_empty());

        // 一次传入正反两组路径，Git 的输出应恰好等于需要排除的那组，顺序与输入一致。
        let mut expected = vec![".env", ".env.local", "app/.env.production"];
        expected.extend_from_slice(ignored);
        let mut args = vec!["--no-literal-pathspecs", "check-ignore", "--no-index", "--"];
        args.extend_from_slice(&expected);
        args.extend_from_slice(&[".gitignore", ".env.example", "app/.env.local.example"]);
        args.extend_from_slice(kept);
        assert_eq!(
            repo.git(&args).lines().collect::<Vec<_>>(),
            expected,
            "{id}"
        );
    }
}

/// 普通文件即使不是 UTF-8 也不能改写，硬链接的其他文件名及同名目录中的数据同样保持不变。
#[test]
fn existing_file_and_directory_are_preserved() {
    let repo = Repository::new();
    let path = repo.root.join(IGNORE_FILE);
    let original = b"\xff\x00original";
    fs::write(&path, original).unwrap();
    assert!(create(&repo.root, Some("node"))
        .unwrap_err()
        .contains("保留"));
    assert_eq!(fs::read(&path).unwrap(), original);

    fs::remove_file(&path).unwrap();
    let other = repo.root.join("其他文件");
    fs::write(&other, original).unwrap();
    fs::hard_link(&other, &path).unwrap();
    assert!(create(&repo.root, Some("python")).is_err());
    assert_eq!(fs::read(&other).unwrap(), original);
    assert_eq!(fs::read(&path).unwrap(), original);

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let child = path.join("保留.txt");
    fs::write(&child, original).unwrap();
    assert!(create(&repo.root, Some("rust")).is_err());
    assert_eq!(fs::read(child).unwrap(), original);
}

/// Windows 普通账户可能无法创建文件符号链接。使用临时仓库内的目录联接验证有效和悬空的重新解析点。
#[cfg(windows)]
fn check_directory_junction(repo: &Repository) {
    use std::os::windows::process::CommandExt;

    let path = repo.root.join(IGNORE_FILE);
    let target = repo.root.join("original");
    fs::create_dir(&target).unwrap();
    // 参数均为固定名称，仓库路径只作为工作目录传递。禁用 cmd 启动脚本，不弹出窗口。
    let output = std::process::Command::new("cmd.exe")
        .current_dir(&repo.root)
        .creation_flags(0x08000000)
        .args(["/d", "/c", "mklink", "/j", IGNORE_FILE, "original"])
        .output()
        .unwrap();
    assert!(output.status.success(), "无法建立测试目录联接：{output:?}");
    let original_link = fs::read_link(&path).unwrap();
    assert!(create(&repo.root, Some("java")).is_err());
    assert!(create(&path, Some("node")).is_err());
    assert!(!target.join(IGNORE_FILE).exists());
    fs::remove_dir(&target).unwrap();
    assert!(create(&repo.root, Some("python")).is_err());
    assert_eq!(fs::read_link(&path).unwrap(), original_link);
    assert!(!target.exists());
}

/// 检查悬空链接不会被跟随创建目标，目标存在时也不会被替换或截断。
#[cfg(any(unix, windows))]
#[test]
fn existing_and_dangling_links_are_preserved() {
    let repo = Repository::new();
    let path = repo.root.join(IGNORE_FILE);
    let target = repo.root.join("原文件");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &path).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_file(&target, &path) {
        // 仅在缺少文件符号链接权限时改测目录联接，其他错误仍须让测试失败。
        if error.raw_os_error() == Some(1314) {
            eprintln!("当前 Windows 账户无文件符号链接权限，改测有效和悬空的目录联接。");
            return check_directory_junction(&repo);
        }
        panic!("无法创建符号链接样本：{error}");
    }
    // 直接比较系统返回的原始链接路径，避免 Windows 为绝对路径添加前缀导致误判。
    let original_link = fs::read_link(&path).unwrap();
    assert!(create(&repo.root, Some("java")).is_err());
    assert!(!target.exists());
    fs::write(&target, b"original").unwrap();
    assert!(create(&repo.root, Some("python")).is_err());
    assert_eq!(fs::read_link(path).unwrap(), original_link);
    assert_eq!(fs::read(target).unwrap(), b"original");
}

/// 各模板同时竞争同一路径，只能有一个成功者，文件内容完整对应它选择的预览。
#[test]
fn concurrent_creation_never_overwrites_the_winner() {
    let repo = Repository::new();
    let root = &repo.root;
    let barrier = &Barrier::new(TEMPLATE_IDS.len());
    let winners = thread::scope(|scope| {
        let workers = TEMPLATE_IDS.map(|id| {
            scope.spawn(move || {
                barrier.wait();
                create(root, Some(id)).map(|_| id)
            })
        });
        workers
            .into_iter()
            .filter_map(|worker| worker.join().unwrap().ok())
            .collect::<Vec<_>>()
    });
    assert_eq!(winners.len(), 1);
    let winner = select(Some(winners[0])).unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(root.join(IGNORE_FILE)).unwrap(),
        winner.content
    );
}
