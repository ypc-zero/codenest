//! 克隆只写入目标父目录内本次独占的暂存区。调用方确认 Git 已结束且克隆完整后，
//! 才能用一次禁止替换的同卷重命名公开工作树。取消、失败和提前返回都遵守同一清理边界。

use super::{is_link, validate_path};
// 恢复副本也需要按父句柄独占创建目录，只共享创建和身份核对，不开放暂存区的清理操作。
pub(super) use platform::{create as create_directory, identity as handle_identity};
use std::{
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// 父目录、暂存区或已观察的检出目录失去原身份时，禁止继续写入或递归清理。
const CHANGED: &str = "克隆目录已变化或无法核对归属，请检查目录后重新确认。";
/// 只允许从普通本机路径开始检查，避免访问共享、设备、联接及含糊的相对路径。
const LOCAL: &str = "请选择已存在的本机绝对目录，不能使用网络路径、设备路径或链接。";
/// Git 自行新建的唯一子项。暂存区内出现其他入口时，整个目录留给用户核对。
const CHECKOUT: &str = "checkout";

/// 预览和执行共同使用的确认凭据。父目录增加无关文件不会让确认过期，原地换目录则会。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Destination {
    /// 保留用户选择的普通绝对路径，既供界面显示，也作为最终重命名的位置。
    target: PathBuf,
    /// 绑定所在卷和文件系统分配的目录标识，不依赖可被复制的路径或修改时间。
    parent_id: platform::Identity,
}

/// 用文件系统分配的标识绑定本机来源和实际 Git 管理目录，防止同名目录重建后沿用旧预览。
#[derive(Hash, PartialEq, Eq)]
pub(super) struct DirectoryId(platform::Identity);

/// 来源与输出父目录共用同一条本机目录检查路径。身份只参与进程内复核，不传到页面。
pub(super) fn identity(path: &Path) -> Result<DirectoryId, String> {
    let guard = Parent::open(path)?;
    platform::identity(&guard.directory).map(DirectoryId)
}

/// 从盘根逐级打开，保证遇到重解析点时还未探测它的下级路径。
#[derive(Debug)]
pub(super) struct Parent {
    /// 已核实的直接父目录，创建暂存区和发布时都以该句柄为基准。
    pub(super) directory: File,
    /// Windows 传输期间不共享删除权限，避免任何一级目录被改名换走。
    pub(super) _ancestors: Vec<File>,
}

impl Parent {
    /// 不用 canonicalize 跟随未知入口，也不将 Windows 长路径前缀带入 Git 或预览。
    pub(super) fn open(path: &Path) -> Result<Self, String> {
        let raw = path.to_str().ok_or(LOCAL)?;
        if !path.is_absolute()
            || raw.starts_with("//")
            || raw.starts_with('\\')
            || raw.contains('\0')
            || raw
                .split(['/', '\\'])
                .any(|part| part.ends_with(['.', ' ']))
            || !platform::local(path)
        {
            return Err(LOCAL.into());
        }
        // 去掉末尾分隔符，防止系统将 link/ 按链接指向的目录解析。保留盘根自身的分隔符。
        let path = path.components().as_path();
        let chain = path.ancestors().skip(1).collect::<Vec<_>>();
        let mut ancestors = Vec::with_capacity(chain.len());
        for part in chain.into_iter().rev() {
            ancestors.push(open_directory(part, Access::Pin)?);
        }
        Ok(Self {
            directory: open_directory(path, Access::Pin)?,
            _ancestors: ancestors,
        })
    }
}

/// 目录句柄的使用范围。核对已固定的入口时需允许与持有删除权限的原句柄共存。
#[derive(Clone, Copy)]
enum Access {
    /// 只查身份，不影响已经持有的保护句柄。
    Inspect,
    /// 保持目录及其祖先不被替换，允许 Git 正常读写下级文件。
    Pin,
    /// 在同一检出目录句柄上完成核对以及改名或清理。
    Exclusive,
}

/// 统一拒绝文件、符号链接和 Windows 的所有重解析点，包括没有目标的联接。
fn open_directory(path: &Path, access: Access) -> Result<File, String> {
    let file = platform::open(path, access).map_err(|e| format!("无法打开克隆目录：{e}"))?;
    let info = file.metadata().map_err(|_| CHANGED)?;
    if !info.is_dir() || is_link(&info) {
        return Err(LOCAL.into());
    }
    Ok(file)
}

