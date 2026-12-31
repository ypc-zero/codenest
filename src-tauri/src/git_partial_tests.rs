//! 临时仓库中的精细暂存和丢弃重建回归。通过真实 Git 对象和磁盘原文分别核对两层内容。

use super::{
    local_write_tests::writable_fixture,
    partial::{apply, discard_content, preview, Range},
    *,
};
use GitLayer::{Staged, Unstaged};

/// 样本路径含中文、空格、逗号和通配字符，覆盖字面路径与 cacheinfo 参数边界。
const FILE: &str = "[a], 中文.txt";

/// 允许读取和生成完整草稿，仅在最终原子替换时失败，确保旧索引逐字节不变且锁正常释放。
#[cfg(windows)]
#[test]
fn failed_install_discards_the_completed_draft() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = sample("base\n", "edited\n");
    let root = &fixture.0;
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, FILE, Unstaged).unwrap();
    let before = fs::read(root.join(".git/index")).unwrap();
    // FILE_SHARE_READ | FILE_SHARE_WRITE 不允许删除共享，阻止同名替换。
    let guard = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(root.join(".git/index"))
        .unwrap();
    let ranges = [row(&view, "+edited")];
    let reason = apply(root, &expected, FILE, Unstaged, &view.token, &ranges).unwrap_err();
    assert!(reason.contains("原暂存区已保留"), "{reason}");
    drop(guard);
    unchanged(root, &before);
    assert_eq!(staged(&fixture), "base\n");
    assert_eq!(fs::read(root.join(FILE)).unwrap(), b"edited\n");
}

/// 临时索引写入不能执行用户的索引钩子；执行前新增 Git 操作标记也会使旧确认失效。
#[test]
fn index_hooks_are_suppressed_and_operation_markers_block_writes() {
    let fixture = sample("base\n", "working\n");
    let root = &fixture.0;
    fixture.git(&["config", "hook.probe.event", "post-index-change"]);
    fixture.git(&["config", "hook.probe.command", "echo called > hook-called"]);
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, FILE, Unstaged).unwrap();
    let before = fs::read(root.join(".git/index")).unwrap();
    let submit = |ranges: &[Range]| apply(root, &expected, FILE, Unstaged, &view.token, ranges);
    let line = row(&view, "+working");
    assert!(submit(&[line, line]).unwrap_err().contains("重叠"));
    unchanged(root, &before);
    let marker = root.join(".git/CHERRY_PICK_HEAD");
    fs::write(&marker, fixture.git(&["rev-parse", "HEAD"])).unwrap();
    assert!(submit(&[line]).is_err());
    unchanged(root, &before);
    fs::remove_file(marker).unwrap();
    submit(&[line]).unwrap();
    assert_eq!(staged(&fixture), "base\nworking\n");
    assert!(!root.join("hook-called").exists());
}

/// 以界面看到的原始补丁行定位一个单行选区，避免测试依赖文件头长度。
fn row(view: &partial::Preview, line: &str) -> Range {
    let start = view
        .diff
        .content
        .split('\n')
        .position(|text| text == line)
        .unwrap();
    Range {
        start,
        end: start + 1,
    }
}

/// 同块不相邻选区与同一对替换的正反向操作。未选中的末行必须继续没有换行。
#[test]
fn lines_keep_crlf_and_missing_final_newline_in_both_directions() {
    let base = "one\r\n\r\ntwo\r\nold";
    let disk = "one\r\nadded\r\n\r\nnew two\r\nnew";
    let fixture = sample(base, disk);
    let root = &fixture.0;
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, FILE, Unstaged).unwrap();
    assert_eq!(view.hunks.len(), 1);
    let before = fs::read(root.join(".git/index")).unwrap();
    let last = row(&view, "+new");
    assert!(apply(root, &expected, FILE, Unstaged, &view.token, &[last])
        .unwrap_err()
        .contains("末尾换行"));
    unchanged(root, &before);
    let ranges = [last, row(&view, "+added\r"), row(&view, "-old")];
    apply(root, &expected, FILE, Unstaged, &view.token, &ranges).unwrap();
    assert_eq!(staged(&fixture), "one\r\nadded\r\n\r\ntwo\r\nnew");

    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, FILE, Staged).unwrap();
    let ranges = [row(&view, "-old"), row(&view, "+new")];
    apply(root, &expected, FILE, Staged, &view.token, &ranges).unwrap();
    assert_eq!(staged(&fixture), "one\r\nadded\r\n\r\ntwo\r\nold");
    assert_eq!(fs::read(root.join(FILE)).unwrap(), disk.as_bytes());
}

