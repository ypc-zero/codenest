//! 仓库公共配置的定位、只读版本和单文件事务。调用方负责应用级互斥和业务字段校验。

use super::{bounded, git_command, is_link, ERROR_LIMIT, METADATA_LIMIT};
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    hash::{Hash, Hasher},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// 配置文件、锁文件或其归属已经改变，不能再使用原先读取的内容。
const CHANGED: &str = "Git 仓库配置或锁文件已变化，请刷新后重试。";
/// 文件正在被其他客户端编辑。即使对方留下的是空文件或失效链接也不能接管。
pub(super) const LOCKED: &str = "Git 仓库配置已被 config.lock 锁定，请等其他操作结束后刷新。";

/// 同一仓库可以有多个工作树。令牌区分各自的管理目录，落盘则始终使用公共目录。
#[derive(Hash, PartialEq, Eq)]
pub(super) struct Location {
    /// Git 从项目目录向上找到的工作树根。
    pub(super) root: PathBuf,
    /// 当前工作树自己的 Git 管理目录。
    pub(super) git_dir: PathBuf,
    /// 存放仓库级 config 的公共目录，可能与当前工作树的管理目录不同。
    pub(super) common: PathBuf,
}

impl Location {
    /// 普通合并需要双向确认工作树与管理目录的归属，拒绝只指向其他仓库的 gitfile。
    pub(super) fn verify_checkout(&self, root: &Path, dir: &Path) -> Result<(), String> {
        if self.root != root
            || self.git_dir != dir
            || (if dir == root.join(".git") {
                self.common != dir
            } else {
                self.linked_checkout(dir)?
                    .canonicalize()
                    .map_err(|_| CHANGED)?
                    != root.canonicalize().map_err(|_| CHANGED)?
            })
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    /// 一次查询定位子目录、关联工作树和分离的管理目录，不依赖已有提交或暂存区。
    pub(super) fn discover(project: &Path) -> Result<Self, String> {
        let mut locate = git_command(project);
        locate.args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ]);
        let bytes = bounded(locate, 3 * ERROR_LIMIT, "仓库位置")?;
        let paths = std::str::from_utf8(&bytes).map_err(|_| "无法识别仓库路径编码。")?;
        let mut lines = paths.lines().map(PathBuf::from);
        let (Some(root), Some(git_dir), Some(common), None) =
            (lines.next(), lines.next(), lines.next(), lines.next())
        else {
            return Err("无法唯一确定 Git 工作树和管理目录。".into());
        };
        if !root.is_absolute() || !git_dir.is_absolute() || !common.is_absolute() {
            return Err("无法确定 Git 工作树和管理目录的绝对路径。".into());
        }
        Ok(Self {
            git_dir,
            common,
            root,
        })
    }

    /// 从关联工作树自己的管理目录读取反向指针。只打开已核对的普通文件，既不切换到
    /// 别的项目，也不从对方目录启动 Git。相对指针由 Git 按管理目录解析，保留中间的空格。
    pub(super) fn linked_checkout(&self, admin: &Path) -> Result<PathBuf, String> {
        if admin.parent() != Some(self.common.join("worktrees").as_path()) {
            return Err(CHANGED.into());
        }
        let (file, _) = open_file(&admin.join("gitdir"), false).map_err(|_| CHANGED)?;
        let mut pointer = String::new();
        file.take(ERROR_LIMIT as u64 + 1)
            .read_to_string(&mut pointer)
            .map_err(|_| CHANGED)?;
        if pointer.len() > ERROR_LIMIT || pointer.contains('\0') {
            return Err(CHANGED.into());
        }
        let path = Path::new(pointer.trim_end_matches(['\r', '\n']));
        if path.file_name().is_none_or(|name| name != ".git") {
            return Err(CHANGED.into());
        }
        // 不允许管理文件把本机配置预检指向 UNC 路径、设备或依赖当前盘符的路径。
        #[cfg(windows)]
        match path.components().next() {
            Some(std::path::Component::Prefix(prefix))
                if !matches!(prefix.kind(), std::path::Prefix::Disk(_)) || !path.is_absolute() =>
            {
                return Err(CHANGED.into());
            }
            Some(std::path::Component::RootDir) => return Err(CHANGED.into()),
            _ => {}
        }
        let root = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or(CHANGED)?;
        Ok(admin.join(root))
    }

    /// 目录身份和配置原文都参与版本比较。不能使用目录修改时间，创建锁和写引用也会改变它。
    pub(super) fn config(&self, version: &mut impl Hasher) -> Result<ConfigFile, String> {
        self.hash(version);
        for path in [&self.root, &self.git_dir, &self.common] {
            let directory = fs::symlink_metadata(path).map_err(|_| CHANGED)?;
            if !directory.is_dir() || is_link(&directory) {
                return Err(CHANGED.into());
            }
            directory.created().ok().hash(version);
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                (directory.dev(), directory.ino()).hash(version);
            }
        }
        let file = ConfigFile::read(&self.common.join("config"))?;
        file.stamp.hash(version);
        file.bytes.hash(version);
        if let Some(permissions) = &file.permissions {
            permissions.readonly().hash(version);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                permissions.mode().hash(version);
            }
        }
        Ok(file)
    }
}

