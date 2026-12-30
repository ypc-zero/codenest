//! 在仓库外的临时目录独立测试重建。清单内容由上层核验，这里只确认原字节和输出边界。

use super::*;

/// 故意保留缩进、换行和缺失记录，确保落盘时不会重新序列化或为缺失项补零字节文件。
const MANIFEST: &[u8] = b"{\r\n  \"files\": [{\"path\":\"missing\", \"missing\":true}]\r\n}\r\n";

/// 模拟已读取的源备份和独立输出父目录。编号文件保留不同内容，用来发现按名称二次读取。
fn sample() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("backup");
    let parent = tmp.path().join("backup-重建");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&parent).unwrap();
    fs::write(source.join("index"), b"DIRC private").unwrap();
    fs::write(source.join("file-0000"), b"changed").unwrap();
    (tmp, source, parent)
}

/// 原件、空文件和大于两个读回缓冲区的二进制文件按原路径保存。两次重建互不覆盖。
#[test]
fn restores_only_supplied_originals_and_exact_manifest() {
    let (_tmp, source, parent) = sample();
    fs::write(parent.join("manifest.json"), b"unrelated").unwrap();
    let binary = vec![0xff; 32769];
    let files: &[(&str, &[u8])] = &[
        ("旧目录/子目录/改名前.bin", &binary),
        ("旧目录/空文件", b""),
        ("旧目录/子目录/文本", b"one\r\ntwo\0"),
        ("manifest.json", b"tracked"),
    ];
    let first = rebuild(&parent, &source, MANIFEST, files).unwrap();
    let second = rebuild(&parent, &source, MANIFEST, files).unwrap();
    assert_ne!(first, second);
    for output in [first, second] {
        assert_eq!(output.parent(), Some(parent.as_path()));
        let name = output.file_name().unwrap().to_str().unwrap();
        assert!(uuid::Uuid::parse_str(name.strip_prefix("codenest-restore-").unwrap()).is_ok());
        exact_entries(&output, ["files", "manifest.json"].into_iter()).unwrap();
        assert_eq!(fs::read(output.join("manifest.json")).unwrap(), MANIFEST);
        let tree = output.join("files");
        exact_entries(&tree, ["旧目录", "manifest.json"].into_iter()).unwrap();
        for &(name, bytes) in files {
            assert_eq!(fs::read(tree.join(name)).unwrap(), bytes);
        }
    }
    assert_eq!(fs::read(source.join("index")).unwrap(), b"DIRC private");
    assert_eq!(fs::read(source.join("file-0000")).unwrap(), b"changed");
    assert_eq!(
        fs::read(parent.join("manifest.json")).unwrap(),
        b"unrelated"
    );
}

/// 全部原件原先缺失时，根清单仍保留记录，空目录中没有原索引、编号文件或缺失占位符。
#[test]
fn missing_only_keeps_empty_files_directory() {
    let (_tmp, source, parent) = sample();
    let output = rebuild(&parent, &source, MANIFEST, &[]).unwrap();
    exact_entries(&output, ["files", "manifest.json"].into_iter()).unwrap();
    exact_entries(&output.join("files"), std::iter::empty()).unwrap();
    assert_eq!(fs::read(output.join("manifest.json")).unwrap(), MANIFEST);
}

/// Windows 设备、数据流、管理目录别名、空分量和深层穿越在磁盘写入之前即失败。
#[test]
fn invalid_components_and_excess_depth_leave_no_directory() {
    let (_tmp, source, parent) = sample();
    for path in [
        "",
        ".",
        "..",
        "/absolute",
        "C:/disk",
        "C:relative",
        r"\\server\share",
        r"\\?\C:\device",
        r"..\escape",
        "a/../b",
        "a/./b",
        "a//b",
        "a/",
        ".GIT/index",
        "safe/Git~1/index",
        "x:stream",
        "aux.txt",
        "CON .txt",
        "COM¹",
        "dir./file",
        "dir /file",
        "a\0b",
        "a\u{202e}b",
        "a*",
    ] {
        assert_eq!(
            rebuild(&parent, &source, MANIFEST, &[(path, b"x")]).unwrap_err(),
            INVALID_PATH,
            "{path:?}"
        );
    }
    let limit = vec!["a"; MAX_DEPTH].join("/");
    let over = format!("{limit}/b");
    assert!(rebuild(&parent, &source, MANIFEST, &[(&over, b"")]).is_err());
    exact_entries(&parent, std::iter::empty()).unwrap();
    // 边界值也要真正创建并读回，以覆盖递归写入和长路径下的句柄保护。
    let output = rebuild(&parent, &source, MANIFEST, &[(&limit, b"ok")]).unwrap();
    assert_eq!(fs::read(output.join("files").join(limit)).unwrap(), b"ok");
}

