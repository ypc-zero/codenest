//! 对已存在的未合并索引做只读检查。入口只接受项目、当前冲突路径和列表版本，
//! 不推演合并结果，不接收任意对象、引用或 Git 参数，也不触碰真实索引锁。

use super::{
    bounded, history,
    merge_state::{conflict_head as merge_head, needs_recovery},
    ordinary_file, parse_status_with, read_status, run, run_with_input, status_bytes, tracking,
    validate_oid, validate_path, write, GitDiff, Worktree, PATCH_OPTIONS, PREVIEW_LIMIT,
};
use serde::Serialize;
use std::{fs, path::Path, thread};

#[path = "git_conflict_blocks.rs"]
mod blocks;
#[path = "git_conflict_draft.rs"]
mod draft;

/// 单次浏览的冲突详情，阶段与工作区分别传输，缺少某个阶段不等于该版本内容为空。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitConflictDetail {
    /// 仓库根目录下的精确路径。
    pub path: String,
    /// Git porcelain v2 的双字母未合并状态。
    pub code: String,
    /// 实际存在的索引项，按 1、2、3 的顺序排列。
    pub stages: Vec<ConflictStage>,
    /// 工作区相对阶段 2 和 3 的组合补丁，无法比较时说明原因。
    pub working: GitDiff,
    /// 仅包含在合并两端历史中查到的相关重命名，不推断用户解决冲突时的意图。
    pub renames: Vec<ConflictRename>,
    /// 合并历史不可用或基点不唯一时给出的说明，不影响独立的索引预览。
    pub rename_note: Option<String>,
    /// 仅由当前未合并普通文本提取的试选材料，不提供任何写入权限。
    pub draft: Option<draft::Draft>,
    /// 不支持逐块预览时说明原因。阶段或工作区差异仍单独可查。
    pub draft_note: Option<String>,
}

/// 未合并索引中的一个真实版本。阶段号沿用 Git 语义，变基时不能固定解释为本地与远端。
#[derive(Debug, Serialize)]
pub struct ConflictStage {
    /// 1 为合并基准，2 和 3 为操作中的两个版本。
    pub stage: u8,
    /// 六位 Git 文件模式，包含可执行位、链接或子模块类型。
    pub mode: String,
    /// 当前索引记录的完整对象标识。
    pub oid: String,
    /// 有界的原始文本，或针对当前阶段的独立提示。
    pub preview: GitDiff,
}

/// 从唯一合并基点到单侧提交的历史改名，可能与当前索引路径不在同一行。
#[derive(Debug, Serialize)]
pub struct ConflictRename {
    /// 普通合并的 HEAD 侧为 2，MERGE_HEAD 侧为 3。
    pub stage: u8,
    /// Git 配对得到的基点路径。
    pub from: String,
    /// Git 配对得到的该侧最终路径。
    pub to: String,
}

/// 冲突已被其他工具解决、索引被替换或正在切换分支时，不向页面发送混合快照。
const STALE: &str = "冲突路径、分支或暂存内容已变化，请刷新改动列表后重新选择。";
/// 索引格式不符合 Git 公布的阶段矩阵，不能将损坏的数据当作某侧删除。
const INVALID: &str = "无法核对 Git 冲突阶段，请在本地检查索引后刷新。";
/// 普通双头合并之外不能仅凭同名路径或相同对象认定改名。
const NO_HISTORY: &str = "无法确认普通双头合并及唯一基点，未推断改名关系。";
/// 预留完整对象名、对象类型、十进制字节数和两次换行，不计入正文的 256 KiB 限制。
const BATCH_OVERHEAD: usize = 128;

/// 限定在当前版本的一条真实冲突记录。仅复制所选行，避免查询历史期间保留整份改动列表。
fn selected(
    tree: &Worktree,
    path: &str,
    expected: &str,
) -> Result<(Option<String>, String), String> {
    let bytes = status_bytes(tree)?;
    let mut row = None;
    let repo = parse_status_with(&tree.root, &bytes, |name, raw| {
        if name == path {
            row = Some(raw);
        }
    })?;
    if repo.write_token != expected {
        return Err(STALE.into());
    }
    Ok((repo.head_oid, row.ok_or(STALE)?.to_owned()))
}

