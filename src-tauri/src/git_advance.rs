//! 固定提交的离线比较和显式快进。所选引用只作来源，写入目标始终是后端复核的当前分支。

use super::{
    advance_guard, git_command,
    history::{self, incoming, CommitFile, HistoryPage},
    tracking::{self, Upstream},
    validate_oid,
    write::{checked_snapshot, git_directory, WriteGuard},
    GitDiff, GitRepository, Worktree,
};

#[path = "git_merge.rs"]
pub mod merge;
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
    /// 仅指定分支比较携带完整来源。分叉确认同时绑定来源和提交，缺省时沿用真实上游。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// 提交列表中排除的一侧。首次发布没有远端分支，以当前对象格式的全零标识表示。
    pub head: String,
    /// 待读取的一侧。预览上游默认取上游，预览推送默认取本地 HEAD，分叉切换时取另一端。
    pub target: String,
    /// 文件比较起点。单向更新时为起始提交，分叉时只接受唯一共同祖先，首次发布时为 Git 空树。
    pub base: Option<String>,
    /// 将比较类型、项目路径、工作树与三个固定端点绑定的只读版本，不用于放行写操作。
    pub version: String,
    /// 只在分叉主方向签发，额外绑定来源类型及引用，同一提交换来源也须刷新。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merge_version: Option<String>,
    /// 仅首次发布使用全历史和空树基点。普通比较省略该字段，两种取值均参与版本校验。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    initial: bool,
}

impl Comparison {
    /// 用同一次跟踪查询得到的完整提交和计数创建预览。只有双方都有独有提交时才提供反向范围。
    /// 两个方向共用一次基点判断（包括无法唯一确定的结果），不再解析可能已移动的分支引用。
    pub(super) fn for_branches(
        project: &Path,
        root: &Path,
        head: &str,
        target: &str,
        excluded: u64,
        included: u64,
    ) -> (Self, Option<Self>) {
        let comparison = Self::between(project, root, head, target, excluded, included);
        let reverse = (excluded > 0 && included > 0)
            .then(|| Self::pinned(project, root, target, head, comparison.base.clone()));
        (comparison, reverse)
    }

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
        Self::pinned(project, root, head, target, base)
    }

    /// 只用已固定的对象创建普通比较。方向参与版本校验，交换端点后必须重新计算版本。
    fn pinned(project: &Path, root: &Path, head: &str, target: &str, base: Option<String>) -> Self {
        let version = Self::stamp(project, root, head, target, base.as_deref(), false);
        Self {
            head: head.to_owned(),
            target: target.to_owned(),
            base,
            version,
            initial: false,
            reference: None,
            merge_version: None,
        }
    }

    /// 为已核实的本地 HEAD 创建首次发布快照。只统计该提交可达的历史，无法据此推断服务端缺少的对象数。
    /// 后续翻页和文件查询只读取固定目标，即使当前分支移动也不重新解析 HEAD。
    pub(super) fn for_publication(
        project: &Path,
        root: &Path,
        target: &str,
    ) -> Result<(Self, u64), String> {
        incoming::validate_commits(root, &[target])?;
        // 统一的离线命令将标准输入接到空设备。省略 -w，只计算当前仓库格式的空树标识，不写入对象。
        let base = tracking::line(root, &["hash-object", "-t", "tree", "--stdin"])
            .ok()
            .flatten()
            .filter(|oid| oid.len() == target.len() && validate_oid(oid).is_ok())
            .ok_or("无法确定首次发布的空树标识。")?;
        // 只传原始提交标识，忽略同名引用的歧义提示。对象丢失等错误一律拒绝发放不完整的计数。
        let count = tracking::line(
            root,
            &[
                "-c",
                "core.warnAmbiguousRefs=false",
                "rev-list",
                "--count",
                target,
                "--",
            ],
        )
        .ok()
        .flatten()
        .and_then(|line| line.parse::<u64>().ok())
        .filter(|count| *count > 0)
        .ok_or("无法统计首次发布的提交，请检查本地仓库历史是否完整。")?;
        let head = "0".repeat(target.len());
        let version = Self::stamp(project, root, &head, target, Some(&base), true);
        let comparison = Self {
            head,
            target: target.to_owned(),
            base: Some(base),
            version,
            initial: true,
            reference: None,
            merge_version: None,
        };
        Ok((comparison, count))
    }

    /// 比较类型由原生构造入口指定并独立绑定，普通范围即使传入全零标识也无法切换成首次发布。
    fn stamp(
        project: &Path,
        root: &Path,
        head: &str,
        target: &str,
        base: Option<&str>,
        initial: bool,
    ) -> String {
        let version = VERSIONS.hash_one((initial, project, root, head, target, base));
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
            self.initial,
        );
        if version != self.version {
            return Err(CHANGED.into());
        }
        // 只有原生签发的首次发布范围能跳过左侧提交校验，目标始终必须是本机完整提交。
        if self.initial {
            incoming::validate_commits(&root, &[&self.target])?;
        }
        Ok(root)
    }

    /// 普通比较排除另一侧可达的提交。首次发布以目标为唯一起点，保留合并的所有支线。
    pub fn page(&self, project: &Path, offset: u32, limit: u32) -> Result<HistoryPage, String> {
        let root = self.root(project)?;
        if self.initial {
            return history::page(&root, std::slice::from_ref(&self.target), offset, limit);
        }
        incoming::page(&root, &self.head, &self.target, offset, limit)
    }

    /// 仅比较起点和终点两棵树，排除中间提交里后来又撤销的文件改动。
    pub fn files(&self, project: &Path) -> Result<Vec<CommitFile>, String> {
        let root = self.root(project)?;
        let base = self.base.as_deref().ok_or(NO_BASE)?;
        if self.initial {
            return history::comparison_files(&root, Some(base), &self.target);
        }
        incoming::files(&root, base, &self.target)
    }

    /// 补丁按需读取，不携带索引和工作区内容。重命名同时传递比较两侧的字面路径。
    pub fn diff(
        &self,
        project: &Path,
        path: &str,
        original_path: Option<&str>,
    ) -> Result<GitDiff, String> {
        let root = self.root(project)?;
        let base = self.base.as_deref().ok_or(NO_BASE)?;
        if self.initial {
            history::validate_paths(path, original_path)?;
            return history::comparison_patch(&root, Some(base), &self.target, path, original_path);
        }
        incoming::diff(&root, base, &self.target, path, original_path)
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
    /// 分叉或指定来源时供查看本地独有历史使用，只有读取权限，不含快进或推送令牌。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverse: Option<Comparison>,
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
    tracking::unique_merge_base(root, head, target)
}

