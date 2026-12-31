//! 仅处理本进程刚确认的搁置应用冲突。Git 没有专属的搁置冲突标记，不能从 U 行推断来源。
//! 会话只在内存里延续，预检不写对象，确认只把一个路径的外部编辑结果放入临时索引。

use super::{
    bounded,
    clone_stage::Parent,
    config::Location,
    merge_backup, merge_state, parse_status_with, run_with_input, status_bytes, tracking,
    validate_oid,
    write::{self, IndexEdit, WriteGuard},
    GitRepository, Worktree, ERROR_LIMIT, STATUS_LIMIT,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

/// 缺少进程内凭据、外部改动索引或出现其他 Git 操作时，一律退回只读。
const READ_ONLY: &str = "无法确认这是本次搁置应用留下的冲突，请保留现场，在终端核对。";
/// 预检后的再次编辑、过时的页面或重复使用确认都要求重新预检。
const STALE: &str = "冲突文件或暂存区已变化，请刷新后重新确认。";
/// 只接收可以逐字节复核的普通文件，拒绝符号链接、子模块和外部内容转换。
const UNSUPPORTED: &str = "此冲突的文件类型、大小或转换规则无法安全核对，请在终端处理。";

/// 页面仅展示是否删除、是否为二进制文件，内容和索引证据只保存在当前进程。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 仅对本工作树最近一次预检有效的随机凭据。
    pub token: String,
    /// 磁盘路径明确缺失，本次操作将移除对应的索引条目。
    pub deleted: bool,
    /// 外部编辑结果须按整个二进制文件核对。
    pub binary: bool,
}

/// 不能只用状态令牌判断索引是否被外部程序重写。冲突行还包含随删除而变化的工作区模式。
#[derive(PartialEq, Eq)]
struct IndexStamp {
    /// 同字节替换也视为新的索引。
    id: (u64, u64),
    /// 识别原地重写和恢复。
    modified: SystemTime,
    /// 包含所有阶段、已暂存内容及扩展的原始索引摘要。
    digest: [u8; 32],
}

/// 不持有整个索引；沿用合并原件的读取预算和普通文件身份检查。
fn index_stamp(path: &Path) -> Result<IndexStamp, String> {
    let (file, id) = merge_backup::open_checked(path, false, false).map_err(|_| READ_ONLY)?;
    let meta = file.metadata().map_err(|_| READ_ONLY)?;
    let modified = meta.modified().map_err(|_| READ_ONLY)?;
    if meta.len() > 128 * 1024 * 1024 {
        return Err(READ_ONLY.into());
    }
    let mut hash = Sha256::new();
    if io::copy(&mut file.take(meta.len() + 1), &mut hash).map_err(|_| READ_ONLY)? != meta.len() {
        return Err(READ_ONLY.into());
    }
    Ok(IndexStamp {
        id,
        modified,
        digest: hash.finalize().into(),
    })
}

/// 进程内按 Git 识别的实际根目录分开记录，关联工作树不能共用许可。
struct Session {
    /// Git 为该工作树解析出的独立管理目录。
    dir: PathBuf,
    /// 分支名或游离提交短名。
    branch: String,
    /// 区分分支与游离状态。
    head_state: &'static str,
    /// 原始完整提交号。
    head: String,
    /// 只有这次实际产生且尚未解决的冲突才可预检。
    paths: BTreeSet<String>,
    /// 创建会话或上次成功安装时已核对的索引。
    index: IndexStamp,
    /// 同一工作树仅保留最新一次确认，不存储文件原文。
    pending: Mutex<Option<(String, Evidence)>>,
}

/// 读取磁盘和启动 Git 时不占用全局锁。正常仓库没有记录，刷新时无需额外 Git 命令。
static SESSIONS: Mutex<BTreeMap<String, Arc<Session>>> = Mutex::new(BTreeMap::new());

/// 状态页、登记和确认均按 Git 返回的原始路径匹配，不做大小写折叠或通配符解释。
fn conflicts(repo: &GitRepository) -> BTreeSet<String> {
    repo.changes
        .iter()
        .filter(|c| c.status == 'U')
        .map(|c| c.path.clone())
        .collect()
}

/// 只由真实 stash apply 失败且确认产生未合并项的调用方在写保护内调用，绝不暴露为 IPC。
pub(super) fn remember(repo: &GitRepository) {
    if let Ok(mut sessions) = SESSIONS.lock() {
        sessions.remove(&repo.root);
    }
    if let Ok(session) = Session::capture(repo) {
        if let Ok(mut sessions) = SESSIONS.lock() {
            sessions.insert(repo.root.clone(), Arc::new(session));
        }
    }
}

