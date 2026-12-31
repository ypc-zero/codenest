//! 本地与远端分支选择和切换。写入前重新核对工作树、目标引用及关联工作树占用。

#[path = "git_branches/manage.rs"]
mod management;
pub use management::manage;

#[path = "git_branches/worktree_add.rs"]
pub mod worktree_add;

#[path = "git_remote_branches.rs"]
mod remote;
pub use remote::{remote_list, switch_tracking, RemoteBranch};

use super::{
    bounded, git_command, run, validate_oid,
    write::{active_operation, checked_snapshot, execute, git_directory, WriteGuard},
    GitLayer, GitRepository, Worktree, ERROR_LIMIT, METADATA_LIMIT, STATUS_LIMIT,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// 分支选择器中的一行。当前项由仓库的 headState 和 branch 共同确定，不能只比较提交标识。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalBranch {
    /// 精确去掉 refs/heads/ 前缀的短名，保留子层级和原始大小写。
    pub name: String,
    /// 查询时分支指向的完整提交标识，切换前须与界面所见一致。
    pub oid: String,
    /// 已检出此分支的工作树绝对路径，包含当前工作树；空闲时为 null。
    pub worktree_path: Option<String>,
}

/// 与仓库写入令牌匹配的本地分支清单。即使暂时不能切换，也允许查看各分支占用。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalBranches {
    /// 按引用名排序的本地分支，不含标签、远端跟踪引用和符号别名。
    pub branches: Vec<LocalBranch>,
    /// 对所有目标都生效的中文禁用原因，仅单个分支被占用时保持为空。
    pub blocked_reason: Option<String>,
}

/// 切换分支和快进前额外检查的工作树标记。Git 自己取得索引锁，应用只检查既有锁，绝不代为创建或移除。
const WORKTREE_BLOCKERS: &[(&str, &str)] = &[
    ("BISECT_START", "正在进行二分查找，请先结束该操作。"),
    ("BISECT_LOG", "正在进行二分查找，请先结束该操作。"),
    ("REBASE_HEAD", "正在进行变基，请先完成或中止变基。"),
    ("index.lock", "Git 暂存区正被其他操作锁定，请稍后刷新再试。"),
    ("HEAD.lock", "Git 正在更新 HEAD，请稍后刷新再试。"),
];

/// Git 操作可能随时创建或删除这些特殊引用。即使当前没有对应文件，也不能创建含义不稳定的短名。
const RESERVED_REFS: &[&str] = &[
    "HEAD",
    "ORIG_HEAD",
    "FETCH_HEAD",
    "MERGE_HEAD",
    "REBASE_HEAD",
    "REVERT_HEAD",
    "CHERRY_PICK_HEAD",
    "BISECT_HEAD",
    "AUTO_MERGE",
];

/// 分支列表、切换和快进共用操作状态判断。实际写入前必须在互斥范围内用最新快照重新计算。
pub(super) fn blocked_reason(
    git_dir: &Path,
    snapshot: &GitRepository,
) -> Result<Option<String>, String> {
    if snapshot.head_state == "unborn" {
        return Ok(Some("当前分支尚无首次提交，请先创建首次提交。".into()));
    }
    if snapshot.changes.iter().any(|item| item.status == 'U') {
        return Ok(Some("暂存区有未解决的冲突，请先处理冲突。".into()));
    }
    if let Some(operation) = active_operation(git_dir)? {
        return Ok(Some(format!("正在进行{operation}，请先完成或中止该操作。")));
    }
    for &(marker, reason) in WORKTREE_BLOCKERS {
        if git_dir
            .join(marker)
            .try_exists()
            .map_err(|e| format!("无法核对 Git 操作状态：{e}"))?
        {
            return Ok(Some(reason.into()));
        }
    }
    Ok(None)
}

/// 从 Git 的 NUL 分隔记录取得工作树路径。独立查询也能识别其他工作树已选中、尚无提交的分支，
/// 这些名称还没有 refs/heads 条目，仅靠分支列表无法防止新建同名分支影响该工作树。
fn occupations(root: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut cmd = git_command(root);
    cmd.args(["worktree", "list", "--porcelain", "-z"]);
    let bytes = bounded(cmd, METADATA_LIMIT, "关联工作树清单")?;
    let records = std::str::from_utf8(&bytes).map_err(|_| "关联工作树路径编码无法识别。")?;
    let mut result = BTreeMap::new();
    let mut path = None;
    for field in records.split_terminator('\0') {
        if let Some(value) = field.strip_prefix("worktree ") {
            path = Some(value);
        } else if let Some(name) = field.strip_prefix("branch refs/heads/") {
            result.insert(
                name.to_owned(),
                path.ok_or("工作树记录缺少路径。")?.to_owned(),
            );
        } else if field.is_empty() {
            path = None;
        }
    }
    Ok(result)
}

