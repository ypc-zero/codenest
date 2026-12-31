//! 读取系统 Git 创建的搁置。工作树写入令牌绑定 HEAD 与索引，另用完整日志绑定共享栈。

use super::{
    config::Location,
    merge_backup, repository, tracking, validate_oid,
    write::{checked_snapshot, execute, WriteGuard},
    METADATA_LIMIT,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::Path;

#[path = "git_stash/guard.rs"]
mod guard;
#[path = "git_stash/remove.rs"]
mod remove;

/// 工作台读取的完整搁置列表，最新记录排在最前面。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StashList {
    /// 绑定本次工作树和整份有序日志，任一记录变化后都要重新确认。
    pub token: String,
    /// 包括命令行及其他客户端创建的记录，不按分支、标题或客户端标记筛选。
    pub entries: Vec<Entry>,
}

/// 一次搁置记录。一个对象可能通过 stash store 多次入栈，不能只按对象查找。
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Git 实际返回的 refs/stash@{n} 中的 n，不使用筛选后的行号。
    pub index: u32,
    /// 原始提交的完整小写 SHA-1 或 SHA-256，不跟随替换对象。
    pub oid: String,
    /// 本次入栈的日志说明，可能不同于提交标题。
    pub subject: String,
    /// 搁置提交时间，采用带时区的严格 ISO 8601 格式。
    pub date: String,
}

/// 日志受损、读取被截断或引用不匹配时拒绝返回可供写入的部分清单。
const INVALID: &str = "无法完整核对搁置日志与引用，请检查本地仓库。";
/// 旧确认不得自动换算成另一个序号，哪怕同一对象仍能在栈中找到。
const STALE: &str = "搁置列表、序号或对象已变化，请刷新后重新核对。";
/// 普通文件引用后端在各工作树之间共享这份日志。
const LOG: &str = "logs/refs/stash";

/// 严格按 NUL 分隔符解析，拒绝 Git 跳过缺失对象后留下的序号空洞。
fn parse(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    if !bytes.is_empty() && !bytes.ends_with(&[0]) {
        return Err(INVALID.into());
    }
    let mut entries = Vec::new();
    let mut fields = bytes
        .split_inclusive(|b| *b == 0)
        .map(|v| &v[..v.len() - 1]);
    while let Some(selector) = fields.next() {
        let index = u32::try_from(entries.len()).map_err(|_| INVALID)?;
        if selector != format!("refs/stash@{{{index}}}").as_bytes() {
            return Err(INVALID.into());
        }
        let oid = std::str::from_utf8(fields.next().ok_or(INVALID)?).map_err(|_| INVALID)?;
        validate_oid(oid)?;
        let date = std::str::from_utf8(fields.next().ok_or(INVALID)?).map_err(|_| INVALID)?;
        let subject = String::from_utf8_lossy(fields.next().ok_or(INVALID)?);
        entries.push(Entry {
            index,
            oid: oid.into(),
            subject: subject.into_owned(),
            date: date.into(),
        });
    }
    Ok(entries)
}

/// 使用 Git 解析日志。普通文件后端额外核对原始行数，绑定相同对象、说明但入栈时间不同的记录。
/// 不能把损坏的引用、符号别名或被 Git 略过的日志记录误当成空列表。
fn read(location: &Location) -> Result<StashList, String> {
    let root = &location.root;
    if tracking::query(root, &["symbolic-ref", "-q", "--no-recurse", "refs/stash"])?.is_some() {
        return Err(INVALID.into());
    }
    let tip = tracking::line(root, &["rev-parse", "--verify", "-q", "refs/stash"])?;
    let bytes = tracking::query(
        root,
        &[
            "stash",
            "list",
            "-z",
            "--no-patch",
            "--no-notes",
            "--no-show-signature",
            "--format=%gD%x00%H%x00%cI%x00%gs",
        ],
    )?
    .ok_or(INVALID)?;
    let entries = parse(&bytes)?;
    if entries.first().map(|entry| &entry.oid) != tip.as_ref() {
        return Err(INVALID.into());
    }
    let mut digest = Sha256::new();
    for path in [root, &location.git_dir, &location.common] {
        digest.update(path.as_os_str().as_encoded_bytes());
        digest.update([0]);
    }
    digest.update(bytes);
    if let Some(raw) =
        merge_backup::original(&location.common, LOG, METADATA_LIMIT).map_err(|_| INVALID)?
    {
        if !raw.ends_with(b"\n") || raw.iter().filter(|&&b| b == b'\n').count() != entries.len() {
            return Err(INVALID.into());
        }
        digest.update(raw);
    }
    Ok(StashList {
        token: format!("{:x}", digest.finalize()),
        entries,
    })
}

/// 从项目所属的真实工作树读取共享搁置，返回前核对改动页使用的写入令牌。
pub fn list(project: &Path, expected: &str) -> Result<StashList, String> {
    let location = Location::discover(project)?;
    let result = read(&location)?;
    let snapshot = checked_snapshot(project, expected)?;
    if Path::new(&snapshot.root) != location.root {
        return Err(STALE.into());
    }
    Ok(result)
}

