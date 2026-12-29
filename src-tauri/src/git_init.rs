//! 普通项目目录的 Git 初始化。预览只读，写入时独占新建管理目录，绝不重新初始化已有仓库。

use super::{
    bounded, branches, git_command, is_link, parse_status, run,
    write::{execute, git_directory, WriteGuard},
    Worktree, ERROR_LIMIT,
};
use serde::Serialize;
use std::{
    collections::{hash_map::DefaultHasher, BTreeSet},
    fs,
    hash::{Hash, Hasher},
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

/// 初始化确认框的只读快照。只有普通目录带有可用于本次写入的令牌。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitPreview {
    /// plain 可初始化，repository 已有工作树，bare 裸仓库，missingGit 缺少 Git，
    /// unavailable 项目不可访问，blocked 表示管理目录或无法安全判定的状态。
    pub kind: &'static str,
    /// 项目记录中实际选中的路径，供用户确认初始化位置。
    pub path: String,
    /// Git 在此目录下选用的初始分支短名，仅普通目录提供。
    pub default_branch: String,
    /// 当前目录已有任意类型的 .gitignore 条目，包括目录、联接和失效链接。
    pub has_ignore: bool,
    /// 绑定真实目录、默认分支及忽略文件占用状态，禁止跨目录或过期确认。
    pub token: String,
    /// 无法初始化时可直接显示的中文原因。
    pub message: String,
}

/// Git 以 C 语言环境明确报告“从此处到根目录都没有仓库”时，才继续检查磁盘标记。
const NOT_REPOSITORY: &str = "fatal: not a git repository (or any of the parent directories): .git";
/// 预览与写入阶段观察到的目录、默认分支或占用情况不一致时，要求用户重新确认。
const CHANGED: &str = "项目目录或初始化条件已变化，请刷新后重新确认。";
/// 尚无管理目录可供 Git 写入锁定位，先按真实目录登记，父子目录不能同时初始化。
static INITIALIZING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// 只在登记和释放时短暂锁表，独立目录仍可同时初始化。
struct InitGuard(PathBuf);

impl InitGuard {
    /// 同一路径的别名先归一化，避免另一个项目在本次检查期间建立祖先或子仓库。
    fn acquire(root: PathBuf) -> Result<Self, String> {
        let mut active = INITIALIZING.lock().map_err(|_| "初始化写入锁异常。")?;
        if active
            .iter()
            .any(|path| path.starts_with(&root) || root.starts_with(path))
        {
            return Err("此目录或相关的父子目录正在初始化 Git 仓库，请稍后刷新。".into());
        }
        active.insert(root.clone());
        Ok(Self(root))
    }
}

impl Drop for InitGuard {
    /// 所有退出路径只撤销本次进程内登记，不移除磁盘上的文件。
    fn drop(&mut self) {
        if let Ok(mut active) = INITIALIZING.lock() {
            active.remove(&self.0);
        }
    }
}

/// 只把明确的“不存在”视为空闲。不能跟随失效链接，也不能把无权读取当成可写。
fn occupied(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("无法检查路径“{}”：{e}", path.display())),
    }
}

/// 核对项目或新建管理目录的物理路径，拒绝已被替换成文件、链接或目录联接的入口。
fn directory(path: &Path) -> Result<PathBuf, String> {
    let metadata = fs::symlink_metadata(path).map_err(|e| format!("目录无法访问：{e}"))?;
    if !metadata.is_dir() || is_link(&metadata) {
        return Err("路径不是普通目录，可能已被替换为文件或链接。".into());
    }
    path.canonicalize()
        .map_err(|e| format!("无法定位目录：{e}"))
}

/// Git 会跳过某些损坏的 .git 目录和残缺的裸仓库。沿真实路径补查这些标记，
/// 同时保护管理目录本身、关联工作树的管理子目录以及它们的下级目录。
fn check_ancestors(root: &Path) -> Result<(), String> {
    for dir in root.ancestors() {
        let has = |name: &str| occupied(&dir.join(name));
        if dir
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
            || has(".git")?
        {
            return Err("项目或上级目录已包含 .git，或位于 Git 管理目录中，无法初始化。".into());
        }
        if (has("HEAD")? && (has("objects")? || has("refs")? || has("commondir")?))
            || (has("objects")? && has("refs")? && has("config")?)
            || (has("commondir")? && has("gitdir")?)
        {
            return Err("项目或上级目录疑似 Git 管理目录或损坏的裸仓库，请先核对。".into());
        }
    }
    Ok(())
}

/// 目录路径相同也可能已经移走重建。结合创建时间、目录项修改时间及 Unix 文件身份，
/// 让旧确认失效。读取文件内容不会改动这些目录时间，也不需要遍历项目。
fn plain_token(root: &Path, branch: &str, has_ignore: bool) -> Result<String, String> {
    check_ancestors(root)?;
    let metadata = fs::symlink_metadata(root).map_err(|e| format!("无法核对项目目录：{e}"))?;
    let modified = metadata
        .modified()
        .map_err(|e| format!("无法读取目录修改时间：{e}"))?;
    let mut version = DefaultHasher::new();
    (root, modified, branch, has_ignore).hash(&mut version);
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.creation_time().hash(&mut version);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino()).hash(&mut version);
    }
    Ok(format!("{:016x}", version.finish()))
}

