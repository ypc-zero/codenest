//! 隔离 Git 传输环境。只在已确认的子进程里开放单一协议，不修改用户的持久配置。

use super::{git_command, tracking::query, write};
use std::{
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

/// 临时仓库准备失败时不回显配置、命令行、凭据或路径。
const PREPARE: &str = "无法准备临时传输目录，请检查 Git 版本、磁盘空间和目录权限。";

/// 仅通过调用方提供的配置连接，避免系统、用户或条件包含再次改写已经确认的目标。
pub(super) fn isolated(path: &Path) -> Command {
    let mut cmd = git_command(path);
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .arg("--no-replace-objects");
    cmd
}

/// 连接配置只存在于单次命令的进程环境中。禁止交互提示、自动信任主机和改写 known_hosts。
pub(super) fn connect(mut cmd: Command, settings: &[(String, String)], protocol: &str) -> Command {
    cmd.env("GIT_CONFIG_COUNT", settings.len().to_string());
    for (index, (key, value)) in settings.iter().enumerate() {
        cmd.env(format!("GIT_CONFIG_KEY_{index}"), key)
            .env(format!("GIT_CONFIG_VALUE_{index}"), value);
    }
    cmd.env("GIT_ALLOW_PROTOCOL", protocol)
        .env("GCM_INTERACTIVE", "never")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env_remove("SSH_ASKPASS")
        .args(["-c", "credential.interactive=false", "-c", "core.askPass="]);
    if protocol == "ssh" {
        cmd.env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o UpdateHostKeys=no",
        );
    }
    cmd
}

/// 用于确认单一目标的传输。Git 会优先使用更具体的 URL 级别配置，即使命令行中另行关闭了
/// 重定向也不例外。移除这些例外并在本次命令里显式禁用跳转，避免把写入发送到另一个仓库。
pub(super) fn pin_endpoint(settings: &mut Vec<(String, String)>) {
    settings.retain(|(key, _)| !key.starts_with("http.") || !key.ends_with(".followredirects"));
    // 固定规则置于队首，末项仍按连接约定保留唯一的 remote.<name>.url。
    settings.insert(0, ("http.followredirects".into(), "false".into()));
}

/// 同一任务私有的裸仓，只复用真实对象库，不把传输中间状态发布为用户引用。
pub(super) struct Sandbox {
    /// 生命周期覆盖所有子进程，退出时清理本任务创建的引用和锁文件。
    directory: TempDir,
    /// 使用 Git 解析的绝对路径，关联工作树共用对象库。
    objects: PathBuf,
}

impl Sandbox {
    /// 空模板不引入外部钩子。对象格式与真实仓库一致，拒绝没有完整可达关系的浅仓库。
    pub(super) fn prepare(root: &Path) -> Result<Self, String> {
        let info = query(
            root,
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
        if fields.next() != Some("false") || fields.next().is_some() {
            return Err("此仓库包含浅克隆边界，请在终端处理以保留原有深度。".into());
        }
        let directory = tempfile::Builder::new()
            .prefix("codenest-transfer-")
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
        Ok(Self { directory, objects })
    }

    /// 仅供离线模拟。把真实对象目录作为单行备用来源，路径中的冒号或分号不会被拆分。
    /// 调用者始终在临时裸仓运行对象命令，不使用传输专用的 command（其写入真实对象库）。
    pub(super) fn simulation(root: &Path) -> Result<Self, String> {
        let sandbox = Self::prepare(root)?;
        let source = sandbox.objects.to_str().ok_or(PREPARE)?;
        if source.contains(['\r', '\n']) {
            return Err(PREPARE.into());
        }
        std::fs::write(
            sandbox.directory().join("objects/info/alternates"),
            format!("{source}\n"),
        )
        .map_err(|_| PREPARE)?;
        Ok(sandbox)
    }

    /// 保留真实工作树作为工作目录，确保相对路径的本地远端仍解析到原位置。
    pub(super) fn command(&self, root: &Path) -> Command {
        let mut cmd = isolated(root);
        cmd.env("GIT_DIR", self.directory.path())
            .env("GIT_OBJECT_DIRECTORY", &self.objects);
        cmd
    }

    /// 仅在本次隔离裸仓内安装传输前的检查，不写入真实仓库的钩子目录。
    pub(super) fn directory(&self) -> &Path {
        self.directory.path()
    }
}
