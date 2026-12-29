//! 已获取上游的离线比较和显式快进。所有写入目标由后端重新解析，界面不能指定命令或目标引用。

use super::{
    advance_guard, git_command,
    history::{incoming, CommitFile, HistoryPage},
    tracking::{self, Upstream},
    validate_oid,
    write::{checked_snapshot, git_directory, WriteGuard},
    GitDiff, GitRepository, Worktree,
};

#[path = "git_advance_transaction.rs"]
mod transaction;
use serde::{Deserialize, Serialize};
use std::{
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// 桌面进程内比较快照的版本种子。重启后旧窗口中的确认与比较范围一并失效。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 不在错误中拼接 Git 诊断，避免显示配置中的地址或钩子输出的敏感数据。
const CHANGED: &str = "工作树、分支或上游已变化，请刷新并重新预览。";
/// 分叉、无共同历史或多条最佳共同祖先都不能预测合并结果。
const NO_BASE: &str = "无法确定唯一的共同祖先，只能查看单次提交。";

/// 读取两个固定端点间的提交和文件。翻页和文件查询期间即使外部再次获取，也不能拼接不同快照的数据。
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparison {
    /// 提交列表中排除的一侧。预览上游时为本地 HEAD，预览推送时为上游。
    pub head: String,
    /// 待读取的一侧。预览上游时为上游，预览推送时为本地 HEAD。
    pub target: String,
    /// 文件比较起点。单向更新时为起始提交，分叉时只接受唯一的共同祖先。
    pub base: Option<String>,
    /// 将项目路径、工作树与三个固定端点绑定的只读版本，不用于放行写操作。
    pub version: String,
}

impl Comparison {
    /// 两种预览共用同一份查询范围。交换端点时一并交换各自独有提交数，避免误用比较基点。
    pub(super) fn between(
        project: &Path,
        root: &Path,
        head: &str,
        target: &str,
        excluded: u64,
        included: u64,
    ) -> Self {
        let base = comparison_base(root, head, target, excluded, included);
        let version = Self::stamp(project, root, head, target, base.as_deref());
        Self {
            head: head.to_owned(),
            target: target.to_owned(),
            base,
            version,
        }
    }

    /// 根据原始项目路径和 Git 定位的真实工作树生成一次只读版本，不接受任意版本表达式。
    fn stamp(project: &Path, root: &Path, head: &str, target: &str, base: Option<&str>) -> String {
        let version = VERSIONS.hash_one((project, root, head, target, base));
        format!("{version:016x}")
    }

    /// 从保存项目重新定位工作树，拒绝跨项目复用、被改写的提交标识或比较起点。
    fn root(&self, project: &Path) -> Result<PathBuf, String> {
        let root = Worktree::find_root(project).map_err(|_| CHANGED)?;
        let version = Self::stamp(
            project,
            &root,
            &self.head,
            &self.target,
            self.base.as_deref(),
        );
        if version != self.version {
            return Err(CHANGED.into());
        }
        Ok(root)
    }

    /// 按目标侧的独有提交分页，始终排除预览时另一侧的可达历史。
    pub fn page(&self, project: &Path, offset: u32, limit: u32) -> Result<HistoryPage, String> {
        incoming::page(
            &self.root(project)?,
            &self.head,
            &self.target,
            offset,
            limit,
        )
    }

    /// 仅比较起点和终点两棵树，排除中间提交里后来又撤销的文件改动。
    pub fn files(&self, project: &Path) -> Result<Vec<CommitFile>, String> {
        incoming::files(
            &self.root(project)?,
            self.base.as_deref().ok_or(NO_BASE)?,
            &self.target,
        )
    }

    /// 补丁按需读取，不携带索引和工作区内容。重命名同时传递比较两侧的字面路径。
    pub fn diff(
        &self,
        project: &Path,
        path: &str,
        original_path: Option<&str>,
    ) -> Result<GitDiff, String> {
        incoming::diff(
            &self.root(project)?,
            self.base.as_deref().ok_or(NO_BASE)?,
            &self.target,
            path,
            original_path,
        )
    }
}

/// 用户可见的上游快照。即使存在文件冲突或已分叉，仍可查看提交和可确定的文件变化。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvancePreview {
    /// Git 实际定位的工作树目录，可能是项目的上级目录。
    pub root: String,
    /// 当前检出的本地分支。
    pub branch: String,
    /// 上游的本地显示名称，不包含远端地址。
    pub upstream: String,
    /// 本地独有提交数，非零时不允许把本地分支移动到上游。
    pub ahead: u64,
    /// 上游独有提交数，同时作为分页的总数。
    pub behind: u64,
    /// 绑定项目和固定端点的只读查询参数。
    pub comparison: Comparison,
    /// 无法快进时给出的中文说明，预览接口不在受阻时发放写入版本。
    pub blocked_reason: Option<String>,
    /// 只用于确认快进的独立版本。执行前必须在仓库锁内重新生成并比对。
    pub token: Option<String>,
}

