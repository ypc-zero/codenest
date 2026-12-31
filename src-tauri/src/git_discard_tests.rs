//! 工作区安全丢弃的 Windows 真仓库测试。每项均比对工作区字节与真实索引。
use super::{
    discard::{apply, review, Request},
    local_write_tests::writable_fixture,
    partial::{preview, Range},
    *,
};

/// 特殊字符必须按字面路径处理，同级普通文件不得被误命中。
const FILE: &str = "[a] 工作.txt";

/// 制造一个普通的单文件仓库；用户 Git 环境由现有样本工具隔离。
fn sample(base: &str, edited: &str) -> Fixture {
    let fixture = writable_fixture();
    fs::write(fixture.0.join(FILE), base).unwrap();
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-m", "丢弃基线"]);
    fs::write(fixture.0.join(FILE), edited).unwrap();
    fixture
}

/// 先取得真实精细预览，默认将每个块的正文完整选中。
fn select(root: &Path) -> Request {
    let expected = repository(root).unwrap().write_token;
    let view = preview(root, &expected, FILE, GitLayer::Unstaged).unwrap();
    Request {
        path: FILE.into(),
        expected,
        token: view.token,
        ranges: view
            .hunks
            .iter()
            .map(|h| Range {
                start: h.start,
                end: h.end,
            })
            .collect(),
        restore_key: None,
    }
}

/// 只凭可持久化的键和重新读取的版本恢复，不保留进程中的原文或旧票据。
fn restore(root: &Path, key: &str) -> Request {
    Request {
        path: FILE.into(),
        expected: repository(root).unwrap().write_token,
        token: String::new(),
        ranges: vec![],
        restore_key: Some(key.into()),
    }
}

/// 核对未选块、同一文件的已暂存版本、其他文件、全份明文备份、票据消费和还原。
#[test]
fn layers_and_unselected_hunks_survive_round_trip() {
    let gap = "相同\r\n".repeat(10);
    let index_text = format!("暂存\r\n{gap}原尾");
    let edited = format!("编辑\r\n{gap}新尾");
    let result = format!("编辑\r\n{gap}原尾");
    let f = sample("初始\r\n", &index_text);
    let root = &f.0;
    fs::write(root.join("a 工作.txt"), "保留").unwrap();
    f.git(&["add", "."]);
    fs::write(root.join(FILE), &edited).unwrap();
    let mut req = select(root);
    assert_eq!(req.ranges.len(), 2);
    req.ranges.remove(0);
    let index = fs::read(root.join(".git/index")).unwrap();
    let view = review(root, &req).unwrap();
    assert!(!view.receipt.backup.exists());
    assert!(view.diff.content.contains("-新尾") && view.diff.content.contains("+原尾"));
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), edited);
    let receipt = apply(root, &req, &view.ticket).unwrap();
    assert!(!receipt.restore);
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), result);
    assert_eq!(
        fs::read_to_string(receipt.backup.join("original")).unwrap(),
        edited
    );
    assert_eq!(
        fs::read_to_string(receipt.backup.join("result")).unwrap(),
        result
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert!(apply(root, &req, &view.ticket).is_err());
    let undo = restore(root, &receipt.key);
    let view = review(root, &undo).unwrap();
    assert!(view.diff.content.contains("-原尾") && view.diff.content.contains("+新尾"));
    assert!(apply(root, &undo, &view.ticket).unwrap().restore);
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), edited);
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(f.git(&["show", ":a 工作.txt"]), "保留");
    assert_eq!(f.git(&["show", &format!(":{FILE}")]), index_text);
}

/// 同一文件反复回到相同的空文本基线，原件不能互相覆盖，后续编辑不能被还原覆盖。
#[test]
fn clean_empty_file_can_restore_each_distinct_backup() {
    let f = sample("", "第一份\n");
    let root = &f.0;
    let discard = || {
        let req = select(root);
        let view = review(root, &req).unwrap();
        let result = apply(root, &req, &view.ticket).unwrap();
        assert!(repository(root).unwrap().changes.is_empty());
        result.key
    };
    let first = discard();
    fs::write(root.join(FILE), "第二份\n").unwrap();
    let second = discard();
    assert_ne!(first, second);
    let undo = restore(root, &first);
    let view = review(root, &undo).unwrap();
    fs::write(root.join(FILE), "之后的保存").unwrap();
    assert!(apply(root, &undo, &view.ticket).is_err());
    assert!(review(root, &restore(root, &second)).is_err());
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "之后的保存");
    fs::write(root.join(FILE), "").unwrap();
    let view = review(root, &undo).unwrap();
    apply(root, &undo, &view.ticket).unwrap();
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "第一份\n");
}

