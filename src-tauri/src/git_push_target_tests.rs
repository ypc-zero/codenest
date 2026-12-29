//! 每个用例使用独立的临时工作树和真实裸仓。测试只读取目标，不执行 fetch、push 或远端探测。

use super::{select, Connection};
use crate::git::git_command;
use std::path::Path;
use tempfile::TempDir;

/// 本地分支始终与默认推送分支异名，覆盖无法由当前分支短名推断上游的情况。
const LOCAL: &str = "开发/topic.v1";
/// 在裸仓和工作树里都可以尚不存在的目标分支。
const DESTINATION: &str = "refs/heads/main";
/// 相对于原工作树的本地地址，包含中文和空格以验证固定地址时不发生切分。
const PEER: &str = "../上游 样本.git";

/// 仅在样本中初始化或修改本地配置与引用，禁用全局配置、签名、模板和所有传输协议。
fn git(root: &Path, args: &[&str]) -> String {
    let output = git_command(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=推送预检测试",
            "-c",
            "user.email=push-target@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "样本 Git 命令失败：{args:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// 工作树和裸仓是同一临时目录下的兄弟目录，生命周期由返回的句柄管理。
fn sample() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(
        dir.path(),
        &[
            "init",
            "--bare",
            "--template=",
            "-b",
            "main",
            "上游 样本.git",
        ],
    );
    git(dir.path(), &["init", "--template=", "-b", LOCAL, "local"]);
    git(
        &dir.path().join("local"),
        &["remote", "add", "origin", PEER],
    );
    dir
}

/// 对固定的异名目标做一次正式预检，不在辅助函数里补写任何上游配置。
fn check(root: &Path) -> Result<Connection, String> {
    select(root, LOCAL, "origin", DESTINATION)
}

/// 首次发布前不要求已有引用或上游，重复预检保持稳定，工作树配置、引用和裸仓均保持原状。
#[test]
fn selects_an_unpublished_branch_without_mutating_either_repository() {
    let dir = sample();
    let root = &dir.path().join("local");
    let config = git(root, &["config", "--local", "--list"]);
    let selected = check(root).unwrap();
    assert_eq!(selected.protocol, "file");
    assert_eq!(selected.endpoint, "文件仓库（路径已隐藏）");
    assert_eq!(selected.reference, "refs/remotes/origin/main");
    assert_eq!(
        selected.settings,
        [("remote.origin.url".into(), PEER.into())]
    );
    assert_eq!(selected.version, check(root).unwrap().version);
    assert_ne!(
        selected.version,
        select(root, "local", "origin", DESTINATION)
            .unwrap()
            .version
    );
    let nested = select(root, LOCAL, "origin", "refs/heads/发布/下一版").unwrap();
    assert_eq!(nested.reference, "refs/remotes/origin/发布/下一版");
    assert_ne!(selected.version, nested.version);
    let same = select(root, LOCAL, "origin", &format!("refs/heads/{LOCAL}")).unwrap();
    assert_eq!(same.reference, format!("refs/remotes/origin/{LOCAL}"));
    assert_eq!(config, git(root, &["config", "--local", "--list"]));
    assert!(git(root, &["for-each-ref"]).is_empty());
    assert!(git(&root.join(PEER), &["for-each-ref"]).is_empty());
    assert!(!root.join(".git/FETCH_HEAD").exists());
}

/// 同一个已解析的连接只能复用于有效配置、完整引用和别名关系仍一致的仓库。
#[test]
fn recheck_observes_changed_settings_or_tips_without_rebuilding_the_plan() {
    let dir = sample();
    let root = &dir.path().join("local");
    git(root, &["commit", "--allow-empty", "-m", "固定本地提交"]);
    let head = git(root, &["rev-parse", "HEAD"]).trim().to_owned();
    let first = check(root).unwrap();
    assert!(first.points_to(&head, None));
    first.recheck(root, LOCAL, "origin").unwrap();
    git(root, &["update-ref", "refs/remotes/origin/main", &head]);
    assert!(first.recheck(root, LOCAL, "origin").is_err());
    let tracked = check(root).unwrap();
    assert!(tracked.points_to(&head, Some(&head)));
    tracked.recheck(root, LOCAL, "origin").unwrap();
    git(root, &["config", "http.extraHeader", "X-Changed: sample"]);
    assert!(tracked.recheck(root, LOCAL, "origin").is_err());
    git(root, &["config", "--unset", "http.extraHeader"]);
    tracked.recheck(root, LOCAL, "origin").unwrap();
    git(root, &["commit", "--allow-empty", "-m", "外部更新"]);
    assert!(tracked.recheck(root, LOCAL, "origin").is_err());
}

/// 兼容按仓库重设认证头的配置。仅限定本次推送的连接模式，保留用户作用域和实际请求头顺序。
#[test]
fn separate_http_connections_keep_header_resets_and_scoped_credentials() {
    let scoped = "http.https://example.invalid/.extraheader";
    let mut settings = vec![
        (
            "http.https://example.invalid/.version".to_owned(),
            "HTTP/2".to_owned(),
        ),
        ("http.extraheader".into(), "X-Previous: sample".into()),
        (scoped.into(), String::new()),
        (scoped.into(), "X-Current: sample".into()),
        (
            "remote.origin.url".into(),
            "https://example.invalid/team".into(),
        ),
    ];
    super::single_request(&mut settings);
    let entries: Vec<_> = settings
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    assert_eq!(
        entries,
        [
            ("http.version", "HTTP/1.1"),
            ("http.extraheader", "Connection: close"),
            ("http.followredirects", "false"),
            ("http.extraheader", "X-Previous: sample"),
            (scoped, ""),
            (scoped, "Connection: close"),
            (scoped, "X-Current: sample"),
            ("remote.origin.url", "https://example.invalid/team"),
        ]
    );
}

/// 更具体的 URL 规则会覆盖普通命令行参数，最终连接配置中不能遗留这类重定向例外。
#[test]
fn pins_http_url_despite_host_specific_redirects_and_rejects_passwords() {
    let dir = sample();
    let root = &dir.path().join("local");
    let url = "https://sample.invalid/team.git";
    git(root, &["remote", "set-url", "origin", url]);
    git(root, &["config", "http.followRedirects", "true"]);
    git(
        root,
        &["config", &format!("http.{url}.followRedirects"), "initial"],
    );
    let connection = check(root).unwrap();
    let redirects: Vec<_> = connection
        .settings
        .into_iter()
        .filter(|(name, _)| name.ends_with(".followredirects"))
        .collect();
    assert_eq!(
        redirects,
        [("http.followredirects".to_string(), "false".to_string())]
    );
    git(
        root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://user:fake-pass@sample.invalid/team.git",
        ],
    );
    let error = check(root).err().unwrap();
    assert!(error.contains("凭据") && !error.contains("fake-pass"));
}

/// 分别让 Git 处理两套重写规则。显式 pushurl 关闭 pushInsteadOf，仍须按 insteadOf 展开。
#[test]
fn freezes_the_single_effective_url_and_binds_its_original_spelling() {
    let dir = sample();
    let root = &dir.path().join("local");
    git(root, &["config", "remote.origin.url", "unit:repo.git"]);
    git(
        root,
        &[
            "config",
            "url.https://example.invalid/team/.insteadOf",
            "unit:",
        ],
    );
    git(
        root,
        &[
            "config",
            "url.https://example.invalid/team/.pushInsteadOf",
            "unit:",
        ],
    );
    let first = check(root).unwrap();
    let resolved = "https://example.invalid/team/repo.git";
    assert_eq!(first.endpoint, "HTTPS · example.invalid");
    assert_eq!(
        first.settings.last().unwrap(),
        &("remote.origin.url".into(), resolved.into())
    );
    git(
        root,
        &[
            "config",
            "url.https://example.invalid/other/.pushInsteadOf",
            "unit:repo",
        ],
    );
    assert!(check(root).is_err());
    git(root, &["config", "remote.origin.pushurl", "unit:repo.git"]);
    let explicit = check(root).unwrap();
    assert_ne!(first.version, explicit.version);
    assert!(first.settings == explicit.settings);
    git(root, &["config", "remote.origin.pushurl", resolved]);
    let direct = check(root).unwrap();
    assert_ne!(explicit.version, direct.version);
    assert!(explicit.settings == direct.settings);
    git(root, &["config", "remote.origin.url", resolved]);
    assert_ne!(direct.version, check(root).unwrap().version);
}

/// 同一主机的其他路径、同一地址重复配置和多行值均不得伪装成唯一仓库，错误不包含原值。
#[test]
fn rejects_distinct_multiple_and_multiline_urls() {
    let dir = sample();
    let root = &dir.path().join("local");
    let url = "https://example.invalid/private.git";
    git(root, &["config", "remote.origin.url", url]);
    for value in [
        "https://example.invalid/other.git",
        "private\nother",
        "private\r",
    ] {
        git(root, &["config", "remote.origin.pushurl", value]);
        let error = check(root).err().unwrap();
        assert!(
            !error.contains("private") && !error.contains("other") && !error.contains("example")
        );
    }
    git(root, &["config", "remote.origin.pushurl", url]);
    git(root, &["config", "--add", "remote.origin.pushurl", url]);
    assert!(check(root).is_err());
    git(root, &["config", "--unset-all", "remote.origin.pushurl"]);
    git(root, &["config", "--add", "remote.origin.url", url]);
    assert!(check(root).is_err());
}

/// 配置中的分支名不允许退化成选项、短名、符号引用、历史展开式或其他命名空间。
#[test]
fn validates_literal_local_and_full_destination_names() {
    let dir = sample();
    let root = &dir.path().join("local");
    for destination in [
        "",
        "main",
        "--all",
        "refs/tags/main",
        "refs/remotes/origin/main",
        "refs/heads/",
        "refs/heads/HEAD",
        "refs/heads/head/sub",
        "refs/heads/@",
        "refs/heads/@{-1}",
        "refs/heads/-force",
        "refs/heads/a//b",
        "refs/heads/a..b",
        "refs/heads/a.lock",
        "refs/heads/refs/heads/main",
        "refs/heads/main:other",
        "refs/heads/main\nother",
    ] {
        assert!(
            select(root, LOCAL, "origin", destination).is_err(),
            "{destination:?}"
        );
    }
    for name in ["--force", "HEAD", "refs/heads/main", "@{-1}"] {
        assert!(select(root, name, "origin", DESTINATION).is_err());
    }
    for remote in [
        ".",
        "--all",
        "ORIGIN",
        "not-configured",
        "origin\nother",
        PEER,
    ] {
        assert!(select(root, LOCAL, remote, DESTINATION).is_err());
    }
}

/// 正向映射必须唯一且包含目标，负向规则无论排在什么位置都能排除目标，星号可跨目录。
#[test]
fn requires_one_positive_mapping_and_honors_exact_and_pattern_exclusions() {
    let dir = sample();
    let root = &dir.path().join("local");
    let destination = "refs/heads/release/team/next-v2";
    let resolve = || select(root, LOCAL, "origin", destination);
    let pattern = "+refs/heads/release/*-v2:refs/remotes/origin/release/*-v2";
    git(
        root,
        &["config", "remote.origin.fetch", "^refs/heads/release/old*"],
    );
    git(root, &["config", "--add", "remote.origin.fetch", pattern]);
    let first = resolve().unwrap();
    assert_eq!(first.reference, "refs/remotes/origin/release/team/next-v2");
    assert!(check(root).is_err());
    for rule in [
        "^refs/heads/release/team/next-v2",
        "^refs/heads/release/*/next-v2",
        "^refs/heads/release/team/*",
        "+refs/heads/*:refs/remotes/origin/*",
        "+refs/heads/Release/*:refs/remotes/origin/Release/*",
        "refs/heads/release/team/next-v2:refs/remotes/origin/release/team/next-v2",
        pattern,
    ] {
        git(
            root,
            &["config", "--replace-all", "remote.origin.fetch", pattern],
        );
        git(root, &["config", "--add", "remote.origin.fetch", rule]);
        assert!(resolve().is_err(), "{rule}");
    }
    git(
        root,
        &["config", "--replace-all", "remote.origin.fetch", pattern],
    );
    assert_ne!(first.version, resolve().unwrap().version);
}

/// 获取允许缺省的全分支规则，推送需要显式映射。目标必须是所选远端下逐字同名的分支。
#[test]
fn rejects_missing_renamed_and_foreign_mappings() {
    let dir = sample();
    let root = &dir.path().join("local");
    git(root, &["config", "--unset-all", "remote.origin.fetch"]);
    assert!(check(root).is_err());
    for spec in [
        "^refs/heads/main",
        "refs/heads/main",
        "+refs/heads/main:refs/remotes/origin/Main",
        "+refs/heads/main:refs/remotes/ORIGIN/main",
        "+refs/heads/main:refs/heads/main",
        "+refs/heads/main:refs/remotes/other/main",
        "refs/heads/team:refs/remotes/origin/team",
        "++refs/heads/*:refs/remotes/origin/*",
        "+refs/heads/**:refs/remotes/origin/**",
    ] {
        git(root, &["config", "remote.origin.fetch", spec]);
        assert!(check(root).is_err(), "{spec}");
    }
    git(
        root,
        &[
            "config",
            "remote.origin.fetch",
            "refs/heads/main:refs/remotes/origin/main",
        ],
    );
    assert!(check(root).is_ok());
}

/// 验证当前分支的精确配置键和全局推送偏好，其他分支不参与判定。偏好变化需要重新确认。
#[test]
fn binds_push_preferences_and_allows_follow_tags_without_forwarding_it() {
    let dir = sample();
    let root = &dir.path().join("local");
    let mut version = check(root).unwrap().version;
    git(root, &["config", "branch.unrelated.pushRemote", "other"]);
    assert_eq!(check(root).unwrap().version, version);
    for (key, value) in [
        ("branch.开发/topic.v1.pushRemote", "origin"),
        ("remote.pushDefault", "origin"),
        ("push.default", "current"),
        ("push.followTags", "true"),
        ("remote.origin.mirror", "false"),
        ("protocol.file.allow", "always"),
        (
            "remote.origin.fetch",
            "refs/heads/main:refs/remotes/origin/main",
        ),
    ] {
        git(root, &["config", key, value]);
        let current = check(root).unwrap();
        assert_ne!(current.version, version, "{key}");
        assert_eq!(
            current.settings,
            [("remote.origin.url".into(), PEER.into())]
        );
        version = current.version;
    }
    for key in ["branch.开发/topic.v1.pushRemote", "remote.pushDefault"] {
        git(root, &["config", key, "other"]);
        assert!(check(root).is_err(), "{key}");
        git(root, &["config", key, "origin"]);
    }
}

/// 任意非空远端推送规则都可能增加、删除或强制更新分支。自定义传输程序与镜像也不可复用。
#[test]
fn refuses_custom_commands_mirrors_and_configured_push_refspecs() {
    let dir = sample();
    let root = &dir.path().join("local");
    for (key, value) in [
        ("remote.origin.push", "refs/heads/main:refs/heads/main"),
        ("remote.origin.push", "+refs/heads/*:refs/heads/*"),
        ("remote.origin.push", ":refs/heads/main"),
        ("remote.origin.mirror", "yes"),
        ("remote.origin.promisor", "true"),
        ("remote.origin.receivepack", "private-command"),
        ("remote.origin.uploadpack", "private-command"),
        ("remote.origin.vcs", "private-command"),
        ("remotes.origin", "origin backup"),
    ] {
        git(root, &["config", key, value]);
        assert!(
            !check(root).err().unwrap().contains("private-command"),
            "{key}"
        );
        git(root, &["config", "--unset", key]);
    }
}

/// 名称近似的独立远端可共存，大小写别名、层级交叉及其他远端抢占跟踪引用时拒绝推送。
#[test]
fn protects_the_tracking_namespace_from_other_remotes() {
    let dir = sample();
    let root = &dir.path().join("local");
    git(root, &["remote", "add", "origin-backup", PEER]);
    let primary = check(root).unwrap();
    let backup = select(root, LOCAL, "origin-backup", DESTINATION).unwrap();
    assert_ne!(primary.version, backup.version);
    for key in [
        "remote.Origin.url",
        "remote.origin/team.url",
        "remote.Origin.pushurl",
        "remote.origin/team.pushurl",
    ] {
        git(root, &["config", key, PEER]);
        assert!(check(root).is_err());
        git(root, &["config", "--unset", key]);
    }
    for rule in [
        "+refs/heads/*:refs/remotes/ORIGIN/*",
        "+refs/heads/*:refs/remotes/*",
        "refs/heads/main:refs/remotes/origin",
        "refs/heads/other:refs/remotes/origin/main",
    ] {
        git(root, &["config", "remote.origin-backup.fetch", rule]);
        assert!(check(root).is_err(), "{rule}");
    }
}

/// 命名空间本身的大小写也可能冲突，尤其是首次发布时 Git 可能沿用磁盘中的错误目录名。
#[test]
fn rejects_a_mis_cased_remote_namespace_before_first_publication() {
    let dir = sample();
    let root = &dir.path().join("local");
    git(root, &["commit", "--allow-empty", "-m", "本地起点"]);
    git(
        root,
        &["update-ref", "refs/Remotes/origin/team/old", "HEAD"],
    );
    assert!(check(root).is_err());
}

/// 使用真实引用验证大小写、父子冲突和悬空符号别名，正常的远端默认分支指针不应误报。
#[test]
fn rejects_ambiguous_and_dangling_refs_but_accepts_a_normal_remote_head() {
    let dir = sample();
    let root = &dir.path().join("local");
    git(root, &["commit", "--allow-empty", "-m", "本地起点"]);
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    assert!(check(root).is_ok());
    git(
        root,
        &["update-ref", "refs/remotes/origin/team/child", "HEAD"],
    );
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/missing",
            "refs/heads/missing",
        ],
    );
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/indirect",
            "refs/heads/开发/topic.v1",
        ],
    );
    for destination in [
        "refs/heads/MAIN",
        "refs/heads/main/sub",
        "refs/heads/team",
        "refs/heads/Team/other",
        "refs/heads/missing",
        "refs/heads/indirect",
    ] {
        assert!(
            select(root, LOCAL, "origin", destination).is_err(),
            "{destination}"
        );
    }
    git(
        root,
        &[
            "symbolic-ref",
            "refs/heads/alias",
            "refs/heads/开发/topic.v1",
        ],
    );
    assert!(select(root, "alias", "origin", DESTINATION).is_err());
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/other/alias",
            "refs/remotes/origin/main",
        ],
    );
    assert!(check(root).is_err());
}

