//! 从已确认的单一地址克隆到新目录。预览不联网，检出和完整性检查在私有暂存目录内完成。
//! 成功落盘与加入项目清单是两个结果，后者失败时不得移除已经交给用户的工作树。

use super::{
    clone_source::{self, Source},
    clone_stage::{self, Destination, DirectoryId},
    fetch::target,
    git_command, is_link, run,
    transfer::{self, Kind, Task},
    transport, validate_oid, METADATA_LIMIT,
};
use serde::Serialize;
use std::{
    fs,
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

/// 确认只在本进程内有效。令牌包含用户原始输入、实际目标、来源目录身份、连接和换行设置。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 克隆开始前还没有项目编号，使用独立任务类型和每次确认生成的 UUID。
const NEW_PROJECT: &str = "";
/// 可恢复的过期状态，不回显原始地址或 Git 配置内容。
const CHANGED: &str = "克隆来源、目标目录、连接或换行设置已变化，请重新预览。";
/// 拒绝父仓库回退、错误类型及不完整的本机 Git 来源。
const LOCAL: &str = "请选择本机 Git 工作树的根目录或裸仓库目录。";
/// 只在检出目录内检查 Git 的真实落盘结果，绝不将原始错误流传给页面。
const INVALID: &str = "克隆结果不完整，请检查远端的默认分支和本机检出条件。目标目录未创建。";
/// 预览阶段没有可安全采用的系统 Git 配置时明确给出排查方向。
const CONFIG: &str = "无法核对本机 Git 配置，请检查 Git 是否已安装、协议权限和凭据设置。";

/// 主进程接收的原始表单。地址仅保留到操作结束，不进入工作台的配置和数据库。
pub struct Input {
    /// 已校验前不得作为选项、路径或日志内容。
    pub address: String,
    /// 用户选定的已有本机父目录。
    pub parent: String,
    /// 空字符串表示按仓库名称建议，非空必须是一个合法目录名。
    pub folder: String,
}

/// 可展示的本机预览。不会把仓库私有路径、账号或连接设置传回 WebView。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 只显示协议、主机和端口，本机路径显示为文件仓库。
    pub endpoint: String,
    /// 最终路径对应的本机父目录。
    pub parent: String,
    /// 单个目标文件夹名，无论手填还是自动推断均核验。
    pub folder: String,
    /// 成功后实际提交给工作台的目录。
    pub target: String,
    /// 与真实地址、连接和换行设置及本次目录身份绑定的短期确认值。
    pub token: String,
}

/// 目标目录生效的连接与换行选项。只传递固定的配置键及已识别的换行值，不导入钩子、过滤器或用户模板。
#[derive(Default, Hash)]
struct CloneSettings {
    /// 传输阶段所需的有限配置。凭据相关内容不得传入检出后的本机状态检查。
    connection: Vec<(String, String)>,
    /// 用户或系统配置的 core.autocrlf，保留 Git 默认值与显式关闭的区别。
    autocrlf: Option<&'static str>,
    /// core.eol 只应用于受文本属性控制的文件，具体优先级仍由 Git 判断。
    eol: Option<&'static str>,
}

impl CloneSettings {
    /// Git 按读取顺序用最后出现的标量配置。只接受常见布尔值和标准换行模式，未知值不替用户猜测。
    fn read_line_ending(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "core.autocrlf" => {
                self.autocrlf = Some(match value.to_ascii_lowercase().as_str() {
                    "true" | "yes" | "on" | "1" => "true",
                    "false" | "no" | "off" | "0" | "" => "false",
                    "input" => "input",
                    _ => return Err("请先核对本机 Git 的 core.autocrlf 换行设置。".into()),
                })
            }
            "core.eol" => {
                self.eol = Some(match value.to_ascii_lowercase().as_str() {
                    "crlf" => "crlf",
                    "lf" => "lf",
                    "native" => "native",
                    _ => return Err("请先核对本机 Git 的 core.eol 换行设置。".into()),
                })
            }
            _ => {}
        }
        Ok(())
    }

    /// 参数位于 Git 子命令之前。首次检出与干净状态核对采用同一策略，不将其写入新项目的配置。
    fn apply_line_endings(&self, command: &mut Command) {
        if let Some(value) = self.autocrlf {
            command.arg("-c").arg(format!("core.autocrlf={value}"));
        }
        if let Some(value) = self.eol {
            command.arg("-c").arg(format!("core.eol={value}"));
        }
    }
}

