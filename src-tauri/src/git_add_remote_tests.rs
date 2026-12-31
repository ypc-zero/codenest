//! 仅在各自的临时目录初始化真实工作树和裸仓库。网络地址使用保留测试域名，
//! 所有样本命令均禁用传输、外部模板、用户身份、签名和钩子。

use super::*;
use crate::git::{fetch, push, repository, transport};
use tempfile::TempDir;

/// 统一使用无真实凭据的测试地址，私有路径只允许出现在样本仓库的公共配置中。
pub(super) const URL: &str = "https://example.invalid/私有项目/仓库.git";

/// 仅在传入的临时目录构造和查询样本，失败时不打印命令参数、输出或原始诊断。
pub(super) fn git(root: &Path, args: &[&str]) -> String {
    let result = transport::isolated(root)
        .args([
            "-c",
            "user.name=远端测试",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/empty-hooks",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "构造或读取临时 Git 样本失败");
    String::from_utf8(result.stdout)
        .unwrap()
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

/// 每个样本独占一个包含中文和空格的目录，创建固定名称的未诞生分支。
pub(super) fn sample() -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix("codenest-远端 ")
        .tempdir()
        .unwrap();
    git(dir.path(), &["init", "--template=", "-b", "main"]);
    dir
}

/// 从真实状态查询取得工作台使用的确认基线。
pub(super) fn expected(root: &Path) -> String {
    repository(root).unwrap().write_token
}

/// 比较主工作树共享配置的原始字节，避免只看 Git 解析结果漏掉注释等内容变化。
pub(super) fn config(root: &Path) -> Vec<u8> {
    fs::read(root.join(".git/config")).unwrap()
}

/// 从同一工作树完成两阶段确认，供不同分支和地址形式验证成功结果。
fn add(root: &Path, remote: &str, address: &str) -> Preview {
    let expected = expected(root);
    let view = preview(root, &expected, remote, address).unwrap();
    assert_eq!(
        apply(root, &expected, remote, address, &view.token),
        Ok(None)
    );
    view
}

/// 初始化后无需首次提交。确认只包含五个约定字段，不生成索引、上游、跟踪引用或传输痕迹。
#[test]
fn unborn_preview_is_redacted_and_only_appends_the_confirmed_pair() {
    let dir = sample();
    let root = dir.path();
    let mut original = config(root);
    original.extend_from_slice(b"# keep this comment without a newline");
    fs::write(root.join(".git/config"), &original).unwrap();
    let head = fs::read(root.join(".git/HEAD")).unwrap();
    let expected = expected(root);
    let view = preview(root, &expected, "origin", URL).unwrap();
    assert_eq!(config(root), original);
    assert!(!root.join(".git/config.lock").exists());
    assert_eq!(
        view.token,
        preview(root, &expected, "origin", URL).unwrap().token
    );
    let payload = serde_json::to_value(&view).unwrap();
    assert_eq!(
        payload,
        serde_json::json!({
            "root": git(root, &["rev-parse", "--show-toplevel"]),
            "remote": "origin",
            "endpoint": "HTTPS · example.invalid",
            "fetchSpec": "+refs/heads/*:refs/remotes/origin/*",
            "token": view.token
        })
    );
    assert!(!payload.to_string().contains("私有项目"));
    assert_eq!(apply(root, &expected, "origin", URL, &view.token), Ok(None));
    let saved = config(root);
    assert!(saved.starts_with(&original));
    assert_eq!(
        git(root, &["config", "--get-all", "remote.origin.url"]),
        URL
    );
    assert_eq!(
        git(root, &["config", "--get-all", "remote.origin.fetch"]),
        view.fetch_spec
    );
    assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), head);
    for file in ["config.lock", "index", "FETCH_HEAD", "refs/remotes/origin"] {
        assert!(!root.join(".git").join(file).exists());
    }
    let tracking = tracking::read(root).unwrap();
    assert_eq!(tracking.state, "unborn");
    assert_eq!(tracking.remotes, ["origin"]);
    assert!(tracking.upstream.is_none());
    assert!(apply(root, &expected, "origin", URL, &view.token).is_err());
    assert_eq!(config(root), saved);
}

