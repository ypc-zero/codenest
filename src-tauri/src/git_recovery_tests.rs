//! 在临时仓库构造真实的双亲提交与两版备份，不修改开发仓库和用户配置。
use super::{
    merge_backup::{
        recovery::{archive, diff, export, inspect},
        Backup, RECOVERY_DIR,
    },
    *,
};

/// 先保存检出前的工作区与真实索引，再改变源文件、空文件和新增路径。
fn sample() -> Fixture {
    let repo = Fixture::new();
    repo.init();
    let root = &repo.0;
    fs::write(root.join("data"), b"original\n").unwrap();
    fs::write(root.join("empty"), []).unwrap();
    repo.git(&["add", "."]);
    repo.git(&["commit", "-qm", "first"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    fs::write(root.join("data"), b"incoming\n").unwrap();
    fs::write(root.join("new"), [0, 255]).unwrap();
    repo.git(&["rm", "empty"]);
    repo.git(&["add", "."]);
    let tree = repo.git(&["write-tree"]);
    let target = repo.git(&["commit-tree", tree.trim(), "-m", "incoming"]);
    let commit = repo.git(&[
        "commit-tree",
        tree.trim(),
        "-p",
        head.trim(),
        "-p",
        target.trim(),
        "-m",
        "merge",
    ]);
    repo.git(&["restore", "--source=HEAD", "--staged", "--worktree", "."]);
    Backup::create(
        root,
        &root.join(".git"),
        head.trim(),
        target.trim(),
        commit.trim(),
        &["data".into(), "empty".into(), "new".into()],
    )
    .unwrap();
    repo
}

/// 直接读取测试目录中预期的普通文件，核对清单、编号副本和索引都未改变。
fn bytes(dir: &Path) -> std::collections::BTreeMap<std::ffi::OsString, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|item| {
            let item = item.unwrap();
            (item.file_name(), fs::read(item.path()).unwrap())
        })
        .collect()
}

/// 同时覆盖无引用的拟写入提交、空与缺失、二进制新增和两次独立导出。
#[test]
fn compare_and_export_without_modifying_source() {
    let repo = sample();
    let root = &repo.0;
    let source = root.join(".git").join(RECOVERY_DIR);
    let original = bytes(&source);
    let old = serde_json::to_value(inspect(root).unwrap()).unwrap();
    assert_eq!(old["currentHead"], old["head"]);
    assert_ne!(old["currentHead"], old["commit"]);
    assert_eq!(old["indexStatus"], "same");
    assert_eq!(old["files"][0]["status"], "same");
    assert_eq!(old["files"][1]["before"], 0);
    assert_eq!(old["files"][2]["status"], "absent");
    fs::write(root.join("data"), b"external\n").unwrap();
    fs::remove_file(root.join("empty")).unwrap();
    fs::write(root.join("new"), [0, 255]).unwrap();
    let out = tempfile::tempdir().unwrap();
    assert!(export(root, old["token"].as_str().unwrap(), out.path()).is_err());
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
    let view = inspect(root).unwrap();
    let now = serde_json::to_value(&view).unwrap();
    for (i, status) in ["changed", "removed", "added"].iter().enumerate() {
        assert_eq!(now["files"][i]["status"], *status);
    }
    let change = diff(root, &view.token, "data").unwrap();
    assert_eq!(change.kind, "patch");
    assert!(change.content.contains("+external") && change.content.contains("-original"));
    assert!(diff(root, &view.token, ".git/index").is_err());
    assert!(export(root, &view.token, root).is_err());
    let first = export(root, &view.token, out.path()).unwrap();
    let second = export(root, &view.token, out.path()).unwrap();
    assert_ne!(first, second);
    for dir in [&source, Path::new(&first), Path::new(&second)] {
        assert_eq!(original, bytes(dir));
    }
    assert_eq!(fs::read(root.join("data")).unwrap(), b"external\n");
}

/// 真实导出后移除临时仓库，仍可独立重建。空文件、缺失项和原索引分别处理。
#[test]
fn rebuild_export_without_repository() {
    let repo = sample();
    let root = &repo.0;
    let out = tempfile::tempdir().unwrap();
    let token = inspect(root).unwrap().token;
    let source = export(root, &token, out.path()).unwrap();
    let other = export(root, &token, out.path()).unwrap();
    assert!(archive::preview(root.join(".git").join(RECOVERY_DIR).to_str().unwrap()).is_err());
    drop(repo);
    let dir = Path::new(&source);
    let original = bytes(dir);
    let view = serde_json::to_value(archive::preview(&source).unwrap()).unwrap();
    assert_eq!(view["version"], 2);
    assert_eq!(view["files"][1]["size"], 0);
    assert!(view["files"][2]["size"].is_null());
    let ticket = view["token"].as_str().unwrap();
    assert!(archive::rebuild(Path::new(&other), ticket, out.path()).is_err());
    assert!(archive::rebuild(dir, ticket, dir).is_err());
    let result = std::path::PathBuf::from(archive::rebuild(dir, ticket, out.path()).unwrap());
    assert_eq!(
        fs::read(result.join("manifest.json")).unwrap(),
        fs::read(dir.join("manifest.json")).unwrap()
    );
    assert_eq!(fs::read(result.join("files/data")).unwrap(), b"original\n");
    assert!(fs::read(result.join("files/empty")).unwrap().is_empty());
    assert!(!result.join("files/new").exists());
    assert!(!result.join("index").exists());
    assert_eq!(original, bytes(dir));
}

