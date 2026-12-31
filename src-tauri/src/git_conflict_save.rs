//! 普通合并中单个未解决文本的写回与还原。只消费后端生成的完整差异，不运行 add、commit 或 abort。
use super::{
    clone_stage::Parent,
    config::Location,
    conflict::{self, Snapshot},
    conflict_backup::{self, Backup},
    conflict_file::LockedFile,
    merge_backup::identity,
    merge_state::{self, MergeState},
    recovery_diff,
    write::WriteGuard,
    GitDiff, Worktree,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// 任何一项身份、操作或原文不再匹配时，确认必须作废。
const STALE: &str = "冲突现场或确认已变化，请刷新改动后重新查看差异。";
/// 不能按可信的普通双头合并处理时，保留原有只读入口。
const UNSUPPORTED: &str = "仅支持本机普通合并中双方都有完整文本的修改或同时新增冲突。";
/// Git 自身的锁或其他程序的独占访问不应被接管。
const BUSY: &str = "无法固定 Git 索引或操作标记，请等其他 Git 操作结束后刷新。";
/// 限制检查索引的内存。只读预览和外部编辑器不受此写入预算限制。
const MAX_INDEX: u64 = 128 * 1024 * 1024;
/// 仅存短票据和快照摘要，不持有用户正文。关闭进程后必须重新查看差异。
static TICKETS: Mutex<Vec<Confirmation>> = Mutex::new(Vec::new());

/// 明确的 null 才表示还原，禁止缺少字段时退化成另一种操作。
fn nullable<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(input)
}

/// 界面不能指定文件正文、备份位置、提交或索引阶段。
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    /// 当前冲突列表中的精确路径。
    pub path: String,
    /// Git 状态列表版本。
    pub expected: String,
    /// 试选时整份原文的进程内版本，显式空值表示核对原件。
    #[serde(deserialize_with = "nullable")]
    pub draft_token: Option<String>,
    /// 每个块的选择，数量和类型必须与重新解析的原文一致。
    pub choices: Vec<String>,
}

/// 完整的单文件确认页。路径均来自后端核实后的目录。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    /// 单次票据，仅当前进程有效。
    pub ticket: String,
    /// Git 工作树根。
    pub root: PathBuf,
    /// 所选未解决路径。
    pub path: String,
    /// 含原件和结果的明文备份目录。
    pub backup: PathBuf,
    /// 为真时显示从试选结果回到冲突原件的差异。
    pub restore: bool,
    /// 当前磁盘字节数。
    pub before_size: usize,
    /// 完成后的确切字节数，允许零。
    pub after_size: usize,
    /// 当前磁盘到目标的完整补丁。
    pub diff: GitDiff,
}

/// 写后回读成功才返回。索引仍然未解决。
#[derive(Serialize)]
pub struct Applied {
    /// 保留原件和写回结果供人工核对。
    pub backup: PathBuf,
    /// 实际执行的方向。
    pub restore: bool,
}

/// 对结构化数据使用固定序列化顺序，避免路径、对象和原文之间存在拼接歧义。
pub(super) fn digest(value: impl Serialize) -> Result<String, String> {
    let bytes = serde_json::to_vec(&value).map_err(|_| STALE)?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

/// 一次已展示的差异。后续同一文件的确认取代旧票据。
pub(super) struct Confirmation {
    /// 由系统随机生成，不接受列表或试选令牌代替。
    ticket: String,
    /// 实际文件身份，避免不同入口给同一目标留下多张票据。
    file: (u64, u64),
    /// 请求、两端、文件身份、索引和前后原文的合并摘要。
    stamp: String,
}

impl Confirmation {
    /// 两类写回共用票据表。重新预览同一文件时，较早的确认全部失效。
    pub(super) fn issue(file: &LockedFile, stamp: String) -> Result<String, String> {
        let ticket = uuid::Uuid::new_v4().to_string();
        let mut active = TICKETS.lock().map_err(|_| STALE)?;
        active.retain(|c| c.file != file.id());
        // 仅保留最近 32 个文件，关闭页面无需另行保存或回收正文。
        if active.len() >= 32 {
            active.remove(0);
        }
        active.push(Self {
            ticket: ticket.clone(),
            file: file.id(),
            stamp,
        });
        Ok(ticket)
    }

    /// 校验前即移除；过期、占用和写入失败均须重新查看差异。
    pub(super) fn consume(ticket: &str) -> Option<String> {
        let mut active = TICKETS.lock().ok()?;
        let at = active.iter().position(|c| c.ticket == ticket)?;
        Some(active.remove(at).stamp)
    }
}

/// 从头按序重建，保留 BOM、换行、无末尾换行和已编辑公共段；空基底与没有基底严格区分。
fn compose(snapshot: &Snapshot, token: &str, choices: &[String]) -> Result<Vec<u8>, String> {
    let draft = snapshot
        .item
        .draft
        .as_ref()
        .filter(|d| d.token == token)
        .ok_or(STALE)?;
    if draft.blocks.len() != choices.len() {
        return Err("请完成全部冲突块的选择后再查看差异。".into());
    }
    let mut text = String::new();
    for (block, choice) in draft.blocks.iter().zip(choices) {
        text.push_str(&block.before);
        match choice.as_str() {
            "first" => text.push_str(&block.first),
            "second" => text.push_str(&block.second),
            "base" => text.push_str(block.base.as_deref().ok_or(STALE)?),
            "both" => {
                text.push_str(&block.first);
                text.push_str(&block.second);
            }
            "reverse" => {
                text.push_str(&block.second);
                text.push_str(&block.first);
            }
            _ => return Err("冲突块选择无效，请重新试选。".into()),
        }
    }
    text.push_str(&draft.tail);
    Ok(text.into_bytes())
}

/// 固定当前索引和 Git 操作文件。保留句柄至写后核验结束，期间不允许换名、删除或写入。
fn pin(path: &Path, limit: u64) -> Result<(File, String), String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| BUSY)?;
    let id = identity(&file, false)?;
    let size = file.metadata().map_err(|_| BUSY)?.len();
    if size > limit {
        return Err("Git 索引或操作文件过大，无法安全确认。".into());
    }
    let mut bytes = Vec::new();
    (&file)
        .take(size + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BUSY)?;
    if bytes.len() as u64 != size {
        return Err(STALE.into());
    }
    let stamp = digest((id, format!("{:x}", Sha256::digest(bytes))))?;
    Ok((file, stamp))
}