/// 真实本机裸仓路径含空格、中文、分号、井号及 Windows 分隔符。只做首次发布和获取
/// 的离线预览，确认新配置可直接复用，同时两个仓库的引用和索引原封不动。
#[test]
fn local_path_round_trips_and_supports_first_publication_without_an_upstream() {
    let dir = sample();
    let root = dir.path();
    let bare = tempfile::Builder::new()
        .prefix("上游 #项目; + ")
        .tempdir()
        .unwrap();
    git(
        bare.path(),
        &["init", "--bare", "--template=", "-b", "main"],
    );
    let address = bare.path().to_str().unwrap();
    let foreign = fs::read(bare.path().join("config")).unwrap();
    git(root, &["commit", "--allow-empty", "-m", "尚未发布"]);
    let head = git(root, &["show-ref"]);
    let child = root.join("子项目");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("草稿"), "本地内容").unwrap();
    git(root, &["add", "."]);
    let index = fs::read(root.join(".git/index")).unwrap();
    let view = add(&child, "团队-2", address);
    assert_eq!(view.endpoint, "文件仓库（路径已隐藏）");
    assert!(!serde_json::to_string(&view).unwrap().contains("上游 #项目"));
    assert_eq!(
        git(root, &["config", "--get-all", "remote.团队-2.url"]),
        address
    );
    let expected = expected(&child);
    let publication = push::publication_preview(&child, &expected, "团队-2").unwrap();
    assert!(publication.token.is_some() && publication.blocked_reason.is_none());
    assert_eq!(publication.upstream, "团队-2/main");
    assert_eq!(
        fetch::preview(&child, "团队-2", &expected)
            .unwrap()
            .endpoint,
        view.endpoint
    );
    assert_eq!(tracking::read(root).unwrap().state, "none");
    assert_eq!(git(root, &["show-ref"]), head);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(bare.path().join("config")).unwrap(), foreign);
    assert!(git(bare.path(), &["for-each-ref"]).is_empty());
    assert!(!root.join(".git/FETCH_HEAD").exists());
}