/// 同时匹配栈版本、原始序号和完整对象。详情与写操作使用完全相同的确认规则。
fn confirmed(location: &Location, token: &str, index: u32, oid: &str) -> Result<StashList, String> {
    validate_oid(oid)?;
    let current = read(location)?;
    if current.token != token
        || !current
            .entries
            .get(index as usize)
            .is_some_and(|entry| entry.index == index && entry.oid == oid)
    {
        return Err(STALE.into());
    }
    Ok(current)
}

/// 供详情查询在读取文件或补丁前后调用。只接收已定位的工作树根，不隐式切换到另一仓库。
pub(super) fn verify(root: &Path, token: &str, index: u32, oid: &str) -> Result<(), String> {
    let location = Location::discover(root)?;
    // Windows 临时目录可能使用 8.3 短名，而 Git 返回完整路径。仅当两端实际根目录
    // 完全一致才接受这种拼写差异，仍使用 Git 发现的工作树和管理目录核对列表令牌。
    if location.root != root
        && location.root.canonicalize().map_err(|_| STALE)?
            != root.canonicalize().map_err(|_| STALE)?
    {
        return Err(STALE.into());
    }
    confirmed(&location, token, index, oid).map(|_| ())
}

/// 两种删除意图都要求能复核原始日志，且引用存储路径不能通过链接指向其他仓库。
fn deletable(location: &Location) -> Result<(), String> {
    merge_backup::original(&location.common, "refs/stash", 128).map_err(|_| INVALID)?;
    remove::original(&location.common)?;
    Ok(())
}

/// 只删除用户确认的那一次入栈，不触碰工作树。现存的普通本地修改不阻止单删。
pub fn drop_entry(
    project: &Path,
    expected: &str,
    token: &str,
    index: u32,
    oid: &str,
) -> Result<Option<String>, String> {
    let location = Location::discover(project)?;
    let _guard = WriteGuard::repository(&location.common)?;
    guard::snapshot(project, &location, expected)?;
    deletable(&location)?;
    remove::one(project, &location, expected, token, index, oid)
}

/// 从干净工作树按固定提交执行原生 apply，只有已确认成功才允许独立复查后删除。
/// 发生冲突或部分写入时保留索引各阶段和工作树现场，绝不自动重试、重置或清理文件。
pub fn apply(
    project: &Path,
    expected: &str,
    token: &str,
    index: u32,
    oid: &str,
    drop_after: bool,
    restore_index: bool,
) -> Result<Option<String>, String> {
    let location = Location::discover(project)?;
    let _guard = WriteGuard::repository(&location.common)?;
    let root = &location.root;
    let before = guard::snapshot(project, &location, expected)?;
    confirmed(&location, token, index, oid)?;
    if drop_after {
        deletable(&location)?;
    }
    let mut cmd = guard::command(root)?;
    cmd.args(["stash", "apply", "--quiet"]);
    if restore_index {
        cmd.arg("--index");
    }
    cmd.arg(oid);
    guard::files(project, &location, &before, oid, restore_index)?;
    let current = guard::snapshot(project, &location, expected)?;
    if !current.changes.is_empty() {
        return Err("工作树已变化，请先处理本地改动。".into());
    }
    verify(root, token, index, oid)?;

    let result = execute(cmd, None);
    let after = repository(root);
    if let Ok(repo) = &after {
        if repo.changes.iter().any(|item| item.status == 'U')
            && guard::absent(&location.git_dir.join("MERGE_HEAD"))
            && repo.head_oid == before.head_oid
            && repo.branch == before.branch
        {
            // 仅本次真实应用失败、从干净索引进入冲突时登记。外部已有的 U 项维持只读。
            if result.is_err() {
                super::stash_resolve::remember(repo);
            }
            return Err(
                "应用搁置发生冲突，原搁置记录已保留。请在改动页处理冲突，不要重复应用。".into(),
            );
        }
    }
    let message = result.map_err(|e| {
        format!(
        "搁置未能完整应用，原记录已保留，部分文件可能已经写入。请先在改动页核对，不要重复应用。{e}"
    )
    })?;
    let warning = "搁置已应用，但工作树或搁置列表已变化，未执行删除。请刷新核对，不要重复应用。";
    let Ok(repo) = after else {
        return Ok(Some(warning.into()));
    };
    if repo.head_oid != before.head_oid
        || repo.branch != before.branch
        || repo.merge_state.is_some()
        || verify(root, token, index, oid).is_err()
    {
        return Ok(Some(warning.into()));
    }
    if !message.is_empty() {
        return Ok(Some(format!(
            "搁置已应用，Git 返回提示，原记录已保留。请先核对改动。{message}"
        )));
    }
    if drop_after {
        return match remove::one(project, &location, &repo.write_token, token, index, oid) {
            Ok(None) => Ok(None),
            Ok(Some(reason)) | Err(reason) => Ok(Some(format!(
                "搁置已应用，删除未能确认，请刷新核对，不要重复应用。原搁置对象：{oid}。{reason}"
            ))),
        };
    }
    Ok(None)
}

#[cfg(test)]
#[path = "git_stash_tests.rs"]
mod tests;
