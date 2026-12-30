//! 从上层已复核的导出快照重建隔离副本。源目录只参与身份比对，绝不按清单回读或写回。
//! 根目录仅含原始清单和 files/，索引与缺失记录没有写入入口，零字节原件仍创建普通文件。

use super::{
    clone_source::validate_folder,
    clone_stage::{create_directory, Parent},
    merge_backup::{exact_entries, identity, validate_paths},
    recovery_export::{check_parent, save, verify},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
};

/// 按相对路径的分量计数，包含文件名。限制递归层数和单个原件需要固定的目录数量。
const MAX_DEPTH: usize = 64;
/// 不回显清单中的不可信名称，也不把源备份绝对路径拼入提示。
const INVALID_PATH: &str = "无法重建原件，请核对文件名、目录层级、大小写和路径冲突。";
/// 检查父目录失败时尚未创建重建目录，用户可换到其他本机目录重试。
const INVALID_DIR: &str = "请选择工作树和备份源以外已有的本机绝对目录，不能经过链接。";

/// 先在内存中按目录组织路径。大小写折叠只用于查重，所有落盘名称和内容都借自已核对的快照。
#[derive(Default)]
struct Tree<'a> {
    /// 按大写键查找同级目录，值保留第一次见到的精确拼写及全部下级项。
    folders: BTreeMap<String, (&'a str, Tree<'a>)>,
    /// 当前层的普通文件，名称不再含分隔符。根层只有最后写入的清单。
    files: Vec<(&'a str, &'a [u8])>,
}

impl<'a> Tree<'a> {
    /// 复用备份的单级名称、整路径重名和文件占用目录校验，再拒绝 A/x 与 a/y 这类目录别名。
    /// 没有任何原件时仍生成空的 files/，缺失状态仅保留在清单中。
    fn plan(manifest: &'a [u8], files: &[(&'a str, &'a [u8])]) -> Result<Self, String> {
        validate_paths(files.iter().map(|&(path, _)| path).collect()).map_err(|_| INVALID_PATH)?;
        let mut originals = Tree::default();
        for &(path, bytes) in files {
            let mut parts = path.split('/');
            let name = parts.next_back().ok_or(INVALID_PATH)?;
            let mut dir = &mut originals;
            for (depth, part) in parts.enumerate() {
                if depth >= MAX_DEPTH - 1 {
                    return Err(INVALID_PATH.into());
                }
                let (spelling, child) = dir
                    .folders
                    .entry(part.to_uppercase())
                    .or_insert_with(|| (part, Tree::default()));
                if *spelling != part {
                    return Err(INVALID_PATH.into());
                }
                dir = child;
            }
            dir.files.push((name, bytes));
        }
        Ok(Self {
            folders: BTreeMap::from([("FILES".into(), ("files", originals))]),
            files: vec![("manifest.json", manifest)],
        })
    }

    /// 每个目录只在已固定的直接父目录下独占创建一次，绝不接管已有项。先写子树再写本层文件，
    /// 这样任一原件写入失败都不会留下看似完整的根清单。所有句柄保留到整棵树复核完毕。
    fn write(
        &'a self,
        path: PathBuf,
        directory: File,
        created: &mut Vec<Created<'a>>,
    ) -> Result<(), String> {
        let mut current = Created {
            path,
            directory,
            tree: self,
            files: Vec::with_capacity(self.files.len()),
        };
        exact_entries(&current.checked_path()?, std::iter::empty())?;
        for (name, child) in self.folders.values() {
            let path = current.path.join(name);
            #[cfg(unix)]
            current.checked_path()?;
            let handle = create_directory(&current.directory, &path).map_err(|_| INVALID_DIR)?;
            child.write(path, handle, created)?;
        }
        for &(name, bytes) in &self.files {
            let path = current.checked_path()?.join(name);
            current.files.push(save(&path, bytes)?);
        }
        created.push(current);
        Ok(())
    }
}