/// 改写等长内容、清单路径或降级格式均不能沿用预览授权，失败不能产生目标目录。
#[test]
fn independent_preview_checks_contents_and_refuses_legacy_write() {
    let repo = sample();
    let root = &repo.0;
    let out = tempfile::tempdir().unwrap();
    let source = export(root, &inspect(root).unwrap().token, out.path()).unwrap();
    let dir = Path::new(&source);
    let view = serde_json::to_value(archive::preview(&source).unwrap()).unwrap();
    let ticket = view["token"].as_str().unwrap();
    for name in ["index", "file-0000"] {
        let path = dir.join(name);
        let mut data = fs::read(&path).unwrap();
        data[0] ^= 1;
        fs::write(&path, &data).unwrap();
        assert!(archive::preview(&source).is_err());
        assert!(archive::rebuild(dir, ticket, out.path()).is_err());
        data[0] ^= 1;
        fs::write(&path, &data).unwrap();
    }
    let file = dir.join("manifest.json");
    let mut m: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for (field, value) in [
        ("/files/0/path", "date".to_owned()),
        ("/manifestSha256", "0".repeat(64)),
    ] {
        let mut changed = m.clone();
        *changed.pointer_mut(field).unwrap() = value.into();
        fs::write(&file, changed.to_string()).unwrap();
        assert!(archive::preview(&source).is_err());
        assert!(archive::rebuild(dir, ticket, out.path()).is_err());
    }
    // 兼容没有任何摘要的第一版，重新预览也不允许写盘。
    m["version"] = 1.into();
    m.as_object_mut().unwrap().remove("manifestSha256");
    m["index"].as_object_mut().unwrap().remove("sha256");
    for row in m["files"].as_array_mut().unwrap() {
        row.as_object_mut().unwrap().remove("sha256");
    }
    fs::write(file, m.to_string()).unwrap();
    let old = serde_json::to_value(archive::preview(&source).unwrap()).unwrap();
    assert_eq!(old["version"], 1);
    assert!(archive::rebuild(dir, ticket, out.path()).is_err());
    assert!(archive::rebuild(dir, old["token"].as_str().unwrap(), out.path()).is_err());
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 1);
}

/// 用户连续选择两个文件时，第二次读取不能误报仓库正在写入。
#[test]
fn consecutive_file_reads_can_overlap() {
    let repo = sample();
    let root = &repo.0;
    let token = inspect(root).unwrap().token;
    std::thread::scope(|scope| {
        let first = scope.spawn(|| diff(root, &token, "data"));
        let next = scope.spawn(|| diff(root, &token, "empty"));
        assert!(first.join().unwrap().is_ok());
        assert!(next.join().unwrap().is_ok());
    });
}

/// 拒绝旧令牌、跨工作树和备份等长变动，索引丢失不会被当成空索引。
#[test]
fn stale_contents_and_separate_worktrees() {
    let repo = sample();
    let root = &repo.0;
    let linked = tempfile::tempdir().unwrap();
    let other = linked.path().join("linked");
    repo.git(&[
        "worktree",
        "add",
        "--detach",
        other.to_str().unwrap(),
        "HEAD",
    ]);
    assert!(inspect(&other).is_err());
    let token = inspect(root).unwrap().token;
    assert!(export(root, &token, &other).is_err());
    let admin = root.join(".git");
    fs::write(admin.join(RECOVERY_DIR).join("file-0000"), b"modified\n").unwrap();
    assert!(diff(root, &token, "data").is_err());
    // 新进程没有旧令牌，也应能发现磁盘原件已被等长改写。
    assert!(inspect(root).is_err());
    fs::write(admin.join(RECOVERY_DIR).join("file-0000"), b"original\n").unwrap();
    let token = inspect(root).unwrap().token;
    fs::remove_file(admin.join("index")).unwrap();
    assert!(diff(root, &token, "data").is_err());
    assert_eq!(
        serde_json::to_value(inspect(root).unwrap()).unwrap()["indexStatus"],
        "missing"
    );
    assert!(!admin.join("index").exists());
}

/// 只有 Git 双亲实际涉及的路径、固定的副本编号和精确的长度可以通过。
#[test]
fn malformed_or_redirected_manifest_is_never_followed() {
    let repo = sample();
    let root = &repo.0;
    let dir = root.join(".git").join(RECOVERY_DIR);
    let file = dir.join("manifest.json");
    let raw = fs::read(&file).unwrap();
    fs::write(root.join("private"), b"do not read").unwrap();
    for (pointer, replacement) in [
        ("/files/0/path", serde_json::json!("../private")),
        ("/files/0/path", serde_json::json!("private")),
        ("/files/0/path", serde_json::json!("EMPTY")),
        ("/files/0/backup", serde_json::json!("../index")),
        ("/files/0/size", serde_json::json!(1)),
        ("/files/1/missing", serde_json::json!(true)),
        ("/version", serde_json::json!(3)),
        ("/target", serde_json::json!("a".repeat(40))),
    ] {
        let mut m: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        *m.pointer_mut(pointer).unwrap() = replacement;
        fs::write(&file, m.to_string()).unwrap();
        assert!(inspect(root).is_err(), "{pointer}");
    }
    fs::write(&file, &raw).unwrap();
    fs::write(dir.join("unknown"), []).unwrap();
    assert!(inspect(root).is_err());
    fs::remove_file(dir.join("unknown")).unwrap();
    fs::hard_link(dir.join("index"), root.join("alias")).unwrap();
    assert!(inspect(root).is_err());
    fs::remove_file(root.join("alias")).unwrap();
    fs::remove_file(dir.join("file-0001")).unwrap();
    assert!(inspect(root).is_err());
    assert_eq!(fs::read(file).unwrap(), raw);
}
