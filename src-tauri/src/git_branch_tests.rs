//! 仅使用具有独立身份、钩子和配置的一次性真实仓库，覆盖分支切换、并发写入与拒绝后的数据保留。

use super::{local_write_tests::writable_fixture, *};

/// 默认样本包含一个实际提交，所有测试共用相同的初始文件内容。
fn branch_fixture() -> Fixture {
    let fixture = writable_fixture();
    fs::write(fixture.0.join("tracked"), "base\n").unwrap();
    fixture.git(&["add", "--", "tracked"]);
    fixture.git(&["commit", "-m", "初始提交"]);
    fixture
}

/// 复现前端拿到仓库快照时的版本，未跟踪内容不应自行改变这个令牌。
fn token(project: &Path) -> String {
    repository(project).unwrap().write_token
}

/// 读取完整 HEAD，断言新建分支恰好从用户确认过的提交出发。
fn head(fixture: &Fixture) -> String {
    fixture.git(&["rev-parse", "HEAD"]).trim().to_owned()
}

/// 离线构造远端引用和符号别名，地址不可访问，确保读取不依赖服务器。
fn remote_fixture() -> Fixture {
    let fixture = branch_fixture();
    fixture.git(&["remote", "add", "origin", "https://example.invalid/offline"]);
    fixture.git(&["update-ref", REMOTE, "HEAD"]);
    fixture.git(&["symbolic-ref", "refs/remotes/origin/HEAD", REMOTE]);
    fixture
}

/// 固定多层级远端引用，所有写入请求均使用完整名称。
const REMOTE: &str = "refs/remotes/origin/feature/x";

/// 同名未关联分支不能误绑。异名新建从远端起步，已有分支切换保留本地独有提交。
#[test]
fn remote_switch_preserves_local_tip() {
    let f = remote_fixture();
    let root = &f.0;
    let oid = head(&f);
    f.git(&["branch", "feature/x"]);
    f.git(&["commit", "--allow-empty", "-m", "前进"]);
    let expected = token(root);
    let rows = branches::remote_list(root, &expected).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].branch, "feature/x");
    assert!(rows[0].tracking.is_empty());
    assert!(branches::switch_tracking(
        root,
        &expected,
        "feature/x",
        false,
        Some(&oid),
        REMOTE,
        &oid
    )
    .is_err());
    assert_eq!(
        branches::switch_tracking(root, &expected, "mine", true, None, REMOTE, &oid).unwrap(),
        None
    );
    assert_eq!(head(&f), oid);
    assert_eq!(
        f.git(&["rev-parse", "--symbolic-full-name", "@{u}"]).trim(),
        REMOTE
    );
    f.git(&["commit", "--allow-empty", "-m", "本地"]);
    let local = head(&f);
    f.git(&["switch", "main"]);
    let expected = token(root);
    assert!(
        branches::switch_tracking(root, &expected, "mine", false, Some(&oid), REMOTE, &oid)
            .is_err()
    );
    assert_eq!(
        branches::switch_tracking(root, &expected, "mine", false, Some(&local), REMOTE, &oid)
            .unwrap(),
        None
    );
    assert_eq!(head(&f), local);
}

/// 确认后工作区、公共配置锁、工作树占用、跟踪关系或远端提交改变，原检出必须保持不动。
#[test]
fn remote_switch_rejects_stale_or_unsafe_targets() {
    let f = remote_fixture();
    let root = &f.0;
    let oid = head(&f);
    f.git(&["branch", "--track", "mine", REMOTE]);
    f.git(&["commit", "--allow-empty", "-m", "另一个提交"]);
    let expected = token(root);
    let create = || branches::switch_tracking(root, &expected, "new", true, None, REMOTE, &oid);
    let switch =
        || branches::switch_tracking(root, &expected, "mine", false, Some(&oid), REMOTE, &oid);
    fs::write(root.join("dirty"), "保留").unwrap();
    assert!(create().is_err());
    fs::remove_file(root.join("dirty")).unwrap();
    fs::write(root.join(".git/config.lock"), "锁").unwrap();
    assert!(create().is_err());
    fs::remove_file(root.join(".git/config.lock")).unwrap();
    let outside = Fixture::new();
    let linked = outside.0.join("linked");
    f.git(&["worktree", "add", linked.to_str().unwrap(), "mine"]);
    let rows = branches::remote_list(root, &expected).unwrap();
    assert!(rows[0].tracking[0].worktree_path.is_some());
    assert!(switch().is_err());
    f.git(&["worktree", "remove", linked.to_str().unwrap()]);
    f.git(&["branch", "--unset-upstream", "mine"]);
    assert!(switch().is_err());
    f.git(&["update-ref", REMOTE, "HEAD"]);
    assert!(create().is_err());
    assert_eq!(f.git(&["branch", "--show-current"]).trim(), "main");
    assert!(f.git(&["branch", "--list", "new"]).is_empty());
}