impl Session {
    /// 再读一次 Git 快照，核实调用方提供的状态、工作树归属和实际索引来自同一个现场。
    fn capture(repo: &GitRepository) -> Result<Self, String> {
        let root = Path::new(&repo.root);
        let location = Location::discover(root)?;
        location.verify_checkout(root, &location.git_dir)?;
        let dir = location.git_dir;
        let paths = conflicts(repo);
        // 分离索引还依赖外部 sharedindex 文件，单份 index 的摘要不能证明全部阶段。
        if paths.is_empty()
            || !merge_state::no_operation(&dir)
            || tracking::line(root, &["rev-parse", "--shared-index-path"])?
                .is_some_and(|p| !p.is_empty())
        {
            return Err(READ_ONLY.into());
        }
        let session = Self {
            index: index_stamp(&dir.join("index"))?,
            dir,
            branch: repo.branch.clone(),
            head_state: repo.head_state,
            head: repo.head_oid.clone().ok_or(READ_ONLY)?,
            paths,
            pending: Mutex::new(None),
        };
        let actual = super::read_status(&Worktree::discover(root)?)?;
        if actual.write_token != repo.write_token || !session.matches(&actual) {
            return Err(READ_ONLY.into());
        }
        Ok(session)
    }

    /// 不比较工作区正文或冲突行的工作区模式，允许用户在外部编辑器中保存、删除文件。
    fn matches(&self, repo: &GitRepository) -> bool {
        matches!(
            repo.merge_state,
            None | Some(merge_state::MergeState::Unknown)
        ) && self.branch == repo.branch
            && self.head_state == repo.head_state
            && repo.head_oid.as_ref() == Some(&self.head)
            && self.paths == conflicts(repo)
            && merge_state::no_operation(&self.dir)
            && index_stamp(&self.dir.join("index")).is_ok_and(|index| index == self.index)
    }

    /// 仅在明确没有外部索引锁时开放预检。确认阶段自行持有 index.lock，另行核对其身份。
    fn unlocked(&self) -> bool {
        matches!(std::fs::symlink_metadata(self.dir.join("index.lock")),
            Err(e) if e.kind() == io::ErrorKind::NotFound)
    }
}

/// 仅作为页面入口提示，不签发凭据，也不调用 repository，避免在仓库状态读取中递归。
pub fn available(repo: &GitRepository) -> bool {
    let session = SESSIONS
        .lock()
        .ok()
        .and_then(|map| map.get(&repo.root).cloned());
    session.is_some_and(|s| s.unlocked() && s.matches(repo))
}

/// 确认同时绑定原始字节和 Git 的转换结果，CRLF 等转换不能掩盖外部再次编辑。
#[derive(PartialEq, Eq)]
struct Evidence {
    /// 用户看到的页面版本。
    expected: String,
    /// 唯一允许变化的路径。
    path: String,
    /// 完整 porcelain v2 的 u 行，包含各阶段模式、对象号和工作树模式。
    row: String,
    /// 原始文件摘要。缺失与空文件分别表示。
    disk: Option<[u8; 32]>,
    /// 最终应出现的唯一阶段零条目，删除时应为空。
    staged: Vec<u8>,
    /// 二进制确认须与用户看到的分类一致。
    binary: bool,
}

/// 读取实际属性。明确要求外部转换的路径不能直接把未经转换的内容存入索引。
fn attributes(tree: &Worktree, path: &str) -> Result<(bool, usize), String> {
    let cmd = tree.command(&[
        "check-attr",
        "-z",
        "filter",
        "working-tree-encoding",
        "diff",
        "merge",
        "conflict-marker-size",
        "--",
        path,
    ]);
    let out = bounded(cmd, ERROR_LIMIT, "冲突文件属性")?;
    let values = std::str::from_utf8(&out)
        .map_err(|_| UNSUPPORTED)?
        .split_terminator('\0')
        .skip(2)
        .step_by(3)
        .collect::<Vec<_>>();
    let [filter, encoding, diff, merge, width] = values.as_slice() else {
        return Err(UNSUPPORTED.into());
    };
    if !matches!(*filter, "unset" | "unspecified") || !matches!(*encoding, "unset" | "unspecified")
    {
        return Err(UNSUPPORTED.into());
    }
    let binary = match *diff {
        "unset" => true,
        "set" | "unspecified" => false,
        driver => {
            tracking::line(
                &tree.root,
                &[
                    "config",
                    "--type=bool",
                    "--get",
                    &format!("diff.{driver}.binary"),
                ],
            )?
            .as_deref()
                == Some("true")
        }
    } || matches!(*merge, "unset" | "binary");
    let width = match *width {
        "unspecified" | "unset" => 7,
        value => value
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or(UNSUPPORTED)?,
    };
    Ok((binary, width.min(7)))
}