/// 先取消新增文件的一行，再取消剩余整块。空分支也不应留下空 blob 占位。
#[test]
fn staged_addition_can_be_partly_then_fully_unstaged() {
    let fixture = writable_fixture();
    let root = &fixture.0;
    fs::write(root.join(FILE), "first\nsecond").unwrap();
    fixture.git(&["add", "."]);
    fs::write(root.join(FILE), "disk only").unwrap();
    for first in [true, false] {
        let expected = repository(root).unwrap().write_token;
        let view = preview(root, &expected, FILE, Staged).unwrap();
        let hunk = &view.hunks[0];
        let range = if first {
            row(&view, "+first")
        } else {
            Range {
                start: hunk.start,
                end: hunk.end,
            }
        };
        apply(root, &expected, FILE, Staged, &view.token, &[range]).unwrap();
        if first {
            assert_eq!(staged(&fixture), "second");
        }
    }
    assert_eq!(fixture.git(&["ls-files"]), "");
    assert_eq!(fs::read(root.join(FILE)).unwrap(), b"disk only");
}

/// 属性归一化后的补丁完全相同，仍要拒绝磁盘已被重写的旧令牌；真实索引变更也须拒绝。
#[test]
fn stale_raw_content_and_expected_fail_without_altering_index() {
    let fixture = sample("base\n", "edited\n");
    let root = &fixture.0;
    fs::write(root.join(".gitattributes"), "*.txt text eol=lf\n").unwrap();
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, FILE, Unstaged).unwrap();
    let ranges = [row(&view, "+edited")];
    let before = fs::read(root.join(".git/index")).unwrap();
    fs::write(root.join(FILE), "edited\r\n").unwrap();
    let current = preview(root, &expected, FILE, Unstaged).unwrap();
    assert_eq!(view.diff.content, current.diff.content);
    assert_ne!(view.token, current.token);
    assert!(apply(root, &expected, FILE, Unstaged, &view.token, &ranges).is_err());
    unchanged(root, &before);

    fixture.git(&["add", ".gitattributes"]);
    let after = fs::read(root.join(".git/index")).unwrap();
    assert!(
        apply(root, &expected, FILE, Unstaged, &current.token, &ranges)
            .unwrap_err()
            .contains("已变化")
    );
    unchanged(root, &after);
    let expected = repository(root).unwrap().write_token;
    let fresh = preview(root, &expected, FILE, Unstaged).unwrap();
    assert_ne!(current.token, fresh.token);
    apply(root, &expected, FILE, Unstaged, &fresh.token, &ranges).unwrap();
    assert_eq!(staged(&fixture), "base\nedited\n");
    assert_eq!(fs::read(root.join(FILE)).unwrap(), b"edited\r\n");
}

/// 同文件两层与其他路径不能复用令牌；进程互斥和外部 index.lock 都必须生效。
#[test]
fn mismatched_request_and_busy_index_are_rejected() {
    let fixture = sample("base\n", "staged\n");
    let root = &fixture.0;
    fixture.git(&["add", "."]);
    fs::write(root.join(FILE), "working\n").unwrap();
    fs::write(root.join("a, 中文.txt"), "working\n").unwrap();
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, FILE, Unstaged).unwrap();
    let ranges = [row(&view, "+working")];
    let before = fs::read(root.join(".git/index")).unwrap();
    let submit = |path: &str, layer| apply(root, &expected, path, layer, &view.token, &ranges);
    for (path, layer) in [
        (FILE, Staged),
        ("a, 中文.txt", Unstaged),
        ("../bad", Unstaged),
    ] {
        assert!(submit(path, layer).is_err());
        unchanged(root, &before);
    }
    let guard = write::WriteGuard::worktree(&root.join(".git")).unwrap();
    assert!(submit(FILE, Unstaged)
        .unwrap_err()
        .contains("其他 Git 写入"));
    drop(guard);
    unchanged(root, &before);
    let lock = root.join(".git/index.lock");
    fs::write(&lock, "other").unwrap();
    assert!(submit(FILE, Unstaged).unwrap_err().contains("锁定"));
    assert_eq!(fs::read(lock).unwrap(), b"other");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
}