/// 普通切换前从真实分支清单取目标版本，模拟两次桌面命令的调用顺序。
fn select(project: &Path, name: &str) -> Result<Option<String>, String> {
    let expected = token(project);
    let list = branches::list(project, &expected)?;
    let branch = list.branches.iter().find(|item| item.name == name).unwrap();
    branches::switch(project, &expected, name, false, Some(&branch.oid))
}

/// 列表限于本地直接引用，序列化字段与桌面协议一致；真实切换仅更新目标分支有差异的其他文件。
#[test]
fn local_list_and_switch_preserve_both_change_layers() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let initial = head(&fixture);
    fixture.git(&["switch", "-c", "功能/本地"]);
    fs::write(root.join("extra"), "target\n").unwrap();
    fixture.git(&["add", "--", "extra"]);
    fixture.git(&["commit", "-m", "目标提交"]);
    let target = head(&fixture);
    fixture.git(&["switch", "main"]);
    fixture.git(&["tag", "v1"]);
    fixture.git(&["update-ref", "refs/remotes/origin/remote", "HEAD"]);
    fixture.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
    let sub = root.join("子 项目");
    fs::create_dir(&sub).unwrap();
    fs::write(root.join("tracked"), "staged\n").unwrap();
    fixture.git(&["add", "--", "tracked"]);
    fs::write(root.join("tracked"), "working\n").unwrap();
    fs::write(root.join("untracked"), "personal\n").unwrap();

    let snapshot = repository(&sub).unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let list = branches::list(&sub, &snapshot.write_token).unwrap();
    let json = serde_json::to_value(&list).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "branches": [
                {"name":"main","oid":initial,"worktreePath":snapshot.root},
                {"name":"功能/本地","oid":target,"worktreePath":null}
            ],
            "blockedReason":null
        })
    );
    assert_eq!(head(&fixture), initial);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(
        branches::switch(&sub, &snapshot.write_token, "新建/保留改动", true, None).unwrap(),
        None
    );
    assert_eq!(head(&fixture), initial);
    assert_eq!(
        fixture.git(&["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/新建/保留改动"
    );
    assert_eq!(select(&sub, "功能/本地").unwrap(), None);
    assert_eq!(head(&fixture), target);
    assert_eq!(repository(&sub).unwrap().branch, "功能/本地");
    assert_eq!(fixture.git(&["show", ":tracked"]), "staged\n");
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"working\n");
    assert_eq!(fs::read(root.join("untracked")).unwrap(), b"personal\n");
    assert_eq!(fs::read(root.join("extra")).unwrap(), b"target\n");
    assert!(fixture.git(&["stash", "list"]).is_empty());
}