/// 一次原生端预检结果。除预览外均不允许序列化。
struct Plan {
    /// 可供用户确认的范围。
    view: Preview,
    /// 已分离协议、用途和敏感字段的原生地址。
    source: Source,
    /// 连接和检出的有效配置均属于本次预览，确认前或传输中变化都要停止。
    settings: CloneSettings,
    /// 创建暂存和最终同卷改名使用的同一份父目录身份。
    destination: Destination,
}

/// 按本机工作台保存的绝对目录比较，Windows 同时处理斜杠、大小写和长路径前缀。
fn path_key(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let name = path.to_string_lossy().replace('/', "\\");
        PathBuf::from(name.strip_prefix(r"\\?\").unwrap_or(&name).to_lowercase())
    }
    #[cfg(not(windows))]
    path.to_owned()
}

/// 仅接受本机查询的完整输出。配置与对象名允许用 NUL 分隔，不解码未知诊断。
fn read(command: Command, error: &str) -> Result<Vec<u8>, String> {
    let result = run(command, METADATA_LIMIT).map_err(|_| error)?;
    if !result.status.success() || !result.stderr.is_empty() || result.stdout.len() > METADATA_LIMIT
    {
        return Err(error.into());
    }
    Ok(result.stdout)
}

/// 仅读取原生端给出的固定参数，忽略系统模板、过滤器、外部钩子和从环境继承的仓库位置。
fn inspect_git(root: &Path, args: &[&str], error: &str) -> Result<String, String> {
    let mut command = transport::isolated(root);
    command.args(args);
    String::from_utf8(read(command, error)?).map_err(|_| error.into())
}

/// 本机来源必须实际属于独立仓库。绑定工作树入口、管理目录及共享目录身份，避免同路径替换。
#[derive(Hash)]
pub(super) struct LocalRepository {
    /// 输入的本机工作树根或裸仓目录的磁盘标识。
    source: DirectoryId,
    /// 工作树独有的 Git 管理目录，普通仓库中与公共目录相同。
    admin: PathBuf,
    /// 即使路径没变，管理目录原地重建也必须让旧确认失效。
    admin_id: DirectoryId,
    /// 关联工作树共用的实际仓库。用于阻止添加指向自身的远端。
    pub(super) common_id: DirectoryId,
}

/// 克隆和添加本机远端共用来源核对，只接受工作树根目录或裸仓，不能让普通子目录回退到父仓库。
pub(super) fn local_identity(root: &Path) -> Result<LocalRepository, String> {
    if fs::symlink_metadata(root.join(".git")).is_ok_and(|m| is_link(&m)) {
        return Err(LOCAL.into());
    }
    let source_id = clone_stage::identity(root).map_err(|_| LOCAL)?;
    let info = inspect_git(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--absolute-git-dir",
            "--git-common-dir",
            "--is-bare-repository",
            "--is-inside-work-tree",
        ],
        LOCAL,
    )?;
    let mut fields = info.lines();
    let admin = PathBuf::from(fields.next().ok_or(LOCAL)?);
    let common = PathBuf::from(fields.next().ok_or(LOCAL)?);
    match (fields.next(), fields.next(), fields.next()) {
        (Some("true"), Some("false"), None) if path_key(root) == path_key(&admin) => {}
        (Some("false"), Some("true"), None) => {
            let value = inspect_git(root, &["rev-parse", "--show-toplevel"], LOCAL)?;
            if path_key(Path::new(value.trim_end_matches(['\n', '\r']))) != path_key(root) {
                return Err(LOCAL.into());
            }
        }
        _ => return Err(LOCAL.into()),
    }
    let admin_id = clone_stage::identity(&admin).map_err(|_| LOCAL)?;
    let common_id = clone_stage::identity(&common).map_err(|_| LOCAL)?;
    Ok(LocalRepository {
        source: source_id,
        admin,
        admin_id,
        common_id,
    })
}