/// 只从 refs/heads 取直接引用。固定剥离两段前缀，避免同名标签改变 Git 的短名展示。
fn local_refs(root: &Path) -> Result<Vec<LocalBranch>, String> {
    let mut cmd = git_command(root);
    cmd.args([
        "for-each-ref",
        "--sort=refname",
        "--format=%(objectname)%00%(refname:strip=2)%00%(symref)",
        "refs/heads/",
    ]);
    let bytes = bounded(cmd, METADATA_LIMIT, "本地分支清单")?;
    let rows = std::str::from_utf8(&bytes).map_err(|_| "本地分支名称编码无法识别。")?;
    let mut branches = Vec::new();
    for row in rows.lines() {
        let (oid, rest) = row.split_once('\0').ok_or("本地分支记录缺少提交标识。")?;
        let (name, alias) = rest.split_once('\0').ok_or("本地分支记录缺少名称。")?;
        if alias.is_empty() {
            validate_oid(oid)?;
            branches.push(LocalBranch {
                name: name.to_owned(),
                oid: oid.to_owned(),
                worktree_path: None,
            });
        }
    }
    Ok(branches)
}

/// 入口仅接受保存的项目路径及当前仓库的写入令牌，拒绝把过期分支列表拼入新状态。
pub fn list(project: &Path, expected: &str) -> Result<LocalBranches, String> {
    let root = Worktree::find_root(project)?;
    let git_dir = git_directory(&root, "--absolute-git-dir")?;
    let mut branches = local_refs(&root)?;
    let mut occupied = occupations(&root)?;
    for branch in &mut branches {
        branch.worktree_path = occupied.remove(&branch.name);
    }
    let snapshot = checked_snapshot(&root, expected)?;
    Ok(LocalBranches {
        branches,
        blocked_reason: blocked_reason(&git_dir, &snapshot)?,
    })
}

/// 预先排除保留名、状态占位符、完整引用和对象标识。枚举已有分支时也使用同一套判断。
pub(super) fn ambiguous_name(name: &str) -> bool {
    name.is_empty()
        || name.trim() != name
        || name.chars().any(super::hidden)
        || name.starts_with('-')
        || RESERVED_REFS
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(reserved))
        || matches!(name, "@" | "(detached)")
        || name
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("refs/"))
        || (matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// 先按纯文本规则排除歧义。Git 会展开 @{-1}，因此还要校验格式及输出是否与输入逐字一致。
pub(super) fn validate_name(root: &Path, name: &str) -> Result<(), String> {
    if ambiguous_name(name) {
        return Err("分支名称无效或有歧义，请输入明确的本地分支短名。".into());
    }
    let mut cmd = git_command(root);
    cmd.args(["check-ref-format", "--branch", name]);
    let output = run(cmd, ERROR_LIMIT)?;
    if !output.status.success() || output.stdout.strip_suffix(b"\n") != Some(name.as_bytes()) {
        return Err("分支名称无效，请检查空格、特殊字符和分支层级。".into());
    }
    Ok(())
}

/// 强制 Git 检查短名歧义，即使用户关闭了 core.warnAmbiguousRefs 也不能静默选中同名标签或对象。
/// 创建时名称必须尚不可解析；切换时在最后一次查询中同时复核目标 OID 和完整引用，拒绝符号别名。
fn verify_resolution(root: &Path, name: &str, target_oid: Option<&str>) -> Result<(), String> {
    let mut cmd = git_command(root);
    cmd.args(["-c", "core.warnAmbiguousRefs=true", "rev-parse"]);
    if let Some(oid) = target_oid {
        // 名称已通过 --branch 且不能以连字符开头。末尾的 -- 使同名文件不会被解释成路径参数。
        cmd.args(["--revs-only", name, "--symbolic-full-name", name, "--"]);
        let output = run(cmd, ERROR_LIMIT)?;
        let full = if name.starts_with("refs/remotes/") {
            name.to_owned()
        } else {
            format!("refs/heads/{name}")
        };
        if output.status.success()
            && output.stderr.is_empty()
            && output.stdout == format!("{oid}\n{full}\n").as_bytes()
        {
            return Ok(());
        }
    } else {
        cmd.args(["--verify", "--quiet", "--end-of-options", name]);
        let output = run(cmd, ERROR_LIMIT)?;
        if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
            return Ok(());
        }
    }
    Err("分支名称有歧义或已变化，请检查同名标签、其他引用或提交标识后重试。".into())
}