/// 分离 HEAD 的显示短名不能被当作当前分支；新分支落在分离提交，也能直接返回已有本地分支。
#[test]
fn detached_head_can_create_or_switch_without_moving_original_branch() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let base = head(&fixture);
    fixture.git(&["commit", "--allow-empty", "-m", "第二个提交"]);
    let tip = head(&fixture);
    fixture.git(&["switch", "--detach", &base]);
    let snapshot = repository(root).unwrap();
    assert_eq!(snapshot.head_state, "detached");
    let list = branches::list(root, &snapshot.write_token).unwrap();
    assert!(list.blocked_reason.is_none());
    assert!(list.branches[0].worktree_path.is_none());
    assert_eq!(
        branches::switch(root, &snapshot.write_token, "保留提交", true, None).unwrap(),
        None
    );
    assert_eq!(head(&fixture), base);
    assert_eq!(fixture.git(&["rev-parse", "main"]).trim(), tip);
    fixture.git(&["switch", "--detach"]);
    assert_eq!(select(root, "main").unwrap(), None);
    assert_eq!(head(&fixture), tip);
    assert_eq!(fixture.git(&["rev-parse", "保留提交"]).trim(), base);

    // 分离状态产生独立提交后，切回主分支必须保留 Git 的孤立提交警告及可用于找回的完整标识。
    fixture.git(&["switch", "--detach"]);
    fixture.git(&["commit", "--allow-empty", "-m", "暂未建分支的提交"]);
    let isolated = head(&fixture);
    let warning = select(root, "main").unwrap().unwrap();
    assert!(warning.contains("分离提交") && warning.contains(&isolated));
    assert_eq!(head(&fixture), tip);
}

/// 对比被拒绝前后的分支、真实索引字节及磁盘内容，防止误用强切、自动搁置或默认覆盖忽略文件。
#[test]
fn refuses_to_overwrite_tracked_untracked_or_ignored_files() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let initial = head(&fixture);
    fixture.git(&["switch", "-c", "target"]);
    for path in ["tracked", "collision"] {
        fs::write(root.join(path), "target\n").unwrap();
    }
    fixture.git(&["add", "--", "."]);
    fixture.git(&["commit", "-m", "修改已跟踪文件并新增另一个文件"]);
    let oid = head(&fixture);
    fixture.git(&["switch", "main"]);

    for scenario in ["未暂存", "已暂存", "未跟踪", "忽略"] {
        let path = if matches!(scenario, "未跟踪" | "忽略") {
            "collision"
        } else {
            "tracked"
        };
        if scenario == "未跟踪" {
            fs::write(root.join("tracked"), "base\n").unwrap();
            fixture.git(&["add", "--", "tracked"]);
        }
        if scenario == "忽略" {
            fs::write(root.join(".git/info/exclude"), "collision\n").unwrap();
        }
        fs::write(root.join(path), scenario).unwrap();
        if scenario == "已暂存" {
            fixture.git(&["add", "--", path]);
        }
        let index = fs::read(root.join(".git/index")).unwrap();
        let error = branches::switch(root, &token(root), "target", false, Some(&oid)).unwrap_err();
        assert!(
            error.contains("覆盖") && error.contains(path),
            "{scenario}：{error}"
        );
        assert_eq!(
            fixture.git(&["symbolic-ref", "HEAD"]).trim(),
            "refs/heads/main"
        );
        assert_eq!(head(&fixture), initial);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        assert_eq!(fs::read(root.join(path)).unwrap(), scenario.as_bytes());
        assert!(!root.join(".git/index.lock").exists());
    }
}

/// 原生切换会重建被用户删除、目标又改过的文件；目标未改变这个文件时仍应允许携带删除。
#[test]
fn preserves_unstaged_deletion_when_target_changes_the_same_file() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    fixture.git(&["branch", "unchanged"]);
    fixture.git(&["switch", "-c", "modified"]);
    fs::write(root.join("tracked"), "modified\n").unwrap();
    fixture.git(&["commit", "-am", "更新同一文件"]);
    fixture.git(&["switch", "main"]);
    fs::remove_file(root.join("tracked")).unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let error = select(root, "modified").unwrap_err();
    assert!(
        error.contains("删除") && error.contains("tracked"),
        "{error}"
    );
    assert_eq!(repository(root).unwrap().branch, "main");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert!(!root.join("tracked").exists());
    assert_eq!(select(root, "unchanged").unwrap(), None);
    assert!(!root.join("tracked").exists());
}

