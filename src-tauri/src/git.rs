//! Git 工作台。状态、历史与差异按需读取，暂存、提交和分支切换按真实工作树协调写入。

use serde::{Deserialize, Serialize};
use std::{
    collections::{hash_map::DefaultHasher, BTreeSet},
    fs,
    hash::{Hash, Hasher},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    thread,
};

#[path = "git_add_remote.rs"]
pub mod add_remote;
#[path = "git_advance.rs"]
pub mod advance;
#[path = "git_advance_content.rs"]
mod advance_content;
#[path = "git_advance_guard.rs"]
mod advance_guard;

#[path = "git_worktrees.rs"]
pub mod worktrees;

#[path = "git_branches.rs"]
pub mod branches;
#[path = "git_clone.rs"]
pub mod clone;
#[path = "git_clone_source.rs"]
mod clone_source;
#[path = "git_clone_stage.rs"]
mod clone_stage;
#[path = "git_config.rs"]
mod config;

#[path = "git_stash_resolve.rs"]
pub mod stash_resolve;

#[path = "git_conflict.rs"]
pub mod conflict;
#[path = "git_conflict_backup.rs"]
mod conflict_backup;
#[path = "git_conflict_file.rs"]
mod conflict_file;
#[path = "git_conflict_save.rs"]
pub mod conflict_save;
#[path = "git_discard.rs"]
pub mod discard;
#[path = "git_fetch.rs"]
pub mod fetch;
#[path = "git_fetch_process.rs"]
mod fetch_process;

#[path = "git_stash_view.rs"]
pub mod stash_view;

#[path = "git_history.rs"]
pub mod history;
#[path = "git_identity.rs"]
pub mod identity;
#[path = "git_ignore.rs"]
pub mod ignore;
#[path = "git_init.rs"]
pub mod init;
#[path = "git_link_upstream.rs"]
pub mod link_upstream;
#[path = "git_merge_abort.rs"]
pub mod merge_abort;
#[path = "git_merge_backup.rs"]
pub(super) mod merge_backup;
#[path = "git_merge_flow.rs"]
pub mod merge_flow;
#[path = "git_merge_state.rs"]
mod merge_state;
#[path = "git_partial.rs"]
pub mod partial;
#[path = "git_push.rs"]
pub mod push;
#[path = "git_push_target.rs"]
mod push_target;
#[path = "git_push_wire.rs"]
mod push_wire;
#[path = "git_recovery_diff.rs"]
pub(super) mod recovery_diff;
#[path = "git_recovery_export.rs"]
pub(super) mod recovery_export;
#[path = "git_recovery_rebuild.rs"]
pub(super) mod recovery_rebuild;
#[path = "git_stash.rs"]
pub mod stash;
#[path = "git_tags.rs"]
pub mod tags;
#[path = "git_tracking.rs"]
pub mod tracking;
#[path = "git_transfer.rs"]
mod transfer;
#[path = "git_transport.rs"]
mod transport;
#[path = "git_upstream_setup.rs"]
mod upstream_setup;

#[path = "git_stash_save.rs"]
pub mod stash_save;
#[path = "git_worktree_remove.rs"]
pub mod worktree_remove;
#[path = "git_write.rs"]
pub mod write;

/// 列表位置可能在外部搁置后移动。每次查询与操作必须同时携带列表版本和原始对象号。
#[derive(Deserialize)]
pub struct StashKey {
    /// 与工作树写入令牌独立的完整列表版本。
    pub token: String,
    /// 用户看到的零基序号，不能单独用于寻址。
    pub index: u32,
    /// 本次选择的原始搁置提交。
    pub oid: String,
}

/// 校验当前工作树和列表再按固定提交读取，不让前端传入任意修订表达式。
fn stash_root(
    project: &Path,
    expected: &str,
    source: &StashKey,
) -> Result<std::path::PathBuf, String> {
    let root = std::path::PathBuf::from(write::checked_snapshot(project, expected)?.root);
    stash::verify(&root, &source.token, source.index, &source.oid)?;
    Ok(root)
}

/// 查看完整搁置的分层清单，不允许通过序号读取已移动的记录。
pub fn stash_files(
    project: &Path,
    expected: &str,
    source: &StashKey,
) -> Result<Vec<GitChange>, String> {
    stash_view::files(&stash_root(project, expected, source)?, &source.oid)
}

