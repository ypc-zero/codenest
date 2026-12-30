//! 只读解析工作区原文中的 Git 冲突块。按 Git 的 merge.conflictStyle 约定，
//! diff3 和 zdiff3 共用基底标记，块外的公共行始终留在原处。

/// 原文的 UTF-8 字节上限，与 Git 预览的 256 KiB 一致，计入 BOM 和所有行尾。
const MAX_BYTES: usize = 256 * 1024;
/// 一份文件最多展示的完整冲突块数，超出时不返回截断的结果。
const MAX_BLOCKS: usize = 200;
/// Git 默认的冲突标记宽度，不能根据首块猜测自定义 conflict-marker-size。
const MARKER_WIDTH: usize = 7;

/// 一个完整、连续的工作区冲突块。上下顺序按文件记录，不推断本地或远端身份。
#[derive(Debug)]
pub(super) struct Block {
    /// 起始标记首字符在原文中的 UTF-8 字节偏移，文件头 BOM 留在块外。
    pub(super) start: usize,
    /// 结束标记行之后的字节偏移，包含该行已有的 LF 或 CRLF，可直接用作切片右界。
    pub(super) end: usize,
    /// 起始标记所在行，从 1 开始计数。
    pub(super) line: usize,
    /// 起始标记与基底标记或分隔线之间的原文，保留行尾，允许为空。
    pub(super) first: String,
    /// 分隔线与结束标记之间的原文，保留行尾，允许为空。
    pub(super) second: String,
    /// 基底标记与分隔线之间的原文。普通合并为 None，空基底为 Some("")。
    pub(super) base: Option<String>,
}

/// 标记行在原文中的位置。只保存边界，等整个块闭合后一次性复制正文。
#[derive(Clone, Copy)]
struct Marker {
    /// 标记首字节的位置。
    start: usize,
    /// 标记行及其行尾之后的位置。
    end: usize,
    /// 供预览定位及错误提示使用的行号，从 1 开始。
    line: usize,
}

/// 按合法标记顺序记录当前所在的区域，避免把残缺块拼到下一块上。
enum Section {
    /// 块外，只能遇到起始标记。
    Outside,
    /// 上半段，记录起始标记。
    First(Marker),
    /// 共同基底，依次记录起始标记和基底标记。
    Base(Marker, Marker),
    /// 下半段，依次记录起始标记、可选基底标记和分隔线。
    Second(Marker, Option<Marker>, Marker),
}

/// 仅检查行首的四类 ASCII 标记。标签可省略，有标签时 Git 用空格分隔，
/// 分隔线必须独占整行。疑似自定义宽度或损坏的标记不能当作普通正文跳过。
fn marker_symbol(row: &str, line: usize) -> Result<Option<u8>, String> {
    let Some(symbol @ (b'<' | b'|' | b'=' | b'>')) = row.as_bytes().first().copied() else {
        return Ok(None);
    };
    let width = row.bytes().take_while(|&byte| byte == symbol).count();
    // Markdown 引用、表格、TypeScript 联合类型及双字符运算符都可能从行首开始。
    // 单双字符即使独占整行或后跟空格，也按正文保留。
    if width <= 2 {
        return Ok(None);
    }
    let suffix = &row[width..];
    if width < MARKER_WIDTH && !suffix.is_empty() && !suffix.starts_with(char::is_whitespace) {
        // 短符号串与正文相连（例如 ===value），没有标记与标签的分界。
        return Ok(None);
    }
    if width != MARKER_WIDTH {
        return Err(format!(
            "第 {line} 行的冲突标记长度异常，仅支持连续 7 个标记字符。"
        ));
    }
    if !suffix.is_empty()
        && (symbol == b'='
            || !suffix.starts_with(' ')
            || suffix.trim().is_empty()
            || suffix.contains('\r'))
    {
        return Err(format!(
            "第 {line} 行的冲突标记格式不明确，请在编辑器中核对。"
        ));
    }
    Ok(Some(symbol))
}

