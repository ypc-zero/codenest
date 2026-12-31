//! 只从已保存项目移除同仓库的另一棵干净工作树。预览与确认共用完整预检，
//! 不接收前端提供的管理目录，也不执行解锁、强制移除、清理过期登记或删除分支。

#[path = "git_worktree_remove/files.rs"]
mod files;
#[path = "git_worktree_remove/ownership.rs"]
mod ownership;

use super::{
    advance_guard, branches, clone_stage,
    config::Location,
    git_command, merge_state, tracking, validate_oid,
    write::{self, WriteGuard},
    GitRepository, Worktree,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path, process::Command};

/// 范围、引用、索引或管理目录已被更换。过期确认不能自动切换到新的目标。
const STALE: &str = "工作树、分支或暂存区已变化，请刷新列表后重新预览移除。";
/// 不接受猜测得到的路径或失效的登记，尤其不能让 Git 按路径尾部匹配另一棵树。
const UNSAFE: &str = "无法确认工作树根目录与管理目录的双向归属，请检查路径、链接和工作树登记。";
/// 文件系统权限异常、特殊文件和隐藏内容均不能等同于干净的工作树。
const DIRTY: &str = "目标工作树有未提交、未跟踪、被忽略的内容或无法核对的文件，请先备份并处理。";
/// Git 可能在未能删完工作目录时继续清理登记。应用不能按旧路径补删或自行恢复。
const PARTIAL: &str =
    "Git 移除可能仅部分完成，请保留现场，核对目标目录、工作树登记和分支后刷新。未自动重试或清理。";

/// 移除确认仅展示用户可以识别的目标。管理目录和文件指纹留在原生端。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 从关联工作树清单精确匹配的完整路径，保留空格和原始拼写。
    pub path: String,
    /// 本地分支短名。分离 HEAD 时为空，移除不会连带删除分支。
    pub branch: Option<String>,
    /// 目标 HEAD 解析得到的完整提交标识。
    pub oid: String,
    /// 同时绑定来源项目、两端目录身份、目标检出及索引的确认令牌。
    pub token: String,
}

/// 仅明确不存在才视为空闲。失效链接、权限错误和未知文件类型均按占用处理。
fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

/// 两端使用相同的冲突、操作和引用锁判断。当前项目的普通未暂存修改不会被本操作改写。
fn available(location: &Location, repo: &GitRepository) -> Result<(), String> {
    if Path::new(&repo.root) != location.root {
        return Err(STALE.into());
    }
    if let Some(reason) = branches::blocked_reason(&location.git_dir, repo)? {
        return Err(reason);
    }
    if repo.merge_state.is_some()
        || !merge_state::no_operation(&location.git_dir)
        || [
            "index.lock",
            "config.worktree.lock",
            "locked",
            "AUTO_MERGE",
            "BISECT_HEAD",
        ]
        .iter()
        .any(|name| !absent(&location.git_dir.join(name)))
        || [
            "config.lock",
            "packed-refs.lock",
            "shallow.lock",
            "reftable/tables.list.lock",
        ]
        .iter()
        .any(|name| !absent(&location.common.join(name)))
    {
        return Err("仓库或工作树已锁定，或有进行中的 Git 操作，请先核对。".into());
    }
    if repo.head_state == "branch" {
        advance_guard::protect_references(&location.root, &location.git_dir, &repo.branch)
            .map_err(|_| "无法确认分支引用和锁状态，请稍后刷新再试。")?;
    }
    Ok(())
}

/// 仅认可明确的本地直接引用。分离 HEAD 至少要被一个本地分支包含，
/// 避免移除后丢失只能通过该工作树 HEAD 或其日志定位的提交。
fn retained(root: &Path, branch: Option<&str>, oid: &str) -> Result<(), String> {
    let full = branch.map(|name| format!("refs/heads/{name}"));
    let mut args = vec![
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(symref)",
    ];
    if let Some(name) = &full {
        args.push(name);
    } else {
        args.extend(["--contains", oid, "refs/heads/"]);
    }
    let bytes = tracking::query(root, &args)?.ok_or(STALE)?;
    for row in std::str::from_utf8(&bytes).map_err(|_| STALE)?.lines() {
        let mut fields = row.split('\0');
        let name = fields.next().ok_or(STALE)?;
        let commit = fields.next().ok_or(STALE)?;
        validate_oid(commit)?;
        if fields.next() == Some("")
            && fields.next().is_none()
            && name.starts_with("refs/heads/")
            && full
                .as_ref()
                .is_none_or(|expected| expected == name && commit == oid)
        {
            return Ok(());
        }
    }
    Err("目标提交未由可确认的本地分支保留，请先核对或创建分支。".into())
}

