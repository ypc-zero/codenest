//! 从已确认的本地提交创建工作树。先以分离 HEAD 登记，不让 Git 猜分支或执行默认的硬重置。
//! 文件检出成功才在新工作树内用一次引用事务绑定分支。任何阶段失败都不逆向删除文件或引用。
use super::{
    blocked_reason, bounded, checked_snapshot, execute, git_command, validate_name,
    verify_resolution, verify_target, Worktree, WriteGuard, METADATA_LIMIT, STATUS_LIMIT,
};
use crate::git::{
    advance_guard,
    clone_source::validate_folder,
    clone_stage::{create_directory, handle_identity, Destination, Parent},
    config::Location,
    hidden,
    history::incoming,
    is_link, merge_backup, recovery_export, run_with_input, tracking,
};
use serde::Serialize;
use std::{
    collections::hash_map::DefaultHasher,
    fs::{self, File},
    hash::{Hash, Hasher},
    io,
    path::Path,
    process::Command,
};

#[cfg(test)]
#[path = "worktree_add_tests.rs"]
mod tests;

/// 确认页只展示用户指定的目标与完整提交号，不向前端暴露配置、管理目录或命令行。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 用户输入的本机绝对路径，末级目录必须尚不存在。
    pub path: String,
    /// 精确的本地分支短名，允许带层级。
    pub branch: String,
    /// 为真时从来源 HEAD 创建分支，否则只允许已存在的空闲分支。
    pub new_branch: bool,
    /// 预检时确定的完整提交标识，是唯一允许检出的起点。
    pub oid: String,
    /// 包含源仓库、写入令牌、配置、父目录身份及上述所有参数的版本。
    pub token: String,
}

/// 状态检查与确认不一致时，不能通过复用上次参数自动重试。
const CHANGED: &str = "工作树位置、分支、提交或配置已变化，请刷新后重新预检。";
/// 路径校验失败时不回显可能含有控制字符的输入。
const INVALID_PATH: &str = "请输入全新的本机绝对目录路径，父目录必须存在且不能经过链接或联接。";
/// 无法确认管理目录、引用或锁的归属时，保留所有原件。
const UNSAFE: &str = "Git 管理目录存在锁、链接或未结束的操作，无法安全添加工作树。";

/// 一次只读核对的结果。执行阶段持续持有父目录、仓库和已有管理目录的保护句柄。
struct Plan {
    /// 可交给前端的确认信息。
    preview: Preview,
    /// 独占创建目标时以该父句柄为准。
    parent: Parent,
    /// 来源工作树及其管理目录，防止经路径别名替换来源。
    _roots: Vec<Parent>,
    /// 已核对的工作树登记目录和引用上级目录。
    _dirs: Vec<File>,
    /// Git 内容过滤器覆盖项，传给所有写命令。
    tree: Worktree,
    /// 检出文件需要时间，绑定分支前再次比较完整配置和来源目录身份。
    config_version: u64,
}

/// 失效链接、权限不足等均不能解释为缺失。
fn exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(UNSAFE.into()),
    }
}

/// 复用克隆的单级名称、盘符及父目录身份检查。额外拒绝点段，避免 Path 解析时静默折叠。
fn destination(path: &str, roots: &[Parent]) -> Result<(Destination, Parent), String> {
    let target = Path::new(path);
    if !target.is_absolute()
        || path.chars().any(hidden)
        || path.ends_with(['/', '\\'])
        || path.split(['/', '\\']).any(|s| matches!(s, "." | ".."))
    {
        return Err(INVALID_PATH.into());
    }
    let folder = target
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(INVALID_PATH)?;
    validate_folder(folder)?;
    let parent = target.parent().ok_or(INVALID_PATH)?;
    let guard = Parent::open(parent).map_err(|_| INVALID_PATH)?;
    let dest = Destination::inspect(parent, folder)?;
    recovery_export::check_parent(&guard, roots)
        .map_err(|_| "目标不能位于来源工作树或 Git 管理目录内。")?;
    // 与来源无关的仓库也要保护。只读目录项，不从用户选择的外部目录启动 Git。
    for dir in parent.ancestors() {
        if exists(&dir.join(".git"))?
            || (exists(&dir.join("HEAD"))?
                && (exists(&dir.join("objects"))? || exists(&dir.join("commondir"))?))
        {
            return Err("目标不能位于其他 Git 仓库、工作树或管理目录内。".into());
        }
    }
    Ok((dest, guard))
}

