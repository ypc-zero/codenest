//! 单文件安全丢弃与还原。差异坐标来自暂存预览，写回和恢复共用冲突处理的文件保护。
//! 写入始终以暂存版本为参照，仅替换已固定的工作区普通文件，不执行 reset、checkout 或 add。
use super::{
    bounded,
    config::Location,
    conflict_backup::{Backup, Kind},
    conflict_file::LockedFile,
    conflict_save::{check_locks, digest, Confirmation, FileGuard},
    merge_backup::{self, identity},
    merge_state, partial, recovery_diff, GitDiff, GitRepository, Worktree, ERROR_LIMIT,
    PREVIEW_LIMIT,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// 任何过期确认都须从最新内容重新开始，禁止自动使用整份文件。
const STALE: &str = "文件、暂存区或丢弃确认已变化，请刷新后重新核对。";
/// 恢复只认对应的工作树、文件身份、索引基线和完整写回结果。
const MISMATCH: &str = "无法核实丢弃备份或文件已有后续改动，未写回。请保留现场并核对备份。";
/// 不允许把隐藏标记、索引冲突、模式异常或其他路径当作普通文本。
const UNSUPPORTED: &str = "只能处理未隐藏、已跟踪的单个普通文本文件。";

/// 丢弃请求也必须显式给出空值，拒绝缺失方向的旧客户端请求。
fn explicit_key<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(input)
}

/// 只接收相对路径和选择依据。文件原文、目标位置和备份目录由后端核实。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    /// 本次显示的 HEAD、分支及暂存版本。
    pub expected: String,
    /// 严格匹配索引中的工作树相对路径。
    pub path: String,
    /// 暂存预览提供的未暂存层原文令牌，还原时为空串。
    pub token: String,
    /// 仅增删行所在的半开区间，还原时必须为空。
    pub ranges: Vec<partial::Range>,
    /// 只接受后端生成的备份键，显式 null 表示丢弃。
    #[serde(deserialize_with = "explicit_key")]
    pub restore_key: Option<String>,
}

/// 写后回执。还原入口只需保存路径与键，无需在前端保存文件正文。
#[derive(Debug, Serialize)]
pub struct Applied {
    /// 本次已验证的明文副本所在目录。
    pub backup: PathBuf,
    /// 同时绑定原文和结果，区分同一路径多次回到同一基线。
    pub key: String,
    /// true 表示已还原丢弃前的文件。
    pub restore: bool,
}

/// 供用户确认的完整磁盘差异。还原使用与丢弃相反的实际方向。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    /// 工作树根，避免同名文件跨项目误认。
    pub root: PathBuf,
    /// 相对于根的目标路径。
    pub path: String,
    /// 一次性确认凭据，进程退出即失效。
    pub ticket: String,
    /// 当前文件的实际字节数。
    pub before_size: usize,
    /// 即将写入的字节数，允许为零。
    pub after_size: usize,
    /// 由实际原文和候选内容生成的完整差异。
    pub diff: GitDiff,
    /// 预检和执行返回同一备份标识以及操作方向。
    #[serde(flatten)]
    pub receipt: Applied,
}

/// 读回目标的 stage 0 条目。即使丢弃后工作区已经干净，仍可独立核实还原对象。
fn index_entry(tree: &Worktree, path: &str) -> Result<String, String> {
    let row = bounded(
        tree.command(&["ls-files", "-v", "--stage", "-z", "--", path]),
        ERROR_LIMIT,
        "丢弃目标索引",
    )?;
    let (meta, name) = std::str::from_utf8(&row)
        .ok()
        .and_then(|s| s.strip_suffix('\0')?.split_once('\t'))
        .ok_or(UNSUPPORTED)?;
    let oid = meta
        .strip_prefix("H 100644 ")
        .or_else(|| meta.strip_prefix("H 100755 "))
        .and_then(|s| s.strip_suffix(" 0"))
        .ok_or(UNSUPPORTED)?;
    super::validate_oid(oid)?;
    if name != path {
        return Err(UNSUPPORTED.into());
    }
    Ok(meta.to_owned())
}

/// 现场保护与选区预览共用仓库版本；操作标记缺失和清单无冲突须同时成立。
fn snapshot(tree: &Worktree, dir: &Path, expected: &str) -> Result<GitRepository, String> {
    check_locks(dir)?;
    let repo = merge_state::snapshot(tree, dir)?;
    if repo.write_token != expected {
        return Err(STALE.into());
    }
    if repo.merge_state.is_some()
        || repo.changes.iter().any(|c| c.status == 'U')
        || !merge_state::no_operation(dir)
    {
        return Err("仍有未完成的 Git 操作或冲突，请保留现场并先完成处理。".into());
    }
    Ok(repo)
}

/// 原件和结果同时入键。即使有人一起替换原件和清单，也不能套用原有回执。
fn backup_key(context: &str, original: &[u8], result: &[u8]) -> Result<String, String> {
    digest((
        context,
        format!("{:x}", Sha256::digest(original)),
        format!("{:x}", Sha256::digest(result)),
    ))
}

/// 每次预览与执行都重新获取现场。确认期间不持有用户文件或 Git 管理目录的锁。
struct Plan {
    /// 从当前项目重查得到的真实工作树。
    tree: Worktree,
    /// 本工作树的 Git 管理目录。
    dir: PathBuf,
    /// 受保护的工作区文件，不能换名或被其他进程写入。
    file: LockedFile,
    /// 当前磁盘原始字节，核验后才可覆盖。
    before: Vec<u8>,
    /// 用户即将确认或已确认的目标字节。
    after: Vec<u8>,
    /// 用于跨重启核对身份与提交基线。
    context: String,
    /// 当前索引版本、请求与文件的联合摘要，只在本次确认内有效。
    stamp: String,
    /// 方向、备份键与路径。
    receipt: Applied,
    /// 持有备份目录和所有文件，直到目标读回完成。
    backup: Option<Backup>,
    /// 持有工作树互斥、索引及管理文件句柄。
    _guard: FileGuard,
}