/// 若检出会移除项目的最后一个受跟踪文件，用户仍须能从当前工作台返回，不能静默丢失入口。
#[test]
fn nested_switch_protects_project_path_and_allows_untracked_subdirectories() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let sub = root.join("目录/我的 项目");
    fixture.git(&["branch", "without-project"]);
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("readme"), "初始内容\n").unwrap();
    fixture.git(&["add", "--", "."]);
    fixture.git(&["commit", "-m", "加入子项目"]);
    fixture.git(&["switch", "-c", "rename-file"]);
    fixture.git(&["mv", "--", "目录/我的 项目/readme", "目录/我的 项目/new"]);
    fixture.git(&["commit", "-m", "仅替换项目内的文件"]);
    fixture.git(&["switch", "main"]);
    let original = token(&sub);
    let error = select(&sub, "without-project").unwrap_err();
    assert!(
        error.contains("仓库根目录") && error.contains("我的 项目"),
        "{error}"
    );
    assert_eq!(token(&sub), original);
    assert_eq!(
        fs::read_to_string(sub.join("readme")).unwrap(),
        "初始内容\n"
    );
    assert_eq!(select(&sub, "rename-file").unwrap(), None);
    assert!(sub.join("new").is_file());
    // 无受跟踪内容的本地目录不会因检出其他路径而消失。
    let local = root.join("本地空目录");
    fs::create_dir(&local).unwrap();
    assert_eq!(select(&local, "without-project").unwrap(), None);
    assert!(local.is_dir());
    assert!(!sub.exists());
    assert_eq!(select(root, "main").unwrap(), None);
    assert!(sub.join("readme").is_file());
}

/// 当目标以普通文件取代本地目录或它的上级目录时，即使目录为空也应拒绝。
#[test]
fn nested_switch_rejects_blobs_replacing_a_project_or_parent() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    fixture.git(&["switch", "-c", "blob"]);
    fs::write(root.join("project"), "file\n").unwrap();
    fixture.git(&["add", "--", "project"]);
    fixture.git(&["commit", "-m", "创建与目录同名的文件"]);
    fixture.git(&["switch", "main"]);
    let sub = root.join("project/child");
    fs::create_dir_all(&sub).unwrap();
    for path in [sub.parent().unwrap(), &sub] {
        assert!(select(path, "blob").unwrap_err().contains("仓库根目录"));
        assert!(sub.is_dir());
        assert_eq!(repository(path).unwrap().branch, "main");
    }
}

/// 页面打开后其他客户端可以修改分支、HEAD 或索引；清单版本和目标提交必须分别核对。
#[test]
fn rejects_stale_source_index_and_target_without_creating_refs() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let old_target = head(&fixture);
    fixture.git(&["branch", "target"]);
    fixture.git(&["commit", "--allow-empty", "-m", "移动当前提交"]);
    let expected = token(root);
    let tip = head(&fixture);
    fixture.git(&["update-ref", "refs/heads/target", &tip, &old_target]);
    assert_eq!(token(root), expected);
    assert!(
        branches::switch(root, &expected, "target", false, Some(&old_target))
            .unwrap_err()
            .contains("目标分支的提交已变化")
    );
    fixture.git(&["branch", "-d", "target"]);
    fixture.git(&["update-ref", "refs/remotes/origin/target", &tip]);
    assert!(
        branches::switch(root, &expected, "target", false, Some(&tip))
            .unwrap_err()
            .contains("不存在")
    );
    fs::write(root.join("tracked"), "external\n").unwrap();
    fixture.git(&["add", "--", "tracked"]);
    assert!(branches::list(root, &expected)
        .unwrap_err()
        .contains("已变化"));
    assert!(branches::switch(root, &expected, "stale", true, None)
        .unwrap_err()
        .contains("已变化"));
    let current = token(root);
    fixture.git(&["switch", "-c", "external"]);
    assert!(branches::switch(root, &current, "stale", true, None)
        .unwrap_err()
        .contains("已变化"));
    assert_eq!(fixture.git(&["show", ":tracked"]), "external\n");
    assert_eq!(fixture.git(&["branch", "--list", "target", "stale"]), "");
    assert_eq!(repository(root).unwrap().branch, "external");
}

