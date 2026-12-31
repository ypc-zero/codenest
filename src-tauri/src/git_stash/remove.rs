//! 单条删除。Git 的 stash drop 只接受可移动的序号，无法同时断言整份日志的旧值。
//! 因此只在隔离仓按序号重写日志，真实仓在 Git 引用事务持锁期间复查及安装结果。

use super::{confirmed, guard, read, Location, StashList, INVALID, LOG, STALE};
use crate::git::{
    branches, merge_backup, transport, write::checked_snapshot, write::execute, METADATA_LIMIT,
};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::Stdio,
};
use tempfile::NamedTempFile;

/// 持锁前的任何准备失败都不允许退回按序号直接 drop。
const LOCKED: &str = "无法锁定或核对搁置引用，请刷新并检查其他 Git 操作。";
/// 日志与栈顶是两个文件，若只写完一部分，必须明确要求用户保全现场。
const PARTIAL: &str = "搁置删除结果无法确认，请刷新并核对原记录，切勿重复操作。";
/// 普通引用后端的栈顶，可能只有 packed-refs 条目而没有此文件。
const REF: &str = "refs/stash";

/// 使用与原件相同的文件系统准备写入结果。失败时只由临时文件所有者清理自己的文件。
fn stage(common: &Path, bytes: &[u8]) -> Result<NamedTempFile, String> {
    let mut file = tempfile::Builder::new()
        .prefix("codenest-stash-")
        .tempfile_in(common)
        .map_err(|_| LOCKED)?;
    file.write_all(bytes)
        .and_then(|_| file.as_file().sync_all())
        .map_err(|_| LOCKED)?;
    Ok(file)
}

/// 已确认删除一项后的文件。仅删除最后一条记录时由 Git 自己删除引用和日志。
struct Draft {
    /// 原始日志，用于持锁后的逐字节比对，不允许其他写入混入本次删除。
    before: Vec<u8>,
    /// Git 在隔离仓中生成的完整日志。
    log: NamedTempFile,
    /// 只有栈顶改变才需要安装新的松散引用。
    tip: Option<NamedTempFile>,
}

impl Draft {
    /// 在私有裸仓调用 Git 与 stash drop 相同的 reflog 参数。原仓只提供只读对象。
    /// 除因 --rewrite 调整的前驱对象以外，其余行必须原样保留，含同一 OID 的其他入栈记录。
    fn prepare(location: &Location, stack: &StashList, index: usize) -> Result<Self, String> {
        let common = &location.common;
        let before = original(common)?;
        let sandbox = transport::Sandbox::simulation(&location.root)?;
        let dir = sandbox.directory();
        let tip = &stack.entries[0].oid;
        fs::create_dir_all(dir.join("logs/refs")).map_err(|_| LOCKED)?;
        fs::write(dir.join(LOG), &before).map_err(|_| LOCKED)?;
        fs::write(dir.join(REF), format!("{tip}\n")).map_err(|_| LOCKED)?;
        let mut cmd = transport::isolated(dir);
        cmd.args([
            "reflog",
            "delete",
            "--rewrite",
            "--updateref",
            &format!("refs/stash@{{{index}}}"),
        ]);
        execute(cmd, None).map_err(|_| INVALID)?;
        let log = original(dir)?;
        let new_tip = &stack.entries[usize::from(index == 0)].oid;
        let raw_tip = fs::read(dir.join(REF)).map_err(|_| INVALID)?;
        let skip = stack.entries.len() - 1 - index;
        let kept = before
            .split_inclusive(|&b| b == b'\n')
            .enumerate()
            .filter(|(n, _)| *n != skip)
            .map(|(_, row)| row.get(tip.len()..));
        if raw_tip != format!("{new_tip}\n").as_bytes()
            || !kept.eq(log
                .split_inclusive(|&b| b == b'\n')
                .map(|row| row.get(tip.len()..)))
        {
            return Err(INVALID.into());
        }
        Ok(Self {
            before,
            log: stage(common, &log)?,
            tip: (tip != new_tip)
                .then(|| stage(common, &raw_tip))
                .transpose()?,
        })
    }