/// 包含分离、锁定、失效但尚未清理的记录。新路径也不能成为已登记目录的祖先。
fn check_overlap(root: &Path, dest: &Destination) -> Result<(), String> {
    let mut cmd = git_command(root);
    cmd.args(["worktree", "list", "--porcelain", "-z"]);
    let bytes = bounded(cmd, METADATA_LIMIT, "工作树清单")?;
    let target = dest
        .resolved_target()?
        .to_str()
        .ok_or(INVALID_PATH)?
        .to_uppercase();
    let target = Path::new(&target);
    for row in std::str::from_utf8(&bytes)
        .map_err(|_| UNSAFE)?
        .split_terminator("\0\0")
    {
        let path = row
            .split('\0')
            .next()
            .and_then(|s| s.strip_prefix("worktree "))
            .ok_or(UNSAFE)?;
        let normalized = path.to_uppercase();
        let registered = Path::new(&normalized);
        if !registered.is_absolute()
            || target.starts_with(registered)
            || registered.starts_with(target)
        {
            return Err("目标与已登记的工作树重叠，请核对路径和失效记录。".into());
        }
    }
    Ok(())
}

/// 逐层固定松散引用、日志及工作树登记目录。跨工作树变基或二分可能暂时分离 HEAD，
/// 因而不能仅以清单中是否有 branch 字段判断原分支已经空闲。
fn storage(location: &Location, branch: &str) -> Result<Vec<File>, String> {
    let mut guards = Vec::new();
    let common = &location.common;
    for relative in [
        "worktrees",
        "hooks",
        &format!("refs/heads/{branch}"),
        &format!("logs/refs/heads/{branch}"),
    ] {
        let mut path = common.clone();
        for component in relative.split('/') {
            path.push(component);
            if !exists(&path)? {
                break;
            }
            let meta = fs::symlink_metadata(&path).map_err(|_| UNSAFE)?;
            if is_link(&meta)
                || (cfg!(windows)
                    && path.canonicalize().map_err(|_| UNSAFE)?.file_name() != path.file_name())
            {
                return Err(UNSAFE.into());
            }
            if !meta.is_dir() {
                if !relative.ends_with(&format!("/{branch}")) || path != common.join(relative) {
                    return Err(UNSAFE.into());
                }
                merge_backup::open_checked(&path, false, false).map_err(|_| UNSAFE)?;
                break;
            }
            guards.push(
                merge_backup::open_checked(&path, true, false)
                    .map_err(|_| UNSAFE)?
                    .0,
            );
        }
    }
    let mut admins = vec![common.clone()];
    let worktrees = common.join("worktrees");
    if exists(&worktrees)? {
        for item in fs::read_dir(worktrees).map_err(|_| UNSAFE)? {
            let path = item.map_err(|_| UNSAFE)?.path();
            guards.push(
                merge_backup::open_checked(&path, true, false)
                    .map_err(|_| UNSAFE)?
                    .0,
            );
            admins.push(path);
        }
    }
    for dir in admins {
        for marker in [
            "rebase-apply",
            "rebase-merge",
            "BISECT_START",
            "BISECT_LOG",
            "HEAD.lock",
        ] {
            if exists(&dir.join(marker))? {
                return Err(UNSAFE.into());
            }
        }
    }
    for marker in [
        "config.lock",
        "packed-refs.lock",
        "shallow.lock",
        "info/grafts",
        &format!("refs/heads/{branch}.lock"),
    ] {
        if exists(&common.join(marker))? {
            return Err(UNSAFE.into());
        }
    }
    for hook in [
        "reference-transaction",
        "post-index-change",
        "post-checkout",
    ] {
        if exists(&common.join("hooks").join(hook))? {
            return Err(format!("检测到 Git 钩子 {hook}，请先在外部核对。"));
        }
    }
    Ok(guards)
}

