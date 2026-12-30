//! 仅复核快进要覆盖的普通文件与检出所需的目标对象。预览和持锁执行前均须重新读取，不复用状态缓存。

use super::{
    bounded, git_command, ordinary_file, run_with_input, validate_oid, validate_path, Worktree,
    STATUS_LIMIT,
};
use std::{path::Path, process::Command};

/// 原始差异必须完整且使用当前仓库的全长对象标识，不能在路径与对象失去对应关系后继续快进。
const INVALID_DIFF: &str = "无法核对快进涉及的文件对象，请检查本地仓库并刷新。";
/// 文件缺失、对象类型错误或本机无法读取目标对象时，阻止 Git 在检出中途才发现问题。
const UNAVAILABLE: &str = "快进目标的本地文件对象缺失或无效，请重新获取上游或检查仓库完整性。";
/// 只在 Git 能够独立完成内置转换时核对磁盘内容，不向界面转发过滤器命令或路径以外的诊断。
const UNSAFE_CONTENT: &str =
    "无法安全核对快进涉及的本地文件，请检查文件读取权限、Git 属性和外部内容过滤器。";

/// 原始差异中的单侧文件记录。借用同一个有界输出，同时保留完整标识与未经转义的相对路径。
struct Blob<'a> {
    /// 从仓库根目录起的路径，包含空格、引号或换行时也按原字面值处理。
    path: &'a str,
    /// 当前记录在旧树或目标树中的完整 blob 标识，不接受缩写、引用或动态表达式。
    oid: &'a str,
}

/// 各组分别批量查询，避免按文件启动 Git，也避免用普通文件的入库规则转换链接文本。
#[derive(Default)]
struct Changes<'a> {
    /// 旧树中的普通文件和可执行文件，按路径套用 Git 内置入库规则。
    tracked: Vec<Blob<'a>>,
    /// 禁用符号链接时以普通文件检出的链接文本，必须与旧树逐字节一致。
    link_files: Vec<Blob<'a>>,
    /// 本次检出需要的本机 blob，包括普通文件、可执行文件与新链接文本。
    targets: Vec<Blob<'a>>,
}

/// 从两个端点的净变化中分别收集旧树普通文件、目标树待检出对象。禁用改名检测后，改名拆为删除和新增。
/// 删除没有目标对象，子模块记录的是另一仓库的提交。目标符号链接的链接文本仍需本地 blob。
fn parse_changes(raw: &[u8], oid_len: usize) -> Result<Changes<'_>, String> {
    visit_changes(raw, oid_len, |_, _, _| Ok(()))
}

/// 同步访问已核实的路径和两侧模式，让模拟合并直接使用同一份原始差异核对覆盖风险。
fn visit_changes<'a>(
    raw: &'a [u8],
    oid_len: usize,
    mut visit: impl FnMut(&'a str, &str, &str) -> Result<(), String>,
) -> Result<Changes<'a>, String> {
    if !raw.is_empty() && !raw.ends_with(&[0]) {
        return Err(INVALID_DIFF.into());
    }
    let text = std::str::from_utf8(raw).map_err(|_| INVALID_DIFF)?;
    let mut fields = text.split_terminator('\0');
    let mut changes = Changes::default();
    while let Some(header) = fields.next() {
        let path = fields.next().ok_or(INVALID_DIFF)?;
        validate_path(path)?;
        let mut parts = header.strip_prefix(':').ok_or(INVALID_DIFF)?.split(' ');
        let old_mode = parts.next().ok_or(INVALID_DIFF)?;
        let new_mode = parts.next().ok_or(INVALID_DIFF)?;
        let old = parts.next().ok_or(INVALID_DIFF)?;
        let new = parts.next().ok_or(INVALID_DIFF)?;
        let status = parts.next().ok_or(INVALID_DIFF)?;
        if parts.next().is_some()
            || !matches!(
                (status, old_mode == "000000", new_mode == "000000"),
                ("A", true, false) | ("D", false, true) | ("M" | "T", false, false)
            )
        {
            return Err(INVALID_DIFF.into());
        }
        for (mode, oid) in [(old_mode, old), (new_mode, new)] {
            if !matches!(mode, "000000" | "100644" | "100755" | "120000" | "160000")
                || oid.len() != oid_len
                || validate_oid(oid).is_err()
                || (mode == "000000") != oid.bytes().all(|b| b == b'0')
            {
                return Err(INVALID_DIFF.into());
            }
        }
        visit(path, old_mode, new_mode)?;
        match old_mode {
            "100644" | "100755" => changes.tracked.push(Blob { path, oid: old }),
            "120000" => changes.link_files.push(Blob { path, oid: old }),
            _ => {}
        }
        if !matches!(new_mode, "000000" | "160000") {
            changes.targets.push(Blob { path, oid: new });
        }
    }
    Ok(changes)
}