/// 在执行前核对其他工作树和目标分支。Windows 文件系统往往不区分大小写，禁止创建近似重名。
fn verify_target(root: &Path, name: &str, target_oid: Option<&str>) -> Result<(), String> {
    let folded = name.to_lowercase();
    let matches_name =
        |other: &str| other == name || (cfg!(windows) && other.to_lowercase() == folded);
    let refs = local_refs(root)?;
    if let Some(oid) = target_oid {
        let branch = refs
            .iter()
            .find(|item| item.name == name)
            .ok_or("目标本地分支已不存在，请刷新分支列表。")?;
        if branch.oid != oid {
            return Err("目标分支的提交已变化，请刷新分支列表后重新核对。".into());
        }
    } else if refs.iter().any(|item| matches_name(&item.name)) {
        return Err("该本地分支已存在，请更换名称或直接切换。".into());
    }
    if let Some((_, path)) = occupations(root)?
        .iter()
        .find(|(other, _)| matches_name(other))
    {
        return Err(format!("该分支已被其他工作树占用：{path}"));
    }
    Ok(())
}

/// 从子项目切换分支或快进时，Git 可能删除该项目的最后一个受跟踪文件并一同移除目录。
/// 只拦截目标不再保留该目录、且本次检出确实涉及该路径的情况。纯本地空目录仍可保留。
pub(super) fn protect_project(
    project: &Path,
    root: &Path,
    head: &str,
    target: &str,
) -> Result<(), String> {
    protect_project_in(project, root, head, target, || git_command(root))
}

/// 目录从真实工作树解析，目标树查询可由临时对象仓提供，以便复用同一套项目入口保护。
pub(super) fn protect_project_in(
    project: &Path,
    root: &Path,
    head: &str,
    target: &str,
    command: impl Fn() -> std::process::Command,
) -> Result<(), String> {
    if project == root || head == target {
        return Ok(());
    }
    // 由 Git 解析相对目录，避免工作树通过目录联接、不同盘符大小写或反斜杠访问时误判。
    let mut prefix = git_command(project);
    prefix.args(["rev-parse", "--show-prefix"]);
    let bytes = bounded(prefix, ERROR_LIMIT, "项目相对目录")?;
    let relative = std::str::from_utf8(&bytes)
        .map_err(|_| "无法识别项目相对目录的编码。")?
        .trim_end_matches(['\n', '\r'])
        .trim_end_matches('/');
    if relative.is_empty() {
        return Ok(());
    }
    let reason = || {
        format!(
            "更新工作树后项目子目录“{relative}”可能消失或变为文件。请先在工作台中打开仓库根目录再操作：{}",
            root.display()
        )
    };
    // 文件树中仍有该目录时，通常只是内部文件增删；文件、符号链接或子模块不能作为原项目入口。
    let mut tree = command();
    tree.args(["ls-tree", "-z", "--full-tree", target, "--", relative]);
    let entry = bounded(tree, ERROR_LIMIT, "目标提交的项目目录")?;
    if entry.starts_with(b"040000 tree ") {
        return Ok(());
    }
    if !entry.is_empty() {
        return Err(reason());
    }
    // 目标没有这个目录，检查是否会移除其内容，或将任意一级上级目录替换为文件。
    // 比较两棵提交树，不因子目录里本次要保留的未跟踪或新增暂存文件而禁止无关操作。
    let mut diff = command();
    diff.args([
        "diff",
        "--name-only",
        "-z",
        "--no-renames",
        "--no-relative",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        "--diff-filter=ADT",
        head,
        target,
        "--",
    ]);
    let bytes = bounded(diff, STATUS_LIMIT, "提交间的目录变化")?;
    let paths = std::str::from_utf8(&bytes).map_err(|_| "无法识别目标提交的改动路径。")?;
    if paths.split_terminator('\0').any(|path| {
        let path = Path::new(path);
        let subdir = Path::new(relative);
        path.starts_with(subdir) || subdir.starts_with(path)
    }) {
        return Err(reason());
    }
    Ok(())
}