/// Git 允许部分名称被解释为特殊表达式、已有提交或其他引用，桌面接口只接受唯一的字面本地分支名。
#[test]
fn rejects_invalid_ambiguous_names_and_mismatched_arguments() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let oid = head(&fixture);
    fixture.git(&["switch", "-c", "earlier"]);
    fixture.git(&["switch", "main"]);
    fixture.git(&["config", "core.warnAmbiguousRefs", "false"]);
    fixture.git(&["branch", "duplicate"]);
    fixture.git(&["tag", "duplicate"]);
    fixture.git(&["tag", "tag-only"]);
    fixture.git(&["update-ref", "refs/remotes/origin/remote", "HEAD"]);
    let expected = token(root);
    for name in [
        "",
        " ",
        "a\0b",
        "a b",
        "ref..bad",
        "--force",
        "-",
        "HEAD",
        "MERGE_HEAD",
        "ORIG_HEAD",
        "@",
        "@{-1}",
        "(detached)",
        "refs/heads/fake",
        &oid,
        &oid[..8],
        "tag-only",
        "origin/remote",
    ] {
        assert!(
            branches::switch(root, &expected, name, true, None).is_err(),
            "{name:?}"
        );
    }
    assert!(branches::switch(root, &expected, "earlier", true, None)
        .unwrap_err()
        .contains("已存在"));
    assert!(
        branches::switch(root, &expected, "duplicate", false, Some(&oid))
            .unwrap_err()
            .contains("歧义")
    );
    assert!(branches::switch(root, &expected, "new", true, Some(&oid)).is_err());
    assert!(branches::switch(root, &expected, "earlier", false, None).is_err());
    assert!(branches::switch(root, &expected, "earlier", false, Some("HEAD")).is_err());
    assert!(branches::switch(root, &expected, "main", false, Some(&oid))
        .unwrap_err()
        .contains("已在"));
    assert_eq!(token(root), expected);
    assert_eq!(branches::list(root, &expected).unwrap().branches.len(), 3);
}

/// 页面禁用原因与写入口一致。操作标记和外部锁不会改变令牌，必须在用户真正操作时重新检查。
#[test]
fn unborn_in_progress_and_locked_states_block_both_commands_consistently() {
    let empty = writable_fixture();
    let expected = token(&empty.0);
    let list = branches::list(&empty.0, &expected).unwrap();
    assert!(list.branches.is_empty());
    assert!(list.blocked_reason.unwrap().contains("首次提交"));
    assert!(branches::switch(&empty.0, &expected, "new", true, None)
        .unwrap_err()
        .contains("首次提交"));

    let fixture = branch_fixture();
    let root = &fixture.0;
    let expected = token(root);
    let oid = head(&fixture);
    fixture.git(&["branch", "ready"]);
    for (marker, message) in [
        ("MERGE_HEAD", "合并"),
        ("CHERRY_PICK_HEAD", "拣选"),
        ("REVERT_HEAD", "还原"),
        ("rebase-merge", "变基"),
        ("rebase-apply", "变基"),
        ("sequencer", "提交序列"),
        ("BISECT_START", "二分查找"),
        ("BISECT_LOG", "二分查找"),
        ("index.lock", "锁定"),
        ("HEAD.lock", "更新 HEAD"),
    ] {
        let path = root.join(".git").join(marker);
        let directory = matches!(marker, "rebase-merge" | "rebase-apply" | "sequencer");
        if directory {
            fs::create_dir(&path).unwrap();
        } else {
            fs::write(&path, &oid).unwrap();
        }
        let reason = branches::list(root, &expected)
            .unwrap()
            .blocked_reason
            .unwrap();
        assert!(reason.contains(message), "{marker}：{reason}");
        assert_eq!(
            branches::switch(root, &expected, "ready", false, Some(&oid)).unwrap_err(),
            reason
        );
        if directory {
            fs::remove_dir(path).unwrap();
        } else {
            assert_eq!(fs::read_to_string(&path).unwrap(), oid);
            fs::remove_file(path).unwrap();
        }
    }
    assert_eq!(select(root, "ready").unwrap(), None);
}

