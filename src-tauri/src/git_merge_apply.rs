//! 普通合并写入。先生成并验证固定双亲提交，再通过与快进共用的引用事务检出。
//! 失败不运行 reset、abort 或自动恢复，避免覆盖操作期间其他程序保存的编辑。
use super::{
    super::{
        super::{
            identity::{self, Identity, RoleIdentity},
            merge_backup::Backup,
            write::{execute, IndexEdit},
        },
        transaction,
    },
    *,
};
use std::{fs, io, path::PathBuf};

/// 无法遵守用户的提交策略时只开放预检，禁止无签名或跳过钩子提交。
const POLICY: &str = "当前仓库有提交钩子、签名要求或不支持的合并策略，请在终端按仓库规则合并。";
/// 检出已经开始后，任何错误都需先保全当前文件，不能根据命令返回值自动重试。
const REVIEW: &str = "合并现场需要核对。请先备份期间编辑，检查分支、索引和工作树，以及管理目录中的 codenest-merge-recovery。请勿直接重试或重置。";
/// 在工作树写入前失败时说明仅可能产生未引用的本地对象。
const OBJECT: &str = "无法生成或核实双亲合并提交，未开始检出。请重新预检并核对仓库配置。";

/// 只在完整预检无冲突且当前策略受支持时提供。界面仅回传 token，身份和提交内容均在本机重算。
#[derive(Debug, Serialize)]
pub struct Confirmation {
    /// 独立的写入版本，跨项目、换上游、交换方向、身份或结果树变化时失效。
    pub token: String,
    /// 固定提交标题，与最终提交对象再次逐字核对。
    pub message: String,
    /// Git 实际生效的作者身份。
    pub author: String,
    /// Git 实际生效的提交者身份，允许与作者不同。
    pub committer: String,
    /// 原生身份快照版本，用于启动提交命令前绑定进程环境。
    #[serde(skip)]
    identity_version: String,
}

/// 只有核实分支确已指向本次双亲提交时才返回成功回执。
#[derive(Debug, Serialize)]
pub struct Receipt {
    /// 本机新建的合并提交，不能用上游标识替代。
    pub commit: String,
    /// 已经更新引用后发生的额外诊断或需手工核对的状态。
    pub warning: Option<String>,
}

/// 验证 Git 可无歧义展示的姓名和邮箱。实际提交时仍由共享身份模块固定环境。
fn display_identity(id: &Identity, role: Option<&RoleIdentity>) -> Result<String, String> {
    let name = role.map_or(&id.name, |role| &role.name);
    let email = role.map_or(&id.email, |role| &role.email);
    if [name, email].iter().any(|value| {
        value.trim().is_empty()
            || value.trim() != **value
            || value.contains(['<', '>'])
            || value.chars().any(hidden)
    }) {
        return Err("请先在 Git 中配置完整、可核对的作者和提交者姓名及邮箱。".into());
    }
    Ok(format!("{name} <{email}>"))
}

/// commit-tree 不执行提交消息钩子。对可能要求这些步骤的仓库不签发确认，不读取或运行钩子内容。
pub(super) fn policy(root: &Path, branch: &str, starting: bool) -> Result<(), String> {
    transaction::check_format(root).map_err(|_| "本版普通合并仅支持完整检出的文件引用仓库。")?;
    if tracking::line(root, &["rev-parse", "--shared-index-path"])?.is_some_and(|v| !v.is_empty()) {
        return Err("当前仓库使用拆分索引，请在终端核对后合并。".into());
    }
    for option in [
        "commit.gpgSign",
        "merge.verifySignatures",
        "merge.autostash",
    ] {
        if tracking::line(root, &["config", "--bool", "--get", option])?.as_deref() == Some("true")
        {
            return Err(POLICY.into());
        }
    }
    if tracking::query(root, &["config", "--name-only", "--get-regexp",
        r"^(hook\.|merge\.(ff|twohead|squash)|i18n\.commitencoding|extensions\.partialclone|remote\..*\.promisor)"])?.is_some()
        || tracking::query(root, &["config", "--get-all", &format!("branch.{branch}.mergeoptions")])?.is_some() {
        return Err(POLICY.into());
    }
    let hooks = tracking::line(
        root,
        &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
    )?
    .map(PathBuf::from)
    .filter(|p| p.is_absolute())
    .ok_or(POLICY)?;
    // 无冲突路径有自己的引用事务和 post-merge 执行逻辑。发起冲突合并时禁用钩子，
    // 因此不能静默绕过这些额外规则，也不能让用户进入无法继续的提交策略。
    let extra = starting.then_some(["pre-commit", "reference-transaction", "post-merge"]);
    for name in [
        "pre-merge-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-commit",
        "post-index-change",
    ]
    .into_iter()
    .chain(extra.into_iter().flatten())
    {
        match fs::symlink_metadata(hooks.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return Err(POLICY.into()),
        }
    }
    Ok(())
}