/// 原生 switch 在目标修改了同一文件时可能直接重建用户尚未暂存的删除。
/// 仅在出现这类删除时比较索引与目标，拒绝会被改写的路径，允许无关改动及双方都删除的路径。
fn protect_deletions(root: &Path, snapshot: &GitRepository, target: &str) -> Result<(), String> {
    let deleted: BTreeSet<_> = snapshot
        .changes
        .iter()
        .filter(|item| item.layer == GitLayer::Unstaged && item.status == 'D')
        .map(|item| item.path.as_str())
        .collect();
    if deleted.is_empty() {
        return Ok(());
    }
    let mut cmd = git_command(root);
    cmd.args([
        "diff",
        "--cached",
        "--name-only",
        "-z",
        "--diff-filter=MT",
        "--no-renames",
        "--no-relative",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        target,
        "--",
    ]);
    let paths = bounded(cmd, STATUS_LIMIT, "目标分支改动清单")?;
    let paths = std::str::from_utf8(&paths).map_err(|_| "目标分支改动路径编码无法识别。")?;
    if let Some(path) = paths
        .split_terminator('\0')
        .find(|path| deleted.contains(path))
    {
        return Err(format!("切换会覆盖尚未暂存的删除，请先处理此文件：{path}"));
    }
    Ok(())
}

/// 保留 Git 给出的冲突路径，同时解释拒绝覆盖工作区、未跟踪及忽略文件的原因。
fn switch_error(error: String) -> String {
    let reason = if error.contains("untracked working tree files") {
        "切换会覆盖或删除未跟踪文件（含忽略文件），请先移走或备份这些文件。"
    } else if error.contains("would be overwritten") || error.contains("would be removed") {
        "切换会覆盖本地改动，请先处理这些改动。"
    } else if error.contains("used by worktree") || error.contains("already checked out") {
        "目标分支已被其他工作树占用，请刷新分支列表。"
    } else {
        "分支切换未完成，请刷新并核对当前工作树。"
    };
    format!("{reason}\n{error}")
}

