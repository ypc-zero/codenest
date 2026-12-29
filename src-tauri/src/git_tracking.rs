//! 只读查询当前工作树的上游。只比较本地引用和提交，不扫描文件、更新索引或联系远端。

use super::{git_command, run, validate_oid, Worktree, METADATA_LIMIT};
use serde::Serialize;
use std::{collections::BTreeSet, path::Path};

/// Git 诊断可能包含配置中的地址或认证数据，查询失败时只返回固定提示。
const QUERY_ERROR: &str = "无法读取 Git 分支跟踪信息，请检查仓库和配置后重试。";

/// 当前工作树的跟踪快照。计数以本地已有的上游引用为准，不代表服务器的实时状态。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tracking {
    /// Git 解析出的工作树根目录，关联工作树各自独立。
    pub root: String,
    /// 当前分支短名，分离 HEAD 时与工作台一致，取完整提交标识的前八位。
    pub branch: String,
    /// branch 为普通分支，unborn 为尚无提交的分支，detached 为分离 HEAD。
    pub head_state: &'static str,
    /// 按名称去重、排序的可用远端，不包含地址、凭据和本地上游占位符。
    pub remotes: Vec<String>,
    /// 按 Git 有效提取规则解析出的上游显示名，引用消失后仍保留已知的映射。
    pub upstream: Option<String>,
    /// 上游所属的已配置远端，本地上游为点号，无法确定时为空。
    pub upstream_remote: Option<String>,
    /// tracking 表示计数有效，gone 表示映射的引用不存在，none 表示没有上游。
    /// unborn 和 detached 与 HEAD 状态一致，unknown 表示无法可靠解析或比较。
    pub state: &'static str,
    /// 仅当前分支可达的提交数，只在 tracking 状态下与 behind 成对返回。
    pub ahead: Option<u64>,
    /// 仅上游可达的提交数，未能完成比较时不以零代替。
    pub behind: Option<u64>,
    /// 与计数同源的完整对象及映射，供后端固定比较范围。常规状态查询不向界面扩展协议。
    #[serde(skip)]
    pub(super) pair: Option<Upstream>,
}

/// 当前分支与上游各自的真实引用。比较和写入都使用 Git 解析出的完整身份，不重新解析显示短名。
#[derive(Debug, Hash)]
pub(super) struct Upstream {
    /// 读取当前分支时得到的完整提交标识。
    pub head: String,
    /// 上游在本地保存的完整提交标识，可能因下一次获取而改变。
    pub target: String,
    /// 上游完整的本地引用名，区分同名的远端跟踪分支、本地分支与其他映射。
    pub reference: String,
    /// 解析上游时采用的远端，点号代表本地分支。
    pub remote: String,
    /// 上游在来源仓库中的全名，用于复核实际的分支跟踪配置。
    pub source: String,
    /// 只允许直接指向提交的常规分支参与写入，符号别名仍可用于只读浏览。
    pub direct: bool,
}

/// 使用统一的离线环境并限制输出。只有无诊断的退出码 1 才表示缺少配置或 HEAD 已分离。
pub(super) fn query(root: &Path, args: &[&str]) -> Result<Option<Vec<u8>>, String> {
    let mut cmd = git_command(root);
    cmd.arg("--no-replace-objects").args(args);
    let output = run(cmd, METADATA_LIMIT).map_err(|_| QUERY_ERROR)?;
    if output.stdout.len() > METADATA_LIMIT || !output.stderr.is_empty() {
        return Err(QUERY_ERROR.into());
    }
    match output.status.code() {
        Some(0) => Ok(Some(output.stdout)),
        Some(1) if output.stdout.is_empty() => Ok(None),
        _ => Err(QUERY_ERROR.into()),
    }
}

/// 只去掉 Git 输出本身的行尾，不修剪名称。多行值不能冒充单行引用或配置。
pub(super) fn line(root: &Path, args: &[&str]) -> Result<Option<String>, String> {
    let Some(bytes) = query(root, args)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| QUERY_ERROR)?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    if text.contains(['\r', '\n']) {
        return Err(QUERY_ERROR.into());
    }
    Ok(Some(text.to_owned()))
}