/// 每层的创建凭据。Windows 独占句柄禁止改名和并发写，复核时无需重新接管路径中的任何目录。
struct Created<'a> {
    /// 原始绝对路径，Unix 用它检查目录是否仍在预期位置。
    path: PathBuf,
    /// 独占新建时取得的目录句柄。
    directory: File,
    /// 此层允许出现的原始名称和内容。
    tree: &'a Tree<'a>,
    /// 与本层普通文件一一对应的写入句柄，用于验证读回时仍是同一文件。
    files: Vec<File>,
}

impl Created<'_> {
    /// Linux 只经固定描述符访问直接子项。其他 Unix 沿用导出策略，访问前逐级核实目录身份。
    /// Windows 的新目录持有删除权限，不能再按普通父目录打开，应直接核对创建句柄。
    fn checked_path(&self) -> Result<PathBuf, String> {
        identity(&self.directory, true)?;
        #[cfg(unix)]
        {
            use super::clone_stage::handle_identity;
            if handle_identity(&Parent::open(&self.path)?.directory)?
                != handle_identity(&self.directory)?
            {
                return Err(INVALID_DIR.into());
            }
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            Ok(PathBuf::from(format!(
                "/proc/self/fd/{}",
                self.directory.as_raw_fd()
            )))
        }
        #[cfg(not(target_os = "linux"))]
        Ok(self.path.clone())
    }

    /// 从目录项重新打开并逐字节比较，核实硬链接数、实际名称和完整集合，拒绝外部插入或换名。
    fn verify(&self) -> Result<(), String> {
        for (&(name, bytes), file) in self.tree.files.iter().zip(&self.files) {
            verify(
                &self.checked_path()?.join(name),
                bytes,
                identity(file, false)?,
            )?;
        }
        let folders = self.tree.folders.values().map(|(name, _)| *name);
        let files = self.tree.files.iter().map(|&(name, _)| name);
        exact_entries(&self.checked_path()?, folders.chain(files))
    }
}

/// 在用户选择的现有本机父目录中独占创建重建目录。调用方负责重新验证快照、清单及版本，
/// 只传入确有原件的工作树相对路径与字节，不传原索引或缺失项。此处不解释或改写清单。
pub(crate) fn rebuild(
    parent: &Path,
    source: &Path,
    manifest: &[u8],
    files: &[(&str, &[u8])],
) -> Result<PathBuf, String> {
    let plan = Tree::plan(manifest, files)?;
    let guard = Parent::open(parent).map_err(|_| INVALID_DIR)?;
    let protected = [Parent::open(source).map_err(|_| INVALID_DIR)?];
    check_parent(&guard, &protected).map_err(|_| INVALID_DIR)?;
    // 关联工作树的 .git 可以是指针文件。只有明确缺失才放行，失效链接或无权核对都要拒绝。
    for dir in parent.ancestors() {
        if let Some(name) = dir.file_name() {
            validate_folder(name.to_str().ok_or(INVALID_DIR)?).map_err(|_| INVALID_DIR)?;
        }
        if !matches!(fs::symlink_metadata(dir.join(".git")), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(INVALID_DIR.into());
        }
    }
    let name = format!("codenest-restore-{}", uuid::Uuid::new_v4().simple());
    let output = parent.join(&name);
    let directory = create_directory(&guard.directory, &output).map_err(|_| {
        format!("无法独占创建重建目录，请检查所选目录中的 {name}，已有内容将保留。")
    })?;
    finish(&plan, output, directory, &name)
}

/// 进入此处时随机目录已经存在。无论在哪一层失败都保留现场，只提示本次生成的目录名。
fn finish(
    plan: &Tree<'_>,
    output: PathBuf,
    directory: File,
    name: &str,
) -> Result<PathBuf, String> {
    let mut created = Vec::new();
    plan.write(output.clone(), directory, &mut created)
        .and_then(|_| created.iter().try_for_each(Created::verify))
        .map_err(|_| {
            format!("重建或核对失败。所选目录中的 {name} 可能仅有部分副本，请保留原备份，不要使用该目录恢复。")
        })?;
    Ok(output)
}

#[cfg(test)]
#[path = "git_recovery_rebuild_tests.rs"]
mod tests;