/// 普通分支已有真实的本地上游映射。添加第二个远端以及分离 HEAD 后继续添加，
/// 均不可改变原有分支、远端、跟踪引用和未提交文件，特殊字符必须逐字读回。
#[test]
fn independent_remotes_preserve_existing_tracking_and_detached_head() {
    let dir = sample();
    let root = dir.path();
    git(root, &["commit", "--allow-empty", "-m", "已有提交"]);
    git(root, &["remote", "add", "origin", URL]);
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(root, &["branch", "--set-upstream-to=origin/main", "main"]);
    let original = config(root);
    let refs = git(root, &["show-ref"]);
    let ssh = "ssh://private.user@example.invalid:2222/隐藏/甲%20乙;\"项目\".git";
    let view = add(root, "team-2", ssh);
    assert_eq!(view.endpoint, "SSH · example.invalid:2222");
    let serialized = serde_json::to_string(&view).unwrap();
    assert!(!serialized.contains("private.user") && !serialized.contains("隐藏"));
    assert_eq!(git(root, &["config", "remote.team-2.url"]), ssh);
    assert_eq!(
        git(root, &["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        "refs/remotes/origin/main"
    );
    git(root, &["switch", "--detach", "HEAD"]);
    let head = fs::read(root.join(".git/HEAD")).unwrap();
    fs::write(root.join("草稿"), "未暂存").unwrap();
    let scp = "owner@host.invalid:组/路径+'样本'.git";
    assert_eq!(add(root, "备用", scp).endpoint, "SSH · host.invalid");
    assert_eq!(git(root, &["config", "remote.备用.url"]), scp);
    assert_eq!(fs::read(root.join(".git/HEAD")).unwrap(), head);
    assert_eq!(git(root, &["show-ref"]), refs);
    assert_eq!(fs::read_to_string(root.join("草稿")).unwrap(), "未暂存");
    assert!(config(root).starts_with(&original));
    let tracking = tracking::read(root).unwrap();
    assert_eq!(tracking.state, "detached");
    assert_eq!(tracking.remotes, ["origin", "team-2", "备用"]);
}

/// 只允许明确的单级远端名称，覆盖占位符、保留引用、设备名、相似字形和配置节注入。
#[test]
fn names_are_single_unambiguous_components() {
    for name in [
        "origin",
        "team-2",
        "中文",
        "研发_2",
        "_备份.1-new",
        "备份_2.a-b",
        "A",
        "7",
    ] {
        assert_eq!(validate_name(name), Ok(()));
    }
    for name in [
        "",
        ".",
        "..",
        ".git",
        "a.lock",
        "a.LOCK",
        "a..b",
        ".hidden",
        "@",
        "HEAD",
        "Head",
        "fetch_head",
        "MERGE_HEAD",
        "refs",
        "remotes",
        "pushDefault",
        "NUL",
        "ghp_sample",
        "glpat-sample",
        "lpt2",
        "--all",
        "-f",
        "_",
        "a/b",
        "a\\b",
        " origin",
        "origin ",
        "a b",
        "a:b",
        "user@host",
        "a\n[remote \"b\"]",
        "x\0y",
        "o\u{200b}rigin",
        "a\u{202e}b",
        "оrigin",
        "ｏｒｉｇｉｎ",
        "🙂",
        "a#b",
        "a*b",
        &"a".repeat(256),
    ] {
        assert_eq!(validate_name(name).unwrap_err(), NAME);
    }
}

/// 普通目录、工作树子目录和来源原地重建都不能沿用曾经核实过的本机地址。
#[test]
fn local_sources_require_a_real_root_and_bind_its_git_directory() {
    let dir = sample();
    let root = dir.path();
    let before = config(root);
    let stamp = expected(root);
    let source = sample();
    let child = source.path().join("子目录");
    fs::create_dir(&child).unwrap();
    let plain = tempfile::tempdir().unwrap();
    for path in [&child, plain.path()] {
        assert_eq!(
            preview(root, &stamp, "backup", path.to_str().unwrap()).unwrap_err(),
            LOCAL
        );
    }
    let address = source.path().to_str().unwrap();
    let view = preview(root, &stamp, "backup", address).unwrap();
    fs::rename(source.path().join(".git"), source.path().join("原仓库")).unwrap();
    git(source.path(), &["init", "--template=", "-b", "main"]);
    assert!(apply(root, &stamp, "backup", address, &view.token).is_err());
    assert_eq!(config(root), before);
    assert!(!root.join(".git/config.lock").exists());
}

/// 桌面端与命令行对含点、中文和下划线的名称必须形成相同的远端名及唯一获取规则。
#[test]
fn a_mixed_remote_name_round_trips_and_can_be_used_for_fetch() {
    let dir = sample();
    let root = dir.path();
    let name = "_备份.1-new";
    let view = add(root, name, URL);
    assert_eq!(git(root, &["remote"]), name);
    assert_eq!(git(root, &["remote", "get-url", "--all", name]), URL);
    assert_eq!(
        view.fetch_spec,
        format!("+refs/heads/*:refs/remotes/{name}/*")
    );
    assert!(fetch::preview(root, name, &expected(root)).is_ok());
}

/// 误贴凭据、地址重写助手、转义注入、共享目录及当前仓库本身都必须在创建锁前被拒绝。
#[test]
fn rejects_credentials_unsafe_forms_and_self_without_echoing_input() {
    let dir = sample();
    let root = dir.path();
    let before = config(root);
    let expected = expected(root);
    let admin = root.join(".git");
    for address in [
        "https://user:sample@example.invalid/私有项目",
        "http://user@example.invalid/私有项目",
        "ssh://git:sample@example.invalid/私有项目",
        "ssh://ghp_sample@example.invalid/私有项目",
        "https://example.invalid/私有项目/%67hp_sample",
        "https://example.invalid/私有项目/password%3Dsample",
        "git@example.invalid:私有项目/glpat-sample",
        "https://example.invalid/私有项目?token=sample",
        "git@example.invalid:私有项目#片段",
        "https://example.invalid/私有项目%0a伪造",
        "ssh://example.invalid/私有项目\n[remote \"伪造\"]",
        "ext::helper",
        "file:///tmp/sample",
        "../sample",
        "//example.invalid/share",
    ] {
        assert_eq!(
            preview(root, &expected, "origin", address).unwrap_err(),
            if Path::new(address).is_absolute() {
                LOCAL
            } else {
                ADDRESS
            }
        );
    }
    for path in [root, admin.as_path()] {
        assert_eq!(
            preview(root, &expected, "origin", path.to_str().unwrap()).unwrap_err(),
            LOCAL
        );
    }
    assert_eq!(config(root), before);
    assert!(!root.join(".git/config.lock").exists());
}

/// 同一来源中的残留键、层级和大小写变体都可能绕过只列 URL 的检查。
/// 用真实包含文件逐项替换，确保调用方不会改写配置来源或向错误消息拼接私有值。
#[test]
fn included_residual_settings_and_mappings_reserve_the_namespace() {
    let dir = sample();
    let root = dir.path();
    let included = root.join(".git/fixture.inc");
    git(root, &["config", "include.path", "fixture.inc"]);
    let original = config(root);
    let expected = expected(root);
    for definition in [
        "[remote \"Origin\"]\n url = https://example.invalid/existing",
        "[remote \"ORIGIN/child\"]\n pushurl = private",
        "[remote \"origin\"]\n proxy =",
        "[remote \"origin\"]\n mirror",
        "[remotes]\n origin = group",
        "[remotes]\n group = other Origin",
        "[remote]\n pushDefault = Origin",
        "[branch \"旧.分支\"]\n remote = Origin",
        "[branch \"已删除\"]\n pushRemote = origin",
        "[branch \"旧分支\"]\n merge = refs/heads/main",
        "[branch \"旧分支\"]\n remote = other\n remote =\n merge = refs/heads/main",
        "[branch \"本地\"]\n remote = .\n merge = refs/remotes/origin/main",
        "[remote \"other\"]\n fetch = +refs/heads/*:refs/remotes/Origin/*",
        "[remote \"other\"]\n fetch = +refs/heads/*:remotes/origin/*",
        "[remote \"other\"]\n fetch = refs/heads/main:refs/remotes/origin",
        "[remote \"other\"]\n fetch = +refs/heads/*:refs/remotes/orig*",
        "[remote \"other\"]\n fetch = +refs/*:refs/*",
    ] {
        fs::write(&included, definition).unwrap();
        assert_eq!(
            preview(root, &expected, "origin", URL).unwrap_err(),
            CONFLICT
        );
        assert_eq!(fs::read_to_string(&included).unwrap(), definition);
    }
    assert_eq!(config(root), original);
    assert!(!root.join(".git/config.lock").exists());
}

/// Git 的地址重写可分别影响获取和推送。条件包含如果因本次 URL 生效也必须在写入前发现，
/// 不匹配的地址和条件则不应导致普通远端被拒绝。
#[test]
fn rejects_rewrites_and_newly_activated_conditional_settings() {
    let dir = sample();
    let root = dir.path();
    let rules = root.join(".git/rules.inc");
    let nested = root.join(".git/conditional.inc");
    git(root, &["config", "include.path", "rules.inc"]);
    let expected = expected(root);
    let before = config(root);
    for key in ["insteadOf", "pushInsteadOf"] {
        let item =
            format!("[url \"ssh://hidden.invalid/secret/\"]\n {key} = https://example.invalid/");
        fs::write(&rules, &item).unwrap();
        assert_eq!(
            preview(root, &expected, "origin", URL).unwrap_err(),
            REWRITE
        );
        assert_eq!(fs::read_to_string(&rules).unwrap(), item);
    }
    fs::write(
        &nested,
        "[branch \"旧分支\"]\n remote = origin\n merge = refs/heads/main\n",
    )
    .unwrap();
    fs::write(&rules,
        "[includeIf \"hasconfig:remote.*.url:https://example.invalid/**\"]\n path = conditional.inc\n"
    ).unwrap();
    assert_eq!(
        preview(root, &expected, "origin", URL).unwrap_err(),
        REWRITE
    );
    assert_eq!(config(root), before);
    let other = "http://example.invalid:8080/另一个仓库.git";
    assert_eq!(
        add(root, "origin", other).endpoint,
        "HTTP · example.invalid:8080"
    );
    assert_eq!(git(root, &["config", "remote.origin.url"]), other);
}

/// Git for Windows 2.56.1 会拒绝 229 个 UTF-8 字节的绝对 GIT_DIR，即使它远未达到
/// Windows 路径长度限制。普通仓库和关联工作树都要从预览走到持锁安装和读回。
#[test]
fn long_chinese_admin_paths_preserve_conditional_includes() {
    let dir = tempfile::tempdir().unwrap();
    // 每个汉字占三个 UTF-8 字节。按临时目录长度补齐，给 Windows 上的对象文件名留出空间。
    let base = dir.path().join(".git").as_os_str().len();
    let root = dir
        .path()
        .join("仓".repeat(229usize.saturating_sub(base) / 3 + 1));
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "--template=", "-b", "main"]);
    let admin = root.join(".git");
    assert!(admin.as_os_str().len() >= 229);
    fs::write(
        admin.join("reserved.inc"),
        "[remote \"origin\"]\n proxy = reserved\n",
    )
    .unwrap();
    // 支持 worktree 条件的 Git 若把管理目录误当成工作树，就会意外启用同名配置。
    git(
        &root,
        &["config", "includeIf.worktree:**/.git.path", "reserved.inc"],
    );
    add(&root, "origin", URL);

    // 将检出目录放在同级，避免 Git 自身在 worktree add 时向子进程传递过长的路径。
    // 关联工作树的管理目录仍在长路径下，主工作树预览必须核对仅对关联工作树生效的配置。
    git(&root, &["commit", "--allow-empty", "-m", "公共提交"]);
    let linked = dir.path().join("linked");
    git(
        &root,
        &["worktree", "add", "-b", "other", linked.to_str().unwrap()],
    );
    git(
        &root,
        &[
            "config",
            "includeIf.gitdir:./worktrees/linked.path",
            "linked.inc",
        ],
    );
    let included = admin.join("linked.inc");
    fs::write(&included, "[remote \"backup\"]\n proxy = reserved\n").unwrap();
    let stamp = expected(&root);
    let original = config(&root);
    assert_eq!(preview(&root, &stamp, "backup", URL).unwrap_err(), CONFLICT);
    let view = preview(&root, &stamp, "team", URL).unwrap();
    fs::write(&included, "[remote \"backup\"]\n proxy = changed\n").unwrap();
    assert_eq!(
        apply(&root, &stamp, "team", URL, &view.token).unwrap_err(),
        CHANGED
    );
    assert_eq!(config(&root), original);
    assert!(!admin.join("config.lock").exists());
    add(&linked, "team", URL);
    assert_eq!(
        git(
            &root,
            &["config", "--local", "--get-all", "remote.team.url"]
        ),
        URL
    );
}