/// 同一次比较的原生状态。只有预览成功、用户确认、写入锁内复查也成功后才使用其中的目标。
struct Plan {
    /// 当前真实工作树的本地状态，含暂存内容版本。
    snapshot: GitRepository,
    /// 为真时来源由用户指定，不读取或修改当前分支的跟踪映射。
    selected: bool,
    /// 快进和合并共用的固定端点。指定来源时不使用远端名和跟踪配置字段。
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
    /// 预检、执行和事务内复核均按同一种来源重新读取，指定引用失效时禁止回退到上游。
    fn resolve(
        project: &Path,
        expected: &str,
        selection: Option<(&str, &str)>,
    ) -> Result<Self, String> {
        let Some((reference, oid)) = selection else {
            return Self::read(project, expected);
        };
        validate_oid(oid)?;
        if !(reference.starts_with("refs/heads/") || reference.starts_with("refs/remotes/"))
            || !tracking::displayable(reference)
        {
            return Err("请选择完整的本地分支或远端跟踪引用。".into());
        }
        let snapshot = checked_snapshot(project, expected)?;
        if snapshot.head_state != "branch" {
            return Err("请先检出已有提交的本地分支。".into());
        }
        let root = Path::new(&snapshot.root);
        let head = snapshot.head_oid.as_deref().ok_or(CHANGED)?;
        Self::direct_ref(root, reference, oid)?;
        let (ahead, behind) = tracking::counts(root, head, oid).ok_or(CHANGED)?;
        Ok(Self {
            selected: true,
            common: common_dir(root)?,
            pair: Upstream {
                head: head.to_owned(),
                target: oid.to_owned(),
                reference: reference.to_owned(),
                remote: String::new(),
                source: String::new(),
                direct: true,
            },
            upstream: reference.to_owned(),
            snapshot,
            ahead,
            behind,
        })
    }

