//! 只在已有本机跟踪引用和当前本地分支之间建立上游关系。候选、比较和保存均不连接服务器。
//! 本机分支名、远端分支名和各自的完整提交分别绑定，允许异名关联，不创建、切换或更新任何分支。

use super::{
    branches,
    fetch::target,
    push_target, tracking, upstream_setup, validate_oid,
    write::{self, WriteGuard},
    GitRepository, Worktree,
};
use serde::Serialize;
use std::{
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// 配置快照可能含私有地址，令牌只在当前进程中用于判断确认是否过期。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 未经确认的改变都先要求用户重读，绝不根据当前选择重新推算并自动提交。
const CHANGED: &str = "工作树、分支、远端或配置已变化，请刷新后重新选择上游。";
/// 只有能由当前远端唯一映射到的真实提交才可关联。
const MISSING: &str = "未找到可关联的本机跟踪分支，请先获取该远端，再核对分支与获取规则。";
/// 仅在已完成本机配置写入后使用，不能把并发编辑当成本次写入从未发生。
const VERIFY: &str = "已写入上游设置，但本机跟踪状态发生变化，请刷新后核对分支和配置。";

/// 对比的是最近一次保存在本机的跟踪分支，无法代表服务端此刻的状态。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 实际检出的工作树根目录。子项目也明确展示受影响的仓库。
    pub root: String,
    /// 当前本地分支短名。
    pub branch: String,
    /// 已配置的远端名称，不包含 URL。
    pub remote: String,
    /// 远端分支的完整短名，保留多级名称中的斜杠。
    pub remote_branch: String,
    /// 供核对的上游显示名称，不能在写入时反向拆分。
    pub upstream: String,
    /// 当前本地分支的完整提交对象标识。
    pub head: String,
    /// 跟踪引用直接指向的完整提交对象标识。
    pub target: String,
    /// 本地独有的提交数，设置关联不会送出这些提交。
    pub ahead: u64,
    /// 跟踪分支独有的提交数，设置关联不会将这些提交合入。
    pub behind: u64,
    /// 仅用于本次关联，不与首次发布或获取令牌通用。
    pub token: String,
}

/// 核对至今仍适用的映射与可写配置。保存时在公共仓库写锁下重新构造。
struct Context {
    /// 以完整工作树快照绑定当前检出版本和暂存内容。
    repository: GitRepository,
    /// 有效获取规则，已检查命名空间和远端范围。
    specs: Vec<String>,
    /// 生效的远端、分支、替换和包含设置的进程内版本，不回传原文。
    config: u64,
    /// 原始配置、权限及关联工作树位置形成的事务版本。
    setup: String,
}

impl Context {
    /// 先确认是未设置上游的普通本地分支。缺失上游和无上游有不同语义，不能互相替换。
    fn read(project: &Path, expected: &str, remote: &str) -> Result<Self, String> {
        let repository = write::checked_snapshot(project, expected).map_err(|_| CHANGED)?;
        let head = repository
            .head_oid
            .as_deref()
            .ok_or("请先创建提交，再关联上游。")?;
        let state = tracking::read(project)?;
        if repository.root != state.root
            || repository.branch != state.branch
            || repository.head_state != "branch"
            || state.state != "none"
        {
            return Err("请检出尚未设置上游的本地分支。已有配置请先核对，不能直接替换。".into());
        }
        if !state.remotes.iter().any(|name| name == remote)
            || remote.eq_ignore_ascii_case("HEAD")
            || remote == "@"
        {
            return Err("请选择当前仓库中已配置的远端。".into());
        }
        let root = Path::new(&repository.root);
        let dir = write::git_directory(root, "--absolute-git-dir").map_err(|_| CHANGED)?;
        if write::active_operation(&dir)
            .map_err(|_| CHANGED)?
            .is_some()
            || repository.changes.iter().any(|c| c.status == 'U')
        {
            return Err("请先完成正在进行的 Git 操作并解决冲突。".into());
        }
        let config = push_target::config_version(root, &repository.branch).map_err(|_| CHANGED)?;
        target::validate_name(root, remote)?;
        let (_, mut specs) = target::settings(root, remote)?;
        if specs.is_empty() {
            return Err(MISSING.into());
        }
        target::scope(remote, &mut specs).map_err(|_| MISSING)?;
        let setup = upstream_setup::inspect(root, &repository.branch, remote, head)?;
        Ok(Self {
            repository,
            specs,
            config,
            setup,
        })
    }

    /// 只在固定分支名上计算映射。枚举中不为每个远端分支额外启动一个 Git 进程。
    fn matches(&self, short: &str) -> bool {
        let first = short.split('/').next().unwrap_or_default();
        tracking::displayable(short)
            && !branches::ambiguous_name(short)
            && !first.eq_ignore_ascii_case("HEAD")
            && push_target::mapped_branch(&format!("refs/heads/{short}"), &self.specs).is_ok()
    }

