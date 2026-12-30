//! 单个冲突文件的原位写回。调用方负责固定 Git 快照和持久备份，本层只认本机文件句柄和原始字节。
//! 原位写入不具备断电原子性。未能证明现场仍是本次写入的结果时，禁止再写或按路径恢复。

use std::path::Path;

#[cfg(windows)]
use super::{clone_source, clone_stage, merge_backup, PREVIEW_LIMIT};
#[cfg(windows)]
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::PathBuf,
};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    GetFileType, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_TYPE_DISK,
};

/// 不向页面泄露工作树绝对路径、原文和底层系统错误。
#[cfg(windows)]
const UNSAFE: &str = "无法安全打开冲突文件，请检查本机路径、文件占用、链接和写入权限。";
/// 写前或读回不再匹配，不能把外部编辑当成本次写入的一部分。
#[cfg(windows)]
const CHANGED: &str = "冲突文件的名称、身份或内容已变化，请刷新后重新核对。";
/// 回退证据不足或回退未成功同步时，交给调用方保留持久备份。
#[cfg(windows)]
const RECOVERY: &str = "写回失败，无法确认原文已恢复。请保留现场并核对备份。";
/// 其他平台尚无与 Windows 共享模式等价的保护，不降级为普通路径写入。
#[cfg(not(windows))]
const UNSUPPORTED: &str = "冲突文件写回仅支持 Windows 本机文件。";

/// 持有同一个读写句柄直到调用方完成核对。释放对象只关闭句柄，不执行恢复或删除。
pub(super) struct LockedFile {
    /// 与合并备份共用的卷序列号和文件编号，供调用方绑定本次备份。
    id: (u64, u64),
    /// 唯一允许写入的句柄，打开时不创建、不截断，仅共享读取。
    #[cfg(windows)]
    file: File,
    /// 原始绝对路径，仅用于复查目录项是否仍指向同一文件。
    #[cfg(windows)]
    path: PathBuf,
    /// 从盘根到直接父目录的保护句柄，禁止期间删除或改名任意一级目录。
    #[cfg(windows)]
    parent: clone_stage::Parent,
}

impl LockedFile {
    /// 返回首次核对的文件身份，调用方无需再按路径取得可写句柄。
    pub(super) fn id(&self) -> (u64, u64) {
        self.id
    }

    /// 不支持的平台在访问路径之前拒绝打开。
    #[cfg(not(windows))]
    pub(super) fn open(_root: &Path, _relative: &str, _expected: &[u8]) -> Result<Self, String> {
        Err(UNSUPPORTED.into())
    }

    /// 即使调用方保留了接口，也不允许在其他平台直接覆盖文件。
    #[cfg(not(windows))]
    pub(super) fn replace(&mut self, _expected: &[u8], _result: &[u8]) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
}