/// 绑定只读端点、唯一基点、身份与完整净变化。新增属性规则可能改变检出转换，暂仅允许浏览。
pub(super) fn confirm(
    project: &Path,
    plan: &Plan,
    comparison: &Comparison,
    tree: &str,
    paths: &[String],
) -> Result<Confirmation, String> {
    let root = Path::new(&plan.snapshot.root);
    let branch = &plan.snapshot.branch;
    if paths.len() > PATH_LIMIT
        || paths.iter().map(String::len).sum::<usize>() > BYTE_LIMIT
        || paths.iter().any(|p| {
            p.chars().any(hidden)
                || p.rsplit('/').next().is_some_and(|name| {
                    name.eq_ignore_ascii_case(".gitattributes")
                        || name.eq_ignore_ascii_case(".gitmodules")
                })
        })
    {
        return Err("路径清单不完整或涉及属性、子模块配置，请在终端核对后合并。".into());
    }
    policy(root, branch, false)?;
    let id = identity::read(project).map_err(|_| "无法核对 Git 提交身份，请检查仓库配置。")?;
    if id.root != plan.snapshot.root {
        return Err(CHANGED.into());
    }
    let author = display_identity(&id, id.author.as_ref())?;
    let committer = display_identity(&id, id.committer.as_ref())?;
    let message = format!("合并 {} 到 {branch}", plan.upstream);
    let stamp = VERSIONS.hash_one((
        "confirmed-merge",
        version(project, plan, comparison),
        tree,
        paths,
        &id.token,
        &message,
        &author,
        &committer,
    ));
    Ok(Confirmation {
        token: format!("{stamp:016x}"),
        author,
        committer,
        message,
        identity_version: id.token,
    })
}

/// 在写入前和写入后读取实际 Git 对象，逐项验证父提交顺序、树、标题和身份。
fn verify_commit(
    plan: &Plan,
    tree: &str,
    commit: &str,
    confirmation: &Confirmation,
) -> Result<(), String> {
    let root = Path::new(&plan.snapshot.root);
    let metadata = tracking::line(
        root,
        &[
            "show",
            "-s",
            "--no-notes",
            "--no-show-signature",
            "--format=%T%x00%P%x00%an <%ae>%x00%cn <%ce>%x00%s",
            commit,
            "--",
        ],
    )
    .map_err(|_| OBJECT)?
    .ok_or(OBJECT)?;
    let parents = format!("{} {}", plan.pair.head, plan.pair.target);
    if !metadata.split('\0').eq([
        tree,
        &parents,
        &confirmation.author,
        &confirmation.committer,
        &confirmation.message,
    ]) {
        return Err(OBJECT.into());
    }
    Ok(())
}

/// 只生成对象。此时没有移动引用、创建合并现场或检出文件，失败时无引用对象由 Git 常规回收。
fn create_commit(
    project: &Path,
    plan: &Plan,
    tree: &str,
    confirmation: &Confirmation,
) -> Result<String, String> {
    let mut command = git_command(Path::new(&plan.snapshot.root));
    identity::bind_commit(project, &confirmation.identity_version, &mut command)?;
    command.args([
        "--no-replace-objects",
        "commit-tree",
        tree,
        "-p",
        &plan.pair.head,
        "-p",
        &plan.pair.target,
        "-m",
        &confirmation.message,
    ]);
    let result = crate::git::run(command, 128).map_err(|_| OBJECT)?;
    if !result.status.success() || !result.stderr.is_empty() {
        return Err(OBJECT.into());
    }
    let commit = std::str::from_utf8(&result.stdout)
        .map_err(|_| OBJECT)?
        .trim_end();
    validate_oid(commit).map_err(|_| OBJECT)?;
    if commit.len() != tree.len() {
        return Err(OBJECT.into());
    }
    verify_commit(plan, tree, commit, confirmation)?;
    Ok(commit.into())
}

