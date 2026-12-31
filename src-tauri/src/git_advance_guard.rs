//! 快进前的只读覆盖检查。只比较已确认的两个本地提交，不更新索引、引用或工作树。

use super::{
    bounded, branches, git_command, is_link, validate_oid, validate_path, write::git_directory,
    GitLayer, GitRepository, STATUS_LIMIT,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

/// 直接传给 ls-files 的路径参数总字节预算，给 Windows 的命令行引号、Git 选项及可执行文件路径留出余量。
const PATH_ARGUMENT_LIMIT: usize = 16 * 1024;

/// 工作树清单不完整、分支被重复检出或唯一持有者与本次操作的真实根目录不一致时，统一拒绝移动共享引用。
const CHECKOUT_CONFLICT: &str = "无法确认当前分支仅由这一棵工作树检出，请先检查关联工作树。";

/// 按 NUL 分隔的工作树记录配对路径和分支，保留路径中的空格和换行。只有目标分支的持有者需要解析
/// 真实路径，其他分支对应的离线或待清理工作树不应阻止本次快进。
pub(super) fn protect_checkout(root: &Path, branch: &str) -> Result<(), String> {
    protect_branches(root, branch, None)
}

/// 在同一份工作树清单里复核当前分支的唯一持有者，并拒绝已被检出的指定合并来源。
pub(super) fn protect_branches(
    root: &Path,
    branch: &str,
    source: Option<&str>,
) -> Result<(), String> {
    let mut command = git_command(root);
    command.args(["worktree", "list", "--porcelain", "-z"]);
    let bytes = bounded(command, STATUS_LIMIT, "关联工作树清单")?;
    let entries =
        std::str::from_utf8(&bytes).map_err(|_| "无法识别关联工作树的路径或分支编码。")?;
    let expected = format!("refs/heads/{branch}");
    let folded = expected.to_uppercase();
    let mut owner = None;
    for entry in entries.split_terminator("\0\0") {
        let mut fields = entry.split('\0');
        let path = fields
            .next()
            .and_then(|field| field.strip_prefix("worktree "))
            .ok_or(CHECKOUT_CONFLICT)?;
        for name in fields.filter_map(|field| field.strip_prefix("branch ")) {
            if source.is_some_and(|reference| {
                name == reference
                    || (cfg!(windows) && name.to_uppercase() == reference.to_uppercase())
            }) {
                return Err("所选分支被其他工作树占用，请核对后重试。".into());
            }
            if name == expected {
                if owner.replace(Path::new(path)).is_some() {
                    return Err(CHECKOUT_CONFLICT.into());
                }
            } else if cfg!(windows) && name.to_uppercase() == folded {
                // 强制检出可以绕过 Git 的名称占用检查。大小写变体在 Windows 上可能实际共用同一松散引用。
                return Err(CHECKOUT_CONFLICT.into());
            }
        }
    }
    let owner = owner
        .filter(|path| path.is_absolute())
        .ok_or(CHECKOUT_CONFLICT)?;
    let actual = owner.canonicalize().map_err(|_| CHECKOUT_CONFLICT)?;
    if actual != root.canonicalize().map_err(|_| CHECKOUT_CONFLICT)? {
        return Err(CHECKOUT_CONFLICT.into());
    }
    Ok(())
}

/// 快进还会写入 ORIG_HEAD 和当前分支。提前拒绝已有的引用锁，避免工作树更新后才发现分支不能移动。
/// ORIG_HEAD 属于本工作树，分支引用属于公共目录。reftable 用统一的表清单锁代替各分支的松散引用锁。
pub(super) fn protect_references(root: &Path, git_dir: &Path, branch: &str) -> Result<(), String> {
    validate_path(branch)?;
    let common = if git_dir
        .join("commondir")
        .try_exists()
        .map_err(|error| format!("无法检查工作树公共目录：{error}"))?
    {
        git_directory(root, "--git-common-dir")?
    } else {
        git_dir.to_path_buf()
    };
    let heads = common.join("refs/heads");
    // reftable 在 refs/heads 留下普通文件，不能将它当作目录再拼接分支名。
    let branch_lock = if heads.is_file() {
        common.join("reftable/tables.list.lock")
    } else {
        heads.join(format!("{branch}.lock"))
    };
    for (lock, name) in [
        (git_dir.join("ORIG_HEAD.lock"), "ORIG_HEAD"),
        (common.join("packed-refs.lock"), "打包引用"),
        (git_dir.join("MERGE_AUTOSTASH"), "自动搁置"),
        (branch_lock, "当前分支"),
        (git_dir.join("reftable/tables.list.lock"), "工作树引用"),
    ] {
        if lock
            .try_exists()
            .map_err(|error| format!("无法检查{name}锁：{error}"))?
        {
            return Err(format!("Git 正在更新{name}，请稍后刷新再快进。"));
        }
    }
    Ok(())
}

/// Windows 下两个尚未落盘的目标可能占用同一路径，或一个目标文件恰好是另一个目标的上级目录。
/// 为每个文件名补上目录分隔符后排序，相同路径和所有下级路径都会紧随该项，检查相邻项即可。
/// 例如 FOO/ 与 FOO/BAR/ 冲突，FOO-NEW/ 则不会误报，也不能插入两者之间掩盖冲突。
pub(super) fn protect_target_paths(paths: Vec<&str>) -> Result<(), String> {
    let mut targets: Vec<_> = paths
        .into_iter()
        .map(|path| {
            let mut key = path.to_uppercase();
            key.push('/');
            (key, path)
        })
        .collect();
    targets.sort_unstable();
    for pair in targets.windows(2) {
        if pair[1].0.starts_with(&pair[0].0) {
            return Err(format!(
                "快进目标在 Windows 上存在大小写重名或文件与目录冲突，请先核对“{}”和“{}”。",
                pair[0].1, pair[1].1
            ));
        }
    }
    Ok(())
}

/// 只沿本次变更的路径检查磁盘，不遍历被忽略目录，也不跟随符号链接或 Windows 目录联接。
/// 新增路径必须空闲，已有路径必须仍为普通文件。目录与文件互换时不能假设目录内没有本地内容。
pub(super) fn protect_path(root: &Path, path: &str, added: bool) -> Result<(), String> {
    validate_path(path)?;
    let mut actual = root.to_path_buf();
    let mut parts = Path::new(path).components().peekable();
    while let Some(part) = parts.next() {
        actual.push(part.as_os_str());
        let metadata = match fs::symlink_metadata(&actual) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound && added => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(format!("快进会影响尚未暂存的删除，请先处理此文件：{path}"));
            }
            Err(error) => return Err(format!("无法检查快进路径“{path}”：{error}")),
        };
        if parts.peek().is_some() {
            if is_link(&metadata) || !metadata.is_dir() {
                return Err(format!(
                    "快进会覆盖上级路径中的文件或链接，请先移走或备份：{}",
                    actual.display()
                ));
            }
        } else if added {
            // Git 状态不列出被忽略的文件，且同名目录中也可能仅有被忽略的内容。
            return Err(format!(
                "快进会覆盖同名文件或目录（含未跟踪和被忽略的文件），请先移走或备份：{path}"
            ));
        } else if is_link(&metadata) || !metadata.is_file() {
            return Err(format!("快进路径是目录、链接或特殊文件，请先核对：{path}"));
        }
    }
    Ok(())
}