/// 读取一项只读差异。路径、改动层和原名在生成补丁前再次按树核对。
pub fn stash_diff(
    project: &Path,
    expected: &str,
    source: &StashKey,
    change: &GitChange,
) -> Result<GitDiff, String> {
    stash_view::diff(&stash_root(project, expected, source)?, &source.oid, change)
}

/// 单次预览允许发送到桌面的最大字节数，超过后提示用户用编辑器查看。
const PREVIEW_LIMIT: usize = 256 * 1024;
/// 状态清单单独设置上限，正常的大仓库可返回数万个文件名。
const STATUS_LIMIT: usize = 32 * 1024 * 1024;
/// Git 诊断最多保留的字节数，避免错误输出占满内存。
const ERROR_LIMIT: usize = 8192;
/// 单页提交元数据及引用快照各自允许的最大输出，不随整个提交历史的大小增长。
const METADATA_LIMIT: usize = 8 * 1024 * 1024;

/// 文件的比较层，决定比较 HEAD 与暂存区、暂存区与磁盘，还是预览未跟踪内容。
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GitLayer {
    /// 当前提交与暂存区之间的变化。
    Staged,
    /// 暂存区与工作树之间的变化。
    Unstaged,
    /// 尚未进入暂存区的文件。
    Untracked,
}

/// 某一比较层中的文件，同一路径可以分别存在于已暂存和未暂存层。
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitChange {
    /// 从工作树根目录开始的当前相对路径，保留 Git 给出的原始字符。
    pub path: String,
    /// 重命名、复制前的路径，仅在对应变化所在的层返回。
    pub original_path: Option<String>,
    /// 该条变化实际比较的两侧。
    pub layer: GitLayer,
    /// Git 状态字符，例如 M 修改、A 新增、D 删除、R 重命名、U 冲突或 ? 未跟踪。
    pub status: char,
}

/// 当前选中项目所属工作树的只读快照。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRepository {
    /// Git 实际识别的工作树根目录，项目可以只是它的一个子目录。
    pub root: String,
    /// 分支名；分离 HEAD 时返回当前提交的短标识。
    pub branch: String,
    /// branch 表示普通分支，unborn 表示尚无提交，detached 表示分离 HEAD。
    pub head_state: &'static str,
    /// 与写入令牌同次读取的完整 HEAD 标识，供新分支和冲突历史核对使用，尚未提交时为空。
    #[serde(skip)]
    head_oid: Option<String>,
    /// 绑定工作树、分支、HEAD 和各暂存文件内容，读取暂存补丁后及写入前核对。
    pub write_token: String,
    /// 各比较层的文件记录，不携带文件内容。
    pub changes: Vec<GitChange>,
    /// 改动页的只读现场提示。普通仓库省略此字段，不参与写入令牌或操作授权。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_state: Option<merge_state::MergeState>,
    /// 仅本进程产生且索引仍匹配的搁置冲突可以走单文件处理入口。
    pub stash_conflict: bool,
}

/// 按需查询的单文件预览。
#[derive(Debug, Serialize)]
pub struct GitDiff {
    /// patch 为 Git 补丁，text 为新文件文本，binary、large、notice 为展示提示。
    pub kind: &'static str,
    /// 未省略的补丁、文本内容，或与当前文件对应的中文提示。
    pub content: String,
}

impl GitDiff {
    /// 封装文本或提示，使所有预览共用同一传输格式。
    fn new(kind: &'static str, content: impl Into<String>) -> Self {
        Self {
            kind,
            content: content.into(),
        }
    }

    /// 数据超过预览预算时返回完整提示，不发送截断的补丁。
    fn large() -> Self {
        Self::new("large", "文件内容或差异超过 256 KiB，请在编辑器中查看。")
    }
}

/// Git 子进程结果，标准输出至多比指定上限多一个字节，用于判断预览溢出。
struct GitOutput {
    /// 命令退出状态，达到输出上限时可能已主动终止进程。
    status: ExitStatus,
    /// 命令的原始输出，文件名与状态以 NUL 分隔。
    stdout: Vec<u8>,
    /// 面向用户的原始诊断，保留权限错误、仓库损坏等具体信息。
    stderr: String,
}

