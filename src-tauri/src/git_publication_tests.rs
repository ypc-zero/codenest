//! 在临时本地仓库中验证首次发布的只读快照。所有提交关系都由样本生成，不配置或访问业务远端。

use super::{commit, git, repository, sample_command};
use crate::git::{advance::Comparison, history::PAGE_LIMIT, Worktree};
use serde_json::{from_value, json, to_value};
use std::{collections::BTreeSet, fs, path::Path};

/// 复用样本当前文件树并指定有序父节点，便于构造嵌套合并、多个父节点和未被发布的旁支。
fn node(root: &Path, subject: &str, parents: &[&str]) -> String {
    let mut args = vec!["commit-tree", "HEAD^{tree}", "-m", subject];
    for parent in parents {
        args.extend(["-p", parent]);
    }
    git(root, &args)
}

/// 首次发布只遍历固定目标可达的提交，合并的共同祖先只出现一次，未合入的本地分支不参与计数。
#[test]
fn pages_follow_all_merge_parents_and_stay_pinned_after_head_moves() {
    let repo = repository("sha1");
    let root = Worktree::find_root(repo.path()).unwrap();
    fs::write(root.join("已发布.txt"), "快照内容\n").unwrap();
    let first = commit(&root, "共同祖先");
    let left = node(&root, "左支", &[&first]);
    let right = node(&root, "右支", &[&first]);
    let nested = node(&root, "支线内部合并", &[&left, &right]);
    let side = node(&root, "另一条支线", &[&first]);
    let main = node(&root, "主分支", &[&first]);
    let target = node(&root, "三个父节点", &[&main, &nested, &side]);
    git(&root, &["update-ref", "HEAD", &target]);
    fs::write(root.join("未合入.txt"), "不能进入快照\n").unwrap();
    git(&root, &["add", "--", "未合入.txt"]);
    let tree = git(&root, &["write-tree"]);
    let other = git(&root, &["commit-tree", &tree, "-p", &first, "-m", "旁支"]);
    git(&root, &["update-ref", "refs/heads/other", &other]);
    git(&root, &["replace", &target, &other]);

    let (range, total) = Comparison::for_publication(repo.path(), &root, &target).unwrap();
    assert_eq!(total, 7);
    let page = range.page(repo.path(), 0, 3).unwrap();
    assert!(page.has_more);
    assert_eq!(page.commits[0].oid, target);
    assert_eq!(
        page.commits[0].parents,
        [main.as_str(), nested.as_str(), side.as_str()]
    );
    git(&root, &["update-ref", "HEAD", &other, &target]);
    let middle = range.page(repo.path(), 3, 3).unwrap();
    let last = range.page(repo.path(), 6, 3).unwrap();
    assert!(middle.has_more && !last.has_more);
    assert_eq!(last.commits.len(), 1);
    assert_eq!(last.commits[0].oid, first);
    let commits = page
        .commits
        .iter()
        .chain(&middle.commits)
        .chain(&last.commits);
    let actual = commits.map(|row| &row.oid).collect::<BTreeSet<_>>();
    assert_eq!(
        actual,
        BTreeSet::from([&first, &left, &right, &nested, &side, &main, &target])
    );
    let end = range.page(repo.path(), 7, 3).unwrap();
    assert!(end.commits.is_empty() && !end.has_more);
    let files = range.files(repo.path()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "已发布.txt");
    assert!(range.diff(repo.path(), "未合入.txt", None).is_err());
}

/// 枚举真实存储的对象。空树可被 Git 内建识别，单独对它执行 cat-file -e 无法证明有没有落盘。
fn stored_objects(root: &Path) -> String {
    git(
        root,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectname)",
        ],
    )
}