/// 读取真实公共目录。关联工作树的索引各自独立，但分支、上游和配置由同一仓库共享。
fn common_dir(root: &Path) -> Result<PathBuf, String> {
    git_directory(root, "--git-common-dir")?
        .canonicalize()
        .map_err(|_| CHANGED.into())
}

/// 单向历史的共同祖先由可达性计数确定，分叉时必须明确只有一个最佳基点。
fn comparison_base(
    root: &Path,
    head: &str,
    target: &str,
    ahead: u64,
    behind: u64,
) -> Option<String> {
    if ahead == 0 {
        return Some(head.to_owned());
    }
    if behind == 0 {
        return Some(target.to_owned());
    }
    let base = tracking::line(
        root,
        &[
            "-c",
            "core.warnAmbiguousRefs=false",
            "merge-base",
            "--all",
            head,
            target,
        ],
    )
    .ok()??;
    validate_oid(&base).ok()?;
    Some(base)
}

/// 同一次比较的原生状态。只有预览成功、用户确认、写入锁内复查也成功后才使用其中的目标。
struct Plan {
    /// 当前真实工作树的本地状态，含暂存内容版本。
    snapshot: GitRepository,
    /// 在该工作树的 HEAD 上解析出的完整上游映射。
    pair: Upstream,
    /// 简洁的上游名称，仅用于预览说明。
    upstream: String,
    /// 当前分支独有提交数量。
    ahead: u64,
    /// 本机跟踪分支独有提交数量。
    behind: u64,
    /// 关联工作树共享的仓库写入互斥键。
    common: PathBuf,
}

impl Plan {
    /// 通过项目重新定位工作树和索引，核对跟踪快照与用户看到的工作台版本是否仍然一致。
    fn read(project: &Path, expected: &str) -> Result<Self, String> {
        let snapshot = checked_snapshot(project, expected)?;
        let tracking = tracking::read(project)?;
        let message = match tracking.state {
            "unborn" => "首次提交后才能比较上游。",
            "detached" => "HEAD 已分离，请先切换到本地分支。",
            "none" => "当前分支未设置上游，请先在 Git 中设置跟踪分支。",
            "gone" => "本机没有对应的上游引用，请先获取并核对跟踪配置。",
            _ => "无法确认当前上游，请检查本机引用和跟踪配置后重试。",
        };
        let pair = tracking.pair.ok_or(message)?;
        if tracking.root != snapshot.root
            || tracking.branch != snapshot.branch
            || snapshot.head_state != "branch"
            || snapshot.head_oid.as_deref() != Some(&pair.head)
        {
            return Err(CHANGED.into());
        }
        Ok(Self {
            common: common_dir(Path::new(&snapshot.root))?,
            snapshot,
            pair,
            upstream: tracking.upstream.ok_or(message)?,
            ahead: tracking.ahead.ok_or(message)?,
            behind: tracking.behind.ok_or(message)?,
        })
    }

    /// 版本不仅覆盖两个提交，还包含工作树、用户选择的项目、分支、上游映射及索引版本。
    fn token(&self, project: &Path) -> String {
        let version = VERSIONS.hash_one((
            project,
            &self.common,
            &self.snapshot.root,
            &self.snapshot.branch,
            &self.snapshot.write_token,
            &self.pair,
            self.ahead,
            self.behind,
        ));
        format!("{version:016x}")
    }

