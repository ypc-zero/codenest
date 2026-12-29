//! 查看本地独有的提交，单独确认后发送到已配置的上游，或仅新建远端同名分支。预览和分页全程离线。
//! 传输结果与本机跟踪引用的写入结果分别核对，不因本机更新失败而重复发送。

use super::{
    advance::Comparison,
    git_command,
    push_target::{self, Connection},
    push_wire::{self, Update},
    tracking::{self, Upstream},
    transfer::{self, Kind, Task},
    upstream_setup,
    write::{self, WriteGuard},
    GitRepository, Worktree,
};
use serde::Serialize;
use std::{
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// 确认仅对当前进程、当前项目和两端的固定版本有效。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 不回显连接设置、远端诊断和任何钩子原文。
const CHANGED: &str = "工作树、分支、上游或推送配置已变化，请刷新后重新预览推送。";
/// 服务端已经返回明确的成功回执，本机状态不明时必须保留外部变动。
const REFRESH: &str = "推送已成功，但本地跟踪状态未能同步。请先获取并核对分支，不要重复推送。";
/// 新分支已经发出时不得自动重发、删除远端分支，或回滚其他进程刚写入的配置。
const PUBLISHED: &str = "发布已成功，但本地跟踪设置未能核实。请先获取并核对同名远端分支。若仍无上游，可选择「关联已有上游」，不要重复发布。";
/// 上游配置和本机引用必须都处于可首次发布的状态。
const NOT_NEW: &str = "已有上游配置或同名跟踪分支。请先获取并核对跟踪设置，不能按新分支发布。若仍无上游，可选择「关联已有上游」。";

/// 浏览和确认共用的脱敏模型。普通推送默认排除已知上游，目标是实际检出的完整本地提交。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PushPreview {
    /// 完整工作树路径，子项目也明确展示受影响的仓库。
    pub root: String,
    /// 当前检出的本地短分支名。
    pub branch: String,
    /// 已有或拟建立的上游显示名。
    pub upstream: String,
    /// 普通推送由上游映射确定，首次发布由用户在已有远端中选择。
    pub remote: String,
    /// 服务端目标引用的全名，允许与本地分支不同名。
    pub destination: String,
    /// 协议与主机说明，绝不展示原始地址或认证信息。
    pub endpoint: String,
    /// 普通推送为本地独有提交总数，首次发布为当前分支可达提交总数。均用于翻页。
    pub ahead: u64,
    /// 上游独有提交数，非零时禁止推送。
    pub behind: u64,
    /// 与工作树、项目和两个提交绑定的只读查询。
    pub comparison: Comparison,
    /// 仅分叉时提供同一快照的上游独有历史，不作为推送来源、目标或确认依据。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverse: Option<Comparison>,
    /// 即使推送条件不成立，仍尽量允许查看本地提交及文件。
    pub blocked_reason: Option<String>,
    /// 仅所有本机条件通过时发放，不授权任何其他操作。
    pub token: Option<String>,
}

/// 传输参数只有原生端持有，不能让前端替换为地址、refspec 或命令选项。
struct Plan {
    /// 所有可公开的预览信息。
    view: PushPreview,
    /// 关联工作树共用的真实管理目录。
    common: PathBuf,
    /// 只在通过地址和范围检查后才存在的连接快照。
    connection: Option<Connection>,
    /// 仅首次发布且全部检查通过时，保存用于后续安装上游的配置版本。
    setup: Option<String>,
}

