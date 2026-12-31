//! 快进集成测试。所有上游都由一次性本地对象和跟踪引用构造，不使用真实网络、用户身份或用户钩子。

use super::{local_write_tests::writable_fixture, *};

#[path = "git_merge_tests.rs"]
mod merge_tests;

/// 不可达的演示地址只用于让 Git 解析常规远端跟踪规则。
const UPSTREAM: &str = "refs/remotes/east/next";

/// 同一来源和提交也不能混用两种确认。快进只更新当前分支，不改变跟踪配置。
#[test]
fn selected_forward_is_scoped() {
    let fixture = sample();
    let root = &fixture.0;
    let (expected, upstream) = inspect(root);
    let oid = &upstream.comparison.target;
    let view = advance::branch_compare(root, &expected, UPSTREAM, oid).unwrap();
    assert_eq!(view.upstream, UPSTREAM);
    let token = view.token.as_deref().unwrap();
    let run = |ticket, name| advance::branch_forward(root, &expected, ticket, name, oid);
    assert!(advance::apply(root, &expected, token).is_err());
    assert!(run(upstream.token.as_deref().unwrap(), UPSTREAM).is_err());
    assert!(run(token, "refs/heads/next").is_err());
    let lock = root.join(".git/refs/remotes/east/next.lock");
    fs::write(&lock, "").unwrap();
    assert!(run(token, UPSTREAM).is_err());
    fs::remove_file(lock).unwrap();
    fs::write(root.join("untracked"), "keep").unwrap();
    assert!(run(token, UPSTREAM).is_err());
    fs::remove_file(root.join("untracked")).unwrap();
    let config = fs::read(root.join(".git/config")).unwrap();
    run(token, UPSTREAM).unwrap();
    assert_eq!(&head(&fixture), oid);
    assert_eq!(fs::read(root.join(".git/config")).unwrap(), config);
}

/// 无上游时验证精确引用、占用、移动和纯领先范围，旧比较仍能按原提交读取。
#[test]
fn selected_local_is_pinned() {
    let fixture = sample();
    let root = &fixture.0;
    fixture.git(&["branch", "--unset-upstream"]);
    fixture.git(&["symbolic-ref", "refs/remotes/east/HEAD", UPSTREAM]);
    let expected = repository(root).unwrap().write_token;
    let oid = fixture.git(&["rev-parse", "next"]).trim().to_owned();
    let name = "refs/heads/next";
    let compare = |reference| advance::branch_compare(root, &expected, reference, &oid);
    for invalid in [
        "next",
        "refs/tags/next",
        "refs/remotes/east/HEAD",
        "refs/heads/ne*",
    ] {
        assert!(compare(invalid).is_err());
    }
    let view = compare(name).unwrap();
    let token = view.token.unwrap();
    let linked = tempfile::tempdir().unwrap();
    let path = linked.path().join("linked");
    fixture.git(&["worktree", "add", path.to_str().unwrap(), "next"]);
    assert!(advance::branch_forward(root, &expected, &token, name, &oid).is_err());
    fixture.git(&["worktree", "remove", path.to_str().unwrap()]);
    fixture.git(&["update-ref", name, "next~1"]);
    assert!(advance::branch_forward(root, &expected, &token, name, &oid).is_err());
    assert_eq!(view.comparison.page(root, 0, 2).unwrap().commits.len(), 2);
    fixture.git(&["branch", "old"]);
    let old = head(&fixture);
    let view = compare(UPSTREAM).unwrap();
    advance::branch_forward(root, &expected, &view.token.unwrap(), UPSTREAM, &oid).unwrap();
    let expected = repository(root).unwrap().write_token;
    let ahead = advance::branch_compare(root, &expected, "refs/heads/old", &old).unwrap();
    assert_eq!((ahead.ahead, ahead.behind), (2, 0));
    assert_eq!(
        ahead.reverse.unwrap().files(root).unwrap()[0].path,
        "tracked"
    );
}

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
    assert!(view.reverse.is_none());
    assert!(serde_json::to_value(&view)
        .unwrap()
        .get("reverse")
        .is_none());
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