/// 在尚不存在的目标 .git 位置读取系统和用户配置，不继承父仓库的密码、地址或本地钩子。
/// Git 的地址替换若会将已输入地址指向别处，必须改用最终地址重新确认。
fn connection(parent: &Path, output: &Path, source: &Source) -> Result<CloneSettings, String> {
    let mut command = git_command(parent);
    command.env("GIT_DIR", output.join(".git")).args([
        "config","--null","--includes","--get-regexp",
        r"^(credential|http)\..+|^core\.(sshcommand|fsmonitor|autocrlf|eol)$|^ssh\.variant$|^protocol(\..+)?\.allow$|^url\..+\.(insteadof|pushinsteadof)$|^remote\.origin\.(url|pushurl|fetch|mirror|push|vcs|receivepack|uploadpack|promisor|proxy|proxyauthmethod)$|^remotes\.origin$",
    ]);
    // 统一命令总是设置 core.fsmonitor=false，因此缺少结果也是无法核实的异常。
    let values = read(command, CONFIG)?;
    let mut options = CloneSettings::default();
    for item in std::str::from_utf8(&values)
        .map_err(|_| CONFIG)?
        .split_terminator('\0')
    {
        // Git 把无等号的布尔键视为 true，显式空值则是 false。正文带换行不能成为另一条配置。
        let (key, value) = item.split_once('\n').unwrap_or((item, ""));
        if matches!(key, "core.autocrlf" | "core.eol") {
            options.read_line_ending(key, if item == key { "true" } else { value })?;
            continue;
        }
        // Git for Windows 会将本机 origin 的分隔符保存为正斜线，同时检查保存前后的两种拼写。
        if key.starts_with("url.")
            && (source.address.starts_with(value)
                || (source.local.is_some() && source.address.replace('\\', "/").starts_with(value)))
        {
            return Err("Git 配置会重写这个仓库地址，请改用最终地址并重新预览。".into());
        }
        if key == "remotes.origin" {
            return Err("已有全局 origin 远端分组，请先核对 Git 设置。".into());
        }
        if let Some(field) = key.strip_prefix("remote.origin.") {
            if !matches!(field, "proxy" | "proxyauthmethod") {
                return Err(
                    "已有全局 origin 配置，无法保证克隆后指向同一个仓库，请先核对 Git 设置。"
                        .into(),
                );
            }
        }
    }
    let mut settings =
        target::connection_settings(&values, "origin", source.protocol, &source.address)
            .map_err(|_| CONFIG)?;
    // 连接解析器为已有仓库追加固定 URL。clone 自己创建 origin，不要再传入第二份 URL。
    settings.retain(|(key, _)| key != "remote.origin.url");
    if matches!(source.protocol, "http" | "https") {
        transport::pin_endpoint(&mut settings);
    }
    options.connection = settings;
    Ok(options)
}

impl Input {
    /// 预览与确认走同一条本地路径。已有登记即使临时离线也不可被新克隆冒用。
    fn plan(&self, registered: &[PathBuf]) -> Result<Plan, String> {
        let source = clone_source::parse(&self.address)?;
        let folder = if self.folder.is_empty() {
            &source.suggested
        } else {
            &self.folder
        };
        clone_source::validate_folder(folder)?;
        let destination = Destination::inspect(Path::new(&self.parent), folder)?;
        let target = destination.target();
        let parent = target.parent().ok_or(CHANGED)?;
        let resolved = destination.resolved_target()?;
        let canonical = resolved.parent().ok_or(CHANGED)?;
        if canonical
            .components()
            .any(|x| x.as_os_str().to_string_lossy().eq_ignore_ascii_case(".git"))
        {
            return Err("不能将项目克隆到 Git 管理目录中。".into());
        }
        let keys = [path_key(&resolved), path_key(target)];
        if registered.iter().any(|path| keys.contains(&path_key(path))) {
            return Err("目标路径已经登记在工作台中，请选择其他文件夹或先核对原项目。".into());
        }
        let identity = source
            .local
            .as_ref()
            .map(|root| {
                if path_key(&resolved).starts_with(path_key(root)) {
                    return Err("请选择来源仓库之外的目标目录。".into());
                }
                local_identity(root)
            })
            .transpose()?;
        let settings = connection(canonical, &resolved, &source)?;
        let hash = VERSIONS.hash_one((
            &self.address,
            &self.parent,
            &self.folder,
            &source.address,
            &identity,
            &destination,
            &resolved,
            &settings,
        ));
        let view = Preview {
            endpoint: source.endpoint.clone(),
            parent: parent.to_str().ok_or(CHANGED)?.to_owned(),
            folder: folder.to_owned(),
            target: target.to_str().ok_or(CHANGED)?.to_owned(),
            token: format!("clone-{hash:016x}"),
        };
        Ok(Plan {
            view,
            source,
            settings,
            destination,
        })
    }

