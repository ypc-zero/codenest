//! 临时仓库中的精细暂存回归。通过真实 Git 对象和磁盘原文分别核对两层内容。

use super::{
    local_write_tests::writable_fixture,
    partial::{apply, preview, Range},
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
