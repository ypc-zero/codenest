//! 只从隔离裸仓发送已预览的完整提交，不跟随当前 HEAD，不读取可变的目标配置。
//! 用户仓库已安装推送钩子时保持只读，避免隔离传输绕过仓库要求的检查或 LFS 上传。

use super::{
    tracking,
    transfer::Task,
    transport::{self, Sandbox},
    validate_oid, write, GitOutput, ERROR_LIMIT,
};
use std::{fs, io, path::Path, process::Command};

/// 未收到明确回执时，断开连接或子进程退出都不能证明服务端没有提交更新。
const UNKNOWN: &str = "无法确认远端是否已更新，请先获取并核对分支，不要直接重试。";
/// Git 对于已失效的目标可能不给出更新行，旧确认不能用于重建远端分支或更新新目标。
const STALE: &str = "远端分支与预览不符或拒绝更新，请先获取核对。";
/// 首次发布不得改写现有分支，也不能在服务端未新建引用时顺便写入跟踪配置。
const OCCUPIED: &str =
    "远端可能已有同名分支，本次未能新建。请先获取并核对分支，再决定是否选择「关联已有上游」。";
/// 接收端明确拒绝与传输中断需要不同的恢复步骤，原始诊断中可能包含私有路径或凭据。
const REJECTED: &str = "远端拒绝更新，请核对分支保护规则、接收钩子和写入权限。";
/// 隔离仓库不允许静默跳过用户的发布策略。
const POLICY: &str = "仓库有 pre-push 钩子、推送签名或附加选项，请使用终端推送以保留这些检查。";
/// 只有成功加载本轮预推送检查后才能开放网络。不回显脚本或临时路径。
const GUARD_ERROR: &str = "无法启用推送前的引用检查，请核对 Git 版本和临时目录执行权限。";

/// Git 按协议在发送对象前交付一次拟更新清单。用固定脚本比较整行，不向 shell 拼接用户输入。
/// 普通推送必须精确命中已知旧值。目标消失、回退或前进到另一个祖先也必须中止。
/// 单参数只用于本机离线检查，真正推送时 Git 固定传入远端名称和地址两个参数。
const GUARD: &str = r#"#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = codenest-check ]; then exit 0; fi
if [ "$#" -eq 2 ] && IFS= read -r row && [ -n "$CODENEST_PUSH_EXPECT" ] && [ "$row" = "$CODENEST_PUSH_EXPECT" ]; then
    if ! IFS= read -r extra; then exit 0; fi
fi
echo codenest-push-ref-changed >&2
exit 1
"#;

/// 检查有效钩子路径、配置钩子和需要额外语义的推送选项。即使脚本是断开的链接也不跳过。
pub(super) fn check_policy(root: &Path) -> Result<(), String> {
    let hook = tracking::line(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "hooks/pre-push",
        ],
    )?
    .ok_or(POLICY)?;
    if !Path::new(&hook).is_absolute()
        || !matches!(fs::symlink_metadata(hook), Err(error) if error.kind() == io::ErrorKind::NotFound)
    {
        return Err(POLICY.into());
    }
    let values = tracking::query(
        root,
        &[
            "config",
            "--null",
            "--get-regexp",
            r"^hook\..+\.event$|^push\.(gpgsign|pushoption)$",
        ],
    )?
    .unwrap_or_default();
    for item in std::str::from_utf8(&values)
        .map_err(|_| POLICY)?
        .split_terminator('\0')
    {
        let (key, value) = item.split_once('\n').unwrap_or((item, "true"));
        let enabled = match key {
            "push.gpgsign" => !matches!(
                value.to_ascii_lowercase().as_str(),
                "false" | "off" | "no" | "0"
            ),
            "push.pushoption" => !value.is_empty(),
            _ => value.eq_ignore_ascii_case("pre-push"),
        };
        if enabled {
            return Err(POLICY.into());
        }
    }
    Ok(())
}

/// 一次推送的不可变范围。命令行中只有本地提交、引用及远端名称，不包含明文连接地址。
pub(super) struct Update<'a> {
    /// 已验证的实际工作树根目录，也是相对文件远端的起点。
    pub root: &'a Path,
    /// 经验证的配置名称，不是任意地址。
    pub remote: &'a str,
    /// 只允许一个完整的 heads 引用。
    pub destination: &'a str,
    /// 本地预览的完整提交对象，不在子进程中再次读取 HEAD。
    pub head: &'a str,
    /// 普通推送必须提供已核对的非零旧提交。只有首次发布使用 None，要求服务端引用不存在。
    pub previous: Option<&'a str>,
    /// 由 Git 预检解析的单一协议。
    pub protocol: &'a str,
    /// 仅包含已核对的已展开地址和必要的连接配置。
    pub settings: &'a [(String, String)],
}