impl Plan {
    /// 先验证路径与工作树，再分别从锁定的索引或已核实的备份中获取候选原文。
    fn read(project: &Path, req: &Request) -> Result<Self, String> {
        merge_backup::validate_paths(vec![&req.path])?;
        if req.path.chars().any(super::hidden) {
            return Err("文件名包含无法清楚显示的字符，请在编辑器中核对。".into());
        }
        let restore = req.restore_key.is_some();
        if (restore && (!req.token.is_empty() || !req.ranges.is_empty()))
            || (!restore && (req.token.is_empty() || req.ranges.is_empty()))
        {
            return Err(STALE.into());
        }
        let (tree, dir, guard) = FileGuard::acquire(project, false)?;
        let repo = snapshot(&tree, &dir, &req.expected)?;
        let entry = index_entry(&tree, &req.path)?;
        let (before, candidate) = if restore {
            let disk = merge_backup::original(&tree.root, &req.path, PREVIEW_LIMIT)
                .map_err(|_| MISMATCH)?
                .ok_or(MISMATCH)?;
            (disk, Vec::new())
        } else {
            partial::discard_content(&tree, &req.expected, &req.path, &req.token, &req.ranges)?
        };
        let file = LockedFile::open(&tree.root, &req.path, &before)?;
        let [root, admin] = &guard.parents;
        let context = digest((
            "codenest-discard-v1",
            &tree.root,
            &dir,
            &req.path,
            &repo.branch,
            repo.head_state,
            &repo.head_oid,
            entry,
            identity(&root.directory, true)?,
            identity(&admin.directory, true)?,
            file.id(),
        ))?;
        let (after, key, backup) = if let Some(key) = &req.restore_key {
            let saved = Kind::Discard
                .protect(&dir, key, &context, &req.path, None, &before)
                .map_err(|_| MISMATCH)?;
            if backup_key(&context, &saved.original, &before)? != *key {
                return Err(MISMATCH.into());
            }
            (saved.original.clone(), key.clone(), Some(saved))
        } else {
            let key = backup_key(&context, &before, &candidate)?;
            (candidate, key, None)
        };
        let receipt = Applied {
            backup: Kind::Discard.location(&dir, &key)?,
            key,
            restore,
        };
        // 票据还固定调用项目、实际索引文件和精确选区，禁止更换操作方向或重组范围后复用。
        let ranges: Vec<_> = req.ranges.iter().map(|r| (r.start, r.end)).collect();
        let stamp = digest((
            "discard-v1",
            project,
            &req.expected,
            &req.token,
            ranges,
            &receipt.key,
            restore,
            &guard.stamps,
        ))?;
        Ok(Self {
            tree,
            dir,
            file,
            before,
            after,
            context,
            stamp,
            receipt,
            backup,
            _guard: guard,
        })
    }

    /// 其他 Git 客户端可能在准备备份时更新引用或发起操作。最后一次核对失败后保留备份。
    fn recheck(&self, project: &Path, req: &Request) -> Result<(), String> {
        Location::discover(project)?.verify_checkout(&self.tree.root, &self.dir)?;
        snapshot(&self.tree, &self.dir, &req.expected)?;
        check_locks(&self.dir)
    }
}

/// 预览不写工作树、索引或备份。只能对完整可显示的实际差异签发确认。
pub fn review(project: &Path, req: &Request) -> Result<Review, String> {
    let plan = Plan::read(project, req)?;
    let diff = recovery_diff::compare(Some(&plan.before), Some(&plan.after))?;
    if diff.kind != "patch" || diff.content.is_empty() {
        return Err("无法显示完整写回差异，请在编辑器中核对文件。".into());
    }
    plan.recheck(project, req)?;
    let ticket = Confirmation::issue(&plan.file, plan.stamp)?;
    Ok(Review {
        root: plan.tree.root,
        path: req.path.clone(),
        ticket,
        before_size: plan.before.len(),
        after_size: plan.after.len(),
        diff,
        receipt: plan.receipt,
    })
}

/// 消费一次确认，在任何写入之前保存、同步并重新核验备份。失败绝不尝试整文件回退。
pub fn apply(project: &Path, req: &Request, ticket: &str) -> Result<Applied, String> {
    let stamp = Confirmation::consume(ticket).ok_or(STALE)?;
    let mut plan = Plan::read(project, req)?;
    if plan.stamp != stamp {
        return Err(STALE.into());
    }
    let backup = plan.receipt.backup.display();
    if !plan.receipt.restore {
        plan.recheck(project, req)?;
        plan.backup = Some(
            Kind::Discard
                .protect(
                    &plan.dir,
                    &plan.receipt.key,
                    &plan.context,
                    &req.path,
                    Some(&plan.before),
                    &plan.after,
                )
                .map_err(|e| format!("{e} 未修改文件，请检查备份目录 {backup}"))?,
        );
    }
    plan.recheck(project, req)
        .map_err(|e| format!("{e} 未修改文件，请保留备份 {backup}"))?;
    plan.file
        .replace(&plan.before, &plan.after)
        .map_err(|e| format!("{e} 请保留现场并核对备份 {backup}"))?;
    Ok(plan.receipt)
}
