//! 搁置写入的前置条件。工作树状态只属于当前检出，搁置引用与日志由同仓库的工作树共享。

use super::{Location, INVALID, STALE};
use crate::git::{
    advance_content, advance_guard, bounded, branches, git_command, merge_backup, tracking,
    validate_oid, write::checked_snapshot, GitRepository, Worktree, ERROR_LIMIT, STATUS_LIMIT,
};
use std::{fs, io, path::Path, process::Command};

/// 只接受已知的普通文件模式，链接、子模块或隐藏索引状态不能依赖普通 status 判定安全。
const UNSAFE: &str = "无法安全应用搁置，请检查链接、子模块、稀疏检出、隐藏索引标记或外部合并驱动。";

/// 不跟随失效链接，权限错误也不能解释成路径不存在。
pub(super) fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// 在实际操作前核对项目归属与工作树快照。应用后索引允许变化，调用者传入重读后的令牌。
pub(super) fn snapshot(
    project: &Path,
    location: &Location,
    expected: &str,
) -> Result<GitRepository, String> {
    let repo = checked_snapshot(project, expected)?;
    if Location::discover(project)? != *location || Path::new(&repo.root) != location.root {
        return Err(STALE.into());
    }
    location.verify_checkout(&location.root, &location.git_dir)?;
    if let Some(reason) = branches::blocked_reason(&location.git_dir, &repo)? {
        return Err(reason);
    }
    if repo.merge_state.is_some() {
        return Err("请先在改动页核对进行中的 Git 操作。".into());
    }
    if repo.head_state == "branch" {
        advance_guard::protect_references(&location.root, &location.git_dir, &repo.branch)
            .map_err(|_| "无法确认当前分支或引用锁状态，请先刷新核对。")?;
    }
    for (dir, markers) in [
        (
            &location.common,
            &[
                "config.lock",
                "packed-refs.lock",
                "shallow.lock",
                "refs/stash.lock",
                "logs/refs/stash.lock",
                "reftable/tables.list.lock",
            ][..],
        ),
        (
            &location.git_dir,
            &[
                "config.worktree.lock",
                "HEAD.lock",
                "index.lock",
                "MERGE_HEAD.lock",
                "MERGE_AUTOSTASH",
                "AUTO_MERGE.lock",
                "reftable/tables.list.lock",
            ][..],
        ),
    ] {
        if markers.iter().any(|name| !absent(&dir.join(name))) {
            return Err("Git 锁或正在进行的操作阻止了搁置写入，请先核对仓库状态。".into());
        }
    }
    // HEAD 非常规地指向 refs/stash 时，删除栈顶会改变其他工作树的检出结果。
    let mut cmd = git_command(&location.root);
    cmd.args(["worktree", "list", "--porcelain", "-z"]);
    if bounded(cmd, STATUS_LIMIT, "关联工作树清单")?
        .split(|&b| b == 0)
        .any(|field| field.eq_ignore_ascii_case(b"branch refs/stash"))
    {
        return Err("有工作树的 HEAD 指向搁置引用，请先切换分支。".into());
    }
    Ok(repo)
}

/// 写入时不触发仓库钩子、外部过滤器、子模块递归、替换对象或自动冲突解决。
/// 显式关闭 stash.index，只有勾选恢复暂存区才由调用方传 --index。
pub(super) fn command(root: &Path) -> Result<Command, String> {
    let tree = Worktree::discover(root)?;
    if tree.root != root
        || tree
            .filter_options
            .iter()
            .any(|s| s.matches('=').count() != 1)
        || tracking::query(
            root,
            &[
                "config",
                "--name-only",
                "--get-regexp",
                r"^(hook\.|merge\..*\.driver$)",
            ],
        )?
        .is_some()
    {
        return Err(UNSAFE.into());
    }
    Ok(tree.command(&[
        "--no-replace-objects",
        "-c",
        if cfg!(windows) {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        },
        "-c",
        "stash.index=false",
        "-c",
        "rerere.enabled=false",
        "-c",
        "submodule.recurse=false",
    ]))
}

