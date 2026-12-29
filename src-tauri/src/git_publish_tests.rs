//! 用独立真实工作树和裸仓核对首次发布，尤其是服务端已有同名目标时绝不写入或绑定上游。
use super::{push_wire_tests::fixture, *};
use uuid::Uuid;

/// 初始分支在远端从未存在；远端还保留独立的 main，便于检查更新范围。
fn sample() -> (Fixture, Fixture, String, String) {
    let (local, bare, base, tip) = fixture();
    local.git(&["branch", "-m", BRANCH]);
    local.git(&["remote", "add", "origin", bare.0.to_str().unwrap()]);
    (local, bare, base, tip)
}

/// 覆盖多级中文分支名。所有同名目标都从这一名称推导。
const BRANCH: &str = "功能/首次发布";
/// 服务器内唯一允许新建的引用，绝不改写其他分支或标签。
const DESTINATION: &str = "refs/heads/功能/首次发布";
/// 成功回执后在公共对象库所在仓库创建的本地跟踪引用。
const TRACKED: &str = "refs/remotes/origin/功能/首次发布";

/// 获取当前写入版本，并对一个明确的已配置远端预览。
fn inspect(root: &Path) -> (String, push::PushPreview) {
    let expected = repository(root).unwrap().write_token;
    let view = push::publication_preview(root, &expected, "origin").unwrap();
    (expected, view)
}

/// 所有提交使用独立的传输标识，外部参数只包含工作树和确认版本，没有自选目标引用。
fn send(root: &Path, expected: &str, remote: &str, token: &str) -> Result<Option<String>, String> {
    push::Job::register("project", &Uuid::new_v4().to_string())?
        .publish(root, expected, remote, token)
}