/// 失效链接也是已占用的目录项。权限错误、无效路径等一律不能解释为目标空缺。
fn absent(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Ok(_) => Ok(false),
        Err(e) => Err(format!("无法检查克隆目录：{e}")),
    }
}

/// 在预览、开始传输和落盘前提供一致的占用提示。最后一次竞争仍由系统的改名操作裁决。
fn require_vacant(path: &Path) -> Result<(), String> {
    if !absent(path)? {
        return Err("目标路径已存在，请选择全新的文件夹名称。".into());
    }
    Ok(())
}

impl Destination {
    /// 只读核对父目录与目标。上层负责完整的文件夹命名规则，此处独立确保只能拼接一个子项。
    pub(super) fn inspect(parent: &Path, folder: &str) -> Result<Self, String> {
        if validate_path(folder).is_err()
            || folder.contains(['/', '\\', ':'])
            || folder.ends_with(['.', ' '])
        {
            return Err("克隆文件夹必须是单个有效名称，不能使用 .git 或多级路径。".into());
        }
        let guard = Parent::open(parent)?;
        let target = parent.join(folder);
        require_vacant(&target)?;
        Ok(Self {
            target,
            parent_id: platform::identity(&guard.directory)?,
        })
    }

    /// 返回确认时的完整目标路径。预览和传输均不预创建此目录。
    pub(super) fn target(&self) -> &Path {
        &self.target
    }

    /// 已存在的父目录可能使用 Windows 短文件名。在固定身份期间展开为工作台保存的长路径，
    /// 再拼接尚未创建的末级名称，避免把同一目录误认为另一个可用位置。
    pub(super) fn resolved_target(&self) -> Result<PathBuf, String> {
        let _guard = self.parent()?;
        let parent = self.target.parent().and_then(Path::to_str).ok_or(CHANGED)?;
        let resolved = crate::store::normalize(parent).map_err(|_| CHANGED)?;
        Ok(PathBuf::from(resolved).join(self.target.file_name().ok_or(CHANGED)?))
    }

    /// 再次从根目录核对，拒绝预览后的原址重建或换入的链接。
    fn parent(&self) -> Result<Parent, String> {
        let guard = Parent::open(self.target.parent().ok_or(CHANGED)?)?;
        if platform::identity(&guard.directory)? != self.parent_id {
            return Err(CHANGED.into());
        }
        Ok(guard)
    }

    /// 只独占创建一个随机同级目录，Git 收到的 checkout 此时仍不存在。
    pub(super) fn begin(&self) -> Result<Stage, String> {
        let parent = self.parent()?;
        require_vacant(self.target())?;
        let root = self
            .target
            .with_file_name(format!(".codenest-{}", uuid::Uuid::new_v4().simple()));
        let directory = platform::create(&parent.directory, &root)
            .map_err(|e| format!("无法新建克隆暂存目录：{e}"))?;
        let mut stage = Stage {
            destination: self.clone(),
            parent,
            directory,
            checkout: root.join(CHECKOUT),
            observed: OnceLock::new(),
            discard_checkout: false,
        };
        stage.verify()?;
        require_vacant(&stage.checkout)?;
        require_vacant(self.target())?;
        stage.discard_checkout = true;
        Ok(stage)
    }
}

/// 一次克隆独占的暂存区。无条件按名字递归清理可能误删替换后的目录，故不交给 TempDir 析构。
#[derive(Debug)]
pub(super) struct Stage {
    /// 预览确认的最终位置及父目录身份。
    destination: Destination,
    /// 保留父目录和全部祖先句柄，覆盖 Git 运行、验证、落盘和退出清理。
    parent: Parent,
    /// 本次独占创建的暂存根目录句柄。只有目录项仍指向此对象时才允许清理。
    directory: File,
    /// 交给 Git 的绝对输出路径，始终处于独占暂存区内。
    checkout: PathBuf,
    /// 上层首次读取已生成的检出目录时记住其身份，防止验证后被另一普通目录替换。
    observed: OnceLock<Option<platform::Identity>>,
    /// 仅在确认初始空缺后至成功改名之间允许清理检出，避免误删开始前或改名后抢占的内容。
    discard_checkout: bool,
}

impl Stage {
    /// 返回传给 Git 的路径。若调用方已开始复核检出内容，同时记录第一次看到的目录身份。
    pub(super) fn checkout(&self) -> &Path {
        if self.observed.get().is_none()
            && self.verify().is_ok()
            && !matches!(absent(&self.checkout), Ok(true))
        {
            self.observed.get_or_init(|| {
                let file = open_directory(&self.checkout, Access::Inspect).ok()?;
                platform::identity(&file).ok()
            });
        }
        &self.checkout
    }

