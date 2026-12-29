//! 在真实临时工作树和本机裸仓之间演练 IPC 背后的推送预览、拒绝与成功回写。
use super::{push_wire_tests::fixture, *};
use uuid::Uuid;

/// 为独立推送测试接通同名远端或指定不同的本地分支名，建立真实跟踪关系。
fn tracked(branch: &str) -> (Fixture, Fixture, String, String) {
    let (local, bare, base, head) = fixture();
    if branch != "main" {
        local.git(&["branch", "-m", branch]);
    }
    local.git(&["remote", "add", "origin", bare.0.to_str().unwrap()]);
    local.git(&["update-ref", "refs/remotes/origin/main", &base]);
    local.git(&["branch", "--set-upstream-to=origin/main"]);
    (local, bare, base, head)
}

/// 对一个真实项目调用预览。持有完整 token 时才允许下一个确认操作。
fn inspect(project: &Path) -> (String, push::PushPreview) {
    let expected = repository(project).unwrap().write_token;
    let view = push::preview(project, &expected).unwrap();
    (expected, view)
}

/// 每次确认使用独立操作编号。模拟桌面进程阻塞池对同项目连续执行的实际调用。
fn submit(
    project: &Path,
    expected: &str,
    view: &push::PushPreview,
) -> Result<Option<String>, String> {
    push::Job::register("project", &Uuid::new_v4().to_string())?.push(
        project,
        expected,
        view.token.as_deref().expect("应当允许确认"),
    )
}