/// 无远端的本地上游也提供双向只读快照。引用移动后继续按原端点翻页、识别改名和读取补丁。
#[test]
fn outgoing_comparison_uses_the_same_unique_base_without_inverting_files() {
    let fixture = sample();
    let root = &fixture.0;
    let base = head(&fixture);
    fixture.git(&["remote", "remove", "east"]);
    fixture.git(&["branch", "--set-upstream-to=next"]);
    assert!(fixture.git(&["remote"]).is_empty());
    fs::write(root.join("outgoing"), "local\n").unwrap();
    fixture.git(&["add", "outgoing"]);
    fixture.git(&["commit", "-m", "本地新文件"]);
    fixture.git(&["mv", "local", "本地改名.txt"]);
    fixture.git(&["commit", "-m", "本地改名"]);
    let local = head(&fixture);
    let upstream = fixture.git(&["rev-parse", "next"]).trim().to_owned();
    let refs = fixture.git(&["show-ref"]);
    let index = fs::read(root.join(".git/index")).unwrap();
    let (expected, incoming) = inspect(root);
    assert_eq!(incoming.upstream, "next");
    assert_eq!((incoming.ahead, incoming.behind), (2, 2));
    assert!(incoming.token.is_none());
    let mut range = incoming.reverse.unwrap();
    assert_eq!(range.head, upstream);
    assert_eq!(range.target, local);
    assert_eq!(incoming.comparison.target, range.head);
    assert_eq!(incoming.comparison.head, range.target);
    assert_eq!(incoming.comparison.base, range.base);
    assert_eq!(range.base.as_deref(), Some(base.as_str()));
    assert_ne!(range.version, incoming.comparison.version);
    assert!(advance::apply(root, &expected, &range.version).is_err());
    assert!(advance::apply(root, &expected, &incoming.comparison.version).is_err());
    let first = range.page(root, 0, 1).unwrap();
    assert!(first.has_more);
    assert_eq!(first.commits[0].oid, local);
    assert_eq!(fixture.git(&["show-ref"]), refs);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);

    // 外部移动两条本地引用，旧范围仍须排除对端原本可达的所有提交。
    fixture.git(&["branch", "-f", "next", &base]);
    fixture.git(&["commit", "--allow-empty", "-m", "后来的本地提交"]);
    let second = range.page(root, 1, 1).unwrap();
    assert!(!second.has_more);
    assert_eq!(second.commits[0].subject, "本地新文件");
    assert_eq!(
        incoming.comparison.page(root, 0, 1).unwrap().commits[0].oid,
        upstream
    );
    assert_eq!(incoming.comparison.files(root).unwrap()[0].path, "tracked");
    let files = range.files(root).unwrap();
    assert_eq!(files.len(), 2);
    let rename = files
        .iter()
        .find(|file| file.path == "本地改名.txt")
        .unwrap();
    assert_eq!(rename.original_path.as_deref(), Some("local"));
    assert!(range
        .diff(root, &rename.path, rename.original_path.as_deref())
        .unwrap()
        .content
        .contains("rename from local"));
    assert!(range
        .diff(root, "outgoing", None)
        .unwrap()
        .content
        .contains("+local"));
    // 方向不同的只读版本不能互换，也不能将反向范围重放到另一个项目。
    let sub = root.join("子项目");
    fs::create_dir(&sub).unwrap();
    assert!(range.page(&sub, 0, 1).is_err());
    range.version = incoming.comparison.version;
    assert!(range.page(root, 0, 1).is_err());
    assert!(range.files(root).is_err());
    assert!(range.diff(root, "outgoing", None).is_err());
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