/// ls-files -v 能识别 assume-unchanged 和 skip-worktree。快照可能看不到这些标记下的真实改动。
fn index(root: &Path) -> Result<(), String> {
    let mut cmd = git_command(root);
    cmd.args(["ls-files", "--cached", "--stage", "-v", "-z", "--"]);
    let entries = bounded(cmd, STATUS_LIMIT, "搁置应用前的索引")?;
    if entries.split(|&b| b == 0).any(|line| {
        !line.is_empty() && !line.starts_with(b"H 100644 ") && !line.starts_with(b"H 100755 ")
    }) {
        return Err(UNSAFE.into());
    }
    Ok(())
}

/// 第三父提交是单独检出的未跟踪文件树，普通的工作树差异中完全没有这些路径。
/// 同名忽略文件、目录、链接和任一级父路径被占用时，在更改任何已跟踪文件前阻止整次应用。
fn untracked(root: &Path, parent: &str) -> Result<Vec<String>, String> {
    let mut cmd = git_command(root);
    cmd.args([
        "--no-replace-objects",
        "ls-tree",
        "--full-tree",
        "-r",
        "-z",
        parent,
        "--",
    ]);
    let bytes = bounded(cmd, STATUS_LIMIT, "搁置中的未跟踪文件")?;
    let text = std::str::from_utf8(&bytes).map_err(|_| INVALID)?;
    let mut paths = Vec::new();
    for record in text.split_terminator('\0') {
        let (meta, path) = record.split_once('\t').ok_or(INVALID)?;
        if !meta.starts_with("100644 blob ") && !meta.starts_with("100755 blob ") {
            return Err(UNSAFE.into());
        }
        advance_guard::protect_path(root, path, true).map_err(|_| {
            format!("搁置中的未跟踪文件可能覆盖现有文件、忽略项或目录，请先核对：{path}")
        })?;
        paths.push(path.to_owned());
    }
    Ok(paths)
}

/// 核对搁置树和可选索引树的覆盖范围。除 Git 状态以外，按真实路径重新计算本机旧文件的内容标识，
/// 即使文件时间戳没有变化也不能静默覆盖。每个父提交必须由固定的完整对象解析取得。
pub(super) fn files(
    project: &Path,
    location: &Location,
    repo: &GitRepository,
    oid: &str,
    restore_index: bool,
) -> Result<(), String> {
    let root = &location.root;
    let head = repo.head_oid.as_deref().ok_or(STALE)?;
    if !repo.changes.is_empty() {
        return Err("应用搁置需要干净的工作树，请先处理暂存、未暂存和未跟踪文件。".into());
    }
    index(root)?;
    let mut cmd = git_command(root);
    cmd.args([
        "--no-replace-objects",
        "rev-list",
        "--parents",
        "--max-count=1",
        oid,
        "--",
    ]);
    let bytes = bounded(cmd, ERROR_LIMIT, "搁置父提交")?;
    let parents: Vec<_> = std::str::from_utf8(&bytes)
        .map_err(|_| INVALID)?
        .split_whitespace()
        .collect();
    if !matches!(parents.len(), 3 | 4) || parents[0] != oid {
        return Err(INVALID.into());
    }
    for parent in &parents[1..] {
        validate_oid(parent)?;
    }
    let extra = if parents.len() == 4 {
        untracked(root, parents[3])?
    } else {
        Vec::new()
    };
    for target in std::iter::once(oid).chain(restore_index.then_some(parents[2])) {
        branches::protect_project_in(project, root, head, target, || {
            let mut cmd = git_command(root);
            cmd.arg("--no-replace-objects");
            cmd
        })?;
        let paths = advance_content::merged_paths(root, head, target, || git_command(root))?;
        merge_backup::validate_paths(paths.iter().chain(&extra).map(String::as_str).collect())
            .map_err(|_| "搁置路径存在冲突、特殊名称或超出保护范围。")?;
    }
    Ok(())
}