impl GitOutput {
    /// Git for Windows 会对某些管理路径按字节计长。仓库仍在磁盘上，不能把这类
    /// 失败当作普通目录。只匹配 Git 自己的完整诊断，保留其他失败的原有处理。
    fn directory_hint(&self) -> Option<&'static str> {
        (self.status.code() == Some(128)
            && self.stdout.is_empty()
            && self.stderr.trim_end() == "fatal: '$GIT_DIR' too big")
            .then_some("Git 无法读取过长的仓库管理路径。请核对主仓库所在路径和关联工作树的 core.worktree 设置，确认终端可运行 git status 后重新读取。")
    }

    /// 检查退出状态，同时给可预期的普通目录和裸仓库提供中文说明。
    fn checked(self) -> Result<Vec<u8>, String> {
        if self.status.success() {
            return Ok(self.stdout);
        }
        if let Some(hint) = self.directory_hint() {
            return Err(hint.into());
        }
        if self.stderr.contains("not a git repository") {
            return Err("这个项目目录不属于 Git 仓库。".into());
        }
        if self.stderr.contains("must be run in a work tree") {
            return Err("这个目录没有可查看的 Git 工作树。".into());
        }
        if self.stderr.contains("clean filter") && self.stderr.contains("failed") {
            return Err("文件需要外部 Git 内容过滤器，无法在只读模式中准确比较。".into());
        }
        Err(format!("Git 查询失败：{}", self.stderr.trim()))
    }
}

/// 创建统一的本地命令环境。清除继承的仓库定位变量，禁止 Git 联网或按需下载缺失对象。
fn git_command(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            cmd.env_remove(key);
        }
    }
    cmd.current_dir(dir)
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .args([
            "--no-pager",
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.quotePath=false",
            "-c",
            "color.ui=false",
            "-c",
            "diff.suppressBlankEmpty=false",
            "-c",
            "diff.orderFile=/dev/null",
        ])
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 桌面版在后台查询，不为每次文件选择弹出命令行窗口。
        cmd.creation_flags(0x08000000);
    }
    cmd
}

/// 有界并行读取 stdout 和 stderr，避免巨大差异滞留内存或任一管道阻塞子进程。
fn run(mut cmd: Command, limit: usize) -> Result<GitOutput, String> {
    // 显式传输的本地复查共享任务预算，普通浏览查询不创建额外的作业。
    if let Some((stop, remaining)) = transfer::query_budget() {
        return fetch_process::monitor(cmd, &stop, remaining, Some(limit));
    }
    run_with_input(&mut cmd, limit, None)
}

/// 读取一次固定大小的结构化输出，拒绝将截断的引用列表或文件清单当作完整快照。
fn bounded(cmd: Command, limit: usize, context: &str) -> Result<Vec<u8>, String> {
    let output = run(cmd, limit)?;
    if output.stdout.len() > limit {
        return Err(format!("{context}超过读取上限。"));
    }
    output.checked()
}

/// 用户需要通过名称辨认目标。控制符、零宽分隔符和双向格式符会隐藏路径边界或颠倒显示顺序。
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}' | '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}'
        )
}

/// 仅接受完整的小写 SHA-1 或 SHA-256 标识，禁止以选项、短哈希或动态引用代替提交。
fn validate_oid(oid: &str) -> Result<(), String> {
    if matches!(oid.len(), 40 | 64)
        && oid
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err("提交标识无效，请刷新后重试。".into())
    }
}