/// 条件包含的配置可能仅在新路径或新分支上激活。新建时额外拒绝遗留的同名分支配置，
/// 即便没有创建上游的命令也不能让新分支意外继承跟踪关系。完整配置只用于本地版本比较。
fn policy(location: &Location, branch: &str, new_branch: bool) -> Result<u64, String> {
    let root = &location.root;
    let mut version = DefaultHasher::new();
    location.config(&mut version)?;
    let mut cmd = git_command(root);
    cmd.args(["config", "--null", "--list", "--includes"]);
    let config = bounded(cmd, METADATA_LIMIT, "仓库配置").map_err(|_| "无法核对 Git 配置。")?;
    config.hash(&mut version);
    let section = format!("branch.{branch}");
    for item in config.split(|b| *b == 0) {
        let key = std::str::from_utf8(item.split(|b| *b == b'\n').next().unwrap_or_default())
            .map_err(|_| UNSAFE)?;
        if key.starts_with("includeif.")
            || key.starts_with("hook.")
            || matches!(
                key,
                "core.worktree"
                    | "core.hookspath"
                    | "core.sparsecheckout"
                    | "core.splitindex"
                    | "extensions.worktreeconfig"
                    | "extensions.refstorage"
                    | "extensions.partialclone"
            )
            || (key.starts_with("filter.")
                && !matches!(
                    key,
                    "filter.lfs.clean"
                        | "filter.lfs.smudge"
                        | "filter.lfs.process"
                        | "filter.lfs.required"
                ))
        {
            return Err(
                "检测到条件配置、钩子、自定义过滤器或特殊仓库布局，请在外部 Git 中核对。".into(),
            );
        }
        if new_branch
            && key
                .rsplit_once('.')
                .is_some_and(|(s, _)| s.eq_ignore_ascii_case(&section))
        {
            return Err("新分支已有残留配置，可能隐式关联上游，请更换名称。".into());
        }
    }
    Ok(version.finish())
}

/// 枚举固定提交里的路径，提前拒绝设备名、大小写冲突、管理目录别名和路径越界。
fn inventory(root: &Path, oid: &str) -> Result<(), String> {
    let mut cmd = git_command(root);
    cmd.args([
        "--no-replace-objects",
        "ls-tree",
        "-r",
        "-z",
        "--name-only",
        oid,
    ]);
    let bytes = bounded(cmd, STATUS_LIMIT, "目标提交文件清单")?;
    let paths = std::str::from_utf8(&bytes)
        .map_err(|_| "目标提交路径编码无法识别。")?
        .split_terminator('\0')
        .collect::<Vec<_>>();
    for name in &paths {
        for part in name.split('/') {
            validate_folder(part)?;
        }
    }
    let count = paths.len();
    advance_guard::protect_target_paths(paths)
        .map_err(|_| "目标提交存在大小写重名或文件与目录冲突。")?;
    // Git for Windows 默认配置 LFS，不能因此拒绝所有仓库。按目标提交的属性只拒绝实际
    // 依赖内容过滤器的文件，不运行 smudge，也不将 LFS 指针当作已成功检出的文件。
    if !bytes.is_empty() {
        let mut cmd = git_command(root);
        cmd.args(["--no-replace-objects", "check-attr", "--stdin", "-z"])
            .arg(format!("--source={oid}"))
            .arg("filter");
        let result = run_with_input(&mut cmd, STATUS_LIMIT, Some(bytes))?;
        if !result.status.success()
            || result.stdout.len() > STATUS_LIMIT
            || !result.stderr.is_empty()
        {
            return Err("无法离线核实目标提交的内容过滤器。".into());
        }
        let mut fields = std::str::from_utf8(&result.stdout)
            .map_err(|_| UNSAFE)?
            .split_terminator('\0');
        for _ in 0..count {
            if fields.next().is_none()
                || fields.next() != Some("filter")
                || !matches!(fields.next(), Some("unspecified" | "unset"))
            {
                return Err(
                    "目标提交依赖 Git LFS 或其他内容过滤器，请在外部 Git 中确认检出内容。".into(),
                );
            }
        }
        if fields.next().is_some() {
            return Err(CHANGED.into());
        }
    }
    Ok(())
}

/// 同时复核松散引用和已打包的名称。Windows 上等价的大小写、目录前缀和同名标签都可能
/// 在打包前后产生不同结果，不能单凭一次短名解析就创建新引用。
fn available(root: &Path, branch: &str, old: Option<&str>) -> Result<(), String> {
    verify_target(root, branch, old)?;
    verify_resolution(root, branch, old)?;
    let full = format!("refs/heads/{branch}");
    if tracking::query(root, &["symbolic-ref", "-q", "--no-recurse", &full])?.is_some() {
        return Err("分支名已被符号引用占用。".into());
    }
    let mut cmd = git_command(root);
    cmd.args(["for-each-ref", "--format=%(refname)"]);
    let bytes = bounded(cmd, METADATA_LIMIT, "本地引用名称")?;
    let folded = full.to_uppercase();
    let children = format!("{folded}/");
    let tag = format!("refs/tags/{branch}").to_uppercase();
    for name in std::str::from_utf8(&bytes).map_err(|_| UNSAFE)?.lines() {
        if old.is_some() && name == full {
            continue;
        }
        let name = name.to_uppercase();
        if name == tag
            || name == folded
            || name.starts_with(&children)
            || folded
                .strip_prefix(&name)
                .is_some_and(|tail| tail.starts_with('/'))
        {
            return Err("分支名称与现有引用重名或存在层级冲突，请核对后重试。".into());
        }
    }
    Ok(())
}