/// 旧确认不能在切换选区、外部编辑、索引变化及同内容换文件后继续执行。
#[test]
fn stale_file_index_or_replayed_review_never_writes() {
    let f = sample("索引\n", "待核对\n");
    let root = &f.0;
    let req = select(root);
    let original = review(root, &req).unwrap();
    let view = review(root, &req).unwrap();
    assert!(apply(root, &req, &original.ticket).is_err());
    fs::write(root.join(FILE), "别人保存").unwrap();
    assert!(apply(root, &req, &view.ticket).is_err());
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "别人保存");
    fs::write(root.join(FILE), "待核对\n").unwrap();
    assert!(apply(root, &req, &view.ticket).is_err());
    let view = review(root, &req).unwrap();
    fs::rename(root.join(FILE), root.join("替换前")).unwrap();
    fs::write(root.join(FILE), "待核对\n").unwrap();
    assert!(apply(root, &req, &view.ticket).is_err());
    let view = review(root, &req).unwrap();
    f.git(&["add", "--", "替换前"]);
    assert!(apply(root, &req, &view.ticket).is_err());
    assert_eq!(f.git(&["show", ":替换前"]), "待核对\n");
    assert!(!view.receipt.backup.exists());
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "待核对\n");
}

/// 锁和操作现场不可绕过，预先存在的不完整备份绝不修复或覆盖。
#[test]
fn lock_markers_and_backup_collision_preserve_every_file() {
    let f = sample("原\n", "改\n");
    let root = &f.0;
    let req = select(root);
    let index = fs::read(root.join(".git/index")).unwrap();
    for name in ["index.lock", "CHERRY_PICK_HEAD", "BISECT_LOG"] {
        let view = review(root, &req).unwrap();
        let marker = root.join(".git").join(name);
        fs::write(&marker, "其他进程").unwrap();
        assert!(apply(root, &req, &view.ticket).is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "其他进程");
        fs::remove_file(marker).unwrap();
    }
    let view = review(root, &req).unwrap();
    let backup = &view.receipt.backup;
    fs::create_dir(backup).unwrap();
    fs::write(backup.join("original"), "不可改写").unwrap();
    assert!(apply(root, &req, &view.ticket)
        .unwrap_err()
        .contains("备份"));
    assert_eq!(
        fs::read_to_string(backup.join("original")).unwrap(),
        "不可改写"
    );
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "改\n");
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
}

/// 关联工作树从子目录写回，只能在自己的管理目录留存副本。原件被改动后拒绝恢复。
#[test]
fn linked_checkout_owns_its_backup_and_rejects_tampering() {
    let main = sample("原\n", "主树\n");
    let other = Fixture::new();
    let root = &other.0;
    main.git(&[
        "worktree",
        "add",
        "--detach",
        root.to_str().unwrap(),
        "HEAD",
    ]);
    let sub = root.join("子目录");
    fs::create_dir(&sub).unwrap();
    fs::write(root.join(FILE), "关联\n").unwrap();
    let req = select(root);
    let view = review(&sub, &req).unwrap();
    let result = apply(&sub, &req, &view.ticket).unwrap();
    // TEMP 可能是 8.3 短路径，Git 会规范化用户名。按实际管理目录逐级核对归属。
    let admin = PathBuf::from(other.git(&["rev-parse", "--absolute-git-dir"]).trim());
    let actual = result.backup.canonicalize().unwrap();
    assert_eq!(actual.parent().unwrap(), admin.canonicalize().unwrap());
    assert_eq!(
        actual.ancestors().nth(2).unwrap(),
        main.0.join(".git/worktrees").canonicalize().unwrap()
    );
    assert_eq!(fs::read_to_string(main.0.join(FILE)).unwrap(), "主树\n");
    let undo = restore(root, &result.key);
    let view = review(root, &undo).unwrap();
    fs::write(result.backup.join("original"), "伪造\n").unwrap();
    assert!(apply(root, &undo, &view.ticket).is_err());
    // 即便清单与原件被一起替换，用户保存的备份键仍应检出原文与上次写入不一致。
    let manifest = result.backup.join("manifest.json");
    let previous = fs::read_to_string(&manifest).unwrap();
    let hash = |s: &str| {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(s.as_bytes()))
    };
    assert!(previous.contains(&hash("关联\n")));
    fs::write(
        &manifest,
        previous.replace(&hash("关联\n"), &hash("伪造\n")),
    )
    .unwrap();
    assert!(review(root, &undo).is_err());
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), "原\n");
}

/// 不允许省略方向、指定绝对路径、重用选区或在请求中注入正文。
#[test]
fn request_is_closed_and_rejects_ambiguous_directions() {
    let mut input = serde_json::json!({"path":FILE,"expected":"version","token":"x","ranges":[]});
    assert!(serde_json::from_value::<Request>(input.clone()).is_err());
    input["restoreKey"] = serde_json::Value::Null;
    let req: Request = serde_json::from_value(input.clone()).unwrap();
    assert!(review(Path::new("."), &req).is_err());
    input["content"] = serde_json::json!("外部文本");
    assert!(serde_json::from_value::<Request>(input).is_err());
}
