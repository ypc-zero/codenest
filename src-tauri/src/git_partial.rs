//! 单文件精细暂存与丢弃原文重建。借鉴 VS Code staging.ts 的选区求交和 Lazygit patch.go 的检查/执行分离。
//! 使用系统 Git 的临时索引和对象库，按固定行坐标重建 blob，不允许补丁在相似上下文间漂移。
//! 预览直接供 GitDiffPreview 渲染。确认时只接收行号，不信任客户端返回的补丁、模式或对象号。

use super::{
    bounded, merge_backup, run_with_input, validate_oid, validate_path,
    write::{self, IndexEdit, WriteGuard},
    GitDiff, GitLayer, Worktree, ERROR_LIMIT, PATCH_OPTIONS, PREVIEW_LIMIT, STATUS_LIMIT,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[path = "git_partial_discard.rs"]
mod discard;
#[path = "git_partial_lines.rs"]
mod lines;

pub(super) use discard::discard_content;

/// 对应同一份统一差异的完整预览。调用方应在文件、层或仓库快照切换后清空选区。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 绑定快照、路径、方向和原始内容的版本，确认时与 expected 一并交回。
    pub token: String,
    /// 完整且未截断的补丁，直接传给现有 GitDiffPreview。
    pub diff: GitDiff,
    /// 各块的正文范围，整块操作直接将对应的 start、end 用作一个 Range。
    pub hunks: Vec<Hunk>,
}

/// 统一补丁的块位置。所有坐标均按 diff.content.split('\n') 的零基行号计算。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    /// @@ 块头所在行，供界面放置整块按钮。
    pub header: usize,
    /// 正文第一行，包含上下文行。
    pub start: usize,
    /// 正文结束位置，不包含此行。
    pub end: usize,
    /// 旧文件中块开始前的行数，已处理零长度块的特殊起点。
    #[serde(skip)]
    old_offset: usize,
    /// 新文件中块开始前的行数，取消暂存时以此定位索引。
    #[serde(skip)]
    new_offset: usize,
}

/// 单个块内的零基半开行范围。可以包含上下文，但每段至少选中一条增删行。
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Range {
    /// 所选第一行，使用补丁绝对行号，不是文件行号。
    pub start: usize,
    /// 所选最后一行之后的位置，允许恰好等于块的 end。
    pub end: usize,
}

/// 服务端独占的索引证据，和界面补丁来自同一次读取。
struct Source {
    /// 用户可见的只读数据。
    preview: Preview,
    /// 真实索引中普通文件的模式，保留可执行位。
    mode: String,
    /// stage 0 中的完整 blob 标识。
    oid: String,
    /// 首次新增文件在完全取消暂存时应移出索引。
    added: bool,
    /// 仅工作区层具有原文摘要。丢弃前重新读取时，必须与参与预览令牌计算的字节一致。
    disk_digest: Option<[u8; 32]>,
}

impl Source {
    /// 只读预览所绑定的真实索引对象。不展开替换引用，也不执行检出转换。
    fn index_blob(&self, tree: &Worktree) -> Result<Vec<u8>, String> {
        let cmd = tree.command(&["--no-replace-objects", "cat-file", "blob", &self.oid]);
        bounded(cmd, STATUS_LIMIT, "索引文件（32 MiB）")
    }
}

/// 读取指定路径在该层的统一补丁。工作区层用于暂存和丢弃，暂存层用于取消暂存。
pub fn preview(
    project: &Path,
    expected: &str,
    path: &str,
    layer: GitLayer,
) -> Result<Preview, String> {
    let tree = Worktree::discover(project)?;
    Ok(source(&tree, expected, path, layer)?.preview)
}