/// 用三位掩码描述 Git 实际保留的阶段。路径中的空格属于最后一个字段，不能按空白再次拆分。
fn stage_mask(code: &str) -> Result<u8, String> {
    match code {
        "DD" => Ok(0b001),
        "AU" => Ok(0b010),
        "UD" => Ok(0b011),
        "UA" => Ok(0b100),
        "DU" => Ok(0b101),
        "AA" => Ok(0b110),
        "UU" => Ok(0b111),
        _ => Err(INVALID.into()),
    }
}

/// 按 m1/m2/m3 与 h1/h2/h3 成对检查类型和标识。不接受缩写、混合长度或与 XY 矛盾的占位项。
fn parse_stages(fields: &[&str]) -> Result<Vec<(u8, String, String)>, String> {
    if fields.len() != 11 || fields[0] != "u" {
        return Err(INVALID.into());
    }
    let mask = stage_mask(fields[1])?;
    let mut entries = Vec::with_capacity(3);
    for index in 0..3 {
        let mode = fields[3 + index];
        let oid = fields[7 + index];
        let present = mask & (1 << index) != 0;
        if validate_oid(oid).is_err()
            || oid.len() != fields[7].len()
            || oid.bytes().all(|b| b == b'0') == present
        {
            return Err(INVALID.into());
        }
        if present {
            if !matches!(mode, "100644" | "100755" | "120000" | "160000") {
                return Err(INVALID.into());
            }
            entries.push((index as u8 + 1, mode.into(), oid.into()));
        } else if mode != "000000" {
            return Err(INVALID.into());
        }
    }
    Ok(entries)
}

/// 遵循工作树显式的 -diff（含 binary 宏）和二进制驱动声明，不运行驱动或文本转换器。
fn binary_attribute(tree: &Worktree, path: &str) -> Result<bool, String> {
    let mut attr = tree.command(&["--no-replace-objects", "check-attr", "-z", "diff", "--"]);
    attr.arg(path);
    let output = bounded(attr, PREVIEW_LIMIT, "文件差异属性")?;
    let value = std::str::from_utf8(&output)
        .ok()
        .and_then(|text| text.strip_prefix(path))
        .and_then(|tail| tail.strip_prefix("\0diff\0"))
        .and_then(|tail| tail.strip_suffix('\0'))
        .ok_or(INVALID)?;
    match value {
        "unset" => Ok(true),
        "set" | "unspecified" => Ok(false),
        driver => {
            let key = format!("diff.{driver}.binary");
            let value = tracking::line(&tree.root, &["config", "--type=bool", "--get", &key])?;
            Ok(value.as_deref() == Some("true"))
        }
    }
}

/// 原样读取单个不可变 blob。batch 回显必须是同一完整对象和 blob 类型，拒绝标签剥离、
/// 缺失对象或截断正文。每个阶段单独设限，某一侧超大时其他小文件仍可查看。
fn blob(tree: &Worktree, oid: &str) -> Result<GitDiff, String> {
    let mut cmd = tree.command(&["--no-replace-objects", "cat-file", "--batch"]);
    let limit = PREVIEW_LIMIT + BATCH_OVERHEAD;
    let output = run_with_input(&mut cmd, limit, Some(format!("{oid}\n").into_bytes()))?;
    let (header, data) = output.stdout.split_at(
        output
            .stdout
            .iter()
            .position(|&b| b == b'\n')
            .ok_or(INVALID)?,
    );
    let size = std::str::from_utf8(header)
        .ok()
        .and_then(|line| line.strip_prefix(oid))
        .and_then(|tail| tail.strip_prefix(" blob "))
        .and_then(|digits| digits.parse::<usize>().ok())
        .ok_or(INVALID)?;
    if size > PREVIEW_LIMIT {
        return Ok(GitDiff::large());
    }
    let bytes = data
        .strip_prefix(b"\n")
        .and_then(|v| v.strip_suffix(b"\n"))
        .ok_or(INVALID)?;
    if !output.status.success() || bytes.len() != size {
        return Err(INVALID.into());
    }
    match std::str::from_utf8(bytes) {
        Ok(text) if !bytes.contains(&0) => Ok(GitDiff::new("text", text)),
        _ => Ok(GitDiff::new(
            "binary",
            "二进制或非 UTF-8 内容，不显示文本。",
        )),
    }
}

