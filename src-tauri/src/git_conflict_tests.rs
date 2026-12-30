//! 在独立的真实 Git 仓库中检查未合并索引、只读试选和明确确认的单文件写回。

use super::*;
use std::collections::BTreeMap;

/// 同时覆盖空格、中文、前导短横线以及可能被当成通配模式的方括号。
const CONTENT: &str = "-冲突 [1].txt";
/// 两个分支都对这个原名执行改名，形成 DD、AU 和 UA 三条关联记录。
const OLD: &str = "原始 名.txt";

#[cfg(windows)]
#[path = "git_conflict_save_tests.rs"]
mod save;

/// 生成共同历史及两个不同提交，尚不执行合并，便于分别测试主工作树和关联工作树。
fn diverged() -> Fixture {
    let repo = Fixture::new();
    repo.init();
    for name in [CONTENT, "保留当前", "保留另一侧"] {
        fs::write(repo.0.join(name), "原文\n").unwrap();
    }
    fs::write(repo.0.join(OLD), "改名文件的独立内容\n").unwrap();
    fs::write(repo.0.join("不相关"), "另一个改名\n").unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-m", "基点"]);
    repo.git(&["switch", "-c", "other"]);
    for (branch, updated, deleted, renamed) in [
        ("other", "保留另一侧", "保留当前", "另一侧新名"),
        ("main", "保留当前", "保留另一侧", "当前新名"),
    ] {
        repo.git(&["switch", branch]);
        let contents = format!("{branch} 版本\n");
        for name in [CONTENT, updated, "同时新增"] {
            fs::write(repo.0.join(name), &contents).unwrap();
        }
        fs::remove_file(repo.0.join(deleted)).unwrap();
        fs::rename(repo.0.join(OLD), repo.0.join(renamed)).unwrap();
        if branch == "main" {
            fs::rename(repo.0.join("不相关"), repo.0.join("不相关新名")).unwrap();
        }
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-m", branch]);
    }
    repo
}