/// 长引用列表走 stdin，避免 Windows 命令行长度限制。独立写入线程与输出读取并行，
/// 使 Git 提早报错或结果超限时不会阻塞调用方。
fn run_with_input(
    cmd: &mut Command,
    limit: usize,
    input: Option<Vec<u8>>,
) -> Result<GitOutput, String> {
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            if cmd.get_current_dir().is_some_and(|path| !path.is_dir()) {
                "项目目录无法访问，请检查路径后重试。".to_owned()
            } else if e.kind() == io::ErrorKind::NotFound {
                "未找到 Git，请安装 Git for Windows 并重新打开应用。".to_owned()
            } else {
                format!("无法启动 Git：{e}")
            }
        })?;
    let writer = input.map(|bytes| {
        let mut stdin = child.stdin.take().expect("已请求 stdin 管道");
        thread::spawn(move || stdin.write_all(&bytes))
    });
    let mut stderr = child.stderr.take().expect("已请求 stderr 管道");
    let diagnostics = thread::spawn(move || -> io::Result<String> {
        let mut head = Vec::new();
        (&mut stderr)
            .take(ERROR_LIMIT as u64)
            .read_to_end(&mut head)?;
        io::copy(&mut stderr, &mut io::sink())?;
        Ok(String::from_utf8_lossy(&head).into_owned())
    });
    let mut stdout = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("已请求 stdout 管道")
        .take(limit as u64 + 1)
        .read_to_end(&mut stdout);
    if read.is_err() || stdout.len() > limit {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|e| format!("无法等候 Git 完成：{e}"))?;
    if let Some(writer) = writer {
        let written = writer
            .join()
            .map_err(|_| "写入 Git 查询条件的任务意外终止")?;
        if status.success() && stdout.len() <= limit {
            written.map_err(|e| format!("无法写入 Git 查询条件：{e}"))?;
        }
    }
    let stderr = diagnostics
        .join()
        .map_err(|_| "读取 Git 诊断的任务意外终止")?
        .map_err(|e| format!("无法读取 Git 诊断：{e}"))?;
    read.map_err(|e| format!("无法读取 Git 结果：{e}"))?;
    Ok(GitOutput {
        status,
        stdout,
        stderr,
    })
}

/// 已解析的工作树和需要禁用的外部内容过滤器配置；服务于一次状态或差异查询。
struct Worktree {
    /// 工作树根目录，不使用共享 .git 目录来代替关联工作树。
    root: PathBuf,
    /// 逐条传给 git -c 的配置，阻止仓库配置调用外部 clean、process 等程序。
    filter_options: Vec<String>,
}

impl Worktree {
    /// Git 自己处理嵌套目录和关联工作树。所有文件路径都相对于解析出的工作树。
    fn discover(project: &Path) -> Result<Self, String> {
        Self::discover_with_dir(project).map(|(tree, _)| tree)
    }

    /// 同一进程定位两个目录，避免为关联工作树另起 Git 或在 Worktree 中缓存操作状态。
    fn discover_with_dir(project: &Path) -> Result<(Self, PathBuf), String> {
        let metadata = fs::metadata(project).map_err(|e| format!("项目目录无法访问：{e}"))?;
        if !metadata.is_dir() {
            return Err("项目路径不是目录。".into());
        }
        // 两项查询都由 Git 从同一项目目录向上定位仓库。并行执行避免用户每点一个文件
        // 都串行等待两个 Windows 进程启动；差异命令仍在已验证的根目录按字面路径执行。
        thread::scope(|scope| {
            let filters = scope.spawn(|| Self::filter_options(project));
            let config::Location { root, git_dir, .. } = config::Location::discover(project)?;
            let filter_options = filters.join().map_err(|_| "Git 配置查询意外终止")??;
            Ok((
                Self {
                    root,
                    filter_options,
                },
                git_dir,
            ))
        })
    }

    /// 按当前项目实际路径识别工作树；裸仓库、普通目录及失效目录不用于差异读取。
    fn find_root(project: &Path) -> Result<PathBuf, String> {
        let mut locate = git_command(project);
        locate.args(["rev-parse", "--show-toplevel"]);
        let bytes = run(locate, ERROR_LIMIT)?.checked()?;
        let root = std::str::from_utf8(&bytes).map_err(|_| "仓库路径编码无法识别")?;
        let root = root.strip_suffix('\n').unwrap_or(root);
        Ok(PathBuf::from(root.strip_suffix('\r').unwrap_or(root)))
    }

