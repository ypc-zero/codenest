//! 恢复副本导出只使用独立临时目录，测试结束由样本自身回收，产品代码不删除任何导出物。

use super::*;

/// 清单位于输入首项，编号有空洞，涵盖非法 UTF-8、空文件和换行符。
const ENTRIES: &[(&str, &[u8])] = &[
    ("manifest.json", b"{ }\r\n"),
    ("index", b"DIRC\0\xff"),
    ("file-0000", b""),
    ("file-9999", b"\xff\0\n\r\n"),
];

/// 模拟关联工作树，专属管理目录和共享目录都在工作树外。
fn sample() -> (tempfile::TempDir, Vec<PathBuf>, PathBuf) {
    // 成功样本必须位于开发仓库之外，避免测试目录本身继承本项目的 .git 标记。
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let protected = vec![
        root.join("tree"),
        root.join("common/wt"),
        root.join("common"),
    ];
    let parent = root.join("tree-导出");
    for dir in protected.iter().chain([&parent]) {
        fs::create_dir_all(dir).unwrap();
    }
    (tmp, protected, parent)
}

/// 多次导出不可复用已有目录或改写父目录同名文件，全部字节必须与内存原文一致。
#[test]
fn separate_directories_preserve_binary_and_empty_files() {
    let (_tmp, protected, parent) = sample();
    fs::write(parent.join("index"), b"old").unwrap();
    let large = vec![0xad; 32769];
    let mut entries = ENTRIES.to_vec();
    entries.push(("file-0008", &large));
    let first = export(&parent, &protected, &entries).unwrap();
    let second = export(&parent, &protected, &entries).unwrap();
    assert_ne!(first, second);
    for dir in [first, second] {
        assert_eq!(dir.parent(), Some(parent.as_path()));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), entries.len());
        for &(name, bytes) in &entries {
            assert_eq!(fs::read(dir.join(name)).unwrap(), bytes);
        }
    }
    assert_eq!(fs::read(parent.join("index")).unwrap(), b"old");
}

/// 非法名称和重复项一律在建目录之前拒绝，包含 Windows 数据流、路径分隔符及非 ASCII 数字。
#[test]
fn unsafe_or_duplicate_names_never_reach_disk() {
    let (_tmp, protected, parent) = sample();
    for name in [
        "",
        ".",
        "..",
        "../outside",
        r"..\outside",
        "index:ads",
        "file-0000/",
        "INDEX",
        "index",
        MANIFEST,
        "file-0000",
        "file-000",
        "file-12345",
        "file-1a23",
        "file-１２３４",
        "file-0001\0",
        "file-0001.",
        "file-0001 ",
    ] {
        let mut entries = ENTRIES.to_vec();
        entries.push((name, b"x"));
        assert_eq!(
            export(&parent, &protected, &entries).unwrap_err(),
            INVALID_NAMES
        );
    }
    for incomplete in [&ENTRIES[..0], &ENTRIES[..1], &ENTRIES[1..]] {
        assert!(export(&parent, &protected, incomplete).is_err());
    }
    assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
}

/// 必须能确认所有保护目录身份，保护范围包括各自的后代和不同拼写的路径。
#[test]
fn rejects_repository_ancestors_and_unverifiable_paths() {
    let (_tmp, protected, parent) = sample();
    for dir in &protected {
        let nested = dir.join("nested");
        fs::create_dir(&nested).unwrap();
        for selected in [dir, &nested] {
            let count = fs::read_dir(selected).unwrap().count();
            assert!(export(selected, &protected, ENTRIES).is_err());
            assert_eq!(fs::read_dir(selected).unwrap().count(), count);
        }
    }
    for bad in [
        &parent.join("../tree"),
        &parent.join("absent"),
        Path::new("."),
    ] {
        assert!(export(bad, &protected, ENTRIES).is_err());
        assert!(export(&parent, &[bad.to_owned()], ENTRIES).is_err());
    }
    assert!(export(&parent, &[], ENTRIES).is_err());
    let unrelated = parent.join("其他工作树");
    fs::create_dir(&unrelated).unwrap();
    fs::write(unrelated.join(".git"), "gitdir: external").unwrap();
    assert!(export(&unrelated, &protected, ENTRIES).is_err());
    assert_eq!(fs::read_dir(&unrelated).unwrap().count(), 1);
    #[cfg(windows)]
    {
        let upper = protected[0].with_file_name("TREE");
        let root = protected[0].canonicalize().unwrap();
        assert!(export(&upper, std::slice::from_ref(&root), ENTRIES).is_err());
        assert!(export(&parent, &[root], ENTRIES).is_ok());
    }
}