/// 通过三棵真实提交树构造未合并索引，不放置 MERGE_HEAD，确保冲突本身就能阻止切换。
#[test]
fn conflicted_index_blocks_switch_even_without_operation_markers() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let base = head(&fixture);
    fixture.git(&["switch", "-c", "other"]);
    fs::write(root.join("tracked"), "other\n").unwrap();
    fixture.git(&["commit", "-am", "另一侧"]);
    fixture.git(&["switch", "main"]);
    fs::write(root.join("tracked"), "ours\n").unwrap();
    fixture.git(&["commit", "-am", "当前侧"]);
    fixture.git(&["read-tree", "-m", &base, "main", "other"]);
    let conflicts = fixture.git(&["ls-files", "--unmerged"]);
    assert!(!conflicts.is_empty());
    let expected = token(root);
    let reason = branches::list(root, &expected)
        .unwrap()
        .blocked_reason
        .unwrap();
    assert!(reason.contains("冲突"));
    assert_eq!(
        branches::switch(root, &expected, "new", true, None).unwrap_err(),
        reason
    );
    assert_eq!(fixture.git(&["ls-files", "--unmerged"]), conflicts);
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"ours\n");
}

/// 关联工作树各有自己的管理目录和索引，主工作树不能检出其占用的分支，也不能新建其无提交分支。
#[test]
fn linked_worktree_paths_and_unborn_reservations_are_respected() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let outside = Fixture::new();
    let linked = outside.0.join("关联 工作树");
    let path = linked.to_str().unwrap();
    let expected = token(root);
    let oid = head(&fixture);
    fixture.git(&["branch", "reserved"]);
    assert!(branches::list(root, &expected)
        .unwrap()
        .branches
        .iter()
        .find(|item| item.name == "reserved")
        .unwrap()
        .worktree_path
        .is_none());
    fixture.git(&["worktree", "add", path, "reserved"]);
    let sub = linked.join("子目录");
    fs::create_dir(&sub).unwrap();
    let linked_view = repository(&sub).unwrap();
    let error = branches::switch(root, &expected, "reserved", false, Some(&oid)).unwrap_err();
    assert!(
        error.contains("占用") && error.contains(&linked_view.root),
        "{error}"
    );
    let list = branches::list(&sub, &linked_view.write_token).unwrap();
    assert_eq!(
        list.branches[0].worktree_path.as_ref().unwrap(),
        &repository(root).unwrap().root
    );
    assert_eq!(
        list.branches[1].worktree_path.as_ref().unwrap(),
        &linked_view.root
    );
    assert!(select(&sub, "main").unwrap_err().contains("占用"));

    let git_dir = write::git_directory(&linked, "--absolute-git-dir").unwrap();
    fs::write(git_dir.join("MERGE_HEAD"), &oid).unwrap();
    assert!(branches::list(&sub, &linked_view.write_token)
        .unwrap()
        .blocked_reason
        .unwrap()
        .contains("合并"));
    assert!(branches::list(root, &expected)
        .unwrap()
        .blocked_reason
        .is_none());
    fs::remove_file(git_dir.join("MERGE_HEAD")).unwrap();
    assert_eq!(
        branches::switch(&sub, &linked_view.write_token, "linked-new", true, None).unwrap(),
        None
    );
    assert_eq!(select(root, "reserved").unwrap(), None);
    fixture.git(&["-C", path, "switch", "--orphan", "not-born"]);
    assert!(branches::switch(root, &token(root), "not-born", true, None)
        .unwrap_err()
        .contains("占用"));
    assert_eq!(repository(&linked).unwrap().head_state, "unborn");
    assert_eq!(repository(root).unwrap().branch, "reserved");
}

