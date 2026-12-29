//! 通过正式预检和执行接口在两个独立的本机仓库间传输，不接触用户的远端或凭据。

use super::{local_write_tests::writable_fixture, *};
use uuid::Uuid;

/// 远端使用独立工作树，保留其生命周期到获取结束。两个远端名称指向同一地址，便于检查越界更新。
fn pair() -> (Fixture, Fixture) {
    let peer = writable_fixture();
    peer.git(&["commit", "--allow-empty", "-m", "起点"]);
    let local = writable_fixture();
    for name in ["origin", "backup"] {
        local.git(&["remote", "add", name, peer.0.to_str().unwrap()]);
    }
    (local, peer)
}

/// 从当前工作台快照发起本机预检，返回的两项版本与前端传入的值一致。
fn preview(local: &Fixture, remote: &str) -> (String, fetch::FetchPreview) {
    let expected = repository(&local.0).unwrap().write_token;
    let view = fetch::preview(&local.0, remote, &expected).unwrap();
    (expected, view)
}

/// 对应一次确认。所有测试使用新编号，避免并行用例之间互相取消。
fn confirm(local: &Fixture, expected: &str, view: &fetch::FetchPreview) -> Result<(), String> {
    let job = fetch::Job::register("test", &Uuid::new_v4().to_string())?;
    job.fetch(&local.0, &view.remote, expected, &view.token)
}

/// 完成一次真实的预检、注册、获取、清理，便于在同一工作树反复核对。
fn acquire(local: &Fixture, remote: &str) {
    let (expected, view) = preview(local, remote);
    confirm(local, &expected, &view).unwrap();
}

/// 只更新选中远端的跟踪引用。全局偏好即使希望清理引用、取标签，也要保持原有本地工作内容。
#[test]
fn real_fetch_preserves_local_work_and_unselected_refs() {
    let (local, peer) = pair();
    let initial = peer.git(&["rev-parse", "HEAD"]);
    let (_, view) = preview(&local, "origin");
    assert!(view.endpoint.contains("路径已隐藏"));
    assert!(local.git(&["for-each-ref"]).is_empty());
    acquire(&local, "origin");
    assert!(!local.0.join(".git/FETCH_HEAD").exists());
    local.git(&["update-ref", "refs/heads/main", "refs/remotes/origin/main"]);
    local.git(&["branch", "--set-upstream-to=origin/main", "main"]);
    local.git(&["update-ref", "refs/remotes/backup/main", "HEAD"]);
    local.git(&["update-ref", "refs/remotes/origin/old", "HEAD"]);
    local.git(&["tag", "kept-local"]);
    local.git(&["config", "fetch.prune", "true"]);
    local.git(&["config", "fetch.pruneTags", "true"]);
    local.git(&["config", "remote.origin.tagOpt", "--tags"]);
    fs::write(local.0.join(".git/FETCH_HEAD"), "其他客户端\n").unwrap();
    fs::write(local.0.join("部分暂存"), "暂存内容\n").unwrap();
    local.git(&["add", "--", "部分暂存"]);
    fs::write(local.0.join("部分暂存"), "工作内容\n").unwrap();
    fs::write(local.0.join("未跟踪"), "不动\n").unwrap();
    let status = local.git(&["status", "--porcelain=v1"]);
    let index = fs::read(local.0.join(".git/index")).unwrap();
    let before = tracking::read(&local.0).unwrap();
    assert_eq!((before.ahead, before.behind), (Some(0), Some(0)));
    peer.git(&["commit", "--allow-empty", "-m", "外部更新"]);
    peer.git(&["branch", "topic"]);
    peer.git(&["tag", "remote-only"]);
    let tip = peer.git(&["rev-parse", "HEAD"]);
    acquire(&local, "origin");
    let after = tracking::read(&local.0).unwrap();
    assert_eq!((after.ahead, after.behind), (Some(0), Some(1)));
    for name in ["origin/main", "origin/topic"] {
        assert_eq!(local.git(&["rev-parse", name]), tip);
    }
    for name in ["HEAD", "origin/old", "backup/main", "kept-local"] {
        assert_eq!(local.git(&["rev-parse", name]), initial);
    }
    assert_eq!(local.git(&["tag"]).trim(), "kept-local");
    assert_eq!(
        local.git(&["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/main"
    );
    assert_eq!(fs::read(local.0.join(".git/index")).unwrap(), index);
    assert_eq!(local.git(&["status", "--porcelain=v1"]), status);
    for (name, value) in [
        ("部分暂存", "工作内容\n"),
        ("未跟踪", "不动\n"),
        (".git/FETCH_HEAD", "其他客户端\n"),
    ] {
        assert_eq!(fs::read_to_string(local.0.join(name)).unwrap(), value);
    }
}

/// 单分支远端不得扩展为全部分支。显式的排除项同样保留，两个目标没有交叉更新。
#[test]
fn respects_single_branch_and_exclusion_rules() {
    let (local, peer) = pair();
    peer.git(&["branch", "excluded"]);
    peer.git(&["branch", "team/topic"]);
    local.git(&[
        "config",
        "remote.backup.fetch",
        "+refs/heads/main:refs/remotes/backup/main",
    ]);
    local.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "^refs/heads/excluded",
    ]);
    let (expected, view) = preview(&local, "backup");
    assert_eq!(view.scope, "backup/main");
    confirm(&local, &expected, &view).unwrap();
    acquire(&local, "origin");
    let names = local.git(&["for-each-ref", "--format=%(refname)", "refs/remotes/"]);
    assert_eq!(
        names.lines().collect::<Vec<_>>(),
        [
            "refs/remotes/backup/main",
            "refs/remotes/origin/main",
            "refs/remotes/origin/team/topic",
        ]
    );
}