    /// 精确匹配完整名称、原始对象和类型，拒绝目录前缀、符号引用及指向标签的引用。
    fn direct_ref(root: &Path, reference: &str, oid: &str) -> Result<(), String> {
        let row = tracking::line(
            root,
            &[
                "for-each-ref",
                "--count=1",
                "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
                "--",
                reference,
            ],
        )?
        .ok_or(CHANGED)?;
        if !row.split('\0').eq([reference, oid, "commit", ""]) {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    /// 指定来源时只允许干净工作树，并检查当前分支是否重复检出、来源是否已被其他工作树占用。
    fn verify_selection(&self, root: &Path, current: &str, locked: bool) -> Result<(), String> {
        if !self.snapshot.changes.is_empty() {
            return Err("工作树或暂存区有改动，请保全改动后重新比较。".into());
        }
        let source = &self.pair.reference;
        if !locked
            && self
                .common
                .join(format!("{source}.lock"))
                .try_exists()
                .map_err(|_| CHANGED)?
        {
            return Err("所选引用已锁定，请稍后重新比较。".into());
        }
        advance_guard::protect_branches(root, &self.snapshot.branch, Some(source))?;
        Self::direct_ref(root, source, &self.pair.target)?;
        Self::direct_ref(root, current, &self.pair.head)
    }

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
            selected: false,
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
            self.selected,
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
    fn verify_branch(&self, locked: bool) -> Result<(), String> {
        let root = Path::new(&self.snapshot.root);
        let branch = &self.snapshot.branch;
        let reference = format!("refs/heads/{branch}");
        let current = tracking::line(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"])?;
        if current.as_deref() != Some(&reference) {
            return Err(CHANGED.into());
        }
        if self.selected {
            return self.verify_selection(root, &reference, locked);
        }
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
            if self.selected {
                return Err("所选分支没有可合入的新提交。".into());
            }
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
        self.verify_branch(false)?;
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
        self.verify_history(root)?;
        advance_guard::check(
            project,
            root,
            &self.snapshot,
            &self.pair.head,
            &self.pair.target,
        )
    }

    /// 快进与普通合并模拟都要求原始提交关系与用户在当前仓库看到的历史一致。
    fn verify_history(&self, root: &Path) -> Result<(), String> {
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
        Ok(())
    }
}

/// 预览不获取远端、不启动写命令，也不会自动合入。文件风险仅限制确认，不妨碍查看上游。
pub fn preview(project: &Path, expected: &str) -> Result<AdvancePreview, String> {
    build_preview(project, Plan::read(project, expected)?)
}

/// 只比较侧栏所选的本机引用，不访问网络，也不要求当前分支配置上游。
pub fn branch_compare(
    project: &Path,
    expected: &str,
    reference: &str,
    oid: &str,
) -> Result<AdvancePreview, String> {
    build_preview(
        project,
        Plan::resolve(project, expected, Some((reference, oid)))?,
    )
}

/// 两种入口共用比较、保护和确认。仅指定来源时补齐纯领先方向，保持上游与推送的协议。
fn build_preview(project: &Path, plan: Plan) -> Result<AdvancePreview, String> {
    let root = Path::new(&plan.snapshot.root);
    let (mut comparison, mut reverse) = Comparison::for_branches(
        project,
        root,
        &plan.pair.head,
        &plan.pair.target,
        plan.ahead,
        plan.behind,
    );
    if plan.selected {
        comparison.reference = Some(plan.pair.reference.clone());
        if plan.ahead > 0 && plan.behind == 0 {
            reverse = Some(Comparison::pinned(
                project,
                root,
                &plan.pair.target,
                &plan.pair.head,
                comparison.base.clone(),
            ));
        }
    }
    if plan.ahead > 0 && plan.behind > 0 {
        comparison.merge_version = Some(merge::version(project, &plan, &comparison));
    }
    let blocked_reason = plan.ready(project).err();
    let token = blocked_reason.is_none().then(|| plan.token(project));
    Ok(AdvancePreview {
        root: plan.snapshot.root,
        branch: plan.snapshot.branch,
        upstream: plan.upstream,
        ahead: plan.ahead,
        behind: plan.behind,
        comparison,
        reverse,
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
    forward(project, expected, token, None)
}

/// 将当前分支快进至已确认的侧栏来源。令牌同时绑定入口、完整引用和提交。
pub fn branch_forward(
    project: &Path,
    expected: &str,
    token: &str,
    reference: &str,
    oid: &str,
) -> Result<Option<String>, String> {
    forward(project, expected, token, Some((reference, oid)))
}

/// 在同一仓库写锁下重新解析用户确认的来源，再进入引用与索引事务。
fn forward(
    project: &Path,
    expected: &str,
    token: &str,
    selection: Option<(&str, &str)>,
) -> Result<Option<String>, String> {
    let common = common_dir(&Worktree::find_root(project)?)?;
    let guard = WriteGuard::repository(&common)?;
    let plan = Plan::resolve(project, expected, selection)?;
    if plan.common != common || plan.token(project) != token {
        return Err(CHANGED.into());
    }
    plan.ready(project)?;
    transaction::apply(&plan, project, expected, token, &guard)
}