    /// 只返回脱敏预览，不启动克隆进程、不创建目录。
    pub fn preview(&self, registered: &[PathBuf]) -> Result<Preview, String> {
        Ok(self.plan(registered)?.view)
    }
}

/// 核对独立检出、origin 及默认分支。服务端有引用但 HEAD 无法检出时，Git 可能仍以成功状态退出。
fn verify(root: &Path, source: &Source, settings: &CloneSettings) -> Result<(), String> {
    for entry in [root.to_owned(), root.join(".git")] {
        let meta = fs::symlink_metadata(entry).map_err(|_| INVALID)?;
        if !meta.is_dir() || is_link(&meta) {
            return Err(INVALID.into());
        }
    }
    let actual = inspect_git(
        root,
        &[
            "config",
            "--local",
            "--null",
            "--get-all",
            "remote.origin.url",
        ],
        INVALID,
    )?;
    let url = actual
        .strip_suffix('\0')
        .filter(|s| !s.contains('\0'))
        .ok_or(INVALID)?;
    if let Some(local) = &source.local {
        if path_key(Path::new(url)) != path_key(local) {
            return Err(INVALID.into());
        }
    } else if url != source.address {
        return Err(INVALID.into());
    }
    let name = inspect_git(
        root,
        &["symbolic-ref", "--no-recurse", "--quiet", "HEAD"],
        INVALID,
    )?;
    let branch = name
        .trim_end_matches(['\r', '\n'])
        .strip_prefix("refs/heads/")
        .ok_or(INVALID)?;
    let row = inspect_git(
        root,
        &["for-each-ref", "--count=1", "--format=%(objectname)"],
        INVALID,
    )?;
    if !row.is_empty() {
        let info = inspect_git(root, &["rev-parse", "--verify", "HEAD^{commit}"], INVALID)?;
        let head = info.trim_end_matches(['\r', '\n']);
        validate_oid(head).map_err(|_| INVALID)?;
        let upstream = inspect_git(
            root,
            &["rev-parse", "--symbolic-full-name", "@{upstream}"],
            INVALID,
        )?;
        if upstream.trim_end_matches(['\r', '\n']) != format!("refs/remotes/origin/{branch}")
            || inspect_git(
                root,
                &["rev-parse", "--verify", "@{upstream}^{commit}"],
                INVALID,
            )? != info
        {
            return Err(INVALID.into());
        }
    }
    let mut status = transport::isolated(root);
    settings.apply_line_endings(&mut status);
    status.args(["status", "--porcelain=v2", "-z", "--ignore-submodules=all"]);
    if !read(status, INVALID)?.is_empty() {
        return Err(INVALID.into());
    }
    Ok(())
}

/// 已登记的独立克隆，整个操作在阻塞池运行，未落盘前可取消。
pub struct Job(Task);

impl Job {
    /// IPC 调度前登记，迟到的取消请求不能命中下一个任务。
    pub fn register(operation_id: &str) -> Result<Self, String> {
        Task::register(Kind::Clone, NEW_PROJECT, operation_id).map(Self)
    }

    /// 隔离下载、检出和核对。只在收到完整结果、配置未变且没有取消时一次性发布到目标路径。
    pub fn run(
        &self,
        input: &Input,
        registered: &[PathBuf],
        token: &str,
    ) -> Result<PathBuf, String> {
        let plan = self.0.local(|| input.plan(registered))?;
        if token != plan.view.token {
            return Err(CHANGED.into());
        }
        let stage = self.0.local(|| plan.destination.begin())?;
        let output = stage.checkout();
        let working = output.parent().ok_or(CHANGED)?;
        let mut cmd = transport::connect(
            transport::isolated(working),
            &plan.settings.connection,
            plan.source.protocol,
        );
        plan.settings.apply_line_endings(&mut cmd);
        cmd.env("GIT_CEILING_DIRECTORIES", working.parent().ok_or(CHANGED)?)
            .args([
                "-c",
                "core.symlinks=false",
                "clone",
                "--quiet",
                "--no-local",
                "--no-recurse-submodules",
                "--template=",
                "--origin=origin",
                "--",
            ])
            .arg(&plan.source.address)
            .arg(output);
        self.0.clone_into(cmd)?;
        self.0.local(|| {
            // 检出后重新取得目录，让暂存事务登记刚刚创建的工作树身份，落盘时逐项核对。
            verify(stage.checkout(), &plan.source, &plan.settings)?;
            if token != input.plan(registered)?.view.token {
                return Err(CHANGED.into());
            }
            Ok(())
        })?;
        self.0.finish()?;
        stage.publish()
    }
}

