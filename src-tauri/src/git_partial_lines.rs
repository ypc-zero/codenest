//! Git 统一补丁的行映射。所有方向都使用原始预览坐标，替换需要同时选中两侧。

use super::{Hunk, Preview, Range};

/// 比较层决定补丁来自哪里，合成方向则决定基底位于补丁哪一侧。丢弃与取消暂存共用反向逻辑。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    /// 以旧侧为基底，删除选中的减号行，插入选中的加号行。
    Forward,
    /// 以新侧为基底，移除选中的加号行，恢复选中的减号行。
    Reverse,
}

/// 不能确定原文坐标时必须停止，不能像普通补丁工具一样搜索相似行。
const INVALID: &str = "无法核对统一补丁与文件原文，请刷新后重试。";
/// Git 在无换行的行后补一个展示用 LF，并紧随这个独立标记。命令环境固定为 C。
const NO_EOL: &str = "\\ No newline at end of file\n";

/// 禁止将有损转码的展示文本写回索引。即使属性强制文本差异也拒绝 NUL。
pub(super) fn text(bytes: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|s| !s.contains('\0'))
        .ok_or_else(|| "二进制或非 UTF-8 文件不支持精细暂存。".into())
}

/// 解码 -起点,数量 或 +起点,数量。省略数量表示一行，零行表示在起点后插入。
fn position(field: &str, sign: char) -> Option<(usize, usize)> {
    let value = field.strip_prefix(sign)?;
    let (start, count) = value.split_once(',').unwrap_or((value, "1"));
    let count = count.parse().ok()?;
    let offset = start
        .parse::<usize>()
        .ok()?
        .checked_sub(usize::from(count != 0))?;
    Some((offset, count))
}

/// 只解析本机 Git 生成的单文件普通补丁。核对正文计数，避免块头、文件头或尾标被选作代码。
pub(super) fn parse(content: &str) -> Result<Vec<Hunk>, String> {
    let mut hunks = Vec::new();
    let mut rows = content.split_inclusive('\n').enumerate().peekable();
    while let Some((header, row)) = rows.next() {
        if row.starts_with("Binary files ") {
            return Err("Git 将这个文件识别为二进制文件，无法精细暂存。".into());
        }
        if !row.starts_with("@@ ") {
            if !hunks.is_empty() || (header != 0 && row.starts_with("diff --git ")) {
                return Err(INVALID.into());
            }
            continue;
        }
        let mut fields = row.split_ascii_whitespace().skip(1);
        let (old_offset, old_count) = fields
            .next()
            .and_then(|s| position(s, '-'))
            .ok_or(INVALID)?;
        let (new_offset, new_count) = fields
            .next()
            .and_then(|s| position(s, '+'))
            .ok_or(INVALID)?;
        if fields.next() != Some("@@") {
            return Err(INVALID.into());
        }
        let mut old = 0;
        let mut new = 0;
        let mut end = header + 1;
        while let Some(&(index, line)) = rows.peek() {
            if line.starts_with("@@ ") {
                break;
            }
            match line.as_bytes().first() {
                Some(b' ') => {
                    old += 1;
                    new += 1;
                }
                Some(b'-') => old += 1,
                Some(b'+') => new += 1,
                _ => return Err(INVALID.into()),
            }
            rows.next();
            end = index + 1;
            if rows.next_if(|(_, marker)| *marker == NO_EOL).is_some() {
                end += 1;
            }
        }
        if (old, new) != (old_count, new_count) {
            return Err(INVALID.into());
        }
        hunks.push(Hunk {
            header,
            start: header + 1,
            end,
            old_offset,
            new_offset,
        });
    }
    if hunks.is_empty() {
        return Err("没有可选择的文本改动，请刷新或按整文件操作。".into());
    }
    Ok(hunks)
}

/// 将任意顺序的半开选区映射到补丁行。拒绝跨块、空选区及重叠，先检查边界再访问数组。
fn selection(hunks: &[Hunk], ranges: &[Range], rows: &[&str]) -> Result<Vec<bool>, String> {
    if ranges.is_empty() || ranges.len() > rows.len() {
        return Err("请选择有效的改动行或差异块。".into());
    }
    let mut selected = vec![false; rows.len()];
    for range in ranges {
        let index = hunks.partition_point(|h| h.end <= range.start);
        if range.start >= range.end
            || !hunks
                .get(index)
                .is_some_and(|h| range.start >= h.start && range.end <= h.end)
        {
            return Err("选区为空、越界或跨越块头，请按块选择。".into());
        }
        let mut changed = false;
        for i in range.start..range.end {
            if selected[i] {
                return Err("选区存在重叠，请重新选择。".into());
            }
            selected[i] = true;
            changed |= rows[i].starts_with(['+', '-']);
        }
        if !changed {
            return Err("选区内没有增删行，上下文和换行标记不能单独操作。".into());
        }
    }
    Ok(selected)
}

