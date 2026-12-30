//! 对已导出副本做离线预览和独立重建。整个流程不运行 Git，也不需要原工作树存在。
use super::{load, Bundle, INVALID, READS, VERSIONS};
use crate::git::{
    clone_stage::{handle_identity, Parent},
    recovery_rebuild,
};
use serde::Serialize;
use std::{hash::BuildHasher, path::Path};

/// 完整预览只传路径、长度和提交标识，既不返回索引字节，也不把文件正文传给前端。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    /// 用户选择的原始导出目录，不能用于指定某个任意文件。
    source: String,
    /// 绑定目录身份、路径与所有副本原文，重新启动后失效。
    token: String,
    /// 旧版不具备独立重建所需的摘要。
    version: u8,
    /// 清单声明的第一父提交，不代表当前分支。
    head: String,
    /// 清单声明的第二父提交。
    target: String,
    /// 当时拟写入的合并提交，不推断提交成功。
    commit: String,
    /// 索引仅参加核对，不作为工作区文件重建。
    index_size: usize,
    /// 包含所有原件和原来不存在的路径。
    files: Vec<Entry>,
}

/// 文件大小为零时仍需重建。仅当 size 为空时跳过。
#[derive(Serialize)]
struct Entry {
    /// 已验证的相对路径，按清单顺序展示。
    path: String,
    /// 原始字节数或缺失标记。
    size: Option<usize>,
}

/// 保留来源句柄，保护本次读取与后续操作使用同一个目录。
struct Archive {
    /// Windows 在本次使用期间保持祖先和目录句柄打开。
    _guard: Parent,
    /// 全部内容已按版本核对，后续不再按来源路径重读。
    data: Bundle,
    /// 仅用作失效检测，不能证明副本的作者。
    token: String,
}

/// 只接受用户选中的普通本机目录，不允许把活动合并现场当作导出物来操作。
fn read(source: &Path) -> Result<Archive, String> {
    let guard = Parent::open(source)?;
    if source.ancestors().any(|p| {
        p.file_name().is_some_and(|name| {
            name.eq_ignore_ascii_case(".git")
                || name.eq_ignore_ascii_case(super::super::RECOVERY_DIR)
        })
    }) {
        return Err("请先导出备份，再选择独立副本目录核对。".into());
    }
    let id = handle_identity(&guard.directory)?;
    let data = load(source, None)?;
    let stamp = VERSIONS.hash_one(("recovery-archive", source, &id, &data.copies));
    if handle_identity(&Parent::open(source)?.directory)? != id {
        return Err(INVALID.into());
    }
    Ok(Archive {
        _guard: guard,
        data,
        token: format!("{stamp:016x}"),
    })
}

/// 预览不创建目录，也不根据清单中的路径读取工作树。
pub(crate) fn preview(source: &str) -> Result<Preview, String> {
    let _read = READS.lock().map_err(|_| INVALID)?;
    let archive = read(Path::new(source))?;
    let manifest = archive.data.manifest;
    Ok(Preview {
        source: source.into(),
        token: archive.token,
        version: manifest.version,
        head: manifest.head,
        target: manifest.target,
        commit: manifest.commit,
        index_size: manifest.index.size,
        files: manifest
            .files
            .into_iter()
            .map(|row| Entry {
                path: row.path,
                size: row.size,
            })
            .collect(),
    })
}

/// 独立重建前重新读回整个来源。只写已核对的普通原件和清单，永不安装索引或修改引用。
pub(crate) fn rebuild(source: &Path, token: &str, parent: &Path) -> Result<String, String> {
    // 仅串行核对大副本，等待期间发生的编辑仍由下方全量重读及版本对照检出。
    let _read = READS.lock().map_err(|_| INVALID)?;
    let archive = read(source)?;
    if archive.token != token {
        return Err("副本已变化，请重新预览后再重建。".into());
    }
    let data = &archive.data;
    if data.manifest.version != 2 {
        return Err("旧版备份缺少内容摘要，只能预览，不能自动重建。".into());
    }
    let files: Vec<_> = data
        .manifest
        .files
        .iter()
        .zip(&data.positions)
        .filter_map(|(row, n)| n.map(|i| (row.path.as_str(), data.copies[i].1.as_slice())))
        .collect();
    if files.is_empty() {
        return Err("副本中没有可以重建的原件。".into());
    }
    let output = recovery_rebuild::rebuild(parent, source, &data.copies[0].1, &files)?;
    Ok(output.to_string_lossy().into_owned())
}