    /// 在现有父目录保护下记录检出和管理目录的身份。暂存根句柄带有 DELETE 权限，
    /// 不能从盘根重新按 Pin 打开它。只在其下固定这两个普通目录，仍核对首次观察值。
    pub(super) fn checkout_identity(&self) -> Result<(DirectoryId, DirectoryId), String> {
        self.verify()?;
        let root = open_directory(self.checkout(), Access::Pin)?;
        let id = platform::identity(&root)?;
        if self.observed.get() != Some(&Some(id)) {
            return Err(CHANGED.into());
        }
        let admin = open_directory(&self.checkout.join(".git"), Access::Pin)?;
        Ok((DirectoryId(id), DirectoryId(platform::identity(&admin)?)))
    }

    /// 暂存根目录只由 begin 构造，checkout 永远是其直接子项。
    fn root(&self) -> &Path {
        self.checkout.parent().expect("暂存路径必须包含父目录")
    }

    /// 先核对父目录和暂存区，再查看其直接子项。未知入口意味着归属不明，保留整个现场。
    fn verify(&self) -> Result<(), String> {
        let _parent = self.destination.parent()?;
        let current = open_directory(self.root(), Access::Inspect)?;
        if platform::identity(&current)? != platform::identity(&self.directory)? {
            return Err(CHANGED.into());
        }
        for entry in fs::read_dir(self.root()).map_err(|_| CHANGED)? {
            if entry.map_err(|_| CHANGED)?.file_name() != CHECKOUT {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    /// 已有检出必须仍是普通目录。首次观察到异常时，即使后来换回普通目录也不再接受。
    fn output(&self) -> Result<File, String> {
        let file = open_directory(&self.checkout, Access::Exclusive)?;
        let id = platform::identity(&file)?;
        if self.observed.get_or_init(|| Some(id)).as_ref() != Some(&id) {
            return Err(CHANGED.into());
        }
        Ok(file)
    }

    /// 调用方完成仓库检查与任务结束确认后方可调用。禁止替换已有目标，也不允许跨卷复制。
    pub(super) fn publish(mut self) -> Result<PathBuf, String> {
        self.verify()?;
        let output = self.output()?;
        // 获取独占句柄可能短暂等待。再核对一次，等待期间新增的不明目录项也必须保留。
        self.verify()?;
        require_vacant(self.destination.target())?;
        platform::rename(&self, &output).map_err(|e| format!("无法安全移入克隆目标目录：{e}"))?;
        self.discard_checkout = false;
        Ok(self.destination.target.clone())
    }
}

impl Drop for Stage {
    /// 仅清理通过归属检查的本次检出，再删除空暂存目录。任一核对失败便原样保留。
    fn drop(&mut self) {
        if self.verify().is_err() {
            return;
        }
        if self.discard_checkout {
            match absent(&self.checkout) {
                Ok(true) if self.observed.get().is_none() => {}
                Ok(false) => {
                    // Git 还没完成检出就被取消时，先记录能核对的当前身份。等待期间如有替换就保留现场。
                    let _ = self.checkout();
                    if !matches!(self.observed.get(), Some(Some(_))) {
                        return;
                    }
                    let Ok(output) = self.output() else {
                        return;
                    };
                    if self.verify().is_err() || platform::discard(self, &output).is_err() {
                        return;
                    }
                }
                _ => return,
            }
        }
        platform::remove_empty(self);
    }
}

/// Windows 以父目录句柄相对创建和改名，避免先按字符串建目录、再打开时被抢换。
#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        mem::{offset_of, size_of},
        os::windows::{
            ffi::OsStrExt,
            fs::{FileTypeExt, OpenOptionsExt},
            io::{AsRawHandle, FromRawHandle},
        },
        path::{Component, Prefix},
        ptr,
    };
    use windows_sys::{
        Wdk::{
            Foundation::OBJECT_ATTRIBUTES,
            Storage::FileSystem::{
                FileRenameInformation, NtCreateFile, NtSetInformationFile, FILE_CREATE,
                FILE_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION,
                FILE_SYNCHRONOUS_IO_NONALERT,
            },
        },
        Win32::{
            Foundation::{
                RtlNtStatusToDosError, ERROR_ACCESS_DENIED, ERROR_DIR_NOT_EMPTY,
                ERROR_SHARING_VIOLATION, UNICODE_STRING,
            },
            Storage::FileSystem::{
                FileDispositionInfo, FileIdInfo, GetFileInformationByHandleEx, QueryDosDeviceW,
                SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_DISPOSITION_INFO,
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
                FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
                FILE_TRAVERSE, SYNCHRONIZE,
            },
            System::IO::IO_STATUS_BLOCK,
        },
    };

    /// 采用卷序列号和完整的 128 位文件标识，避免只比较时间或截断 ReFS 的目录身份。
    pub(super) type Identity = (u64, [u8; 16]);

    /// 先排除 UNC、设备、盘符相对路径和数据流，再只查询本机 DOS 设备表。
    /// 仅接受直接指向磁盘卷的盘符，映射共享和可能指向联接的 SUBST 别名都不发起路径探测。
    pub(super) fn local(path: &Path) -> bool {
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            return false;
        };
        if path.as_os_str().as_encoded_bytes()[2..].contains(&b':') {
            return false;
        }
        let drive = [u16::from(letter), b':' as u16, 0];
        let mut buffer = [0u16; 512];
        // SAFETY: 盘符以 NUL 结束，输出容量按 UTF-16 单元数传入，不解析后续历史映射。
        let len =
            unsafe { QueryDosDeviceW(drive.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
        let name = buffer[..len as usize]
            .split(|c| *c == 0)
            .next()
            .unwrap_or_default();
        String::from_utf16_lossy(name)
            .strip_prefix(r"\Device\HarddiskVolume")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
    }

    /// 固定父目录时保留创建子项所需的共享写权限，但禁止删除和改名。待发布或清理的检出
    /// 目录本身额外禁止共享写入，避免在最后核对后换入重解析点。
    pub(super) fn open(path: &Path, access: Access) -> io::Result<File> {
        let (rights, share) = match access {
            Access::Inspect => (FILE_READ_ATTRIBUTES, FILE_SHARE_WRITE | FILE_SHARE_DELETE),
            Access::Pin => (FILE_READ_ATTRIBUTES | FILE_TRAVERSE, FILE_SHARE_WRITE),
            Access::Exclusive => (FILE_READ_ATTRIBUTES | DELETE | SYNCHRONIZE, 0),
        };
        let mut options = fs::OpenOptions::new();
        options
            .access_mode(rights)
            .share_mode(FILE_SHARE_READ | share)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        // 未经身份核对的普通读取不重试。需要独占检出目录时，系统 Git 可能正在释放当前目录。
        // 成功打开后仍由调用方严格比较预先记录的文件标识，不能因为等待而接纳替换目录。
        if matches!(access, Access::Exclusive) {
            return retry_busy(|| options.open(path));
        }
        options.open(path)
    }

    /// 文件系统不支持可靠文件身份时直接拒绝本次操作。
    pub(in crate::git) fn identity(file: &File) -> Result<Identity, String> {
        let mut info = FILE_ID_INFO::default();
        // SAFETY: 使用存活的文件句柄和与 FileIdInfo 匹配的结构体及其实际大小。
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                ptr::from_mut(&mut info).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if ok == 0 || info.FileId.Identifier == [0; 16] {
            return Err("无法确认克隆目录的文件身份，请选择支持文件标识的本机磁盘。".into());
        }
        Ok((info.VolumeSerialNumber, info.FileId.Identifier))
    }

    /// 将同步 NT 文件操作的错误转为标准系统错误，不依赖可能过期的线程错误码。
    fn result(status: i32) -> io::Result<()> {
        if status < 0 {
            // SAFETY: 该函数只转换传入的 NTSTATUS 值，无外部缓冲区或句柄。
            return Err(io::Error::from_raw_os_error(
                unsafe { RtlNtStatusToDosError(status) } as i32,
            ));
        }
        Ok(())
    }

    /// 通过 FILE_CREATE 独占新建，并在同一次调用中拿到不共享删除权限的目录句柄。
    pub(in crate::git) fn create(parent: &File, root: &Path) -> io::Result<File> {
        let mut name: Vec<u16> = root.file_name().unwrap().encode_wide().collect();
        // 此处名称只来自固定前缀和 UUID，长度远低于 UNICODE_STRING 的 16 位字节上限。
        let size = (name.len() * size_of::<u16>()) as u16;
        let mut child = UNICODE_STRING {
            Length: size,
            MaximumLength: size,
            Buffer: name.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.as_raw_handle(),
            ObjectName: &mut child,
            ..Default::default()
        };
        let mut handle = ptr::null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: 父句柄、名称和输出缓冲区均存活到同步创建结束，禁止打开已有项或跟随重解析点。
        result(unsafe {
            NtCreateFile(
                &mut handle,
                FILE_READ_ATTRIBUTES | FILE_TRAVERSE | DELETE | SYNCHRONIZE,
                &attributes,
                &mut status,
                ptr::null(),
                FILE_ATTRIBUTE_NORMAL,
                FILE_SHARE_READ,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                ptr::null(),
                0,
            )
        })?;
        // SAFETY: 只在独占创建成功时接管一次句柄，由 File 负责关闭。
        Ok(unsafe { File::from_raw_handle(handle) })
    }

    /// 按已核对的源句柄与目的父句柄改名。ReplaceIfExists 保持为零，系统原子拒绝任何抢占。
    pub(super) fn rename(stage: &Stage, output: &File) -> io::Result<()> {
        let name: Vec<u16> = stage
            .destination
            .target()
            .file_name()
            .unwrap()
            .encode_wide()
            .collect();
        let bytes = name.len() * size_of::<u16>();
        let len = size_of::<FILE_RENAME_INFORMATION>() + bytes;
        // 用指针宽度对齐可变长的系统结构，头部和尾部填充均为零，文件名长度不含终止符。
        let mut buffer = vec![0usize; len.div_ceil(size_of::<usize>())];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: 已为头部和完整名称预留对齐空间，两目录句柄和缓冲区均存活到同步改名返回。
        unsafe {
            (*info).RootDirectory = stage.parent.directory.as_raw_handle();
            (*info).FileNameLength = bytes as u32;
            let start = buffer
                .as_mut_ptr()
                .byte_add(offset_of!(FILE_RENAME_INFORMATION, FileName));
            ptr::copy_nonoverlapping(name.as_ptr(), start.cast(), name.len());
            result(NtSetInformationFile(
                output.as_raw_handle(),
                &mut status,
                info.cast(),
                len as u32,
                FileRenameInformation,
            ))
        }
    }

    /// 清理期间保持检出根目录不可换走，只递归删除其普通子目录，目录链接只移除链接本身。
    pub(super) fn discard(stage: &Stage, output: &File) -> io::Result<()> {
        for entry in fs::read_dir(&stage.checkout)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_symlink_dir() {
                fs::remove_dir(entry.path())?;
            } else if kind.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
        delete_on_close(output)
    }

    /// 进程树退出后，Windows 可能仍在回收助手持有的目录句柄。只为已确定对象的占用错误短暂等待。
    fn retry_busy<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        // 只有系统报告有占用时才等待，累计最多 630 毫秒。第一轮成功的常见路径不会休眠。
        for wait_ms in [10, 20, 40, 80, 160, 320] {
            match attempt() {
                Err(error)
                    if matches!(
                        error.raw_os_error().map(|code| code as u32),
                        Some(ERROR_DIR_NOT_EMPTY | ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
                    ) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(wait_ms))
                }
                result => return result,
            }
        }
        attempt()
    }

