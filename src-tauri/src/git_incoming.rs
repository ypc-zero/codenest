//! 离线提交比较。调用方核对工作树和跟踪关系后传入固定提交，读取过程中不再解析分支或访问远端。

use super::{
    comparison_files, comparison_patch, history_command, page_command, parse_page, run,
    run_with_input, validate_oid, validate_paths, CommitFile, GitDiff, HistoryPage, METADATA_LIMIT,
};
use std::path::Path;

/// 在同一次本地查询中核对普通比较的两端或首次发布的单个目标，不读取正文，也不把标签自动解析成提交。
/// 仅检查十六进制长度无法排除 SHA-256 仓库中的 40 位缩写，因此还要逐项对照 Git 返回的原始标识。
pub(in crate::git) fn validate_commits(root: &Path, commits: &[&str]) -> Result<(), String> {
    let mut input = String::new();
    let mut expected = String::new();
    for oid in commits {
        validate_oid(oid)?;
        input.push_str(oid);
        input.push('\n');
        expected.push_str(oid);
        expected.push_str(" commit\n");
    }
    let mut cmd = history_command(root);
    cmd.args(["cat-file", "--batch-check=%(objectname) %(objecttype)"]);
    let output = run_with_input(&mut cmd, METADATA_LIMIT, Some(input.into_bytes()))?.checked()?;
    if output != expected.as_bytes() {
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
    validate_commits(root, &[head, target])?;
    cmd.arg(format!("{head}..{target}")).arg("--");
    parse_page(run(cmd, METADATA_LIMIT)?, limit)
}

/// 比较指定基点和上游提交的最终文件树，不合并逐次提交的清单，期间已撤销的变更不会出现。
/// 分叉时由调用方选择基点，允许它与目标提交之间隔着任意数量的普通提交或合并提交。
pub fn files(root: &Path, base: &str, target: &str) -> Result<Vec<CommitFile>, String> {
    validate_commits(root, &[base, target])?;
    comparison_files(root, Some(base), target)
}

/// 读取净变更中选定文件的补丁。核对两端提交后，与逐提交预览共用路径配对检查及目录隔离。
pub fn diff(
    root: &Path,
    base: &str,
    target: &str,
    path: &str,
    original_path: Option<&str>,
) -> Result<GitDiff, String> {
    validate_paths(path, original_path)?;
    validate_commits(root, &[base, target])?;
    comparison_patch(root, Some(base), target, path, original_path)
}

#[cfg(test)]
#[path = "git_incoming_tests.rs"]
mod tests;