/// 没有显式 core.worktree 时，Git 依靠工作树实际检出位置匹配条件包含。
/// 从任意一棵树新增公共远端，都必须发现只在另一棵树生效的同名记录和预览后变化。
#[test]
fn implicit_checkout_conditions_follow_each_worktree_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("主项目");
    let peer = dir.path().join("子项目");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "--template=", "-b", "main"]);
    git(&root, &["commit", "--allow-empty", "-m", "公共提交"]);
    git(
        &root,
        &[
            "-c",
            "worktree.useRelativePaths=true",
            "worktree",
            "add",
            "-b",
            "other",
            peer.to_str().unwrap(),
        ],
    );
    for (pattern, name) in [("主项目", "home"), ("子项目", "peer")] {
        let path = format!("{name}.inc");
        git(
            &root,
            &[
                "config",
                &format!("includeIf.worktree:**/{pattern}.path"),
                &path,
            ],
        );
        fs::write(
            root.join(".git").join(path),
            format!("[remote \"{name}\"]\n proxy = reserved\n"),
        )
        .unwrap();
    }
    let prior = config(&root);
    for (selected, other, name) in [(&root, &peer, "peer"), (&peer, &root, "home")] {
        let key = format!("remote.{name}.proxy");
        let listed = |root: &Path| {
            git(root, &["config", "--includes", "--name-only", "--list"])
                .lines()
                .any(|entry| entry == key)
        };
        assert!(!listed(selected));
        // 旧版 Git 不支持 worktree 条件，预览结果应随本机 Git 的实际解析而定。
        let enabled = listed(other);
        let stamp = expected(selected);
        assert_eq!(
            preview(selected, &stamp, name, URL).err().as_deref(),
            enabled.then_some(CONFLICT)
        );
        if enabled {
            let view = preview(selected, &stamp, "team", URL).unwrap();
            fs::write(
                root.join(".git").join(format!("{name}.inc")),
                format!("[remote \"{name}\"]\n proxy = changed\n"),
            )
            .unwrap();
            assert_eq!(
                apply(selected, &stamp, "team", URL, &view.token).unwrap_err(),
                CHANGED
            );
            assert_eq!(config(&root), prior);
            assert!(!root.join(".git/config.lock").exists());
        }
    }
    add(&peer, "team", URL);
}

