//! 仅管理未检出的本地分支。Git 负责更新引用、reflog 和配置，应用不尝试逆向覆盖并发修改。
use super::*;
use crate::git::tracking;

#[cfg(test)]
#[path = "manage_tests.rs"]
mod manage_tests;

/// 保留重复键、顺序及多行值，用于核对 Git 是否完整迁移分支配置。
type Settings = Vec<(String, String)>;

/// 只接受公共 config 本身的分支设置。全局、include 或工作树配置不会随 branch 命令迁移。
fn settings(root: &Path, name: &str) -> Result<Settings, String> {
    let read = |local: bool| -> Result<Settings, String> {
        let mut args = vec!["config", "--null"];
        if local {
            args.extend(["--local", "--no-includes"]);
        }
        args.extend(["--get-regexp", r"^branch\."]);
        let bytes = tracking::query(root, &args)?.unwrap_or_default();
        let mut result = Vec::new();
        for row in std::str::from_utf8(&bytes)
            .map_err(|_| "无法识别分支配置编码。")?
            .split_terminator('\0')
        {
            let (key, value) = row.split_once('\n').unwrap_or((row, ""));
            if let Some((section, field)) = key.rsplit_once('.') {
                if section == format!("branch.{name}") {
                    result.push((field.to_owned(), value.to_owned()));
                }
            }
        }
        Ok(result)
    };
    let effective = read(false)?;
    if effective != read(true)? {
        return Err("分支存在仓库配置文件之外的设置，请先手动核对。".into());
    }
    Ok(effective)
}

/// 用固定提交证明可达性。禁用替换对象，拒绝旧式 grafts 对真实父链的改写。
fn merged(root: &Path, oid: &str, tip: &str) -> Result<(), String> {
    if tracking::query(root, &["merge-base", "--is-ancestor", oid, tip])? != Some(vec![]) {
        return Err("无法确认分支已合入当前 HEAD 或已配置的上游，已取消删除。".into());
    }
    Ok(())
}

/// Git 在上游丢失时可能退回 HEAD。存在任何跟踪配置时要求唯一、可解析的本机远端跟踪引用。
fn check_upstream(
    root: &Path,
    expected: &str,
    name: &str,
    oid: &str,
    config: &Settings,
) -> Result<(), String> {
    if !config
        .iter()
        .any(|(key, _)| matches!(key.as_str(), "remote" | "merge"))
    {
        return Ok(());
    }
    let row = remote_list(root, expected)?
        .into_iter()
        .find(|r| r.tracking.iter().any(|b| b.name == name && b.oid == oid))
        .ok_or("上游缺失或映射不明，请先核对跟踪关系。")?;
    merged(root, oid, &row.oid)?;
    remote::Selection {
        reference: &format!("refs/remotes/{}", row.name),
        oid: &row.oid,
    }
    .verify(root, name, Some(oid))
}

/// 令牌不涵盖全部工作区内容。每次复核同时检查操作状态、改动和当前分支身份。
fn clean(project: &Path, expected: &str, dir: &Path, name: &str) -> Result<GitRepository, String> {
    let snapshot = checked_snapshot(project, expected)?;
    if let Some(reason) = blocked_reason(dir, &snapshot)? {
        return Err(reason);
    }
    if snapshot.head_state != "branch" || snapshot.branch == name {
        return Err("请先切换到其他已有提交的本地分支。".into());
    }
    if !snapshot.changes.is_empty() {
        return Err("请先处理暂存区、工作区和未跟踪文件的改动。".into());
    }
    Ok(snapshot)
}

