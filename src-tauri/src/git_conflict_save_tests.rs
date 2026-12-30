//! 真实合并中的写回、还原和过期确认。所有文件和管理目录都属于临时样本。
use super::*;
use conflict_save::{apply, review, Request};

/// 从真实列表和详情取得试选信息，禁止测试自行伪造展示版本。
fn request(root: &Path, path: &str, choices: &[&str]) -> Request {
    let expected = repository(root).unwrap().write_token;
    let draft = conflict::detail(root, path, &expected)
        .unwrap()
        .draft
        .unwrap();
    Request {
        path: path.into(),
        expected,
        draft_token: Some(draft.token),
        choices: choices.iter().map(|s| s.to_string()).collect(),
    }
}

/// 模拟新进程，只持有当前列表和路径，没有旧的正文、试选版本和票据。
fn restore(root: &Path, path: &str) -> Request {
    Request {
        path: path.into(),
        expected: repository(root).unwrap().write_token,
        draft_token: None,
        choices: vec![],
    }
}

/// 确认页不落盘。核对写回后的每个路径、原件、结果和未解决状态，随后反向确认并拒绝票据重放。
#[test]
fn conflict_save_round_trip_keeps_every_other_byte() {
    let repo = diverged();
    merge_conflict(&repo);
    let root = &repo.0;
    let path = root.join(CONTENT);
    let original="\u{feff}公共\r\n<<<<<<< HEAD\r\n上\r\n||||||| base\r\n基\r\n=======\r\n下\r\n>>>>>>> other\r\n中\n<<<<<<<\n甲\n|||||||\n旧\n=======\n乙\n>>>>>>>\n末";
    let result = "\u{feff}公共\r\n基\r\n中\n乙\n甲\n末";
    fs::write(&path, original).unwrap();
    let req = request(root, CONTENT, &["base", "reverse"]);
    let mut before = snapshot(root);
    let plan = review(root, &req).unwrap();
    assert!(!plan.restore && plan.diff.content.contains("<<<<<<<"));
    assert_eq!(before, snapshot(root));
    assert!(!plan.backup.exists());
    let saved = apply(root, &req, &plan.ticket).unwrap();
    assert_eq!(saved.backup, plan.backup);
    assert_eq!(
        fs::read(saved.backup.join("original")).unwrap(),
        original.as_bytes()
    );
    assert_eq!(
        fs::read(saved.backup.join("result")).unwrap(),
        result.as_bytes()
    );
    before.insert(path.clone(), result.as_bytes().to_vec());
    let mut after = snapshot(root);
    after.retain(|p, _| !p.starts_with(root.join(".git").join(saved.backup.file_name().unwrap())));
    assert_eq!(before, after);
    let undo = restore(root, CONTENT);
    let written = snapshot(root);
    let preview = review(root, &undo).unwrap();
    assert!(preview.restore && preview.diff.content.contains("+<<<<<<<"));
    assert_eq!(written, snapshot(root));
    assert!(apply(root, &undo, &preview.ticket).unwrap().restore);
    let mut expected = written;
    expected.insert(path, original.as_bytes().to_vec());
    assert!(apply(root, &req, &plan.ticket).is_err());
    assert!(apply(root, &undo, &preview.ticket).is_err());
    assert_eq!(expected, snapshot(root));
}

/// 同样的合并头和文件长度不足以证明现场未变。已有外部锁、操作标记、调换文件或改选均应停止。
#[test]
fn conflict_save_rejects_external_changes_and_forged_choices() {
    let repo = diverged();
    merge_conflict(&repo);
    let root = &repo.0;
    let path = root.join(CONTENT);
    let mut req = request(root, CONTENT, &["first"]);
    let plan = review(root, &req).unwrap();
    req.choices[0] = "second".into();
    assert!(apply(root, &req, &plan.ticket).is_err());
    for choice in ["base", "unknown"] {
        req.choices[0] = choice.into();
        assert!(review(root, &req).is_err());
    }
    req.choices.clear();
    assert!(review(root, &req).is_err());
    req.choices.push("first".into());
    for marker in ["index.lock", "CHERRY_PICK_HEAD"] {
        let plan = review(root, &req).unwrap();
        let lock = root.join(".git").join(marker);
        fs::write(&lock, "外部操作").unwrap();
        let before = snapshot(root);
        assert!(apply(root, &req, &plan.ticket).is_err());
        assert_eq!(snapshot(root), before);
        fs::remove_file(lock).unwrap();
    }
    let plan = review(root, &req).unwrap();
    let original = fs::read_to_string(&path).unwrap();
    fs::write(&path, original.replace("main", "test")).unwrap();
    let before = snapshot(root);
    assert!(apply(root, &req, &plan.ticket).is_err());
    assert_eq!(snapshot(root), before);
    fs::write(&path, &original).unwrap();
    let plan = review(root, &req).unwrap();
    fs::rename(&path, root.join(".git/elsewhere")).unwrap();
    fs::write(&path, original).unwrap();
    let before = snapshot(root);
    assert!(apply(root, &req, &plan.ticket).is_err());
    assert_eq!(snapshot(root), before);
}

/// 关联工作树和双方新增，允许选择空段。之后的编辑和备份被改动时均不可覆盖。
#[test]
fn conflict_save_linked_empty_result_and_damaged_backup() {
    let main = diverged();
    let linked = Fixture::new();
    let root = &linked.0;
    main.git(&[
        "worktree",
        "add",
        "--detach",
        root.to_str().unwrap(),
        "main",
    ]);
    merge_conflict(&linked);
    let dir = write::git_directory(root, "--absolute-git-dir").unwrap();
    let name = "同时新增";
    let path = root.join(name);
    fs::write(&path, "<<<<<<<\n=======\nother\n>>>>>>>\n").unwrap();
    let req = request(root, name, &["first"]);
    let plan = review(root, &req).unwrap();
    assert_eq!(plan.after_size, 0);
    let saved = apply(root, &req, &plan.ticket).unwrap();
    assert_eq!(
        saved.backup.parent().unwrap().canonicalize().unwrap(),
        dir.canonicalize().unwrap()
    );
    assert_eq!(fs::read(&path).unwrap(), b"");
    let undo = restore(root, name);
    let plan = review(root, &undo).unwrap();
    fs::write(&path, "后续编辑").unwrap();
    assert!(apply(root, &undo, &plan.ticket).is_err());
    assert!(review(root, &undo).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "后续编辑");
    fs::write(&path, "").unwrap();
    let plan = review(root, &undo).unwrap();
    fs::write(
        saved.backup.join("original"),
        "<<<<<<<\n=======\nthird\n>>>>>>>\n",
    )
    .unwrap();
    assert!(apply(root, &undo, &plan.ticket).is_err());
    assert!(review(root, &undo).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"");
}

/// 显式还原请求与丢字段、注入任意正文的请求必须区分。
#[test]
fn conflict_save_request_is_closed() {
    for body in [
        r#"{"path":"a","expected":"e","choices":[]}"#,
        r#"{"path":"a","expected":"e","draftToken":null,"choices":[],"content":"new"}"#,
    ] {
        assert!(serde_json::from_str::<Request>(body).is_err());
    }
}
