//! 使用真实的临时 Git 仓库验证上游查询。所有引用都在本地创建，不连接远端，不依赖用户身份。

use super::{diff, files, page};
use crate::git::{
    advance::Comparison,
    git_command,
    history::{checked_patch, commit_diff, comparison, PAGE_LIMIT},
    GitDiff, PATCH_OPTIONS, PREVIEW_LIMIT,
};
use std::{collections::BTreeSet, fs, path::Path, process::Command};
use tempfile::TempDir;

/// 首次发布使用相同的离线样本仓库，单独覆盖新分支的完整历史、空树基点和版本校验。
#[path = "git_publication_tests.rs"]
mod publication;

/// 为临时样本隔离系统和用户配置，显式禁用换行转换及提交签名。默认不允许任何传输协议。
fn sample_command(root: &Path) -> Command {
    let mut cmd = git_command(root);
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=上游测试",
            "-c",
            "user.email=incoming@example.invalid",
            "-c",
            "core.autocrlf=false",
            "-c",
            "commit.gpgSign=false",
        ]);
    cmd
}

/// 在指定的临时仓库中执行命令，要求 Git 成功并返回去掉行尾的文本。
fn git(root: &Path, args: &[&str]) -> String {
    let result = sample_command(root).args(args).output().unwrap();
    assert!(
        result.status.success(),
        "样本命令失败 {args:?}：{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim_end().into()
}

/// 每个用例独占一个临时仓库，显式指定对象格式，返回的目录句柄负责在测试结束时清理样本。
fn repository(format: &str) -> TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(
        repo.path(),
        &["init", "-b", "main", &format!("--object-format={format}")],
    );
    repo
}

/// 保存当前样本的所有变化并返回完整提交标识。允许空树和空标题，便于只构造提交关系。
fn commit(root: &Path, subject: &str) -> String {
    git(root, &["add", "-A"]);
    git(
        root,
        &[
            "commit",
            "--allow-empty",
            "--allow-empty-message",
            "-m",
            subject,
        ],
    );
    git(root, &["rev-parse", "HEAD"])
}

/// 对同一父子提交同时执行上游净差异和逐提交预览，让两个入口接受相同的文件边界断言。
fn previews(
    root: &Path,
    base: &str,
    target: &str,
    path: &str,
    original: Option<&str>,
) -> [GitDiff; 2] {
    [
        diff(root, base, target, path, original).unwrap(),
        commit_diff(root, target, Some(base), path, original).unwrap(),
    ]
}

/// 只检查内建命令清单，不调用缺失的子命令，防止同名 Git 别名或外部程序干扰测试。
fn supports_pairs(root: &Path) -> bool {
    git(root, &["--list-cmds=builtins"])
        .lines()
        .any(|name| name == "diff-pairs")
}

/// 分叉后上游又合并一条支线。翻页之间移动两个分支并添加替换引用，原快照仍应完整且不重复。
#[test]
fn diverged_history_keeps_both_merge_parents_and_fixed_pages() {
    let repo = repository("sha1");
    let root = repo.path();
    let common = commit(root, "共同祖先");
    let head = commit(root, "本地独有");
    git(root, &["switch", "-c", "upstream", &common]);
    let start = commit(root, "上游起点");
    git(root, &["switch", "-c", "topic"]);
    let side = commit(root, "支线");
    git(root, &["switch", "upstream"]);
    let main = commit(root, "上游主线");
    git(root, &["merge", "--no-ff", "-m", "上游合并", "topic"]);
    let target = git(root, &["rev-parse", "HEAD"]);
    let first = page(root, &head, &target, 0, 2).unwrap();
    assert!(first.has_more);
    assert_eq!(first.commits.len(), 2);
    let merge = &first.commits[0];
    assert_eq!(merge.oid, target);
    assert_eq!(merge.parents, [main.clone(), side.clone()]);
    assert_eq!(merge.subject, "上游合并");
    assert_eq!(merge.author, "上游测试");
    assert!(!merge.date.is_empty());

    commit(root, "此后上游的新增提交");
    git(root, &["branch", "-f", "main", &target]);
    git(root, &["replace", &target, &head]);
    let second = page(root, &head, &target, 2, 2).unwrap();
    assert!(!second.has_more);
    assert_eq!(second.commits.len(), 2);
    assert_eq!(second.commits[1].oid, start);
    assert_eq!(second.commits[1].parents, [common]);
    let actual = first
        .commits
        .iter()
        .chain(&second.commits)
        .map(|entry| &entry.oid)
        .collect::<BTreeSet<_>>();
    assert_eq!(actual, BTreeSet::from([&start, &side, &main, &target]));
    let end = page(root, &head, &target, 4, 2).unwrap();
    assert!(end.commits.is_empty() && !end.has_more);
}