    /// 仿照 Git 文件引用后端的顺序，先安装日志，再安装栈顶。若第二步失败，原栈顶仍在，
    /// 同时留下原始日志供人工恢复，禁止自动回滚覆盖外部操作。
    fn install(self, common: &Path) -> Result<(), String> {
        if original(common)? != self.before || !guard::absent(&common.join("logs/refs/stash.lock"))
        {
            return Err(STALE.into());
        }
        let backup = stage(common, &self.before)?;
        self.log.persist(common.join(LOG)).map_err(|_| LOCKED)?;
        if self
            .tip
            .is_some_and(|tip| tip.persist(common.join(REF)).is_err())
        {
            let (_, path) = backup.keep().map_err(|_| PARTIAL)?;
            return Err(format!("{PARTIAL}原始搁置日志保存在：{}", path.display()));
        }
        Ok(())
    }
}

/// 不猜测其他引用后端的布局，缺少常规日志时仅开放浏览和保留原记录的应用。
pub(super) fn original(common: &Path) -> Result<Vec<u8>, String> {
    merge_backup::original(common, LOG, METADATA_LIMIT)
        .map_err(|_| INVALID)?
        .ok_or_else(|| "当前搁置没有可安全复核的文件日志，请在终端核对删除。".into())
}

/// 让 Git 获取真实引用锁，明确开始事务使输入断开时默认中止。最后一条用带旧值的 delete，
/// 其余用 verify 只占用锁，避免 update-ref 为新栈顶再追加一条不存在的入栈记录。
fn locked(
    location: &Location,
    tip: &str,
    last: bool,
    publish: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let mut cmd = guard::command(&location.root)?;
    let mut child = cmd
        .args(["update-ref", "--stdin", "--no-deref"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| LOCKED)?;
    let mut input = child.stdin.take().expect("已请求引用事务输入");
    let mut output = child.stdout.take().expect("已请求引用事务输出");
    let action = if last { "delete" } else { "verify" };
    let mut reply = [0; b"start: ok\nprepare: ok\n".len()];
    let prepared = writeln!(input, "start\n{action} refs/stash {tip}\nprepare").is_ok()
        && output.read_exact(&mut reply).is_ok()
        && &reply == b"start: ok\nprepare: ok\n"
        && location.common.join("refs/stash.lock").is_file();
    let result = if prepared {
        publish()
    } else {
        Err(LOCKED.into())
    };
    let mut commit = [0; b"commit: ok\n".len()];
    let done = if result.is_ok() {
        input.write_all(b"commit\n").is_ok()
            && output.read_exact(&mut commit).is_ok()
            && &commit == b"commit: ok\n"
    } else {
        let _ = input.write_all(b"abort\n");
        false
    };
    drop(input);
    let status = child.wait();
    result?;
    if !done || !status.is_ok_and(|s| s.success()) {
        return Err(PARTIAL.into());
    }
    Ok(())
}

/// 两个入口共用删除路径。确认后准备、持锁复查、写完比较剩余列表，任何一步失败都不再尝试删除。
pub(super) fn one(
    project: &Path,
    location: &Location,
    expected: &str,
    token: &str,
    index: u32,
    oid: &str,
) -> Result<Option<String>, String> {
    let stack = confirmed(location, token, index, oid)?;
    let tip = &stack.entries[0].oid;
    let last = stack.entries.len() == 1;
    let draft = (!last)
        .then(|| Draft::prepare(location, &stack, index as usize))
        .transpose()?;
    guard::snapshot(project, location, expected)?;
    locked(location, tip, last, || {
        let current = checked_snapshot(project, expected)?;
        if Location::discover(project)? != *location
            || current.merge_state.is_some()
            || branches::blocked_reason(&location.git_dir, &current)?.is_some()
            || !guard::absent(&location.common.join("logs/refs/stash.lock"))
            || !guard::absent(&location.git_dir.join("MERGE_AUTOSTASH"))
        {
            return Err(STALE.into());
        }
        location.verify_checkout(&location.root, &location.git_dir)?;
        super::deletable(location)?;
        confirmed(location, token, index, oid)?;
        if let Some(draft) = draft {
            draft.install(&location.common)?;
        }
        Ok(())
    })?;
    let mut kept = stack.entries;
    kept.remove(index as usize);
    for (i, entry) in kept.iter_mut().enumerate() {
        entry.index = i as u32;
    }
    if !read(location).is_ok_and(|after| after.entries == kept)
        || checked_snapshot(project, expected).is_err()
    {
        return Ok(Some(format!("{PARTIAL}原搁置对象：{oid}")));
    }
    Ok(None)
}