/// 连接参数只在进程内保留。敏感的用户名、路径、查询串、片段和钩子位置不得进入展示字段。
#[test]
fn exposes_only_the_host_and_carries_effective_http_settings() {
    let dir = sample();
    let root = &dir.path().join("local");
    let url = "https://sample@example.invalid:8443/private.git?hidden#fragment";
    git(root, &["config", "remote.origin.url", url]);
    git(root, &["config", "core.hooksPath", "hidden-hooks"]);
    let before = check(root).unwrap();
    for (key, value) in [
        ("http.extraHeader", "X-Sample: value"),
        ("credential.useHttpPath", "true"),
        ("remote.origin.proxy", "http://proxy.invalid:8080"),
    ] {
        git(root, &["config", key, value]);
    }
    let selected = check(root).unwrap();
    assert_eq!(selected.protocol, "https");
    assert_eq!(selected.endpoint, "HTTPS · example.invalid:8443");
    assert_ne!(selected.version, before.version);
    assert!(selected.version.bytes().all(|b| b.is_ascii_hexdigit()));
    for key in [
        "http.extraheader",
        "credential.usehttppath",
        "remote.origin.proxy",
    ] {
        assert!(selected.settings.iter().any(|(name, _)| name == key));
    }
    assert!(selected
        .settings
        .iter()
        .all(|(key, _)| key.starts_with("http.")
            || key.starts_with("credential.")
            || matches!(
                key.as_str(),
                "remote.origin.url" | "remote.origin.proxy" | "remote.origin.proxyauthmethod"
            )));
    assert_eq!(
        selected.settings.last().unwrap(),
        &("remote.origin.url".into(), url.into())
    );
}

/// 协议策略按具体协议优先于默认值处理。未知协议、远端助手和自定义 SSH 程序一律不启动。
#[test]
fn honors_transport_policies_and_rejects_helpers_before_any_io() {
    let dir = sample();
    let root = &dir.path().join("local");
    for url in [
        "ext::private",
        "custom://private",
        "https:///private/path",
        "https://\\private/path",
        "https://user@",
        "-private",
        "private\npath",
    ] {
        git(root, &["config", "remote.origin.url", url]);
        assert!(!check(root).err().unwrap().contains("private"));
    }
    git(
        root,
        &[
            "config",
            "remote.origin.url",
            "user@example.invalid:private.git",
        ],
    );
    git(root, &["config", "protocol.allow", "never"]);
    assert!(check(root).is_err());
    git(root, &["config", "protocol.ssh.allow", "always"]);
    assert_eq!(check(root).unwrap().endpoint, "SSH · example.invalid");
    for (key, value) in [
        ("core.sshCommand", "private-command"),
        ("ssh.variant", "plink"),
        ("protocol.ssh.allow", "never"),
    ] {
        git(root, &["config", key, value]);
        assert!(!check(root).err().unwrap().contains("private"));
        git(root, &["config", "--unset", key]);
    }
}