/// 读回真实 HEAD 和 ORIG_HEAD，拒绝跟随已被其他客户端重定向的分支。
fn reached(plan: &Plan, commit: &str) -> bool {
    let root = Path::new(&plan.snapshot.root);
    let branch = format!("refs/heads/{}", plan.snapshot.branch);
    let matches = |args: &[&str], value: &str| {
        tracking::line(root, args).ok().flatten().as_deref() == Some(value)
    };
    matches(&["symbolic-ref", "--no-recurse", "HEAD"], &branch)
        && matches(&["rev-parse", "--verify", "HEAD"], commit)
        && matches(&["rev-parse", "--verify", "ORIG_HEAD"], &plan.pair.head)
}

/// 应用检出后反向核对所有新增和修改文件的实际内容。删除路径另查磁盘，含被忽略文件。
fn verify_checkout(
    root: &Path,
    plan: &Plan,
    commit: &str,
    index: std::process::Command,
) -> Result<(), String> {
    if !transaction::same_index(index, commit) {
        return Err(REVIEW.into());
    }
    advance_content::check(root, commit, &plan.pair.head).map_err(|_| REVIEW)?;
    let mut deleted = git_command(root);
    deleted.args([
        "--no-replace-objects",
        "diff-tree",
        "-r",
        "--no-commit-id",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--name-only",
        "--diff-filter=D",
        "-z",
        &plan.pair.head,
        commit,
        "--",
    ]);
    let bytes = bounded(deleted, STATUS_LIMIT, "删除路径").map_err(|_| REVIEW)?;
    for path in std::str::from_utf8(&bytes)
        .map_err(|_| REVIEW)?
        .split_terminator('\0')
    {
        validate_path(path).map_err(|_| REVIEW)?;
        if !matches!(fs::symlink_metadata(root.join(path)), Err(e) if e.kind()==io::ErrorKind::NotFound)
        {
            return Err(REVIEW.into());
        }
    }
    Ok(())
}

/// 一次已确认的合并，所有端点、结果和路径均由原生重算，不能由前端传入。
struct Merge<'a> {
    /// 已保存项目根路径，可能位于工作树子目录。
    project: &'a Path,
    /// 操作前的工作台版本。
    expected: &'a str,
    /// 预览中固定的上游方向。
    comparison: &'a Comparison,
    /// 原生重算的工作树与完整跟踪配置。
    plan: Plan,
    /// 再次模拟得到的合并树。
    tree: String,
    /// 预检全部净变化路径，包含已删除路径。
    paths: Vec<String>,
    /// 本次操作独立签发的写入版本和提交元数据。
    confirmation: Confirmation,
}