/// 目标树的过滤器可能来自按路径启用的配置。Git 移除内部还会启动一次 status，
/// 从当前树执行时也要把针对目标树的禁用项传给子进程，并关闭外部钩子。
fn removal_command(current: &Location, target: &Location) -> Result<Command, String> {
    let filter_options = Worktree::filter_options(&target.root)?;
    if filter_options
        .iter()
        .any(|option| option.matches('=').count() != 1)
        || tracking::query(
            &target.root,
            &["config", "--name-only", "--get-regexp", r"^hook\."],
        )?
        .is_some()
    {
        return Err("无法安全禁用外部过滤器或钩子，请先核对 Git 配置。".into());
    }
    let tree = Worktree {
        root: current.root.clone(),
        filter_options,
    };
    let mut command = tree.command(&[
        "--no-replace-objects",
        "-c",
        if cfg!(windows) {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        },
        "-c",
        "submodule.recurse=false",
        "worktree",
        "remove",
        "--",
    ]);
    command.arg(&target.root);
    Ok(command)
}

/// 预览与持仓库锁的确认都从头定位。文件核对可能耗时，前后分别固定登记、目录及原始索引，
/// 不允许在校验旧文件时换入新的分支、管理目录或同名检出。确认阶段另做末次磁盘检查。
fn inspect(
    project: &Path,
    current: &Location,
    expected: &str,
    path: &str,
    confirmation: Option<&str>,
) -> Result<(Preview, Location, Command), String> {
    let target = ownership::target(project, current, path)?;
    let before = ownership::version(current, &target)?;
    let command = removal_command(current, &target)?;
    let index = files::index(&target)?;
    files::check(&target, &index)?;
    let snapshot = super::repository(&target.root)?;
    available(&target, &snapshot)?;
    if !snapshot.changes.is_empty() {
        return Err(DIRTY.into());
    }
    let oid = snapshot.head_oid.ok_or(STALE)?;
    validate_oid(&oid)?;
    let branch = match snapshot.head_state {
        "branch" => {
            branches::validate_name(&target.root, &snapshot.branch)?;
            advance_guard::protect_checkout(&target.root, &snapshot.branch)?;
            Some(snapshot.branch)
        }
        "detached" => None,
        _ => return Err(STALE.into()),
    };
    retained(&current.root, branch.as_deref(), &oid)?;
    files::content(&target.root, &oid)?;
    available(current, &write::checked_snapshot(project, expected)?)?;
    ownership::confirm(project, current, &target, branch.as_deref(), &oid)?;
    if ownership::version(current, &target)? != before {
        return Err(STALE.into());
    }
    let data = serde_json::to_vec(&(project, expected, path, &branch, &oid, &before))
        .map_err(|_| STALE)?;
    let token = format!("{:x}", Sha256::digest(data));
    if let Some(confirmed) = confirmation {
        if confirmed != token {
            return Err(STALE.into());
        }
        // Git 自己的最终 status 不报告被忽略的条目。引用查询和文件哈希结束后
        // 再查一次磁盘与锁，尽量缩短外部程序新增文件到 Git 原生移除之间的窗口。
        files::check(&target, &index)?;
        if ownership::version(current, &target)? != before {
            return Err(STALE.into());
        }
    }
    Ok((
        Preview {
            path: path.to_owned(),
            branch,
            oid,
            token,
        },
        target,
        command,
    ))
}

/// 只读预览，输入为受信任项目路径、工作台写入令牌和选中工作树的绝对路径。
pub fn preview(project: &Path, expected: &str, path: &str) -> Result<Preview, String> {
    let current = ownership::current(project)?;
    inspect(project, &current, expected, path, None).map(|(view, _, _)| view)
}

/// 持有仓库级写锁直至结果复核结束。Git 是唯一删除者，非零退出或无法核对后置条件
/// 都要明确提示可能已部分执行，不基于残留的目录或登记推断可以安全重试。
pub fn apply(
    project: &Path,
    expected: &str,
    path: &str,
    token: &str,
) -> Result<Option<String>, String> {
    let current = ownership::current(project)?;
    let _guard = WriteGuard::repository(&current.common)?;
    let _common = clone_stage::Parent::open(&current.common).map_err(|_| UNSAFE)?;
    let (view, target, command) = inspect(project, &current, expected, path, Some(token))?;
    let warning = write::execute(command, None).map_err(|error| format!("{PARTIAL}\n{error}"))?;
    if !absent(&target.root)
        || !absent(&target.git_dir)
        || !ownership::removed(&current, &target.root)
        || retained(&current.root, view.branch.as_deref(), &view.oid).is_err()
    {
        return Err(PARTIAL.into());
    }
    Ok((!warning.is_empty()).then_some(warning))
}

#[cfg(test)]
#[path = "git_worktree_remove_tests.rs"]
mod tests;
