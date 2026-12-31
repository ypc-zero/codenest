//! Git 原生移除不检查被忽略的内容。以索引为准逐项核对整棵树，
//! 对额外文件、空目录、子模块、特殊文件和无法访问的条目均拒绝删除。

use super::{git_command, tracking, Location, DIRTY, STALE, UNSAFE};
use crate::git::{
    advance_content, advance_guard, bounded, is_link, merge_backup, validate_path, STATUS_LIMIT,
};
use std::{collections::BTreeSet, fs, path::Path};

/// 管理目录也会被 Git 递归删除。只接受常规检出元数据和空的本地引用目录，
/// 不放过未完成的操作、遗留锁、子模块目录、备份文件和链接。
fn administration(dir: &Path) -> Result<(), String> {
    /// 管理目录不允许存在会随移除而丢失的额外文件或状态。
    const BUSY: &str = "目标管理目录含锁、操作记录、子模块或未知内容，请先核对。";
    for item in fs::read_dir(dir).map_err(|_| BUSY)? {
        let entry = item.map_err(|_| BUSY)?;
        let name = entry.file_name();
        let path = entry.path();
        match name.to_str().ok_or(BUSY)? {
            "HEAD" | "commondir" | "gitdir" | "index" | "ORIG_HEAD" | "COMMIT_EDITMSG"
            | "FETCH_HEAD" => {
                merge_backup::open_checked(&path, false, false).map_err(|_| BUSY)?;
            }
            "refs" => {
                let _dir = merge_backup::open_checked(&path, true, false).map_err(|_| BUSY)?;
                merge_backup::exact_entries(&path, std::iter::empty()).map_err(|_| BUSY)?;
            }
            "logs" => {
                let _dir = merge_backup::open_checked(&path, true, false).map_err(|_| BUSY)?;
                merge_backup::exact_entries(&path, ["HEAD"].into_iter()).map_err(|_| BUSY)?;
                merge_backup::open_checked(&path.join("HEAD"), false, false).map_err(|_| BUSY)?;
            }
            _ => return Err(BUSY.into()),
        }
    }
    Ok(())
}

/// 仅接受索引第零阶段的普通文件。ls-files -v 中小写表示假定不变，S 表示跳过工作树，
/// 两者都可能掩盖本地改动。使用 NUL 区分记录，不把文件名中的空白当作分隔符。
fn tracked(index: &[u8]) -> Result<BTreeSet<&str>, String> {
    /// 模式、阶段、文件名编码和隐藏位必须全部能确认。
    const HIDDEN: &str = "目标含冲突、隐藏索引标记、链接或子模块，不能安全移除。";
    let mut names = BTreeSet::new();
    for row in std::str::from_utf8(index)
        .map_err(|_| HIDDEN)?
        .split_terminator('\0')
    {
        let (mode, path) = row.split_once('\t').ok_or(HIDDEN)?;
        if !(mode.starts_with("H 100644 ") || mode.starts_with("H 100755 "))
            || !mode.ends_with(" 0")
            || !names.insert(path)
        {
            return Err(HIDDEN.into());
        }
        validate_path(path)?;
    }
    if cfg!(windows) {
        advance_guard::protect_target_paths(names.iter().copied().collect()).map_err(|_| HIDDEN)?;
    }
    Ok(names)
}

/// 读取一次 NUL 分隔的完整清单。后续复查核对相同的原始索引身份与摘要，
/// 最终磁盘遍历复用这份清单，不再启动一次 Git 索引查询。
pub(super) fn index(target: &Location) -> Result<Vec<u8>, String> {
    if tracking::line(
        &target.root,
        &["config", "--bool", "--get", "core.sparseCheckout"],
    )?
    .as_deref()
        == Some("true")
    {
        return Err("稀疏检出的工作树需要先在终端核对。".into());
    }
    let mut cmd = git_command(&target.root);
    cmd.args(["ls-files", "--cached", "--stage", "-v", "-z", "--"]);
    bounded(cmd, STATUS_LIMIT, "目标工作树索引")
}

/// 不沿未登记目录向下探测。每个普通目录在索引中必须至少有一个后代，
/// 每个普通文件必须恰好匹配一条记录；只有根下已经核对过的 .git 是管理入口。
pub(super) fn check(target: &Location, index: &[u8]) -> Result<(), String> {
    administration(&target.git_dir)?;
    let mut names = tracked(index)?;
    let mut pending = vec![String::new()];
    while let Some(prefix) = pending.pop() {
        let dir = target.root.join(prefix.trim_end_matches('/'));
        let _dir = merge_backup::open_checked(&dir, true, false).map_err(|_| DIRTY)?;
        for item in fs::read_dir(&dir).map_err(|_| DIRTY)? {
            let entry = item.map_err(|_| DIRTY)?;
            let raw = entry.file_name();
            let name = raw.to_str().ok_or(DIRTY)?;
            if prefix.is_empty() && name == ".git" {
                continue;
            }
            let relative = format!("{prefix}{name}");
            validate_path(&relative).map_err(|_| DIRTY)?;
            let meta = fs::symlink_metadata(entry.path()).map_err(|_| DIRTY)?;
            if is_link(&meta) {
                return Err("目标工作树含链接或目录联接，请先核对。".into());
            }
            if meta.is_dir() {
                let next = format!("{relative}/");
                if !names
                    .range(next.as_str()..)
                    .next()
                    .is_some_and(|p| p.starts_with(&next))
                {
                    return Err(DIRTY.into());
                }
                pending.push(next);
            } else if meta.is_file() && names.remove(relative.as_str()) {
                merge_backup::open_checked(&entry.path(), false, false).map_err(|_| DIRTY)?;
            } else {
                return Err(DIRTY.into());
            }
        }
    }
    if !names.is_empty() {
        return Err(DIRTY.into());
    }
    Ok(())
}

/// 将移除视为从固定提交到空树的全量删除，复用快进的批量内容核对，绕开 Git
/// 的索引时间戳缓存。空树标识由本机按对象格式计算，不写对象库，也不借助远端。
pub(super) fn content(root: &Path, oid: &str) -> Result<(), String> {
    let empty = tracking::line(root, &["hash-object", "-t", "tree", "--stdin"])?.ok_or(STALE)?;
    // 反向检查提交中的每个 blob 确实在本机可用。否则即使磁盘文件可算出
    // 一致的对象标识，它仍可能是本机唯一副本，不能移除。
    advance_content::check(root, &empty, oid)
        .map_err(|_| "目标提交的本地对象缺失或无法读取，请先检查仓库完整性。")?;
    advance_content::check(root, oid, &empty).map_err(|_| DIRTY)?;
    let mut command = git_command(root);
    command.args([
        "--no-replace-objects",
        "diff-index",
        "--cached",
        "--quiet",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        oid,
        "--",
    ]);
    if !crate::git::write::execute(command, None).is_ok_and(|warning| warning.is_empty()) {
        return Err(UNSAFE.into());
    }
    Ok(())
}