impl Merge<'_> {
    /// 引用事务的准备钩子可以修改工作区和配置，持锁后须重新检查所有输入及实际结果树。
    fn recheck(&self, dir: &Path, commit: &str) -> Result<(), String> {
        let latest = resolve(
            self.project,
            self.expected,
            self.comparison,
            &self.plan.common,
        )?;
        let root = Path::new(&latest.snapshot.root);
        if git_directory(root, "--absolute-git-dir")? != dir
            || !dir.join("HEAD.lock").is_file()
            || !dir.join("index.lock").is_file()
        {
            return Err(CHANGED.into());
        }
        check_state(&latest, self.comparison, true)?;
        if confirm(
            self.project,
            &latest,
            self.comparison,
            &self.tree,
            &self.paths,
        )?
        .token
            != self.confirmation.token
        {
            return Err(CHANGED.into());
        }
        advance_guard::check_files(
            self.project,
            root,
            &latest.snapshot,
            &latest.pair.head,
            commit,
        )
        .map_err(|_| "合并会影响无法安全核对的文件，请保全改动后重新预检。")?;
        latest.verify_branch(true)
    }

    /// 检出前保存原始字节。只有真实引用、实际索引和磁盘都复核通过才清理备份。
    fn publish(&self, commit: &str, guard: &WriteGuard) -> Result<Option<String>, String> {
        let plan = &self.plan;
        let root = Path::new(&plan.snapshot.root);
        let dir = git_directory(root, "--absolute-git-dir")?;
        let common = git_directory(root, "--git-common-dir")?;
        if common.canonicalize().map_err(|_| CHANGED)? != plan.common {
            return Err(CHANGED.into());
        }
        let mut edit = IndexEdit::lock(dir.clone(), guard)?;
        let scratch = tempfile::Builder::new()
            .prefix("codenest-merge-")
            .tempdir_in(&dir)
            .map_err(|_| "不能创建独立检出目录，请检查磁盘空间。")?;
        transaction::include_worktree_config(root, &dir, scratch.path()).map_err(|_| CHANGED)?;
        let command = transaction::checkout_command(plan, &edit, scratch.path(), &common, commit)
            .map_err(|_| CHANGED)?;
        let mut recovery = None;
        let outcome = transaction::with_refs(plan, commit, || {
            self.recheck(&dir, commit)?;
            let backup = Backup::create(
                root,
                &dir,
                &plan.pair.head,
                &plan.pair.target,
                commit,
                &self.paths,
            )?;
            // 备份读取期间也可能有人保存了新内容。既要验证原件与副本一致，也要确认
            // 副本所对应的路径仍是预览时的 HEAD，尤其是刚出现的同名忽略文件。
            advance_guard::check_files(self.project, root, &plan.snapshot, &plan.pair.head, commit)
                .map_err(|_| REVIEW)?;
            backup.verify()?;
            recovery = Some(backup);
            let diagnostic = execute(command, None).map_err(|_| REVIEW)?;
            verify_checkout(root, plan, commit, edit.command(root, &[]))?;
            plan.verify_branch(true).map_err(|_| REVIEW)?;
            Ok(!diagnostic.is_empty())
        });
        if !reached(plan, commit) {
            return Err(if recovery.is_some() {
                REVIEW.into()
            } else {
                outcome.err().unwrap_or_else(|| CHANGED.into())
            });
        }
        let Some(backup) = recovery else {
            return Err(REVIEW.into());
        };
        // 已收到真实提交回执后，出现任何不一致都保留原索引、临时索引和备份，不覆盖外部变化。
        if outcome.is_err()
            || backup.verify_index().is_err()
            || verify_checkout(root, plan, commit, edit.command(root, &[])).is_err()
            || !reached(plan, commit)
        {
            edit.preserve();
            return Ok(Some(REVIEW.into()));
        }
        if edit.install(Some("分支已合并")).is_err() {
            return Ok(Some(REVIEW.into()));
        }
        drop(edit);
        let mut hook = git_command(root);
        hook.env("GIT_LFS_SKIP_SMUDGE", "1").args([
            "hook",
            "run",
            "--ignore-missing",
            "post-merge",
            "--",
            "0",
        ]);
        let quiet = execute(hook, None).is_ok_and(|text| text.is_empty());
        if !reached(plan, commit) {
            return Err(REVIEW.into());
        }
        if verify_commit(plan, &self.tree, commit, &self.confirmation).is_err()
            || verify_checkout(root, plan, commit, git_command(root)).is_err()
            || !crate::git::repository(root).is_ok_and(|view| view.changes.is_empty())
            || backup.finish().is_err()
        {
            return Ok(Some(REVIEW.into()));
        }
        Ok((!quiet || outcome.unwrap_or(true)).then(|| {
            "合并提交已创建，Git 返回了额外诊断。请核对工作树和 post-merge 钩子，无需重试。"
                .to_owned()
        }))
    }
}

/// 桌面唯一普通合并写入口。先重做完全隔离的预检，匹配确认版本后才允许生成真实对象。
pub fn apply(
    project: &Path,
    expected: &str,
    comparison: &Comparison,
    token: &str,
) -> Result<Receipt, String> {
    let common = common_dir(&comparison.root(project)?)?;
    let guard = WriteGuard::repository(&common)?;
    let plan = resolve(project, expected, comparison, &common)?;
    ready(&plan, comparison)?;
    let Simulation::Clean { tree, paths } = simulate(project, &plan, false)? else {
        return Err("预计合并有冲突，请重新预检。".into());
    };
    let confirmation = confirm(project, &plan, comparison, &tree, &paths)?;
    if token != confirmation.token {
        return Err("合并确认已失效，请重新预检并核对提交身份和结果。".into());
    }
    let Simulation::Clean {
        tree: actual,
        paths: net,
    } = simulate(project, &plan, true)?
    else {
        return Err(OBJECT.into());
    };
    if tree != actual || paths != net {
        return Err(OBJECT.into());
    }
    let commit = create_commit(project, &plan, &tree, &confirmation)?;
    let request = Merge {
        project,
        expected,
        comparison,
        plan,
        tree,
        paths,
        confirmation,
    };
    let warning = request.publish(&commit, &guard)?;
    Ok(Receipt { commit, warning })
}