/// 核对将被改写或删除的已跟踪条目。状态清单可能漏掉设置了 assume-unchanged 或 skip-worktree
/// 的本地修改。Windows 目标路径还可能与未出现在磁盘、也未进入状态清单的索引条目重名。
fn protect_index(
    root: &Path,
    mut tracked: BTreeSet<&str>,
    incoming: &[&str],
    local: &BTreeMap<&str, char>,
) -> Result<(), String> {
    if tracked.is_empty() && incoming.is_empty() {
        return Ok(());
    }
    let mut cmd = git_command(root);
    cmd.args(["ls-files", "--cached", "-v", "-z", "--"]);
    // 需要检查目标路径时必须在完整索引中查找被隐藏的别名。其他情况尽量缩小范围，避免超出 Windows 命令行长度。
    if incoming.is_empty()
        && tracked.iter().map(|path| path.len() + 3).sum::<usize>() <= PATH_ARGUMENT_LIMIT
    {
        cmd.args(&tracked);
    }
    let bytes = bounded(cmd, STATUS_LIMIT, "快进涉及的索引条目")?;
    let records = std::str::from_utf8(&bytes).map_err(|_| "快进索引路径编码无法识别。")?;
    let mut targets = incoming.to_vec();
    for record in records.split_terminator('\0') {
        let (tag, path) = record.split_once(' ').ok_or("无法识别快进索引条目。")?;
        if tracked.remove(path) && tag != "H" {
            return Err(format!(
                "无法确认此文件的本地改动，请先检查索引冲突或跳过检查的标记：{path}"
            ));
        }
        if !incoming.is_empty() && (tag != "H" || local.get(path) == Some(&'D')) {
            // 同一索引路径即使同时被标记和删除也只收录一次，不影响其他没有交集的文件。
            targets.push(path);
        }
    }
    if let Some(path) = tracked.first() {
        return Err(format!("快进涉及的索引条目已变化，请刷新后重试：{path}"));
    }
    protect_target_paths(targets)
}