/// 模拟已有一项写入成功后，下一项被其他进程抢占。保留双方数据，提示确切的残留子目录。
#[test]
fn partial_failure_reports_directory_without_overwriting_or_deleting() {
    let (_tmp, protected, parent) = sample();
    let error = with_new_directory(&parent, &protected, |output, _directory| {
        save(&output.join("index"), b"copied")?;
        let occupied = output.join("file-0000");
        fs::write(&occupied, b"external").unwrap();
        save(&occupied, b"replacement")?;
        Ok(())
    })
    .unwrap_err();
    let mut children = fs::read_dir(&parent).unwrap();
    let dir = children.next().unwrap().unwrap().path();
    assert!(children.next().is_none());
    assert!(error.contains("部分副本"));
    assert!(error.contains(dir.file_name().unwrap().to_str().unwrap()));
    assert_eq!(fs::read(dir.join("index")).unwrap(), b"copied");
    assert_eq!(fs::read(dir.join("file-0000")).unwrap(), b"external");
    assert!(!dir.join(MANIFEST).exists());
    let guard = Parent::open(&parent).unwrap();
    assert!(create_directory(&guard.directory, &dir).is_err());
    assert_eq!(fs::read(dir.join("file-0000")).unwrap(), b"external");
}

/// 父目录本身及祖先均不可是链接。Windows 使用无需开发者模式的本地联接。
#[test]
fn rejects_linked_directories_even_outside_repository() {
    let (tmp, protected, parent) = sample();
    let alias = tmp.path().join("alias");
    fs::create_dir(parent.join("sub")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&parent, &alias).unwrap();
    #[cfg(windows)]
    {
        use std::{os::windows::process::CommandExt, process::Command};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        assert!(Command::new("cmd.exe")
            .current_dir(tmp.path())
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/d", "/c", "mklink", "/J", "alias", "tree-导出"])
            .output()
            .unwrap()
            .status
            .success());
    }
    for dir in [&alias, &alias.join("sub")] {
        assert!(export(dir, &protected, ENTRIES).is_err());
    }
    assert_eq!(fs::read_dir(parent.join("sub")).unwrap().count(), 0);
    assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
}

/// 模拟落盘后外部改写、追加、硬链接和同名替换，验证核对失败不改动任何已有字节。
#[test]
fn detects_tampering_and_preserves_occupied_entries() {
    let (_tmp, _, parent) = sample();
    let file = parent.join("index");
    let id = identity(&save(&file, b"abc").unwrap(), false).unwrap();
    assert!(save(&file, b"other").is_err());
    verify(&file, b"abc", id).unwrap();
    for bytes in [b"abd".as_slice(), b"abcx", b"ab"] {
        fs::write(&file, bytes).unwrap();
        assert!(verify(&file, b"abc", id).is_err());
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
    fs::write(&file, b"abc").unwrap();
    let link = parent.join("file-0000");
    fs::hard_link(&file, &link).unwrap();
    assert!(verify(&file, b"abc", id).is_err());
    assert!(save(&link, b"other").is_err());
    fs::rename(&file, parent.join("original")).unwrap();
    fs::write(&file, b"abc").unwrap();
    assert!(verify(&file, b"abc", id).is_err());
    assert_eq!(fs::read(link).unwrap(), b"abc");
    assert!(exact_entries(&parent, ENTRIES.iter().map(|(name, _)| *name)).is_err());
}