/// 无法完整验证检出、历史或本机策略时不发送代码。允许存在普通暂存、未暂存和未跟踪内容。
fn check_repository(root: &Path, snapshot: &GitRepository, common: &Path) -> Result<(), String> {
    let git_dir = write::git_directory(root, "--absolute-git-dir")?;
    if write::active_operation(&git_dir)?.is_some()
        || snapshot.changes.iter().any(|c| c.status == 'U')
    {
        return Err("请先完成正在进行的 Git 操作并解决冲突，再重新预览推送。".into());
    }
    let reference = format!("refs/heads/{}", snapshot.branch);
    let actual = tracking::line(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"])?;
    if actual.as_deref() != Some(&reference) {
        return Err(CHANGED.into());
    }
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
        || common
            .join("info/grafts")
            .try_exists()
            .map_err(|_| CHANGED)?
        || tracking::line(root, &["rev-parse", "--is-shallow-repository"])?.as_deref()
            != Some("false")
    {
        return Err("仓库有替换引用、自定义历史或浅克隆边界，请在终端核对后推送。".into());
    }
    push_wire::check_policy(root)
}

/// 只接受一个明确的上游映射，独立校验祖先关系，不能单凭 UI 的领先数量决定是否写入。
fn check_upstream(
    root: &Path,
    branch: &str,
    pair: &Upstream,
    connection: &Connection,
    ahead: u64,
    behind: u64,
) -> Result<(), String> {
    if !pair.direct
        || pair.reference != connection.reference
        || !connection.points_to(&pair.head, Some(&pair.target))
    {
        return Err("上游映射不是唯一的直接跟踪引用，请先检查 Git 跟踪设置。".into());
    }
    for (suffix, expected) in [("remote", &pair.remote), ("merge", &pair.source)] {
        let name = format!("branch.{branch}.{suffix}");
        if tracking::line(root, &["config", "--get-all", &name])?.as_ref() != Some(expected) {
            return Err(CHANGED.into());
        }
    }
    if behind > 0 {
        return Err(if ahead > 0 {
            "双方已分叉，请先获取并在终端处理分叉，不能直接推送。"
        } else {
            "当前分支落后，请先预览上游并核对是否可以快进。"
        }
        .into());
    }
    if ahead == 0 {
        return Err("与本机记录的上游一致，没有待推送提交。".into());
    }
    if pair.head == pair.target
        || tracking::query(
            root,
            &[
                "-c",
                "core.warnAmbiguousRefs=false",
                "merge-base",
                "--is-ancestor",
                &pair.target,
                &pair.head,
            ],
        )?
        .is_none()
    {
        return Err("本地提交未包含已知的上游历史，请先获取核对。".into());
    }
    Ok(())
}

impl Plan {
    /// 从原项目重新定位工作树，两次查询得到的分支和本地提交必须一致。
    fn read(project: &Path, expected: &str) -> Result<Self, String> {
        let snapshot = write::checked_snapshot(project, expected).map_err(|_| CHANGED)?;
        let tracking = tracking::read(project)?;
        let pair = tracking.pair.ok_or(match tracking.state {
            "unborn" => "请先创建首次提交。",
            "detached" => "请先检出本地分支。",
            "gone" => "本机缺少跟踪引用，请先获取并核对上游。",
            "none" => "当前分支未配置上游。",
            _ => "无法确认推送分支，请先检查跟踪设置。",
        })?;
        if snapshot.root != tracking.root
            || snapshot.branch != tracking.branch
            || snapshot.head_state != "branch"
            || snapshot.head_oid.as_ref() != Some(&pair.head)
        {
            return Err(CHANGED.into());
        }
        let root = Path::new(&snapshot.root);
        let common = common_dir(root)?;
        let ahead = tracking.ahead.ok_or(CHANGED)?;
        let behind = tracking.behind.ok_or(CHANGED)?;
        let (comparison, reverse) =
            Comparison::for_branches(project, root, &pair.target, &pair.head, behind, ahead);
        let selected = if pair.remote == "." {
            Err("上游是本地分支，无法推送到远端。".to_owned())
        } else {
            push_target::select(root, &snapshot.branch, &pair.remote, &pair.source)
        };
        let mut token = None;
        let blocked_reason = match &selected {
            Err(reason) => Some(reason.clone()),
            Ok(connection) => {
                let check =
                    check_upstream(root, &snapshot.branch, &pair, connection, ahead, behind)
                        .and_then(|_| check_repository(root, &snapshot, &common));
                if check.is_ok() {
                    let version = VERSIONS.hash_one((
                        project,
                        &common,
                        root,
                        &snapshot.branch,
                        expected,
                        &pair,
                        &connection.version,
                        ahead,
                        behind,
                    ));
                    token = Some(format!("{version:016x}"));
                }
                check.err()
            }
        };
        let connection = selected.ok();
        let view = PushPreview {
            root: snapshot.root,
            branch: snapshot.branch,
            upstream: tracking.upstream.ok_or(CHANGED)?,
            remote: pair.remote,
            destination: pair.source,
            endpoint: connection
                .as_ref()
                .map(|c| c.endpoint.clone())
                .unwrap_or_else(|| "连接未核对".into()),
            ahead,
            behind,
            comparison,
            reverse,
            blocked_reason,
            token,
        };
        Ok(Self {
            view,
            common,
            connection,
            setup: None,
        })
    }

    /// 首次发布不能沿用常规跟踪关系。只读解析一个现有远端，预览本地完整历史，禁止把丢失上游
    /// 或已缓存的同名目标当作新分支，服务器是否已有同名分支则在确认后由引用检查判断。
    fn publication(project: &Path, expected: &str, remote: &str) -> Result<Self, String> {
        let snapshot = write::checked_snapshot(project, expected).map_err(|_| CHANGED)?;
        let head = snapshot
            .head_oid
            .as_deref()
            .ok_or("请创建首次提交后再发布分支。")?;
        if snapshot.head_state != "branch" {
            return Err("请先检出本地分支，再预览发布。".into());
        }
        let root = Path::new(&snapshot.root);
        let branch = &snapshot.branch;
        let tracking = tracking::read(project)?;
        if tracking.root != snapshot.root || tracking.branch != *branch || tracking.state != "none"
        {
            return Err(NOT_NEW.into());
        }
        if !tracking.remotes.iter().any(|name| name == remote) {
            return Err("请选择一个已配置的远端，再预览发布。".into());
        }
        let common = common_dir(root)?;
        let destination = format!("refs/heads/{branch}");
        let connection = push_target::select(root, branch, remote, &destination)?;
        if !connection.points_to(head, None) {
            return Err(NOT_NEW.into());
        }
        let (comparison, ahead) = Comparison::for_publication(project, root, head)?;
        let config = check_repository(root, &snapshot, &common)
            .and_then(|_| upstream_setup::inspect(root, branch, remote, head));
        let blocked_reason = config.as_ref().err().cloned();
        let setup = config.ok();
        let token = setup.as_ref().map(|config| {
            let version = VERSIONS.hash_one((
                "publish",
                project,
                root,
                &common,
                expected,
                branch,
                remote,
                head,
                &connection.version,
                &comparison.version,
                ahead,
                config,
            ));
            format!("publish-{version:016x}")
        });
        let view = PushPreview {
            upstream: format!("{remote}/{branch}"),
            root: snapshot.root,
            branch: snapshot.branch,
            remote: remote.to_owned(),
            destination,
            endpoint: connection.endpoint.clone(),
            ahead,
            behind: 0,
            comparison,
            reverse: None,
            blocked_reason,
            token,
        };
        Ok(Self {
            view,
            common,
            connection: Some(connection),
            setup,
        })
    }

    /// 持锁后完整重算一次预览，后续传输只使用这次计算得到的固定地址与提交。
    fn confirmed(
        project: &Path,
        expected: &str,
        token: &str,
        common: &Path,
        publish_to: Option<&str>,
    ) -> Result<Self, String> {
        let plan = match publish_to {
            Some(remote) => Self::publication(project, expected, remote)?,
            None => Self::read(project, expected)?,
        };
        if plan.common != common || plan.view.token.as_deref() != Some(token) {
            return Err(CHANGED.into());
        }
        Ok(plan)
    }

    /// 连接和回写前仍核对工作树、索引、HEAD、进行中的操作、钩子、配置和两端引用。
    /// 两端对象不变且没有替换历史或浅边界时，已计算的祖先关系和独有提交数也不会改变。
    fn recheck(&self, project: &Path, expected: &str) -> Result<(), String> {
        let snapshot = write::checked_snapshot(project, expected).map_err(|_| CHANGED)?;
        let root = Path::new(&self.view.root);
        if snapshot.root != self.view.root
            || snapshot.branch != self.view.branch
            || snapshot.head_state != "branch"
            || snapshot.head_oid.as_ref() != Some(&self.view.comparison.target)
            || common_dir(root)? != self.common
        {
            return Err(CHANGED.into());
        }
        check_repository(root, &snapshot, &self.common)?;
        if let Some(config) = &self.setup {
            // 公共配置文件的身份、字节和写锁也参与检查。外部配置变化另由连接快照核对。
            upstream_setup::recheck(
                root,
                &snapshot.branch,
                &self.view.remote,
                &self.view.comparison.target,
                config,
            )?;
        }
        self.connection
            .as_ref()
            .ok_or(CHANGED)?
            .recheck(root, &snapshot.branch, &self.view.remote)
            .map_err(|_| CHANGED.into())
    }

    /// 所有目标均来自已经核对的原生状态。
    fn update(&self) -> Result<Update<'_>, String> {
        let connection = self.connection.as_ref().ok_or(CHANGED)?;
        Ok(Update {
            root: Path::new(&self.view.root),
            remote: &self.view.remote,
            destination: &self.view.destination,
            head: &self.view.comparison.target,
            previous: self
                .setup
                .is_none()
                .then_some(self.view.comparison.head.as_str()),
            protocol: connection.protocol,
            settings: &connection.settings,
        })
    }

    /// 锁定本地源分支旧值并且只更新自己的跟踪分支。外部获取、符号引用或锁冲突不应被覆盖。
    fn sync_tracking(&self) -> Result<(), String> {
        let view = &self.view;
        let root = Path::new(&view.root);
        let reference = &self.connection.as_ref().ok_or(CHANGED)?.reference;
        let head = &view.comparison.target;
        let previous = &view.comparison.head;
        let edit = if self.setup.is_some() {
            format!("create {reference} {head}")
        } else {
            format!("update {reference} {head} {previous}")
        };
        let input = format!(
            "start\nverify refs/heads/{} {head}\n{edit}\nprepare\ncommit\n",
            view.branch
        );
        let mut cmd = git_command(root);
        cmd.args(["update-ref", "--no-deref", "--stdin", "-m", "CodeNest Push"]);
        let warning = write::execute(cmd, Some(&input)).map_err(|_| REFRESH)?;
        if let Some(config) = &self.setup {
            upstream_setup::install(root, &view.branch, &view.remote, head, config)?;
        }
        let actual = tracking::read(root)?;
        let after = actual.pair.ok_or(REFRESH)?;
        if !warning.is_empty()
            || actual.branch != view.branch
            || !after.direct
            || after.reference != *reference
            || after.target != *head
            || after.head != *head
            || after.remote != view.remote
            || after.source != view.destination
        {
            return Err(REFRESH.into());
        }
        Ok(())
    }
}