/// 在预检和持锁执行前分别调用，调用方负责重新取得快照并验证上游、写入令牌与祖先关系。
/// 暂存内容和进行中的操作会阻止整次快进。其余改动仅在目标会触及对应路径时阻止快进。
/// 此处不执行合并，真正写入时仍需由 Git 禁止覆盖忽略文件，防止外部进程在检查后创建文件。
pub fn check(
    project: &Path,
    root: &Path,
    snapshot: &GitRepository,
    head: &str,
    target: &str,
) -> Result<(), String> {
    validate_oid(head)?;
    validate_oid(target)?;
    let git_dir = git_directory(root, "--absolute-git-dir")?;
    if let Some(reason) = branches::blocked_reason(&git_dir, snapshot)? {
        return Err(reason);
    }
    if snapshot.head_state != "branch" || snapshot.head_oid.as_deref() != Some(head) {
        return Err("当前分支或 HEAD 已变化，请刷新后重新核对快进目标。".into());
    }

    protect_references(root, &git_dir, &snapshot.branch)?;
    check_files(project, root, snapshot, head, target)
}

/// 引用事务准备钩子可在首次预检后修改工作树。持有真实索引锁及引用锁后重做覆盖检查，
/// 此时不可把本次操作自己持有的 Git 锁误判为外部写入。
pub(super) fn check_files(
    project: &Path,
    root: &Path,
    snapshot: &GitRepository,
    head: &str,
    target: &str,
) -> Result<(), String> {
    let mut local = BTreeMap::new();
    for change in &snapshot.changes {
        if change.layer == GitLayer::Staged {
            return Err("暂存区已有改动，请先提交或取消暂存后再快进。".into());
        }
        local.insert(change.path.as_str(), change.status);
        if let ('R', Some(original)) = (change.status, change.original_path.as_deref()) {
            local.insert(original, 'D');
        }
    }
    branches::protect_project(project, root, head, target)?;

    // 禁用重命名识别，让源路径按删除、目标路径按新增分别检查。NUL 分隔保留空格、换行等原始字符。
    let mut cmd = git_command(root);
    cmd.args([
        "--no-replace-objects",
        "diff-tree",
        "-r",
        "--no-commit-id",
        "--name-status",
        "-z",
        "--no-renames",
        "--no-relative",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        head,
        target,
        "--",
    ]);
    let bytes = bounded(cmd, STATUS_LIMIT, "快进改动清单")?;
    let paths = std::str::from_utf8(&bytes).map_err(|_| "快进改动路径编码无法识别。")?;
    let mut fields = paths.split_terminator('\0');
    let mut tracked = BTreeSet::new();
    let mut incoming = Vec::new();
    while let Some(status) = fields.next() {
        if !matches!(status, "A" | "M" | "D" | "T") {
            return Err("无法识别快进改动类型，请刷新后重试。".into());
        }
        let path = fields.next().ok_or("快进改动清单缺少路径。")?;
        if let Some(code) = local.get(path) {
            let kind = match code {
                'D' => "尚未暂存的删除",
                '?' => "未跟踪文件",
                _ => "本地改动",
            };
            return Err(format!("快进会覆盖{kind}，请先处理此路径：{path}"));
        }
        protect_path(root, path, status == "A")?;
        // 删除项不会出现在目标树中。其余路径之间、与隐藏索引条目之间的名称冲突都要拒绝。
        if cfg!(windows) && status != "D" {
            incoming.push(path);
        }
        if status != "A" {
            tracked.insert(path);
        }
    }
    protect_index(root, tracked, &incoming, &local)?;
    protect_checkout(root, &snapshot.branch)?;
    super::advance_content::check(root, head, target)
}

#[cfg(test)]
#[path = "git_advance_guard_tests.rs"]
mod tests;
