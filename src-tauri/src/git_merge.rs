//! 普通合并的离线模拟。上游主方向可在完整复核后另行签发普通合并确认版本。
#[path = "git_merge_apply.rs"]
mod apply;
#[path = "git_merge_start.rs"]
pub mod start;
use super::{
    super::{
        advance_content, advance_guard, bounded, branches, fetch_process, git_command, hidden,
        run_with_input,
        transport::{self, Sandbox},
        validate_path, STATUS_LIMIT,
    },
    common_dir, git_directory, tracking, validate_oid, Comparison, Plan, WriteGuard, CHANGED,
    VERSIONS,
};
pub use apply::{apply, Confirmation, Receipt};
use serde::Serialize;
use std::{hash::BuildHasher, path::Path, sync::atomic::AtomicBool, time::Duration};

/// 只裁剪最终展示，风险检查必须覆盖清单中全部条目。
const PATH_LIMIT: usize = 200;
/// 限制极长文件名组成的 IPC 回包，不截断单个路径。
const BYTE_LIMIT: usize = 64 * 1024;
/// 大型合并允许的最长运行时间，超时后由进程守卫终止本次模拟。
const TIMEOUT: Duration = Duration::from_secs(60);
/// 不向界面转发本机驱动、路径内容或 Git 诊断。
const INVALID: &str = "无法取得完整的模拟结果，请检查 Git 是否支持 merge-tree --write-tree、对象是否齐全或输出是否过大。";
/// 内置策略以外的配置可能改变冲突结论，不能悄悄忽略。
const CUSTOM: &str = "仓库使用特殊合并配置、属性或过滤器，无法按默认策略可靠模拟，请在终端核对。";

/// 两种确认互斥。预计冲突时只能发起合并，不能直接创建提交。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergePreview {
    /// 实际工作树根目录，可能是已保存项目的父目录。
    pub root: String,
    /// 接收合并的当前本地分支。
    pub branch: String,
    /// 本机已获取的上游显示名。
    pub upstream: String,
    /// 当前分支的固定完整提交标识。
    pub head: String,
    /// 待并入的上游完整提交标识。
    pub target: String,
    /// 唯一最佳共同祖先，无法确定时一律阻止模拟。
    pub base: Option<String>,
    /// clean 表示模拟无冲突，conflict 表示 Git 判定冲突，blocked 表示证据不足。
    pub outcome: &'static str,
    /// 无冲突时为相对 HEAD 的净变化，冲突时仅含 Git 明确给出的冲突路径。
    pub paths: Vec<String>,
    /// 为真时清单只展示安全可显示的一部分，不能据其长度推断总数。
    pub truncated: bool,
    /// 阻止预检或只能浏览时的本地化说明。
    pub reason: Option<String>,
    /// 只读预览标识不能用于写入。写入版本另行绑定结果树、身份和合并方向。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<Confirmation>,
    /// 仅限开始真实合并，不授权提交或继续。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<start::Start>,
}

/// 对跟踪映射和比较方向额外签发只读版本，区分快进确认、推送反向比较与本次预检。
pub(super) fn version(project: &Path, plan: &Plan, comparison: &Comparison) -> String {
    let value = VERSIONS.hash_one(("merge-preview", plan.token(project), &comparison.version));
    format!("{value:016x}")
}

/// 即使两个上游恰好指向同一提交，也不能在用户不知情的情况下切换跟踪来源。
fn resolve(
    project: &Path,
    expected: &str,
    comparison: &Comparison,
    common: &Path,
) -> Result<Plan, String> {
    let selection = comparison
        .reference
        .as_deref()
        .map(|name| (name, comparison.target.as_str()));
    let plan = Plan::resolve(project, expected, selection)?;
    if plan.common != common
        || plan.ahead == 0
        || plan.behind == 0
        || plan.pair.head != comparison.head
        || plan.pair.target != comparison.target
        || comparison.merge_version.as_ref() != Some(&version(project, &plan, comparison))
        || tracking::unique_merge_base(
            Path::new(&plan.snapshot.root),
            &plan.pair.head,
            &plan.pair.target,
        ) != comparison.base
    {
        return Err(CHANGED.into());
    }
    Ok(plan)
}

