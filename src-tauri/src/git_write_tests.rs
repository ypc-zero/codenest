//! 普通写操作回归。每个仓库、用户名、钩子与签名设置只存在于测试临时目录。

use super::*;

/// 普通提交流程先读取仓库身份，再把用户看过的版本随暂存区版本一起交给提交命令。
fn commit_as_configured(
    project: &Path,
    token: &str,
    message: &str,
) -> Result<Option<String>, String> {
    let author = identity::read(project)?;
    write::commit(project, token, message, &author.token)
}

/// 外部改动身份不会影响 porcelain 状态，但必须拒绝使用旧署名确认的提交，保留原暂存区。
#[test]
fn stale_identity_cannot_silently_change_the_commit_author() {
    let fixture = writable_fixture();
    let root = &fixture.0;
    fs::write(root.join("说明"), "暂存内容").unwrap();
    fixture.git(&["add", "说明"]);
    let token = repository(root).unwrap().write_token;
    let author = identity::read(root).unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    fixture.git(&["config", "user.name", "外部新姓名"]);
    assert_eq!(token, repository(root).unwrap().write_token);
    assert!(write::commit(root, &token, "核对姓名", &author.token)
        .unwrap_err()
        .contains("身份"));
    assert_eq!(repository(root).unwrap().head_state, "unborn");
    assert_eq!(index, fs::read(root.join(".git/index")).unwrap());
    commit_as_configured(root, &token, "核对姓名").unwrap();
    assert_eq!(
        fixture.git(&["log", "-1", "--format=%an"]).trim(),
        "外部新姓名"
    );
}

/// 建立具有独立本地身份与钩子目录的样本，避免用户的全局签名或钩子影响测试。
pub(super) fn writable_fixture() -> Fixture {
    let fixture = Fixture::new();
    fixture.init();
    fixture.git(&["config", "user.name", "工作台测试"]);
    fixture.git(&["config", "user.email", "fixture@example.invalid"]);
    fixture.git(&["config", "commit.gpgSign", "false"]);
    fixture.git(&["config", "core.hooksPath", ".git/fixture-hooks"]);
    fs::create_dir(fixture.0.join(".git/fixture-hooks")).unwrap();
    fixture
}

/// 从真实列表中选取一行触发写操作，与界面使用相同的快照标记。
fn toggle(root: &Path, path: &str, layer: GitLayer) -> Result<(), String> {
    let view = repository(root)?;
    let change = view
        .changes
        .iter()
        .find(|item| item.path == path && item.layer == layer)
        .expect("样本必须包含所选行");
    write::set_staged(root, change, &view.write_token)
}

/// 首次取消暂存保留文件；按文件暂存使用字面路径，提交后同文件的新修改和其他未跟踪文件仍在。
#[test]
fn first_and_layered_commit_only_use_the_displayed_index() {
    let fixture = writable_fixture();
    let root = &fixture.0;
    let name = "[a] 中文.txt";
    fs::write(root.join(name), "first\n").unwrap();
    fs::write(root.join("a 中文.txt"), "unselected\n").unwrap();
    fs::create_dir(root.join("嵌套 项目")).unwrap();
    let sub = root.join("嵌套 项目");
    toggle(&sub, name, GitLayer::Untracked).unwrap();
    assert_eq!(fixture.git(&["ls-files", "--"]), format!("{name}\n"));
    toggle(&sub, name, GitLayer::Staged).unwrap();
    assert!(fixture.git(&["ls-files"]).is_empty());
    assert_eq!(fs::read(root.join(name)).unwrap(), b"first\n");
    toggle(root, name, GitLayer::Untracked).unwrap();
    commit_as_configured(
        root,
        &repository(root).unwrap().write_token,
        "首个提交\n\n说明正文",
    )
    .unwrap();
    assert_eq!(
        fixture.git(&["show", "-s", "--format=%B", "HEAD"]).trim(),
        "首个提交\n\n说明正文"
    );
    fs::write(root.join(name), "index version\n").unwrap();
    toggle(root, name, GitLayer::Unstaged).unwrap();
    let ready = repository(root).unwrap();
    fs::write(root.join(name), "working version\n").unwrap();
    assert_eq!(
        commit_as_configured(root, &ready.write_token, "只用暂存区").unwrap(),
        None
    );
    assert_eq!(
        fixture.git(&["show", &format!("HEAD:{name}")]),
        "index version\n"
    );
    assert_eq!(fs::read(root.join(name)).unwrap(), b"working version\n");
    assert_eq!(
        fixture.git(&["ls-tree", "--name-only", "HEAD"]),
        format!("{name}\n")
    );
    let empty = repository(root).unwrap();
    assert!(commit_as_configured(root, &empty.write_token, "空提交")
        .unwrap_err()
        .contains("暂存区为空"));
    assert!(commit_as_configured(root, &empty.write_token, "  \n").is_err());
}