/// 查询两个固定提交的唯一最佳共同祖先。多行结果、无关联历史和本地对象不足均返回空值，
/// 让分叉比较保留逐提交入口，并让冲突检查只显示能够核实的索引阶段。
pub(super) fn unique_merge_base(root: &Path, head: &str, target: &str) -> Option<String> {
    validate_oid(head).ok()?;
    validate_oid(target).ok()?;
    let base = line(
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
    (base.len() == head.len() && base.len() == target.len()).then_some(base)
}

/// 排除非引用名称，尤其是 URL、SSH 地址、绝对路径、选项和控制字符。
/// 保留合法的点号、中文与层级分隔符，远端本身也可以包含斜线。
pub(super) fn displayable(name: &str) -> bool {
    !name.starts_with('-')
        && !name.ends_with('.')
        && !name.contains([':', '\\', '~', '^', '?', '*', '['])
        && !name.contains("..")
        && !name.contains("@{")
        && !name.chars().any(|c| super::hidden(c) || c.is_whitespace())
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

/// 只向 Git 请求具有非空地址的配置键名，避免读取地址值，或将残留的跟踪引用当作远端。
/// 使用 NUL 划分记录，异常名称不能伪造额外的远端。每次预检都重新读取生效的配置。
pub(super) fn remote_names(root: &Path) -> Result<Vec<String>, String> {
    let keys = query(
        root,
        &[
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            r"^remote\..+\.url$",
            "[^[:space:]]",
        ],
    )?
    .unwrap_or_default();
    let mut names = BTreeSet::new();
    for key in keys.split(|byte| *byte == 0) {
        if let Some(name) = std::str::from_utf8(key)
            .ok()
            .and_then(|key| key.strip_prefix("remote.")?.strip_suffix(".url"))
            .filter(|name| displayable(name))
        {
            names.insert(name.to_owned());
        }
    }
    Ok(names.into_iter().collect())
}

/// 只接受完整引用的精确匹配。for-each-ref 也可能返回同前缀的子分支，
/// 不能把它当成已删除的上游，也不能让同名标签参与 Git 的短名解析。
fn ref_record(root: &Path, name: &str, fields: &str) -> Result<Option<String>, String> {
    let format = format!("--format=%(refname)%00{fields}");
    let row =
        line(root, &["for-each-ref", "--count=1", &format, "--", name])?.ok_or(QUERY_ERROR)?;
    if row.is_empty() {
        return Ok(None);
    }
    let (actual, record) = row.split_once('\0').ok_or(QUERY_ERROR)?;
    Ok((actual == name).then(|| record.to_owned()))
}

/// 比较固定的完整提交标识。左侧是本地分支，右侧是上游，任一对象缺失均不返回部分计数。
pub(super) fn counts(root: &Path, head: &str, upstream: &str) -> Option<(u64, u64)> {
    validate_oid(head).ok()?;
    validate_oid(upstream).ok()?;
    let range = format!("{head}...{upstream}");
    // 两端已固定为完整对象标识。即使有人以某个完整标识命名标签，也不让歧义警告干扰计数。
    let result = line(
        root,
        &[
            "-c",
            "core.warnAmbiguousRefs=false",
            "rev-list",
            "--left-right",
            "--count",
            &range,
            "--",
        ],
    )
    .ok()??;
    let (ahead, behind) = result.split_once('\t')?;
    Some((ahead.parse().ok()?, behind.parse().ok()?))
}

/// 状态计数及持锁后的最终检查共用同一行数据，并按完整引用名精确匹配。
pub(super) fn branch_record(root: &Path, head: &str) -> Result<Option<String>, String> {
    ref_record(
        root,
        head,
        "%(HEAD)%00%(objectname)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)%00%(symref)",
    )
}

/// 让 Git 解析当前分支的有效上游和所属远端，支持单分支克隆、自定义映射与本地上游。
/// 查询过程中发生错误时保留 unknown，只有已确认缺少引用时才报告 gone。
fn read_branch(root: &Path, head: &str, snapshot: &mut Tracking) -> Result<(), String> {
    let Some(row) = branch_record(root, head)? else {
        snapshot.head_state = "unborn";
        snapshot.state = "unborn";
        return Ok(());
    };
    let fields = row.split('\0').collect::<Vec<_>>();
    let ["*", oid, target, remote, source, local_alias] = fields.as_slice() else {
        // 两次查询之间工作树可能切换了分支，不能套用旧分支的计数。
        return Ok(());
    };
    if target.is_empty() {
        // 没有 merge 配置和配置被提取规则排除时，Git 的 upstream 字段都会为空。
        let key = format!("branch.{}.merge", snapshot.branch);
        if query(root, &["config", "--get", &key])?.is_none() {
            snapshot.state = "none";
        } else {
            let key = format!("branch.{}.remote", snapshot.branch);
            snapshot.upstream_remote = line(root, &["config", "--get", &key])?
                .filter(|name| name == "." || snapshot.remotes.contains(name));
        }
        return Ok(());
    }
    if *remote != "." && !snapshot.remotes.iter().any(|name| name == remote) {
        return Ok(());
    }
    let Some(label) = target
        .strip_prefix("refs/remotes/")
        .or_else(|| target.strip_prefix("refs/heads/"))
        .or_else(|| target.strip_prefix("refs/"))
        .filter(|label| displayable(label))
    else {
        return Ok(());
    };
    snapshot.upstream_remote = Some((*remote).to_owned());
    snapshot.upstream = Some(label.to_owned());
    let Some(row) = ref_record(root, target, "%(objectname)%00%(symref)%00%(objecttype)")? else {
        snapshot.state = "gone";
        return Ok(());
    };
    let fields = row.split('\0').collect::<Vec<_>>();
    let [tip, alias, "commit"] = fields.as_slice() else {
        return Ok(());
    };
    if let Some((ahead, behind)) = counts(root, oid, tip) {
        snapshot.state = "tracking";
        snapshot.ahead = Some(ahead);
        snapshot.behind = Some(behind);
        snapshot.pair = Some(Upstream {
            head: (*oid).to_owned(),
            target: (*tip).to_owned(),
            reference: (*target).to_owned(),
            remote: (*remote).to_owned(),
            source: (*source).to_owned(),
            direct: local_alias.is_empty() && alias.is_empty(),
        });
    }
    Ok(())
}

/// 从所选项目定位工作树，只读取 HEAD、配置、引用与提交图，不需要工作区状态清单。
pub fn read(project: &Path) -> Result<Tracking, String> {
    let root = Worktree::find_root(project).map_err(|_| "无法识别项目所属的 Git 工作树。")?;
    let mut snapshot = Tracking {
        root: root.display().to_string(),
        branch: String::new(),
        head_state: "branch",
        remotes: remote_names(&root)?,
        upstream: None,
        upstream_remote: None,
        state: "unknown",
        ahead: None,
        behind: None,
        pair: None,
    };
    if let Some(head) = line(&root, &["symbolic-ref", "--quiet", "HEAD"])? {
        snapshot.branch = head
            .strip_prefix("refs/heads/")
            .ok_or(QUERY_ERROR)?
            .to_owned();
        // 已识别工作树和分支，即使配置无效或引用损坏也能展示基本信息。
        let _ = read_branch(&root, &head, &mut snapshot);
    } else {
        let oid =
            line(&root, &["show-ref", "--verify", "--hash", "--", "HEAD"])?.ok_or(QUERY_ERROR)?;
        validate_oid(&oid)?;
        snapshot.branch = oid[..8].to_owned();
        snapshot.head_state = "detached";
        snapshot.state = "detached";
    }
    Ok(snapshot)
}

#[cfg(test)]
#[path = "git_tracking_tests.rs"]
mod tests;