/// 预览与确认共用一次完整核验。写入令牌覆盖来源 HEAD 和暂存内容，未暂存及未跟踪改动留在原地。
fn inspect(
    project: &Path,
    expected: &str,
    path: &str,
    branch: &str,
    new_branch: bool,
    location: &Location,
) -> Result<Plan, String> {
    let root = &location.root;
    let roots = [root, &location.common, &location.git_dir]
        .into_iter()
        .map(|p| Parent::open(p).map_err(|_| UNSAFE.to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    location.verify_checkout(root, &location.git_dir)?;
    let (dest, parent) = destination(path, &roots)?;
    validate_name(root, branch)?;
    for part in branch.split('/') {
        validate_folder(part)?;
        if part.to_ascii_lowercase().ends_with(".lock") {
            return Err(UNSAFE.into());
        }
    }
    let dirs = storage(location, branch)?;
    let mut version = DefaultHasher::new();
    let config_version = policy(location, branch, new_branch)?;
    config_version.hash(&mut version);
    let tree = Worktree::discover(root)?;
    if tree.root != *root
        || tree
            .filter_options
            .iter()
            .any(|s| !s.starts_with("filter.lfs.") || s.matches('=').count() != 1)
    {
        return Err(CHANGED.into());
    }
    check_overlap(root, &dest)?;
    let full = format!("refs/heads/{branch}");
    let snapshot = checked_snapshot(project, expected)?;
    if let Some(reason) = blocked_reason(&location.git_dir, &snapshot)? {
        return Err(reason);
    }
    let head = snapshot.head_oid.ok_or(CHANGED)?;
    let oid = if new_branch {
        head.clone()
    } else {
        tracking::line(
            root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &full,
            ],
        )?
        .ok_or("目标本地分支不存在，请刷新分支列表。")?
    };
    incoming::validate_commits(root, &[&head, &oid])?;
    inventory(root, &oid)?;
    let target = (!new_branch).then_some(oid.as_str());
    available(root, branch, target)?;
    if Location::discover(project)? != *location {
        return Err(CHANGED.into());
    }
    (project, expected, path, &dest, branch, new_branch, &oid).hash(&mut version);
    Ok(Plan {
        preview: Preview {
            path: path.into(),
            branch: branch.into(),
            new_branch,
            oid,
            token: format!("{:016x}", version.finish()),
        },
        parent,
        _roots: roots,
        _dirs: dirs,
        tree,
        config_version,
    })
}

/// 只读预检，不创建目录、引用、索引或工作树登记。调用方须单独展示并确认结果。
pub fn preview(
    project: &Path,
    expected: &str,
    path: &str,
    branch: &str,
    new_branch: bool,
) -> Result<Preview, String> {
    let location = Location::discover(project)?;
    Ok(inspect(project, expected, path, branch, new_branch, &location)?.preview)
}

impl Plan {
    /// 写命令始终禁用外部钩子、替换对象、子模块递归和自动维护，不继承外部传输环境。
    fn command(&self, root: &Path) -> Command {
        let mut cmd = self.tree.command(&[]);
        cmd.current_dir(root).env("GIT_LFS_SKIP_SMUDGE", "1").args([
            "--no-replace-objects",
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
            "-c",
            "hook.reference-transaction.enabled=false",
            "-c",
            "hook.post-index-change.enabled=false",
            "-c",
            "hook.post-checkout.enabled=false",
            "-c",
            "core.protectNTFS=true",
            "-c",
            "core.protectHFS=true",
            "-c",
            "submodule.recurse=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
        ]);
        cmd
    }

    /// 只在本次独占的新目录中登记分离工作树。索引来自完整 OID，checkout-index 默认不覆盖任何已有项。
    fn populate(
        &self,
        source: &Location,
        project: &Path,
        expected: &str,
        directory: File,
    ) -> Result<(), String> {
        let Preview {
            path,
            branch,
            new_branch,
            oid,
            ..
        } = &self.preview;
        let target = Path::new(path);
        let mut register = self.command(&source.root);
        register.args([
            "worktree",
            "add",
            "--quiet",
            "--detach",
            "--no-checkout",
            "--no-guess-remote",
            "--no-relative-paths",
            "--",
            path,
            oid,
        ]);
        execute(register, None).map_err(|e| format!("登记分离工作树失败。{e}"))?;
        // Windows 的创建句柄持有 DELETE，Git 切换进工作目录时需要普通共享模式。
        // 登记完成才换为禁止换名的长期保护句柄，并核对目录标识，不能接纳同名替换目录。
        let id = handle_identity(&directory)?;
        drop(directory);
        let pin = Parent::open(target)?;
        if handle_identity(&pin.directory)? != id {
            return Err(CHANGED.into());
        }
        let linked = Location::discover(target)?;
        if linked.common != source.common || linked.git_dir == source.git_dir {
            return Err(CHANGED.into());
        }
        // Git for Windows 可能展开用户路径中的 8.3 短名。先比较真实绝对路径，再用 Git 返回
        // 的同一拼写核对双向指针，不能直接把用户输入与展开后的字符串做相等比较。
        if linked.root.canonicalize().map_err(|_| CHANGED)?
            != target.canonicalize().map_err(|_| CHANGED)?
        {
            return Err(CHANGED.into());
        }
        linked.verify_checkout(&linked.root, &linked.git_dir)?;
        let _admin = Parent::open(&linked.git_dir)?;
        merge_backup::exact_entries(target, [".git"].into_iter()).map_err(|_| CHANGED)?;
        if exists(&linked.git_dir.join("index"))? {
            return Err(CHANGED.into());
        }
        let target = &linked.root;
        // 不让两条写命令之间被换走的 .git 文件把索引或 HEAD 操作转到来源工作树。
        let linked_command = || {
            let mut cmd = self.command(target);
            cmd.env("GIT_DIR", &linked.git_dir)
                .env("GIT_WORK_TREE", target);
            cmd
        };
        let mut index = linked_command();
        index.args(["read-tree", oid]);
        execute(index, None).map_err(|e| format!("已登记分离工作树，建立新索引失败。{e}"))?;
        let mut checkout = linked_command();
        checkout.args(["checkout-index", "--all", "--index"]);
        execute(checkout, None)
            .map_err(|e| format!("已登记分离工作树，文件可能只检出了一部分。{e}"))?;

        // 文件检出期间外部客户端仍可改动引用。先复核占用与来源，再由 Git 原子校验目标旧值及新 HEAD。
        let snapshot = checked_snapshot(project, expected)?;
        if let Some(reason) = blocked_reason(&source.git_dir, &snapshot)? {
            return Err(reason);
        }
        if Location::discover(project)? != *source
            || Location::discover(target)? != linked
            || policy(source, branch, *new_branch)? != self.config_version
        {
            return Err(CHANGED.into());
        }
        let _latest = storage(source, branch)?;
        let old = (!new_branch).then_some(oid.as_str());
        available(&source.root, branch, old)?;
        let action = if *new_branch { "create" } else { "verify" };
        let full = format!("refs/heads/{branch}");
        let input = format!(
            "start\n{action} {full} {oid}\nsymref-update HEAD {full} oid {oid}\nprepare\ncommit\n"
        );
        let mut bind = linked_command();
        bind.args([
            "update-ref",
            "--no-deref",
            "--stdin",
            "-m",
            "CodeNest Worktree",
        ]);
        execute(bind, Some(&input)).map_err(|e| format!("文件已检出，分支绑定未确认。{e}"))?;
        if tracking::line(target, &["symbolic-ref", "--no-recurse", "HEAD"])?.as_deref()
            != Some(full.as_str())
        {
            return Err(CHANGED.into());
        }
        verify_resolution(target, branch, Some(oid))?;
        advance_guard::protect_checkout(target, branch)?;
        checked_snapshot(project, expected)?;
        Ok(())
    }
}

/// 用户确认后在仓库级互斥内复算令牌，独占创建末级目录。已有目标绝不接管，失败时不清理或重试。
pub fn apply(
    project: &Path,
    expected: &str,
    path: &str,
    branch: &str,
    new_branch: bool,
    token: &str,
) -> Result<Option<String>, String> {
    let location = Location::discover(project)?;
    let _guard = WriteGuard::repository(&location.common)?;
    let plan = inspect(project, expected, path, branch, new_branch, &location)?;
    if plan.preview.token != token {
        return Err(CHANGED.into());
    }
    let directory = create_directory(&plan.parent.directory, Path::new(path))
        .map_err(|e| format!("无法独占新建目标目录，未添加工作树：{e}"))?;
    match plan.populate(&location, project, expected, directory) {
        Ok(()) => Ok(None),
        Err(error) => Err(format!("已新建目录“{path}”，工作树可能仅部分登记、检出或绑定分支“{branch}”。请刷新核对目录、工作树和分支，勿重复执行。未自动清理。\n{error}")),
    }
}