/// 实际建立连接前先验证本机 Git 能执行隔离钩子，防止丢失执行权限后把删除的分支重新推上去。
fn install_guard(root: &Path, sandbox: &Sandbox) -> Result<(), String> {
    let hooks = sandbox.directory().join("hooks");
    fs::create_dir(&hooks).map_err(|_| GUARD_ERROR)?;
    let hook = hooks.join("pre-push");
    fs::write(&hook, GUARD.replace("\r\n", "\n")).map_err(|_| GUARD_ERROR)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).map_err(|_| GUARD_ERROR)?;
    }
    let mut probe = sandbox.command(root);
    probe.args(["hook", "run", "pre-push", "--", "codenest-check"]);
    if !write::execute(probe, None)
        .map_err(|_| GUARD_ERROR)?
        .is_empty()
    {
        return Err(GUARD_ERROR.into());
    }
    Ok(())
}

impl Update<'_> {
    /// 逐个建立命令参数，显式关闭追加标签、递归子模块、强推和清理操作。
    fn command(&self, sandbox: &Sandbox) -> Result<Command, String> {
        validate_oid(self.head)?;
        if let Some(old) = self.previous {
            validate_oid(old)?;
            if old.len() != self.head.len() || old == self.head || old.bytes().all(|b| b == b'0') {
                return Err(STALE.into());
            }
        }
        if self.head.bytes().all(|b| b == b'0')
            || !self.destination.starts_with("refs/heads/")
            || self.destination.contains(':')
            || self
                .destination
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(STALE.into());
        }
        let mut cmd = transport::connect(sandbox.command(self.root), self.settings, self.protocol);
        // pre-push 对新建引用使用与当前仓库对象格式等长的全零旧值。仍交给 Git 执行普通更新。
        let previous = self
            .previous
            .map(str::to_owned)
            .unwrap_or_else(|| "0".repeat(self.head.len()));
        let expected = format!(
            "{} {} {} {previous}",
            self.head, self.head, self.destination
        );
        cmd.env("CODENEST_PUSH_EXPECT", expected)
            .args([
                "push",
                "--porcelain",
                "--no-progress",
                "--no-force",
                "--no-prune",
                "--no-follow-tags",
                "--no-recurse-submodules",
                "--verify",
                "--",
            ])
            .arg(self.remote)
            .arg(format!("{}:{}", self.head, self.destination));
        Ok(cmd)
    }

    /// 仅接受一个匹配完整 refspec 的预期动作，区分普通快进与首次新建。绝不以“已同步”代替成功。
    fn verify(&self, receipt: GitOutput) -> Result<(), String> {
        if receipt.stdout.len() > ERROR_LIMIT {
            return Err(UNKNOWN.into());
        }
        let spec = format!("{}:{}", self.head, self.destination);
        let success = if self.previous.is_none() { b'*' } else { b' ' };
        let stale = if self.previous.is_none() {
            OCCUPIED
        } else {
            STALE
        };
        let mut rows = receipt
            .stdout
            .split(|b| *b == b'\n')
            .filter(|line| line.get(1) == Some(&b'\t'));
        let row = rows.next();
        if rows.next().is_some() {
            return Err(UNKNOWN.into());
        }
        if let Some(status) = row {
            let mut fields = status.splitn(3, |b| *b == b'\t').skip(1);
            if fields.next() != Some(spec.as_bytes()) {
                return Err(UNKNOWN.into());
            }
            let summary = fields.next().unwrap_or_default();
            match status[0] {
                code if code == success && receipt.status.success() => return Ok(()),
                b'!' if summary.starts_with(b"[remote rejected]") => return Err(REJECTED.into()),
                b'!' if summary.starts_with(b"[rejected]") => return Err(stale.into()),
                b'=' => return Err(stale.into()),
                _ => return Err(UNKNOWN.into()),
            }
        }
        if !receipt.status.success() && !receipt.stderr.is_empty() {
            if self.previous.is_none() && receipt.stderr == super::fetch_process::PUSH_REFERENCE {
                return Err(OCCUPIED.into());
            }
            return Err(format!("{}{}", receipt.stderr, UNKNOWN));
        }
        Err(UNKNOWN.into())
    }

    /// 同一检查和命令使用相同的隔离仓库。真正联网前再次在仓库写入互斥范围内核对快照。
    pub(super) fn send(
        &self,
        task: &Task,
        recheck: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let sandbox = task.local(|| Sandbox::prepare(self.root))?;
        task.local(|| install_guard(self.root, &sandbox))?;
        let command = self.command(&sandbox)?;
        task.local(recheck)?;
        self.verify(task.push(command)?)
    }
}