/// 选中的 R 行必须同时取消旧、新两路径；目录碰撞不能连带其他索引条目。
#[test]
fn rename_unstage_and_directory_collision_preserve_other_paths() {
    let fixture = writable_fixture();
    let root = &fixture.0;
    fs::write(root.join("old"), "base\n").unwrap();
    fs::write(root.join("unrelated"), "old\n").unwrap();
    fixture.git(&["add", "--", "."]);
    fixture.git(&["commit", "-m", "初始"]);
    fixture.git(&["mv", "old", "新 名称"]);
    fs::write(root.join("新 名称"), "modified after rename\n").unwrap();
    fs::write(root.join("unrelated"), "staged elsewhere\n").unwrap();
    fixture.git(&["add", "--", "unrelated"]);
    toggle(root, "新 名称", GitLayer::Staged).unwrap();
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        "unrelated\n"
    );
    assert_eq!(
        fs::read(root.join("新 名称")).unwrap(),
        b"modified after rename\n"
    );
    assert!(!root.join("old").exists());
    fs::create_dir(root.join("old")).unwrap();
    fs::write(root.join("old/child"), "child\n").unwrap();
    assert!(toggle(root, "old/child", GitLayer::Untracked)
        .unwrap_err()
        .contains("连带"));
    assert_eq!(
        fixture.git(&["diff", "--cached", "--name-only"]),
        "unrelated\n"
    );
    toggle(root, "old", GitLayer::Unstaged).unwrap();
    // 先明确暂存旧文件删除，再允许单独暂存子路径。
    toggle(root, "old/child", GitLayer::Untracked).unwrap();
    assert_eq!(fixture.git(&["show", ":old/child"]), "child\n");
    assert_eq!(fixture.git(&["show", ":unrelated"]), "staged elsewhere\n");
}