/// 独立管理目录没有可反查的主检出位置。仅当配置真的依赖该位置时才阻止从关联工作树添加。
#[test]
fn separate_admin_requires_main_checkout_only_for_worktree_conditions() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("主仓");
    let admin = dir.path().join("独立仓库配置");
    let peer = dir.path().join("副本");
    fs::create_dir(&main).unwrap();
    git(
        &main,
        &[
            "init",
            "--template=",
            "-b",
            "main",
            "--separate-git-dir",
            admin.to_str().unwrap(),
        ],
    );
    git(&main, &["commit", "--allow-empty", "-m", "公共提交"]);
    git(
        &main,
        &["worktree", "add", "-b", "peer", peer.to_str().unwrap()],
    );
    add(&peer, "origin", URL);
    git(
        &main,
        &["config", "includeIf.worktree/i:**/主仓.path", "main.inc"],
    );
    let before = fs::read(admin.join("config")).unwrap();
    assert_eq!(
        preview(&peer, &expected(&peer), "team", URL).unwrap_err(),
        CONFIG
    );
    assert_eq!(fs::read(admin.join("config")).unwrap(), before);
    add(&main, "team", URL);
}

/// 预览后移动另一棵树会改变条件配置的上下文。丢失或损坏的反向指针不能回退到本工作树。
#[test]
fn moved_or_malformed_peer_cannot_reuse_preview() {
    let dir = sample();
    let root = dir.path();
    let peer = root.join("peer");
    let next = root.join("移入");
    git(root, &["commit", "--allow-empty", "-m", "公共提交"]);
    git(
        root,
        &["worktree", "add", "-b", "other", peer.to_str().unwrap()],
    );
    let stamp = expected(root);
    let view = preview(root, &stamp, "team", URL).unwrap();
    let before = config(root);
    git(
        root,
        &[
            "worktree",
            "move",
            peer.to_str().unwrap(),
            next.to_str().unwrap(),
        ],
    );
    assert_eq!(
        apply(root, &stamp, "team", URL, &view.token).unwrap_err(),
        CHANGED
    );
    let pointer = Location::discover(&next).unwrap().git_dir.join("gitdir");
    fs::write(&pointer, "缺失结束标记\n").unwrap();
    assert_eq!(preview(root, &stamp, "team", URL).unwrap_err(), CONFIG);
    fs::write(
        &pointer,
        "a".repeat(super::super::ERROR_LIMIT + 1) + "/.git\n",
    )
    .unwrap();
    assert_eq!(preview(root, &stamp, "team", URL).unwrap_err(), CONFIG);
    assert_eq!(config(root), before);
    assert!(!root.join(".git/config.lock").exists());
}