/// 只支持可逐行表达的文本变化。文件级操作、二进制与未跟踪状态必须给出具体原因。
#[test]
fn file_level_changes_and_binary_data_are_read_only() {
    let fixture = sample("base\n", "changed\0data");
    let root = &fixture.0;
    let reject = |path, layer, message: &str| {
        let expected = repository(root).unwrap().write_token;
        let before = fs::read(root.join(".git/index")).unwrap();
        let reason = preview(root, &expected, path, layer).unwrap_err();
        assert!(reason.contains(message), "{reason}");
        unchanged(root, &before);
    };
    reject(FILE, Unstaged, "二进制");
    fs::write(root.join(FILE), "base\n").unwrap();
    fixture.git(&["mv", FILE, "renamed"]);
    reject("renamed", Staged, "重命名");
    fs::remove_file(root.join("renamed")).unwrap();
    reject("renamed", Unstaged, "删除");
    fixture.git(&["add", "-u"]);
    reject(FILE, Staged, "删除");
    fs::write(root.join("new"), "new\n").unwrap();
    reject("new", GitLayer::Untracked, "未跟踪");
}

/// 以真实冲突阶段验证拒绝路径，包含冲突的仓库不能改写其他普通文件。
#[test]
fn conflict_blocks_preview_and_keeps_every_stage() {
    let fixture = sample("base\n", "side\n");
    let root = &fixture.0;
    fixture.git(&["switch", "-c", "side"]);
    fixture.git(&["commit", "-am", "side"]);
    fixture.git(&["switch", "main"]);
    fs::write(root.join(FILE), "main\n").unwrap();
    fixture.git(&["commit", "-am", "main"]);
    assert!(!fixture
        .git_command()
        .args(["merge", "side"])
        .output()
        .unwrap()
        .status
        .success());
    fs::write(root.join("a, 中文.txt"), "ordinary\n").unwrap();
    let before = fs::read(root.join(".git/index")).unwrap();
    let expected = repository(root).unwrap().write_token;
    for path in [FILE, "a, 中文.txt"] {
        assert!(preview(root, &expected, path, Unstaged)
            .unwrap_err()
            .contains("冲突"));
    }
    unchanged(root, &before);
}

/// 建立单文件基线并保留一个同名模式可能命中的文件。
fn sample(base: &str, disk: &str) -> Fixture {
    let fixture = writable_fixture();
    fs::write(fixture.0.join(FILE), base).unwrap();
    fs::write(fixture.0.join("a, 中文.txt"), "unrelated\n").unwrap();
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-m", "基线"]);
    fs::write(fixture.0.join(FILE), disk).unwrap();
    fixture
}

/// 不经换行转换，直接读取暂存 blob 原文。
fn staged(fixture: &Fixture) -> String {
    fixture.git(&["show", &format!(":{FILE}")])
}

/// 逐字节检查真实索引，并验证错误返回后不遗留自己的锁和草稿。
fn unchanged(root: &Path, before: &[u8]) {
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), before);
    assert!(!root.join(".git/index.lock").exists());
    assert!(!fs::read_dir(root.join(".git")).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("codenest-index-")
    }));
}