/// 整路径不同也不能合并大小写不一致的中间目录。包含倒序输入、非 ASCII 和文件占用目录。
#[test]
fn conflicts_at_any_level_fail_before_writing() {
    let (_tmp, source, parent) = sample();
    for (a, b) in [
        ("dir/x", "dir/x"),
        ("dir/a", "dir/A"),
        ("dir/a", "DIR/b"),
        ("dir/ä/x", "dir/Ä/y"),
        ("file", "FILE/x"),
        ("top/file/x", "TOP/file"),
    ] {
        assert_eq!(
            rebuild(&parent, &source, MANIFEST, &[(a, b""), (b, b"")]).unwrap_err(),
            INVALID_PATH
        );
    }
    exact_entries(&parent, std::iter::empty()).unwrap();
}

/// 只使用真实、已有且位于源外的父目录。普通工作树和关联工作树的下级同样受到保护。
#[test]
fn rejects_source_worktrees_and_unknown_parents() {
    let (tmp, source, parent) = sample();
    let sub = source.join("sub");
    fs::create_dir(&sub).unwrap();
    for bad in [
        &source,
        &sub,
        &parent.join("absent"),
        Path::new("."),
        &parent.join("../backup"),
    ] {
        assert!(rebuild(bad, &source, MANIFEST, &[]).is_err());
    }
    assert!(rebuild(&parent, &source.join("absent"), MANIFEST, &[]).is_err());
    #[cfg(windows)]
    {
        assert!(rebuild(&tmp.path().join("BACKUP/sub"), &source, MANIFEST, &[]).is_err());
        assert!(rebuild(&parent.canonicalize().unwrap(), &source, MANIFEST, &[]).is_err());
    }
    exact_entries(&sub, std::iter::empty()).unwrap();
    exact_entries(&parent, std::iter::empty()).unwrap();
    for marker in ["tree", "linked"] {
        let root = tmp.path().join(marker);
        let dest = root.join("nested");
        fs::create_dir_all(&dest).unwrap();
        if marker == "tree" {
            fs::create_dir(root.join(".git")).unwrap();
        } else {
            fs::write(root.join(".git"), "gitdir: external").unwrap();
        }
        assert!(rebuild(&dest, &source, MANIFEST, &[]).is_err());
        exact_entries(&dest, std::iter::empty()).unwrap();
    }
}

/// 目录联接或符号链接不能作为父目录、祖先或备份源，即使实际目标位于仓库外。
#[test]
fn refuses_linked_ancestors_and_sources() {
    let (tmp, source, parent) = sample();
    let alias = tmp.path().join("alias");
    fs::create_dir(source.join("sub")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&source, &alias).unwrap();
    #[cfg(windows)]
    {
        use std::{os::windows::process::CommandExt, process::Command};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        assert!(Command::new("cmd.exe")
            .current_dir(tmp.path())
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/d", "/c", "mklink", "/J", "alias", "backup"])
            .output()
            .unwrap()
            .status
            .success());
    }
    for path in [&alias, &alias.join("sub")] {
        assert!(rebuild(path, &parent, MANIFEST, &[]).is_err());
        assert!(rebuild(&parent, path, MANIFEST, &[]).is_err());
    }
    exact_entries(&parent, std::iter::empty()).unwrap();
    exact_entries(&source.join("sub"), std::iter::empty()).unwrap();
}

/// 模拟独占建目录后有其他进程抢先放入同名项。既不能接管该目录，也不能误删已有数据。
#[test]
fn occupied_entry_preserves_data_and_reports_only_generated_name() {
    let (_tmp, _source, parent) = sample();
    let guard = Parent::open(&parent).unwrap();
    let name = "codenest-restore-test";
    let output = parent.join(name);
    let directory = create_directory(&guard.directory, &output).unwrap();
    let occupied = output.join("files");
    fs::write(&occupied, b"external").unwrap();
    let plan = Tree::plan(MANIFEST, &[("secret", b"private")]).unwrap();
    let error = finish(&plan, output.clone(), directory, name).unwrap_err();
    assert!(error.contains(name) && error.contains("部分副本"));
    assert!(!error.contains("secret") && !error.contains("backup"));
    assert_eq!(fs::read(occupied).unwrap(), b"external");
    assert!(!output.join("manifest.json").exists());
    assert!(create_directory(&guard.directory, &output).is_err());
}

/// 深层写入之后即使根目录仍完全匹配，叶目录被插入额外文件也必须导致最终核对失败。
#[test]
fn final_check_covers_nested_directories() {
    let (_tmp, _source, parent) = sample();
    let guard = Parent::open(&parent).unwrap();
    let output = parent.join("copy");
    let directory = create_directory(&guard.directory, &output).unwrap();
    let plan = Tree::plan(MANIFEST, &[("nested/file", b"original")]).unwrap();
    let mut created = Vec::new();
    plan.write(output.clone(), directory, &mut created).unwrap();
    created.iter().try_for_each(Created::verify).unwrap();
    let nested = output.join("files/nested");
    #[cfg(windows)]
    {
        // 全树写完、最终复核前仍不允许另一进程换走目录或原地截断文件。
        assert!(fs::rename(&nested, output.join("moved")).is_err());
        assert!(fs::write(nested.join("file"), b"modified").is_err());
    }
    fs::write(nested.join("extra"), b"external").unwrap();
    assert!(created.iter().try_for_each(Created::verify).is_err());
    assert_eq!(fs::read(nested.join("file")).unwrap(), b"original");
}
