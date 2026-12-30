//! 普通合并的原始字节备份。目录一经创建就是恢复标记，最后才写完整清单。
//! 进程内保留原文和创建时的文件身份，绝不把磁盘清单当成清理授权。没有 Drop 清理或自动回滚。

use super::{advance_guard, clone_source, clone_stage, is_link, validate_oid, validate_path};
use serde_json::json;
use std::{
    cell::Cell,
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

/// 与现场识别共用的固定目录名，只能拼接在当前工作树的独立 Git 管理目录下。
pub(super) const RECOVERY_DIR: &str = "codenest-merge-recovery";
/// 包含原索引、文件内容及 JSON 清单，既限制落盘总量，也限制保留在内存的原文。
const LIMIT: usize = 128 * 1024 * 1024;
/// 防止海量空文件或缺失项绕开字节预算，限制清理时需同时核对的文件句柄数量。
const MAX_PATHS: usize = 4096;
/// 不把工作树路径、敏感文件名、系统错误或原始内容带入错误提示。
const UNSAFE: &str = "无法安全读取合并原件，请检查索引、文件名、链接及目录权限。";
/// 超出预算时仍未创建任何目录，不需要清理空的恢复标记。
const TOO_LARGE: &str = "合并备份超过 128 MiB 或 4096 个路径，请缩小合并范围。";
/// 目录已创建或已有可疑入口。后续失败只能保留现场，不能按目录名重新接管。
const RECOVERY: &str =
    "无法确认合并备份或原件，请保全改动并检查当前工作树 Git 目录中的 codenest-merge-recovery。";

/// 卷号和文件编号。即使同名副本内容完全相同，也不删除别人重新放入的文件。
type FileId = (u64, u64);

/// 用打开的句柄检查真实文件类型，拒绝硬链接、符号链接、目录联接及其他重解析点。
pub(super) fn identity(file: &File, directory: bool) -> Result<FileId, String> {
    let meta = file.metadata().map_err(|_| UNSAFE)?;
    if is_link(&meta)
        || !(if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        })
    {
        return Err(UNSAFE.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // 安全性：句柄由 file 持有，输出结构完整可写，系统成功返回后才读取字段。
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || (!directory && info.nNumberOfLinks != 1)
        {
            return Err(UNSAFE.into());
        }
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        Ok((u64::from(info.dwVolumeSerialNumber), index))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !directory && meta.nlink() != 1 {
            return Err(UNSAFE.into());
        }
        Ok((meta.dev(), meta.ino()))
    }
}

/// 先排除特殊文件，再核对实际打开的对象。清理时 Windows 持有删除权限并拒绝并发写入和换名。
pub(super) fn open_checked(
    path: &Path,
    directory: bool,
    cleanup: bool,
) -> Result<(File, FileId), String> {
    let entry = fs::symlink_metadata(path).map_err(|_| UNSAFE)?;
    if is_link(&entry)
        || !(if directory {
            entry.is_dir()
        } else {
            entry.is_file()
        })
    {
        return Err(UNSAFE.into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        if cleanup {
            options
                .access_mode(FILE_GENERIC_READ | DELETE)
                .share_mode(FILE_SHARE_READ);
        } else if directory {
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
    }
    let file = options.open(path).map_err(|_| UNSAFE)?;
    let id = identity(&file, directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if id != (entry.dev(), entry.ino()) || (cleanup && entry.permissions().readonly()) {
            return Err(UNSAFE.into());
        }
    }
    Ok((file, id))
}

/// 核对原件的每一级父目录和实际名称。只有明确不存在才记为缺失，空文件仍会生成独立副本。
fn original(root: &Path, relative: &str, remaining: usize) -> Result<Option<Vec<u8>>, String> {
    let mut path = root.to_owned();
    let mut parents = Vec::new();
    let mut parts = relative.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Ok(meta) if !is_link(&meta) => {}
            _ => return Err(UNSAFE.into()),
        }
        // 拒绝磁盘已有文件的大小写别名、短文件名等，避免把别的文件记作合并目标。
        if path.canonicalize().map_err(|_| UNSAFE)?.file_name() != path.file_name() {
            return Err(UNSAFE.into());
        }
        if parts.peek().is_some() {
            parents.push(open_checked(&path, true, false)?.0);
        }
    }
    let (file, _) = open_checked(&path, false, false)?;
    let size = file.metadata().map_err(|_| UNSAFE)?.len();
    if size > remaining as u64 {
        return Err(TOO_LARGE.into());
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNSAFE)?;
    if bytes.len() as u64 != size {
        return Err(UNSAFE.into());
    }
    Ok(Some(bytes))
}

/// 每个落盘文件只使用内部生成的单级名称，原路径仅存于清单和内存，不参与清理路径拼接。
struct CopyFile {
    /// 固定的 index、manifest.json 或按输入顺序编号的普通文件。
    name: String,
    /// 创建前读取的精确原文，供复核与清理独立比较。
    bytes: Vec<u8>,
    /// 仅在独占创建成功后填入，未填入的项不能用于清理。
    id: Option<FileId>,
}

impl CopyFile {
    /// 从内存原文准备一个待写入的副本。
    fn new(name: String, bytes: Vec<u8>) -> Self {
        Self {
            name,
            bytes,
            id: None,
        }
    }

    /// 不打开旧文件，不截断任何内容。逐项同步后才写清单，失败时保留部分结果。
    fn save(&mut self, dir: &Path) -> Result<(), String> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(dir.join(&self.name)).map_err(|_| RECOVERY)?;
        self.id = Some(identity(&file, false).map_err(|_| RECOVERY)?);
        file.write_all(&self.bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| RECOVERY.into())
    }

    /// 通过同一个句柄核对文件身份、长度及全部内容。清理调用方保留该句柄直到删除。
    fn checked(&self, dir: &Path, cleanup: bool) -> Result<File, String> {
        let (mut file, id) =
            open_checked(&dir.join(&self.name), false, cleanup).map_err(|_| RECOVERY)?;
        let meta = file.metadata().map_err(|_| RECOVERY)?;
        if self.id != Some(id)
            || meta.len() != self.bytes.len() as u64
            || (cleanup && meta.permissions().readonly())
        {
            return Err(RECOVERY.into());
        }
        let mut buffer = [0; 16 * 1024];
        for chunk in self.bytes.chunks(buffer.len()) {
            let part = &mut buffer[..chunk.len()];
            file.read_exact(part).map_err(|_| RECOVERY)?;
            if part != chunk {
                return Err(RECOVERY.into());
            }
        }
        if file.read(&mut buffer[..1]).map_err(|_| RECOVERY)? != 0 {
            return Err(RECOVERY.into());
        }
        Ok(file)
    }
}

