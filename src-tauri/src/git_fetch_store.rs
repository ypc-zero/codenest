//! 把可取消的传输与真实仓库中的引用事务分开。Git 对象可复用，临时引用不对历史页可见。

use super::target::{Target, CHANGED};
use crate::git::{bounded, git_command, tracking::query, validate_oid, write, METADATA_LIMIT};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

/// 准备失败时只给出固定提示，配置文件和 Git 原始输出可能包含私有路径与连接信息。
const PREPARE: &str = "无法准备临时获取目录，请检查 Git 版本、磁盘空间和目录权限。";
/// 引用锁冲突或版本变化都保留原锁，不尝试删除其他 Git 进程的文件。
const PUBLISH: &str = "无法更新跟踪分支，请检查引用是否已变化或被其他 Git 操作锁定。";
/// 非标准符号引用不参与批量更新，避免通过别名影响用户在另一处看到的引用。
const ALIAS: &str = "所选远端包含跨分支或跨远端的符号引用，请在终端核对。";

/// 键为规范化的完整跟踪引用，值为对应对象的完整标识。
type Tips = BTreeMap<String, String>;

/// 使用一次性裸仓保存下载期间的引用和锁，只把对象写入原仓库的 Git 对象库。
/// TempDir 随任务释放，无论下载成功、失败还是中途取消，都不在原仓库留下临时引用。
pub(super) struct Download {
    /// 只有本任务实例拥有此目录，不接收前端提供的临时目录或文件路径。
    directory: TempDir,
    /// 由 Git 解析的原对象库绝对路径，不拼接项目的 .git 以兼容关联工作树。
    objects: PathBuf,
    /// 启动前已有的引用，生成最终事务时用作每个目标的期望旧值。
    before: Tips,
}

/// 临时仓库只使用进程参数提供的配置，避免个人配置、条件 include 或默认模板再次指定远端。
fn isolated(path: &Path) -> Command {
    let mut cmd = git_command(path);
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .arg("--no-replace-objects");
    cmd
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
    /// 建立和原仓库一致的对象格式。复制已有远端分支的标识供 Git 协商，避免每次重传全部历史。
    pub(super) fn prepare(target: &Target) -> Result<Self, String> {
        let info = query(
            &target.root,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "objects",
                "--show-object-format",
                "--is-shallow-repository",
            ],
        )?
        .ok_or(PREPARE)?;
        let mut fields = std::str::from_utf8(&info).map_err(|_| PREPARE)?.lines();
        let objects = PathBuf::from(fields.next().ok_or(PREPARE)?);
        let format = fields.next().ok_or(PREPARE)?;
        if !objects.is_absolute() || !matches!(format, "sha1" | "sha256") {
            return Err(PREPARE.into());
        }
        if fields.next() != Some("false") {
            return Err("此仓库包含浅克隆边界，请在终端获取以保留原有深度。".into());
        }
        let directory = tempfile::Builder::new()
            .prefix("codenest-fetch-")
            .tempdir()
            .map_err(|_| PREPARE)?;
        let mut init = isolated(directory.path());
        init.args([
            "init",
            "--bare",
            "--quiet",
            "--template=",
            "--initial-branch=idle",
        ])
        .arg(format!("--object-format={format}"));
        write::execute(init, None).map_err(|_| PREPARE)?;
        let before = tips(git_command(&target.root), &target.view.remote)?;
        let download = Self {
            directory,
            objects,
            before,
        };
        apply(
            download.command(&target.root),
            &Tips::new(),
            &download.before,
        )?;
        Ok(download)
    }

    /// 工作目录仍是原项目根，保证相对文件远端的含义不变。仅引用与配置定位到临时仓库。
    fn command(&self, root: &Path) -> Command {
        let mut cmd = isolated(root);
        cmd.env("GIT_DIR", self.directory.path())
            .env("GIT_OBJECT_DIRECTORY", &self.objects);
        cmd
    }

    /// 用 Git 的进程级配置固定已展开的单一地址。命令行、临时配置文件和引用日志都不含地址。
    pub(super) fn transport(&self, target: &Target) -> Command {
        let mut cmd = self.command(&target.root);
        cmd.env("GIT_CONFIG_COUNT", target.connection.len().to_string());
        for (index, (key, value)) in target.connection.iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{index}"), key)
                .env(format!("GIT_CONFIG_VALUE_{index}"), value);
        }
        cmd
    }

    /// 读取已完整传输的引用，确保真实仓库还与传输前一致。最终事务仍使用旧值校验防止竞态。
    pub(super) fn finish(&self, target: &Target) -> Result<Tips, String> {
        let received = tips(self.command(&target.root), &target.view.remote)?;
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