/// 检查上游相对共同基点改动的所有路径。使用真实工作树的有效属性，拒绝本轮不能独立复现的规则。
fn attributes(root: &Path, head: &str, base: &str, target: &str) -> Result<(), String> {
    let mut diff = git_command(root);
    diff.args([
        "--no-replace-objects",
        "diff-tree",
        "-r",
        "--no-commit-id",
        "--name-only",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        base,
        target,
        "--",
    ]);
    let paths = bounded(diff, STATUS_LIMIT, "上游路径").map_err(|_| INVALID)?;
    if paths.is_empty() {
        return Ok(());
    }
    if !paths.ends_with(&[0]) {
        return Err(INVALID.into());
    }
    let count = paths.iter().filter(|b| **b == 0).count();
    let read = |mut cmd: std::process::Command, input| {
        cmd.args(["check-attr", "-z", "--stdin", "merge", "filter"]);
        let output = run_with_input(&mut cmd, STATUS_LIMIT, Some(input)).map_err(|_| CUSTOM)?;
        if !output.status.success()
            || !output.stderr.is_empty()
            || output.stdout.len() > STATUS_LIMIT
            || !output.stdout.ends_with(&[0])
        {
            return Err(CUSTOM);
        }
        Ok(output.stdout)
    };
    let output = read(git_command(root), paths.clone())?;
    // 只允许版本化的内置二进制等规则。用户级属性与模拟环境不同可能颠倒冲突结论。
    let mut pinned = transport::isolated(root);
    pinned
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_ATTR_SOURCE", head)
        .args([
            "-c",
            if cfg!(windows) {
                "core.attributesFile=NUL"
            } else {
                "core.attributesFile=/dev/null"
            },
        ]);
    if output != read(pinned, paths)? {
        return Err(CUSTOM.into());
    }
    let mut fields = std::str::from_utf8(&output)
        .map_err(|_| CUSTOM)?
        .split_terminator('\0');
    for _ in 0..count {
        for key in ["merge", "filter"] {
            if fields.next().is_none()
                || fields.next() != Some(key)
                || !matches!(
                    (key, fields.next()),
                    (_, Some("unspecified")) | ("merge", Some("unset" | "binary"))
                )
            {
                return Err(CUSTOM.into());
            }
        }
    }
    if fields.next().is_some() {
        return Err(CUSTOM.into());
    }
    Ok(())
}

/// 前后两次独立检查。工作台令牌没有覆盖未暂存编辑、隐藏索引标志、操作标记和合并策略。
fn ready(plan: &Plan, comparison: &Comparison) -> Result<(), String> {
    check_state(plan, comparison, false)
}

/// 在真实引用和索引事务内不把自己持有的锁误判为外部锁，所有其他保护仍需复查。
fn check_state(plan: &Plan, comparison: &Comparison, locked: bool) -> Result<(), String> {
    let root = Path::new(&plan.snapshot.root);
    let base = comparison
        .base
        .as_deref()
        .ok_or("无法确定唯一共同祖先，不能模拟普通合并。")?;
    plan.verify_branch(locked)?;
    plan.verify_history(root)?;
    let dir = git_directory(root, "--absolute-git-dir")?;
    if plan.snapshot.merge_state.is_some()
        || (!locked && branches::blocked_reason(&dir, &plan.snapshot)?.is_some())
        || dir
            .join("MERGE_AUTOSTASH")
            .try_exists()
            .map_err(|_| CHANGED)?
    {
        return Err("存在未完成的 Git 操作、冲突或锁，请先保全改动并核对现场。".into());
    }
    if !plan.snapshot.changes.is_empty() {
        return Err("工作树或暂存区有改动（含未跟踪文件），请先保全改动后重新预览。".into());
    }
    if !locked {
        advance_guard::protect_references(root, &dir, &plan.snapshot.branch)
            .map_err(|_| "引用被锁定或存在自动搁置，请核对 Git 操作后刷新。")?;
    }
    advance_guard::protect_checkout(root, &plan.snapshot.branch)?;
    if tracking::line(root, &["config", "--bool", "--get", "core.sparseCheckout"])?.as_deref()
        == Some("true")
    {
        return Err("当前工作树采用稀疏检出，无法核对全部路径。".into());
    }
    let mut ls = git_command(root);
    ls.args(["ls-files", "-v", "-z", "--"]);
    let index = bounded(ls, STATUS_LIMIT, "索引条目").map_err(|_| INVALID)?;
    if !index.is_empty()
        && (!index.ends_with(&[0])
            || index[..index.len() - 1]
                .split(|b| *b == 0)
                .any(|row| !row.starts_with(b"H ")))
    {
        return Err("索引含跳过检查的条目或未解决的冲突，无法确认工作树干净。".into());
    }
    if tracking::query(root, &["config", "--name-only", "--get-regexp",
        r"^(merge\.(.*\.driver|default|renormalize|renames|renamelimit|directoryrenames)|diff\.(renames|renamelimit|algorithm)|core\.(attributesfile|bigfilethreshold))$"])?.is_some()
        || tracking::query(root, &["config", "--get-all", &format!("branch.{}.mergeoptions", plan.snapshot.branch)])?.is_some()
        || plan.common.join("info/attributes").try_exists().map_err(|_| CUSTOM)? {
        return Err(CUSTOM.into());
    }
    attributes(root, &plan.pair.head, base, &plan.pair.target)
}