/// 顺序解析整份工作区文本。任一标记异常或超限都会拒绝整份预览，避免遗漏未闭合的块。
/// 仅在识别标记时跳过文件头 BOM 和行尾，所有切片都使用原始 UTF-8 字节坐标。
pub(super) fn parse(text: &str) -> Result<Vec<Block>, String> {
    if text.len() > MAX_BYTES {
        return Err("工作区文件超过 256 KiB，请在编辑器中查看冲突。".into());
    }
    if text.contains('\0') {
        return Err("工作区文件含有空字节，无法安全预览文本冲突。".into());
    }

    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut offset = text.len() - body.len();
    let mut section = Section::Outside;
    let mut blocks: Vec<Block> = Vec::new();
    for (index, raw) in body.split_inclusive('\n').enumerate() {
        let line = index + 1;
        let start = offset;
        offset += raw.len();
        let row = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(raw);
        let Some(symbol) = marker_symbol(row, line)? else {
            continue;
        };
        let marker = Marker {
            start,
            end: offset,
            line,
        };
        section = match (section, symbol) {
            (Section::Outside, b'<') => {
                if blocks.len() == MAX_BLOCKS {
                    return Err(format!("冲突块超过 {MAX_BLOCKS} 个，请在编辑器中查看。"));
                }
                Section::First(marker)
            }
            (Section::First(open), b'|') => Section::Base(open, marker),
            (Section::First(open), b'=') => Section::Second(open, None, marker),
            (Section::Base(open, base), b'=') => Section::Second(open, Some(base), marker),
            (Section::Second(open, base, divider), b'>') => {
                if blocks
                    .last()
                    .is_some_and(|previous| previous.base.is_some() != base.is_some())
                {
                    return Err(format!(
                        "第 {} 行起混用了带基底和不带基底的冲突格式。",
                        open.line
                    ));
                }
                blocks.push(Block {
                    start: open.start,
                    end: marker.end,
                    line: open.line,
                    first: text[open.end..base.unwrap_or(divider).start].to_owned(),
                    second: text[divider.end..marker.start].to_owned(),
                    base: base.map(|mark| text[mark.end..divider.start].to_owned()),
                });
                Section::Outside
            }
            (_, b'<') => return Err(format!("第 {line} 行出现嵌套冲突，无法安全分块。")),
            _ => return Err(format!("第 {line} 行的冲突标记缺失、重复或顺序异常。")),
        };
    }
    if !matches!(section, Section::Outside) {
        return Err("文件末尾的冲突块不完整，请检查分隔线和结束标记。".into());
    }
    if blocks.is_empty() {
        return Err("工作区文件中未找到完整的 Git 冲突块，请检查文件是否已手动处理。".into());
    }
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 最小双侧块，保留结束标记的换行，便于测试连续块和数量上限。
    const MERGE: &str = "<<<<<<< HEAD\n上\n=======\n下\n>>>>>>> topic\n";
    /// 带空基底的三方冲突，验证空基底与省略基底的区别。
    const THREE_WAY: &str = "<<<<<<< HEAD\n上\n||||||| base\n=======\n下\n>>>>>>> topic\n";

    /// 文件头 BOM 不属于起始行标记，正文中的 BOM、空白和不同的行尾必须逐字保留。
    #[test]
    fn keeps_bom_and_exact_byte_ranges() {
        let bom = "\u{feff}";
        let raw = "<<<<<<< HEAD\r\n\t甲🙂 \r\n\n=======\r\n\u{feff}乙\r\n>>>>>>> 分支 名\r\n";
        let gap = "公共行\r\n";
        let last = "<<<<<<<\n=======\n>>>>>>>";
        let text = format!("{bom}{raw}{gap}{last}");
        let blocks = parse(&text).unwrap();
        assert_eq!(blocks.len(), 2);
        let first = &blocks[0];
        assert_eq!(first.line, 1);
        assert_eq!(&text[..first.start], bom);
        assert_eq!(&text[first.start..first.end], raw);
        assert_eq!(first.first, "\t甲🙂 \r\n\n");
        assert_eq!(first.second, "\u{feff}乙\r\n");
        assert_eq!(first.base, None);
        let second = &blocks[1];
        assert_eq!(second.line, 8);
        assert_eq!(&text[first.end..second.start], gap);
        assert_eq!(&text[second.start..second.end], last);
        assert_eq!(second.end, text.len());
        assert!(second.first.is_empty() && second.second.is_empty());
    }

    /// zdiff3 已将相同的首尾移到块外，不能将它们重新并入任一侧或共同基底。
    #[test]
    fn preserves_three_way_slices_and_empty_sides() {
        let raw = "<<<<<<< HEAD\r\n||||||| 1234567 (共同基底)\r\n原文\r\n\r\n=======\r\n新增\r\n>>>>>>> 另一侧\r\n";
        let text =
            format!("共同开头\n{raw}共同结尾\n{THREE_WAY}<<<<<<<\n甲\n|||||||\n=======\n>>>>>>>\n");
        let blocks = parse(&text).unwrap();
        assert_eq!(blocks.len(), 3);
        let first = &blocks[0];
        assert_eq!(first.line, 2);
        assert_eq!(&text[first.start..first.end], raw);
        assert_eq!(first.first, "");
        assert_eq!(first.base.as_deref(), Some("原文\r\n\r\n"));
        assert_eq!(first.second, "新增\r\n");
        assert_eq!(&text[first.end..blocks[1].start], "共同结尾\n");
        assert_eq!(blocks[1].base.as_deref(), Some(""));
        assert_eq!(blocks[1].end, blocks[2].start);
        assert_eq!(blocks[2].first, "甲\n");
        assert_eq!(blocks[2].second, "");
    }

    /// 缩进、行中示例和组合补丁前缀均不能开启或关闭原文中的块。
    #[test]
    fn recognizes_only_line_starts() {
        let samples = " <<<<<<< HEAD\n文字 ||||||| base\n++=======\n\t>>>>>>> example\n<div>\n";
        for text in ["", "普通文件", samples] {
            assert!(parse(text).unwrap_err().contains("未找到"));
        }
        let text = format!("<<<<<<< HEAD\n{samples}=======\n>>>>>>>\n");
        assert_eq!(parse(&text).unwrap()[0].first, samples);
    }

    /// 先放入一个完整块，确保后续孤立、乱序、重复、嵌套和截断标记都会使整份预览失败。
    #[test]
    fn rejects_malformed_sequences_without_partial_results() {
        for bad in [
            "||||||| base\n",
            "=======\n",
            ">>>>>>> branch\n",
            "<<<<<<< HEAD\n",
            "<<<<<<<\n|||||||\n",
            "<<<<<<<\n=======\n",
            "<<<<<<<\n>>>>>>>\n",
            "<<<<<<<\n|||||||\n>>>>>>>\n",
            "<<<<<<<\n=======\n=======\n>>>>>>>\n",
            "<<<<<<<\n=======\n|||||||\n>>>>>>>\n",
            "<<<<<<<\n|||||||\n|||||||\n=======\n>>>>>>>\n",
            "<<<<<<<\n<<<<<<<\n=======\n>>>>>>>\n=======\n>>>>>>>\n",
            "<<<<<<<\n|||||||\n<<<<<<<\n=======\n>>>>>>>\n",
            "<<<<<<<\n=======\n<<<<<<<\n=======\n>>>>>>>\n",
        ] {
            assert!(parse(&format!("{MERGE}{bad}")).is_err(), "{bad:?}");
        }
    }

    /// 同一份文本不允许在两侧格式和三方格式之间切换，两个方向都要拦截。
    #[test]
    fn rejects_mixed_styles() {
        for text in [format!("{MERGE}{THREE_WAY}"), format!("{THREE_WAY}{MERGE}")] {
            assert!(parse(&text).unwrap_err().contains("混用"));
        }
    }

    /// 常见 Markdown 和 TypeScript 行首符号在块外、上下两侧及基底中都应保留原文。
    #[test]
    fn preserves_short_punctuation_as_text() {
        let markdown = "> 正文\n>> 嵌套引用\n| 甲 |\n| --- |\n";
        let code = "| '甲'\n| '乙'\n|\n|| other\n< T\n<< 1\n= value\n== rhs\n";
        let text = format!("{markdown}<<<<<<< HEAD\n{code}||||||| base\n{markdown}=======\n{markdown}>>>>>>> topic\n{code}");
        let blocks = parse(&text).unwrap();
        assert_eq!(blocks.len(), 1);
        let block = &blocks[0];
        assert_eq!(&text[..block.start], markdown);
        assert_eq!(block.first, code);
        assert_eq!(block.base.as_deref(), Some(markdown));
        assert_eq!(block.second, markdown);
        assert_eq!(&text[block.end..], code);
    }

    /// 长短标记都不得按前七个字符截取，内嵌的非标准分隔线也不能作为普通正文放过。
    #[test]
    fn rejects_nonstandard_widths() {
        for width in [3, 4, 5, 6, 8, 12] {
            for symbol in ["<", "|", "=", ">"] {
                let row = symbol.repeat(width);
                let text = format!("<<<<<<< HEAD\n{row}\n=======\n>>>>>>> branch\n");
                assert!(parse(&text).unwrap_err().contains("长度"), "{row}");
            }
        }
    }

    /// 标签粘连、空标签、分隔线尾缀和二进制内容均不能产生看似正常的块。
    #[test]
    fn rejects_ambiguous_marker_lines_and_nul() {
        for row in [
            "<<<<<<<HEAD",
            "<<<<<<<\tHEAD",
            "||||||| ",
            "|||||||base",
            "======= ",
            "======= label",
            ">>>>>>>topic",
            ">>>>>>> a\rb",
            "正文\0",
        ] {
            let text = format!("<<<<<<< HEAD\n{row}\n=======\n>>>>>>> branch\n");
            assert!(parse(&text).is_err(), "{row:?}");
        }
    }

    /// 两项限制都包含边界值，文件大小按 UTF-8 字节而非字符数计算。
    #[test]
    fn enforces_inclusive_limits() {
        let exact = format!("{MERGE}{}", "x".repeat(256 * 1024 - MERGE.len()));
        assert_eq!(parse(&exact).unwrap().len(), 1);
        assert!(parse(&format!("{exact}x")).unwrap_err().contains("256 KiB"));
        assert_eq!(parse(&MERGE.repeat(200)).unwrap().len(), 200);
        assert!(parse(&MERGE.repeat(201)).unwrap_err().contains("200"));
    }
}