    /// 生成当前仓库生效的过滤器覆盖项，每次读取，包含关联工作树和条件包含的配置。
    fn filter_options(project: &Path) -> Result<Vec<String>, String> {
        // clean 过滤器也可能在 status 或 diff 中运行。若某文件确实依赖它，
        // 让 Git 报告无法比较，避免运行外部程序或把未经转换的文件误判为修改。
        let mut config = git_command(project);
        config.args([
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            r"^filter\..*\.(clean|process|smudge)$",
        ]);
        let result = run(config, PREVIEW_LIMIT)?;
        let mut drivers = BTreeSet::new();
        if result.status.code() != Some(1) {
            let list = result.checked()?;
            let names = std::str::from_utf8(&list).map_err(|_| "Git 过滤器配置编码无法识别")?;
            for key in names.split('\0') {
                if let Some((driver, _)) = key.rsplit_once('.') {
                    drivers.insert(driver.to_owned());
                }
            }
        }
        Ok(drivers
            .into_iter()
            .flat_map(|driver| {
                [
                    format!("{driver}.clean="),
                    format!("{driver}.process="),
                    format!("{driver}.smudge="),
                    format!("{driver}.required=true"),
                ]
            })
            .collect())
    }

    /// 仅接收内部固定的命令参数；文件参数由调用方在 -- 之后以独立参数传入。
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = git_command(&self.root);
        for option in &self.filter_options {
            cmd.arg("-c").arg(option);
        }
        cmd.args(args);
        cmd
    }
}

/// 读取当前工作树的 HEAD 和状态。启动首页或浏览其他项目时不调用此函数。
pub fn repository(project_path: &Path) -> Result<GitRepository, String> {
    let (tree, dir) = Worktree::discover_with_dir(project_path)?;
    let mut repo = merge_state::snapshot(&tree, &dir)?;
    repo.stash_conflict = stash_resolve::available(&repo);
    Ok(repo)
}

/// 复用已定位的工作树与过滤器配置，暂存补丁复核只需一次额外的只读状态查询。
fn read_status(tree: &Worktree) -> Result<GitRepository, String> {
    parse_status(&tree.root, &status_bytes(tree)?)
}

/// 状态列表和单个冲突共用同一组参数，确保令牌与索引各阶段来自同一份有界输出。
fn status_bytes(tree: &Worktree) -> Result<Vec<u8>, String> {
    let cmd = tree.command(&[
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--no-ahead-behind",
        "--untracked-files=all",
        "--find-renames",
        "--ignore-submodules=dirty",
    ]);
    let output = run(cmd, STATUS_LIMIT)?;
    if output.stdout.len() > STATUS_LIMIT {
        return Err("仓库改动清单超过 32 MiB，请减少工作区改动后再试。".into());
    }
    output.checked()
}

/// 普通仓库快照只保留冲突路径，不加载各阶段的正文。
fn parse_status(root: &Path, bytes: &[u8]) -> Result<GitRepository, String> {
    parse_status_with(root, bytes, |_, _| {})
}