/// 进程内互斥键必须按真实公共目录计算，避免不同项目或目录联接指向同仓库时发生并发写入。
fn common_dir(root: &Path) -> Result<PathBuf, String> {
    write::git_directory(root, "--git-common-dir")?
        .canonicalize()
        .map_err(|_| CHANGED.into())
}

/// 仅从本机跟踪引用计算，不访问任何远端。
pub fn preview(project: &Path, expected: &str) -> Result<PushPreview, String> {
    Ok(Plan::read(project, expected)?.view)
}

/// 首次发布只预览单一远端上的当前同名分支，不能传入任意 URL 和目标引用。
pub fn publication_preview(
    project: &Path,
    expected: &str,
    remote: &str,
) -> Result<PushPreview, String> {
    Ok(Plan::publication(project, expected, remote)?.view)
}

/// 已登记的推送任务。取消、超时和工作线程退出时自动释放操作编号。
pub struct Job(Task);

impl Job {
    /// 调度前登记操作编号，取消只作用于当前推送。
    pub fn register(project_id: &str, operation_id: &str) -> Result<Self, String> {
        Task::register(Kind::Push, project_id, operation_id).map(Self)
    }

    /// 只发送已确认的提交。服务端明确成功后，用户应得到真实结果，即使本地回写失败。
    pub fn push(
        &self,
        project: &Path,
        expected: &str,
        token: &str,
    ) -> Result<Option<String>, String> {
        self.send(project, expected, token, None)
    }