/// 覆盖上游落后、相同提交、恰好一页、偏移越界及非法页长，保留空标题且不制造虚假的下一页。
#[test]
fn pagination_handles_empty_ranges_and_limits() {
    let repo = repository("sha1");
    let root = repo.path();
    let base = commit(root, "基点");
    let target = commit(root, "");
    for (left, right, offset) in [
        (&target, &base, 0),
        (&target, &target, 0),
        (&base, &target, 9),
        (&base, &target, i32::MAX as u32),
    ] {
        let result = page(root, left, right, offset, PAGE_LIMIT).unwrap();
        assert!(result.commits.is_empty() && !result.has_more);
    }
    let single = page(root, &base, &target, 0, 1).unwrap();
    assert!(!single.has_more);
    assert_eq!(single.commits.len(), 1);
    assert!(single.commits[0].subject.is_empty());
    assert_eq!(single.commits[0].oid, target);
    assert!(files(root, &base, &target).unwrap().is_empty());
    for limit in [0, PAGE_LIMIT + 1, u32::MAX] {
        assert!(page(root, &base, &target, 0, limit).is_err());
    }
    for offset in [i32::MAX as u32 + 1, u32::MAX] {
        assert!(page(root, &base, &target, offset, 1)
            .unwrap_err()
            .contains("分页偏移量"));
    }
}