/// 外部修改同一已暂存文件、换分支或已有索引锁，均不能让旧快照误写。
#[test]
fn external_index_head_and_lock_changes_are_detected() {
    let fixture = writable_fixture();
    let root = &fixture.0;
    fs::write(root.join("f"), "base\n").unwrap();
    fixture.git(&["add", "--", "f"]);
    fixture.git(&["commit", "-m", "base"]);
    fs::write(root.join("f"), "v2\n").unwrap();
    fixture.git(&["add", "--", "f"]);
    let old = repository(root).unwrap();
    fs::write(root.join("f"), "v3\n").unwrap();
    fixture.git(&["add", "--", "f"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    assert!(commit_as_configured(root, &old.write_token, "过期")
        .unwrap_err()
        .contains("已变化"));
    assert_eq!(fixture.git(&["show", ":f"]), "v3\n");
    let before_switch = repository(root).unwrap();
    fixture.git(&["switch", "-c", "feature"]);
    assert!(commit_as_configured(root, &before_switch.write_token, "分支不符").is_err());
    let now = repository(root).unwrap();
    let lock = root.join(".git/index.lock");
    fs::write(&lock, b"external").unwrap();
    assert!(write::set_staged(root, &now.changes[0], &now.write_token)
        .unwrap_err()
        .contains("锁定"));
    assert_eq!(fs::read(&lock).unwrap(), b"external");
    fs::remove_file(lock).unwrap();
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    fixture.git(&["checkout", "--detach"]);
    let detached = repository(root).unwrap();
    commit_as_configured(root, &detached.write_token, "分离提交").unwrap();
    assert_eq!(fixture.git(&["rev-parse", "feature"]), head);
}

/// 提交钩子失败、身份缺失或已开始合并的错误应保留真实索引、HEAD 和工作树。
#[test]
fn hooks_identity_and_in_progress_merge_are_respected() {
    let fixture = writable_fixture();
    let root = &fixture.0;
    fs::write(root.join("a"), "base\n").unwrap();
    fixture.git(&["add", "--", "a"]);
    fixture.git(&["commit", "-m", "base"]);
    fs::write(root.join("a"), "index\n").unwrap();
    fixture.git(&["add", "--", "a"]);
    fs::write(root.join("a"), "worktree\n").unwrap();
    let token = repository(root).unwrap().write_token;
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    fixture.git(&["config", "user.name", ""]);
    assert!(commit_as_configured(root, &token, "缺少身份")
        .unwrap_err()
        .contains("身份"));
    fixture.git(&["config", "user.name", "回归测试"]);
    let hook = root.join(".git/fixture-hooks/pre-commit");
    // false 是 Git for Windows 附带的程序，只返回失败；用于复现钩子无输出时的诊断。
    fs::write(&hook, "#!/usr/bin/env false\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(commit_as_configured(root, &token, "被钩子拒绝")
        .unwrap_err()
        .contains("钩子"));
    fs::remove_file(&hook).unwrap();
    fs::write(root.join(".git/MERGE_HEAD"), &head).unwrap();
    assert!(commit_as_configured(root, &token, "合并尚未完成")
        .unwrap_err()
        .contains("正在进行合并"));
    assert_eq!(fixture.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(root.join("a")).unwrap(), b"worktree\n");
}

/// 关联工作树的拆分索引和主工作树的稀疏索引各自独立，写入不会展开或删除另一分支的文件。
#[test]
fn linked_split_index_and_sparse_checkout_keep_their_own_contents() {
    let source = writable_fixture();
    let target = Fixture::new();
    for path in ["保留", "省略"] {
        fs::create_dir(source.0.join(path)).unwrap();
        fs::write(source.0.join(path).join("文件"), "base\n").unwrap();
    }
    source.git(&["add", "--", "."]);
    source.git(&["commit", "-m", "base"]);
    let head = source.git(&["rev-parse", "main"]);
    let linked = target.0.join("关联工作树");
    let path = linked.to_str().unwrap();
    source.git(&["worktree", "add", "-b", "feature", path, "main"]);
    source.git(&["-C", path, "update-index", "--split-index"]);
    let name = "保留/文件";
    let sub = linked.join("保留");
    fs::write(linked.join(name), "linked\n").unwrap();
    toggle(&sub, name, GitLayer::Unstaged).unwrap();
    commit_as_configured(&sub, &repository(&sub).unwrap().write_token, "linked").unwrap();
    assert_eq!(source.git(&["rev-parse", "main"]), head);
    assert_eq!(source.git(&["show", "feature:保留/文件"]), "linked\n");
    assert_eq!(fs::read(source.0.join(name)).unwrap(), b"base\n");
    source.git(&["sparse-checkout", "set", "--cone", "--sparse-index", "保留"]);
    assert!(!source.0.join("省略/文件").exists());
    fs::write(source.0.join(name), "main sparse\n").unwrap();
    toggle(&source.0, name, GitLayer::Unstaged).unwrap();
    commit_as_configured(
        &source.0,
        &repository(&source.0).unwrap().write_token,
        "sparse",
    )
    .unwrap();
    assert_eq!(source.git(&["show", "main:省略/文件"]), "base\n");
    assert_eq!(source.git(&["show", "main:保留/文件"]), "main sparse\n");
    assert!(!source.0.join("省略/文件").exists());
    assert_eq!(fs::read(linked.join(name)).unwrap(), b"linked\n");
}

/// 用户点选暂存时 Git 正常运行属性声明的 clean 过滤器，索引保存过滤结果，工作树保留原始字节。
#[test]
fn selected_untracked_file_uses_its_configured_clean_filter() {
    let fixture = writable_fixture();
    fixture.git(&["config", "filter.sample.clean", "git stripspace"]);
    fs::write(
        fixture.0.join(".git/info/attributes"),
        "filtered.txt filter=sample\n",
    )
    .unwrap();
    fs::write(fixture.0.join("filtered.txt"), "\n\nhello    \n\n").unwrap();
    toggle(&fixture.0, "filtered.txt", GitLayer::Untracked).unwrap();
    assert_eq!(fixture.git(&["show", ":filtered.txt"]), "hello\n");
    assert_eq!(
        fs::read(fixture.0.join("filtered.txt")).unwrap(),
        b"\n\nhello    \n\n"
    );
}

/// Windows 上外部进程允许读写但禁止替换索引时，提交仍已创建，恢复文件与警告必须同时保留。
#[cfg(windows)]
#[test]
fn committed_but_locked_index_returns_recovery_warning() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = writable_fixture();
    let root = &fixture.0;
    fs::write(root.join("a"), "staged\n").unwrap();
    fixture.git(&["add", "--", "a"]);
    let token = repository(root).unwrap().write_token;
    let index = root.join(".git/index");
    // FILE_SHARE_READ | FILE_SHARE_WRITE 模拟启用了读取共享、但未授予删除共享的索引查看器。
    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&index)
        .unwrap();
    let warning = commit_as_configured(root, &token, "已经创建")
        .unwrap()
        .expect("应给出恢复提示");
    assert_eq!(
        fixture.git(&["show", "-s", "--format=%s", "HEAD"]).trim(),
        "已经创建"
    );
    let (_, draft) = warning.split_once("已保留恢复索引：").unwrap();
    assert!(Path::new(draft).is_file());
    assert!(!root.join(".git/index.lock").exists());
    drop(guard);
}