/// 首次发布覆盖完整历史和文件，成功后可继续按普通推送路径操作，工作区和暂存不参与发布。
#[test]
fn publish_from_subproject_preserves_files_and_supports_next_push() {
    let (local, bare, base, _) = sample();
    let child = local.0.join("子目录");
    fs::create_dir(&child).unwrap();
    let file = child.join("说明.md");
    fs::write(&file, "发布内容\n").unwrap();
    local.git(&["add", "."]);
    local.git(&["commit", "-m", "加入说明"]);
    local.git(&["tag", "-a", "local-only", "-m", "不要上传"]);
    local.git(&["config", "push.followTags", "true"]);
    let head = local.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fs::write(&file, "暂存内容\n").unwrap();
    local.git(&["add", "."]);
    fs::write(&file, "草稿内容\n").unwrap();
    fs::write(child.join("new"), "untracked").unwrap();
    let index = fs::read(local.0.join(".git/index")).unwrap();
    let (expected, view) = inspect(&child);
    assert!(view.blocked_reason.is_none(), "{:?}", view.blocked_reason);
    assert_eq!(view.branch, BRANCH);
    assert_eq!(view.destination, DESTINATION);
    assert_eq!(view.upstream, format!("origin/{BRANCH}"));
    assert_eq!((view.ahead, view.behind), (3, 0));
    assert_eq!(view.comparison.head, "0".repeat(head.len()));
    assert_eq!(view.comparison.target, head);
    assert_eq!(view.comparison.page(&child, 0, 4).unwrap().commits.len(), 3);
    assert_eq!(view.comparison.files(&child).unwrap().len(), 1);
    let text = view
        .comparison
        .diff(&child, "子目录/说明.md", None)
        .unwrap()
        .content;
    assert!(text.contains("+发布内容") && !text.contains("草稿"));
    let payload = serde_json::to_value(&view).unwrap();
    assert_eq!(payload["comparison"]["initial"], true);
    assert!(!payload
        .to_string()
        .contains(bare.0.file_name().unwrap().to_str().unwrap()));
    let token = view.token.unwrap();
    assert_eq!(
        bare.git(&["show-ref"]).trim(),
        format!("{base} refs/heads/main")
    );
    assert_eq!(send(&child, &expected, "origin", &token), Ok(None));
    assert_eq!(bare.git(&["rev-parse", DESTINATION]).trim(), head);
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
    assert!(bare.git(&["tag"]).is_empty());
    assert_eq!(
        bare.git(&["show", &format!("{BRANCH}:子目录/说明.md")]),
        "发布内容\n"
    );
    assert_eq!(local.git(&["rev-parse", "@{upstream}"]).trim(), head);
    assert_eq!(
        local
            .git(&["config", &format!("branch.{BRANCH}.remote")])
            .trim(),
        "origin"
    );
    assert_eq!(
        local
            .git(&["config", &format!("branch.{BRANCH}.merge")])
            .trim(),
        DESTINATION
    );
    assert_eq!(fs::read(local.0.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read_to_string(&file).unwrap(), "草稿内容\n");
    assert_eq!(fs::read_to_string(child.join("new")).unwrap(), "untracked");
    assert!(send(&child, &expected, "origin", &token).is_err());
    local.git(&["commit", "-m", "后续提交"]);
    let expected = repository(&local.0).unwrap().write_token;
    let next = push::preview(&local.0, &expected).unwrap();
    assert_eq!(next.ahead, 1);
    let job = push::Job::register("project", &Uuid::new_v4().to_string()).unwrap();
    assert_eq!(
        job.push(&local.0, &expected, &next.token.unwrap()),
        Ok(None)
    );
    assert_eq!(
        bare.git(&["rev-parse", DESTINATION]),
        local.git(&["rev-parse", "HEAD"])
    );
}

/// 即使旧值刚好是已知祖先，或服务端已与本地同步，也必须保留原分支且不得设置上游。
#[test]
fn publish_refuses_a_server_branch_at_an_ancestor_or_the_same_tip() {
    let (local, bare, base, _) = sample();
    let before = fs::read(local.0.join(".git/config")).unwrap();
    let (expected, view) = inspect(&local.0);
    let token = view.token.unwrap();
    bare.git(&["update-ref", DESTINATION, &base]);
    let err = send(&local.0, &expected, "origin", &token).unwrap_err();
    assert!(err.contains("获取"), "{err}");
    assert_eq!(bare.git(&["rev-parse", DESTINATION]).trim(), base);
    assert_eq!(fs::read(local.0.join(".git/config")).unwrap(), before);
    assert!(local.git(&["for-each-ref", TRACKED]).is_empty());
    // 将源分支指向与服务器相同的已存在提交。空工作树不用覆盖任何文件或重置索引。
    local.git(&["switch", "--detach", &base]);
    local.git(&["update-ref", DESTINATION, &base]);
    local.git(&["switch", BRANCH]);
    let (expected, view) = inspect(&local.0);
    let err = send(&local.0, &expected, "origin", &view.token.unwrap()).unwrap_err();
    assert!(err.contains("获取"), "{err}");
    assert_eq!(bare.git(&["rev-parse", DESTINATION]).trim(), base);
    assert!(local.git(&["for-each-ref", TRACKED]).is_empty());
    assert_eq!(tracking::read(&local.0).unwrap().state, "none");
}

/// 真实缺少上游和跟踪引用才可发布。仅有残缺配置、跟踪已丢失或存在本地缓存时拒绝写入。
#[test]
fn publish_requires_no_prior_upstream_or_tracking_ref() {
    let (local, bare, base, _) = sample();
    let (expected, view) = inspect(&local.0);
    let token = view.token.unwrap();
    let remote = format!("branch.{BRANCH}.remote");
    local.git(&["config", &remote, "origin"]);
    let blocked = push::publication_preview(&local.0, &expected, "origin").unwrap();
    assert!(blocked.blocked_reason.is_some() && blocked.token.is_none());
    assert!(send(&local.0, &expected, "origin", &token).is_err());
    let merge = format!("branch.{BRANCH}.merge");
    local.git(&["config", &merge, DESTINATION]);
    assert_eq!(tracking::read(&local.0).unwrap().state, "gone");
    assert!(push::publication_preview(&local.0, &expected, "origin").is_err());
    local.git(&["config", "--unset", &remote]);
    local.git(&["config", "--unset", &merge]);
    local.git(&["update-ref", TRACKED, &base]);
    assert!(push::publication_preview(&local.0, &expected, "origin").is_err());
    assert!(send(&local.0, &expected, "origin", &token).is_err());
    assert_eq!(local.git(&["rev-parse", TRACKED]).trim(), base);
    assert!(bare.git(&["for-each-ref", DESTINATION]).is_empty());
}

/// 已选远端不可替换，普通推送和首次发布也不能共用令牌。外部配置锁优先。
#[test]
fn publish_confirmation_cannot_be_replayed_with_a_different_remote_or_mode() {
    let (local, bare, _, _) = sample();
    let other = Fixture::new();
    other.git(&["init", "--bare", "--template=", "-b", "main"]);
    local.git(&["remote", "add", "backup", other.0.to_str().unwrap()]);
    let (expected, view) = inspect(&local.0);
    let token = view.token.unwrap();
    assert!(send(&local.0, &expected, "backup", &token).is_err());
    assert!(send(&local.0, &expected, "https://example.invalid", &token).is_err());
    let job = push::Job::register("project", &Uuid::new_v4().to_string()).unwrap();
    assert!(job.push(&local.0, &expected, &token).is_err());
    let lock = local.0.join(".git/config.lock");
    fs::write(&lock, "other").unwrap();
    assert!(send(&local.0, &expected, "origin", &token).is_err());
    assert_eq!(fs::read(lock).unwrap(), b"other");
    assert!(bare.git(&["for-each-ref", DESTINATION]).is_empty());
    assert!(other.git(&["for-each-ref"]).is_empty());
}

/// 远端已成功而本地写锁冲突时明确提示恢复，保留原配置、外部锁和真实远端分支。
#[test]
fn publish_success_with_tracking_lock_never_implies_the_remote_failed() {
    let (local, bare, _, head) = sample();
    let (expected, view) = inspect(&local.0);
    let before = fs::read(local.0.join(".git/config")).unwrap();
    let path = local.0.join(format!(".git/{TRACKED}.lock"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "other").unwrap();
    let notice = send(&local.0, &expected, "origin", &view.token.unwrap())
        .unwrap()
        .unwrap();
    assert!(notice.contains("发布已成功") && notice.contains("不要重复"));
    assert_eq!(bare.git(&["rev-parse", DESTINATION]).trim(), head);
    assert_eq!(fs::read(path).unwrap(), b"other");
    assert_eq!(fs::read(local.0.join(".git/config")).unwrap(), before);
    assert_eq!(tracking::read(&local.0).unwrap().state, "none");
}
