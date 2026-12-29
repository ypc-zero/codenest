//! 快进集成测试。所有上游都由一次性本地对象和跟踪引用构造，不使用真实网络、用户身份或用户钩子。

use super::{local_write_tests::writable_fixture, *};

/// 不可达的演示地址只用于让 Git 解析常规远端跟踪规则。
const UPSTREAM: &str = "refs/remotes/east/next";

/// 构造两个上游独有提交，其中第一步新增的临时文件已在第二步撤销，净变化仅含 tracked。
fn sample() -> Fixture {
    let fixture = writable_fixture();
    let root = &fixture.0;
    fs::write(root.join("tracked"), "base\n").unwrap();
    fs::write(root.join("local"), "unchanged\n").unwrap();
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-m", "共同起点"]);
    fixture.git(&["switch", "-c", "next"]);
    fs::write(root.join("temp"), "temporary\n").unwrap();
    fixture.git(&["add", "temp"]);
    fixture.git(&["commit", "-m", "增加临时文件"]);
    fixture.git(&["rm", "temp"]);
    fs::write(root.join("tracked"), "incoming\n").unwrap();
    fixture.git(&["commit", "-am", "更新文件"]);
    fixture.git(&["remote", "add", "east", "https://fixture.invalid/git"]);
    fixture.git(&["update-ref", UPSTREAM, "HEAD"]);
    fixture.git(&["switch", "main"]);
    fixture.git(&["branch", "--set-upstream-to=east/next"]);
    fixture
}

/// 获取真实的工作台写入版本，随后通过公开入口读取预览。
fn inspect(project: &Path) -> (String, advance::AdvancePreview) {
    let expected = repository(project).unwrap().write_token;
    let view = advance::preview(project, &expected).unwrap();
    (expected, view)
}

/// 读取实际 HEAD，避免只检查前端反馈，漏掉工作区或真实检出状态变化。
fn head(fixture: &Fixture) -> String {
    fixture.git(&["rev-parse", "HEAD"]).trim().to_owned()
}

/// 预览固定两个端点，逐提交分页与净差异互不影响。移动上游后旧预览仍可读但不能写入。
#[test]
fn read_only_comparison_stays_pinned_but_confirm_expires() {
    let fixture = sample();
    let root = &fixture.0;
    let original = head(&fixture);
    let index = fs::read(root.join(".git/index")).unwrap();
    let refs = fixture.git(&["show-ref"]);
    let (expected, view) = inspect(root);
    assert_eq!(view.branch, "main");
    assert_eq!(view.upstream, "east/next");
    assert_eq!((view.ahead, view.behind), (0, 2));
    assert_eq!(view.comparison.head, original);
    assert_eq!(view.comparison.base.as_ref(), Some(&original));
    assert!(view.blocked_reason.is_none(), "{:?}", view.blocked_reason);
    let first = view.comparison.page(root, 0, 1).unwrap();
    assert_eq!(first.commits[0].oid, view.comparison.target);
    assert!(first.has_more);
    assert_eq!(fixture.git(&["show-ref"]), refs);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    fixture.git(&["update-ref", UPSTREAM, "next~1"]);
    let second = view.comparison.page(root, 1, 1).unwrap();
    assert_eq!(second.commits[0].subject, "增加临时文件");
    assert!(!second.has_more);
    let files = view.comparison.files(root).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "tracked");
    let patch = view.comparison.diff(root, "tracked", None).unwrap();
    assert!(patch.content.contains("+incoming"));
    let token = view.token.as_deref().unwrap();
    assert!(advance::apply(root, &expected, token)
        .unwrap_err()
        .contains("已变化"));
    let mut tampered = view.comparison;
    tampered.base = Some(tampered.target.clone());
    assert!(tampered.files(root).is_err());
    assert_eq!(head(&fixture), original);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"base\n");
    assert!(!root.join(".git/FETCH_HEAD").exists());
}