/// 模式先于内容判断。绝不沿链接打开磁盘目标，也不把子模块提交误当作父仓库中的文件。
fn stage_preview(tree: &Worktree, mode: &str, oid: &str, binary: &Result<bool, String>) -> GitDiff {
    match mode {
        "160000" => GitDiff::new("notice", "子模块仅显示提交标识。"),
        "120000" => GitDiff::new("notice", "这是符号链接，不读取链接目标。"),
        _ => match binary {
            Ok(true) => GitDiff::new("binary", "Git 属性将此路径标为二进制文件。"),
            Err(_) => GitDiff::new("notice", "无法核对文件差异属性，未读取正文。"),
            Ok(false) => blob(tree, oid).unwrap_or_else(|_| {
                GitDiff::new("notice", "本地缺少此阶段的完整文件对象，或对象无法读取。")
            }),
        },
    }
}

/// 组合补丁只在双方均有普通文本时有意义。仅有文件头或没有差异都不能证明冲突已解决。
fn working_diff(
    tree: &Worktree,
    path: &str,
    mode: &str,
    stages: &[ConflictStage],
) -> Result<GitDiff, String> {
    if mode == "000000" {
        return Ok(GitDiff::new(
            "notice",
            "工作区中没有此文件，索引仍有未解决记录。",
        ));
    }
    let file = ordinary_file(&tree.root, path)?;
    let Some(file) = file.filter(|_| matches!(mode, "100644" | "100755")) else {
        return Ok(GitDiff::new(
            "notice",
            "工作区路径不是普通文件，不读取内容。",
        ));
    };
    let sides: Vec<_> = stages.iter().filter(|item| item.stage != 1).collect();
    if sides.len() != 2 {
        return Ok(GitDiff::new(
            "notice",
            "此路径缺少一侧或两侧版本，无法生成工作区组合差异。",
        ));
    }
    if sides.iter().any(|side| side.preview.kind == "binary") {
        return Ok(GitDiff::new(
            "binary",
            "二进制或非 UTF-8 内容不显示组合差异。",
        ));
    }
    // 外部编辑器可能刚刚生成大文件。即便索引版本很小，也先检查工作区大小再交给 Git。
    if sides.iter().any(|side| side.preview.kind == "large")
        || fs::symlink_metadata(file).map_err(|_| STALE)?.len() > PREVIEW_LIMIT as u64
    {
        return Ok(GitDiff::large());
    }
    if sides.iter().any(|side| side.preview.kind != "text") {
        return Ok(GitDiff::new(
            "notice",
            "无法读取两侧的完整文本，未生成组合差异。",
        ));
    }
    let mut cmd = tree.command(&["--no-replace-objects", "diff", "--cc"]);
    cmd.args(PATCH_OPTIONS).arg("--").arg(path);
    let output = run(cmd, PREVIEW_LIMIT)?;
    if output.stdout.len() > PREVIEW_LIMIT {
        return Ok(GitDiff::large());
    }
    let bytes = output.checked()?;
    let binary = || GitDiff::new("binary", "工作区为二进制或非 UTF-8 内容，不显示组合差异。");
    let Ok(patch) = String::from_utf8(bytes) else {
        return Ok(binary());
    };
    if patch.contains('\0') || patch.lines().any(|line| line.starts_with("Binary files ")) {
        return Ok(binary());
    }
    if !patch.starts_with("diff --cc ") || !patch.contains("\n@@@ ") {
        return Ok(GitDiff::new(
            "notice",
            "当前没有可显示的组合差异，索引仍有未解决记录。",
        ));
    }
    Ok(GitDiff::new("patch", patch))
}

/// 从唯一共同基点比较整棵树。先做全局配对再筛选，保留“同一原名分别改到两个目标”的另一侧。
fn related_renames(
    root: &Path,
    path: &str,
    head: &str,
    other: &str,
) -> Result<Vec<ConflictRename>, String> {
    let mut pairs = merge_renames(root, head, other)?;
    let sources: Vec<_> = pairs
        .iter()
        .filter(|r| r.to == path)
        .map(|r| r.from.clone())
        .collect();
    pairs.retain(|r| r.from == path || sources.contains(&r.from));
    Ok(pairs)
}

/// 列表一次读取双方改名，避免逐个冲突重复遍历同一段历史。
pub(super) fn merge_renames(
    root: &Path,
    head: &str,
    other: &str,
) -> Result<Vec<ConflictRename>, String> {
    history::incoming::validate_commits(root, &[head, other])?;
    let base = tracking::unique_merge_base(root, head, other).ok_or(NO_HISTORY)?;
    let mut pairs = Vec::new();
    // 大范围分叉可能包含大量普通变更。沿用历史模块的 NUL 解析器，只为改名分配路径。
    for (stage, target) in [(2, head), (3, other)] {
        history::visit_changes(
            root,
            Some(&base),
            target,
            false,
            |_, status, to, original| {
                if let ('R', Some(from)) = (status, original) {
                    pairs.push(ConflictRename {
                        stage,
                        from: from.to_owned(),
                        to: to.to_owned(),
                    });
                }
            },
        )?;
    }
    Ok(pairs)
}

