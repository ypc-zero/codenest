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

/// 快进还会写入 ORIG_HEAD 和当前分支。提前拒绝已有的引用锁，避免工作树更新后才发现分支不能移动。
/// ORIG_HEAD 属于本工作树，分支引用属于公共目录。reftable 用统一的表清单锁代替各分支的松散引用锁。
fn protect_references(root: &Path, git_dir: &Path, branch: &str) -> Result<(), String> {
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
    // 外部工具可强制将同一分支检出到两棵树。只移动共享引用会让另一棵树的索引与 HEAD 分离。
    let mut command = git_command(root);
    command.args(["worktree", "list", "--porcelain", "-z"]);
    let entries = bounded(command, STATUS_LIMIT, "关联工作树清单")?;
    let expected = format!("branch refs/heads/{branch}");
    if entries
        .split(|byte| *byte == 0)
        .filter(|row| *row == expected.as_bytes())
        .count()
        != 1
    {
        return Err("无法确认当前分支仅由这一棵工作树检出，请先检查关联工作树。".into());
    }
    Ok(())
}

/// 只沿本次变更的路径检查磁盘，不遍历被忽略目录，也不跟随符号链接或 Windows 目录联接。
/// 新增路径必须空闲，已有路径必须仍为普通文件。目录与文件互换时不能假设目录内没有本地内容。
fn protect_path(root: &Path, path: &str, added: bool) -> Result<(), String> {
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
/// 的本地修改，只有大写 H 表示未跳过检查的普通索引条目。其他路径上的标记不影响本次快进。
fn protect_index(root: &Path, mut tracked: BTreeSet<&str>) -> Result<(), String> {
    if tracked.is_empty() {
        return Ok(());
    }
    let mut cmd = git_command(root);
    cmd.args(["ls-files", "--cached", "-v", "-z", "--"]);
    // 小批量只查询受影响的条目。路径很多时避免超过 Windows 命令行长度，改用一次有界索引查询。
    if tracked.iter().map(|path| path.len() + 3).sum::<usize>() <= PATH_ARGUMENT_LIMIT {
        cmd.args(&tracked);
    }
    let bytes = bounded(cmd, STATUS_LIMIT, "快进涉及的索引条目")?;
    let records = std::str::from_utf8(&bytes).map_err(|_| "快进索引路径编码无法识别。")?;
    for record in records.split_terminator('\0') {
        let (tag, path) = record.split_once(' ').ok_or("无法识别快进索引条目。")?;
        if tracked.remove(path) && tag != "H" {
            return Err(format!(
                "无法确认此文件的本地改动，请先检查索引冲突或跳过检查的标记：{path}"
            ));
        }
    }
    if let Some(path) = tracked.first() {
        return Err(format!("快进涉及的索引条目已变化，请刷新后重试：{path}"));
    }
    Ok(())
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
        if status != "A" {
            tracked.insert(path);
        }
    }
    protect_index(root, tracked)?;
    protect_references(root, &git_dir, &snapshot.branch)
}

#[cfg(test)]
#[path = "git_advance_guard_tests.rs"]
mod tests;