/// 用户配置要求自动搁置、压缩或强制创建合并提交时仍只允许精确快进，保留无关未暂存和未跟踪内容。
#[test]
fn fast_forward_pins_oid_and_keeps_unrelated_edits_without_autostash() {
    let fixture = sample();
    let root = &fixture.0;
    let original = head(&fixture);
    let target = fixture.git(&["rev-parse", "next"]).trim().to_owned();
    fixture.git(&["config", "branch.main.mergeOptions", "--squash --autostash"]);
    fixture.git(&["config", "merge.ff", "false"]);
    fixture.git(&["config", "merge.autostash", "true"]);
    fixture.git(&["update-ref", &format!("refs/tags/{target}"), &original]);
    fs::write(root.join("local"), "draft\n").unwrap();
    fs::write(root.join("中文草稿"), "keep").unwrap();
    let (expected, view) = inspect(root);
    assert_eq!(view.comparison.target, target);
    let token = view.token.as_deref().unwrap();
    assert_eq!(advance::apply(root, &expected, token).unwrap(), None);
    assert_eq!(head(&fixture), target);
    assert_eq!(fixture.git(&["rev-parse", "ORIG_HEAD"]).trim(), original);
    assert_eq!(fixture.git(&["show", ":tracked"]), "incoming\n");
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"incoming\n");
    assert_eq!(fs::read(root.join("local")).unwrap(), b"draft\n");
    assert_eq!(fs::read(root.join("中文草稿")).unwrap(), b"keep");
    assert_eq!(fixture.git(&["stash", "list"]), "");
    assert_eq!(fixture.git(&["diff", "--cached", "--name-only"]), "");
    assert!(advance::apply(root, &expected, token).is_err());
    let (_, synced) = inspect(root);
    assert_eq!(synced.behind, 0);
    assert!(synced.token.is_none() && synced.blocked_reason.unwrap().contains("一致"));
}

/// 分叉仅展示共同祖先到上游的文件，不能把本地独有文件误列成上游删除。
#[test]
fn diverged_branches_are_preview_only_and_unrelated_history_has_no_base() {
    let fixture = sample();
    let root = &fixture.0;
    let base = head(&fixture);
    fs::write(root.join("private"), "only here").unwrap();
    fixture.git(&["add", "private"]);
    fixture.git(&["commit", "-m", "只存在于本地"]);
    let local = head(&fixture);
    let (expected, view) = inspect(root);
    assert_eq!((view.ahead, view.behind), (1, 2));
    assert!(view.token.is_none() && view.blocked_reason.unwrap().contains("分叉"));
    assert_eq!(view.comparison.base, Some(base));
    let files = view.comparison.files(root).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "tracked");
    assert!(advance::apply(root, &expected, "").is_err());
    let other = fixture.git(&["commit-tree", "HEAD^{tree}", "-m", "另一段历史"]);
    fixture.git(&["update-ref", UPSTREAM, other.trim()]);
    let (_, unrelated) = inspect(root);
    assert!(unrelated.token.is_none() && unrelated.comparison.base.is_none());
    assert!(unrelated.comparison.files(root).is_err());
    assert_eq!(
        unrelated
            .comparison
            .page(root, 0, 10)
            .unwrap()
            .commits
            .len(),
        1
    );
    fixture.git(&["update-ref", UPSTREAM, "HEAD~1"]);
    let (_, ahead) = inspect(root);
    assert_eq!((ahead.ahead, ahead.behind), (1, 0));
    assert!(ahead.token.is_none() && ahead.blocked_reason.unwrap().contains("领先"));
    assert_eq!(head(&fixture), local);
    assert_eq!(fs::read(root.join("private")).unwrap(), b"only here");
}

/// 相同目标对象也不能跨跟踪配置、分支或项目重放。不存在、间接指向及多重上游不得写入。
#[test]
fn confirm_is_bound_to_project_branch_and_exact_upstream() {
    let fixture = sample();
    let root = &fixture.0;
    let original = head(&fixture);
    let (expected, view) = inspect(root);
    let token = view.token.as_deref().unwrap();
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    assert!(view.comparison.files(&sub).is_err());
    assert!(advance::apply(&sub, &expected, token).is_err());
    fixture.git(&["update-ref", "refs/remotes/east/other", "next"]);
    fixture.git(&["config", "branch.main.merge", "refs/heads/other"]);
    assert!(advance::apply(root, &expected, token).is_err());
    fixture.git(&["config", "--add", "branch.main.merge", "refs/heads/next"]);
    assert!(inspect(root).1.token.is_none());
    fixture.git(&[
        "config",
        "--replace-all",
        "branch.main.merge",
        "refs/heads/alias",
    ]);
    fixture.git(&["symbolic-ref", "refs/remotes/east/alias", UPSTREAM]);
    assert!(inspect(root).1.token.is_none());
    fixture.git(&["config", "branch.main.merge", "refs/heads/gone"]);
    assert!(advance::preview(root, &expected)
        .unwrap_err()
        .contains("没有对应"));
    fixture.git(&["switch", "-c", "sibling"]);
    assert!(advance::apply(root, &expected, token).is_err());
    let sibling = repository(root).unwrap();
    assert!(advance::preview(root, &sibling.write_token)
        .unwrap_err()
        .contains("未设置"));
    fixture.git(&["switch", "--detach"]);
    let detached = repository(root).unwrap();
    assert!(advance::preview(root, &detached.write_token)
        .unwrap_err()
        .contains("分离"));
    assert_eq!(head(&fixture), original);
}