/// 预览不能刷新索引。只选第二块，再取消该块，原有暂存和磁盘修改均须保留。
#[test]
fn hunk_round_trip_preserves_both_layers_and_other_entries() {
    let gap = "same\n".repeat(12);
    let base = format!("first\n{gap}last\n");
    let index = format!("staged\n{gap}last\n");
    let disk = format!("working\nextra\n{gap}new\n");
    let fixture = sample(&base, &index);
    let root = &fixture.0;
    fs::write(root.join("a, 中文.txt"), "keep\n").unwrap();
    fixture.git(&["add", "."]);
    fs::write(root.join(FILE), &disk).unwrap();
    let sub = root.join("子目录");
    fs::create_dir(&sub).unwrap();

    for layer in [Unstaged, Staged] {
        let expected = repository(root).unwrap().write_token;
        let before = fs::read(root.join(".git/index")).unwrap();
        let view = preview(&sub, &expected, FILE, layer).unwrap();
        unchanged(root, &before);
        assert_eq!(view.hunks.len(), 2);
        let h = &view.hunks[1];
        assert!(view
            .diff
            .content
            .split('\n')
            .nth(h.header)
            .unwrap()
            .starts_with("@@ "));
        apply(
            &sub,
            &expected,
            FILE,
            layer,
            &view.token,
            &[Range {
                start: h.start,
                end: h.end,
            }],
        )
        .unwrap();
        let wanted = if layer == Unstaged {
            format!("staged\n{gap}new\n")
        } else {
            index.clone()
        };
        assert_eq!(staged(&fixture), wanted);
        assert_eq!(fixture.git(&["show", ":a, 中文.txt"]), "keep\n");
        assert_eq!(fs::read(root.join(FILE)).unwrap(), disk.as_bytes());
    }
}

/// 使用与前端相同的未暂存预览取得行号和令牌，不能用测试构造的补丁替代实际 Git 差异。
fn discard_preview(root: &Path) -> (Worktree, String, partial::Preview) {
    let tree = Worktree::discover(root).unwrap();
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, FILE, Unstaged).unwrap();
    (tree, expected, view)
}

/// 索引、HEAD、工作区分别不同。只选一侧、乱序跨块和末行替换都使用原始补丁行号。
#[test]
fn discard_uses_the_new_side_without_touching_either_layer() {
    let gap = "相同\n".repeat(12);
    let index = format!("staged\n{gap}last");
    let disk = format!("working\nextra\n{gap}new");
    let fixture = sample("head\n", &index);
    let root = &fixture.0;
    fixture.git(&["add", "."]);
    fs::write(root.join(FILE), &disk).unwrap();
    fs::write(root.join("a, 中文.txt"), "other\n").unwrap();
    let before = fs::read(root.join(".git/index")).unwrap();
    let (tree, expected, view) = discard_preview(root);
    assert_eq!(view.hunks.len(), 2);
    let discard = |ranges: &[Range]| {
        let (original, result) =
            discard_content(&tree, &expected, FILE, &view.token, ranges).unwrap();
        assert_eq!(original, disk.as_bytes());
        String::from_utf8(result).unwrap()
    };
    let plus = row(&view, "+working");
    let minus = row(&view, "-staged");
    assert_eq!(discard(&[plus]), format!("extra\n{gap}new"));
    assert_eq!(discard(&[minus]), format!("staged\n{disk}"));
    let tail = &view.hunks[1];
    let block = Range {
        start: tail.start,
        end: tail.end,
    };
    assert_eq!(discard(&[block]), format!("working\nextra\n{gap}last"));
    assert_eq!(
        discard(&[block, plus, minus]),
        format!("staged\nextra\n{gap}last")
    );
    // 只插回没有换行的旧末行会粘到新末行，必须拒绝，不能擅自补 LF。
    let err =
        discard_content(&tree, &expected, FILE, &view.token, &[row(&view, "-last")]).unwrap_err();
    assert!(err.contains("末尾换行"), "{err}");
    let staged_view = preview(root, &expected, FILE, Staged).unwrap();
    assert!(discard_content(&tree, &expected, FILE, &staged_view.token, &[plus]).is_err());
    assert!(discard_content(&tree, &expected, "a, 中文.txt", &view.token, &[plus]).is_err());
    assert!(discard_content(&tree, &expected, FILE, &view.token, &[plus, plus]).is_err());
    unchanged(root, &before);
    assert_eq!(staged(&fixture), index);
    assert_eq!(fs::read(root.join(FILE)).unwrap(), disk.as_bytes());
    assert_eq!(fs::read(root.join("a, 中文.txt")).unwrap(), b"other\n");
}