/// 即使只剩 diff3 的基线标记或分隔线也拒绝暂存。按字节检查，非 UTF-8 编码不能绕过。
fn has_markers(bytes: &[u8], width: usize) -> bool {
    bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .split(|b| *b == b'\n')
        .any(|line| {
            let line = line.trim_ascii_start();
            line.first().is_some_and(|c| {
                b"<|=>".contains(c)
                    && line
                        .get(..width)
                        .is_some_and(|part| part.iter().all(|b| b == c))
            })
        })
}

/// 读取真实阶段和磁盘内容。只读 hash-object 按路径计算 Git 实际会暂存的对象，不写对象库。
fn inspect(
    tree: &Worktree,
    session: &Session,
    expected: &str,
    path: &str,
) -> Result<Evidence, String> {
    let bytes = status_bytes(tree)?;
    let mut selected = None;
    let repo = parse_status_with(&tree.root, &bytes, |name, row| {
        if name == path {
            selected = Some(row);
        }
    })?;
    if repo.write_token != expected || !session.matches(&repo) {
        return Err(STALE.into());
    }
    let row = selected.ok_or(READ_ONLY)?;
    let fields = row.splitn(11, ' ').collect::<Vec<_>>();
    if fields.len() != 11
        || fields[3..=6]
            .iter()
            .any(|mode| !matches!(*mode, "000000" | "100644" | "100755"))
    {
        return Err(UNSUPPORTED.into());
    }
    let mut evidence = Evidence {
        expected: expected.into(),
        path: path.into(),
        row: row.into(),
        disk: None,
        staged: Vec::new(),
        binary: false,
    };
    let data = read_file(tree, path)?;
    if data.is_none() != (fields[6] == "000000") {
        return Err(STALE.into());
    }
    if let Some(data) = data {
        let (binary, width) = attributes(tree, path)?;
        if has_markers(&data, width) {
            return Err("文件里仍有冲突标记，请在编辑器中处理并保存后再试。".into());
        }
        evidence.binary = binary || data.contains(&0) || std::str::from_utf8(&data).is_err();
        evidence.disk = Some(Sha256::digest(&data).into());
        let mut cmd = tree.command(&["hash-object", "--stdin", "--path", path]);
        let out = run_with_input(&mut cmd, ERROR_LIMIT, Some(data))?.checked()?;
        let oid = std::str::from_utf8(&out).map_err(|_| STALE)?.trim_end();
        validate_oid(oid)?;
        evidence.staged = format!("{} {oid} 0\t{path}\0", fields[6]).into_bytes();
    }
    Ok(evidence)
}

/// 复用合并备份的逐级路径与文件身份保护。只有路径明确缺失才按删除预检。
fn read_file(tree: &Worktree, path: &str) -> Result<Option<Vec<u8>>, String> {
    merge_backup::original(&tree.root, path, STATUS_LIMIT).map_err(|_| UNSUPPORTED.into())
}

/// 从项目子目录定位工作树，核实反向指针和进程内记录，拒绝工作树之间复用路径或凭据。
fn locate(project: &Path, path: &str) -> Result<(Worktree, Arc<Session>), String> {
    merge_backup::validate_paths(vec![path]).map_err(|_| UNSUPPORTED)?;
    let location = Location::discover(project)?;
    let root = &location.root;
    let session = SESSIONS
        .lock()
        .map_err(|_| READ_ONLY)?
        .get(root.to_str().ok_or(READ_ONLY)?)
        .cloned()
        .ok_or(READ_ONLY)?;
    if !session.paths.contains(path) {
        return Err(READ_ONLY.into());
    }
    location.verify_checkout(root, &session.dir)?;
    let filter_options = Worktree::filter_options(root)?;
    Ok((
        Worktree {
            root: location.root,
            filter_options,
        },
        session,
    ))
}

/// 预检只签发一次性凭据，不创建索引副本或持久化用户的编辑内容。
pub fn preview(project: &Path, expected: &str, path: &str) -> Result<Preview, String> {
    let (tree, session) = locate(project, path)?;
    let _guard = WriteGuard::worktree(&session.dir)?;
    if !session.unlocked() {
        return Err("Git 暂存区正被其他操作锁定，请稍后再预检。".into());
    }
    let evidence = inspect(&tree, &session, expected, path)?;
    let token = uuid::Uuid::new_v4().to_string();
    let preview = Preview {
        token: token.clone(),
        deleted: evidence.disk.is_none(),
        binary: evidence.binary,
    };
    *session.pending.lock().map_err(|_| STALE)? = Some((token, evidence));
    Ok(preview)
}