/// Git 单对提交模式只有退出码 0 表示干净。退出码 1 即使没有文件记录也必须报告冲突。
fn parse(
    code: Option<i32>,
    bytes: &[u8],
    width: usize,
) -> Result<(&str, Option<Vec<String>>), String> {
    if bytes.len() > STATUS_LIMIT || !bytes.ends_with(&[0]) {
        return Err(INVALID.into());
    }
    let mut fields = std::str::from_utf8(bytes)
        .map_err(|_| INVALID)?
        .split_terminator('\0');
    let tree = fields.next().ok_or(INVALID)?;
    if tree.len() != width || validate_oid(tree).is_err() || tree.bytes().all(|b| b == b'0') {
        return Err(INVALID.into());
    }
    match code {
        Some(0) if fields.next().is_none() => Ok((tree, None)),
        Some(1) => {
            let mut paths = Vec::new();
            for path in fields {
                validate_path(path).map_err(|_| INVALID)?;
                paths.push(path.to_owned());
            }
            Ok((tree, Some(paths)))
        }
        _ => Err(INVALID.into()),
    }
}

/// 模拟树只在原生层参与版本绑定。冲突路径为空时仍保留独立的冲突分类。
enum Simulation {
    /// 完整合并树及相对 HEAD 的全部净变动。
    Clean { tree: String, paths: Vec<String> },
    /// Git 报告的冲突路径。
    Conflict(Vec<String>, Result<Vec<String>, String>),
}

/// 默认将新对象写入临时仓。仅在确认版本重新匹配后允许同一算法将对象写入实际对象库。
fn simulate(project: &Path, plan: &Plan, materialize: bool) -> Result<Simulation, String> {
    let root = Path::new(&plan.snapshot.root);
    // TEMP 可由启动环境重定向。即使稍后会清理，也不在待查工作树或公共管理目录内建仓。
    let temp = std::env::temp_dir()
        .canonicalize()
        .map_err(|_| "无法定位系统临时目录。")?;
    if temp.starts_with(root.canonicalize().map_err(|_| CHANGED)?) || temp.starts_with(&plan.common)
    {
        return Err("系统临时目录位于当前仓库中，无法隔离本次模拟。".into());
    }
    let sandbox = Sandbox::simulation(root)
        .map_err(|_| "无法创建临时对象库，请检查目录权限、磁盘空间和浅克隆边界。")?;
    let head = &plan.pair.head;
    let command = || {
        let mut cmd = if materialize {
            // 沿用传输模块仅写入对象的环境，引用和索引仍留在临时裸仓。
            sandbox.command(sandbox.directory())
        } else {
            let mut isolated = transport::isolated(sandbox.directory());
            isolated
                .env("GIT_DIR", sandbox.directory())
                .env("GIT_OBJECT_DIRECTORY", sandbox.directory().join("objects"));
            isolated
        };
        cmd.env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_ATTR_SOURCE", head)
            .args([
                "-c",
                if cfg!(windows) {
                    "core.attributesFile=NUL"
                } else {
                    "core.attributesFile=/dev/null"
                },
            ]);
        cmd
    };
    let mut cmd = command();
    cmd.args([
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        "-z",
        head,
        &plan.pair.target,
    ]);
    let output = fetch_process::monitor(cmd, &AtomicBool::new(false), TIMEOUT, Some(STATUS_LIMIT))
        .map_err(|_| INVALID)?;
    let (tree, conflict) = parse(output.status.code(), &output.stdout, head.len())?;
    if let Some(paths) = conflict {
        // 保留 Git 的冲突判定。即使无法安全发起，也能单独浏览预计冲突路径。
        let affected = branches::protect_project_in(project, root, head, tree, command)
            .and_then(|_| advance_content::merged_paths(root, head, tree, command));
        return Ok(Simulation::Conflict(paths, affected));
    }
    if !output.stderr.is_empty() {
        return Err(INVALID.into());
    }
    branches::protect_project_in(project, root, head, tree, command)
        .map_err(|_| "无法确认合并后项目子目录仍可访问，请在仓库根目录核对。")?;
    Ok(Simulation::Clean {
        tree: tree.to_owned(),
        paths: advance_content::merged_paths(root, head, tree, command)?,
    })
}