/// 两条原本独立的行不能因为只选中半个末行替换而粘连。此时需由用户一起选择相关行。
fn append(result: &mut Vec<u8>, line: &str) -> Result<(), String> {
    if !result.is_empty() && !result.ends_with(b"\n") {
        return Err("选区会拼接没有末尾换行的文本，请同时选择末行的增删行。".into());
    }
    result.extend_from_slice(line.as_bytes());
    Ok(())
}

/// 逐行验证基底侧的原文。所有跳过的块间内容直接来自基底，不依赖此前选区造成的行号增减。
/// 暂存及取消暂存始终传入真实索引；丢弃传入已核实的工作区在 Git 中对应的文本。
pub(super) fn compose(
    preview: &Preview,
    direction: Direction,
    ranges: &[Range],
    base: &str,
) -> Result<Vec<u8>, String> {
    let rows: Vec<_> = preview.diff.content.split_inclusive('\n').collect();
    let selected = selection(&preview.hunks, ranges, &rows)?;
    let reverse = direction == Direction::Reverse;
    let remove = if reverse { '+' } else { '-' };
    let mut original = base.split_inclusive('\n');
    let mut cursor = 0;
    let mut result = Vec::with_capacity(base.len());
    for hunk in &preview.hunks {
        let offset = if reverse {
            hunk.new_offset
        } else {
            hunk.old_offset
        };
        if offset < cursor {
            return Err(INVALID.into());
        }
        for _ in cursor..offset {
            append(&mut result, original.next().ok_or(INVALID)?)?;
        }
        cursor = offset;
        for i in hunk.start..hunk.end {
            let row = rows[i];
            if row == NO_EOL {
                continue;
            }
            let mut line = &row[1..];
            if rows.get(i + 1) == Some(&NO_EOL) {
                line = line.strip_suffix('\n').ok_or(INVALID)?;
            }
            let context = row.starts_with(' ');
            let from_base = context || row.starts_with(remove);
            if from_base {
                if original.next() != Some(line) {
                    return Err(INVALID.into());
                }
                cursor += 1;
            }
            // 保留上下文、未选中的原文和选中的目标行，其他行仅参与坐标核对。
            if context || selected[i] != from_base {
                append(&mut result, line)?;
            }
        }
    }
    for line in original {
        append(&mut result, line)?;
    }
    if result == base.as_bytes() {
        return Err("选中内容不会产生变化，请重新选择。".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::GitDiff;

    /// 不可信的边界值、上下文、块头、尾标或重叠选区不能因切片越界导致崩溃或被静默裁剪。
    #[test]
    fn rejects_invalid_ranges_and_incomplete_hunks() {
        let patch = "@@ -1,2 +1,2 @@\n context\n-old\n+new\n\\ No newline at end of file\n";
        let h = parse(patch).unwrap();
        let rows = patch.split_inclusive('\n').collect::<Vec<_>>();
        let r = |start, end| Range { start, end };
        for ranges in [
            vec![],
            vec![r(0, 3)],
            vec![r(1, 2)],
            vec![r(2, 2)],
            vec![r(3, 2)],
            vec![r(4, 5)],
            vec![r(1, 6)],
            vec![r(2, usize::MAX)],
            vec![r(2, 4), r(3, 4)],
        ] {
            assert!(selection(&h, &ranges, &rows).is_err(), "{ranges:?}");
        }
        assert!(parse("@@ -1 +1 @@\n-a\n").is_err());
        assert!(parse("@@ -1 +1 @@\n-a\n+b\n@@@ unexpected\n").is_err());
    }

    /// 模拟前一块未选、后一块纯新增或纯删除，覆盖零行偏移、相邻范围和原文不匹配。
    #[test]
    fn empty_sides_and_omitted_counts_use_index_coordinates() {
        let patch = "@@ -0,0 +1 @@\n+head\n@@ -2 +2,0 @@\n-b\n";
        let view = Preview {
            token: String::new(),
            diff: GitDiff::new("patch", patch),
            hunks: parse(patch).unwrap(),
        };
        let tail = [Range { start: 3, end: 4 }];
        assert_eq!(
            compose(&view, Direction::Forward, &tail, "a\nb\n").unwrap(),
            b"a\n"
        );
        assert_eq!(
            compose(&view, Direction::Reverse, &tail, "head\na\n").unwrap(),
            b"head\na\nb\n"
        );
        assert!(compose(&view, Direction::Forward, &tail, "a\nwrong\n").is_err());
    }
}