/// 原始工作区字节也参与版本判断，避免 Git 换行归一化掩盖编辑器的另一次保存。
/// 取消暂存只依赖 HEAD 和索引，即使磁盘文件中另有编辑也不读取它的正文。
fn disk_digest(tree: &Worktree, path: &str) -> Result<[u8; 32], String> {
    let attrs = bounded(
        tree.command(&[
            "check-attr",
            "-z",
            "filter",
            "working-tree-encoding",
            "--",
            path,
        ]),
        ERROR_LIMIT,
        "文件属性",
    )?;
    let mut values = attrs.split(|b| *b == 0).skip(2).step_by(3);
    for _ in 0..2 {
        if !matches!(values.next(), Some(b"unspecified" | b"unset")) {
            return Err("含外部过滤器或编码转换的文件请使用整文件暂存。".into());
        }
    }
    let bytes = merge_backup::original(&tree.root, path, STATUS_LIMIT)
        .map_err(|_| "无法安全读取工作区文件，请检查链接、权限或文件是否超过 32 MiB。")?
        .ok_or("工作区文件已删除，请刷新。")?;
    lines::text(&bytes)?;
    Ok(Sha256::digest(bytes).into())
}

/// 核实仓库内真实状态，拒绝路径变更、特殊模式和未完成的合并。读取全长对象号，
/// 即便两次 diff 的上下文完全相同，也不会让变化发生在块外的文件复用旧版本。
fn source(tree: &Worktree, expected: &str, path: &str, layer: GitLayer) -> Result<Source, String> {
    validate_path(path)?;
    let snapshot = write::checked_snapshot(&tree.root, expected)?;
    if snapshot.changes.iter().any(|item| item.status == 'U') {
        return Err("仓库仍有未解决的冲突，请先完成冲突处理。".into());
    }
    if snapshot.merge_state.is_some() {
        return Err("Git 操作进行中或现场无法确认，暂不能精细暂存。".into());
    }
    let change = snapshot
        .changes
        .iter()
        .find(|item| item.path == path && item.layer == layer)
        .ok_or("该文件的路径或改动层已变化，请刷新。")?;
    match change.status {
        'M' => {}
        'A' if layer == GitLayer::Staged => {}
        'R' | 'C' => return Err("重命名或复制涉及两个路径，请按整文件操作。".into()),
        'D' => return Err("已删除的文件请按整文件操作。".into()),
        '?' => return Err("未跟踪文件请先按整文件暂存。".into()),
        _ => return Err("该文件类型或改动状态不支持精细暂存。".into()),
    }

    let entry = bounded(
        tree.command(&["ls-files", "--stage", "-z", "--", path]),
        ERROR_LIMIT,
        "索引条目",
    )?;
    let (meta, name) = std::str::from_utf8(&entry)
        .ok()
        .and_then(|s| s.strip_suffix('\0')?.split_once('\t'))
        .ok_or("无法定位文件的暂存条目，请刷新。")?;
    let (mode, oid) = meta
        .strip_suffix(" 0")
        .and_then(|s| s.split_once(' '))
        .ok_or("文件的索引阶段异常，请刷新。")?;
    if name != path || !matches!(mode, "100644" | "100755") {
        return Err("精细暂存只支持单个普通文件，不支持链接或子模块。".into());
    }
    validate_oid(oid)?;

    let mut digest = Sha256::new();
    // 长度前缀区分可变长度字段，显式区分方向。令牌仅用于检测过期，不代替仓库授权。
    for field in [expected, path, meta] {
        digest.update((field.len() as u64).to_le_bytes());
        digest.update(field.as_bytes());
    }
    let mut cmd = tree.command(&["--no-replace-objects", "diff"]);
    cmd.args(PATCH_OPTIONS)
        .args(["--full-index", "--no-renames"]);
    let disk_digest = if layer == GitLayer::Staged {
        digest.update(b"staged");
        cmd.arg("--cached");
        None
    } else {
        digest.update(b"unstaged");
        let raw = disk_digest(tree, path)?;
        digest.update(raw);
        Some(raw)
    };
    cmd.args(["--", path]);
    let bytes = bounded(cmd, PREVIEW_LIMIT, "精细暂存差异（256 KiB）")?;
    let content = lines::text(&bytes)?;
    let hunks = lines::parse(content)?;
    digest.update(&bytes);
    if super::read_status(tree)?.write_token != expected {
        return Err("预览期间暂存区已变化，请刷新。".into());
    }
    Ok(Source {
        preview: Preview {
            token: format!("{:x}", digest.finalize()),
            diff: GitDiff::new("patch", content),
            hunks,
        },
        mode: mode.into(),
        oid: oid.into(),
        added: change.status == 'A',
        disk_digest,
    })
}