/// Git diff --cached 对其他 U 项只显示未合并，需要另比对它们的所有阶段。
fn remaining(edit: &IndexEdit, root: &Path, path: &str) -> Result<Vec<u8>, String> {
    let cmd = edit.command(root, &["ls-files", "-u", "-z"]);
    let mut entries = Vec::new();
    for record in bounded(cmd, STATUS_LIMIT, "未合并条目")?.split_inclusive(|b| *b == 0) {
        let name = record
            .splitn(2, |b| *b == b'\t')
            .nth(1)
            .and_then(|part| part.strip_suffix(&[0]))
            .ok_or(STALE)?;
        if name != path.as_bytes() {
            entries.extend_from_slice(record);
        }
    }
    Ok(entries)
}

/// 临时索引只接受所选路径；禁用索引钩子，避免预期之外的工作树写入。
fn stage(tree: &Worktree, edit: &IndexEdit, evidence: &Evidence) -> Result<(), String> {
    let root = &tree.root;
    let path = evidence.path.as_str();
    let others = write::other_staged(edit, root, &[path])?;
    let stages = remaining(edit, root, path)?;
    let mut cmd = edit.command(root, &[]);
    for option in &tree.filter_options {
        cmd.arg("-c").arg(option);
    }
    cmd.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "hook.post-index-change.enabled=false",
        "-c",
        "core.splitIndex=false",
    ]);
    if evidence.disk.is_some() {
        write::check_add_path(edit, root, path)?;
        cmd.args(["add", "--all", "--", path]);
    } else {
        cmd.args(["update-index", "--force-remove", "--", path]);
    }
    write::execute(cmd, None)?;
    let selected = edit.command(root, &["ls-files", "--stage", "-z", "--", path]);
    if bounded(selected, STATUS_LIMIT, "暂存结果")? != evidence.staged
        || write::other_staged(edit, root, &[path])? != others
        || remaining(edit, root, path)? != stages
    {
        return Err(STALE.into());
    }
    Ok(())
}

/// 消费确认并只安装一个路径的暂存结果。不会提交、写回工作区或修改 refs/stash。
pub fn apply(project: &Path, expected: &str, path: &str, token: &str) -> Result<(), String> {
    let (tree, session) = locate(project, path)?;
    let evidence = {
        let mut pending = session.pending.lock().map_err(|_| STALE)?;
        if !pending.as_ref().is_some_and(|(key, _)| key == token) {
            return Err(STALE.into());
        }
        pending.take().ok_or(STALE)?.1
    };
    if evidence.expected != expected || evidence.path != path {
        return Err(STALE.into());
    }
    let dir = &session.dir;
    let _root = Parent::open(&tree.root)?;
    let _admin = Parent::open(dir)?;
    let guard = WriteGuard::worktree(dir)?;
    if !merge_state::no_operation(dir) || index_stamp(&dir.join("index"))? != session.index {
        return Err(READ_ONLY.into());
    }
    let mut edit = IndexEdit::lock(dir.clone(), &guard)?;
    let lock = dir.join("index.lock");
    let lock_id = merge_backup::open_checked(&lock, false, false)?.1;
    if index_stamp(edit.draft())?.digest != session.index.digest
        || inspect(&tree, &session, expected, path)? != evidence
    {
        return Err(STALE.into());
    }
    stage(&tree, &edit, &evidence)?;
    let index = index_stamp(edit.draft())?;
    // 再从原项目入口解析一次，防止编辑、切换分支、替换工作树或另一个 Git 操作插入。
    let (current, owner) = locate(project, path)?;
    if !Arc::ptr_eq(&session, &owner)
        || inspect(&current, &session, expected, path)? != evidence
        || merge_backup::open_checked(&lock, false, false)?.1 != lock_id
        || index_stamp(edit.draft())? != index
        || index_stamp(&dir.join("index"))? != session.index
        || !merge_state::no_operation(dir)
        || read_file(&tree, path)?.map(|data| <[u8; 32]>::from(Sha256::digest(data)))
            != evidence.disk
    {
        return Err(STALE.into());
    }
    // 只把已验证的草稿身份传给剩余冲突，绝不在安装后认领一个未知的新索引。
    let root = tree.root.to_str().ok_or(STALE)?;
    let mut sessions = SESSIONS.lock().map_err(|_| READ_ONLY)?;
    if !sessions.get(root).is_some_and(|s| Arc::ptr_eq(s, &session)) {
        return Err(STALE.into());
    }
    edit.install(None)?;
    sessions.remove(root);
    let mut paths = session.paths.clone();
    paths.remove(path);
    if !paths.is_empty() {
        sessions.insert(
            root.into(),
            Arc::new(Session {
                dir: dir.clone(),
                branch: session.branch.clone(),
                head_state: session.head_state,
                head: session.head.clone(),
                paths,
                index,
                pending: Mutex::new(None),
            }),
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "git_stash_resolve_tests.rs"]
mod tests;
