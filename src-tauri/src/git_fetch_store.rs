//! 把可取消的传输与真实仓库中的引用事务分开。Git 对象可复用，临时引用不对历史页可见。

use super::target::{Target, CHANGED};
use crate::git::{
    bounded, git_command,
    transport::{self, Sandbox},
    validate_oid, write, METADATA_LIMIT,
};
use std::{collections::BTreeMap, path::Path, process::Command};

/// 引用锁冲突或版本变化都保留原锁，不尝试删除其他 Git 进程的文件。
const PUBLISH: &str = "无法更新跟踪分支，请检查引用是否已变化或被其他 Git 操作锁定。";
/// 非标准符号引用不参与批量更新，避免通过别名影响用户在另一处看到的引用。
const ALIAS: &str = "所选远端包含跨分支或跨远端的符号引用，请在终端核对。";

/// 键为规范化的完整跟踪引用，值为对应对象的完整标识。
type Tips = BTreeMap<String, String>;

/// 使用一次性裸仓保存下载期间的引用和锁，只把对象写入原仓库的 Git 对象库。
/// TempDir 随任务释放，无论下载成功、失败还是中途取消，都不在原仓库留下临时引用。
pub(super) struct Download {
    /// 临时裸仓和共享对象库共同定义这次下载的隔离边界。
    sandbox: Sandbox,
    /// 启动前已有的引用，生成最终事务时用作每个目标的期望旧值。
    before: Tips,
}

/// 按 Git 的结构化字段检查所有跟踪引用。仅允许自己的远端 HEAD 指向同一前缀下的分支。
fn tips(mut cmd: Command, remote: &str) -> Result<Tips, String> {
    cmd.args([
        "for-each-ref",
        "--format=%(refname)%00%(objectname)%00%(symref)",
        "--",
        "refs/remotes/",
    ]);
    let bytes = bounded(cmd, METADATA_LIMIT, "远端引用").map_err(|_| CHANGED)?;
    let prefix = format!("refs/remotes/{remote}/");
    let folded = prefix.to_lowercase();
    let mut items = Tips::new();
    for line in std::str::from_utf8(&bytes).map_err(|_| CHANGED)?.lines() {
        let mut fields = line.split('\0');
        let name = fields.next().ok_or(CHANGED)?;
        let oid = fields.next().ok_or(CHANGED)?;
        let alias = fields.next().ok_or(CHANGED)?;
        if !name.starts_with(&prefix) {
            if name.to_lowercase().starts_with(&folded) || alias.to_lowercase().starts_with(&folded)
            {
                return Err(ALIAS.into());
            }
            continue;
        }
        // origin/HEAD 只作默认分支标记。远端也可能公布名为 HEAD 的分支，不能替换此标记。
        if name[prefix.len()..].eq_ignore_ascii_case("HEAD") {
            if !alias.is_empty() && !alias.starts_with(&prefix) {
                return Err(ALIAS.into());
            }
            continue;
        }
        if !alias.is_empty()
            || fields.next().is_some()
            || name.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(ALIAS.into());
        }
        validate_oid(oid).map_err(|_| CHANGED)?;
        items.insert(name.to_owned(), oid.to_owned());
    }
    Ok(items)
}

/// 生成 Git 原子事务。只创建或更新下载到的目标，绝不清理未出现的引用。
/// 引用名和对象标识已由 tips 校验，命令经标准输入传入，不受 Windows 命令行长度限制。
fn apply(mut cmd: Command, before: &Tips, after: &Tips) -> Result<(), String> {
    use std::fmt::Write;
    let mut input = String::from("start\n");
    let mut changed = false;
    for (name, oid) in after {
        match before.get(name) {
            Some(previous) if previous == oid => continue,
            Some(previous) => writeln!(input, "update {name} {oid} {previous}"),
            None => writeln!(input, "create {name} {oid}"),
        }
        .map_err(|_| PUBLISH)?;
        changed = true;
    }
    if !changed {
        return Ok(());
    }
    input.push_str("prepare\ncommit\n");
    // 如果另一个客户端在此刻把跟踪引用替换成了符号引用，也绝不跟随它去更新本地分支。
    cmd.args([
        "update-ref",
        "--no-deref",
        "--stdin",
        "-m",
        "CodeNest Fetch",
    ]);
    write::execute(cmd, Some(&input))
        .map(|_| ())
        .map_err(|_| PUBLISH.into())
}

impl Download {
    /// 下载前把已有远端分支复制到临时裸仓，协商时避免反复下载整个历史。
    pub(super) fn prepare(target: &Target) -> Result<Self, String> {
        let sandbox = Sandbox::prepare(&target.root)?;
        let before = tips(git_command(&target.root), &target.view.remote)?;
        let download = Self { sandbox, before };
        apply(
            download.sandbox.command(&target.root),
            &Tips::new(),
            &download.before,
        )?;
        Ok(download)
    }

    /// 只向确认后的获取进程传入单一连接，其他查询保持离线。
    pub(super) fn transport(&self, target: &Target) -> Command {
        transport::connect(
            self.sandbox.command(&target.root),
            &target.connection,
            target.protocol,
        )
    }

    /// 读取已完整传输的引用，确保真实仓库还与传输前一致。最终事务仍使用旧值校验防止竞态。
    pub(super) fn finish(&self, target: &Target) -> Result<Tips, String> {
        let received = tips(self.sandbox.command(&target.root), &target.view.remote)?;
        if tips(git_command(&target.root), &target.view.remote)? != self.before {
            return Err(CHANGED.into());
        }
        Ok(received)
    }

    /// 不强制终止已开始的本地引用事务，让 Git 自行提交或释放它持有的全部锁。
    pub(super) fn publish(&self, root: &Path, received: &Tips) -> Result<(), String> {
        apply(git_command(root), &self.before, received)
    }
}