/// 没有唯一基点时两个方向都只能查看独有提交及其详情，拒绝两棵树的文件和补丁请求。
fn assert_history_only(root: &Path, range: &advance::Comparison, count: usize) {
    assert!(range.base.is_none());
    assert!(range.files(root).unwrap_err().contains("唯一"));
    assert!(range
        .diff(root, "tracked", None)
        .unwrap_err()
        .contains("唯一"));
    let page = range.page(root, 0, 10).unwrap();
    assert_eq!(page.commits.len(), count);
    assert_eq!(page.commits[0].oid, range.target);
    assert!(!page.has_more);
    let detail = history::detail(root, &range.target, None).unwrap();
    assert_eq!(detail.oid, range.target);
}

/// 上游方向不能把本地独有文件误列成删除。无共同历史时仍须展示两侧各自的提交。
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
    assert!(unrelated.token.is_none());
    assert_history_only(root, &unrelated.comparison, 1);
    let reverse = unrelated.reverse.unwrap();
    assert_eq!(reverse.target, local);
    assert_history_only(root, &reverse, 2);
    let pushed = push::preview(root, &expected).unwrap();
    assert!(pushed.token.is_none());
    assert_eq!(pushed.comparison.version, reverse.version);
    assert_eq!(
        pushed.reverse.unwrap().version,
        unrelated.comparison.version
    );
    fixture.git(&["update-ref", UPSTREAM, "HEAD~1"]);
    let (_, ahead) = inspect(root);
    assert_eq!((ahead.ahead, ahead.behind), (1, 0));
    assert!(ahead.reverse.is_none());
    assert!(ahead.token.is_none() && ahead.blocked_reason.unwrap().contains("领先"));
    assert_eq!(head(&fixture), local);
    assert_eq!(fs::read(root.join("private")).unwrap(), b"only here");
}