/// 仅在草稿索引登记已核实的 blob。正文已经是 Git 对象字节，禁止再次执行 clean 或换行转换。
fn update(
    edit: &IndexEdit<'_>,
    root: &Path,
    path: &str,
    source: &Source,
    bytes: Vec<u8>,
) -> Result<(), String> {
    // 与搁置冲突的临时索引保持一致，草稿阶段不通知仓库钩子，避免副作用落到工作区。
    let mut cmd = edit.command(
        root,
        &[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "hook.post-index-change.enabled=false",
            "update-index",
        ],
    );
    let entry = if source.added && bytes.is_empty() {
        cmd.args(["--force-remove", "--", path]);
        Vec::new()
    } else {
        let mut hash = edit.command(root, &["hash-object", "-w", "--stdin", "--no-filters"]);
        let out = run_with_input(&mut hash, ERROR_LIMIT, Some(bytes))?.checked()?;
        let oid = std::str::from_utf8(&out)
            .map_err(|_| "无法识别新文件对象。")?
            .trim_end();
        validate_oid(oid)?;
        cmd.arg("--cacheinfo")
            .arg(format!("{},{oid},{path}", source.mode));
        format!("{} {oid} 0\t{path}\0", source.mode).into_bytes()
    };
    write::execute(cmd, None)?;
    let cmd = edit.command(root, &["ls-files", "--stage", "-z", "--", path]);
    if bounded(cmd, ERROR_LIMIT, "草稿索引条目")? != entry {
        return Err("草稿中的目标文件与选区结果不一致，已保留原暂存区。".into());
    }
    Ok(())
}

/// 确认并执行一次选区写入。调用方传回预览时的 expected、path、layer 和 token，
/// ranges 可同时包含多个整块与局部行。成功后刷新仓库快照，任何错误都放弃草稿。
pub fn apply(
    project: &Path,
    expected: &str,
    path: &str,
    layer: GitLayer,
    token: &str,
    ranges: &[Range],
) -> Result<(), String> {
    let (tree, dir) = Worktree::discover_with_dir(project)?;
    let root = &tree.root;
    let guard = WriteGuard::worktree(&dir)?;
    let mut edit = IndexEdit::lock(dir.clone(), &guard)?;
    let current = source(&tree, expected, path, layer)?;
    if current.preview.token != token {
        return Err("文件或补丁已变化，请重新预览并选择。".into());
    }
    let base = current.index_blob(&tree)?;
    // 两种索引写入都以当前索引为基底。只有取消暂存使用 HEAD → 索引补丁的新侧。
    let direction = if layer == GitLayer::Staged {
        lines::Direction::Reverse
    } else {
        lines::Direction::Forward
    };
    let bytes = lines::compose(&current.preview, direction, ranges, lines::text(&base)?)?;
    let outside = write::other_staged(&edit, root, &[path])?;
    update(&edit, root, path, &current, bytes)?;
    if write::other_staged(&edit, root, &[path])? != outside {
        return Err("操作会连带修改其他暂存项，已保留原暂存区。".into());
    }
    // index.lock 不能阻止编辑器保存或 HEAD 变化。安装前基于真实索引复查全部输入。
    if source(&tree, expected, path, layer)?.preview.token != token
        || write::active_operation(&dir)?.is_some()
    {
        return Err("写入期间文件或 Git 操作状态已变化，已保留原暂存区。".into());
    }
    edit.install(None)
}