    /// 首次发布只允许新建当前同名分支。确认时不接收前端选择的提交、别名或配置内容。
    pub fn publish(
        &self,
        project: &Path,
        expected: &str,
        remote: &str,
        token: &str,
    ) -> Result<Option<String>, String> {
        self.send(project, expected, token, Some(remote))
    }

    /// 两种发送共用仓库互斥、取消和回执。仅收到明确成功后，才发布跟踪引用与可选的上游配置。
    fn send(
        &self,
        project: &Path,
        expected: &str,
        token: &str,
        publish_to: Option<&str>,
    ) -> Result<Option<String>, String> {
        let common = self
            .0
            .local(|| common_dir(&Worktree::find_root(project)?))?;
        let _guard = WriteGuard::repository(&common)?;
        let plan = self
            .0
            .local(|| Plan::confirmed(project, expected, token, &common, publish_to))?;
        let recheck = || plan.recheck(project, expected);
        plan.update()?.send(&self.0, recheck)?;
        let sync = self
            .0
            .local(recheck)
            .and_then(|_| self.0.finish())
            .and_then(|_| plan.sync_tracking());
        let warning = if publish_to.is_some() {
            PUBLISHED
        } else {
            REFRESH
        };
        Ok(sync.err().map(|_| warning.to_owned()))
    }
}

/// 只设置停止标志，不把请求取消误报为远端已回滚。
pub fn cancel(project_id: &str, operation_id: &str) -> Result<bool, String> {
    transfer::cancel(Kind::Push, project_id, operation_id)
}