    /// 检查最终选中项。即使异步返回的候选已经过期，也只按当前仍真实存在的同一个引用预览。
    fn plan(&self, project: &Path, remote: &str, remote_branch: &str) -> Result<Preview, String> {
        let root = Path::new(&self.repository.root);
        let branch = &self.repository.branch;
        if !self.matches(remote_branch) || branches::validate_name(root, remote_branch).is_err() {
            return Err(MISSING.into());
        }
        let upstream = format!("{remote}/{remote_branch}");
        let reference = format!("refs/remotes/{upstream}");
        let [Some(head), Some(target)] =
            push_target::verify_references(root, branch, remote, &reference)
                .map_err(|_| MISSING)?
        else {
            return Err(MISSING.into());
        };
        if self.repository.head_oid.as_ref() != Some(&head) {
            return Err(CHANGED.into());
        }
        validate_oid(&target).map_err(|_| MISSING)?;
        // 标签也可能被 rev-list 剥离为提交。只接受引用本身直接指向的 commit 对象。
        if tracking::line(root, &["cat-file", "-t", &target])?.as_deref() != Some("commit") {
            return Err(MISSING.into());
        }
        let (ahead, behind) = tracking::counts(root, &head, &target).ok_or(MISSING)?;
        self.recheck()?;
        let version = VERSIONS.hash_one((
            project,
            root,
            &self.repository.write_token,
            branch,
            remote,
            remote_branch,
            &head,
            &target,
            (ahead, behind),
            self.config,
            &self.setup,
            &self.specs,
        ));
        Ok(Preview {
            root: self.repository.root.clone(),
            branch: branch.clone(),
            remote: remote.into(),
            remote_branch: remote_branch.into(),
            upstream,
            head,
            target,
            ahead,
            behind,
            token: format!("link-{version:016x}"),
        })
    }

    /// 防止在读取映射和计算比较期间混入外部更改的配置。
    fn recheck(&self) -> Result<(), String> {
        let root = Path::new(&self.repository.root);
        if push_target::config_version(root, &self.repository.branch).map_err(|_| CHANGED)?
            != self.config
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }
}

/// 只遍历所选远端的本机跟踪分支。HEAD 别名、嵌套别名、标签和排除规则不会进入候选清单。
pub fn choices(project: &Path, expected: &str, remote: &str) -> Result<Vec<String>, String> {
    let ctx = Context::read(project, expected, remote)?;
    let root = Path::new(&ctx.repository.root);
    let prefix = format!("refs/remotes/{remote}/");
    let lines = tracking::query(
        root,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(symref)%00%(objecttype)",
            "--",
            &prefix,
        ],
    )?
    .ok_or(MISSING)?;
    let mut names = Vec::new();
    for row in std::str::from_utf8(&lines).map_err(|_| MISSING)?.lines() {
        let Some(name) = row
            .strip_suffix("\0\0commit")
            .and_then(|s| s.strip_prefix(&prefix))
        else {
            continue;
        };
        if ctx.matches(name) {
            names.push(name.to_owned());
        }
    }
    ctx.recheck()?;
    Ok(names)
}

/// 确认前必须由用户主动选择一个远端和一个本机跟踪分支，没有默认写入目标。
pub fn preview(
    project: &Path,
    expected: &str,
    remote: &str,
    remote_branch: &str,
) -> Result<Preview, String> {
    Context::read(project, expected, remote)?.plan(project, remote, remote_branch)
}

/// 关联工作树共享 .git/config，必须按真实的公共目录互斥并且在持锁后复核定位。
fn common(root: &Path) -> Result<PathBuf, String> {
    write::git_directory(root, "--git-common-dir")
        .and_then(|dir| dir.canonicalize().map_err(|_| CHANGED.into()))
}

/// 刷新后必须能读到实际的同一对分支和提交，不能单凭磁盘写入成功就报告状态一致。
fn effective(view: &Preview) -> bool {
    let Ok(actual) = tracking::read(Path::new(&view.root)) else {
        return false;
    };
    actual.root == view.root
        && actual.branch == view.branch
        && actual.upstream.as_ref() == Some(&view.upstream)
        && actual.pair.is_some_and(|pair| {
            pair.direct
                && pair.remote == view.remote
                && pair.reference == format!("refs/remotes/{}", view.upstream)
                && pair.source == format!("refs/heads/{}", view.remote_branch)
                && pair.head == view.head
                && pair.target == view.target
        })
}

/// 只设置当前分支的 remote 和 merge。任何移位、跨项目重放和不完整的原有配置都先停止。
pub fn apply(
    project: &Path,
    expected: &str,
    remote: &str,
    remote_branch: &str,
    token: &str,
) -> Result<Option<String>, String> {
    let directory = common(&Worktree::find_root(project).map_err(|_| CHANGED)?)?;
    let _guard = WriteGuard::repository(&directory)?;
    let ctx = Context::read(project, expected, remote)?;
    let view = ctx.plan(project, remote, remote_branch)?;
    let root = Path::new(&view.root);
    if view.token != token || common(root)? != directory {
        return Err(CHANGED.into());
    }
    ctx.recheck()?;
    let warning = upstream_setup::install_existing(
        root,
        &view.branch,
        &view.remote,
        &view.head,
        &view.remote_branch,
        &view.target,
        &ctx.setup,
    )?;
    Ok(warning.or_else(|| (!effective(&view)).then(|| VERIFY.to_owned())))
}