    /// Git 的上游查询只返回第一条映射。每次最终核对都需单独确认唯一性及 HEAD 的直接指向。
    fn verify_branch(&self) -> Result<(), String> {
        let root = Path::new(&self.snapshot.root);
        let branch = &self.snapshot.branch;
        let reference = format!("refs/heads/{branch}");
        if !self.pair.direct || !self.pair.source.starts_with("refs/heads/") {
            return Err("当前分支或上游使用间接引用，无法安全快进。".into());
        }
        let key = format!("branch.{branch}.merge");
        if tracking::line(root, &["config", "--get-all", &key])
            .ok()
            .flatten()
            .as_deref()
            != Some(&self.pair.source)
        {
            return Err("无法确定唯一上游，请检查当前分支的跟踪配置。".into());
        }
        let current = tracking::line(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"])?;
        if current.as_deref() != Some(&reference) {
            return Err(CHANGED.into());
        }
        // 计数和文件检查可能耗时。最后一条查询不再计算历史，直接核对当前分支、旧值和全部有效映射。
        let row = tracking::branch_record(root, &reference)?.ok_or(CHANGED)?;
        if !row.split('\0').eq([
            "*",
            self.pair.head.as_str(),
            self.pair.reference.as_str(),
            self.pair.remote.as_str(),
            self.pair.source.as_str(),
            "",
        ]) {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    /// 快进仅支持唯一的直接上游和已知的真实祖先关系。分叉、同步或操作进行中均保留只读预览。
    fn ready(&self, project: &Path) -> Result<(), String> {
        if self.behind == 0 {
            return Err(if self.ahead == 0 {
                "本地分支与已获取的上游一致。"
            } else {
                "本地分支领先，上游没有新提交。"
            }
            .into());
        }
        if self.ahead > 0 {
            return Err("分支已分叉，无法快进。请在终端核对两侧提交后处理。".into());
        }
        self.verify_branch()?;
        let root = Path::new(&self.snapshot.root);
        transaction::check_format(root)?;
        let ancestor = tracking::query(
            root,
            &[
                "-c",
                "core.warnAmbiguousRefs=false",
                "merge-base",
                "--is-ancestor",
                &self.pair.head,
                &self.pair.target,
            ],
        )?;
        if ancestor.is_none() || self.pair.head == self.pair.target {
            return Err("无法确认当前提交是上游的祖先，请刷新后重新预览。".into());
        }
        // 工作区的普通 status 和用户自己的 Git 可能启用了替换对象。它们与原始提交树不一定一致。
        let replacements = tracking::line(
            root,
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)",
                "--",
                "refs/replace",
            ],
        )?;
        if replacements.as_deref() != Some("")
            || self
                .common
                .join("info/grafts")
                .try_exists()
                .map_err(|_| CHANGED)?
        {
            return Err("仓库使用替换引用或自定义提交关系，请在终端核对后处理。".into());
        }
        advance_guard::check(
            project,
            root,
            &self.snapshot,
            &self.pair.head,
            &self.pair.target,
        )
    }
}

/// 预览不获取远端、不启动写命令，也不会自动合入。文件风险仅限制确认，不妨碍查看上游。
pub fn preview(project: &Path, expected: &str) -> Result<AdvancePreview, String> {
    let plan = Plan::read(project, expected)?;
    let root = Path::new(&plan.snapshot.root);
    let comparison = Comparison::between(
        project,
        root,
        &plan.pair.head,
        &plan.pair.target,
        plan.ahead,
        plan.behind,
    );
    let blocked_reason = plan.ready(project).err();
    let token = blocked_reason.is_none().then(|| plan.token(project));
    Ok(AdvancePreview {
        root: plan.snapshot.root,
        branch: plan.snapshot.branch,
        upstream: plan.upstream,
        ahead: plan.ahead,
        behind: plan.behind,
        comparison,
        blocked_reason,
        token,
    })
}

/// 只接受已确认的分支及两个固定端点。遇到钩子或外部操作产生的其他结果时保留现场。
fn at_target(plan: &Plan) -> Result<bool, String> {
    let root = Path::new(&plan.snapshot.root);
    let branch = format!("refs/heads/{}", plan.snapshot.branch);
    let current = tracking::line(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"]);
    let head = tracking::line(root, &["show-ref", "--verify", "--hash", "--", "HEAD"]);
    let (Ok(Some(current)), Ok(Some(head))) = (current, head) else {
        return Err("已执行 Git 命令，但无法复核 HEAD。请检查工作树、索引和分支后再操作。".into());
    };
    if current != branch || (head != plan.pair.head && head != plan.pair.target) {
        return Err(
            "快进期间分支或 HEAD 发生其他变化，请检查钩子和当前工作树，不要直接重试。".into(),
        );
    }
    Ok(head == plan.pair.target)
}

/// 按已确认的本机上游执行一次快进。与获取、提交和配置变更共用仓库锁，不排队执行过期意图。
pub fn apply(project: &Path, expected: &str, token: &str) -> Result<Option<String>, String> {
    let common = common_dir(&Worktree::find_root(project)?)?;
    let guard = WriteGuard::repository(&common)?;
    let plan = Plan::read(project, expected)?;
    if plan.common != common || plan.token(project) != token {
        return Err(CHANGED.into());
    }
    plan.ready(project)?;
    transaction::apply(&plan, project, expected, token, &guard)
}