/// 从子项目查询非根提交。整棵树相对空树新增，已删除的文件和索引、磁盘里的新内容都不能进入清单。
#[test]
fn full_tree_and_patches_are_read_only_in_both_object_formats() {
    for (format, width) in [("sha1", 40), ("sha256", 64)] {
        let repo = repository(format);
        let root = Worktree::find_root(repo.path()).unwrap();
        let project = root.join("子目录");
        fs::create_dir(&project).unwrap();
        let old = "旧文件.txt";
        let new = "子目录/新 名 [1].txt";
        fs::write(root.join(old), "提交中的内容\n").unwrap();
        fs::write(root.join("未修改.txt"), "首版保留\n").unwrap();
        fs::write(root.join("已删除.txt"), "中途删除\n").unwrap();
        let parent = commit(&root, "首次提交");
        git(&root, &["mv", old, new]);
        fs::remove_file(root.join("已删除.txt")).unwrap();
        fs::write(project.join("图片.bin"), [0, 1, 2]).unwrap();
        let target = commit(&root, "改名并增加二进制文件");
        fs::write(root.join(new), "暂存内容\n").unwrap();
        fs::write(project.join("暂存.txt"), "另一个文件\n").unwrap();
        // 暂存和磁盘上的属性不能将已提交的文本改判为二进制，也不能把二进制内容作为文本输出。
        fs::write(root.join(".gitattributes"), "*.txt -diff\n*.bin diff\n").unwrap();
        git(&root, &["add", "-A"]);
        fs::write(root.join(new), "工作树内容\n").unwrap();
        fs::write(project.join("未跟踪.txt"), "草稿\n").unwrap();
        let objects = stored_objects(&root);
        let refs = git(&root, &["show-ref", "--head"]);
        let index = fs::read(root.join(".git/index")).unwrap();

        let (range, count) = Comparison::for_publication(&project, &root, &target).unwrap();
        assert_eq!(count, 2);
        let empty = git(&root, &["hash-object", "-t", "tree", "--stdin"]);
        assert_eq!(empty.len(), width);
        assert!(!objects.lines().any(|oid| oid == empty));
        assert_eq!(range.head, "0".repeat(width));
        assert_eq!(range.base.as_ref(), Some(&empty));
        assert_eq!(range.target, target);
        let wire = to_value(&range).unwrap();
        assert_eq!(wire["initial"], true);
        let range: Comparison = from_value(wire).unwrap();
        assert_eq!(range.page(&project, 1, 1).unwrap().commits[0].oid, parent);
        let files = range.files(&project).unwrap();
        assert_eq!(files.len(), 3);
        assert!(files
            .iter()
            .all(|file| file.status == 'A' && file.original_path.is_none()));
        let paths = files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(
            paths,
            BTreeSet::from([new, "未修改.txt", "子目录/图片.bin"])
        );
        let patch = range.diff(&project, new, None).unwrap();
        assert_eq!(patch.kind, "patch");
        assert!(patch.content.contains("--- /dev/null"));
        assert!(patch.content.contains("+提交中的内容"));
        assert!(!patch.content.contains("暂存内容") && !patch.content.contains("工作树内容"));
        assert!(range
            .diff(&project, "未修改.txt", None)
            .unwrap()
            .content
            .contains("+首版保留"));
        assert_eq!(
            range.diff(&project, "子目录/图片.bin", None).unwrap().kind,
            "binary"
        );
        for (path, original) in [
            (new, Some(old)),
            (old, None),
            ("子目录", None),
            ("../文件", None),
        ] {
            assert!(range.diff(&project, path, original).is_err());
        }

        // 同一对真实提交走普通比较，仍应显示中文重命名，不能退化成空树新增。
        let ordinary = Comparison::between(&project, &root, &parent, &target, 0, 1);
        assert!(ordinary
            .diff(&project, new, Some(old))
            .unwrap()
            .content
            .contains("rename from 旧文件.txt"));
        assert_eq!(stored_objects(&root), objects);
        assert_eq!(git(&root, &["show-ref", "--head"]), refs);
        assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
        assert_eq!(fs::read_to_string(root.join(new)).unwrap(), "工作树内容\n");
        assert_eq!(
            fs::read_to_string(project.join("未跟踪.txt")).unwrap(),
            "草稿\n"
        );
        assert!(!root.join(".git/FETCH_HEAD").exists());
    }
}

/// 空树提交仍有历史。基点必须是当前格式真正的空树标识，空清单不等于缺少共同祖先。
#[test]
fn empty_tree_keeps_the_root_commit_and_page_limits() {
    for format in ["sha1", "sha256"] {
        let repo = repository(format);
        let root = Worktree::find_root(repo.path()).unwrap();
        let target = commit(&root, "空的首次提交");
        let (range, count) = Comparison::for_publication(&root, &root, &target).unwrap();
        assert_eq!(count, 1);
        assert_eq!(range.base, Some(git(&root, &["rev-parse", "HEAD^{tree}"])));
        let page = range.page(&root, 0, 1).unwrap();
        assert!(!page.has_more && page.commits[0].parents.is_empty());
        assert_eq!(page.commits[0].oid, target);
        assert!(range.page(&root, 0, 0).is_err());
        assert!(range.page(&root, 0, PAGE_LIMIT + 1).is_err());
        assert!(range.page(&root, u32::MAX, 1).is_err());
        assert!(range.files(&root).unwrap().is_empty());
        assert!(range.diff(&root, "不存在", None).is_err());
    }
}

/// 三个入口都必须验证原生签发的完整范围，不能只校验各自直接用于 Git 参数的字段。
fn reject(project: &Path, range: &Comparison) {
    assert!(range.page(project, 0, 1).is_err());
    assert!(range.files(project).is_err());
    assert!(range.diff(project, "文件", None).is_err());
}