/// 由 Git 读取实际生效的 init.defaultBranch 或内置默认值，禁止自行猜测分支名。
fn default_branch(project: &Path) -> Result<String, String> {
    let mut cmd = git_command(project);
    cmd.args(["var", "GIT_DEFAULT_BRANCH"]);
    let bytes = bounded(cmd, ERROR_LIMIT, "默认初始分支")?;
    let name = std::str::from_utf8(&bytes)
        .map_err(|_| "无法识别默认初始分支的编码。")?
        .trim_end_matches(['\r', '\n']);
    branches::validate_name(project, name)?;
    Ok(name.to_owned())
}

/// 只接受完整的工作树、管理目录和裸仓库三项判定。仅当 Git 明确排除仓库时返回 None，
/// 其他诊断即使含有“not a git repository”，也不允许继续初始化。
fn probe(mut cmd: Command) -> Result<Option<(&'static str, String)>, String> {
    cmd.env("GIT_DISCOVERY_ACROSS_FILESYSTEM", "1").args([
        "rev-parse",
        "--is-inside-work-tree",
        "--is-inside-git-dir",
        "--is-bare-repository",
    ]);
    let result = match run(cmd, ERROR_LIMIT) {
        // 只识别公共命令层在启动失败时返回的诊断，不对 Git 自身的 stderr 做模糊匹配。
        Err(error) if error.starts_with("未找到 Git") => return Ok(Some(("missingGit", error))),
        result => result?,
    };
    if result.status.success() && result.stderr.is_empty() {
        return Ok(Some(match result.stdout.as_slice() {
            b"true\nfalse\nfalse\n" => ("repository", "此项目已属于 Git 工作树。".into()),
            b"false\ntrue\ntrue\n" | b"false\nfalse\ntrue\n" => {
                ("bare", "此目录属于裸仓库，没有可初始化的工作树。".into())
            }
            _ => ("blocked", "此处属于 Git 管理目录或工作树状态异常。".into()),
        }));
    }
    // 工作台首次进入与手动重读应给出相同的恢复建议，不提供覆盖已有仓库的操作。
    if let Some(hint) = result.directory_hint() {
        return Err(hint.into());
    }
    if result.status.code() != Some(128)
        || !result.stdout.is_empty()
        || result.stderr.trim_end() != NOT_REPOSITORY
    {
        return Err(format!("无法确认 Git 仓库状态：{}", result.stderr.trim()));
    }
    Ok(None)
}

/// 完成只读分类，只有在 Git 与磁盘两侧均通过检查后才生成普通目录令牌。
fn classify(project: &Path, root: &Path, preview: &mut InitPreview) -> Result<(), String> {
    preview.has_ignore = occupied(&root.join(".gitignore"))?;
    if let Some((kind, message)) = probe(git_command(project))? {
        preview.kind = kind;
        preview.message = message;
        return Ok(());
    }
    let branch = default_branch(project)?;
    if directory(project)? != root {
        return Err(CHANGED.into());
    }
    preview.token = plain_token(root, &branch, preview.has_ignore)?;
    preview.default_branch = branch;
    preview.kind = "plain";
    Ok(())
}

/// 只读预览。可预期的不可用状态也返回结构化结果，前端只有收到 plain 才能展示确认操作。
pub fn inspect(project: &Path) -> Result<InitPreview, String> {
    let mut preview = InitPreview {
        kind: "blocked",
        path: project.display().to_string(),
        default_branch: String::new(),
        has_ignore: false,
        token: String::new(),
        message: String::new(),
    };
    let root = match directory(project) {
        Ok(root) => root,
        Err(error) => {
            preview.kind = "unavailable";
            preview.message = error;
            return Ok(preview);
        }
    };
    if let Err(error) = classify(project, &root, &mut preview) {
        preview.message = error;
    }
    Ok(preview)
}

/// Windows 默认允许已打开的目录被改名。初始化期间保持不共享删除权限的目录句柄，
/// 防止项目入口或刚刚独占创建的 .git 在 Git 子进程运行时被换走。
#[cfg(windows)]
fn pin_directory(path: &Path) -> Result<fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;

    /// FILE_FLAG_BACKUP_SEMANTICS 允许打开目录；FILE_FLAG_OPEN_REPARSE_POINT 禁止跟随联接。
    const DIRECTORY_FLAGS: u32 = 0x0200_0000 | 0x0020_0000;
    /// 允许正常读写，排除 FILE_SHARE_DELETE。
    const SHARE_READ_WRITE: u32 = 0x0000_0001 | 0x0000_0002;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(DIRECTORY_FLAGS)
        .open(path)
        .map_err(|e| format!("无法保护初始化目录：{e}"))
}