    /// 删除标记要到最后一个读取检出的句柄关闭才生效。只在原有暂存根句柄上重试空目录删除。
    /// 未知内容、身份变化一律保留，绝不重新遍历删除内容或按名字清理新出现的文件。
    pub(super) fn remove_empty(stage: &Stage) {
        let _ = retry_busy(|| {
            stage.verify().map_err(io::Error::other)?;
            delete_on_close(&stage.directory)
        });
    }

    /// 仅将已核对的空目录标记为关闭句柄时删除。若仍有其他内容，系统会拒绝删除。
    fn delete_on_close(directory: &File) -> io::Result<()> {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: 句柄由本次创建且仍持有 DELETE 权限，缓冲区类型和长度匹配 FileDispositionInfo。
        let ok = unsafe {
            SetFileInformationByHandle(
                directory.as_raw_handle(),
                FileDispositionInfo,
                ptr::from_ref(&info).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Unix 使用设备号和 inode 核对真实目录。普通 rename 会覆盖空目录，禁止将它用作回退路径。
#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    /// 保留文件系统支持的出生时间，进一步区分预览后删除又复用了相同 inode 的目录。
    pub(super) type Identity = (u64, u64, Option<std::time::SystemTime>);

    /// 仅允许 Unix 本地路径语法，不将 Windows 分隔符或网络共享地址当成普通目录名。
    pub(super) fn local(path: &Path) -> bool {
        !path.as_os_str().as_encoded_bytes().contains(&b'\\')
    }

    /// 先拒绝链接和特殊文件，再核对打开的对象仍与原目录项一致。
    pub(super) fn open(path: &Path, _: Access) -> io::Result<File> {
        let before = fs::symlink_metadata(path)?;
        if !before.is_dir() || is_link(&before) {
            return Err(io::Error::other(LOCAL));
        }
        let file = File::open(path)?;
        let after = file.metadata()?;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return Err(io::Error::other(CHANGED));
        }
        Ok(file)
    }

    /// 从保留的目录描述符读取身份，目录项增减不影响已有确认。
    pub(in crate::git) fn identity(file: &File) -> Result<Identity, String> {
        let info = file.metadata().map_err(|_| CHANGED)?;
        Ok((info.dev(), info.ino(), info.created().ok()))
    }

    /// Linux 把可能改名的祖先路径替换为已保留的目录描述符，仅访问其直接子项。
    /// 无 procfs 时拒绝该操作，不重新走可能已被替换的父路径。
    #[cfg(target_os = "linux")]
    fn child(parent: &File, path: &Path) -> PathBuf {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd()))
            .join(path.file_name().unwrap())
    }

