//! 使用真实 Git 仓库核对分支跟踪信息。样本只在临时目录内操作，远端快照由本地引用构造。

use super::*;
use std::{fs, path::PathBuf};

/// 每个用例拥有独立的临时仓库，包含中文和空格的目录名同时覆盖 Windows 路径处理。
struct Fixture(PathBuf);

impl Fixture {
    /// 初始化有确定分支名的空仓库，不使用系统模板、钩子或用户的提交身份。
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("codenest-tracking-测试 {}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.git(&["init", "--template=", "-b", "main"]);
        fixture
    }

    /// 样本命令只允许本地文件传输，用于从本用例的仓库克隆。生产查询仍禁用所有协议。
    fn git(&self, args: &[&str]) -> String {
        let output = git_command(&self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .env("GIT_ALLOW_PROTOCOL", "file")
            .args([
                "-c",
                "user.name=Tracking Test",
                "-c",
                "user.email=tracking@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=.git/test-hooks",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "构造跟踪测试样本失败，命令为 {}",
            args[0]
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    /// 提交空树并返回完整标识，后续可据此构造不改变当前分支的分叉历史。
    fn commit(&self, message: &str) -> String {
        self.git(&["commit", "--allow-empty", "-m", message]);
        self.git(&["rev-parse", "--verify", "HEAD"])
    }

    /// 给指定分支同时设置上游远端及源引用，由待测代码交给 Git 解析目标映射。
    fn track(&self, branch: &str, remote: &str, source: &str) {
        self.git(&["config", &format!("branch.{branch}.remote"), remote]);
        self.git(&["config", &format!("branch.{branch}.merge"), source]);
    }
}

impl Drop for Fixture {
    /// 只清理当前样本创建的唯一临时目录，包含其内部的克隆或关联工作树。
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::temp_dir().as_path())
            && self
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("codenest-tracking-测试 ")
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// 可比较时两个数字必须同时存在，顺序固定为领先、落后。
fn assert_counts(snapshot: &Tracking, ahead: u64, behind: u64) {
    assert_eq!(snapshot.state, "tracking");
    assert_eq!(
        (snapshot.ahead, snapshot.behind),
        (Some(ahead), Some(behind))
    );
}

/// 不能比较时两侧均为空，禁止界面把缺失的计数误读为同步。
fn assert_unavailable(snapshot: &Tracking, state: &str) {
    assert_eq!(snapshot.state, state);
    assert_eq!((snapshot.ahead, snapshot.behind), (None, None));
}

/// 子目录能定位真实根目录。空仓、无远端和分离 HEAD 都不借用同名引用的配置。
#[test]
fn unborn_unconfigured_and_detached_heads_from_subdirectory() {
    let fixture = Fixture::new();
    let project = fixture.0.join("子项目");
    fs::create_dir(&project).unwrap();
    fixture.git(&["symbolic-ref", "HEAD", "refs/heads/开发/topic"]);
    let empty = read(&project).unwrap();
    assert_eq!(empty.root, fixture.git(&["rev-parse", "--show-toplevel"]));
    assert_eq!(empty.branch, "开发/topic");
    assert_eq!(empty.head_state, "unborn");
    assert_unavailable(&empty, "unborn");
    assert!(empty.remotes.is_empty());

    let head = fixture.commit("首个提交");
    fixture.git(&["tag", "开发/topic"]);
    fixture.git(&["update-ref", "refs/remotes/stale/main", &head]);
    let local = read(&project).unwrap();
    assert_eq!(local.branch, "开发/topic");
    assert_eq!(local.head_state, "branch");
    assert!(local.remotes.is_empty());
    assert!(local.upstream.is_none() && local.upstream_remote.is_none());
    assert_unavailable(&local, "none");

    fixture.git(&["checkout", "--detach", &head]);
    let detached = read(&project).unwrap();
    assert_eq!(detached.head_state, "detached");
    assert_eq!(detached.branch, &head[..8]);
    assert_unavailable(&detached, "detached");
    let json = serde_json::to_value(&detached).unwrap();
    assert_eq!(json["headState"], "detached");
    assert!(json["upstreamRemote"].is_null() && json.get("upstreamRemote").is_some());
}

/// 同一个多远端仓库依次同步、领先、落后、分叉和丢失上游，不能回退到同名分支或标签。
#[test]
fn exact_counts_follow_the_selected_remote_and_full_reference() {
    let fixture = Fixture::new();
    let base = fixture.commit("共同起点");
    fixture.git(&["remote", "add", "backup", "./backup"]);
    fixture.git(&["remote", "add", "team.dev", "./team"]);
    fixture.track("main", "team.dev", "refs/heads/release/v1");
    let target = "refs/remotes/team.dev/release/v1";
    fixture.git(&["update-ref", target, &base]);
    fixture.git(&["branch", "team.dev/release/v1"]);
    fixture.git(&["tag", "team.dev/release/v1"]);
    fixture.git(&["tag", target]);
    let synced = read(&fixture.0).unwrap();
    assert_eq!(synced.remotes, ["backup", "team.dev"]);
    assert_eq!(synced.upstream.as_deref(), Some("team.dev/release/v1"));
    assert_eq!(synced.upstream_remote.as_deref(), Some("team.dev"));
    assert_counts(&synced, 0, 0);
    let pair = synced.pair.as_ref().unwrap();
    assert_eq!(pair.head, base);
    assert_eq!(pair.target, base);
    assert_eq!(pair.reference, target);
    assert_eq!(pair.source, "refs/heads/release/v1");
    assert_eq!(pair.remote, "team.dev");
    assert!(pair.direct);
    assert!(serde_json::to_value(&synced).unwrap().get("pair").is_none());

    fixture.commit("本地一");
    let local = fixture.commit("本地二");
    // 让同名标签指向另一个提交，验证比较使用的是原始对象标识。
    fixture.git(&["config", "core.warnAmbiguousRefs", "true"]);
    fixture.git(&["update-ref", &format!("refs/tags/{base}"), &local]);
    assert_counts(&read(&fixture.0).unwrap(), 2, 0);
    let next = fixture.git(&["commit-tree", "HEAD^{tree}", "-p", &local, "-m", "远端领先"]);
    fixture.git(&["update-ref", target, &next]);
    assert_counts(&read(&fixture.0).unwrap(), 0, 1);
    let fork = fixture.git(&["commit-tree", "HEAD^{tree}", "-p", &base, "-m", "远端分叉"]);
    fixture.git(&["update-ref", target, &fork]);
    assert_counts(&read(&fixture.0).unwrap(), 2, 1);

    fixture.git(&["update-ref", "-d", target]);
    fixture.git(&["update-ref", &format!("{target}/child"), &local]);
    let missing = read(&fixture.0).unwrap();
    assert_unavailable(&missing, "gone");
    assert_eq!(missing.upstream, synced.upstream);
    assert_eq!(missing.upstream_remote, synced.upstream_remote);

    // 仅移除地址，残留 fetch 规则仍会让 Git 报出旧远端，查询不能继续认可它。
    fixture.git(&["config", "--unset", "remote.team.dev.url"]);
    let removed = read(&fixture.0).unwrap();
    assert_eq!(removed.remotes, ["backup"]);
    assert!(removed.upstream_remote.is_none());
    assert_unavailable(&removed, "unknown");
}

/// 单分支克隆的提取规则只映射所选分支。配置变更后必须重新解析，不能猜测默认引用路径。
#[test]
fn single_branch_clone_respects_changed_and_custom_refspecs() {
    let fixture = Fixture::new();
    let base = fixture.commit("起点");
    fixture.commit("最新");
    fixture.git(&[
        "clone",
        "--single-branch",
        "--no-checkout",
        "--no-hardlinks",
        "-b",
        "main",
        "-o",
        "mirror",
        "--",
        ".",
        "checkout",
    ]);
    let clone = fixture.0.join("checkout");
    let initial = read(&clone).unwrap();
    assert_eq!(initial.upstream.as_deref(), Some("mirror/main"));
    assert_counts(&initial, 0, 0);

    fixture.git(&[
        "-C",
        "checkout",
        "config",
        "branch.main.merge",
        "refs/heads/dev/next",
    ]);
    fixture.git(&[
        "-C",
        "checkout",
        "update-ref",
        "refs/remotes/mirror/dev/next",
        "HEAD",
    ]);
    let unmapped = read(&clone).unwrap();
    assert_unavailable(&unmapped, "unknown");
    assert!(unmapped.upstream.is_none());
    assert_eq!(unmapped.upstream_remote.as_deref(), Some("mirror"));

    fixture.git(&[
        "-C",
        "checkout",
        "config",
        "remote.mirror.fetch",
        "+refs/heads/dev/*:refs/review/qa/*",
    ]);
    let missing = read(&clone).unwrap();
    assert_unavailable(&missing, "gone");
    assert_eq!(missing.upstream.as_deref(), Some("review/qa/next"));
    fixture.git(&["-C", "checkout", "update-ref", "refs/review/qa/next", &base]);
    let mapped = read(&clone).unwrap();
    assert_counts(&mapped, 1, 0);
    assert_eq!(mapped.upstream_remote.as_deref(), Some("mirror"));
    fixture.git(&["-C", "checkout", "config", "--unset", "branch.main.merge"]);
    assert_unavailable(&read(&clone).unwrap(), "none");
}

/// 关联工作树有自己的 HEAD，点号表示本地上游，即使没有远端仍能精确比较。
#[test]
fn linked_worktree_uses_its_own_branch_and_local_upstream() {
    let fixture = Fixture::new();
    fixture.commit("主分支");
    fixture.git(&["worktree", "add", "-b", "feature/topic", "linked", "main"]);
    fixture.git(&[
        "-C",
        "linked",
        "commit",
        "--allow-empty",
        "-m",
        "工作树提交",
    ]);
    fixture.track("feature/topic", ".", "refs/heads/main");
    fixture.git(&["tag", "main", "refs/heads/feature/topic"]);
    let project = fixture.0.join("linked/子目录");
    fs::create_dir(&project).unwrap();
    let linked = read(&project).unwrap();
    assert_eq!(
        linked.root,
        fixture.git(&["-C", "linked", "rev-parse", "--show-toplevel"])
    );
    assert_eq!(linked.branch, "feature/topic");
    assert_eq!(linked.upstream.as_deref(), Some("main"));
    assert_eq!(linked.upstream_remote.as_deref(), Some("."));
    assert!(linked.remotes.is_empty());
    assert_counts(&linked, 1, 0);
    let pair = linked.pair.as_ref().unwrap();
    assert_eq!(pair.reference, "refs/heads/main");
    assert_eq!(pair.source, "refs/heads/main");
    assert_eq!(pair.remote, ".");
    assert_unavailable(&read(&fixture.0).unwrap(), "none");
    fixture.track("feature/topic", ".", "refs/heads/missing");
    assert_unavailable(&read(&project).unwrap(), "gone");
}

/// 远端列表以配置为准。重复地址、伪装成地址或包含控制字符的名称都不能泄露到序列化结果。
#[test]
fn remote_names_and_errors_keep_private_configuration_out_of_results() {
    let fixture = Fixture::new();
    fixture.commit("初始");
    let placeholder = "https://placeholder:sample-only@host.invalid/repo";
    fixture.git(&["remote", "add", "团队/备份", placeholder]);
    fixture.git(&["config", "--add", "remote.团队/备份.url", "./second"]);
    fixture.git(&["config", "remote.empty.url", ""]);
    fixture.git(&["config", "remote.tab\tname.url", "./dummy"]);
    fixture.git(&["config", "remote.git@host.invalid:path.url", "./dummy"]);
    fixture.git(&["config", &format!("remote.{placeholder}.url"), "./dummy"]);
    fixture.track("main", placeholder, "refs/heads/main");
    assert_eq!(remote_names(&fixture.0).unwrap(), ["团队/备份"]);
    let snapshot = read(&fixture.0).unwrap();
    assert_unavailable(&snapshot, "unknown");
    assert!(snapshot.upstream_remote.is_none());
    let json = serde_json::to_string(&snapshot).unwrap();
    assert!(!json.contains("host.invalid") && !json.contains("sample-only"));
    fixture.git(&["config", "--unset-all", "remote.团队/备份.url"]);
    assert!(remote_names(&fixture.0).unwrap().is_empty());

    fs::write(fixture.0.join(".git/config"), format!("[{placeholder}")).unwrap();
    for error in [
        read(&fixture.0).unwrap_err(),
        remote_names(&fixture.0).unwrap_err(),
    ] {
        assert!(
            !error.contains("sample-only") && !error.contains("fatal") && !error.contains(".git")
        );
    }
}

/// 损坏的样本索引会使状态扫描失败，纯引用查询仍可运行。无法比较的对象不能判为同步或消失。
#[test]
fn tracking_never_scans_the_index_or_invents_missing_counts() {
    let fixture = Fixture::new();
    fixture.commit("本地");
    fixture.git(&["remote", "add", "origin", "./unused"]);
    fixture.track("main", "origin", "refs/heads/main");
    let target = "refs/remotes/origin/main";
    fixture.git(&["update-ref", target, "HEAD"]);
    let index = fixture.0.join(".git/index");
    fs::write(&index, b"not an index").unwrap();
    let config = fs::read(fixture.0.join(".git/config")).unwrap();
    let snapshot = read(&fixture.0).unwrap();
    assert_counts(&snapshot, 0, 0);
    assert_eq!(snapshot.upstream.as_deref(), Some("origin/main"));
    fixture.git(&["update-ref", target, "HEAD^{tree}"]);
    assert_unavailable(&read(&fixture.0).unwrap(), "unknown");
    // 引用存在但对应的提交对象丢失，不能与删除引用混为一谈。
    let lost = fixture.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "缺失对象"]);
    fixture.git(&["update-ref", target, &lost]);
    let object = fixture
        .0
        .join(".git/objects")
        .join(&lost[..2])
        .join(&lost[2..]);
    fs::rename(object, fixture.0.join("移出的样本对象")).unwrap();
    let incomplete = read(&fixture.0).unwrap();
    assert_eq!(incomplete.upstream.as_deref(), Some("origin/main"));
    assert_unavailable(&incomplete, "unknown");
    assert_eq!(fs::read(index).unwrap(), b"not an index");
    assert_eq!(fs::read(fixture.0.join(".git/config")).unwrap(), config);
    assert!(!fixture.0.join(".git/FETCH_HEAD").exists());
}