/// 已经确认的令牌不能用于其他远端、同主机不同路径、另一映射或变化后的暂存内容。
#[test]
fn stale_preview_never_silently_uses_new_target_or_index() {
    let (local, peer) = pair();
    let (expected, mut view) = preview(&local, "origin");
    view.remote = "backup".into();
    assert!(confirm(&local, &expected, &view)
        .unwrap_err()
        .contains("已变化"));
    view.remote = "origin".into();
    local.git(&["remote", "set-url", "origin", "另一个文件仓库"]);
    assert!(confirm(&local, &expected, &view)
        .unwrap_err()
        .contains("已变化"));
    local.git(&["remote", "set-url", "origin", peer.0.to_str().unwrap()]);
    local.git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/main:refs/remotes/origin/main",
    ]);
    assert!(confirm(&local, &expected, &view)
        .unwrap_err()
        .contains("已变化"));
    let (expected, view) = preview(&local, "origin");
    fs::write(local.0.join("new"), "暂存内容").unwrap();
    local.git(&["add", "--", "new"]);
    assert!(confirm(&local, &expected, &view)
        .unwrap_err()
        .contains("已变化"));
    assert!(local.git(&["for-each-ref"]).is_empty());
}

/// 不得接受地址、命令行选项、没有配置的远端和会写到其他命名空间的映射。
#[test]
fn rejects_foreign_destinations_custom_commands_and_ambiguous_names() {
    let (local, _) = pair();
    let expected = repository(&local.0).unwrap().write_token;
    let check = |name: &str| fetch::preview(&local.0, name, &expected);
    for name in [
        "--all",
        ".",
        "unknown",
        "https://example.invalid",
        "origin\nbackup",
    ] {
        assert!(check(name).is_err());
    }
    for spec in [
        "+refs/heads/*:refs/heads/*",
        "refs/tags/*:refs/remotes/origin/*",
        "+refs/heads/main:refs/remotes/backup/main",
        "+refs/heads/*:refs/tags/*",
        "refs/heads/main:refs/remotes/origin/HEAD",
        "refs/heads/main",
    ] {
        local.git(&["config", "remote.origin.fetch", spec]);
        assert!(check("origin").is_err(), "不应接受 {spec}");
    }
    local.git(&[
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
    for key in [
        "remote.origin.vcs",
        "remote.origin.uploadpack",
        "remotes.origin",
    ] {
        local.git(&["config", key, "sample"]);
        assert!(check("origin").is_err());
        local.git(&["config", "--unset", key]);
    }
    local.git(&["config", "remote.origin/child.url", "../other"]);
    assert!(check("origin").is_err());
    assert!(check("origin/child").is_err());
    assert!(local.git(&["for-each-ref"]).is_empty());
}

/// 包括 insteadOf 的真实解析。预览结果绝不含用户名、凭据、仓库路径、查询参数或完整文件路径。
#[test]
fn previews_only_sanitized_endpoints_without_connecting() {
    let (local, _) = pair();
    let expected = repository(&local.0).unwrap().write_token;
    for (address, endpoint) in [
        (
            "https://user:secret@example.invalid:8443/private.git?t=secret#secret",
            "HTTPS · example.invalid:8443",
        ),
        (
            "ssh://user@example.invalid:2222/private",
            "SSH · example.invalid:2222",
        ),
        ("user@example.invalid:private.git", "SSH · example.invalid"),
        ("git://example.invalid/private", "GIT · example.invalid"),
        ("file:///private/secret", "文件仓库（路径已隐藏）"),
    ] {
        local.git(&["config", "remote.origin.url", address]);
        let view = fetch::preview(&local.0, "origin", &expected).unwrap();
        assert_eq!(view.endpoint, endpoint);
        let serialized = serde_json::to_string(&view).unwrap();
        for sensitive in ["private", "secret", "user@", "user:", address] {
            assert!(!serialized.contains(sensitive));
        }
    }
    local.git(&["config", "remote.origin.url", "rewrite:private"]);
    local.git(&[
        "config",
        "url.https://user:secret@example.invalid/.insteadOf",
        "rewrite:",
    ]);
    let view = fetch::preview(&local.0, "origin", &expected).unwrap();
    assert_eq!(view.endpoint, "HTTPS · example.invalid");
    local.git(&[
        "config",
        "--unset",
        "url.https://user:secret@example.invalid/.insteadOf",
    ]);
    assert_ne!(
        fetch::preview(&local.0, "origin", &expected).unwrap().token,
        view.token
    );
    for address in [
        "ext::secret",
        "custom://secret",
        "https://user:secret@",
        "path\nsecret",
    ] {
        local.git(&["config", "remote.origin.url", address]);
        let error = fetch::preview(&local.0, "origin", &expected).unwrap_err();
        assert!(!error.contains("secret"));
    }
    local.git(&["config", "remote.origin.url", "https://example.invalid/one"]);
    local.git(&[
        "config",
        "--add",
        "remote.origin.url",
        "https://example.invalid/two",
    ]);
    assert!(fetch::preview(&local.0, "origin", &expected).is_err());
}

/// 取消只作用于已登记的本项目本轮。提前取消、失败和结束都会释放登记与公共目录写锁。
#[test]
fn cancellation_is_scoped_and_failure_allows_explicit_retry() {
    let (local, peer) = pair();
    let (expected, view) = preview(&local, "origin");
    let id = Uuid::new_v4().to_string();
    assert!(fetch::Job::register("a", "wrong").is_err());
    let first = fetch::Job::register("a", &id).unwrap();
    assert!(fetch::Job::register("a", &id).is_err());
    assert!(!fetch::cancel("b", &id).unwrap());
    assert!(!fetch::cancel("a", &Uuid::new_v4().to_string()).unwrap());
    assert!(fetch::cancel("a", &id).unwrap());
    assert!(first
        .fetch(&local.0, "origin", &expected, &view.token)
        .unwrap_err()
        .contains("取消"));
    drop(first);
    assert!(!fetch::cancel("a", &id).unwrap());
    assert!(local.git(&["for-each-ref"]).is_empty());
    local.git(&["config", "remote.origin.url", "./missing-secret"]);
    let (expected, view) = preview(&local, "origin");
    assert!(!confirm(&local, &expected, &view)
        .unwrap_err()
        .contains("missing-secret"));
    local.git(&["config", "remote.origin.url", peer.0.to_str().unwrap()]);
    acquire(&local, "origin");
    assert_eq!(
        local.git(&["rev-parse", "origin/main"]),
        peer.git(&["rev-parse", "HEAD"])
    );
}

/// 在另一棵工作树暂存或切分支时，公共引用写入应直接拒绝。反方向互斥也必须成立。
#[test]
fn fetch_and_linked_worktree_writes_exclude_each_other() {
    let (local, _peer) = pair();
    local.git(&["commit", "--allow-empty", "-m", "本地提交"]);
    let linked = Fixture::new();
    local.git(&[
        "worktree",
        "add",
        "-b",
        "linked",
        linked.0.to_str().unwrap(),
    ]);
    let directory = write::git_directory(&linked.0, "--absolute-git-dir").unwrap();
    let common = write::git_directory(&local.0, "--git-common-dir").unwrap();
    let (expected, view) = preview(&local, "origin");
    for lock in [
        write::WriteGuard::worktree(&directory).unwrap(),
        write::WriteGuard::branch(&linked.0, "topic").unwrap(),
    ] {
        assert!(confirm(&local, &expected, &view)
            .unwrap_err()
            .contains("其他 Git 写入"));
        drop(lock);
    }
    let guard = write::WriteGuard::repository(&common).unwrap();
    assert!(write::WriteGuard::worktree(&directory).is_err());
    assert!(write::WriteGuard::branch(&linked.0, "topic").is_err());
    assert!(write::WriteGuard::repository(&common).is_err());
    drop(guard);
    confirm(&local, &expected, &view).unwrap();
}