/// 只在临时仓库中执行真实的普通合并，必须因内容冲突退出，并留下未合并索引。
fn merge_conflict(repo: &Fixture) {
    let result = repo
        .git_command()
        .args(["merge", "--no-edit", "other"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert!(!repo.git(&["ls-files", "-u"]).is_empty());
}

/// 保存样本下的全部普通文件，包含工作区、真实索引、引用、对象、合并标记和外部锁。
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            assert!(!is_link(&meta));
            if meta.is_dir() {
                pending.push(path);
            } else {
                files.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    files
}

/// 从子项目入口浏览七类真实冲突，核对完整标识、正文、工作区组合差异和两端改名，
/// 外部索引锁存在时仍允许只读检查，结束后包括 .git/objects 在内的文件字节不变。
#[test]
fn merge_all_seven_codes_and_related_renames_are_read_only() {
    let repo = diverged();
    merge_conflict(&repo);
    let sub = repo.0.join("子 项目");
    fs::create_dir(&sub).unwrap();
    repo.git(&["config", "diff.external", "echo external > should-not-run"]);
    repo.git(&[
        "config",
        "diff.sentinel.textconv",
        "echo convert > should-not-run",
    ]);
    fs::write(repo.0.join(".gitattributes"), "*.txt diff=sentinel\n").unwrap();
    fs::write(repo.0.join(".git/index.lock"), "外部的锁").unwrap();
    let before = snapshot(&repo.0);
    let list = repository(&sub).unwrap();
    let expected = &list.write_token;
    let cases: &[(&str, &str, &[u8])] = &[
        (CONTENT, "UU", &[1, 2, 3]),
        ("同时新增", "AA", &[2, 3]),
        ("保留当前", "UD", &[1, 2]),
        ("保留另一侧", "DU", &[1, 3]),
        (OLD, "DD", &[1]),
        ("当前新名", "AU", &[2]),
        ("另一侧新名", "UA", &[3]),
    ];
    assert_eq!(
        list.changes
            .iter()
            .filter(|item| item.status == 'U')
            .count(),
        cases.len()
    );
    for &(path, code, slots) in cases {
        let item = conflict::detail(&sub, path, expected).unwrap();
        assert_eq!(item.code, code);
        assert_eq!(item.path, path);
        assert_eq!(
            item.stages.iter().map(|v| v.stage).collect::<Vec<_>>(),
            slots
        );
        assert!(item.rename_note.is_none());
        for stage in &item.stages {
            assert_eq!(stage.mode, "100644");
            assert_eq!(stage.preview.kind, "text");
            let spec = format!(":{}:{path}", stage.stage);
            assert_eq!(stage.oid, repo.git(&["rev-parse", &spec]).trim());
            assert_eq!(stage.preview.content, repo.git(&["show", &spec]));
        }
        if [OLD, "当前新名", "另一侧新名"].contains(&path) {
            let pairs: Vec<_> = item
                .renames
                .iter()
                .map(|r| (r.stage, r.from.as_str(), r.to.as_str()))
                .collect();
            assert_eq!(pairs, [(2, OLD, "当前新名"), (3, OLD, "另一侧新名")]);
        } else {
            assert!(item.renames.is_empty());
        }
        if matches!(code, "UU" | "AA") {
            let draft = item
                .draft
                .as_ref()
                .expect("普通合并的修改和双方新增均可逐块预览");
            assert!(item.draft_note.is_none());
            assert_eq!(draft.blocks.len(), 1);
            assert_eq!(draft.blocks[0].first.trim_end(), "main 版本");
            assert_eq!(draft.blocks[0].second.trim_end(), "other 版本");
            assert_eq!(item.working.kind, "patch", "{:?}", item.working);
            assert!(item.working.content.contains("\n@@@ "));
            assert!(item.working.content.contains("main 版本"));
            assert!(item.working.content.contains("other 版本"));
        } else {
            assert!(item.draft.is_none() && item.draft_note.is_some());
            assert_eq!(item.working.kind, "notice");
        }
    }
    assert!(!repo.0.join("should-not-run").exists());
    assert_eq!(before, snapshot(&repo.0));
}

/// 已解决、路径越界、同形路径及旧版本请求不能退化为普通文件预览，也不能通过原有暂存命令绕过。
#[test]
fn stale_or_unlisted_conflicts_are_rejected() {
    let repo = diverged();
    merge_conflict(&repo);
    let root = &repo.0;
    let initial = repository(root).unwrap();
    let token = &initial.write_token;
    let row = initial.changes.iter().find(|c| c.path == CONTENT).unwrap();
    assert!(write::set_staged(root, row, token).is_err());
    for path in [
        "",
        ".git/HEAD",
        "../outside",
        "不相关新名",
        "-冲突 1.txt",
        "同时新增 ",
    ] {
        assert!(conflict::detail(root, path, token).is_err(), "{path}");
    }
    assert!(conflict::detail(root, CONTENT, "旧令牌").is_err());
    fs::write(root.join(CONTENT), "外部编辑器另存的内容\n").unwrap();
    let edited = conflict::detail(root, CONTENT, token).unwrap();
    assert!(edited.draft.is_none() && edited.draft_note.is_some());
    assert!(edited.working.content.contains("外部编辑器另存的内容"));
    repo.git(&["add", "--", CONTENT]);
    let refreshed = repository(root).unwrap();
    assert_ne!(*token, refreshed.write_token);
    assert!(conflict::detail(root, "同时新增", token)
        .unwrap_err()
        .contains("刷新"));
    assert!(conflict::detail(root, CONTENT, &refreshed.write_token).is_err());
    assert!(conflict::detail(root, "同时新增", &refreshed.write_token).is_ok());
}

/// 真实冲突后编辑块外区域和块内文字，索引保持原样。复核须绑定整份原文和操作标记。
#[test]
fn draft_is_bound_to_exact_working_text_and_normal_merge() {
    let repo = diverged();
    merge_conflict(&repo);
    let root = &repo.0;
    let path = root.join(CONTENT);
    let token = repository(root).unwrap().write_token;
    let read = || conflict::detail(root, CONTENT, &token).unwrap();
    let body="前文\r\n<<<<<<< HEAD\r\n上\r\n||||||| base\r\n基底\r\n=======\r\n下\r\n>>>>>>> other\r\n中间\n<<<<<<< HEAD\n||||||| base\n原句\n=======\n另一段\n>>>>>>> other\n尾巴";
    fs::write(&path, body).unwrap();
    let before = snapshot(root);
    let first = read().draft.unwrap();
    assert_eq!(first.blocks.len(), 2);
    assert_eq!(first.blocks[0].line, 2);
    assert_eq!(first.blocks[0].before, "前文\r\n");
    assert_eq!(first.blocks[0].first, "上\r\n");
    assert_eq!(first.blocks[0].base.as_deref(), Some("基底\r\n"));
    assert_eq!(first.blocks[0].second, "下\r\n");
    assert_eq!(first.blocks[1].before, "中间\n");
    assert_eq!(first.blocks[1].first, "");
    assert_eq!(first.tail, "尾巴");
    assert_eq!(first.token, read().draft.unwrap().token);
    assert_eq!(before, snapshot(root));
    for (a, b) in [
        ("前文", "改动"),
        ("上", "新"),
        ("尾巴", "结尾"),
        ("HEAD", "edit"),
    ] {
        fs::write(&path, body.replace(a, b)).unwrap();
        assert_ne!(first.token, read().draft.unwrap().token);
    }
    // 已在其他工具处理中途，即使工作区内容完全相同也不能复用普通合并视图。
    fs::write(&path, body).unwrap();
    let dir = root.join(".git");
    for name in ["REBASE_HEAD", "BISECT_START", merge_backup::RECOVERY_DIR] {
        let marker = dir.join(name);
        fs::write(&marker, b"").unwrap();
        let item = read();
        assert!(item.draft.is_none() && item.draft_note.is_some());
        assert_eq!(item.stages.len(), 3);
        fs::remove_file(marker).unwrap();
    }
    fs::hard_link(&path, root.join("同一原件")).unwrap();
    assert!(read().draft.is_none());
}

/// 工作区可能在不改索引的情况下变大、切换编码或与一侧完全相同。
/// 外部差异工具、内容过滤器和文本转换器都不应参与只读检查。
#[test]
fn changing_working_copy_does_not_hide_stages_or_run_external_filters() {
    let repo = diverged();
    merge_conflict(&repo);
    let root = &repo.0;
    let file = root.join(CONTENT);
    let token = repository(root).unwrap().write_token;
    let read = || {
        let item = conflict::detail(root, CONTENT, &token).unwrap();
        assert!(item.draft.is_none());
        assert_eq!(item.stages[1].preview.content, "main 版本\n");
        assert_eq!(item.stages[2].preview.content, "other 版本\n");
        item.working
    };
    fs::write(&file, vec![b'x'; PREVIEW_LIMIT + 1]).unwrap();
    assert_eq!(read().kind, "large");
    fs::write(&file, b"changed\0binary").unwrap();
    assert_eq!(read().kind, "binary");
    fs::write(&file, "main 版本\n").unwrap();
    assert_eq!(read().kind, "notice");
    fs::write(&file, "未完成编辑\n").unwrap();
    for key in [
        "diff.sentinel.command",
        "diff.sentinel.textconv",
        "filter.sentinel.clean",
    ] {
        repo.git(&["config", key, "echo ran > unexpected-program"]);
    }
    fs::write(
        root.join(".gitattributes"),
        "*.txt filter=sentinel diff=sentinel\n",
    )
    .unwrap();
    let before = snapshot(root);
    let _ = read();
    assert!(!root.join("unexpected-program").exists());
    assert_eq!(before, snapshot(root));
}

/// 关联工作树必须使用自己的合并头。多头、其他操作标记或没有标记时只返回可证实的阶段。
#[test]
fn linked_tree_and_ambiguous_merge_heads_keep_actual_index_stages() {
    let main = diverged();
    let linked = Fixture::new();
    main.git(&[
        "worktree",
        "add",
        "--detach",
        linked.0.to_str().unwrap(),
        "main",
    ]);
    merge_conflict(&linked);
    let token = repository(&linked.0).unwrap().write_token;
    let read = || conflict::detail(&linked.0, OLD, &token).unwrap();
    assert_eq!(read().renames.len(), 2);
    assert!(repository(&main.0).unwrap().changes.is_empty());
    let dir = write::git_directory(&linked.0, "--absolute-git-dir").unwrap();
    let marker = dir.join("MERGE_HEAD");
    let oid = fs::read_to_string(&marker).unwrap();
    fs::create_dir(dir.join("rebase-merge")).unwrap();
    assert!(read().rename_note.is_some());
    fs::remove_dir(dir.join("rebase-merge")).unwrap();
    for text in [
        oid.repeat(2),
        "refs/heads/other\n".to_owned(),
        "--help\n".to_owned(),
    ] {
        fs::write(&marker, text).unwrap();
        let info = read();
        assert!(info.renames.is_empty() && info.rename_note.is_some());
        assert_eq!(info.stages[0].preview.content, "改名文件的独立内容\n");
    }
    fs::remove_file(marker).unwrap();
    assert!(read().rename_note.is_some());
}

/// 仅供临时索引样本，把指定字节写成无转换的 Git 对象。
fn object(repo: &Fixture, bytes: &[u8]) -> String {
    let mut cmd = repo.git_command();
    cmd.args(["hash-object", "-w", "--stdin"]);
    let data = run_with_input(&mut cmd, 256, Some(bytes.to_vec()))
        .unwrap()
        .checked()
        .unwrap();
    String::from_utf8(data).unwrap().trim().to_owned()
}

/// 构造无合并标记的 SHA-256 索引。空文件、缺失阶段、超限、不可解码、显式二进制、
/// 符号链接及子模块都必须分别处理，不能因同一路径另一侧不可读而隐藏有效版本。
#[test]
fn independent_blob_limits_binary_attributes_and_non_file_modes() {
    let repo = Fixture::new();
    repo.git(&["init", "--object-format=sha256", "-b", "main"]);
    let empty = object(&repo, &[]);
    let exact = object(&repo, &vec![b'a'; PREVIEW_LIMIT]);
    let large = object(&repo, &vec![b'b'; PREVIEW_LIMIT + 1]);
    let nul = object(&repo, b"data\0body");
    let invalid = object(&repo, &[0xfe, 0xff]);
    let text = object(&repo, b"plain");
    let missing = "1".repeat(64);
    let mut input = String::new();
    for (path, mode, first, second) in [
        ("limit", "100755", &exact, &large),
        ("bin", "100644", &invalid, &nul),
        ("override", "100644", &text, &empty),
        ("driver", "100644", &text, &empty),
        ("link", "120000", &text, &empty),
        ("submodule", "160000", &missing, &empty),
        ("missing", "100644", &missing, &text),
    ] {
        for (slot, file_mode, oid) in [
            (1, "100644", &empty),
            (2, mode, first),
            (3, "100644", second),
        ] {
            input.push_str(&format!("{file_mode} {oid} {slot}\t{path}\0"));
        }
    }
    let mut cmd = repo.git_command();
    cmd.args(["update-index", "-z", "--index-info"]);
    run_with_input(&mut cmd, 256, Some(input.into_bytes()))
        .unwrap()
        .checked()
        .unwrap();
    fs::write(
        repo.0.join(".gitattributes"),
        "override -diff\ndriver diff=custom\n",
    )
    .unwrap();
    repo.git(&["config", "diff.custom.binary", "true"]);
    let token = repository(&repo.0).unwrap().write_token;
    let read = |path| conflict::detail(&repo.0, path, &token).unwrap();
    let limit = read("limit");
    assert_eq!(limit.stages[0].preview.kind, "text");
    assert_eq!(limit.stages[0].preview.content, "");
    assert_eq!(limit.stages[1].mode, "100755");
    assert_eq!(limit.stages[1].preview.content.len(), PREVIEW_LIMIT);
    assert_eq!(limit.stages[2].preview.kind, "large");
    assert_eq!(limit.stages[2].oid.len(), 64);
    assert_eq!(read("bin").stages[1].preview.kind, "binary");
    assert_eq!(read("bin").stages[2].preview.kind, "binary");
    for path in ["override", "driver"] {
        assert!(read(path).stages.iter().all(|s| s.preview.kind == "binary"));
    }
    for path in ["link", "submodule", "missing"] {
        let item = read(path);
        assert_eq!(item.stages[1].preview.kind, "notice");
        assert_eq!(item.stages[2].preview.kind, "text");
    }
}

/// 重命名的原名可以长得像完整的未合并记录，必须由同一个解析器消费占位字段。
#[test]
fn original_path_cannot_forge_an_unmerged_record() {
    let oid = "a".repeat(40);
    let fake = format!("u UU N... 100644 100644 100644 100644 {oid} {oid} {oid} 伪造");
    let raw = format!("# branch.head main\0# branch.oid {oid}\x002 R. N... 100644 100644 100644 {oid} {oid} R100 新名\0{fake}\0");
    let result = parse_status_with(Path::new("."), raw.as_bytes(), |_, _| {
        panic!("误认重命名前的路径")
    });
    let repo = result.unwrap();
    assert_eq!(repo.changes.len(), 1);
    assert_eq!(repo.changes[0].original_path.as_ref(), Some(&fake));
}
