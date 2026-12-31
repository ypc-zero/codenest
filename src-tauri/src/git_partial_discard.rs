//! 单文件丢弃只在内存中重建原文和结果，写入、备份及再次确认由调用方负责。
//! 选区语义对照 GitHub Desktop e0e323ca49cd 的 patch-formatter.ts，实际合成复用本项目
//! 的精细暂存逻辑。这里不能用 git apply 搜索上下文，也不能把规范化补丁直接写回磁盘。

use super::{
    bounded,
    lines::{self, Direction},
    merge_backup, source, validate_path, Digest, GitLayer, Range, Sha256, Worktree, ERROR_LIMIT,
    PREVIEW_LIMIT,
};

/// Git 可以把混合换行压成同一种换行。无法证明所有未选行都能逐字节还原时，拒绝整次操作。
const EOL_ERROR: &str = "原文与预览不一致或换行格式无法无损还原，请刷新或在编辑器中处理。";

/// 工作区与索引的属性可能不同。先检查两侧，再读取差异，禁止使用外部驱动、编码转换或
/// $Id$ 展开后的文本推测工作区字节。复用 Worktree 的驱动屏蔽项，并拒绝过期的命令环境。
fn check_attributes(tree: &Worktree, path: &str) -> Result<(), String> {
    if Worktree::filter_options(&tree.root)? != tree.filter_options {
        return Err("Git 过滤器配置已变化，请刷新后重新预览。".into());
    }
    for cached in [false, true] {
        let mut cmd = tree.command(&["--no-replace-objects", "check-attr", "-z"]);
        if cached {
            cmd.arg("--cached");
        }
        let names = ["filter", "working-tree-encoding", "ident"];
        cmd.args(names).args(["--", path]);
        let attrs = bounded(cmd, ERROR_LIMIT, "丢弃文件属性")?;
        let mut fields = attrs.split(|&b| b == 0);
        for name in names {
            if fields.next() != Some(path.as_bytes())
                || fields.next() != Some(name.as_bytes())
                || !matches!(fields.next(), Some(b"unspecified" | b"unset"))
            {
                return Err("含过滤器、编码转换或 ident 标识替换的文件无法安全丢弃。".into());
            }
        }
        if fields.next() != Some(&[][..]) || fields.next().is_some() {
            return Err("无法核对丢弃文件的属性，请刷新。".into());
        }
    }
    Ok(())
}

/// 仅接受两种可验证的映射：原样保留，或每个 LF 都恰好对应一个 CRLF。
/// 同时检查块间原文和最后一行；不得用 trim、lines 或补换行的方式消除差异。
fn expands_crlf(git: &str, disk: &str) -> Result<bool, String> {
    if git == disk {
        Ok(false)
    } else if !git.contains('\r') && git.replace('\n', "\r\n") == disk {
        Ok(true)
    } else {
        Err(EOL_ERROR.into())
    }
}

/// 仅接受未暂存预览的零基半开选区，按原始补丁坐标反向合成。返回值依次是磁盘原件和
/// 丢弃后的完整工作区字节，均不超过预览上限。整个过程只读，不生成对象、补丁文件或索引。
pub(in crate::git) fn discard_content(
    tree: &Worktree,
    expected: &str,
    path: &str,
    token: &str,
    ranges: &[Range],
) -> Result<(Vec<u8>, Vec<u8>), String> {
    validate_path(path)?;
    check_attributes(tree, path)?;
    // source 在未暂存层仅接受普通 M、单个 stage 0 条目及单文件差异，同时复核仓库快照。
    let current = source(tree, expected, path, GitLayer::Unstaged)?;
    if current.preview.token != token {
        return Err("工作区文件或预览已变化，请重新选择丢弃范围。".into());
    }
    let original = merge_backup::original(&tree.root, path, PREVIEW_LIMIT)
        .map_err(|_| "无法安全读取丢弃原件，请检查链接、权限或文件是否超过 256 KiB。")?
        .ok_or("工作区文件已删除，请刷新。")?;
    if current.disk_digest != Some(Sha256::digest(&original).into()) {
        return Err("工作区原文已变化，请重新预览。".into());
    }

    // 先从索引正向还原 Git 看到的完整工作区。逐块核对所有减号行和旧侧偏移，即使用户
    // 只选一条加号行，仍能确认块外文本与磁盘原文一致，且不会从 HEAD 取回已暂存的旧版本。
    let view = &current.preview;
    let all: Vec<_> = view
        .hunks
        .iter()
        .map(|h| Range {
            start: h.start,
            end: h.end,
        })
        .collect();
    let blob = current.index_blob(tree)?;
    let index = lines::text(&blob)?;
    let work = lines::compose(view, Direction::Forward, &all, index)?;
    let work = lines::text(&work)?;
    let mut crlf = expands_crlf(work, lines::text(&original)?)?;

    // 与取消暂存使用同一套新侧偏移和末行保护。保留未选的加号行，只插回选中的减号行。
    let mut result = lines::compose(view, Direction::Reverse, ranges, work)?;
    if !work.contains('\n') && result.contains(&b'\n') {
        // 空文件或只有一条无换行的末行时，没有现成行尾可供核对。两侧外部驱动已禁用，
        // 仅让 Git 对固定索引对象执行内建检出转换，再确认差异确实只有 LF → CRLF。
        let cmd = tree.command(&[
            "--no-replace-objects",
            "cat-file",
            "--filters",
            &format!("--path={path}"),
            &current.oid,
        ]);
        let checkout = bounded(cmd, PREVIEW_LIMIT * 2, "索引换行核对")?;
        crlf = expands_crlf(index, lines::text(&checkout)?)?;
    }
    if crlf {
        let text = lines::text(&result)?;
        if text.contains('\r') {
            return Err(EOL_ERROR.into());
        }
        result = text.replace('\n', "\r\n").into_bytes();
    }
    if result.len() > PREVIEW_LIMIT {
        return Err("丢弃后的文件超过 256 KiB，请减少所选范围或在编辑器中处理。".into());
    }
    Ok((original, result))
}
