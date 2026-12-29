//! 只读提交历史。一次读取引用，随后使用快照中的完整对象标识分页，分支移动不会改变已有页的排序。

use super::{
    bounded, git_command, read_patch, run, run_with_input, validate_oid, validate_path, GitDiff,
    GitOutput, Worktree, METADATA_LIMIT, PATCH_OPTIONS, PREVIEW_LIMIT, STATUS_LIMIT,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::Command,
};

/// 在已核对的本地与上游快照之间分页，并按指定基点读取两棵提交树的净差异。
#[path = "git_incoming.rs"]
pub mod incoming;

/// 每次最多向页面交付的提交数，额外读取一条来判断是否还有下一页。
const PAGE_LIMIT: u32 = 200;
/// 关闭会从仓库配置开启的附加输出，保证提交字段和原始头的解析方式确定。
const LOG_OPTIONS: &[&str] = &[
    "--no-decorate",
    "--no-show-signature",
    "--no-notes",
    "--no-color",
    "--no-patch",
    "--no-abbrev-commit",
    "--encoding=UTF-8",
];

/// 一条可绘制的分支或标签，使用完整名称作为稳定键。
#[derive(Debug, Serialize)]
pub struct HistoryRef {
    /// 包含命名空间的 Git 引用名。
    pub name: String,
    /// 分支或标签的界面显示名。
    pub label: String,
    /// local、remote、tag 分别表示本地分支、远端跟踪分支、标签。
    pub kind: &'static str,
    /// 引用指向的对象，附注标签使用已经剥离的最终对象标识。
    pub oid: String,
}

/// 同一次 Git 查询中的 HEAD 与引用，供筛选、分页和节点标签共同使用。
#[derive(Debug, Serialize)]
pub struct HistoryRefs {
    /// 当前工作树 HEAD，分离状态也保留标识，尚无提交时为空。
    pub head: Option<String>,
    /// 已有的本地、远端跟踪分支与标签，按完整引用名排序。
    pub refs: Vec<HistoryRef>,
}

/// 组成一行提交图的元数据，不包含正文和变更文件。
#[derive(Debug, Serialize)]
pub struct HistoryCommit {
    /// 提交的完整对象标识。
    pub oid: String,
    /// 当前可遍历图中的有序父节点，合并提交保留所有父节点。
    pub parents: Vec<String>,
    /// Git 整理后的单行提交说明。
    pub subject: String,
    /// 提交作者显示名。
    pub author: String,
    /// 作者时间的严格 ISO 8601 表示，保留原时区。
    pub date: String,
}

/// 有界拓扑分页。下一页沿用相同 tips 并跳过已加载的提交数。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    /// 按 Git 拓扑顺序排列的节点，子节点先于父节点。
    pub commits: Vec<HistoryCommit>,
    /// 当前页之后仍有可访问的提交。
    pub has_more: bool,
}

/// 两棵提交树之间的文件条目，根提交以空树为基准，不携带补丁内容。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitFile {
    /// 相对于仓库根目录的目标路径。
    pub path: String,
    /// 重命名或复制前的路径。
    pub original_path: Option<String>,
    /// Git 的单字符状态，例如 A、M、D 或 R。
    pub status: char,
}

/// 选中提交的说明、父节点和相对于所选父节点的文件清单。
#[derive(Debug, Serialize)]
pub struct CommitDetail {
    /// 已核对的完整提交标识。
    pub oid: String,
    /// 提交对象本身记录的父节点，保持 Git 原始顺序。
    pub parents: Vec<String>,
    /// 本次比较的父节点，根提交为空。
    pub parent: Option<String>,
    /// 含标题的完整提交说明，超出预算时附上说明。
    pub message: String,
    /// 相对于所选父提交的变更文件。
    pub files: Vec<CommitFile>,
}