/// 只返回安全可辨的完整路径。隐藏字符不会使用户误认两个文件，省略情况由界面明确标记。
fn display(paths: &mut Vec<String>) -> bool {
    let total = paths.len();
    let mut bytes = 0;
    paths.truncate(PATH_LIMIT);
    paths.retain(|path| {
        bytes += path.len();
        bytes <= BYTE_LIMIT && !path.chars().any(hidden)
    });
    paths.len() != total
}

/// 复用仓库互斥，防止应用内变更与预检交错。外部 Git 仍可写入，因此出参前再次独立解析现场。
pub fn preview(
    project: &Path,
    expected: &str,
    comparison: &Comparison,
) -> Result<MergePreview, String> {
    let common = common_dir(&comparison.root(project)?)?;
    let _guard = WriteGuard::repository(&common)?;
    let plan = resolve(project, expected, comparison, &common)?;
    let result = ready(&plan, comparison).and_then(|_| simulate(project, &plan, false));
    let latest = resolve(project, expected, comparison, &common)?;
    let mut start = None;
    let (outcome, mut paths, mut reason, tree) =
        match result.and_then(|value| ready(&latest, comparison).map(|_| value)) {
            Ok(Simulation::Clean { tree, paths }) => ("clean", paths, None, Some(tree)),
            Ok(Simulation::Conflict(paths, affected)) => {
                let result = affected
                    .and_then(|net| start::issue(project, &latest, comparison, &paths, net));
                let reason = result.as_ref().err().cloned();
                start = result.ok();
                ("conflict", paths, reason, None)
            }
            Err(reason) => ("blocked", Vec::new(), Some(reason), None),
        };
    let truncated = display(&mut paths);
    let confirmation = tree.and_then(|tree| {
        if truncated {
            reason = Some("无法展示全部路径，本次只允许预检。".into());
            return None;
        }
        apply::confirm(project, &latest, comparison, &tree, &paths)
            .map_err(|error| reason = Some(error))
            .ok()
    });
    Ok(MergePreview {
        root: latest.snapshot.root,
        branch: latest.snapshot.branch,
        upstream: latest.upstream,
        head: latest.pair.head,
        target: latest.pair.target,
        base: comparison.base.clone(),
        outcome,
        truncated,
        confirmation,
        start: if truncated { None } else { start },
        paths,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 空列表的冲突、截断和异常退出必须与成功的空净变化区分。
    #[test]
    fn merge_exit_status_and_framing() {
        let tree = format!("{}\0", "a".repeat(40));
        assert_eq!(parse(Some(1), tree.as_bytes(), 40).unwrap().1, Some(vec![]));
        assert!(parse(Some(0), tree.as_bytes(), 40).unwrap().1.is_none());
        for code in [None, Some(2), Some(128)] {
            assert!(parse(code, tree.as_bytes(), 40).is_err());
        }
        assert!(parse(Some(0), tree.trim_end_matches('\0').as_bytes(), 40).is_err());
        assert!(parse(Some(0), format!("{tree}extra\0").as_bytes(), 40).is_err());
        assert!(parse(Some(1), tree.as_bytes(), 64).is_err());
        let mut paths = vec!["a".to_owned(); PATH_LIMIT + 1];
        assert!(display(&mut paths));
        assert_eq!(paths.len(), PATH_LIMIT);
    }
}