/// 卷号与文件编号共同标识磁盘对象，避免只凭路径误删被替换的锁。
type FileId = (u64, u64);

/// 通过已经打开的句柄检查文件类型和硬链接数。Windows 的目录联接也按链接处理。
fn file_id(file: &File) -> io::Result<FileId> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(io::Error::other(CHANGED));
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // 安全性：句柄在查询结束前由 file 持有，输出缓冲区是完整的系统结构且仅在成功后读取。
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        if info.nNumberOfLinks != 1 {
            return Err(io::Error::other(CHANGED));
        }
        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        Ok((u64::from(info.dwVolumeSerialNumber), index))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(io::Error::other(CHANGED));
        }
        Ok((metadata.dev(), metadata.ino()))
    }
}

/// 拒绝非常规目录项及检查期间换入的链接。写入时只追加到已经核对归属的锁句柄。
fn open_file(path: &Path, append: bool) -> io::Result<(File, FileId)> {
    let entry = fs::symlink_metadata(path)?;
    if !entry.is_file() || is_link(&entry) {
        return Err(io::Error::other(CHANGED));
    }
    let mut options = OpenOptions::new();
    options.read(true).append(append);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let id = file_id(&file)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if id != (entry.dev(), entry.ino()) {
            return Err(io::Error::other(CHANGED));
        }
    }
    Ok((file, id))
}

/// 在读取上限内保留完整原文，不解码或重写无关配置、注释和包含指令。
fn contents(file: &File) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    file.take(METADATA_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取 Git 仓库配置。")?;
    if bytes.len() > METADATA_LIMIT {
        return Err("Git 仓库配置超过读取上限。".into());
    }
    Ok(bytes)
}

/// 只在本地保存一次编辑所需的原始配置和文件属性。仓库尚无配置时保留缺失状态。
#[derive(PartialEq, Eq)]
pub(super) struct ConfigFile {
    /// 与本次确认版本严格对应的配置原文。
    pub(super) bytes: Vec<u8>,
    /// 原文件权限，安装前恢复到草稿，避免放宽私有配置的访问范围。
    permissions: Option<fs::Permissions>,
    /// 文件身份、创建时间和修改时间，区分内容相同的文件替换。
    stamp: Option<(FileId, Option<SystemTime>, Option<SystemTime>)>,
}

impl ConfigFile {
    /// 仅允许普通文件或确实不存在的配置。权限错误、链接和目录一律中止。
    fn read(path: &Path) -> Result<Self, String> {
        match open_file(path, false) {
            Ok((file, id)) => {
                let metadata = file.metadata().map_err(|_| CHANGED)?;
                Ok(Self {
                    bytes: contents(&file)?,
                    permissions: Some(metadata.permissions()),
                    stamp: Some((id, metadata.created().ok(), metadata.modified().ok())),
                })
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self {
                bytes: Vec::new(),
                permissions: None,
                stamp: None,
            }),
            Err(_) => Err("仓库配置不可读、是链接或非常规文件，无法安全编辑。".into()),
        }
    }

    /// 预览时即可拒绝只读配置，真正创建锁时仍会复查。
    pub(super) fn writable(&self) -> Result<(), String> {
        if self
            .permissions
            .as_ref()
            .is_some_and(fs::Permissions::readonly)
        {
            return Err("Git 仓库配置为只读，请检查文件权限。".into());
        }
        Ok(())
    }
}