/// 历史查询只从本地对象读取。忽略可移动的替换引用，固定提交标识的分页和详情使用同一组真实对象。
fn history_command(root: &Path) -> Command {
    let mut cmd = git_command(root);
    cmd.arg("--no-replace-objects");
    cmd
}

/// 读取全部分支与标签的固定起点。show-ref 同时提供 HEAD 和附注标签的剥离记录，离线可用。
pub fn refs(project: &Path) -> Result<HistoryRefs, String> {
    // 引用不依赖当前路径前缀，Git 能从任何项目子目录定位，不必先启动 rev-parse。
    let mut cmd = history_command(project);
    cmd.args(["show-ref", "--head", "--dereference"]);
    let output = run(cmd, METADATA_LIMIT)?;
    if output.stdout.len() > METADATA_LIMIT {
        return Err("仓库引用清单超过读取上限。".into());
    }
    if output.status.code() == Some(1) && output.stderr.is_empty() && output.stdout.is_empty() {
        return Ok(HistoryRefs {
            head: None,
            refs: vec![],
        });
    }
    let bytes = output.checked()?;
    let rows = std::str::from_utf8(&bytes).map_err(|_| "Git 引用名称编码无法识别")?;
    let mut head = None;
    let mut refs = BTreeMap::new();
    for row in rows.lines() {
        let (oid, name) = row.split_once(' ').ok_or("Git 引用记录不完整")?;
        validate_oid(oid)?;
        if name == "HEAD" {
            head = Some(oid.to_owned());
            continue;
        }
        let name = name.strip_suffix("^{}").unwrap_or(name);
        let (kind, label) = if let Some(label) = name.strip_prefix("refs/heads/") {
            ("local", label)
        } else if let Some(label) = name.strip_prefix("refs/remotes/") {
            if label.ends_with("/HEAD") {
                continue;
            }
            ("remote", label)
        } else if let Some(label) = name.strip_prefix("refs/tags/") {
            ("tag", label)
        } else {
            continue;
        };
        // Git 紧随附注标签输出 ^{} 行，覆盖标签对象为最终指向的对象。
        refs.insert(
            name.to_owned(),
            HistoryRef {
                name: name.into(),
                label: label.into(),
                kind,
                oid: oid.into(),
            },
        );
    }
    Ok(HistoryRefs {
        head,
        refs: refs.into_values().collect(),
    })
}

/// 历史和上游分页使用相同的拓扑顺序、字段格式和多取一条的规则。调用方只需补上已核对的范围。
fn page_command(project: &Path, offset: u32, limit: u32) -> Result<Command, String> {
    if limit == 0 || limit > PAGE_LIMIT {
        return Err(format!("每页提交数须在 1 至 {PAGE_LIMIT} 之间。"));
    }
    // Git 将 --skip 解析为有符号整数，拒绝超出其范围的偏移，避免原生报错或意外回到首页。
    if offset > i32::MAX as u32 {
        return Err("分页偏移量过大，请刷新后重试。".into());
    }
    // 历史只指定对象，不传路径筛选。从子目录读取时也能看到工作树的完整拓扑。
    let mut cmd = history_command(project);
    cmd.arg("log").args(LOG_OPTIONS).args([
        "--topo-order",
        "-z",
        "--format=%H%x00%P%x00%aI%x00%an%x00%s",
        &format!("--skip={offset}"),
        &format!("--max-count={}", limit + 1),
    ]);
    Ok(cmd)
}