/// 分叉时只比较指定基点和目标。中间提交已撤销的修改、本地独有文件、索引和磁盘变化均不可混入。
#[test]
fn files_and_patches_compare_only_the_two_selected_trees() {
    let repo = repository("sha1");
    let root = repo.path();
    let old = "旧 名 [1].txt";
    let new = "新 名 [1].txt";
    fs::write(root.join(old), "重命名内容\n").unwrap();
    fs::write(root.join("待删.txt"), "即将删除\n").unwrap();
    fs::write(root.join("还原.txt"), "相同内容\n").unwrap();
    fs::write(root.join("修改.txt"), "基点内容\n").unwrap();
    let base = commit(root, "共同基点");
    fs::write(root.join("本地.txt"), "独立改动\n").unwrap();
    let local = commit(root, "本地新增");
    git(root, &["switch", "-c", "upstream", &base]);
    fs::write(root.join("还原.txt"), "中间改动\n").unwrap();
    fs::write(root.join("修改.txt"), "中间内容\n").unwrap();
    git(root, &["mv", old, new]);
    commit(root, "中间提交");
    fs::write(root.join("还原.txt"), "相同内容\n").unwrap();
    fs::write(root.join("修改.txt"), "上游内容\n").unwrap();
    fs::write(root.join("新增.txt"), "新文件\n").unwrap();
    fs::remove_file(root.join("待删.txt")).unwrap();
    let target = commit(root, "最终提交");
    git(root, &["switch", "main"]);
    git(root, &["replace", &target, &local]);
    fs::write(root.join("修改.txt"), "暂存内容\n").unwrap();
    git(root, &["add", "--", "修改.txt"]);
    fs::write(root.join("修改.txt"), "磁盘内容\n").unwrap();
    let index = fs::read(root.join(".git/index")).unwrap();
    let refs = git(root, &["show-ref"]);

    let changes = files(root, &base, &target).unwrap();
    assert_eq!(changes.len(), 4);
    let entries = changes
        .iter()
        .map(|entry| {
            (
                entry.path.as_str(),
                entry.status,
                entry.original_path.as_deref(),
            )
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(
        entries,
        BTreeSet::from([
            (new, 'R', Some(old)),
            ("待删.txt", 'D', None),
            ("修改.txt", 'M', None),
            ("新增.txt", 'A', None),
        ])
    );
    let rename = diff(root, &base, &target, new, Some(old)).unwrap();
    assert!(rename.content.contains(&format!("rename from {old}")));
    assert!(rename.content.contains(&format!("rename to {new}")));
    for (path, expected) in [
        ("修改.txt", "-基点内容\n+上游内容"),
        ("待删.txt", "-即将删除"),
        ("新增.txt", "+新文件"),
    ] {
        let patch = diff(root, &base, &target, path, None).unwrap();
        assert_eq!(patch.kind, "patch");
        assert!(patch.content.contains(expected), "{}", patch.content);
    }
    // 直接给出分叉后的本地提交也应严格依指定的两棵树比较，不能强制回退到共同基点。
    assert!(files(root, &local, &target)
        .unwrap()
        .iter()
        .any(|file| file.path == "本地.txt" && file.status == 'D'));
    for (path, original) in [
        (new, None),
        (new, Some("待删.txt")),
        (old, None),
        ("还原.txt", None),
    ] {
        assert!(diff(root, &base, &target, path, original).is_err());
    }
    assert_eq!(git(root, &["show-ref"]), refs);
    assert_eq!(git(root, &["rev-parse", "HEAD"]), local);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read_to_string(root.join("修改.txt")).unwrap(),
        "磁盘内容\n"
    );
}

/// 文件名中的方括号与选项前缀按字面处理。即使配置了外部比较器与转换器，也只返回内建补丁。
#[test]
fn previews_are_literal_bounded_and_do_not_run_external_drivers() {
    let repo = repository("sha1");
    let root = repo.path();
    fs::create_dir(root.join("子目录")).unwrap();
    fs::write(root.join(".gitattributes"), "*.txt diff=custom\n").unwrap();
    let base = commit(root, "基点");
    fs::write(root.join("子目录/[a].txt"), "选中的文本\n").unwrap();
    fs::write(root.join("子目录/a.txt"), "无关内容\n").unwrap();
    fs::write(root.join("--stat"), "选项同名文件\n").unwrap();
    fs::write(root.join("图像.bin"), [1, 0, 2]).unwrap();
    fs::write(root.join("超大.txt"), vec![b'x'; PREVIEW_LIMIT + 1]).unwrap();
    let target = commit(root, "上游变化");
    for key in [
        "diff.external",
        "diff.custom.command",
        "diff.custom.textconv",
    ] {
        git(root, &["config", key, "codenest-missing-external-driver"]);
    }
    let preview = |path| diff(root, &base, &target, path, None);
    let selected = preview("子目录/[a].txt").unwrap();
    assert_eq!(selected.kind, "patch");
    assert!(selected.content.contains("+选中的文本"));
    assert!(!selected.content.contains("无关内容"));
    assert!(preview("--stat").unwrap().content.contains("+选项同名文件"));
    assert_eq!(preview("图像.bin").unwrap().kind, "binary");
    let large = preview("超大.txt").unwrap();
    assert_eq!(large.kind, "large");
    assert!(!large.content.contains("diff --git"));
    for path in [
        "",
        ".",
        "子目录",
        "../外部",
        ".Git/HEAD",
        "/绝对路径",
        "x\0y",
        "未列出的文件",
    ] {
        assert!(preview(path).is_err(), "不应允许 {path:?}");
        assert!(diff(root, &base, &target, "--stat", Some(path)).is_err());
    }
    assert!(diff(root, &base, &target, "--stat", Some("图像.bin")).is_err());
}

/// 在 SHA-256 仓库验证完整标识，并拒绝动态引用、缩写、伪选项、缺失对象、树对象和附注标签。
#[test]
fn only_full_existing_commit_ids_are_accepted() {
    let repo = repository("sha256");
    let root = repo.path();
    let base = commit(root, "基点");
    fs::write(root.join("文件"), "完整标识\n").unwrap();
    let target = commit(root, "上游提交");
    assert_eq!(target.len(), 64);
    let result = page(root, &base, &target, 0, 1).unwrap();
    assert_eq!(result.commits[0].oid, target);
    assert_eq!(result.commits[0].parents, std::slice::from_ref(&base));
    assert_eq!(files(root, &base, &target).unwrap()[0].path, "文件");
    assert!(diff(root, &base, &target, "文件", None)
        .unwrap()
        .content
        .contains("+完整标识"));
    git(root, &["tag", "-a", "annotated", "-m", "附注标签"]);
    let tag = git(root, &["rev-parse", "refs/tags/annotated"]);
    let tree = git(root, &["rev-parse", "HEAD^{tree}"]);
    let blob = git(root, &["rev-parse", "HEAD:文件"]);
    for invalid in [
        "HEAD",
        "--all",
        "main..HEAD",
        &target[..8],
        &target[..40],
        &target.to_uppercase(),
        &"0".repeat(64),
        &tree,
        &blob,
        &tag,
    ] {
        assert!(
            Comparison::for_publication(root, root, invalid).is_err(),
            "{invalid}"
        );
        assert!(page(root, invalid, &target, 0, 1).is_err(), "{invalid}");
        assert!(page(root, &base, invalid, 0, 1).is_err(), "{invalid}");
        assert!(files(root, invalid, &target).is_err(), "{invalid}");
        assert!(
            diff(root, &base, invalid, "文件", None).is_err(),
            "{invalid}"
        );
    }
}

/// 文件改成同名目录时，路径合法且确实出现在清单里，但单文件补丁不能捎带目录里的其他变化。
#[test]
fn file_replaced_by_directory_does_not_include_child_patches() {
    let repo = repository("sha1");
    let root = repo.path();
    let name = "目录或文件";
    fs::write(root.join(name), "原文件\n").unwrap();
    let base = commit(root, "旧文件");
    fs::remove_file(root.join(name)).unwrap();
    fs::create_dir(root.join(name)).unwrap();
    fs::write(root.join(name).join("子文件"), "其他文件内容\n").unwrap();
    let directory = commit(root, "替换为目录");
    git(root, &["rm", "-r", "--", name]);
    fs::write(root.join(name), "原文件\n").unwrap();
    let restored = commit(root, "恢复同名文件");
    for (left, right, expected) in [
        (&base, &directory, "-原文件"),
        (&directory, &restored, "+原文件"),
    ] {
        for patch in previews(root, left, right, name, None) {
            assert_eq!(patch.kind, "patch");
            assert!(patch.content.contains(expected));
            assert!(!patch.content.contains("其他文件内容"), "{}", patch.content);
            assert_eq!(patch.content.matches("diff --git ").count(), 1);
        }
    }
}

/// 目录和文件交换名字时会得到两条方向相反的重命名，选择外层文件时不能包含子项的重命名。
#[test]
fn rename_does_not_expand_into_another_renamed_directory() {
    let repo = repository("sha1");
    let root = repo.path();
    let old = root.join("原名");
    let new = root.join("新名");
    let temp = root.join("中转");
    fs::write(&old, "外层文件\n").unwrap();
    fs::create_dir(&new).unwrap();
    fs::write(new.join("子项"), "内层文件\n").unwrap();
    let base = commit(root, "原始目录结构");
    fs::rename(&old, &temp).unwrap();
    fs::rename(&new, &old).unwrap();
    fs::rename(&temp, &new).unwrap();
    let target = commit(root, "交换文件和目录名称");
    let supported = supports_pairs(root);
    for patch in previews(root, &base, &target, "新名", Some("原名")) {
        if !supported {
            assert_eq!(patch.kind, "notice");
            assert!(patch.content.contains("diff-pairs"));
            continue;
        }
        assert_eq!(patch.kind, "patch");
        assert!(patch.content.contains("rename from 原名"));
        assert!(patch.content.contains("rename to 新名"));
        assert!(!patch.content.contains("子项"), "{}", patch.content);
    }
}

/// 单个文件移进同名目录时，只有一条变更。未安装 diff-pairs 的 Git 也能用字面路径单独预览。
#[test]
fn rename_into_its_own_directory_preserves_both_paths() {
    let repo = repository("sha1");
    let root = repo.path();
    fs::write(root.join("配置"), "设置\n").unwrap();
    let base = commit(root, "单文件配置");
    fs::rename(root.join("配置"), root.join("暂存文件")).unwrap();
    fs::create_dir(root.join("配置")).unwrap();
    fs::rename(root.join("暂存文件"), root.join("配置/默认")).unwrap();
    let target = commit(root, "移动配置文件");
    for patch in previews(root, &base, &target, "配置/默认", Some("配置")) {
        assert_eq!(patch.kind, "patch");
        assert!(patch.content.contains("rename from 配置"));
        assert!(patch.content.contains("rename to 配置/默认"));
    }
}

/// X 移到 X/b 的同时新增 X/c，再反向移出并修改正文。目录深度筛选可能随参数顺序混入兄弟或丢失目标。
#[test]
fn overlapping_rename_selects_the_exact_pair_in_both_directions() {
    let repo = repository("sha1");
    let root = repo.path();
    let original = "共同内容一\n共同内容二\n共同内容三\n";
    fs::write(root.join("X"), original).unwrap();
    let base = commit(root, "原始文件");
    fs::rename(root.join("X"), root.join("中转")).unwrap();
    fs::create_dir(root.join("X")).unwrap();
    fs::rename(root.join("中转"), root.join("X/b")).unwrap();
    fs::write(root.join("X/c"), "不应出现的兄弟文件\n").unwrap();
    let inside = commit(root, "移入同名目录并新增兄弟文件");
    git(root, &["rm", "-r", "--", "X"]);
    fs::write(root.join("X"), format!("{original}新增正文\n")).unwrap();
    let outside = commit(root, "移出目录并追加内容");
    let supported = supports_pairs(root);
    for (left, right, old, new) in [
        (&base, &inside, "X", "X/b"),
        (&inside, &outside, "X/b", "X"),
    ] {
        for patch in previews(root, left, right, new, Some(old)) {
            if !supported {
                assert_eq!(patch.kind, "notice");
                assert!(patch.content.contains("diff-pairs"));
                continue;
            }
            assert_eq!(patch.kind, "patch");
            assert!(
                patch.content.contains(&format!("rename from {old}\n")),
                "{}",
                patch.content
            );
            assert!(
                patch.content.contains(&format!("rename to {new}\n")),
                "{}",
                patch.content
            );
            assert!(!patch.content.contains("X/c"));
            assert!(!patch.content.contains("兄弟文件"));
            assert_eq!(patch.content.matches("diff --git ").count(), 1);
            if right == &outside {
                assert!(patch.content.contains("+新增正文"));
            }
        }
    }
}

/// 根提交以空树为基准，允许预览中文文件和二进制文件，拒绝传入目录、伪造的旧名及无关路径。
#[test]
fn root_and_default_parent_require_a_complete_file_match() {
    let repo = repository("sha1");
    let root = repo.path();
    let selected = "目录/[甲].txt";
    let other = "目录/甲.txt";
    let binary = "目录/图片.bin";
    fs::create_dir(root.join("目录")).unwrap();
    fs::write(root.join(selected), "第一版\n").unwrap();
    fs::write(root.join(other), "无关内容\n").unwrap();
    fs::write(root.join(binary), [6, 0, 8]).unwrap();
    let first = commit(root, "包含多项的根提交");
    git(root, &["mv", selected, "改名.txt"]);
    let second = commit(root, "保留目录并改名");
    let nested = root.join("目录");
    let initial = commit_diff(&nested, &first, None, selected, None).unwrap();
    assert_eq!(initial.kind, "patch");
    assert!(initial.content.contains("+第一版"));
    assert!(!initial.content.contains("无关内容"));
    assert_eq!(
        commit_diff(root, &first, None, binary, None).unwrap().kind,
        "binary"
    );
    assert!(commit_diff(root, &first, None, "目录", None).is_err());
    assert!(commit_diff(root, &first, None, selected, Some(other)).is_err());
    let rename = commit_diff(&nested, &second, None, "改名.txt", Some(selected)).unwrap();
    assert!(rename.content.contains("rename from 目录/[甲].txt"));
    for (path, old) in [
        ("改名.txt", None),
        ("改名.txt", Some(other)),
        ("改名.txt", Some("../目录")),
        (selected, None),
        (other, None),
        ("目录", None),
    ] {
        assert!(commit_diff(root, &second, Some(&first), path, old).is_err());
        assert!(diff(root, &first, &second, path, old).is_err());
    }
}

/// SHA-256 对象对保留完整标识。二进制文件改名并修改时，超大兄弟文件不能把预览误判为超限。
#[test]
fn overlapping_binary_rename_ignores_large_siblings_and_external_drivers() {
    let repo = repository("sha256");
    let root = repo.path();
    let old = "图片 [1].bin";
    let new = "图片 [1].bin/正文.bin";
    let sibling = "图片 [1].bin/大文件.txt";
    let mut data = vec![0_u8; 4096];
    fs::write(root.join(old), &data).unwrap();
    fs::write(root.join(".gitattributes"), "*.bin diff=custom\n").unwrap();
    let base = commit(root, "二进制文件");
    fs::remove_file(root.join(old)).unwrap();
    fs::create_dir(root.join(old)).unwrap();
    data.extend_from_slice(&[0, 1, 2, 3]);
    fs::write(root.join(new), data).unwrap();
    fs::write(root.join(sibling), vec![b'x'; PREVIEW_LIMIT + 1]).unwrap();
    let target = commit(root, "二进制改名并新增大文件");
    // 工作树中的新规则不得改变已固定目标的分类，单独生成重命名对象对时也应读取目标属性。
    fs::write(root.join(".gitattributes"), "*.bin diff\n*.txt -diff\n").unwrap();
    for key in [
        "diff.external",
        "diff.custom.command",
        "diff.custom.textconv",
    ] {
        git(root, &["config", key, "codenest-missing-external-driver"]);
    }
    let supported = supports_pairs(root);
    for patch in previews(root, &base, &target, new, Some(old)) {
        if supported {
            assert_eq!(patch.kind, "binary", "{}", patch.content);
        } else {
            assert_eq!(patch.kind, "notice");
            assert!(patch.content.contains("diff-pairs"));
        }
    }
    for patch in previews(root, &base, &target, sibling, None) {
        assert_eq!(patch.kind, "large");
    }
}

/// 直接用 Git 构造空输出、多文件输出和单侧输出，确认最后一道检查不会把它们交给用户作为重命名补丁。
#[test]
fn incomplete_or_ambiguous_patch_results_give_an_explicit_notice() {
    let repo = repository("sha1");
    let root = repo.path();
    fs::create_dir(root.join("目录")).unwrap();
    fs::write(root.join("目录/甲"), "文件甲\n").unwrap();
    fs::write(root.join("目录/乙"), "文件乙\n").unwrap();
    let target = commit(root, "根提交");
    for (path, expected) in [("不存在", 'A'), ("目录", 'A'), ("目录/甲", 'R')] {
        let mut cmd = comparison(root, None, &target, PATCH_OPTIONS);
        cmd.arg(path);
        let result = checked_patch(cmd, expected).unwrap();
        assert_eq!(result.kind, "notice");
        assert!(result.content.contains("未能单独生成完整补丁"));
        assert!(!result.content.contains("文件乙"));
    }
}