/// 分离 HEAD 下静默模式会连同未被引用的提交警告一起隐藏。保留原生诊断，剔除普通成功消息，
/// 并给出切换前的完整标识，方便用户从历史记录中找到仍可保存的提交。
fn detached_notice(message: String, previous_oid: &str) -> String {
    if message.contains("Warning: you are leaving") {
        return format!(
            "切换前的分离提交 {previous_oid} 没有分支指向它，请按需保留该提交。\n{message}"
        );
    }
    message
        .lines()
        .filter(|line| {
            !line.starts_with("Previous HEAD position was ")
                && !line.starts_with("Switched to branch '")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// post-checkout 在 HEAD 已切换后执行，失败退出码并不意味着分支没变。
/// 无论退出码如何，都同时核对实际符号引用和提交，禁止为恢复旧状态再执行一次危险的切换。
fn switch_result(
    root: &Path,
    name: &str,
    oid: &str,
    result: Result<String, String>,
) -> Result<Option<String>, String> {
    let mut cmd = git_command(root);
    cmd.args(["rev-parse", "HEAD", "--symbolic-full-name", "HEAD"]);
    let head = bounded(cmd, ERROR_LIMIT, "切换后的 HEAD").and_then(|bytes| {
        String::from_utf8(bytes).map_err(|_| "切换后的 HEAD 编码无法识别。".to_owned())
    });
    let head = match head {
        Ok(head) => head,
        Err(error) => {
            return match result {
                Ok(_) => Ok(Some(format!(
                    "Git 已完成切换，但无法复核 HEAD，请刷新核对。{error}"
                ))),
                Err(failure) => Err(format!(
                    "无法确认是否已切换，请刷新后再操作。{error}\n{failure}"
                )),
            }
        }
    };
    let mut lines = head.lines();
    let actual_oid = lines.next();
    let at_target = lines.next() == Some(format!("refs/heads/{name}").as_str());
    if !at_target {
        return match result {
            Ok(_) => Ok(Some(
                "Git 已执行切换，但 HEAD 当前不在目标分支，请刷新核对。".into(),
            )),
            Err(error) => Err(switch_error(error)),
        };
    }
    let mut warnings = Vec::new();
    if actual_oid != Some(oid) {
        warnings.push("目标提交已发生变化，请刷新核对当前 HEAD。".to_owned());
    }
    match result {
        Err(error) => warnings.push(format!(
            "Git 返回异常，请检查 post-checkout 钩子及工作树。\n{error}"
        )),
        Ok(message) if !message.is_empty() => warnings.push(message),
        Ok(_) => {}
    }
    Ok((!warnings.is_empty()).then(|| format!("已切换到分支“{name}”。{}", warnings.join("\n"))))
}

/// 创建只允许从界面确认过的 HEAD 出发，已有目标则必须携带其完整 OID。
/// 切换由 Git 一次完成，使用真实索引和原生覆盖保护，禁止猜测远端分支、递归更新子模块及覆盖忽略文件。
pub fn switch(
    project: &Path,
    expected: &str,
    name: &str,
    create: bool,
    target_oid: Option<&str>,
) -> Result<Option<String>, String> {
    switch_checked(project, expected, name, create, target_oid, None)
}

/// 共用工作树保护和切换结果复核。只有远端入口允许从指定上游新建分支。
fn switch_checked(
    project: &Path,
    expected: &str,
    name: &str,
    create: bool,
    target_oid: Option<&str>,
    remote: Option<remote::Selection<'_>>,
) -> Result<Option<String>, String> {
    match (create, target_oid) {
        (true, None) => {}
        (false, Some(oid)) => validate_oid(oid)?,
        (true, Some(_)) => return Err("新建分支时请勿指定本地目标提交。".into()),
        (false, None) => return Err("缺少目标分支的提交标识，请刷新分支列表。".into()),
    }
    let root = Worktree::find_root(project)?;
    let git_dir = git_directory(&root, "--absolute-git-dir")?;
    let _worktree = WriteGuard::worktree(&git_dir)?;
    validate_name(&root, name)?;
    let _branch = WriteGuard::branch(&root, name)?;
    let snapshot = checked_snapshot(&root, expected)?;
    if let Some(reason) = blocked_reason(&git_dir, &snapshot)? {
        return Err(reason);
    }
    if !create && snapshot.head_state == "branch" && snapshot.branch == name {
        return Err("当前已在该分支，无需切换。".into());
    }
    let head = snapshot
        .head_oid
        .as_deref()
        .ok_or("当前分支尚无首次提交。")?;
    verify_target(&root, name, target_oid)?;
    let destination = target_oid.or(remote.map(|r| r.oid));
    if let Some(target) = destination {
        protect_project(project, &root, head, target)?;
    }
    verify_resolution(&root, name, target_oid)?;
    // 上游匹配需要多次查询引用和配置。放在最后一轮工作树检查之前，避免查询期间新增的
    // 未暂存删除被检出覆盖。重新确认目标分支仍在原提交且没有被其他工作树占用。
    if let Some(selection) = remote {
        selection.verify(&root, name, target_oid)?;
        verify_target(&root, name, target_oid)?;
    }
    // 枚举分支、解析占用和检查项目目录期间，外部 Git 客户端仍然可以写入。
    // 重新从原项目定位工作树。未暂存删除不在令牌内，必须用最后一份状态做覆盖保护。
    let latest = checked_snapshot(project, expected)?;
    if let Some(reason) = blocked_reason(&git_dir, &latest)? {
        return Err(reason);
    }
    if remote.is_some() {
        if !latest.changes.is_empty() {
            return Err("请先处理暂存区、工作区和未跟踪文件的改动。".into());
        }
    } else if let Some(target) = target_oid {
        protect_deletions(&root, &latest, target)?;
    }
    let oid = destination.unwrap_or(head);
    let leaving_detached = destination.is_some() && snapshot.head_state == "detached";
    let mut cmd = git_command(&root);
    // 复用 Git 的离线环境，并阻止 Git LFS 在工作树检出时另行下载大文件。
    cmd.env("GIT_LFS_SKIP_SMUDGE", "1").args([
        "switch",
        if leaving_detached {
            "--no-progress"
        } else {
            "--quiet"
        },
        "--no-guess",
        "--no-overwrite-ignore",
        "--no-recurse-submodules",
    ]);
    if create {
        if let Some(selection) = remote {
            cmd.args(["--track=direct", "--create", name, selection.reference]);
        } else {
            cmd.args(["--no-track", "--create", name, oid]);
        }
    } else {
        cmd.args(["--", name]);
    }
    let mut result = execute(cmd, None);
    if leaving_detached {
        result = result.map(|message| detached_notice(message, head));
    }
    let notice = switch_result(&root, name, oid, result)?;
    if let Some(selection) = remote {
        if let Err(reason) = selection.verify(&root, name, Some(oid)) {
            return Ok(Some(format!(
                "{}切换后无法确认上游，请刷新核对。{reason}",
                notice.unwrap_or_default()
            )));
        }
    }
    Ok(notice)
}