/// 仅在临时样本中写入可执行的检出钩子，既能模拟阻塞阶段也能模拟大量诊断后的失败。
fn post_checkout(root: &Path, script: &str) {
    let hook = root.join(".git/fixture-hooks/post-checkout");
    fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// 分支切换进入真实 post-checkout 后 Git 已释放 index.lock，根和子项目仍互斥，直到钩子结束。
#[test]
fn worktree_write_guard_covers_root_nested_project_staging_and_commit() {
    use std::time::{Duration, Instant};

    let fixture = branch_fixture();
    let root = &fixture.0;
    let sub = root.join("嵌套");
    fs::create_dir(&sub).unwrap();
    fs::write(root.join("tracked"), "staged\n").unwrap();
    fixture.git(&["add", "--", "tracked"]);
    let expected = token(&sub);
    // 用文件握手而非固定延迟，慢机器也能在钩子内检查并发；异常退出时循环有界。
    post_checkout(
        root,
        r#"
        : > .git/entered
        remaining=300
        while test ! -f .git/resume; do
            test "$remaining" -gt 0 || exit 1
            remaining=$((remaining - 1))
            sleep 0.1
        done
    "#,
    );
    thread::scope(|scope| {
        let switching = scope.spawn(|| branches::switch(&sub, &expected, "new", true, None));
        let deadline = Instant::now() + Duration::from_secs(30);
        while !root.join(".git/entered").exists() {
            assert!(
                !switching.is_finished() && Instant::now() < deadline,
                "未能进入检出钩子"
            );
            thread::sleep(Duration::from_millis(20));
        }
        let view = repository(root).unwrap();
        let locked = root.join(".git/index.lock").exists();
        let stage = write::set_staged(root, &view.changes[0], &view.write_token);
        let commit = write::commit(&sub, &view.write_token, "不可抢占", "尚未核对身份");
        let switch = branches::switch(root, &view.write_token, "second", true, None);
        fs::write(root.join(".git/resume"), "").unwrap();
        assert_eq!(switching.join().unwrap().unwrap(), None);
        assert_eq!(view.branch, "new");
        assert!(!locked);
        assert!(stage.unwrap_err().contains("其他 Git 写入"));
        assert!(commit.unwrap_err().contains("其他 Git 写入"));
        assert!(switch.unwrap_err().contains("其他 Git 写入"));
    });
    assert_eq!(fixture.git(&["show", ":tracked"]), "staged\n");
    assert_eq!(select(root, "main").unwrap(), None);
    assert!(!root.join(".git/index.lock").exists());
}

/// 两棵关联工作树从各自快照同时争用一个空闲分支时，进程内目标登记与重新读取占用共同保证唯一检出。
#[test]
fn simultaneous_linked_switches_cannot_both_claim_a_free_branch() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let outside = Fixture::new();
    let linked = outside.0.join("并发关联工作树");
    fixture.git(&["worktree", "add", "-b", "linked", linked.to_str().unwrap()]);
    fixture.git(&["branch", "free"]);
    let oid = head(&fixture);
    let first = token(root);
    let second = token(&linked);
    let start = std::sync::Barrier::new(2);
    let (a, b) = thread::scope(|scope| {
        let other = scope.spawn(|| {
            start.wait();
            branches::switch(&linked, &second, "free", false, Some(&oid))
        });
        start.wait();
        let current = branches::switch(root, &first, "free", false, Some(&oid));
        (current, other.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} / {b:?}");
    let left = repository(root).unwrap().branch;
    let right = repository(&linked).unwrap().branch;
    assert!(matches!(
        (left.as_str(), right.as_str()),
        ("free", "linked") | ("main", "free")
    ));
}

/// post-checkout 的失败发生在真实 HEAD 更新之后，大量钩子输出也不能杀掉 Git 或把成功切换误报成拒绝。
#[test]
fn post_checkout_failure_returns_bounded_warning_after_actual_switch() {
    let fixture = branch_fixture();
    let root = &fixture.0;
    let oid = head(&fixture);
    post_checkout(root, "printf 'hook-failed:%20000s' x >&2\nexit 1");
    let warning = branches::switch(root, &token(root), "created", true, None)
        .unwrap()
        .unwrap();
    assert!(
        warning.contains("已切换")
            && warning.contains("post-checkout")
            && warning.contains("hook-failed"),
        "{warning}"
    );
    assert!(warning.len() < ERROR_LIMIT + 512);
    assert_eq!(head(&fixture), oid);
    assert_eq!(repository(root).unwrap().branch, "created");
    assert!(select(root, "main").unwrap().unwrap().contains("已切换"));
    assert_eq!(repository(root).unwrap().branch, "main");
}