    /// 其他 Unix 平台保留核对过的原路径，发布仍由内核按父目录描述符独占改名。
    #[cfg(not(target_os = "linux"))]
    fn child(_: &File, path: &Path) -> PathBuf {
        path.to_owned()
    }

    /// 独占新建仅用户可访问的目录。平台没有禁止替换的原子接口时，在传输前拒绝操作。
    pub(in crate::git) fn create(parent: &File, root: &Path) -> io::Result<File> {
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let path = child(parent, root);
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        open(&path, Access::Pin)
    }

    /// 改名只解析两个已核对目录描述符下的单个名称，内核不支持独占标志时原样失败。
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn rename(stage: &Stage, _: &File) -> io::Result<()> {
        use std::{
            ffi::{c_char, c_int, c_uint, CString},
            os::fd::AsRawFd,
        };

        unsafe extern "C" {
            /// 两套系统接口的参数顺序一致，标志值分别取自 RENAME_NOREPLACE 和 RENAME_EXCL。
            #[cfg_attr(target_os = "linux", link_name = "renameat2")]
            #[cfg_attr(target_os = "macos", link_name = "renameatx_np")]
            fn rename_exclusive(
                from: c_int,
                old: *const c_char,
                to: c_int,
                new: *const c_char,
                flags: c_uint,
            ) -> c_int;
        }
        /// Linux 的 RENAME_NOREPLACE 为 1，macOS 的 RENAME_EXCL 为 4。
        const NO_REPLACE: u32 = if cfg!(target_os = "linux") { 1 } else { 4 };
        let source = CString::new(CHECKOUT)?;
        let leaf = stage.destination.target().file_name().unwrap();
        let target = CString::new(leaf.as_encoded_bytes())?;
        // SAFETY: 两个目录描述符、无内嵌 NUL 且以 NUL 结尾的文件名一直存活到调用返回。
        let rc = unsafe {
            rename_exclusive(
                stage.directory.as_raw_fd(),
                source.as_ptr(),
                stage.parent.directory.as_raw_fd(),
                target.as_ptr(),
                NO_REPLACE,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// 其余系统即便意外进入发布流程也不使用可能覆盖空目录的 rename。
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub(super) fn rename(_: &Stage, _: &File) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// 只清理再次核对过的输出，标准库递归删除不会跟随内部符号链接。
    pub(super) fn discard(stage: &Stage, output: &File) -> io::Result<()> {
        let path = child(&stage.directory, &stage.checkout);
        let current = open(&path, Access::Inspect)?;
        if identity(&current).map_err(io::Error::other)?
            != identity(output).map_err(io::Error::other)?
        {
            return Err(io::Error::other(CHANGED));
        }
        fs::remove_dir_all(path)
    }

    /// Unix 持有描述符仍可改名，删除空外壳前再次检查原路径的归属。
    pub(super) fn remove_empty(stage: &Stage) {
        if stage.verify().is_ok() {
            let _ = fs::remove_dir(child(&stage.parent.directory, stage.root()));
        }
    }
}

#[cfg(test)]
#[path = "git_clone_stage_tests.rs"]
mod tests;