/// 关联工作树必须使用自己的写入令牌。添加前检查两棵树各自生效的设置，
/// 写入位置始终是公共配置，并且不得回指共享同一仓库的任一工作树。
#[test]
fn linked_worktree_checks_both_scopes_and_writes_only_the_shared_config() {
    let dir = sample();
    let root = dir.path();
    git(root, &["commit", "--allow-empty", "-m", "公共提交"]);
    git(root, &["config", "extensions.worktreeConfig", "true"]);
    let linked = root.join("关联树");
    git(
        root,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    );
    git(
        root,
        &["config", "--worktree", "remote.Shared.proxy", "private"],
    );
    git(
        &linked,
        &["config", "--worktree", "remote.Local.pushurl", "private"],
    );
    // 显式指定关联工作树的检出位置。即使从主工作树发起预检，也不能用主目录覆盖它。
    let checkout = git(&linked, &["rev-parse", "--show-toplevel"]);
    git(
        &linked,
        &["config", "--worktree", "core.worktree", &checkout],
    );
    git(
        root,
        &[
            "config",
            "includeIf.worktree:**/关联树.path",
            "checkout.inc",
        ],
    );
    fs::write(
        root.join(".git/checkout.inc"),
        "[remote \"guarded\"]\n proxy = reserved\n",
    )
    .unwrap();
    // 旧版 Git 不认识 worktree 条件，按本机 Git 在关联工作树实际启用的键核对。
    let keys = git(&linked, &["config", "--includes", "--name-only", "--list"]);
    let primary = expected(root);
    let other = expected(&linked);
    let admin = Location::discover(&linked).unwrap().git_dir;
    let original = config(root);
    let main_config = fs::read(root.join(".git/config.worktree")).unwrap();
    let other_config = fs::read(admin.join("config.worktree")).unwrap();
    assert_eq!(
        preview(&linked, &primary, "origin", URL).unwrap_err(),
        CHANGED
    );
    assert_eq!(
        preview(&linked, &other, "shared", URL).unwrap_err(),
        CONFLICT
    );
    assert_eq!(preview(root, &primary, "local", URL).unwrap_err(), CONFLICT);
    assert_eq!(
        preview(root, &primary, "guarded", URL).err().as_deref(),
        keys.lines()
            .any(|key| key == "remote.guarded.proxy")
            .then_some(CONFLICT)
    );
    assert_eq!(
        preview(&linked, &other, "origin", root.to_str().unwrap()).unwrap_err(),
        LOCAL
    );
    assert_eq!(
        preview(root, &primary, "origin", linked.to_str().unwrap()).unwrap_err(),
        LOCAL
    );
    assert_eq!(config(root), original);
    let view = add(&linked, "origin", URL);
    assert_eq!(view.root, git(&linked, &["rev-parse", "--show-toplevel"]));
    assert!(config(root).starts_with(&original));
    assert_eq!(
        fs::read(root.join(".git/config.worktree")).unwrap(),
        main_config
    );
    assert_eq!(
        fs::read(admin.join("config.worktree")).unwrap(),
        other_config
    );
    assert!(!admin.join("config").exists());
    for tree in [root, linked.as_path()] {
        assert_eq!(
            git(tree, &["config", "--get-all", "remote.origin.url"]),
            URL
        );
        assert_eq!(tracking::read(tree).unwrap().state, "none");
    }
}

/// 远端列表只覆盖有效 URL。即使没有可见的远端，打包跟踪引用、悬空别名和旧式定义仍占用名称。
#[test]
fn packed_refs_dangling_aliases_and_legacy_files_block_reuse() {
    let dir = sample();
    let root = dir.path();
    git(root, &["commit", "--allow-empty", "-m", "旧跟踪引用"]);
    git(root, &["update-ref", "refs/remotes/Packed/main", "HEAD"]);
    git(root, &["pack-refs", "--all", "--prune"]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/Orphan/HEAD",
            "refs/remotes/Orphan/missing",
        ],
    );
    for (directory, name) in [("remotes", "Old"), ("branches", "Previous")] {
        let path = root.join(".git").join(directory);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(name), "保持原文").unwrap();
    }
    let expected = expected(root);
    let original = config(root);
    assert!(tracking::read(root).unwrap().remotes.is_empty());
    for name in ["packed", "orphan", "old", "previous"] {
        assert_eq!(preview(root, &expected, name, URL).unwrap_err(), CONFLICT);
    }
    assert!(preview(root, &expected, "packed-2", URL).is_ok());
    assert_eq!(config(root), original);
    assert_eq!(
        fs::read_to_string(root.join(".git/remotes/Old")).unwrap(),
        "保持原文"
    );
}