/// 只读详情入口。先校验列表版本，并行读取可选改名历史与实际索引正文，最后重验合并头和索引。
pub fn detail(project: &Path, path: &str, expected: &str) -> Result<GitConflictDetail, String> {
    let tree = Worktree::discover(project)?;
    let dir = write::git_directory(&tree.root, "--absolute-git-dir")?;
    Ok(inspect(&tree, &dir, path, expected)?.item)
}

/// 后端保留同一次读取的原文及两端，避免从组合差异逆推换行或在两次读取间混入新编辑。
pub(super) struct Snapshot {
    /// 可公开的详情。写回仍需检查状态、阶段和独立票据。
    pub(super) item: GitConflictDetail,
    /// 支持安全读取的工作区原文，即使标记已被去除也可用于比对备份。
    pub(super) text: Option<String>,
    /// 读取未解决记录时的当前提交。
    pub(super) head: Option<String>,
    /// 经操作标记检查的单一合并头。
    pub(super) target: Option<String>,
}

/// 缺失或损坏的标记、非文本原件不能被用作还原候选。
pub(super) fn check_original(bytes: &[u8]) -> Result<(), String> {
    blocks::parse(std::str::from_utf8(bytes).map_err(|_| "冲突原件编码无效。")?).map(|_| ())
}

/// 只读详情和确认共用同一份阶段校验、基点查询和块解析逻辑。
pub(super) fn inspect(
    tree: &Worktree,
    dir: &Path,
    path: &str,
    expected: &str,
) -> Result<Snapshot, String> {
    validate_path(path)?;
    let (head, raw) = selected(tree, path, expected)?;
    let fields: Vec<_> = raw.splitn(11, ' ').collect();
    let entries = parse_stages(&fields)?;
    let other = merge_head(dir);
    let recovery = needs_recovery(dir);
    let (stages, working, history, text) = thread::scope(|scope| {
        let history = scope.spawn(|| {
            let (head, other) = head.as_deref().zip(other.as_deref()).ok_or(NO_HISTORY)?;
            related_renames(&tree.root, path, head, other)
        });
        let binary = binary_attribute(tree, path);
        let stages: Vec<_> = entries
            .into_iter()
            .map(|(stage, mode, oid)| ConflictStage {
                preview: stage_preview(tree, &mode, &oid, &binary),
                stage,
                mode,
                oid,
            })
            .collect();
        // 与组合补丁分开读取，补丁的行前缀及缺省上下文不能用于还原整份工作区文件。
        let text = draft::capture(&tree.root, path, fields[6], &stages);
        let working = working_diff(tree, path, fields[6], &stages).unwrap_or_else(|_| {
            GitDiff::new("notice", "无法读取当前工作区的组合差异，请刷新后重试。")
        });
        (
            stages,
            working,
            history.join().ok().and_then(Result::ok),
            text,
        )
    });
    if read_status(tree)?.write_token != expected || merge_head(dir) != other {
        return Err(STALE.into());
    }
    // 改名查询成功同时证明两端提交可读取、合并基点唯一。未知操作与恢复现场只保留原有核对入口。
    let preview = match other.as_deref() {
        Some(target)
            if !recovery
                && !needs_recovery(dir)
                && history.is_some()
                && head.as_deref() != Some(target) =>
        {
            text.as_ref()
                .map_err(Clone::clone)
                .and_then(|content| draft::prepare(&tree.root, path, expected, target, content))
        }
        _ => Err("仅在可核实双亲和唯一基点、没有待核对备份的普通合并中提供逐块预览。".into()),
    };
    let (draft, draft_note) = match preview {
        Ok(value) => (Some(value), None),
        Err(reason) => (None, Some(reason)),
    };
    let (renames, rename_note) = match history {
        Some(pairs) => (pairs, None),
        None => (vec![], Some(NO_HISTORY.into())),
    };
    let item = GitConflictDetail {
        path: path.to_owned(),
        code: fields[1].to_owned(),
        stages,
        working,
        renames,
        rename_note,
        draft,
        draft_note,
    };
    Ok(Snapshot {
        item,
        text: text.ok(),
        head,
        target: other,
    })
}