/// 按 porcelain v2 的固定字段切分，路径可含空格、制表和换行。仅在真正的 u 记录上
/// 通知调用方，避免将 2 记录之后单独占用一个 NUL 字段的改名前路径误当作冲突。
fn parse_status_with<'a>(
    root: &Path,
    bytes: &'a [u8],
    mut unmerged: impl FnMut(&'a str, &'a str),
) -> Result<GitRepository, String> {
    let data = std::str::from_utf8(bytes).map_err(|_| "Git 状态含无法识别编码的路径")?;
    let mut records = data.split_terminator('\0');
    let (mut head, mut oid) = (None, None);
    let mut changes = Vec::new();
    // 未暂存内容可在编辑器里继续变化。写入令牌只关注提交目的地和已经暂存的内容。
    let mut version = DefaultHasher::new();
    root.hash(&mut version);
    while let Some(record) = records.next() {
        if let Some(value) = record.strip_prefix("# branch.head ") {
            head = Some(value);
        } else if let Some(value) = record.strip_prefix("# branch.oid ") {
            oid = Some(value);
        } else if let Some(path) = record.strip_prefix("? ") {
            changes.push(GitChange {
                path: path.into(),
                original_path: None,
                layer: GitLayer::Untracked,
                status: '?',
            });
        } else if !record.starts_with("# ") {
            let fields = match record.as_bytes().first() {
                Some(b'1') => 9,
                Some(b'2') => 10,
                Some(b'u') => 11,
                _ => return Err("无法识别 Git 文件状态记录。".into()),
            };
            let mut parts = record.splitn(fields, ' ');
            let kind = parts.next();
            let xy = parts.next().ok_or("Git 状态记录缺少比较层")?.as_bytes();
            // 普通/重命名记录依次给出 sub、mH、mI、mW、hH、hI，mI 与 hI 描述索引。
            let index_mode = parts.clone().nth(2);
            let index_oid = parts.clone().nth(5);
            let path = parts.nth(fields - 3).ok_or("Git 状态记录缺少路径")?;
            if kind == Some("u") {
                record.hash(&mut version);
                unmerged(path, record);
                changes.push(GitChange {
                    path: path.into(),
                    original_path: None,
                    layer: GitLayer::Unstaged,
                    status: 'U',
                });
                continue;
            }
            let original = if kind == Some("2") {
                Some(records.next().ok_or("Git 状态缺少重命名前的路径")?)
            } else {
                None
            };
            if xy.len() != 2 {
                return Err("无法识别 Git 比较层。".into());
            }
            if xy[0] != b'.' {
                (xy[0], path, index_mode, index_oid).hash(&mut version);
                if matches!(xy[0], b'R' | b'C') {
                    original.hash(&mut version);
                }
            }
            for (code, layer) in [(xy[0], GitLayer::Staged), (xy[1], GitLayer::Unstaged)] {
                if code != b'.' {
                    changes.push(GitChange {
                        path: path.into(),
                        layer,
                        status: char::from(code),
                        original_path: original
                            .filter(|_| matches!(code, b'R' | b'C'))
                            .map(str::to_owned),
                    });
                }
            }
        }
    }
    let (head, oid) = (
        head.ok_or("Git 未返回 HEAD 状态")?,
        oid.ok_or("Git 未返回提交标识")?,
    );
    let (head_state, branch) = if head == "(detached)" {
        ("detached", oid.chars().take(8).collect())
    } else if oid == "(initial)" {
        ("unborn", head.to_owned())
    } else {
        ("branch", head.to_owned())
    };
    (head, oid).hash(&mut version);
    Ok(GitRepository {
        stash_conflict: false,
        root: root.display().to_string(),
        branch,
        head_state,
        head_oid: (oid != "(initial)").then(|| oid.to_owned()),
        write_token: format!("{:016x}", version.finish()),
        changes,
        merge_state: None,
    })
}

/// 仅接受 Git 给出的相对路径，排除元数据目录、父目录、设备前缀和 Windows 备用数据流。
fn validate_path(value: &str) -> Result<(), String> {
    let path = Path::new(value);
    if value.is_empty() || value.contains('\0') || path.components().any(|part| {
        !matches!(part, Component::Normal(name) if !name.to_string_lossy().eq_ignore_ascii_case(".git"))
    }) || (cfg!(windows) && (value.contains(':') || value.contains('\\'))) {
        return Err("文件路径无效，请刷新改动列表后重试。".into());
    }
    Ok(())
}

/// 在 Windows 同时识别目录联接等重新解析点，避免预览跳出仓库。
fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// 沿工作树逐级检查路径，阻止符号链接和 Windows 联接指向仓库外的文件。
/// 调用方先验证 Git 路径并确认它仍属于该工作树。空值表示链接或非常规文件。
fn ordinary_file(root: &Path, path: &str) -> Result<Option<PathBuf>, String> {
    let mut actual = root.to_path_buf();
    for part in Path::new(path).components() {
        actual.push(part.as_os_str());
        let metadata = fs::symlink_metadata(&actual).map_err(|e| format!("无法检查文件：{e}"))?;
        if is_link(&metadata) {
            return Ok(None);
        }
    }
    Ok(actual.is_file().then_some(actual))
}

/// 仅允许打开当前改动清单中的普通文件。项目可能是子目录，因此以 Git 识别的根为界。
pub fn changed_file(project: &Path, expected_root: &str, path: &str) -> Result<PathBuf, String> {
    validate_path(path)?;
    let snapshot = repository(project)?;
    if snapshot.root != expected_root || !snapshot.changes.iter().any(|item| item.path == path) {
        return Err("仓库或文件状态已变化，请刷新改动列表。".into());
    }
    ordinary_file(Path::new(&snapshot.root), path)?
        .ok_or_else(|| "无法打开链接、目录或非常规文件。".into())
}