/// 地址和名称、选中项目、暂存版本以及未改变配置语义的注释都属于确认边界。
/// 用同一主机的另一条路径替换输入时，脱敏摘要虽相同也不能复用令牌。
#[test]
fn stale_input_root_index_and_raw_config_never_authorize_a_write() {
    let dir = sample();
    let root = dir.path();
    let child = root.join("子项目");
    fs::create_dir(&child).unwrap();
    let baseline = expected(root);
    let view = preview(root, &baseline, "origin", URL).unwrap();
    let different = "https://example.invalid/私有项目/另一个仓库.git";
    for (project, remote, address) in [
        (root, "origin", different),
        (root, "other", URL),
        (child.as_path(), "origin", URL),
    ] {
        assert_eq!(
            apply(project, &baseline, remote, address, &view.token).unwrap_err(),
            CHANGED
        );
    }
    let mut changed = config(root);
    changed.extend_from_slice(b"\n# external change\n");
    fs::write(root.join(".git/config"), &changed).unwrap();
    assert_eq!(
        apply(root, &baseline, "origin", URL, &view.token).unwrap_err(),
        CHANGED
    );
    let view = preview(root, &baseline, "origin", URL).unwrap();
    fs::write(child.join("新文件"), "已暂存").unwrap();
    git(root, &["add", "."]);
    assert_eq!(
        apply(root, &baseline, "origin", URL, &view.token).unwrap_err(),
        CHANGED
    );
    assert_eq!(
        apply(root, &expected(root), "origin", URL, &view.token).unwrap_err(),
        CHANGED
    );
    assert_eq!(config(root), changed);
    assert!(!root.join(".git/config.lock").exists());
}

/// 引用或包含文件单独变化时，当前分支的工作台令牌和公共配置原文可以保持不变。
/// 新增远端必须另行绑定这些状态，不能只依赖工作台令牌。
#[test]
fn changed_refs_or_external_settings_invalidate_confirmation() {
    let dir = sample();
    let root = dir.path();
    git(root, &["commit", "--allow-empty", "-m", "提交"]);
    let outside = root.join(".git/fixture.inc");
    fs::write(&outside, "[remote \"other\"]\n url = private\n").unwrap();
    git(root, &["config", "include.path", "fixture.inc"]);
    let original = config(root);
    let baseline = expected(root);
    let view = preview(root, &baseline, "origin", URL).unwrap();
    git(root, &["branch", "另一分支"]);
    assert_eq!(expected(root), baseline);
    assert_eq!(
        apply(root, &baseline, "origin", URL, &view.token).unwrap_err(),
        CHANGED
    );
    let view = preview(root, &baseline, "origin", URL).unwrap();
    let replacement = "[remote \"other\"]\n url = other-private\n";
    fs::write(&outside, replacement).unwrap();
    assert_eq!(expected(root), baseline);
    assert_eq!(
        apply(root, &baseline, "origin", URL, &view.token).unwrap_err(),
        CHANGED
    );
    assert_eq!(fs::read_to_string(outside).unwrap(), replacement);
    assert_eq!(config(root), original);
}

/// 应用级互斥和其他 Git 客户端的锁分别生效，预览和确认均不得删除、截断或接管外部锁。
#[test]
fn honors_other_writers_and_preserves_external_config_locks() {
    let dir = sample();
    let root = dir.path();
    let admin = root.join(".git");
    let expected = expected(root);
    let original = config(root);
    let view = preview(root, &expected, "origin", URL).unwrap();
    let guard = WriteGuard::worktree(&admin).unwrap();
    assert!(apply(root, &expected, "origin", URL, &view.token).is_err());
    drop(guard);
    let lock = admin.join("config.lock");
    fs::write(&lock, "外部事务").unwrap();
    assert_eq!(preview(root, &expected, "origin", URL).unwrap_err(), LOCKED);
    assert_eq!(
        apply(root, &expected, "origin", URL, &view.token).unwrap_err(),
        LOCKED
    );
    assert_eq!(fs::read_to_string(lock).unwrap(), "外部事务");
    assert_eq!(config(root), original);
}