/// 从项目子目录预览并推送到不同名上游，确认各种本地修改与标签均不进入远端。
#[test]
fn preview_and_push_only_confirmed_commit_preserve_layers_and_tags() {
    let (local, bare, base, _) = tracked("团队/开发");
    let project = local.0.join("子项目");
    fs::create_dir(&project).unwrap();
    let path = project.join("版本.txt");
    fs::write(&path, "committed\n").unwrap();
    local.git(&["add", "."]);
    local.git(&["commit", "-m", "本地版本"]);
    local.git(&["tag", "-a", "kept", "-m", "本地附注"]);
    local.git(&["config", "push.followTags", "true"]);
    fs::write(&path, "staged\n").unwrap();
    local.git(&["add", "."]);
    fs::write(&path, "unstaged\n").unwrap();
    fs::write(project.join("draft"), "local").unwrap();
    let index = fs::read(local.0.join(".git/index")).unwrap();
    let head = local.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let (expected, view) = inspect(&project);
    assert!(view.blocked_reason.is_none(), "{:?}", view.blocked_reason);
    assert_eq!(view.branch, "团队/开发");
    assert_eq!(view.remote, "origin");
    assert_eq!(view.destination, "refs/heads/main");
    assert_eq!(view.upstream, "origin/main");
    assert_eq!((view.ahead, view.behind), (2, 0));
    assert!(view.reverse.is_none());
    assert_eq!(view.comparison.head, base);
    assert_eq!(view.comparison.target, head);
    assert_eq!(view.comparison.base.as_ref(), Some(&base));
    let serialized = serde_json::to_string(&view).unwrap();
    assert!(!serialized.contains(bare.0.file_name().unwrap().to_str().unwrap()));
    assert_eq!(
        view.comparison.page(&project, 0, 1).unwrap().commits[0].subject,
        "本地版本"
    );
    let files = view.comparison.files(&project).unwrap();
    assert_eq!(files.len(), 1);
    let patch = view
        .comparison
        .diff(&project, &files[0].path, None)
        .unwrap();
    assert!(patch.content.contains("+committed") && !patch.content.contains("staged"));
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
    assert_eq!(submit(&project, &expected, &view), Ok(None));
    assert_eq!(
        bare.git(&["show-ref"]).trim(),
        format!("{head} refs/heads/main")
    );
    assert_eq!(bare.git(&["show", "main:子项目/版本.txt"]), "committed\n");
    assert_eq!(local.git(&["rev-parse", "origin/main"]).trim(), head);
    assert_eq!(local.git(&["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(fs::read(local.0.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read_to_string(path).unwrap(), "unstaged\n");
    assert_eq!(fs::read_to_string(project.join("draft")).unwrap(), "local");
    let (_, synced) = inspect(&project);
    assert!(synced.token.is_none() && synced.blocked_reason.unwrap().contains("一致"));
    assert!(submit(&project, &expected, &view).is_err());
}

/// 分叉默认查看本地侧，反向可看上游新增文件。两个只读版本均不能代替推送令牌。
#[test]
fn diverged_and_behind_histories_remain_read_only() {
    let (local, bare, base, head) = tracked("main");
    local.git(&["switch", "-c", "peer", &base]);
    fs::write(local.0.join("peer"), "other").unwrap();
    local.git(&["add", "peer"]);
    local.git(&["commit", "-m", "另一侧"]);
    local.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    local.git(&["switch", "main"]);
    let refs = local.git(&["show-ref"]);
    let index = fs::read(local.0.join(".git/index")).unwrap();
    let (expected, view) = inspect(&local.0);
    assert_eq!((view.ahead, view.behind), (1, 1));
    assert_eq!(view.comparison.base.as_ref(), Some(&base));
    assert_eq!(view.comparison.target, head);
    assert!(view.comparison.files(&local.0).unwrap().is_empty());
    let reverse = view.reverse.as_ref().unwrap();
    assert_eq!(view.comparison.head, reverse.target);
    assert_eq!(reverse.head, head);
    assert_eq!(reverse.base, view.comparison.base);
    assert_ne!(reverse.version, view.comparison.version);
    let wire = serde_json::to_value(&view).unwrap();
    assert_eq!(wire["reverse"]["target"], reverse.target);
    assert!(wire["reverse"].get("token").is_none());
    let incoming = advance::preview(&local.0, &expected).unwrap();
    assert_eq!(reverse.version, incoming.comparison.version);
    assert_eq!(view.comparison.version, incoming.reverse.unwrap().version);
    assert_eq!(
        reverse.page(&local.0, 0, 1).unwrap().commits[0].subject,
        "另一侧"
    );
    let files = reverse.files(&local.0).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "peer");
    assert!(reverse
        .diff(&local.0, "peer", None)
        .unwrap()
        .content
        .contains("+other"));
    assert!(view.token.is_none() && view.blocked_reason.unwrap().contains("分叉"));
    for range in [&view.comparison, reverse] {
        let job = push::Job::register("diverged", &Uuid::new_v4().to_string()).unwrap();
        assert!(job.push(&local.0, &expected, &range.version).is_err());
    }
    assert_eq!(local.git(&["show-ref"]), refs);
    assert_eq!(fs::read(local.0.join(".git/index")).unwrap(), index);
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
    local.git(&["switch", "--no-track", "-c", "behind", &base]);
    local.git(&["branch", "--set-upstream-to=origin/main"]);
    let (_, view) = inspect(&local.0);
    assert_eq!((view.ahead, view.behind), (0, 1));
    assert!(view.reverse.is_none());
    assert!(view.token.is_none() && view.blocked_reason.unwrap().contains("落后"));
}

/// 同一预览不能跨目录复用，也不能在切换上游、暂存或外部修改源分支后继续写入。
#[test]
fn rejects_stale_context_and_never_changes_the_destination() {
    let (local, bare, base, head) = tracked("main");
    let (expected, view) = inspect(&local.0);
    let sub = local.0.join("nested");
    fs::create_dir(&sub).unwrap();
    assert!(submit(&sub, &expected, &view).is_err());
    local.git(&["remote", "add", "other", bare.0.to_str().unwrap()]);
    local.git(&["update-ref", "refs/remotes/other/main", &base]);
    local.git(&["branch", "--set-upstream-to=other/main"]);
    assert!(submit(&local.0, &expected, &view).is_err());
    local.git(&["branch", "--set-upstream-to=origin/main"]);
    local.git(&["update-ref", "refs/remotes/origin/main", &head]);
    assert!(submit(&local.0, &expected, &view).is_err());
    local.git(&["update-ref", "refs/remotes/origin/main", &base]);
    fs::write(sub.join("draft"), "staged").unwrap();
    local.git(&["add", "."]);
    assert!(submit(&local.0, &expected, &view).is_err());
    local.git(&["commit", "-m", "later"]);
    assert!(submit(&local.0, &expected, &view).is_err());
    assert_eq!(
        view.comparison.page(&local.0, 0, 1).unwrap().commits[0].oid,
        head
    );
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
}

/// 即使预览时可写，实际连接目标发生更改后也绝不使用另外的地址。
#[test]
fn changing_the_push_endpoint_or_policy_invalidates_confirmation() {
    let (local, bare, base, _) = tracked("main");
    let (expected, view) = inspect(&local.0);
    let other = Fixture::new();
    other.git(&["init", "--bare", "--template=", "-b", "main"]);
    local.git(&["config", "remote.origin.pushurl", other.0.to_str().unwrap()]);
    assert!(submit(&local.0, &expected, &view).is_err());
    let (_, blocked) = inspect(&local.0);
    assert!(blocked.token.is_none());
    assert_eq!(
        blocked
            .comparison
            .page(&local.0, 0, 10)
            .unwrap()
            .commits
            .len(),
        1
    );
    assert!(!serde_json::to_string(&blocked)
        .unwrap()
        .contains(other.0.file_name().unwrap().to_str().unwrap()));
    local.git(&["config", "--unset", "remote.origin.pushurl"]);
    fs::write(
        local.0.join(".git/fixture-hooks/pre-push"),
        "#!/bin/sh\nexit 0\n",
    )
    .unwrap();
    assert!(submit(&local.0, &expected, &view).is_err());
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
    assert!(other.git(&["for-each-ref"]).is_empty());
}

/// 本机在服务端成功后无法写入跟踪引用时，明确回报成功和恢复步骤，保留外部锁。
#[test]
fn remote_success_with_a_locked_tracking_reference_is_a_warning() {
    let (local, bare, base, head) = tracked("main");
    let (expected, view) = inspect(&local.0);
    let lock = local.0.join(".git/refs/remotes/origin/main.lock");
    fs::write(&lock, "other").unwrap();
    let note = submit(&local.0, &expected, &view).unwrap().unwrap();
    assert!(note.contains("已成功") && note.contains("获取") && note.contains("不要重复"));
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), head);
    assert_eq!(local.git(&["rev-parse", "origin/main"]).trim(), base);
    assert_eq!(fs::read(lock).unwrap(), b"other");
}

/// 预先取消或同仓库其他写入持锁时，不启动实际传输。
#[test]
fn cancellation_and_shared_worktree_lock_stop_before_transport() {
    let (local, bare, base, _) = tracked("main");
    let (expected, view) = inspect(&local.0);
    let id = Uuid::new_v4().to_string();
    let job = push::Job::register("one", &id).unwrap();
    assert!(!push::cancel("other", &id).unwrap());
    assert!(!fetch::cancel("one", &id).unwrap());
    assert!(push::cancel("one", &id).unwrap());
    assert!(job
        .push(&local.0, &expected, view.token.as_deref().unwrap())
        .unwrap_err()
        .contains("取消"));
    drop(job);
    assert!(!push::cancel("one", &id).unwrap());
    let linked = Fixture::new();
    local.git(&[
        "worktree",
        "add",
        "-b",
        "parallel",
        linked.0.to_str().unwrap(),
        "HEAD",
    ]);
    let dir = write::git_directory(&linked.0, "--absolute-git-dir").unwrap();
    let _held = write::WriteGuard::worktree(&dir).unwrap();
    assert!(submit(&local.0, &expected, &view)
        .unwrap_err()
        .contains("其他 Git 写入"));
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
}
