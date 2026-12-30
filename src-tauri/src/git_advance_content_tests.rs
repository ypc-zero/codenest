//! 仅在新建的本地临时仓库中检查快进涉及的实际内容。不配置任何远端，也不执行合并。

use super::*;
use std::{
    fs::{self, File},
    time::{Duration, SystemTime},
};
use tempfile::TempDir;

/// 在样本内使用固定身份和空白配置构造提交，关闭系统属性、用户钩子、自动维护和网络传输。
fn git(root: &Path, args: &[&str]) -> String {
    let output = git_command(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root)
        .args([
            "-c",
            "user.name=快进内容测试",
            "-c",
            "user.email=content@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/no-hooks",
            "-c",
            "maintenance.auto=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "创建样本失败 {args:?}：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

/// 两个固定的本地提交，当前工作树始终检出前一个提交。测试结束时仅释放本实例的临时目录。
struct Fixture {
    /// 本例独占的工作树和对象库，路径包含中文及空格。
    dir: TempDir,
    /// 当前 main 分支所指的完整标识。
    head: String,
    /// 本机 next 分支的直接后继提交，提供将被检出的目标树。
    target: String,
}

impl Fixture {
    /// 调用两次写入函数，分别构造基线和目标，避免用网络克隆或依赖全局 Git 设置。
    fn new(prepare: impl Fn(&Path, bool)) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("快进 内容")
            .tempdir()
            .unwrap();
        let root = dir.path();
        git(root, &["init", "--template=", "-b", "main"]);
        git(root, &["config", "core.autocrlf", "false"]);
        git(root, &["config", "core.checkStat", "minimal"]);
        git(root, &["config", "core.trustctime", "false"]);
        for next in [false, true] {
            if next {
                git(root, &["switch", "-c", "next"]);
            }
            prepare(root, next);
            git(root, &["add", "-A", "--", "."]);
            git(root, &["commit", "-m", if next { "目标" } else { "基线" }]);
        }
        let target = git(root, &["rev-parse", "HEAD"]);
        git(root, &["switch", "main"]);
        let head = git(root, &["rev-parse", "HEAD"]);
        Self { dir, head, target }
    }

    /// 实际执行预检，同时核对索引、HEAD、当前分支和索引锁，防止内容核验改写仓库。
    fn check(&self) -> Result<(), String> {
        let root = self.dir.path();
        let state = || {
            [
                ".git/index",
                ".git/index.lock",
                ".git/HEAD",
                ".git/refs/heads/main",
            ]
            .map(|path| fs::read(root.join(path)).ok())
        };
        let before = state();
        let result = check(root, &self.head, &self.target);
        assert_eq!(state(), before);
        result
    }
}

/// 写入等长内容后恢复指定的文件修改时间，复现仅看路径、时间和大小无法察觉的编辑。
fn rewrite_at(path: &Path, bytes: &[u8], time: SystemTime) {
    assert_eq!(fs::metadata(path).unwrap().len(), bytes.len() as u64);
    fs::write(path, bytes).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

/// 修改和删除都要核对旧树内容。时间戳早于索引，避免 Git 对与索引同秒的文件主动重新散列。
#[test]
fn blocks_same_size_edits_hidden_from_status_for_changes_and_deletions() {
    let fixture = Fixture::new(|root, next| {
        fs::write(
            root.join("修改.txt"),
            if next { "next\n" } else { "base\n" },
        )
        .unwrap();
        if next {
            fs::remove_file(root.join("删除.txt")).unwrap();
        } else {
            fs::write(root.join("删除.txt"), "base\n").unwrap();
        }
    });
    let root = fixture.dir.path();
    let stable = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let paths = ["修改.txt", "删除.txt"];
    for path in paths {
        rewrite_at(&root.join(path), b"base\n", stable);
    }
    git(root, &["add", "--", "."]);
    fixture.check().unwrap();
    for path in paths {
        let actual = root.join(path);
        rewrite_at(&actual, b"edit\n", stable);
        assert_eq!(git(root, &["status", "--porcelain=v1"]), "");
        assert_eq!(
            git(root, &["ls-files", "-v", "--", path]),
            format!("H {path}")
        );
        let reason = fixture.check().unwrap_err();
        assert!(reason.contains("本地") && reason.contains(path), "{reason}");
        assert_eq!(fs::read(&actual).unwrap(), b"edit\n");
        rewrite_at(&actual, b"base\n", stable);
    }
    fixture.check().unwrap();
}

/// CRLF 和 ident 展开都应由 Git 按路径做内置转换，无关文件即使存在本地修改也不能阻止快进。
#[test]
fn permits_builtin_conversions_and_unrelated_changes() {
    let text = "-中文 [1] 空格.txt";
    let fixture = Fixture::new(|root, next| {
        git(root, &["config", "core.autocrlf", "true"]);
        fs::write(
            root.join(".gitattributes"),
            "*.txt text eol=crlf\n*.id ident\n",
        )
        .unwrap();
        fs::write(root.join(text), if next { "after\n" } else { "before\n" }).unwrap();
        fs::write(root.join("auto"), if next { "new\n" } else { "old\n" }).unwrap();
        fs::write(
            root.join("二进制"),
            if next { b"\0a\r\n" } else { b"\0b\r\n" },
        )
        .unwrap();
        fs::write(
            root.join("版本.id"),
            if next { "$Id$ next\n" } else { "$Id$ base\n" },
        )
        .unwrap();
        fs::write(root.join("无关"), "原文").unwrap();
    });
    let root = fixture.dir.path();
    assert_eq!(fs::read(root.join(text)).unwrap(), b"before\r\n");
    assert_eq!(fs::read(root.join("auto")).unwrap(), b"old\r\n");
    assert_eq!(fs::read(root.join("二进制")).unwrap(), b"\0b\r\n");
    assert!(fs::read_to_string(root.join("版本.id"))
        .unwrap()
        .starts_with("$Id: "));
    fs::write(root.join("无关"), "保留无关修改").unwrap();
    fixture.check().unwrap();
    fs::write(root.join("二进制"), b"\0b\n").unwrap();
    assert!(fixture.check().unwrap_err().contains("二进制"));
    fs::write(root.join("二进制"), b"\0b\r\n").unwrap();
    fs::write(root.join(text), "edited\r\n").unwrap();
    assert!(fixture.check().unwrap_err().contains(text));
    assert_eq!(
        fs::read_to_string(root.join("无关")).unwrap(),
        "保留无关修改"
    );
}

/// 关闭符号链接支持时，Git 会把链接文本检出成普通文件。该文件的本地编辑仍可能被删除或覆盖。
#[test]
fn protects_regular_files_checked_out_in_place_of_symbolic_links() {
    let fixture = Fixture::new(|root, next| {
        git(root, &["config", "core.symlinks", "false"]);
        fs::write(root.join("link"), if next { "other\n" } else { "local\n" }).unwrap();
        let oid = git(root, &["hash-object", "-w", "--no-filters", "--", "link"]);
        git(
            root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                "120000",
                &oid,
                "link",
            ],
        );
    });
    let root = fixture.dir.path();
    assert!(git(root, &["ls-tree", "HEAD", "--", "link"]).starts_with("120000 blob "));
    assert!(fs::symlink_metadata(root.join("link")).unwrap().is_file());
    assert_eq!(fs::read(root.join("link")).unwrap(), b"local\n");
    fixture.check().unwrap();
    // 链接文本按原始字节保存，不能把 CRLF 当成普通文本入库时允许的换行差异。
    let attributes = root.join(".git/info/attributes");
    fs::create_dir_all(attributes.parent().unwrap()).unwrap();
    fs::write(attributes, "link text eol=crlf\n").unwrap();
    fs::write(root.join("link"), b"local\r\n").unwrap();
    assert!(fixture.check().unwrap_err().contains("link"));
}

/// 即使缺失对象排在有效对象之后，批量查询返回成功也不能放行。移动本轮临时仓库内的松散对象模拟缺失。
#[test]
fn rejects_a_missing_target_blob_even_when_cat_file_exits_successfully() {
    let fixture = Fixture::new(|root, next| {
        fs::write(root.join("a"), if next { "新内容" } else { "原内容" }).unwrap();
        if next {
            fs::write(root.join("z 缺失"), "目标独有对象").unwrap();
        }
    });
    let root = fixture.dir.path();
    fixture.check().unwrap();
    let oid = git(root, &["rev-parse", "next:z 缺失"]);
    let object = root.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
    let backup = root.join(".git/暂存的测试对象");
    fs::rename(&object, &backup).unwrap();
    let mut cmd = git_command(root);
    cmd.args(["cat-file", "--batch-check"]);
    let result = run_with_input(&mut cmd, 1024, Some(format!("{oid}\n").into_bytes())).unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, format!("{oid} missing\n").as_bytes());
    let reason = fixture.check().unwrap_err();
    assert!(
        reason.contains("对象") && reason.contains("z 缺失"),
        "{reason}"
    );
    assert!(!object.exists());
    assert!(!root.join("z 缺失").exists());
    fs::rename(&backup, &object).unwrap();
    fixture.check().unwrap();
}

/// 即使驱动未声明 required，也不能静默忽略它或调用用户命令。与快进无关的过滤器路径仍应放行。
#[test]
fn refuses_active_clean_and_process_filters_without_running_them() {
    let fixture = Fixture::new(|root, next| {
        fs::write(root.join("checked"), if next { "new" } else { "old" }).unwrap();
        fs::write(root.join("unrelated"), "keep").unwrap();
    });
    let root = fixture.dir.path();
    let attributes = root.join(".git/info/attributes");
    fs::create_dir_all(attributes.parent().unwrap()).unwrap();
    let marker = root.join(".git/filter-ran");
    for kind in ["clean", "process"] {
        let key = format!("filter.sample.{kind}");
        git(
            root,
            &["config", &key, "echo ran > .git/filter-ran && exit 1"],
        );
        fs::write(&attributes, "unrelated filter=sample\n").unwrap();
        fixture.check().unwrap();
        fs::write(&attributes, "checked filter=sample\n").unwrap();
        let reason = fixture.check().unwrap_err();
        assert!(reason.contains("过滤器"), "{reason}");
        assert!(!reason.contains("filter-ran"));
        assert!(!marker.exists(), "不应启动 {kind} 过滤器");
        git(root, &["config", "--unset", &key]);
    }
}

/// 普通文件模式不能引用提交。用真实对象库证明即使标识正确、对象存在，类型错误也必须阻止。
#[test]
fn rejects_a_commit_in_place_of_a_file_object() {
    let fixture = Fixture::new(|root, next| {
        fs::write(root.join("file"), if next { "next" } else { "base" }).unwrap();
    });
    let wrong = Blob {
        path: "错误类型",
        oid: &fixture.target,
    };
    let reason = check_targets(git_command(fixture.dir.path()), &[wrong]).unwrap_err();
    assert!(
        reason.contains("对象") && reason.contains("错误类型"),
        "{reason}"
    );
}

/// 多数工作树含大量变动，路径清单远超 Windows 的单命令长度。最后一项的错误也必须被识别。
#[test]
fn checks_long_lists_without_passing_file_names_as_arguments() {
    let name = |index: usize| format!("批量 [{index:04}] {}.txt", "x".repeat(64));
    let fixture = Fixture::new(|root, next| {
        for index in 0..512 {
            fs::write(root.join(name(index)), if next { "目标" } else { "基线" }).unwrap();
        }
    });
    fixture.check().unwrap();
    let last = name(511);
    fs::write(fixture.dir.path().join(&last), "编辑").unwrap();
    assert!(fixture.check().unwrap_err().contains(&last));
}

/// 手工构造 SHA-256 格式的 NUL 记录，核对类型互换、删除与 gitlink 的边界，损坏记录不得悄悄截断。
#[test]
fn distinguishes_links_deletions_and_gitlinks_in_full_length_raw_records() {
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    let zero = "0".repeat(64);
    let raw = format!(
        ":100755 000000 {a} {zero} D\0删除\0:000000 160000 {zero} {b} A\0子模块\0:100644 120000 {a} {b} T\0改链接\0"
    );
    let changes = parse_changes(raw.as_bytes(), 64).unwrap();
    assert_eq!(changes.tracked.len(), 2);
    assert_eq!(changes.tracked[0].path, "删除");
    assert_eq!(changes.tracked[1].path, "改链接");
    assert_eq!(changes.targets.len(), 1);
    assert_eq!(changes.targets[0].path, "改链接");
    assert_eq!(changes.targets[0].oid, b);
    assert!(parse_changes(raw.trim_end_matches('\0').as_bytes(), 64).is_err());
    assert!(parse_changes(raw.as_bytes(), 40).is_err());
    assert!(parse_changes(
        format!(":100644 100644 {a} {b} M\0../外部\0").as_bytes(),
        64
    )
    .is_err());
}

/// 即使当前系统不允许文件名含换行或引号，也要验证写入 Git 的每个路径只占一行，反斜杠不改变含义。
#[test]
fn quotes_special_paths_without_splitting_batch_input() {
    let mut input = Vec::new();
    append_path(&mut input, "\"首行\n下一行\r\t\\路径");
    append_path(&mut input, "--stdin");
    assert_eq!(
        input,
        "\"\\\"首行\\n下一行\\r\\t\\\\路径\"\n\"--stdin\"\n".as_bytes()
    );
}

/// 在允许特殊字符的文件系统直接验证 Git 的 C 风格路径解码，不依赖只看编码结果的断言。
#[cfg(unix)]
#[test]
fn reads_real_quoted_and_multiline_file_names() {
    let name = "\"换行\n含\t制表和\\反斜杠\r";
    let fixture = Fixture::new(|root, next| {
        fs::write(root.join(name), if next { "修改" } else { "原文" }).unwrap();
    });
    fixture.check().unwrap();
    fs::write(fixture.dir.path().join(name), "本地").unwrap();
    assert!(fixture.check().unwrap_err().contains(name));
}