/// 仅创建本次备份的调用者持有清理凭据。丢弃对象只释放内存，不会触碰磁盘。
pub(crate) struct Backup {
    /// 已核实的工作树根目录及其创建时身份。
    root: PathBuf,
    root_id: clone_stage::DirectoryId,
    /// 当前工作树专属管理目录及恢复目录的身份，不使用共享对象目录。
    git_dir: PathBuf,
    git_id: clone_stage::DirectoryId,
    recovery_id: FileId,
    /// 原始索引，独立于工作树副本，以便在检出后单独复核。
    index: CopyFile,
    /// 原始 Git 相对路径与内容，None 表示原先缺失。
    files: Vec<(String, Option<CopyFile>)>,
    /// 最后落盘的清单，清理时也最后删除。
    manifest: CopyFile,
    /// 任一复核失败即失去清理授权，即使后来有人把原件改回也保留现场。
    failed: Cell<bool>,
}

impl Backup {
    /// 在调用方已解析的工作树和专属 Git 目录中保存固定提交及原件。先完成有界读取，
    /// 再独占创建恢复目录，避免路径或预算不合规时给工作树留下无用标记。
    pub(crate) fn create(
        root: &Path,
        git_dir: &Path,
        head: &str,
        target: &str,
        commit: &str,
        paths: &[String],
    ) -> Result<Self, String> {
        for oid in [head, target, commit] {
            validate_oid(oid)?;
            if oid.len() != head.len() {
                return Err(UNSAFE.into());
            }
        }
        validate_paths(paths.iter().map(String::as_str).collect())?;
        let root_id = clone_stage::identity(root).map_err(|_| UNSAFE)?;
        let git_id = clone_stage::identity(git_dir).map_err(|_| UNSAFE)?;
        let _admin = open_checked(git_dir, true, false)?;
        let dir = git_dir.join(RECOVERY_DIR);
        if !matches!(fs::symlink_metadata(&dir), Err(err) if err.kind() == io::ErrorKind::NotFound)
        {
            return Err(RECOVERY.into());
        }

        let index = CopyFile::new(
            "index".into(),
            original(git_dir, "index", LIMIT)?.ok_or(UNSAFE)?,
        );
        let mut remaining = LIMIT - index.bytes.len();
        let mut files = Vec::with_capacity(paths.len());
        let mut records = Vec::with_capacity(paths.len());
        for (number, path) in paths.iter().enumerate() {
            let copy = original(root, path, remaining)?.map(|bytes| {
                remaining -= bytes.len();
                CopyFile::new(format!("file-{number:04}"), bytes)
            });
            records.push(json!({
                "path": path,
                "missing": copy.is_none(),
                "backup": copy.as_ref().map(|item| &item.name),
                "size": copy.as_ref().map(|item| item.bytes.len()),
            }));
            files.push((path.clone(), copy));
        }
        let bytes = serde_json::to_vec(&json!({
            "version": 1, "head": head, "target": target, "commit": commit,
            "index": {"backup": index.name, "size": index.bytes.len()},
            "files": records,
        }))
        .map_err(|_| UNSAFE)?;
        if bytes.len() > remaining {
            return Err(TOO_LARGE.into());
        }

        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir).map_err(|_| RECOVERY)?;
        let (_guard, recovery_id) = open_checked(&dir, true, false).map_err(|_| RECOVERY)?;
        let mut backup = Self {
            root: root.to_owned(),
            root_id,
            git_dir: git_dir.to_owned(),
            git_id,
            recovery_id,
            index,
            files,
            manifest: CopyFile::new("manifest.json".into(), bytes),
            failed: Cell::new(false),
        };
        backup.index.save(&dir)?;
        for (_, copy) in &mut backup.files {
            if let Some(item) = copy {
                item.save(&dir)?;
            }
        }
        backup.manifest.save(&dir)?;
        Ok(backup)
    }

    /// 重新绑定原管理目录与恢复目录。Windows 保留目录句柄，防止检查后被改名或替换。
    fn directory(&self, cleanup: bool) -> Result<File, String> {
        if self.failed.get()
            || clone_stage::identity(&self.git_dir).map_err(|_| RECOVERY)? != self.git_id
        {
            return Err(RECOVERY.into());
        }
        let (guard, id) =
            open_checked(&self.git_dir.join(RECOVERY_DIR), true, cleanup).map_err(|_| RECOVERY)?;
        if id != self.recovery_id {
            return Err(RECOVERY.into());
        }
        Ok(guard)
    }

    /// 以进程内原件为准枚举所有可清理文件，磁盘清单即使被改写也不能增加删除目标。
    fn copies(&self) -> impl Iterator<Item = &CopyFile> {
        std::iter::once(&self.index)
            .chain(self.files.iter().filter_map(|(_, item)| item.as_ref()))
            .chain(std::iter::once(&self.manifest))
    }

    /// 精确匹配目录项，拒绝额外文件、子目录、非 UTF-8 名称和大小写替换。
    fn check_names(&self, dir: &Path) -> Result<(), String> {
        exact_entries(dir, self.copies().map(|copy| copy.name.as_str()))
    }

    /// 检出前复核全部副本和工作树原件，包括原缺失路径是否被外部新建。最后复核原索引。
    pub(crate) fn verify(&self) -> Result<(), String> {
        self.check_all().inspect_err(|_| self.failed.set(true))
    }

    /// 任何不一致都让调用方停止检出，原件和磁盘备份同时被改成相同内容也不能通过。
    fn check_all(&self) -> Result<(), String> {
        let _guard = self.directory(false)?;
        let dir = self.git_dir.join(RECOVERY_DIR);
        self.check_names(&dir)?;
        self.manifest.checked(&dir, false)?;
        if clone_stage::identity(&self.root).map_err(|_| RECOVERY)? != self.root_id {
            return Err(RECOVERY.into());
        }
        for (path, copy) in &self.files {
            if let Some(item) = copy {
                item.checked(&dir, false)?;
            }
            let expected = copy.as_ref().map(|item| item.bytes.as_slice());
            let actual = original(&self.root, path, expected.map_or(0, <[u8]>::len))
                .map_err(|_| RECOVERY)?;
            if actual.as_deref() != expected {
                return Err(RECOVERY.into());
            }
        }
        self.verify_index()
    }

    /// 工作树已检出、安装新索引之前，仅检查原索引的备份和真实 index，不读取其他副本或工作树。
    pub(crate) fn verify_index(&self) -> Result<(), String> {
        let result = self.directory(false).and_then(|_guard| {
            self.index
                .checked(&self.git_dir.join(RECOVERY_DIR), false)?;
            let current =
                original(&self.git_dir, "index", self.index.bytes.len()).map_err(|_| RECOVERY)?;
            if current.as_ref() != Some(&self.index.bytes) {
                return Err(RECOVERY.into());
            }
            Ok(())
        });
        result.inspect_err(|_| self.failed.set(true))
    }

    /// 仅由调用方确认合并成功后显式调用。先核对全部副本再开始删除，不要求检出后的原件保持不变。
    /// 不递归、不根据外部清单删除。清理期间若遇系统错误，保留剩余副本和恢复标记。
    pub(crate) fn finish(self) -> Result<(), String> {
        let guard = self.directory(true)?;
        let dir = self.git_dir.join(RECOVERY_DIR);
        self.check_names(&dir)?;
        let handles = self
            .copies()
            .map(|item| item.checked(&dir, true))
            .collect::<Result<Vec<_>, _>>()?;
        self.check_names(&dir)?;
        for (item, file) in self.copies().zip(handles) {
            remove_checked(file, &dir.join(&item.name), false)?;
        }
        remove_checked(guard, &dir, true)
    }
}