/// 在固定起点集合上查询一页。排序前先归一化起点顺序，有多个同时间分支时翻页也保持一致。
pub fn page(
    project: &Path,
    tips: &[String],
    offset: u32,
    limit: u32,
) -> Result<HistoryPage, String> {
    let mut cmd = page_command(project, offset, limit)?;
    let mut starts = BTreeSet::new();
    for tip in tips {
        validate_oid(tip)?;
        starts.insert(tip.as_str());
    }
    if starts.is_empty() {
        return Ok(HistoryPage {
            commits: vec![],
            has_more: false,
        });
    }
    // 少数起点直接传参；大量分支改走 stdin，避免触及 Windows 的进程命令行长度上限。
    let output = if starts.len() <= 64 {
        cmd.args(starts).arg("--");
        run(cmd, METADATA_LIMIT)?
    } else {
        cmd.args(["--stdin", "--"]);
        let mut input = Vec::new();
        for tip in starts {
            input.extend_from_slice(tip.as_bytes());
            input.push(b'\n');
        }
        run_with_input(&mut cmd, METADATA_LIMIT, Some(input))?
    };
    parse_page(output, limit)
}

/// 拒绝超出预算的残缺结果，按 NUL 字段解析提交与全部父节点，额外的记录只用于判断下一页。
fn parse_page(output: GitOutput, limit: u32) -> Result<HistoryPage, String> {
    if output.stdout.len() > METADATA_LIMIT {
        return Err("本页提交元数据过大，请减少每页条数。".into());
    }
    let bytes = output.checked()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut fields = text.split_terminator('\0');
    let mut commits = Vec::new();
    while let Some(oid) = fields.next() {
        validate_oid(oid)?;
        let mut next = || fields.next().ok_or("Git 历史记录不完整");
        let parents = next()?.split_whitespace().map(str::to_owned).collect();
        let date = next()?.into();
        let author = next()?.into();
        let subject = next()?.into();
        commits.push(HistoryCommit {
            oid: oid.into(),
            parents,
            date,
            author,
            subject,
        });
    }
    let has_more = commits.len() > limit as usize;
    commits.truncate(limit as usize);
    Ok(HistoryPage { commits, has_more })
}