/// 确认前新增的文件风险、锁和多步骤操作不能靠旧令牌绕过，尤其是没有进入令牌的未暂存内容。
#[test]
fn confirm_rechecks_index_local_files_and_operation_locks() {
    let fixture = sample();
    let root = &fixture.0;
    let (expected, view) = inspect(root);
    let token = view.token.as_deref().unwrap();
    let original = head(&fixture);
    let index = fs::read(root.join(".git/index")).unwrap();
    for marker in [
        "index.lock",
        "MERGE_HEAD",
        "refs/heads/main.lock",
        "ORIG_HEAD.lock",
    ] {
        let file = root.join(".git").join(marker);
        fs::write(&file, &original).unwrap();
        assert!(advance::apply(root, &expected, token).is_err(), "{marker}");
        assert_eq!(fs::read_to_string(&file).unwrap(), original);
        fs::remove_file(file).unwrap();
    }
    fs::write(root.join("tracked"), "edited\n").unwrap();
    assert!(advance::apply(root, &expected, token).is_err());
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"edited\n");
    fs::write(root.join("tracked"), "base\n").unwrap();
    fs::write(root.join("local"), "staged\n").unwrap();
    fixture.git(&["add", "local"]);
    let staged = fs::read(root.join(".git/index")).unwrap();
    assert!(advance::apply(root, &expected, token).is_err());
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), staged);
    assert_eq!(fixture.git(&["show", ":local"]), "staged\n");
    assert_eq!(head(&fixture), original);
}

/// 关联工作树可以使用本地上游。共享仓库中的其他写入会阻止快进，成功后主工作树不受影响。
#[test]
fn linked_worktree_honors_shared_lock_and_its_own_head() {
    let fixture = sample();
    let original = head(&fixture);
    let outside = Fixture::new();
    let linked = outside.0.join("关联分支");
    let path = linked.to_str().unwrap();
    fixture.git(&["worktree", "add", "-b", "topic", path, "main"]);
    fixture.git(&["-C", path, "branch", "--set-upstream-to=next"]);
    let (expected, view) = inspect(&linked);
    let token = view.token.unwrap();
    let lock = write::WriteGuard::worktree(&fixture.0.join(".git")).unwrap();
    assert!(advance::apply(&linked, &expected, &token)
        .unwrap_err()
        .contains("其他 Git 写入"));
    drop(lock);
    advance::apply(&linked, &expected, &token).unwrap();
    assert_eq!(head(&fixture), original);
    assert_eq!(
        fixture.git(&["-C", path, "rev-parse", "HEAD"]).trim(),
        view.comparison.target
    );
    assert_eq!(fs::read(fixture.0.join("tracked")).unwrap(), b"base\n");
    assert_eq!(fs::read(linked.join("tracked")).unwrap(), b"incoming\n");
}

/// 外部替换对象和强制重复检出都可能使另一种工作树视图与比较端点不符，只保留只读能力。
#[test]
fn rejects_replaced_objects_and_multiply_checked_out_branches() {
    let fixture = sample();
    let root = &fixture.0;
    let original = head(&fixture);
    let (expected, view) = inspect(root);
    let token = view.token.unwrap();
    let replacement = format!("refs/replace/{}", view.comparison.target);
    fixture.git(&["update-ref", &replacement, &original]);
    let (_, replaced) = inspect(root);
    assert!(replaced.token.is_none());
    assert!(replaced.blocked_reason.unwrap().contains("替换"));
    assert_eq!(replaced.comparison.files(root).unwrap()[0].path, "tracked");
    assert!(advance::apply(root, &expected, &token).is_err());
    fixture.git(&["update-ref", "-d", &replacement]);
    let outside = Fixture::new();
    let linked = outside.0.join("重复检出");
    fixture.git(&[
        "worktree",
        "add",
        "--force",
        linked.to_str().unwrap(),
        "main",
    ]);
    assert!(advance::apply(root, &expected, &token)
        .unwrap_err()
        .contains("关联工作树"));
    assert_eq!(head(&fixture), original);
    for path in [root, &linked] {
        assert_eq!(fs::read(path.join("tracked")).unwrap(), b"base\n");
    }
}

/// Git 通常忽略 post-merge 的非零退出码。带诊断的失败要按真实落点给出警告，不回显钩子内容。
#[test]
fn post_merge_diagnostics_report_real_success_without_leaking_output() {
    let fixture = sample();
    let root = &fixture.0;
    let hook = root.join(".git/fixture-hooks/post-merge");
    fs::write(
        &hook,
        "#!/bin/sh\nprintf 'hook-private:%20000s' x >&2\nexit 1\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (expected, view) = inspect(root);
    let warning = advance::apply(root, &expected, &view.token.unwrap())
        .unwrap()
        .unwrap();
    assert!(warning.contains("已快进") && warning.contains("post-merge"));
    assert!(!warning.contains("hook-private"));
    assert_eq!(head(&fixture), view.comparison.target);
}