/// 不依赖尚未创建的项目编号。取消只作用于本次克隆。
pub fn cancel(operation_id: &str) -> Result<bool, String> {
    transfer::cancel(Kind::Clone, NEW_PROJECT, operation_id)
}

#[cfg(test)]
mod line_ending_tests {
    use super::*;

    /// 配置来源可以重复覆盖同名选项，检出时只采用最后一个已知值，不传递外部过滤器或不合法配置。
    #[test]
    fn clone_line_endings_use_only_fixed_validated_values() {
        let mut options = CloneSettings::default();
        options.read_line_ending("core.autocrlf", "ON").unwrap();
        assert_eq!(options.autocrlf, Some("true"));
        options.read_line_ending("core.autocrlf", "input").unwrap();
        options.read_line_ending("core.eol", "CRLF").unwrap();
        options
            .read_line_ending("filter.demo.smudge", "custom")
            .unwrap();
        assert_eq!(options.autocrlf, Some("input"));
        assert_eq!(options.eol, Some("crlf"));
        assert!(options.connection.is_empty());
        for key in ["core.autocrlf", "core.eol"] {
            let error = options
                .read_line_ending(key, "bad\ncore.hooksPath=hidden")
                .unwrap_err();
            assert!(error.contains(key) && !error.contains("hidden"));
        }
        options.read_line_ending("core.autocrlf", "").unwrap();
        assert_eq!(options.autocrlf, Some("false"));
    }

    /// 真实 Git 以两种换行偏好从相同的索引生成全新文件。项目指定的 LF 规则和二进制字节不能被覆盖。
    #[test]
    fn clone_checkout_respects_attributes_and_does_not_persist_settings() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        // 所有命令均以空模板和隔离配置运行。只向测试刚创建的目录检出索引内容。
        let invoke = |args: &[&str], options: &CloneSettings| {
            let mut cmd = transport::isolated(root);
            options.apply_line_endings(&mut cmd);
            cmd.args(args);
            read(cmd, "样本 Git 操作失败").unwrap();
        };
        let defaults = CloneSettings::default();
        invoke(&["init", "--quiet", "--template=", "-b", "main"], &defaults);
        fs::write(
            root.join(".gitattributes"),
            "*.txt text\n*.md text eol=lf\n*.bin -text\n",
        )
        .unwrap();
        fs::write(root.join("说明.txt"), b"a\nb\n").unwrap();
        fs::write(root.join("readme.md"), b"doc\n").unwrap();
        fs::write(root.join("raw.bin"), b"\0a\nb\n").unwrap();
        // 准备索引时显式保留样本的 LF，避免 Windows 原生行尾对尚未检出的测试文件发出警告。
        invoke(&["-c", "core.eol=lf", "add", "."], &defaults);
        let config = fs::read(root.join(".git/config")).unwrap();
        for (mode, eol, directory, text) in [
            ("true", "lf", "auto", "a\r\nb\r\n"),
            ("false", "crlf", "win", "a\r\nb\r\n"),
            ("false", "lf", "unix", "a\nb\n"),
            ("input", "native", "in", "a\nb\n"),
        ] {
            let mut options = CloneSettings::default();
            options.read_line_ending("core.autocrlf", mode).unwrap();
            options.read_line_ending("core.eol", eol).unwrap();
            invoke(
                &["checkout-index", "--all", &format!("--prefix={directory}/")],
                &options,
            );
            let dir = root.join(directory);
            assert_eq!(fs::read(dir.join("说明.txt")).unwrap(), text.as_bytes());
            assert_eq!(fs::read(dir.join("readme.md")).unwrap(), b"doc\n");
            assert_eq!(fs::read(dir.join("raw.bin")).unwrap(), b"\0a\nb\n");
        }
        assert_eq!(fs::read(root.join(".git/config")).unwrap(), config);
    }
}