#[cfg(windows)]
impl LockedFile {
    /// 固定整条父目录链后才打开已存在的文件。工作树根也不能落在 Git 管理目录中。
    pub(super) fn open(root: &Path, relative: &str, expected: &[u8]) -> Result<Self, String> {
        if expected.len() > PREVIEW_LIMIT {
            return Err(CHANGED.into());
        }
        merge_backup::validate_paths(vec![relative]).map_err(|_| UNSAFE)?;
        // 保留盘符交给 Parent 检查，其余各段和 Git 相对路径共用设备名、数据流与管理目录限制。
        for name in root.to_str().ok_or(UNSAFE)?.split(['/', '\\']).skip(1) {
            if !name.is_empty() {
                clone_source::validate_folder(name).map_err(|_| UNSAFE)?;
            }
        }
        let path = root.join(relative);
        let parent = clone_stage::Parent::open(path.parent().ok_or(UNSAFE)?).map_err(|_| UNSAFE)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .map_err(|_| UNSAFE)?;
        // 安全性：句柄由 file 持有，类型未知时也拒绝，避免对设备、管道发起读写。
        if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
            return Err(UNSAFE.into());
        }
        let id = merge_backup::identity(&file, false).map_err(|_| UNSAFE)?;
        let mut locked = Self {
            id,
            file,
            path,
            parent,
        };
        locked.verify(expected)?;
        Ok(locked)
    }

    /// 复查受保护目录、路径与实际句柄。完整文件标识用于避免 ReFS 的短编号碰撞。
    fn verify(&mut self, expected: &[u8]) -> Result<(), String> {
        for dir in self
            .parent
            ._ancestors
            .iter()
            .chain([&self.parent.directory])
        {
            merge_backup::identity(dir, true).map_err(|_| CHANGED)?;
        }
        let meta = self.file.metadata().map_err(|_| CHANGED)?;
        if expected.len() > PREVIEW_LIMIT
            || meta.len() != expected.len() as u64
            || meta.permissions().readonly()
            || merge_backup::identity(&self.file, false).map_err(|_| CHANGED)? != self.id
        {
            return Err(CHANGED.into());
        }
        // 重新打开只读观察句柄，不用它写入。拒绝大小写别名、8.3 短名及父目录别名。
        let (entry, id) =
            merge_backup::open_checked(&self.path, false, false).map_err(|_| CHANGED)?;
        let actual = self.path.canonicalize().map_err(|_| CHANGED)?;
        let name = actual
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .ok_or(CHANGED)?;
        if id != self.id
            || Path::new(name) != self.path
            || clone_stage::handle_identity(&entry).map_err(|_| CHANGED)?
                != clone_stage::handle_identity(&self.file).map_err(|_| CHANGED)?
        {
            return Err(CHANGED.into());
        }
        // 仅从原句柄读取。多读一个字节，防止把新增后缀误当作完整匹配。
        let mut bytes = Vec::with_capacity(expected.len());
        self.file.rewind().map_err(|_| CHANGED)?;
        (&self.file)
            .take(expected.len() as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| CHANGED)?;
        if bytes != expected {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    /// 先覆盖前缀，最后才缩短尾部。每次只记录系统确认写入的字节，失败时不猜测实际进度。
    fn overwrite(&mut self, result: &[u8], image: &mut Vec<u8>) -> io::Result<()> {
        self.file.rewind()?;
        let mut offset = 0;
        while offset < result.len() {
            let count = self.file.write(&result[offset..])?;
            if count == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            let end = offset + count;
            if end > image.len() {
                image.resize(end, 0);
            }
            image[offset..end].copy_from_slice(&result[offset..end]);
            offset = end;
        }
        if result.len() < image.len() {
            self.file.set_len(result.len() as u64)?;
            image.truncate(result.len());
        }
        self.file.sync_all()
    }

    /// 写入前重新逐字节核对原文。空结果也要截短、同步并确认读回为空。
    pub(super) fn replace(&mut self, expected: &[u8], result: &[u8]) -> Result<(), String> {
        if result.len() > PREVIEW_LIMIT {
            return Err("试选结果超过 256 KiB，不能写回。".into());
        }
        self.verify(expected)?;
        let mut image = expected.to_vec();
        if self.overwrite(result, &mut image).is_ok() && self.verify(result).is_ok() {
            return Ok(());
        }
        self.recover(expected, image)
    }

    /// 仅对同一文件上能精确解释的现场尝试一次恢复。即使恢复成功也要向上层报告写回失败。
    fn recover(&mut self, expected: &[u8], mut image: Vec<u8>) -> Result<(), String> {
        self.verify(&image).map_err(|_| RECOVERY)?;
        if image != expected {
            self.overwrite(expected, &mut image).map_err(|_| RECOVERY)?;
            self.verify(expected).map_err(|_| RECOVERY)?;
        }
        Err("写回失败，已核对冲突文件仍为原文。".into())
    }
}

/// 非 Windows 构建即使收到空文件和空结果也应直接拒绝，不访问磁盘。
#[cfg(all(test, not(windows)))]
#[test]
fn unsupported_platform_rejects_open_and_replace() {
    let mut locked = LockedFile { id: (0, 0) };
    assert_eq!(
        LockedFile::open(Path::new("."), "file", b"")
            .err()
            .as_deref(),
        Some(UNSUPPORTED)
    );
    assert_eq!(locked.replace(b"", b"").unwrap_err(), UNSUPPORTED);
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::{fs, os::windows::process::CommandExt, process::Command};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    /// 临时目录可能含用户目录的 8.3 短名。按 Git 返回的普通绝对长路径构造工作树根。
    fn sample() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let long = dir.path().canonicalize().unwrap();
        let root = PathBuf::from(long.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
        (dir, root)
    }

    /// 原位缩短、清空及扩展均保留同一文件身份，精确保留换行和无末尾换行的原始字节。
    #[test]
    fn replaces_in_place_including_empty_and_limit() {
        let (_dir, root) = sample();
        fs::create_dir(root.join("目录")).unwrap();
        let path = root.join("目录/示例.txt");
        let limit = vec![b'x'; PREVIEW_LIMIT];
        fs::write(&path, &limit).unwrap();
        let before = merge_backup::identity(&File::open(&path).unwrap(), false).unwrap();
        let git_root = root.to_str().unwrap().replace('\\', "/");
        let mut locked = LockedFile::open(Path::new(&git_root), "目录/示例.txt", &limit).unwrap();
        assert_eq!(locked.id(), before);
        let text = "选择\r\n结果".as_bytes();
        locked.replace(&limit, text).unwrap();
        assert_eq!(fs::read(&path).unwrap(), text);
        locked.replace(text, b"").unwrap();
        assert!(fs::read(&path).unwrap().is_empty());
        locked.replace(b"", &limit).unwrap();
        assert_eq!(fs::read(&path).unwrap(), limit);
        assert_eq!(
            merge_backup::identity(&File::open(path).unwrap(), false).unwrap(),
            before
        );
    }

    /// 打开不创建、不截断，拒绝过大文件、过大结果及打开后才出现的原文或身份不符。
    #[test]
    fn refuses_stale_or_oversized_bytes_without_writing() {
        let (_dir, root) = sample();
        let path = root.join("file");
        let large = vec![b'x'; PREVIEW_LIMIT + 1];
        assert!(LockedFile::open(&root, "file", b"").is_err());
        assert!(!path.exists());
        fs::write(&path, &large).unwrap();
        assert!(LockedFile::open(&root, "file", &large).is_err());
        assert!(LockedFile::open(&root, "file", &large[..PREVIEW_LIMIT]).is_err());
        assert_eq!(fs::read(&path).unwrap(), large);
        fs::write(&path, b"old").unwrap();
        assert!(LockedFile::open(&root, "file", b"bad").is_err());
        let mut locked = LockedFile::open(&root, "file", b"old").unwrap();
        assert!(locked.replace(b"bad", b"new").is_err());
        assert!(locked.replace(b"old", &large).is_err());
        // 以同内容的另一个文件模拟目录项失配，不依赖系统允许改名被锁定的文件。
        locked.path = root.join("other");
        fs::write(&locked.path, b"old").unwrap();
        assert!(locked.replace(b"old", b"new").is_err());
        assert_eq!(fs::read(&locked.path).unwrap(), b"old");
        assert_eq!(fs::read(path).unwrap(), b"old");
    }

    /// 校验已有写者会阻止打开，持锁期间只允许读取，祖先、父目录和文件都不能被改名。
    #[test]
    fn pins_ancestors_and_excludes_writers_until_drop() {
        let (_dir, root) = sample();
        let parent = root.join("one/two");
        fs::create_dir_all(&parent).unwrap();
        let path = parent.join("file");
        fs::write(&path, b"old").unwrap();
        let writer = OpenOptions::new().write(true).open(&path).unwrap();
        assert!(LockedFile::open(&root, "one/two/file", b"old").is_err());
        drop(writer);
        let locked = LockedFile::open(&root, "one/two/file", b"old").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert!(OpenOptions::new().write(true).open(&path).is_err());
        for name in ["one/two/file", "one/two", "one"] {
            assert!(fs::rename(root.join(name), root.join("moved")).is_err());
        }
        drop(locked);
        fs::rename(root.join("one"), root.join("moved")).unwrap();
    }

    /// 使用真实存在的大小写别名和管理目录样本，覆盖设备名、数据流、目录穿越及保留短名。
    #[test]
    fn rejects_aliases_devices_streams_and_git_directories() {
        let (_dir, root) = sample();
        fs::create_dir(root.join("Dir")).unwrap();
        fs::write(root.join("Dir/File"), b"old").unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), b"old").unwrap();
        for name in [
            "dir/File",
            "Dir/file",
            "Dir/File.",
            "Dir/File ",
            "Dir/File::$DATA",
            "Dir/File:alt",
            "Dir/../Dir/File",
            "Dir//File",
            r"Dir\File",
            "Dir",
            "NUL",
            "COM¹.log",
            "CONOUT$",
            ".git/config",
            ".GiT/config",
            "git~1/config",
            "Dir/.git/config",
        ] {
            assert!(LockedFile::open(&root, name, b"old").is_err(), "{name}");
        }
        assert!(LockedFile::open(&root.join(".git"), "config", b"old").is_err());
        assert_eq!(fs::read(root.join(".git/config")).unwrap(), b"old");
        assert_eq!(fs::read(root.join("Dir/File")).unwrap(), b"old");
    }

    /// 验证磁盘真实分配的短名。禁用 8.3 的卷会返回原名称，此时没有可供测试的短名。
    #[test]
    fn rejects_existing_short_name() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;

        let (_dir, root) = sample();
        let path = root.join("Long Conflict Filename.txt");
        fs::write(&path, b"old").unwrap();
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut short = vec![0; wide.len() + 256];
        // 安全性：输入以 NUL 结束，输出容量按 UTF-16 单元计算，成功后才使用返回长度。
        let len =
            unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) }
                as usize;
        assert!(len > 0 && len < short.len());
        let alias = String::from_utf16(&short[..len]).unwrap();
        let name = Path::new(&alias).file_name().unwrap().to_str().unwrap();
        if name == "Long Conflict Filename.txt" {
            eprintln!("样本卷未提供 8.3 短名，跳过短名别名断言。");
            return;
        }
        assert_eq!(fs::read(root.join(name)).unwrap(), b"old");
        assert!(LockedFile::open(&root, name, b"old").is_err());
    }

    /// 符号链接目标位于同一临时目录。仅当系统明确缺少创建特权时跳过此项。
    #[test]
    fn rejects_leaf_symlink() {
        use std::os::windows::fs::symlink_file;
        use windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD;

        let (_dir, root) = sample();
        let path = root.join("real");
        fs::write(&path, b"old").unwrap();
        if let Err(error) = symlink_file(&path, root.join("link")) {
            assert_eq!(error.raw_os_error(), Some(ERROR_PRIVILEGE_NOT_HELD as i32));
            eprintln!("缺少符号链接创建特权，跳过末级链接断言。");
            return;
        }
        assert!(LockedFile::open(&root, "link", b"old").is_err());
        assert_eq!(fs::read(path).unwrap(), b"old");
    }

    /// 只读及多硬链接文件即使内容匹配也不允许改写，联接只在样本目录内创建。
    #[test]
    fn rejects_readonly_hardlinks_and_junctions() {
        let (_dir, root) = sample();
        fs::create_dir(root.join("real")).unwrap();
        let path = root.join("real/file");
        fs::write(&path, b"old").unwrap();
        let original = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        assert!(LockedFile::open(&root, "real/file", b"old").is_err());
        fs::set_permissions(&path, original).unwrap();
        fs::hard_link(&path, root.join("alias")).unwrap();
        assert!(LockedFile::open(&root, "real/file", b"old").is_err());
        fs::remove_file(root.join("alias")).unwrap();
        let output = Command::new("cmd.exe")
            .current_dir(&root)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/d", "/c", "mklink", "/J", "link", "real"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(LockedFile::open(&root, "link/file", b"old").is_err());
        assert_eq!(fs::read(path).unwrap(), b"old");
    }

    /// 由另一个读取句柄持共享字节锁，使原文核对成功但系统拒绝实际写入。
    #[test]
    fn write_error_leaves_original_intact() {
        let (_dir, root) = sample();
        let path = root.join("file");
        fs::write(&path, b"original").unwrap();
        let mut locked = LockedFile::open(&root, "file", b"original").unwrap();
        let reader = File::open(&path).unwrap();
        reader.lock_shared().unwrap();
        let error = locked.replace(b"original", b"edited").unwrap_err();
        assert!(error.contains("仍为原文"));
        assert_eq!(fs::read(path).unwrap(), b"original");
    }

    /// 模拟已写前缀而尾部还未截短。能证明来源时恢复原文，否则保留不明字节，绝不二次覆盖。
    #[test]
    fn recovers_only_the_exact_confirmed_image() {
        let (_dir, root) = sample();
        let path = root.join("file");
        fs::write(&path, b"original").unwrap();
        let mut locked = LockedFile::open(&root, "file", b"original").unwrap();
        locked.file.rewind().unwrap();
        locked.file.write_all(b"new").unwrap();
        let image = b"newginal".to_vec();
        let error = locked.recover(b"original", image.clone()).unwrap_err();
        assert!(error.contains("仍为原文"));
        assert_eq!(fs::read(&path).unwrap(), b"original");
        locked.file.rewind().unwrap();
        locked.file.write_all(b"???").unwrap();
        assert_eq!(locked.recover(b"original", image).unwrap_err(), RECOVERY);
        assert_eq!(fs::read(path).unwrap(), b"???ginal");
    }
}