/// 核对真实提交及其父列表，默认选择首个父提交，根提交保留空父节点。
/// raw 格式保留浅克隆边界的真实父标识，避免将缺少父对象误判为“根提交全部新增”。
fn metadata(root: &Path, oid: &str, parent: Option<&str>) -> Result<CommitDetail, String> {
    validate_oid(oid)?;
    if let Some(parent) = parent {
        validate_oid(parent)?;
    }
    let mut cmd = history_command(root);
    cmd.arg("log")
        .args(LOG_OPTIONS)
        .args(["--no-walk=unsorted", "--format=raw", "-1", oid, "--"]);
    let output = run(cmd, PREVIEW_LIMIT)?;
    let truncated = output.stdout.len() > PREVIEW_LIMIT;
    let bytes = if truncated {
        output.stdout
    } else {
        output.checked()?
    };
    let raw = String::from_utf8_lossy(&bytes);
    // 使用 --allow-empty-message 创建的提交在 raw 输出中只有头部，没有空行分隔符。
    let (headers, body) = match raw.split_once("\n\n") {
        Some(parts) => parts,
        None if !truncated => (raw.as_ref(), ""),
        None => return Err("提交元数据过大，无法读取父节点。".into()),
    };
    let mut headers = headers.lines();
    if headers.next().and_then(|line| line.strip_prefix("commit ")) != Some(oid) {
        return Err("所选对象不是该提交，请刷新历史。".into());
    }
    let parents: Vec<String> = headers
        .filter_map(|line| line.strip_prefix("parent "))
        .map(str::to_owned)
        .collect();
    for id in &parents {
        validate_oid(id)?;
    }
    if let Some(parent) = parent {
        if !parents.iter().any(|id| id == parent) {
            return Err("所选标识不是这个提交的父提交。".into());
        }
    }
    let parent = parent
        .map(str::to_owned)
        .or_else(|| parents.first().cloned());
    let mut message = body
        .lines()
        .map(|line| line.strip_prefix("    ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    if truncated {
        message.push_str("\n…（提交说明超过 256 KiB，已截断）");
    }
    Ok(CommitDetail {
        oid: oid.into(),
        parents,
        parent,
        message,
        files: vec![],
    })
}

/// 仅比较两个指定的树；根提交使用 Git 的 --root 语义，兼容 SHA-1 和 SHA-256 仓库。
fn comparison(root: &Path, base: Option<&str>, target: &str, options: &[&str]) -> Command {
    let mut cmd = history_command(root);
    cmd.args(["diff-tree", "-r", "--no-commit-id", "--root"])
        .args(options);
    if let Some(base) = base {
        cmd.arg(base);
    }
    cmd.arg(target).arg("--");
    cmd
}

/// 为只读和浅克隆场景保留缺失对象的具体 Git 诊断，并给出本地可采取的操作。
fn comparison_error(error: String) -> String {
    if error.contains("bad object")
        || error.contains("bad tree object")
        || error.contains("unable to read tree")
    {
        format!("本地缺少比较所需的对象，请先补齐仓库历史再刷新。{error}")
    } else {
        error
    }
}

/// 读取正文和相对所选父提交的文件清单，此时不生成补丁。
pub fn detail(project: &Path, oid: &str, parent: Option<&str>) -> Result<CommitDetail, String> {
    let root = Worktree::find_root(project)?;
    let mut detail = metadata(&root, oid, parent)?;
    detail.files = comparison_files(&root, detail.parent.as_deref(), &detail.oid)?;
    Ok(detail)
}

/// 读取指定树之间的文件清单，按 NUL 分隔保留原始路径，重命名或复制记录同时保留源和目标。
fn comparison_files(
    root: &Path,
    base: Option<&str>,
    target: &str,
) -> Result<Vec<CommitFile>, String> {
    let cmd = comparison(
        root,
        base,
        target,
        &[
            "--name-status",
            "-z",
            "--find-renames",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
        ],
    );
    let bytes = bounded(cmd, STATUS_LIMIT, "本次比较的文件清单").map_err(comparison_error)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "提交中含无法识别编码的文件名")?;
    let mut fields = text.split_terminator('\0');
    let mut files = Vec::new();
    while let Some(code) = fields.next() {
        let status = code.chars().next().ok_or("提交文件状态缺失")?;
        let first = fields.next().ok_or("提交文件路径缺失")?;
        let (path, original_path) = if matches!(status, 'R' | 'C') {
            (
                fields.next().ok_or("重命名文件缺少目标路径")?,
                Some(first.into()),
            )
        } else {
            (first, None)
        };
        files.push(CommitFile {
            path: path.into(),
            original_path,
            status,
        });
    }
    Ok(files)
}

/// 在启动 Git 前同时校验目标路径与可选的原路径，防止其中任一参数越出仓库范围。
fn validate_paths(path: &str, original_path: Option<&str>) -> Result<(), String> {
    validate_path(path)?;
    if let Some(original) = original_path {
        validate_path(original)?;
    }
    Ok(())
}

/// 仅在分隔符后追加已校验的字面路径，沿用禁用外部比较器和文本转换的有界补丁读取逻辑。
fn comparison_patch(
    mut cmd: Command,
    path: &str,
    original_path: Option<&str>,
) -> Result<GitDiff, String> {
    cmd.arg(path);
    if let Some(original) = original_path {
        cmd.arg(original);
    }
    read_patch(cmd).map_err(comparison_error)
}

/// 点击文件后读取该父节点对应的补丁。路径始终是字面仓库相对路径，不访问工作区文件内容。
pub fn commit_diff(
    project: &Path,
    oid: &str,
    parent: Option<&str>,
    path: &str,
    original_path: Option<&str>,
) -> Result<GitDiff, String> {
    validate_paths(path, original_path)?;
    let root = Worktree::find_root(project)?;
    let detail = metadata(&root, oid, parent)?;
    let cmd = comparison(&root, detail.parent.as_deref(), &detail.oid, PATCH_OPTIONS);
    comparison_patch(cmd, path, original_path)
}