/// Windows 的自动换行可以让两种磁盘原文显示同一份 LF 补丁。既要保留未选字节，
/// 也要用本次原件的换行插回旧行，不能按运行平台重新格式化或复用上次令牌。
#[test]
fn discard_round_trips_crlf_lf_and_rejects_ambiguous_normalization() {
    let fixture = sample("one\nold\nend", "one\r\nnew\r\nextra\r\nend");
    fixture.git(&["config", "core.autocrlf", "true"]);
    let root = &fixture.0;
    let before = fs::read(root.join(".git/index")).unwrap();
    let (tree, expected, view) = discard_preview(root);
    let ranges = [row(&view, "-old"), row(&view, "+new")];
    let discard = |token: &str| discard_content(&tree, &expected, FILE, token, &ranges);
    let (original, result) = discard(&view.token).unwrap();
    assert_eq!(original, b"one\r\nnew\r\nextra\r\nend");
    assert_eq!(result, b"one\r\nold\r\nextra\r\nend");
    assert_eq!(fs::read(root.join(FILE)).unwrap(), original);

    fs::write(root.join(FILE), "one\nnew\nextra\nend").unwrap();
    let lf = preview(root, &expected, FILE, Unstaged).unwrap();
    assert_eq!(view.diff.content, lf.diff.content);
    assert!(discard(&view.token).unwrap_err().contains("已变化"));
    let (original, result) = discard(&lf.token).unwrap();
    assert_eq!(original, b"one\nnew\nextra\nend");
    assert_eq!(result, b"one\nold\nextra\nend");

    fs::write(root.join(FILE), "one\r\nnew\nextra\r\nend").unwrap();
    let mixed = preview(root, &expected, FILE, Unstaged).unwrap();
    assert!(discard(&mixed.token).unwrap_err().contains("换行"));
    assert_eq!(
        fs::read(root.join(FILE)).unwrap(),
        b"one\r\nnew\nextra\r\nend"
    );
    unchanged(root, &before);
}

/// 未做 Git 换行转换的文本允许混合行尾，原样保留。清空文件则没有行尾证据，
/// 此时恢复含换行的行应遵守 Git 的内建检出策略，不能给末行追加换行。
#[test]
fn discard_handles_literal_crlf_and_empty_worktree_files() {
    let fixture = sample("a\r\nold\r\nb\nend", "a\r\nnew\r\nb\nend");
    let root = &fixture.0;
    let (tree, expected, view) = discard_preview(root);
    let ranges = [row(&view, "-old\r"), row(&view, "+new\r")];
    let (original, result) = discard_content(&tree, &expected, FILE, &view.token, &ranges).unwrap();
    assert_eq!(original, b"a\r\nnew\r\nb\nend");
    assert_eq!(result, b"a\r\nold\r\nb\nend");

    let fixture = sample("first\nlast", "");
    fixture.git(&["config", "core.autocrlf", "true"]);
    let root = &fixture.0;
    let (tree, expected, view) = discard_preview(root);
    let ranges = [row(&view, "-last"), row(&view, "-first")];
    let (original, result) = discard_content(&tree, &expected, FILE, &view.token, &ranges).unwrap();
    assert!(original.is_empty());
    assert_eq!(result, b"first\r\nlast");
    assert!(fs::read(root.join(FILE)).unwrap().is_empty());
}

