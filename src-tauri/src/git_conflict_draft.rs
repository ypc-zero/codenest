//! 基于磁盘原文生成只读试选材料。只提供标记内外的精确字符串，不从索引补全缺失内容。
use super::{blocks, ConflictStage, PREVIEW_LIMIT};
use crate::git::merge_backup::{original, validate_paths};
use serde::Serialize;
use std::{collections::hash_map::RandomState, hash::BuildHasher, path::Path, sync::LazyLock};

/// 只用于比较同一进程内两次读取的内容，不是用于写文件、暂存或继续合并的凭据。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 读取上限和原有工作区检查一致。拒绝链接、共享硬链接和读取期间大小变化。
const UNREADABLE: &str = "仅支持可安全读取且不超过 256 KiB 的普通工作区文件。";
/// 试选需要两个真实操作侧。索引中缺少一侧与文本冲突块某侧恰好为空含义不同。
const UNSUPPORTED: &str =
    "逐块预览需要双方均有完整的普通文本版本，缺失、二进制或受限内容请切换阶段核对。";

/// 单文件工作区快照。顺次拼接 before、所选内容和最终 tail 即为预览结果。
#[derive(Debug, Serialize)]
pub struct Draft {
    /// 绑定当前索引版本、目标提交、精确路径及整份原文，包含标记标签和换行。
    pub token: String,
    /// 按文件顺序排列的全部冲突块。没有有效冲突时不构造草稿。
    pub blocks: Vec<Section>,
    /// 最后一个结束标记之后的原文，可能没有末尾换行。
    pub tail: String,
}

/// 只发送一次块间公共正文。标记上下的内容可能已被编辑，不等同于索引版本。
#[derive(Debug, Serialize)]
pub struct Section {
    /// 起始标记在当前文件中的行号，从一开始。
    pub line: usize,
    /// 前一个冲突结束后至此块前的文字，包括用户已经完成的修改。
    pub before: String,
    /// 起始标记与基底或分界标记之间的当前原文。
    pub first: String,
    /// 分界标记与结束标记之间的当前原文。
    pub second: String,
    /// 只有带基底的冲突格式才有值，空基底仍保留空串。
    pub base: Option<String>,
}

/// 限定在已由未合并记录确认的 Git 路径，不接受前端自带正文或任意文件地址。
pub(super) fn capture(
    root: &Path,
    path: &str,
    mode: &str,
    stages: &[ConflictStage],
) -> Result<String, String> {
    if ![2, 3]
        .iter()
        .all(|number| stages.iter().any(|s| s.stage == *number))
        || stages
            .iter()
            .any(|s| s.preview.kind != "text" || !matches!(s.mode.as_str(), "100644" | "100755"))
    {
        return Err(UNSUPPORTED.into());
    }
    if !matches!(mode, "100644" | "100755") {
        return Err(UNREADABLE.into());
    }
    validate_paths(vec![path]).map_err(|_| UNREADABLE)?;
    let bytes = original(root, path, PREVIEW_LIMIT)
        .map_err(|_| UNREADABLE)?
        .ok_or(UNREADABLE)?;
    String::from_utf8(bytes)
        .ok()
        .filter(|s| !s.contains('\0'))
        .ok_or_else(|| "工作区内容为二进制或非 UTF-8，无法逐块预览。".into())
}

/// 读取组合补丁和历史后再次核实原文，单独发现 Git 状态令牌不覆盖的等长外部改动。
pub(super) fn prepare(
    root: &Path,
    path: &str,
    expected: &str,
    target: &str,
    text: &str,
) -> Result<Draft, String> {
    if original(root, path, PREVIEW_LIMIT)
        .map_err(|_| UNREADABLE)?
        .as_deref()
        != Some(text.as_bytes())
    {
        return Err("读取期间工作区文件已变化，请刷新后重试。".into());
    }
    let parsed = blocks::parse(text)?;
    let mut sections = Vec::with_capacity(parsed.len());
    let mut start = 0;
    for part in parsed {
        sections.push(Section {
            line: part.line,
            before: text[start..part.start].to_owned(),
            first: part.first,
            second: part.second,
            base: part.base,
        });
        start = part.end;
    }
    let version = VERSIONS.hash_one((root, path, expected, target, text));
    Ok(Draft {
        token: format!("{version:016x}"),
        blocks: sections,
        tail: text[start..].to_owned(),
    })
}