/// 只有明确缺失的锁才放行，绝不清理外部锁文件。
pub(super) fn check_locks(dir: &Path) -> Result<(), String> {
    for name in ["index.lock", "HEAD.lock", "MERGE_HEAD.lock"] {
        if !matches!(fs::symlink_metadata(dir.join(name)),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(BUSY.into());
        }
    }
    Ok(())
}

/// 按真实工作树互斥，持有根目录、管理目录、索引、HEAD 和关联指针直至文件核验完成。
pub(super) struct FileGuard {
    /// 供跨重启备份绑定真实目录身份。
    pub(super) parents: [Parent; 2],
    /// 仅供当前确认比较，Git 刷新索引缓存后不应永久禁止恢复。
    pub(super) stamps: Vec<String>,
    /// 固定 Git 操作文件和工作树指针。
    _pins: Vec<File>,
    /// 保护本进程内其他项目入口。
    _guard: WriteGuard,
}

impl FileGuard {
    /// 普通改动只固定 HEAD 与索引，冲突写回还必须保护实际合并头。
    pub(super) fn acquire(
        project: &Path,
        merging: bool,
    ) -> Result<(Worktree, PathBuf, Self), String> {
        let (tree, dir) = Worktree::discover_with_dir(project)?;
        let guard = WriteGuard::worktree(&dir)?;
        let root = Parent::open(&tree.root)?;
        let admin = Parent::open(&dir)?;
        check_locks(&dir)?;
        let mut paths = vec![(dir.join("index"), MAX_INDEX), (dir.join("HEAD"), 8192)];
        if merging {
            paths.push((dir.join("MERGE_HEAD"), 66));
        }
        if dir != tree.root.join(".git") {
            for path in [
                tree.root.join(".git"),
                dir.join("gitdir"),
                dir.join("commondir"),
            ] {
                paths.push((path, 8192));
            }
        }
        let mut pins = Vec::new();
        let mut stamps = Vec::new();
        for (path, limit) in paths {
            let (file, stamp) = pin(&path, limit)?;
            pins.push(file);
            stamps.push(stamp);
        }
        Location::discover(project)?.verify_checkout(&tree.root, &dir)?;
        Ok((
            tree,
            dir,
            Self {
                parents: [root, admin],
                stamps,
                _pins: pins,
                _guard: guard,
            },
        ))
    }
}

/// 两次请求各自独立获取的现场，持有所有保护直到操作完成。
struct Plan {
    /// 工作树及配置覆盖，供写前末次状态读取。
    tree: Worktree,
    /// 工作树专属管理目录，不能用关联工作树的公共目录代替。
    dir: PathBuf,
    /// 确认时使用的合并目标。
    target: String,
    /// 整个写回期间均固定目录、索引和合并现场。
    _guard: FileGuard,
    /// 只在最终确认后才修改的文件句柄。
    file: LockedFile,
    /// 写前完整原文。
    before: Vec<u8>,
    /// 同一次解析或备份核验得到的目标。
    after: Vec<u8>,
    /// 跨重启可重建的合并上下文。
    context: String,
    /// 上下文及试选结果共同定位的备份名。
    key: String,
    /// 还原期间一直固定已核对的原件和结果。
    backup: Option<Backup>,
    /// 用于确认票据的完整现场摘要。
    stamp: String,
}