/// 在可选模板写入前确认 Git 解析出的工作树和管理目录都精确匹配，HEAD 仍是用户选定的
/// 初始分支且尚无提交。关闭未跟踪文件枚举，不扫描项目文件，也不创建索引。
fn verify(project: &Path, root: &Path, branch: &str) -> Result<(), String> {
    if let Some(parent) = root.parent() {
        check_ancestors(parent)?;
    }
    if directory(project)? != root
        || directory(&Worktree::find_root(project)?)? != root
        || directory(&git_directory(project, "--absolute-git-dir")?)? != root.join(".git")
    {
        return Err("工作树或 Git 管理目录已变化。".into());
    }
    // 本次初始化没有写索引。若外部工具已开始修改，避免 status 读取刚加入的文件及其过滤器。
    for entry in ["index", "index.lock", "HEAD.lock", "config.lock"] {
        if occupied(&root.join(".git").join(entry))? {
            return Err("初始化期间其他程序已修改或锁定仓库。".into());
        }
    }
    let mut cmd = git_command(project);
    cmd.args([
        "status",
        "--porcelain=v2",
        "--branch",
        "--no-ahead-behind",
        "--untracked-files=no",
        "-z",
    ]);
    let bytes = bounded(cmd, ERROR_LIMIT, "初始化后的分支状态")?;
    let status = parse_status(root, &bytes)?;
    if status.head_state != "unborn" || status.branch != branch || !status.changes.is_empty() {
        return Err("初始分支、提交或暂存区已变化。".into());
    }
    Ok(())
}

/// 桌面命令入口。先校验内置模板编号，再在初始化写锁释放前创建可选文件。
pub fn initialize_project(
    project: &Path,
    expected: &str,
    branch: &str,
    template: Option<&str>,
) -> Result<Option<String>, String> {
    super::ignore::validate(template)?;
    initialize(project, expected, branch, |root| {
        super::ignore::create(root, template)
    })
}

/// 从用户确认过的普通目录开始，仅创建仓库。回调只在初始化已核实且 .gitignore
/// 仍为空闲时执行。回调失败时保留仓库并返回警告，禁止为重试模板而再次初始化。
fn initialize(
    project: &Path,
    expected: &str,
    branch: &str,
    after_init: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Option<String>, String> {
    let root = directory(project)?;
    let _init = InitGuard::acquire(root.clone())?;
    #[cfg(windows)]
    let _project_handle = pin_directory(&root)?;
    let preview = inspect(project)?;
    if preview.kind != "plain" {
        return Err(preview.message);
    }
    if expected.is_empty() || preview.token != expected {
        return Err(CHANGED.into());
    }
    branches::validate_name(project, branch)?;
    let has_ignore = occupied(&root.join(".gitignore"))?;
    if directory(project)? != root
        || plain_token(&root, &preview.default_branch, has_ignore)? != expected
    {
        return Err(CHANGED.into());
    }
    create_repository(project, &root, branch, has_ignore, after_init)
}

/// 预检后外部工具仍可抢先创建仓库。只有独占取得管理目录后，才允许执行初始化和可选回调。
fn create_repository(
    project: &Path,
    root: &Path,
    branch: &str,
    has_ignore: bool,
    after_init: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Option<String>, String> {
    // git init 本身允许重新初始化。必须先通过单次独占建目录取得写入权，绝不能使用
    // create_dir_all，也不能对检查之后由外部工具新建的 .git 执行 Git 写入。
    let admin = root.join(".git");
    fs::create_dir(&admin).map_err(|e| format!("无法独占新建 .git，请刷新核对：{e}"))?;
    #[cfg(windows)]
    let _admin_handle = pin_directory(&admin)?;
    let _write = WriteGuard::worktree(&admin)?;
    if directory(project)? != root
        || directory(&admin)? != admin
        || fs::read_dir(&admin)
            .map_err(|e| format!("无法核对新建的 .git：{e}"))?
            .next()
            .is_some()
    {
        return Err("新建的 .git 或项目目录已变化，已停止初始化，请核对目录。".into());
    }

    // 禁用外部 Git 模板，避免从用户配置中带入钩子、引用、配置或其他未经确认的内容。
    let mut cmd = git_command(root);
    cmd.args(["init", "--quiet", "--template=", "--initial-branch", branch]);
    execute(cmd, None).map_err(|e| format!("初始化未完成，已保留 .git，请核对：{e}"))?;
    verify(project, root, branch)
        .map_err(|e| format!("Git 已执行初始化，但复核失败，已保留 .git，请刷新核对：{e}"))?;

    if has_ignore {
        return Ok(None);
    }
    let result = occupied(&root.join(".gitignore")).and_then(|present| {
        if present {
            Err(".gitignore 已被其他程序创建，原有内容已保留。".into())
        } else {
            after_init(project)
        }
    });
    Ok(result
        .err()
        .map(|error| format!("仓库已初始化，但未创建忽略文件 .gitignore：{error}")))
}

#[cfg(test)]
#[path = "git_init_tests.rs"]
mod tests;
