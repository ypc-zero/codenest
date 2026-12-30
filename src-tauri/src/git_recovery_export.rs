//! 把上层已复核的恢复原件导出到用户选择的目录。只使用内部编号，不解析清单中的工作树路径。
//! 复用克隆的目录保护和备份的文件身份检查。导出没有清理权限，任何失败都保留现场。

use super::{
    clone_stage::{create_directory, handle_identity, Parent},
    merge_backup::{identity, open_checked},
};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// 目录选择阶段不回显系统错误或仓库内部路径。
const INVALID_DIR: &str =
    "无法核对目录，请在工作树和 Git 管理目录之外选择已有的本机绝对目录，不能经过链接。";
/// 固定名称不合规时，在创建任何目录之前退出。
const INVALID_NAMES: &str = "恢复副本缺少清单或索引，或包含重复、无效的文件名。";
/// 最后写入清单，减少中途失败时把残留文件误认为完整副本的风险。
const MANIFEST: &str = "manifest.json";

/// 逐字节验证单级名称。允许原件缺失产生编号空洞，清单内容和编号对应关系由调用方验证。
fn validate(entries: &[(&str, &[u8])]) -> Result<HashSet<String>, String> {
    let mut names = HashSet::new();
    for &(name, _) in entries {
        let numbered = name.strip_prefix("file-").is_some_and(|number| {
            number.len() == 4 && number.bytes().all(|byte| byte.is_ascii_digit())
        });
        if (!numbered && !matches!(name, MANIFEST | "index")) || !names.insert(name.to_owned()) {
            return Err(INVALID_NAMES.into());
        }
    }
    if !names.contains(MANIFEST) || !names.contains("index") {
        return Err(INVALID_NAMES.into());
    }
    Ok(names)
}

/// Git 的公共目录可能来自 canonicalize。只在受保护目录上还原本机盘符路径，
/// 不放宽用户输入的路径语法，UNC、设备和相对路径仍由克隆模块拒绝。
fn protected_directory(path: &Path) -> Result<Parent, String> {
    #[cfg(windows)]
    let path = match path.to_str().and_then(|name| name.strip_prefix(r"\\?\")) {
        Some(disk) if disk.as_bytes().get(1) == Some(&b':') => Path::new(disk),
        _ => path,
    };
    Parent::open(path)
}

/// 比较卷和实际目录标识，覆盖父目录本身及所有祖先，避免大小写、短文件名等别名绕过检查。
fn check_parent(parent: &Parent, protected: &[Parent]) -> Result<(), String> {
    if protected.is_empty() {
        return Err(INVALID_DIR.into());
    }
    let ids = protected
        .iter()
        .map(|dir| handle_identity(&dir.directory))
        .collect::<Result<HashSet<_>, _>>()?;
    for ancestor in parent._ancestors.iter().chain([&parent.directory]) {
        if ids.contains(&handle_identity(ancestor)?) {
            return Err(INVALID_DIR.into());
        }
    }
    Ok(())
}

/// 独占新建文件，强制同步后记录其身份。Windows 持有写入句柄至最终核对，拒绝并发改名和写入。
fn save(path: &Path, bytes: &[u8]) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        options.share_mode(FILE_SHARE_READ);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|_| INVALID_DIR)?;
    identity(&file, false)?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| INVALID_DIR)?;
    Ok(file)
}

/// 重新从目录项打开文件，拒绝链接、换入的同名文件及任何字节变化，包括尾部追加。
/// 固定大小缓冲区直接与借用的原文比较，不为大索引或二进制文件再分配一份完整副本。
fn verify(path: &Path, expected: &[u8], id: (u64, u64)) -> Result<(), String> {
    let (mut file, actual) = open_checked(path, false, false)?;
    if actual != id || file.metadata().map_err(|_| INVALID_DIR)?.len() != expected.len() as u64 {
        return Err(INVALID_DIR.into());
    }
    let mut buffer = [0; 16 * 1024];
    for chunk in expected.chunks(buffer.len()) {
        let part = &mut buffer[..chunk.len()];
        file.read_exact(part).map_err(|_| INVALID_DIR)?;
        if part != chunk {
            return Err(INVALID_DIR.into());
        }
    }
    if file.read(&mut buffer[..1]).map_err(|_| INVALID_DIR)? != 0 {
        return Err(INVALID_DIR.into());
    }
    Ok(())
}