/// 排他创建 Git 也识别的 config.lock。只有校验通过的完整草稿才可原子替换 config。
pub(super) struct ConfigLock {
    /// 与配置同目录的锁文件，仅供调用方交给本地 Git 解析或处理。
    pub(super) path: PathBuf,
    /// 持有原始句柄，防止锁被移除后文件编号立即复用。仅在 Git 成功改写身份草稿后换入新句柄。
    owner: RefCell<File>,
    /// 安装成功后路径已释放，析构时不能再删除后来者取得的锁。
    installed: bool,
}

impl ConfigLock {
    /// 真实锁只能由排他创建获得，已有锁一律原样保留。Unix 上草稿初始仅属主可读写。
    pub(super) fn create(location: &Location, config: &ConfigFile) -> Result<Self, String> {
        config.writable()?;
        let path = location.common.join("config.lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                LOCKED
            } else {
                "无法锁定 Git 仓库配置。"
            }
        })?;
        let mut lock = Self {
            owner: RefCell::new(file),
            path,
            installed: false,
        };
        let file = lock.owner.get_mut();
        file_id(file).map_err(|_| CHANGED)?;
        file.write_all(&config.bytes)
            .map_err(|_| "无法复制 Git 仓库配置，原配置已保留。")?;
        Ok(lock)
    }

    /// Git 的 --unset-all 会通过二级锁整体替换草稿，只有该命令成功后才记录替换后的文件编号。
    pub(super) fn accept_git_edit(&self) -> Result<(), String> {
        self.owner
            .replace(open_file(&self.path, false).map_err(|_| CHANGED)?.0);
        Ok(())
    }

    /// 每次读写或清理前都比对当前目录项和已取得的锁，禁止沿链接操作其他文件。
    fn owned(&self, append: bool) -> Result<File, String> {
        let (file, id) = open_file(&self.path, append).map_err(|_| CHANGED)?;
        if id != file_id(&self.owner.borrow()).map_err(|_| CHANGED)? {
            return Err(CHANGED.into());
        }
        Ok(file)
    }

    /// Git 按路径操作草稿，调用前再确认路径所指文件仍归当前事务所有。
    pub(super) fn verify_owner(&self) -> Result<(), String> {
        self.owned(false).map(drop)
    }

    /// 读取 Git 完成定向删除后的草稿，供后续追加新的身份字段。
    pub(super) fn draft(&self) -> Result<Vec<u8>, String> {
        contents(&self.owned(false)?)
    }

    /// 只在缺少行尾时补换行，返回安装前要逐字核对的完整草稿。
    pub(super) fn append(&self, mut bytes: Vec<u8>, section: &str) -> Result<Vec<u8>, String> {
        let start = bytes.len();
        if start != 0 && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(section.as_bytes());
        if bytes.len() > METADATA_LIMIT {
            return Err("新配置超过读取上限。".into());
        }
        let mut file = self.owned(true)?;
        file.write_all(&bytes[start..])
            .and_then(|_| file.sync_all())
            .map_err(|_| "无法写入完整的 Git 配置，原配置已保留。")?;
        Ok(bytes)
    }

    /// 不先删除真实配置。复查原件和草稿后同目录原子改名，替换受阻时保留完整原件。
    pub(super) fn install(mut self, original: &ConfigFile, expected: &[u8]) -> Result<(), String> {
        let target = self.path.with_file_name("config");
        if &ConfigFile::read(&target)? != original {
            return Err(CHANGED.into());
        }
        let file = self.owned(true)?;
        if contents(&file)? != expected {
            return Err(CHANGED.into());
        }
        if let Some(permissions) = &original.permissions {
            file.set_permissions(permissions.clone())
                .map_err(|_| "无法保留 Git 仓库配置权限。")?;
        }
        self.verify_owner()?;
        fs::rename(&self.path, target)
            .map_err(|_| "Git 仓库配置替换失败，原配置已保留。请检查文件占用和权限。")?;
        self.installed = true;
        Ok(())
    }
}

impl Drop for ConfigLock {
    /// 中止时只释放当前事务仍拥有的锁，包括 Git 编辑或安装失败的路径。
    fn drop(&mut self) {
        if !self.installed && self.verify_owner().is_ok() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// 调用方先拒绝控制字符。Git 双引号值及节名内的反斜线、双引号统一按字面量写入。
pub(super) fn quote(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}