/// 伪造的空端点、任意树、替换目标、跨项目重放以及普通比较版本均不得放行首次发布的特殊范围。
#[test]
fn publication_requires_an_unchanged_native_version() {
    let repo = repository("sha256");
    let root = Worktree::find_root(repo.path()).unwrap();
    let project = root.join("项目");
    fs::create_dir(&project).unwrap();
    let parent = commit(&root, "基点");
    fs::write(root.join("文件"), "工作树里的文件\n").unwrap();
    let target = commit(&root, "目标");
    let tree = git(&root, &["rev-parse", "HEAD^{tree}"]);
    let (range, _) = Comparison::for_publication(&project, &root, &target).unwrap();
    let ordinary = Comparison::between(&project, &root, &parent, &target, 0, 1);
    let wire = to_value(&range).unwrap();
    let normal = to_value(&ordinary).unwrap();
    assert!(normal.get("initial").is_none());
    assert_ne!(ordinary.version, range.version);
    reject(&root, &range);
    for (key, value) in [
        ("initial", json!(false)),
        ("base", json!(null)),
        ("base", json!(tree)),
        ("base", json!(parent)),
        ("head", json!(parent)),
        ("target", json!(parent)),
        ("version", json!(ordinary.version)),
    ] {
        let mut forged = wire.clone();
        forged[key] = value;
        reject(&project, &from_value(forged).unwrap());
    }
    let mut forged = normal.clone();
    // 仅翻转类型也必须失效，不能让普通比较的有效版本放行单端历史。
    forged["initial"] = json!(true);
    reject(&project, &from_value(forged.clone()).unwrap());
    forged["head"] = wire["head"].clone();
    forged["base"] = wire["base"].clone();
    reject(&project, &from_value(forged).unwrap());
    // 即使由本地普通入口构造，全零或空树也不能被当作真实提交参与双点比较。
    for base in [&range.head, range.base.as_ref().unwrap(), &tree] {
        reject(
            &project,
            &Comparison::between(&project, &root, base, &target, 0, 1),
        );
    }
    let normal: Comparison = from_value(normal).unwrap();
    assert_eq!(normal.page(&project, 0, 1).unwrap().commits[0].oid, target);
}

/// 缺少本地父对象时不能发放部分计数。目标丢失后，已有快照也不得回退到工作树或当前 HEAD。
#[test]
fn missing_local_history_never_produces_a_partial_publication() {
    let repo = repository("sha1");
    let root = Worktree::find_root(repo.path()).unwrap();
    let parent = commit(&root, "父提交");
    fs::write(root.join("文件"), "原本存在\n").unwrap();
    let target = commit(&root, "发布目标");
    let (range, _) = Comparison::for_publication(&root, &root, &target).unwrap();
    let objects = root.join(".git/objects");
    fs::remove_file(objects.join(&parent[..2]).join(&parent[2..])).unwrap();
    assert!(Comparison::for_publication(&root, &root, &target).is_err());
    assert!(range.page(&root, 0, 2).is_err());
    fs::remove_file(objects.join(&target[..2]).join(&target[2..])).unwrap();
    reject(&root, &range);
    assert!(!root.join(".git/FETCH_HEAD").exists());
    assert_eq!(fs::read_to_string(root.join("文件")).unwrap(), "原本存在\n");
}

/// 仅在建立样本时允许 file 协议。源仓库仍持有缺少的文件内容，查询补丁也不能按需取回它。
#[test]
fn partial_clone_lists_the_tree_without_fetching_a_missing_blob() {
    let source = repository("sha1");
    fs::write(source.path().join("文件"), "仅源仓库可用\n").unwrap();
    let target = commit(source.path(), "部分克隆样本");
    let blob = git(source.path(), &["rev-parse", "HEAD:文件"]);
    git(source.path(), &["config", "uploadpack.allowFilter", "true"]);
    let scratch = tempfile::tempdir().unwrap();
    let project = scratch.path().join("部分克隆");
    let clone = sample_command(scratch.path())
        .env("GIT_ALLOW_PROTOCOL", "file")
        .args([
            "clone",
            "--no-local",
            "--no-checkout",
            "--filter=blob:none",
            "--",
        ])
        .arg(source.path())
        .arg(&project)
        .output()
        .unwrap();
    assert!(
        clone.status.success(),
        "{}",
        String::from_utf8_lossy(&clone.stderr)
    );
    let root = Worktree::find_root(&project).unwrap();
    let objects = stored_objects(&root);
    assert!(!objects.lines().any(|oid| oid == blob));
    let (range, count) = Comparison::for_publication(&project, &root, &target).unwrap();
    assert_eq!(count, 1);
    assert_eq!(range.page(&project, 0, 1).unwrap().commits[0].oid, target);
    assert_eq!(range.files(&project).unwrap()[0].path, "文件");
    assert!(range.diff(&project, "文件", None).is_err());
    assert_eq!(stored_objects(&root), objects);
    assert!(!root.join("文件").exists());
    assert!(!root.join(".git/FETCH_HEAD").exists());
}