/// 在草稿建好后、原子安装前写入外部远端，模拟不受公共锁保护的包含文件并发变化。
/// 读回阶段另一次外部修改只产生固定警告，不能拿旧配置回滚已经完成的操作。
#[test]
fn changes_during_prepare_abort_but_post_install_changes_only_warn() {
    let dir = sample();
    let root = dir.path();
    git(root, &["config", "include.path", "fixture.inc"]);
    let included = root.join(".git/fixture.inc");
    let original = config(root);
    let baseline = expected(root);
    let input = RemoteInput {
        project: root,
        expected: &baseline,
        remote: "origin",
        address: URL,
    };
    let (location, _guard) = input.begin().unwrap();
    let snapshot = input.snapshot(&location).unwrap();
    let (lock, draft) = input.prepare(&location, &snapshot).unwrap();
    let conflicting = "[remote \"ORIGIN\"]\n pushurl = private\n";
    fs::write(&included, conflicting).unwrap();
    assert_eq!(
        input
            .install(&location, &snapshot, lock, &draft)
            .unwrap_err(),
        CONFLICT
    );
    assert_eq!(fs::read_to_string(&included).unwrap(), conflicting);
    assert_eq!(config(root), original);
    assert!(!root.join(".git/config.lock").exists());
    fs::write(&included, "").unwrap();
    let snapshot = input.snapshot(&location).unwrap();
    let (lock, draft) = input.prepare(&location, &snapshot).unwrap();
    input.install(&location, &snapshot, lock, &draft).unwrap();
    fs::write(&included, conflicting).unwrap();
    assert_eq!(
        input
            .saved_warning(&location, snapshot.context, &draft)
            .as_deref(),
        Some(WARNING)
    );
    assert_eq!(config(root), draft);
    assert_eq!(fs::read_to_string(included).unwrap(), conflicting);
}

/// 外部程序替换已经写好的草稿时，即使草稿路径未变也不能继续安装或清理别人的锁。
#[test]
fn replaced_draft_never_overwrites_config_or_removes_another_lock() {
    let dir = sample();
    let root = dir.path();
    let original = config(root);
    let baseline = expected(root);
    let input = RemoteInput {
        project: root,
        expected: &baseline,
        remote: "origin",
        address: URL,
    };
    let (location, _guard) = input.begin().unwrap();
    let snapshot = input.snapshot(&location).unwrap();
    let (lock, draft) = input.prepare(&location, &snapshot).unwrap();
    let replaced = lock.path.clone();
    fs::rename(&replaced, root.join(".git/old-draft")).unwrap();
    fs::write(&replaced, "别人的新锁").unwrap();
    assert!(input.install(&location, &snapshot, lock, &draft).is_err());
    assert_eq!(config(root), original);
    assert_eq!(fs::read_to_string(replaced).unwrap(), "别人的新锁");
}

/// 末尾续行会改变追加后的配置解释，不能仅凭文件追加成功就安装。损坏的配置也只返回固定提示。
#[test]
fn continuation_and_invalid_config_never_leak_diagnostics_or_change_bytes() {
    let dir = sample();
    let root = dir.path();
    let path = root.join(".git/config");
    let mut original = config(root);
    original.extend_from_slice(b"[custom]\n value = private\\\n");
    fs::write(&path, &original).unwrap();
    let expected = expected(root);
    let view = preview(root, &expected, "origin", URL).unwrap();
    assert_eq!(
        apply(root, &expected, "origin", URL, &view.token).unwrap_err(),
        CONFIG
    );
    assert_eq!(config(root), original);
    let invalid = b"[remote \"sensitive-name\n url = https://example.invalid/private\n";
    fs::write(&path, invalid).unwrap();
    let message = preview(root, &expected, "origin", URL).unwrap_err();
    assert!(matches!(message.as_str(), CONFIG | CHANGED));
    assert_eq!(config(root), invalid);
    assert!(!root.join(".git/config.lock").exists());
}

/// 同一份确认在两个请求中同时提交，最终只能有一个完整的新节，不能出现重复或半写入。
#[test]
fn simultaneous_confirmation_installs_one_pair() {
    let dir = sample();
    let root = dir.path();
    let expected = expected(root);
    let view = preview(root, &expected, "origin", URL).unwrap();
    let start = std::sync::Barrier::new(2);
    let submit = || {
        start.wait();
        apply(root, &expected, "origin", URL, &view.token)
    };
    let results = std::thread::scope(|scope| {
        let other = scope.spawn(submit);
        [submit(), other.join().unwrap()]
    });
    assert_eq!(
        results.iter().filter(|result| **result == Ok(None)).count(),
        1
    );
    assert_eq!(results.iter().filter(|result| result.is_err()).count(), 1);
    assert_eq!(
        git(root, &["config", "--get-all", "remote.origin.url"]),
        URL
    );
    assert_eq!(
        git(root, &["config", "--get-all", "remote.origin.fetch"]),
        view.fetch_spec
    );
    assert!(!root.join(".git/config.lock").exists());
}