/// 检查公共目录锁及历史改写标记。锁由 Git 自行取得和释放。
fn unlocked(
    common: &Path,
    current: &str,
    name: &str,
    new_name: Option<&str>,
) -> Result<(), String> {
    let locks = [
        "config.lock",
        "packed-refs.lock",
        "reftable/tables.list.lock",
        "info/grafts",
        "shallow.lock",
    ];
    for path in locks.into_iter().map(str::to_owned).chain(
        [Some(current), Some(name), new_name]
            .into_iter()
            .flatten()
            .map(|n| format!("refs/heads/{n}.lock")),
    ) {
        if common
            .join(path)
            .try_exists()
            .map_err(|_| "无法检查 Git 锁或历史状态。")?
        {
            return Err("检测到 Git 锁或历史嫁接文件，请先核对仓库状态。".into());
        }
    }
    Ok(())
}

/// new_name 为空时仅用安全删除，否则无覆盖改名。返回提示表示引用可能已写入，调用方应刷新。
pub fn manage(
    project: &Path,
    expected: &str,
    name: &str,
    oid: &str,
    new_name: Option<&str>,
) -> Result<Option<String>, String> {
    validate_oid(oid)?;
    let root = Worktree::find_root(project)?;
    let dir = git_directory(&root, "--absolute-git-dir")?;
    let common = git_directory(&root, "--git-common-dir")?;
    // 引用和配置跨工作树共享，仓库互斥已经覆盖所有工作树和分支。
    let _repo = WriteGuard::repository(&common)?;
    validate_name(&root, name)?;
    let snapshot = clean(project, expected, &dir, name)?;
    let head = snapshot.head_oid.as_deref().ok_or("当前提交不明。")?;
    validate_name(&root, &snapshot.branch)?;
    verify_resolution(&root, &snapshot.branch, Some(head))?;
    verify_target(&root, name, Some(oid))?;
    let config = settings(&root, name)?;
    let mut cmd = git_command(&root);
    cmd.arg("--no-replace-objects").arg("branch");
    if let Some(new) = new_name {
        validate_name(&root, new)?;
        verify_target(&root, new, None)?;
        verify_resolution(&root, new, None)?;
        // 悬空符号引用没有可解析的提交，也不出现在普通分支清单中。
        if tracking::query(&root, &["symbolic-ref", "-q", &format!("refs/heads/{new}")])?.is_some()
        {
            return Err("新分支名已被符号引用占用。".into());
        }
        if !settings(&root, new)?.is_empty() {
            return Err("新分支名已有残留配置，请更换名称。".into());
        }
        cmd.args(["-m", "--", name, new]);
    } else {
        unlocked(&common, &snapshot.branch, name, None)?;
        merged(&root, oid, head)?;
        check_upstream(&root, expected, name, oid, &config)?;
        cmd.args(["-d", "--", name]);
    }
    // 外部 Git 不参与应用内互斥。缩短最后一次核对与启动命令之间的窗口。
    if settings(&root, name)? != config {
        return Err("分支配置已变化，请刷新。".into());
    }
    clean(project, expected, &dir, name)?;
    verify_target(&root, name, Some(oid))?;
    verify_resolution(&root, name, Some(oid))?;
    unlocked(&common, &snapshot.branch, name, new_name)?;
    let result = execute(cmd, None);
    // Git 可能先移动引用再写配置，即使退出码为零也要核对，避免误导用户重复执行。
    let verify = || -> Result<(), String> {
        verify_resolution(&root, name, None)?;
        if !settings(&root, name)?.is_empty() {
            return Err("旧分支配置仍然存在。".into());
        }
        if let Some(new) = new_name {
            verify_resolution(&root, new, Some(oid))?;
            if settings(&root, new)? != config {
                return Err("新分支配置不完整。".into());
            }
        }
        clean(project, expected, &dir, name)?;
        Ok(())
    };
    match (result, verify()) {
        (Ok(message), Ok(())) => Ok((!message.is_empty()).then_some(message)),
        (Err(error), _) if verify_resolution(&root, name, Some(oid)).is_ok() => {
            Err(format!("分支操作失败，请刷新核对引用和配置。{error}"))
        }
        (result, check) => Ok(Some(format!(
            "分支引用可能已变更，请刷新核对引用和配置，勿重复执行。{}{}",
            result.unwrap_or_else(|e| e),
            check.err().unwrap_or_default()
        ))),
    }
}