/// 批量请求统一走标准输入，复用并行读写管道。退出失败、输出截断或记录缺少结束符均不能放行。
fn batch(mut command: Command, input: Vec<u8>, reason: &str) -> Result<String, String> {
    let result = run_with_input(&mut command, STATUS_LIMIT, Some(input)).map_err(|_| reason)?;
    if !result.status.success()
        || result.stdout.len() > STATUS_LIMIT
        || !result.stdout.ends_with(b"\n")
    {
        return Err(reason.into());
    }
    String::from_utf8(result.stdout).map_err(|_| reason.into())
}

/// 只读取对象标识和类型，不解压所有目标文件正文。Git 对缺失对象也会成功退出，故须逐行核对响应。
fn check_targets(mut command: Command, targets: &[Blob<'_>]) -> Result<(), String> {
    if targets.is_empty() {
        return Ok(());
    }
    command.args([
        "--no-replace-objects",
        "cat-file",
        "--batch-check=%(objectname) %(objecttype)",
        "--buffer",
    ]);
    let mut input = Vec::new();
    for blob in targets {
        input.extend_from_slice(blob.oid.as_bytes());
        input.push(b'\n');
    }
    let output = batch(command, input, UNAVAILABLE)?;
    let mut rows = output.lines();
    for blob in targets {
        if rows.next().and_then(|row| row.strip_suffix(" blob")) != Some(blob.oid) {
            return Err(format!("{UNAVAILABLE} 涉及路径：{}", blob.path));
        }
    }
    if rows.next().is_some() {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

/// hash-object 的路径流按行读取并支持 Git 的 C 风格引号。始终加引号，避免行首引号或换行拆分记录。
/// 逐字节原样保留 UTF-8，不通过 shell 传递，也不受 Windows 命令行总长度限制。
fn append_path(input: &mut Vec<u8>, path: &str) {
    input.push(b'"');
    for byte in path.bytes() {
        match byte {
            b'\\' => input.extend_from_slice(b"\\\\"),
            b'"' => input.extend_from_slice(b"\\\""),
            b'\n' => input.extend_from_slice(b"\\n"),
            b'\r' => input.extend_from_slice(b"\\r"),
            b'\t' => input.extend_from_slice(b"\\t"),
            _ => input.push(byte),
        }
    }
    input.extend_from_slice(b"\"\n");
}

/// 不依赖索引记录的时间或大小，按原顺序逐项比较磁盘内容与旧树标识。命令不带 -w，不写入对象库。
fn check_hashes(command: Command, tracked: &[Blob<'_>]) -> Result<(), String> {
    let mut input = Vec::new();
    for blob in tracked {
        append_path(&mut input, blob.path);
    }
    let output = batch(command, input, UNSAFE_CONTENT)?;
    let mut rows = output.lines();
    for blob in tracked {
        let actual = rows.next().ok_or(UNSAFE_CONTENT)?;
        validate_oid(actual).map_err(|_| UNSAFE_CONTENT)?;
        if actual != blob.oid {
            return Err(format!(
                "快进会覆盖本地文件的实际改动，请先备份或提交：{}",
                blob.path
            ));
        }
    }
    if rows.next().is_some() {
        return Err(UNSAFE_CONTENT.into());
    }
    Ok(())
}

/// 普通文件按路径应用 CRLF、ident 和编码等内置转换，与只读状态查询共用外部过滤器禁用项。
/// core.symlinks=false 时，特殊模式的链接也能以普通文件落盘。仅对这些占位文件关闭所有转换。
fn check_worktree(root: &Path, changes: &Changes<'_>) -> Result<(), String> {
    if !changes.tracked.is_empty() {
        let filter_options = Worktree::filter_options(root).map_err(|_| UNSAFE_CONTENT)?;
        // -c 按第一个等号拆分。若驱动名称本身含等号，不能保证禁用项会准确覆盖该驱动。
        if filter_options
            .iter()
            .any(|option| option.matches('=').count() != 1)
        {
            return Err(UNSAFE_CONTENT.into());
        }
        let tree = Worktree {
            root: root.to_owned(),
            filter_options,
        };
        let cmd = tree.command(&["--no-replace-objects", "hash-object", "--stdin-paths"]);
        check_hashes(cmd, &changes.tracked)?;
    }
    if !changes.link_files.is_empty() {
        for blob in &changes.link_files {
            if ordinary_file(root, blob.path)?.is_none() {
                return Err(format!(
                    "快进涉及链接或特殊文件，无法安全读取：{}",
                    blob.path
                ));
            }
        }
        let mut cmd = git_command(root);
        cmd.args([
            "--no-replace-objects",
            "hash-object",
            "--no-filters",
            "--stdin-paths",
        ]);
        check_hashes(cmd, &changes.link_files)?;
    }
    Ok(())
}

/// 在调用方拒绝暂存内容、非常规路径和隐藏索引标记后调用。仅检查给定两个完整提交间会变化的文件。
/// 每轮重新核对本机对象和工作树，不使用替换对象、不按需下载，任何一项无法确认都返回中文阻止原因。
pub(super) fn check(root: &Path, head: &str, target: &str) -> Result<(), String> {
    validate_oid(head)?;
    validate_oid(target)?;
    if head.len() != target.len() {
        return Err(INVALID_DIFF.into());
    }
    let raw = raw_changes(git_command(root), head, target)?;
    let changes = parse_changes(&raw, head.len())?;
    check_targets(git_command(root), &changes.targets)?;
    check_worktree(root, &changes)
}

/// 只比较起点和最终树，重命名按增删拆分，保留完整对象标识和原始路径。
fn raw_changes(mut command: Command, head: &str, target: &str) -> Result<Vec<u8>, String> {
    command.args([
        "--no-replace-objects",
        "diff-tree",
        "-r",
        "--no-commit-id",
        "--raw",
        "-z",
        "--no-abbrev",
        "--no-renames",
        "--no-relative",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        head,
        target,
        "--",
    ]);
    bounded(command, STATUS_LIMIT, "文件对象清单").map_err(|_| INVALID_DIFF.into())
}

/// 只读重建合并前的路径和缺失状态。检出后磁盘可以不同，不能复用检出前的覆盖检查。
pub(super) fn recovery_paths(
    root: &Path,
    head: &str,
    commit: &str,
) -> Result<Vec<(String, bool)>, String> {
    let raw = raw_changes(super::git_command(root), head, commit)?;
    let mut paths = Vec::new();
    visit_changes(&raw, head.len(), |path, old, new| {
        if [old, new]
            .iter()
            .any(|mode| matches!(*mode, "120000" | "160000"))
        {
            return Err(INVALID_DIFF.into());
        }
        paths.push((path.to_owned(), old == "000000"));
        Ok(())
    })?;
    Ok(paths)
}

/// 从隔离仓读取合并树及对象，从真实工作树读取被影响的文件。所有路径都检查后才允许裁剪展示清单。
pub(super) fn merged_paths(
    root: &Path,
    head: &str,
    target: &str,
    command: impl Fn() -> Command,
) -> Result<Vec<String>, String> {
    let raw = raw_changes(command(), head, target)?;
    let mut paths = Vec::new();
    let mut incoming = Vec::new();
    let changes = visit_changes(&raw, head.len(), |path, old, new| {
        if [old, new]
            .iter()
            .any(|mode| matches!(*mode, "120000" | "160000"))
        {
            return Err("预计变更涉及链接或子模块，请在终端核对。".into());
        }
        super::advance_guard::protect_path(root, path, old == "000000")
            .map_err(|_| "预计变更可能覆盖已有文件、目录或链接（含被忽略的文件），请先核对。")?;
        if cfg!(windows) && new != "000000" {
            incoming.push(path);
        }
        paths.push(path.to_owned());
        Ok(())
    })?;
    super::advance_guard::protect_target_paths(incoming)
        .map_err(|_| "预计变更在 Windows 上存在大小写重名或文件与目录冲突。")?;
    check_targets(command(), &changes.targets).map_err(|_| "合并树中的文件对象不完整。")?;
    check_worktree(root, &changes).map_err(|_| "预计变更涉及的本地文件已修改或无法核对。")?;
    Ok(paths)
}

#[cfg(test)]
#[path = "git_advance_content_tests.rs"]
mod tests;