impl Plan {
    /// 确认 Git 定位、工作树归属和两端，先固定索引，再从同一份原文计算候选。
    fn read(project: &Path, req: &Request) -> Result<Self, String> {
        if req.choices.len() > 200 || (req.draft_token.is_none() && !req.choices.is_empty()) {
            return Err(STALE.into());
        }
        let (tree, dir, guard) = FileGuard::acquire(project, true)?;
        let [root, admin] = &guard.parents;
        let mut snap = conflict::inspect(&tree, &dir, &req.path, &req.expected)?;
        if snap.item.rename_note.is_some()
            || !matches!(snap.item.code.as_str(), "UU" | "AA")
            || merge_state::needs_recovery(&dir)
        {
            return Err(UNSUPPORTED.into());
        }
        let head = snap.head.as_deref().ok_or(UNSUPPORTED)?;
        let target = snap
            .target
            .as_deref()
            .filter(|t| *t != head)
            .ok_or(UNSUPPORTED)?;
        let before = snap.text.take().ok_or(UNSUPPORTED)?.into_bytes();
        let file = LockedFile::open(&tree.root, &req.path, &before)?;
        let stages: Vec<_> = snap
            .item
            .stages
            .iter()
            .map(|s| (s.stage, &s.mode, &s.oid))
            .collect();
        let context = digest((
            "codenest-conflict-v1",
            &req.path,
            head,
            target,
            stages,
            identity(&root.directory, true)?,
            identity(&admin.directory, true)?,
            file.id(),
        ))?;
        let (after, key, backup) = if let Some(token) = &req.draft_token {
            let result = compose(&snap, token, &req.choices)?;
            let key = digest((&context, format!("{:x}", Sha256::digest(&result))))?;
            (result, key, None)
        } else {
            if snap.item.draft.is_some() {
                return Err("当前文件仍有冲突块，请先核对原文。".into());
            }
            let key = digest((&context, format!("{:x}", Sha256::digest(&before))))?;
            let saved = conflict_backup::load(&dir, &key, &context, &req.path, &before)?;
            conflict::check_original(&saved.original)?;
            (saved.original.clone(), key, Some(saved))
        };
        let stamp = digest((
            project,
            &tree.root,
            &dir,
            req,
            &context,
            &guard.stamps,
            format!("{:x}", Sha256::digest(&before)),
            format!("{:x}", Sha256::digest(&after)),
        ))?;
        Ok(Self {
            tree,
            dir,
            target: target.to_owned(),
            _guard: guard,
            file,
            before,
            after,
            context,
            key,
            backup,
            stamp,
        })
    }

    /// 备份落盘后再检查操作标记、实际两端和索引列表。Git 外部操作不受进程内互斥约束。
    fn recheck(&self, project: &Path, req: &Request) -> Result<(), String> {
        let location = Location::discover(project)?;
        let state = merge_state::snapshot(&self.tree, &self.dir)?;
        check_locks(&self.dir)?;
        if location.root != self.tree.root
            || location.git_dir != self.dir
            || state.write_token != req.expected
            || state.merge_state != Some(MergeState::Conflicted)
            || merge_state::conflict_head(&self.dir).as_ref() != Some(&self.target)
            || merge_state::needs_recovery(&self.dir)
        {
            return Err(STALE.into());
        }
        Ok(())
    }
}

/// 预检不创建备份。补丁无法完整展示时不签发确认，避免用户确认未见过的内容。
pub fn review(project: &Path, req: &Request) -> Result<Review, String> {
    let plan = Plan::read(project, req)?;
    let backup = conflict_backup::location(&plan.dir, &plan.key)?;
    let diff = recovery_diff::compare(Some(&plan.before), Some(&plan.after))?;
    if diff.kind != "patch" || diff.content.is_empty() {
        return Err("无法展示完整差异，已停止确认，请在编辑器中核对。".into());
    }
    plan.recheck(project, req)?;
    let ticket = Confirmation::issue(&plan.file, plan.stamp)?;
    Ok(Review {
        ticket,
        root: plan.tree.root,
        path: req.path.clone(),
        backup,
        restore: plan.backup.is_some(),
        before_size: plan.before.len(),
        after_size: plan.after.len(),
        diff,
    })
}

/// 先消费票据，再重新读取全部输入。即使本次失败也不能重放之前的确认。
pub fn apply(project: &Path, req: &Request, ticket: &str) -> Result<Applied, String> {
    let confirmed = Confirmation::consume(ticket).ok_or(STALE)?;
    let mut plan = Plan::read(project, req)?;
    if confirmed != plan.stamp {
        return Err(STALE.into());
    }
    let backup = conflict_backup::location(&plan.dir, &plan.key)?;
    let restore = plan.backup.is_some();
    if !restore {
        plan.recheck(project, req)?;
        plan.backup = Some(
            conflict_backup::save(
                &plan.dir,
                &plan.key,
                &plan.context,
                &req.path,
                &plan.before,
                &plan.after,
            )
            .map_err(|e| format!("{e} 未写回工作区，请核对备份目录 {}", backup.display()))?,
        );
    }
    plan.recheck(project, req)
        .map_err(|e| format!("{e} 未修改文件，已保留备份 {}", backup.display()))?;
    plan.file
        .replace(&plan.before, &plan.after)
        .map_err(|e| format!("{e} 请保留现场，核对文件及备份 {}", backup.display()))?;
    Ok(Applied { backup, restore })
}
