//! 改动页只读识别普通双头合并。每次从本工作树重建提示，不推断发起者或可恢复性。

use super::{
    history::incoming::validate_commits, is_link, merge_backup::RECOVERY_DIR, read_status,
    validate_oid, GitRepository, Worktree,
};
use serde::Serialize;
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

/// 只序列化固定分类，不传出管理目录、提交号、合并说明或底层诊断。
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub enum MergeState {
    /// 本工作树有未清理的合并备份或无法确认其缺失。只提示人工核对，不表示可以自动恢复。
    Recovery,
    /// 单一合并头已核实，索引仍含未合并路径。
    Conflicted,
    /// 合并头仍在，索引没有未合并路径。包括无冲突的 --no-commit 和结果与 HEAD 相同的情况。
    PendingCommit,
    /// 存在其他 Git 操作，不能套用普通合并的处理步骤。
    Other,
    /// 标记异常、状态相互矛盾或缺少证据。只保留现场供用户核对。
    Unknown,
}

/// 与分支和写入保护中的操作对应。即使 MERGE_HEAD 同时存在，也要识别变基等外层操作。
const OTHER_OPERATIONS: &[&str] = &[
    "rebase-merge",
    "rebase-apply",
    "REBASE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "sequencer",
    "BISECT_START",
    "BISECT_LOG",
];

/// SHA-256 完整标识最多 64 个字节，另容纳一组 CRLF。禁止无界读取和多头合并。
const HEAD_LIMIT: u64 = 66;

/// 只把明确不存在视为缺失。链接（包括失效链接）、重新解析点和权限错误都不能证明操作已结束。
fn metadata(path: &Path) -> Result<Option<fs::Metadata>, ()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !is_link(&meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => Err(()),
    }
}

/// 只接受一行完整提交标识。与冲突预览采用相同的长度和换行边界，额外区分缺失和无效。
fn merge_head(dir: &Path) -> Result<Option<String>, ()> {
    let path = dir.join("MERGE_HEAD");
    let Some(meta) = metadata(&path)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > HEAD_LIMIT {
        return Err(());
    }
    let mut text = String::new();
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        // 防止检查元数据后、打开文件前被换成指向工作树外的链接。
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
        .open(path)
        .and_then(|file| file.take(HEAD_LIMIT + 1).read_to_string(&mut text))
        .map_err(|_| ())?;
    let oid = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(&text);
    validate_oid(oid).map_err(|_| ())?;
    Ok(Some(oid.to_owned()))
}

/// 现场提示与逐块预览共用相同的外层操作集合。无法确认标记时不能推断为普通合并。
fn other_operation(dir: &Path) -> Result<bool, ()> {
    for name in OTHER_OPERATIONS {
        if metadata(&dir.join(name))?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 搁置恢复不会写普通合并头。必须证明确实没有其他操作，不能凭 Unknown 推断来源。
pub(super) fn no_operation(dir: &Path) -> bool {
    matches!(other_operation(dir), Ok(false))
        && !needs_recovery(dir)
        && [
            "MERGE_HEAD",
            "MERGE_MSG",
            "MERGE_MODE",
            "MERGE_AUTOSTASH",
            "SQUASH_MSG",
            "HEAD.lock",
            "MERGE_HEAD.lock",
            "MERGE_MSG.lock",
        ]
        .iter()
        .all(|name| matches!(metadata(&dir.join(name)), Ok(None)))
}

/// 只供冲突详情检查单一合并标记。提交存在性由调用方的历史查询另行验证。
pub(super) fn conflict_head(dir: &Path) -> Option<String> {
    if other_operation(dir).ok()? {
        return None;
    }
    merge_head(dir).ok()?
}

/// 无合并头时只检查本地标记和已有状态记录。只有普通合并候选才额外调用一次离线批量对象检查。
fn classify(
    tree: &Worktree,
    dir: &Path,
    repo: &GitRepository,
    before: Option<String>,
) -> Result<Option<MergeState>, ()> {
    if other_operation(dir)? {
        return Ok(Some(MergeState::Other));
    }
    let conflicted = repo.changes.iter().any(|item| item.status == 'U');
    let Some(target) = before else {
        // 单独的未合并索引也可能来自搁置恢复或底层命令，不给出普通合并提示。
        let changed = metadata(&dir.join("MERGE_HEAD"))?.is_some();
        return Ok((conflicted || changed).then_some(MergeState::Unknown));
    };
    let head = repo.head_oid.as_deref().ok_or(())?;
    if head == target || !metadata(&dir.join("index"))?.is_some_and(|meta| meta.is_file()) {
        return Err(());
    }
    validate_commits(&tree.root, &[head, &target]).map_err(|_| ())?;
    if merge_head(dir)?.as_deref() != Some(&target) {
        return Err(());
    }
    Ok(Some(if conflicted {
        MergeState::Conflicted
    } else {
        MergeState::PendingCommit
    }))
}

/// 仅明确缺失才放行。创建中断可以只留下空目录，文件、失效链接、权限错误也不能忽略。
pub(super) fn needs_recovery(dir: &Path) -> bool {
    !matches!(metadata(&dir.join(RECOVERY_DIR)), Ok(None))
}

/// 优先保留读取前后任一次观察到的恢复现场。仍需读取真实改动，不能用空索引掩盖状态解析错误。
pub(super) fn snapshot(tree: &Worktree, dir: &Path) -> Result<GitRepository, String> {
    let recovery = needs_recovery(dir);
    let before = merge_head(dir);
    let mut repo = read_status(tree)?;
    repo.merge_state = if recovery || needs_recovery(dir) {
        Some(MergeState::Recovery)
    } else {
        before
            .and_then(|target| classify(tree, dir, &repo, target))
            .unwrap_or(Some(MergeState::Unknown))
    };
    Ok(repo)
}

#[cfg(test)]
#[path = "git_merge_state_tests.rs"]
mod tests;