/// 除创建时就已验证的名称外不允许出现其他入口，连大小写不同的同名项也拒绝。
fn check_names(dir: &Path, mut names: HashSet<String>) -> Result<(), String> {
    for item in fs::read_dir(dir).map_err(|_| INVALID_DIR)? {
        let name = item.map_err(|_| INVALID_DIR)?.file_name();
        if !names.remove(name.to_str().ok_or(INVALID_DIR)?) {
            return Err(INVALID_DIR.into());
        }
    }
    if !names.is_empty() {
        return Err(INVALID_DIR.into());
    }
    Ok(())
}

/// 写入和读回都限制在本次创建的目录中。Windows 的目录句柄禁止换名，Linux 使用目录描述符；
/// 其他 Unix 与克隆暂存区一致，访问前重新检查路径和目录标识。
fn write_entries(
    output: &Path,
    directory: &File,
    entries: &[(&str, &[u8])],
    names: HashSet<String>,
) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let dir = {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()))
    };
    #[cfg(not(target_os = "linux"))]
    let dir = output.to_owned();
    identity(directory, true)?;
    check_names(&dir, HashSet::new())?;
    let mut copies = Vec::with_capacity(entries.len());
    #[cfg(windows)]
    let mut guards = Vec::with_capacity(entries.len());
    let content = entries.iter().filter(|(name, _)| *name != MANIFEST);
    let manifest = entries.iter().filter(|(name, _)| *name == MANIFEST);
    for &(name, bytes) in content.chain(manifest) {
        #[cfg(unix)]
        if handle_identity(&Parent::open(output)?.directory)? != handle_identity(directory)? {
            return Err(INVALID_DIR.into());
        }
        let path = dir.join(name);
        let file = save(&path, bytes)?;
        copies.push((path, bytes, identity(&file, false)?));
        #[cfg(windows)]
        guards.push(file);
    }
    for (path, bytes, id) in copies {
        verify(&path, bytes, id)?;
    }
    check_names(&dir, names)?;
    #[cfg(unix)]
    if handle_identity(&Parent::open(output)?.directory)? != handle_identity(directory)? {
        return Err(INVALID_DIR.into());
    }
    Ok(())
}

/// 受保护目录、目标父目录及其祖先句柄一直保留到复核结束。创建失败也不接管或删除同名目录。
/// 创建成功后将所有写入和复核错误统一转为含随机目录名的提示，不泄露用户路径。
fn with_new_directory(
    parent: &Path,
    protected: &[PathBuf],
    write: impl FnOnce(&Path, &File) -> Result<(), String>,
) -> Result<PathBuf, String> {
    let guard = Parent::open(parent).map_err(|_| INVALID_DIR)?;
    let roots = protected
        .iter()
        .map(|path| protected_directory(path))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| INVALID_DIR)?;
    check_parent(&guard, &roots).map_err(|_| INVALID_DIR)?;
    let name = format!("codenest-recovery-{}", uuid::Uuid::new_v4().simple());
    let output = parent.join(&name);
    let directory = create_directory(&guard.directory, &output).map_err(|_| {
        format!("无法独占创建恢复副本目录，请检查所选目录中的 {name}，已有内容将保留。")
    })?;
    write(&output, &directory).map_err(|_| {
        format!("导出或核对失败。所选目录中的 {name} 可能仅有部分副本，请保留原备份，不要用该副本恢复。")
    })?;
    Ok(output)
}

/// 在已有的本机父目录下创建唯一恢复副本，返回可供用户直接打开的绝对路径。
/// 上层负责确认快照和原始字节，在此只接受完整、无重复的内部名称集合。
pub(crate) fn export(
    parent: &Path,
    protected: &[PathBuf],
    entries: &[(&str, &[u8])],
) -> Result<PathBuf, String> {
    let names = validate(entries)?;
    with_new_directory(parent, protected, |output, directory| {
        write_entries(output, directory, entries, names)
    })
}

#[cfg(test)]
#[path = "git_recovery_export_tests.rs"]
mod tests;