/// 验证仍是未跟踪文件后检查实际路径，只打开普通文件，并有界读取其当前内容。
fn preview_untracked(tree: &Worktree, path: &str) -> Result<GitDiff, String> {
    let mut list = tree.command(&["ls-files", "-z", "--others", "--exclude-standard", "--"]);
    list.arg(path);
    let output = run(list, STATUS_LIMIT)?.checked()?;
    if !output
        .split(|b| *b == 0)
        .any(|entry| entry == path.as_bytes())
    {
        return Ok(GitDiff::new("notice", "文件状态已变化，请刷新改动列表。"));
    }
    let Some(actual) = ordinary_file(&tree.root, path)? else {
        return Ok(GitDiff::new("notice", "链接或目录不可直接预览。"));
    };
    let metadata = fs::metadata(&actual).map_err(|e| format!("无法检查文件：{e}"))?;
    if metadata.len() > PREVIEW_LIMIT as u64 {
        return Ok(GitDiff::large());
    }
    let mut bytes = Vec::new();
    fs::File::open(actual)
        .and_then(|file| file.take(PREVIEW_LIMIT as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("无法读取文件：{e}"))?;
    if bytes.len() > PREVIEW_LIMIT {
        return Ok(GitDiff::large());
    }
    match std::str::from_utf8(&bytes) {
        Ok(content) if !bytes.contains(&0) => Ok(GitDiff::new("text", content)),
        _ => Ok(GitDiff::new(
            "binary",
            "二进制或非 UTF-8 文本，请在对应工具中打开。",
        )),
    }
}

/// 查询所选文件的真实差异，使用字面路径，禁用外部比较器、文本转换及网络取对象。
pub fn file_diff(
    project_path: &Path,
    layer: GitLayer,
    path: &str,
    original_path: Option<&str>,
    expected: Option<&str>,
) -> Result<GitDiff, String> {
    validate_path(path)?;
    if let Some(original) = original_path {
        validate_path(original)?;
    }
    let tree = Worktree::discover(project_path)?;
    if layer == GitLayer::Untracked {
        return preview_untracked(&tree, path);
    }
    let mut diff = tree.command(&["diff"]);
    diff.args(PATCH_OPTIONS);
    if layer == GitLayer::Staged {
        diff.arg("--cached");
    }
    diff.arg("--").arg(path);
    if let Some(original) = original_path {
        diff.arg(original);
    }
    let patch = read_patch(diff)?;
    // 补丁必须对应用户正在核对的暂存清单。只读查询不锁索引，其他层仍直接返回。
    if layer == GitLayer::Staged {
        let token = expected.ok_or("缺少暂存清单版本，请刷新改动列表。")?;
        if read_status(&tree)?.write_token != token {
            return Err("分支、HEAD 或暂存内容已变化，请刷新改动列表后重新核对。".into());
        }
    }
    Ok(patch)
}

/// 历史提交与工作树预览统一生成标准补丁，显式禁用外部工具并固定路径和增删标记。
const PATCH_OPTIONS: &[&str] = &[
    "--patch",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-relative",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--output-indicator-new=+",
    "--output-indicator-old=-",
    "--output-indicator-context= ",
    "--unified=3",
    "--inter-hunk-context=0",
    "--find-renames",
    "--ignore-submodules=dirty",
    "--submodule=short",
];

/// 只读取完整且在预算内的补丁；二进制与空结果通过既有的界面提示格式返回。
fn read_patch(diff: Command) -> Result<GitDiff, String> {
    let output = run(diff, PREVIEW_LIMIT)?;
    if output.stdout.len() > PREVIEW_LIMIT {
        return Ok(GitDiff::large());
    }
    let bytes = output.checked()?;
    if bytes.is_empty() {
        return Ok(GitDiff::new(
            "notice",
            "当前没有可显示的差异，文件状态可能已变化。",
        ));
    }
    let patch = String::from_utf8_lossy(&bytes);
    if patch
        .lines()
        .any(|line| line.starts_with("Binary files ") && line.ends_with(" differ"))
    {
        return Ok(GitDiff::new("binary", "Git 将这个文件识别为二进制文件。"));
    }
    Ok(GitDiff::new("patch", patch.into_owned()))
}

#[cfg(test)]
#[path = "git_tests.rs"]
mod tests;