/// 不让工作区属性覆盖索引里的风险属性，也不能沿用过滤器列表已经过期的 Worktree。
/// 探针命令仅登记在临时样本中，任何路径启动它都会留下可检查的标记。
#[test]
fn discard_rejects_ident_encodings_and_drivers_before_conversion() {
    let fixture = sample("old\n$Id$\n", "new\n$Id$\n");
    let root = &fixture.0;
    let attrs = root.join(".gitattributes");
    let (tree, expected, view) = discard_preview(root);
    let ranges = [row(&view, "-old")];
    let reject =
        |tree: &Worktree| discard_content(tree, &expected, FILE, &view.token, &ranges).unwrap_err();
    for rule in ["ident", "working-tree-encoding=UTF-8", "filter=probe"] {
        fs::write(&attrs, format!("*.txt {rule}\n")).unwrap();
        assert!(reject(&tree).contains("无法安全丢弃"), "{rule}");
    }
    for name in ["clean", "smudge", "process"] {
        fixture.git(&[
            "config",
            &format!("filter.probe.{name}"),
            "echo called > filter-called; cat",
        ]);
    }
    assert!(reject(&tree).contains("过滤器配置已变化"));
    let fresh = Worktree::discover(root).unwrap();
    assert!(reject(&fresh).contains("无法安全丢弃"));
    assert!(!root.join("filter-called").exists());

    fs::write(&attrs, "*.txt ident\n").unwrap();
    fixture.git(&["add", ".gitattributes"]);
    fs::write(&attrs, "").unwrap();
    let before = fs::read(root.join(".git/index")).unwrap();
    let (tree, expected, view) = discard_preview(root);
    let error = discard_content(&tree, &expected, FILE, &view.token, &ranges).unwrap_err();
    assert!(error.contains("ident"), "{error}");
    unchanged(root, &before);
    assert_eq!(fs::read(root.join(FILE)).unwrap(), b"new\n$Id$\n");
    assert!(!root.join("filter-called").exists());
}

/// 两份文件均有独立上限。大部分字节在补丁上下文之外，不能只检查差异大小。
#[test]
fn discard_bounds_original_and_rebuilt_bytes_separately() {
    let head = "new\n1\n2\n3\n4\n";
    let tail = "x".repeat(PREVIEW_LIMIT - head.len());
    let disk = format!("{head}{tail}");
    let fixture = sample(&disk.replacen("new", "old", 1), &disk);
    let root = &fixture.0;
    let before = fs::read(root.join(".git/index")).unwrap();
    let (tree, expected, view) = discard_preview(root);
    let plus = row(&view, "+new");
    let minus = row(&view, "-old");
    let discard = |ranges: &[Range]| discard_content(&tree, &expected, FILE, &view.token, ranges);
    let (original, result) = discard(&[plus, minus]).unwrap();
    assert_eq!(original.len(), PREVIEW_LIMIT);
    assert_eq!(result, staged(&fixture).as_bytes());
    assert!(discard(&[minus]).unwrap_err().contains("256 KiB"));

    let larger = format!("+{disk}");
    fs::write(root.join(FILE), &larger).unwrap();
    let view = preview(root, &expected, FILE, Unstaged).unwrap();
    let err =
        discard_content(&tree, &expected, FILE, &view.token, &[row(&view, "++new")]).unwrap_err();
    assert!(err.contains("256 KiB"), "{err}");
    assert_eq!(fs::read(root.join(FILE)).unwrap(), larger.as_bytes());
    unchanged(root, &before);
}

/// 仓库快照、改动类型与路径在预览后都可能变化。即便仍持有旧行号，也不能回退到整文件处理。
#[test]
fn discard_rejects_stale_index_and_non_modified_paths() {
    let fixture = sample("index\n", "worktree\n");
    let root = &fixture.0;
    let (tree, expected, view) = discard_preview(root);
    let ranges = [row(&view, "-index")];
    let reject = |expected: &str, path: &str| {
        discard_content(&tree, expected, path, &view.token, &ranges).unwrap_err()
    };
    fs::write(root.join("new"), "untracked\n").unwrap();
    assert!(reject(&expected, "new").contains("已变化"));
    assert!(reject(&expected, "../outside").contains("路径无效"));
    fixture.git(&["add", "new"]);
    assert!(reject(&expected, FILE).contains("暂存内容已变化"));
    let current = repository(root).unwrap().write_token;
    fs::remove_file(root.join(FILE)).unwrap();
    let before = fs::read(root.join(".git/index")).unwrap();
    assert!(reject(&current, FILE).contains("已删除"));
    assert!(!root.join(FILE).exists());
    unchanged(root, &before);
}