/// Windows 仅通过已复核且不共享删除权限的句柄删除，系统会拒绝删除新出现内容的目录。
#[cfg(windows)]
fn remove_checked(file: File, _path: &Path, _directory: bool) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // 安全性：调用期间持有带 DELETE 权限的句柄，输入结构大小匹配 FileDispositionInfo。
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    };
    if ok == 0 {
        return Err(RECOVERY.into());
    }
    Ok(())
}

/// Unix 删除前再次确认目录项仍为同一设备和 inode，目录必须为空。
#[cfg(unix)]
fn remove_checked(file: File, path: &Path, directory: bool) -> Result<(), String> {
    let (_, id) = open_checked(path, directory, true).map_err(|_| RECOVERY)?;
    if identity(&file, directory).map_err(|_| RECOVERY)? != id {
        return Err(RECOVERY.into());
    }
    if directory {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    }
    .map_err(|_| RECOVERY.into())
}

/// 创建、核对和导出使用同一份规则。逐项匹配 UTF-8 文件名，拒绝遗漏或多余的目录项。
pub(super) fn exact_entries<'a>(
    dir: &Path,
    expected: impl Iterator<Item = &'a str>,
) -> Result<(), String> {
    let mut names: HashSet<_> = expected.collect();
    for entry in fs::read_dir(dir).map_err(|_| RECOVERY)? {
        let name = entry.map_err(|_| RECOVERY)?.file_name();
        if !names.remove(name.to_str().ok_or(RECOVERY)?) {
            return Err(RECOVERY.into());
        }
    }
    if !names.is_empty() {
        return Err(RECOVERY.into());
    }
    Ok(())
}

/// 创建和重新打开时使用同一组路径约束，清单不能授权读取任意文件。
pub(super) fn validate_paths(paths: Vec<&str>) -> Result<(), String> {
    if paths.len() > MAX_PATHS || paths.iter().any(|s| s.len() > 4096) {
        return Err(TOO_LARGE.into());
    }
    for path in &paths {
        validate_path(path)?;
        for part in path.split('/') {
            clone_source::validate_folder(part).map_err(|_| UNSAFE)?;
        }
    }
    advance_guard::protect_target_paths(paths).map_err(|_| UNSAFE.into())
}

#[path = "git_merge_recovery.rs"]
pub(crate) mod recovery;

#[cfg(test)]
#[path = "git_merge_backup_tests.rs"]
mod tests;