/// 两个交叉合并有两个同等最佳的基点。两端整批比较都应关闭，合并提交仍可按任意父节点核对。
#[test]
fn diverged_criss_cross_merges_have_no_tree_comparison_on_either_side() {
    let fixture = sample();
    let root = &fixture.0;
    fixture.git(&["commit", "--allow-empty", "-m", "本地父节点"]);
    let local = fixture.git(&[
        "commit-tree",
        "main^{tree}",
        "-p",
        "main",
        "-p",
        "next",
        "-m",
        "本地合并",
    ]);
    let upstream = fixture.git(&[
        "commit-tree",
        "next^{tree}",
        "-p",
        "next",
        "-p",
        "main",
        "-m",
        "上游合并",
    ]);
    fixture.git(&["update-ref", "refs/heads/main", local.trim()]);
    fixture.git(&["update-ref", UPSTREAM, upstream.trim()]);
    assert_eq!(
        fixture
            .git(&["merge-base", "--all", "HEAD", UPSTREAM])
            .lines()
            .count(),
        2
    );
    let (expected, view) = inspect(root);
    assert_eq!((view.ahead, view.behind), (1, 1));
    assert!(view.token.is_none());
    let reverse = view.reverse.unwrap();
    for range in [&view.comparison, &reverse] {
        assert_history_only(root, range, 1);
        let detail = history::detail(root, &range.target, None).unwrap();
        assert_eq!(detail.parents.len(), 2);
        let parent = &detail.parents[1];
        let other = history::detail(root, &range.target, Some(parent)).unwrap();
        assert_eq!(other.files[0].path, "tracked");
        let patch =
            history::commit_diff(root, &range.target, Some(parent), "tracked", None).unwrap();
        assert!(patch.content.contains("incoming"));
    }
    let pushed = push::preview(root, &expected).unwrap();
    assert!(pushed.token.is_none());
    assert_eq!(pushed.comparison.version, reverse.version);
    assert_eq!(pushed.reverse.unwrap().version, view.comparison.version);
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

/// 用实际提交的中文文档验证 Windows 的多字节目录。主工作树和关联工作树各有独立的
/// HEAD、索引与检出配置，只有本次选中的工作树可以更新，另一份索引必须逐字节不变。
#[cfg(windows)]
fn check_long_chinese_checkout(use_linked: bool) {
    // 按临时根目录已有的字节数补齐中文，避免靠过长的 Windows 文件名触发另一类限制。
    let temp = std::env::temp_dir();
    let pairs = 230usize
        .saturating_sub(temp.as_os_str().len())
        .div_ceil("中文".len());
    let parent = tempfile::Builder::new()
        .prefix(&"中文".repeat(pairs))
        .tempdir_in(temp)
        .unwrap();
    let main = Fixture(parent.path().join("主"));
    let linked = Fixture(parent.path().join("副"));
    // 沿用样本的固定身份、签名与钩子隔离设置，两个工作树都由上面的临时父目录回收。
    fs::rename(&writable_fixture().0, &main.0).unwrap();
    let document = main.0.join("说明.md");
    fs::write(&document, "原文\n").unwrap();
    main.git(&["add", "说明.md"]);
    main.git(&["commit", "-m", "提交原文"]);
    let original = head(&main);
    main.git(&["switch", "-c", "next"]);
    fs::write(&document, "新内容\n").unwrap();
    main.git(&["commit", "-am", "更新中文文档"]);
    let target = head(&main);
    main.git(&["switch", "main"]);
    // Git for Windows 将松散对象设为只读，TempDir 无法直接回收。仅解除这两次本地提交
    // 在全新仓库中生成的对象的只读属性，复用同一工作树新建的可写文档权限。
    let writable = fs::metadata(&document).unwrap().permissions();
    assert!(!writable.readonly());
    let objects = main.git(&["rev-list", "--objects", "--no-object-names", "next"]);
    for oid in objects.lines() {
        let file = main.0.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
        fs::set_permissions(file, writable.clone()).unwrap();
    }
    // Git for Windows 的 worktree add 自带检出也会传递过长的 GIT_DIR。
    // 从关联工作树自行定位仓库并填充索引，确保待验证的检出发生在快进事务中。
    main.git(&[
        "worktree",
        "add",
        "--no-checkout",
        "-b",
        "topic",
        linked.0.to_str().unwrap(),
        "main",
    ]);
    linked.git(&["read-tree", "-m", "-u", "HEAD"]);
    let (work, other) = if use_linked {
        (&linked, &main)
    } else {
        (&main, &linked)
    };
    assert!(work.0.to_str().unwrap().len() > 230);
    let git_dir = write::git_directory(&work.0, "--absolute-git-dir").unwrap();
    let other_dir = write::git_directory(&other.0, "--absolute-git-dir").unwrap();
    let other_index = fs::read(other_dir.join("index")).unwrap();
    work.git(&["branch", "--set-upstream-to=next"]);
    // 只有仍位于主仓库管理目录下、读到当前工作树相对包含文件的检出才能得到 CRLF。
    work.git(&["config", "extensions.worktreeConfig", "true"]);
    work.git(&[
        "config",
        "--worktree",
        "includeIf.gitdir:主/.path",
        "checkout.inc",
    ]);
    fs::write(git_dir.join("checkout.inc"), "[core]\n\tautocrlf = true\n").unwrap();

    let (expected, view) = inspect(&work.0);
    assert!(view.blocked_reason.is_none(), "{:?}", view.blocked_reason);
    assert_eq!(view.comparison.target, target);
    let token = view.token.unwrap();
    assert_eq!(advance::apply(&work.0, &expected, &token), Ok(None));
    assert_eq!(head(work), target);
    assert_eq!(work.git(&["rev-parse", "ORIG_HEAD"]).trim(), original);
    assert_eq!(work.git(&["show", ":说明.md"]), "新内容\n");
    assert_eq!(
        fs::read_to_string(work.0.join("说明.md")).unwrap(),
        "新内容\r\n"
    );
    assert_eq!(head(other), original);
    assert_eq!(fs::read(other_dir.join("index")).unwrap(), other_index);
    assert_eq!(
        fs::read_to_string(other.0.join("说明.md")).unwrap(),
        "原文\n"
    );
    parent.close().unwrap();
}

/// 主工作树的 .git 目录虽可正常自动发现，显式传入长中文绝对路径却会使 Git 拒绝检出。
#[cfg(windows)]
#[test]
fn long_chinese_path_advances_main_worktree() {
    check_long_chinese_checkout(false);
}

/// 关联工作树的 .git 是文件，独立检出必须定位到公共目录下该工作树自己的管理目录。
#[cfg(windows)]
#[test]
fn long_chinese_path_advances_linked_worktree() {
    check_long_chinese_checkout(true);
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

/// 只在独立样本中安装钩子。钩子可模拟外部并发或搅动真实索引，禁止依赖用户主目录下的配置。
fn install_hook(root: &Path, name: &str, body: &str) {
    let hook = root.join(".git/fixture-hooks").join(name);
    fs::write(&hook, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// 事务准备钩子拒绝时，必须连同工作区和索引原始字节一起保留，拒绝信息不回显钩子输出。
#[test]
fn reference_hook_can_refuse_before_any_checkout() {
    let fixture = sample();
    let root = &fixture.0;
    let (expected, view) = inspect(root);
    let before = fs::read(root.join(".git/index")).unwrap();
    let original = fixture.git(&["show-ref"]);
    install_hook(
        root,
        "reference-transaction",
        r#"cat >/dev/null
if test "$1" = prepared; then echo hook-secret >&2; exit 1; fi"#,
    );
    let reason = advance::apply(root, &expected, &view.token.unwrap()).unwrap_err();
    assert!(
        reason.contains("未开始检出") && !reason.contains("hook-secret"),
        "{reason}"
    );
    assert_eq!(fixture.git(&["show-ref"]), original);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"base\n");
    assert!(!root.join(".git/index.lock").exists());
    assert!(!root.join(".git/HEAD.lock").exists());
}

/// 用 Git 事务的 prepared 回调建立精确的并发点。外部新增的第二条 merge 不影响第一条上游显示。
#[test]
fn rechecks_unique_mapping_after_preparation() {
    let fixture = sample();
    let root = &fixture.0;
    let (expected, view) = inspect(root);
    install_hook(
        root,
        "reference-transaction",
        r#"cat >/dev/null
if test "$1" = prepared; then git config --add branch.main.merge refs/heads/unexpected; fi"#,
    );
    let reason = advance::apply(root, &expected, &view.token.unwrap()).unwrap_err();
    assert!(reason.contains("唯一上游"), "{reason}");
    assert_eq!(head(&fixture), view.comparison.head);
    assert_eq!(fixture.git(&["diff", "--cached", "--name-only"]), "");
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"base\n");
}

/// 准备钩子在状态清单之外新建同名忽略文件，持锁后的覆盖检查也要保护该文件。
#[test]
fn rechecks_hidden_files_created_by_prepared_hook() {
    let fixture = sample();
    let root = &fixture.0;
    fixture.git(&["update-ref", UPSTREAM, "next~1"]);
    fs::write(root.join(".git/info/exclude"), "temp\n").unwrap();
    let (expected, view) = inspect(root);
    let index = fs::read(root.join(".git/index")).unwrap();
    install_hook(
        root,
        "reference-transaction",
        r#"cat >/dev/null
if test "$1" = prepared; then echo local >temp; fi"#,
    );
    let reason = advance::apply(root, &expected, &view.token.unwrap()).unwrap_err();
    assert!(reason.contains("temp"), "{reason}");
    assert_eq!(head(&fixture), view.comparison.head);
    assert_eq!(
        fs::read_to_string(root.join("temp")).unwrap().trim(),
        "local"
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert!(!root.join(".git/HEAD.lock").exists());
}

/// 预览之后本地的目标对象消失时，即使两个提交标识不变也不能开始检出。
#[test]
fn missing_target_after_preview_never_starts_checkout() {
    let fixture = sample();
    let root = &fixture.0;
    let (expected, view) = inspect(root);
    let index = fs::read(root.join(".git/index")).unwrap();
    let blob = fixture.git(&["rev-parse", "next:tracked"]);
    let blob = blob.trim();
    let object = root.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    fs::rename(object, root.join(".git/parked-object")).unwrap();
    let reason = advance::apply(root, &expected, &view.token.unwrap()).unwrap_err();
    assert!(
        reason.contains("文件对象缺失") && reason.contains("tracked"),
        "{reason}"
    );
    assert!(inspect(root).1.token.is_none());
    assert_eq!(head(&fixture), view.comparison.head);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"base\n");
}

/// 快进应使用工作树自己的换行规则，并在临时目录释放后仍能通过 Git 访问真实的拆分索引。
#[test]
fn honors_worktree_settings_and_preserves_split_index() {
    let fixture = sample();
    let root = &fixture.0;
    fixture.git(&["config", "extensions.worktreeConfig", "true"]);
    fixture.git(&["config", "--worktree", "core.autocrlf", "true"]);
    fixture.git(&["config", "core.splitIndex", "true"]);
    fixture.git(&["update-index", "--split-index"]);
    let shared = fixture.git(&["rev-parse", "--shared-index-path"]);
    assert!(!shared.trim().is_empty());
    let (expected, view) = inspect(root);
    advance::apply(root, &expected, &view.token.unwrap()).unwrap();
    let after = fixture.git(&["rev-parse", "--shared-index-path"]);
    assert!(!after.trim().is_empty() && root.join(after.trim()).is_file());
    assert_eq!(fixture.git(&["show", ":tracked"]), "incoming\n");
    assert_eq!(fs::read(root.join("tracked")).unwrap(), b"incoming\r\n");
    assert_eq!(head(&fixture), view.comparison.target);
    assert!(repository(root).unwrap().changes.is_empty());
}

/// 稀疏检出保留只读比较，不向实际工作树写入稀疏范围外的文件。
#[test]
fn sparse_checkout_keeps_preview_but_has_no_write_token() {
    let fixture = sample();
    let root = &fixture.0;
    fixture.git(&["sparse-checkout", "init", "--cone"]);
    let (_, view) = inspect(root);
    assert!(view.token.is_none());
    assert!(view.blocked_reason.unwrap().contains("稀疏"));
    assert_eq!(view.comparison.files(root).unwrap()[0].path, "tracked");
}

/// 同一提交上的另一分支也不能抢占已确认的快进。用真实 Git 命令验证 HEAD 锁与索引锁。
#[test]
fn prepared_transaction_blocks_switch_and_updates_only_confirmed_branch() {
    let fixture = sample();
    let root = &fixture.0;
    fixture.git(&["branch", "sibling"]);
    let (expected, view) = inspect(root);
    install_hook(
        root,
        "reference-transaction",
        r#"cat >/dev/null
if test "$1" = prepared; then
  test -f .git/index.lock && test -f .git/HEAD.lock || exit 1
  git -c core.filesRefLockTimeout=0 symbolic-ref HEAD refs/heads/sibling 2>/dev/null && exit 1
  git -c core.filesRefLockTimeout=0 switch sibling 2>/dev/null && exit 1
  echo locked >.git/check-lock
fi"#,
    );
    advance::apply(root, &expected, &view.token.unwrap()).unwrap();
    assert!(root.join(".git/check-lock").exists());
    assert_eq!(
        fixture.git(&["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/main"
    );
    assert_eq!(head(&fixture), view.comparison.target);
    assert_eq!(
        fixture.git(&["rev-parse", "sibling"]).trim(),
        view.comparison.head
    );
    assert_eq!(
        fixture.git(&["rev-parse", "HEAD@{1}"]).trim(),
        view.comparison.head
    );
}

/// 已完成快进后，真实 post-merge 仍可以更新索引。此类结果必须提醒用户先核对暂存内容。
#[test]
fn post_merge_changes_to_real_index_require_attention() {
    let fixture = sample();
    let root = &fixture.0;
    let (expected, view) = inspect(root);
    install_hook(
        root,
        "post-merge",
        "echo ran >>.git/ran\necho staged >local\ngit add local",
    );
    let warning = advance::apply(root, &expected, &view.token.unwrap())
        .unwrap()
        .unwrap();
    assert!(
        warning.contains("暂存区") && warning.contains("不要直接提交"),
        "{warning}"
    );
    assert_eq!(head(&fixture), view.comparison.target);
    assert_eq!(fixture.git(&["show", ":local"]).trim(), "staged");
    assert_eq!(
        fs::read_to_string(root.join(".git/ran"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

/// 后置钩子切到另一分支时不能把新分支当成原分支，应用不自动切回或回退。
#[test]
fn post_merge_branch_change_is_reported_without_rollback() {
    let fixture = sample();
    let root = &fixture.0;
    let (expected, view) = inspect(root);
    install_hook(root, "post-merge", "git symbolic-ref HEAD refs/heads/next");
    let reason = advance::apply(root, &expected, &view.token.unwrap()).unwrap_err();
    assert!(
        reason.contains("其他变化") && reason.contains("不要直接重试"),
        "{reason}"
    );
    assert_eq!(
        fixture.git(&["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/next"
    );
    assert_eq!(
        fixture.git(&["rev-parse", "main"]).trim(),
        view.comparison.target
    );
}

/// 引用更新完成、真实索引尚未安装时若外部已切换 HEAD，保留与目标树一致的索引供用户核对。
#[test]
fn keeps_recovery_index_if_committed_hook_redirects_head() {
    let fixture = sample();
    let root = &fixture.0;
    fixture.git(&["branch", "sibling"]);
    let (expected, view) = inspect(root);
    let before = fs::read(root.join(".git/index")).unwrap();
    install_hook(
        root,
        "reference-transaction",
        r#"cat >/dev/null
if test "$1" = committed; then
  git -c core.hooksPath=.git/no-hooks symbolic-ref HEAD refs/heads/sibling
fi"#,
    );
    let reason = advance::apply(root, &expected, &view.token.unwrap()).unwrap_err();
    assert_eq!(
        fixture.git(&["rev-parse", "main"]).trim(),
        view.comparison.target
    );
    assert_eq!(
        fixture.git(&["symbolic-ref", "HEAD"]).trim(),
        "refs/heads/sibling"
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
    assert_eq!(head(&fixture), view.comparison.head);
    assert!(
        reason.contains("恢复索引") && reason.contains("不要直接提交"),
        "{reason}"
    );
    let path = reason.split_once("恢复索引：").unwrap().1;
    assert!(Path::new(path).is_file());
    let output = git_command(root)
        .env("GIT_INDEX_FILE", path)
        .args(["show", ":tracked"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"incoming\n");
}

/// 后置钩子报错时按真实落点给出警告，不回显钩子内容。
#[test]
fn post_merge_diagnostics_report_real_success_without_leaking_output() {
    let fixture = sample();
    let root = &fixture.0;
    install_hook(
        root,
        "post-merge",
        "printf 'hook-private:%20000s' x >&2\nexit 1",
    );
    let (expected, view) = inspect(root);
    let warning = advance::apply(root, &expected, &view.token.unwrap())
        .unwrap()
        .unwrap();
    assert!(warning.contains("已快进") && warning.contains("post-merge"));
    assert!(!warning.contains("hook-private"));
    assert_eq!(head(&fixture), view.comparison.target);
}
