//! 离线上游预览。调用方核对工作树和跟踪关系后传入固定提交，读取过程中不再解析分支或访问远端。

use super::{
    comparison, comparison_files, comparison_patch, history_command, page_command, parse_page, run,
    run_with_input, validate_oid, validate_paths, CommitFile, GitDiff, HistoryPage, METADATA_LIMIT,
    PATCH_OPTIONS,
};
use std::path::Path;

/// 在同一次本地查询中核对两端的完整标识和对象类型，不读取正文，也不把标签自动解析成提交。
/// 仅检查十六进制长度无法排除 SHA-256 仓库中的 40 位缩写，因此还要逐项对照 Git 返回的原始标识。
fn validate_commits(root: &Path, base: &str, target: &str) -> Result<(), String> {
    validate_oid(base)?;
    validate_oid(target)?;
    let mut cmd = history_command(root);
    cmd.args(["cat-file", "--batch-check=%(objectname) %(objecttype)"]);
    let input = format!("{base}\n{target}\n");
    let output = run_with_input(&mut cmd, METADATA_LIMIT, Some(input.into_bytes()))?.checked()?;
    if output != format!("{base} commit\n{target} commit\n").as_bytes() {
        return Err("所选标识未指向本地的完整提交，请核对仓库历史后刷新。".into());
    }
    Ok(())
}

/// 按拓扑顺序读取仅上游可达的提交。双点范围排除本地可达的所有历史，保留上游合并的各条支线。
/// 翻页沿用同一对完整提交标识，期间分支或跟踪引用移动不会改变查询范围。
pub fn page(
    root: &Path,
    head: &str,
    target: &str,
    offset: u32,
    limit: u32,
) -> Result<HistoryPage, String> {
    let mut cmd = page_command(root, offset, limit)?;
    validate_commits(root, head, target)?;
    cmd.arg(format!("{head}..{target}")).arg("--");
    parse_page(run(cmd, METADATA_LIMIT)?, limit)
}

/// 比较指定基点和上游提交的最终文件树，不合并逐次提交的清单，期间已撤销的变更不会出现。
/// 分叉时由调用方选择基点，允许它与目标提交之间隔着任意数量的普通提交或合并提交。
pub fn files(root: &Path, base: &str, target: &str) -> Result<Vec<CommitFile>, String> {
    validate_commits(root, base, target)?;
    comparison_files(root, Some(base), target)
}

/// 检查重命名的任一端是否会匹配其他变更的子路径。移入同名目录时，同一条记录的两端不算额外变更。
fn overlaps_directory(changes: &[CommitFile], selected: &CommitFile) -> bool {
    let Some(original) = &selected.original_path else {
        return false;
    };
    let source = format!("{original}/");
    let destination = format!("{}/", selected.path);
    let nested = |path: &str| path.starts_with(&source) || path.starts_with(&destination);
    changes.iter().any(|file| {
        file.path != selected.path
            && (nested(&file.path) || file.original_path.as_deref().is_some_and(nested))
    })
}

/// 读取净变更中选定文件的补丁。目录也能作为 Git 字面路径匹配整棵子树，故需核对完整文件条目。
/// 重命名必须同时匹配同一条记录的新旧路径，避免在单文件预览中混入其他文件的改动。
pub fn diff(
    root: &Path,
    base: &str,
    target: &str,
    path: &str,
    original_path: Option<&str>,
) -> Result<GitDiff, String> {
    validate_paths(path, original_path)?;
    let changes = files(root, base, target)?;
    let selected = changes
        .iter()
        .find(|file| file.path == path && file.original_path.as_deref() == original_path)
        .ok_or("所选文件与上游变更清单不符，请刷新后重试。")?;
    let restrict_depth = overlaps_directory(&changes, selected);
    let mut options = PATCH_OPTIONS.to_vec();
    match selected.status {
        // 文件与目录互换时，子项的增删方向必然与所选文件相反。禁止局部重新配对，按清单状态筛选。
        'A' => options.extend(["--no-renames", "--diff-filter=A"]),
        'D' => options.extend(["--no-renames", "--diff-filter=D"]),
        // 旧名或新名曾经是目录时，子项也可能是重命名。仅此时需要 Git 2.52 引入的路径深度限制。
        _ if restrict_depth => options.push("--max-depth=0"),
        _ => {}
    }
    let cmd = comparison(root, Some(base), target, &options);
    match comparison_patch(cmd, path, original_path) {
        // 旧版 Git 对不支持的参数可能只输出用法。此时不能放宽路径限制重试，否则会返回其他文件的内容。
        Err(error)
            if restrict_depth
                && (error.contains("usage: git diff-tree")
                    || error.contains("unknown option") && error.contains("max-depth")) =>
        {
            Ok(GitDiff::new(
                "notice",
                "重命名路径与其他目录变更重叠，请使用 Git 2.52 或更高版本单独预览此文件。",
            ))
        }
        result => result,
    }
}

#[cfg(test)]
#[path = "git_incoming_tests.rs"]
mod tests;
