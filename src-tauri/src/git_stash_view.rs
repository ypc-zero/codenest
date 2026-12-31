//! 离线查看搁置中的三个快照。调用方在仓库互斥区内核对工作树和搁置栈，
//! 此处只使用已选定的完整对象标识，不重新解析栈序号，也不读取当前索引或工作树文件。

use super::{
    bounded, git_command, history, validate_oid, GitChange, GitDiff, GitLayer, METADATA_LIMIT,
};
use std::path::Path;

/// 普通合并提交也可能有两个或三个父节点，必须进一步检查暂存和未跟踪提交的来源。
const INVALID_STASH: &str = "所选对象不符合 Git 搁置的提交结构，请刷新搁置列表。";

/// 一层文件清单和补丁共用同一对端点，防止同名文件跨层串用。
struct Comparison {
    /// 返回给工作台的比较层，区分同一路径在搁置前的多次修改。
    layer: GitLayer,
    /// 比较起点。只有存放未跟踪文件的根提交需要与空树比较。
    base: Option<String>,
    /// 比较终点，取自已核对的搁置提交或其父提交。
    target: String,
}

impl Comparison {
    /// 复用历史清单的全树重命名配对。第三父相对空树的新增在工作台仍标记为未跟踪。
    fn changes(&self, root: &Path) -> Result<impl Iterator<Item = GitChange>, String> {
        let files = history::comparison_files(root, self.base.as_deref(), &self.target)?;
        let layer = self.layer;
        Ok(files.into_iter().map(move |file| GitChange {
            path: file.path,
            original_path: file.original_path,
            layer,
            status: if layer == GitLayer::Untracked {
                '?'
            } else {
                file.status
            },
        }))
    }
}

/// 只解析原始提交头中紧随 tree 的连续 parent 行，忽略提交说明、签名和作者的字符编码。
/// 禁用替换引用，避免浅克隆边界或本地历史改写把有父节点的提交伪装成根提交。
fn parents(root: &Path, oid: &str) -> Result<Vec<String>, String> {
    validate_oid(oid)?;
    let mut cmd = git_command(root);
    cmd.args(["--no-replace-objects", "cat-file", "commit", oid]);
    let bytes = bounded(cmd, METADATA_LIMIT, "搁置提交元数据")?;
    let mut lines = bytes.split(|&byte| byte == b'\n');
    let tree = lines
        .next()
        .and_then(|line| line.strip_prefix(b"tree "))
        .ok_or(INVALID_STASH)?;
    validate_oid(std::str::from_utf8(tree).map_err(|_| INVALID_STASH)?)?;
    let mut parents = Vec::new();
    for line in lines {
        if line.starts_with(b"author ") {
            return Ok(parents);
        }
        let id = line.strip_prefix(b"parent ").ok_or(INVALID_STASH)?;
        let id = std::str::from_utf8(id).map_err(|_| INVALID_STASH)?;
        validate_oid(id)?;
        if id.len() != oid.len() || parents.len() == 3 {
            return Err(INVALID_STASH.into());
        }
        parents.push(id.to_owned());
    }
    Err(INVALID_STASH.into())
}

/// 按 Git 的搁置结构核对工作树提交、基准、暂存提交和可选的未跟踪根提交。
/// 不依赖提交说明或当前 HEAD。批量比对原始类型及完整标识，拒绝标签剥离和 SHA-256 的 40 位缩写。
fn comparisons(root: &Path, oid: &str) -> Result<Vec<Comparison>, String> {
    let ids = parents(root, oid)?;
    let [base, index, rest @ ..] = ids.as_slice() else {
        return Err(INVALID_STASH.into());
    };
    let mut commits = vec![oid];
    commits.extend(ids.iter().map(String::as_str));
    history::incoming::validate_commits(root, &commits)?;
    if parents(root, index)?.as_slice() != std::slice::from_ref(base) {
        return Err(INVALID_STASH.into());
    }
    let mut layers = vec![
        Comparison {
            layer: GitLayer::Staged,
            base: Some(base.clone()),
            target: index.clone(),
        },
        Comparison {
            layer: GitLayer::Unstaged,
            base: Some(index.clone()),
            target: oid.to_owned(),
        },
    ];
    if let Some(untracked) = rest.first() {
        if untracked == base || !parents(root, untracked)?.is_empty() {
            return Err(INVALID_STASH.into());
        }
        layers.push(Comparison {
            layer: GitLayer::Untracked,
            base: None,
            target: untracked.clone(),
        });
    }
    Ok(layers)
}

/// 按已暂存、未暂存、未跟踪的顺序返回完整清单。任一层读取失败时拒绝返回部分结果。
pub fn files(root: &Path, oid: &str) -> Result<Vec<GitChange>, String> {
    let mut changes = Vec::new();
    for comparison in comparisons(root, oid)? {
        changes.extend(comparison.changes(root)?);
    }
    Ok(changes)
}

/// 按层重新核对状态及新旧路径，再交由历史预览生成单文件补丁。
/// 未跟踪项也从对象库读取，磁盘上后来出现的同名文件不会参与比较。
pub fn diff(root: &Path, oid: &str, change: &GitChange) -> Result<GitDiff, String> {
    let original = change.original_path.as_deref();
    history::validate_paths(&change.path, original)?;
    let comparison = comparisons(root, oid)?
        .into_iter()
        .find(|item| item.layer == change.layer)
        .ok_or("此搁置没有所选比较层，请刷新后重试。")?;
    if !comparison.changes(root)?.any(|entry| entry == *change) {
        return Err("所选文件与搁置清单不符，请刷新后重试。".into());
    }
    history::comparison_patch(
        root,
        comparison.base.as_deref(),
        &comparison.target,
        &change.path,
        original,
    )
}

#[cfg(test)]
#[path = "git_stash_view_tests.rs"]
mod tests;
