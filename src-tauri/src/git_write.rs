//! 暂存、提交、分支切换、身份保存、远端获取与快进共用进程内互斥。磁盘上的锁由各自事务管理。

use super::{
    bounded, git_command, is_link, repository, run, validate_path, GitChange, GitLayer,
    GitRepository, Worktree, ERROR_LIMIT, STATUS_LIMIT,
};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    thread,
};

/// 需要独占的 Git 写入目标。工作树各有索引，指向同一仓库的关联工作树则共享分支。
#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
enum WriteTarget {
    /// 索引按工作树独占，提交身份则由同仓库所有工作树共享。
    Worktree {
        /// 当前工作树自己的真实 Git 管理目录。
        directory: PathBuf,
        /// 仓库配置所在的公共管理目录，用于与保存身份互斥。
        common: PathBuf,
    },
    /// 公共管理目录及目标短名，防止两棵工作树同时抢先检出同一空闲分支。
    Branch(PathBuf, String),
    /// 仓库级操作覆盖全部关联工作树，避免保存身份、获取远端和本地写入同时进行。
    Repository(PathBuf),
}

impl WriteTarget {
    /// 公共目录上的操作与同仓库的工作树互斥，不同工作树的普通写入仍能并行。
    fn conflicts(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Repository(path), Self::Worktree { common, .. })
            | (Self::Worktree { common, .. }, Self::Repository(path))
            | (Self::Repository(path), Self::Branch(common, _))
            | (Self::Branch(common, _), Self::Repository(path)) => path == common,
            (Self::Worktree { directory: a, .. }, Self::Worktree { directory: b, .. }) => a == b,
            _ => self == other,
        }
    }
}

/// 仅在登记、释放写入目标时短暂加锁；运行 Git 或用户钩子时其他仓库仍可写入。
static ACTIVE_WRITES: Mutex<BTreeSet<WriteTarget>> = Mutex::new(BTreeSet::new());

/// 一次进程内独占登记，离开作用域时连同错误返回路径一起释放。
pub(super) struct WriteGuard(WriteTarget);

impl WriteGuard {
    /// 以实际目录为键，项目根、子目录及通过目录联接访问的同一工作树共享互斥。
    pub(super) fn worktree(git_dir: &Path) -> Result<Self, String> {
        let path = git_dir
            .canonicalize()
            .map_err(|e| format!("无法定位工作树管理目录：{e}"))?;
        // 普通工作树无需多启动 Git；只有关联工作树需要按 commondir 解析公共目录。
        let common = if git_dir
            .join("commondir")
            .try_exists()
            .map_err(|e| format!("无法检查工作树公共目录：{e}"))?
        {
            git_directory(git_dir, "--git-common-dir")?
                .canonicalize()
                .map_err(|e| format!("无法定位 Git 公共目录：{e}"))?
        } else {
            path.clone()
        };
        Self::acquire(WriteTarget::Worktree {
            directory: path,
            common,
        })
    }

    /// 身份和跟踪引用都位于公共目录。登记真实目录后释放全局互斥量，独立仓库可以继续操作。
    pub(super) fn repository(common: &Path) -> Result<Self, String> {
        let path = common
            .canonicalize()
            .map_err(|e| format!("无法定位 Git 公共目录：{e}"))?;
        Self::acquire(WriteTarget::Repository(path))
    }

    /// 所有工作树以相同的公共目录识别分支。Windows 下也防止大小写变体绕过占用检查。
    pub(super) fn branch(root: &Path, name: &str) -> Result<Self, String> {
        let path = git_directory(root, "--git-common-dir")?
            .canonicalize()
            .map_err(|e| format!("无法定位 Git 公共目录：{e}"))?;
        let name = if cfg!(windows) {
            name.to_lowercase()
        } else {
            name.to_owned()
        };
        Self::acquire(WriteTarget::Branch(path, name))
    }

    /// 并发请求直接提示刷新，不让已经过期的用户意图在前一次操作完成后排队执行。
    fn acquire(target: WriteTarget) -> Result<Self, String> {
        let mut active = ACTIVE_WRITES.lock().map_err(|_| "Git 写入锁异常。")?;
        if active.iter().any(|entry| entry.conflicts(&target)) {
            return Err("此工作树或目标分支正在执行其他 Git 写入，请稍后刷新再试。".into());
        }
        active.insert(target.clone());
        Ok(Self(target))
    }
}

impl Drop for WriteGuard {
    /// 只撤销当前登记，不接触 Git 在磁盘上的任何锁文件。
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE_WRITES.lock() {
            active.remove(&self.0);
        }
    }
}

/// 让 Git 解析工作树专属或公共管理目录，避免手动解析 .git 文件及其中的相对路径。
pub(super) fn git_directory(root: &Path, option: &str) -> Result<PathBuf, String> {
    let mut cmd = git_command(root);
    cmd.args(["rev-parse", "--path-format=absolute", option]);
    let bytes = bounded(cmd, ERROR_LIMIT, "Git 管理目录路径")?;
    let dir = std::str::from_utf8(&bytes).map_err(|_| "无法识别 Git 管理目录编码")?;
    let path = PathBuf::from(dir.trim_end_matches(['\r', '\n']));
    if !path.is_absolute() {
        return Err("Git 未返回有效的管理目录。".into());
    }
    Ok(path)
}

/// 正常提交不能代替用户结束这些多步骤操作，关联工作树各自检查自己的管理目录。
const ACTIVE_OPERATIONS: &[(&str, &str)] = &[
    (super::merge_backup::RECOVERY_DIR, "合并备份核对"),
    ("MERGE_HEAD", "合并"),
    ("CHERRY_PICK_HEAD", "拣选"),
    ("REVERT_HEAD", "还原"),
    ("rebase-merge", "变基"),
    ("rebase-apply", "变基或应用补丁"),
    ("sequencer", "提交序列"),
];

/// 暂存区提交与分支切换共用的操作检查。读取失败时不能将未知状态当作空闲。
pub(super) fn active_operation(git_dir: &Path) -> Result<Option<&'static str>, String> {
    for &(marker, operation) in ACTIVE_OPERATIONS {
        if git_dir
            .join(marker)
            .try_exists()
            .map_err(|e| format!("无法核对 Git 操作状态：{e}"))?
        {
            return Ok(Some(operation));
        }
    }
    Ok(None)
}

/// 一个真实工作树的一次索引事务。占用 Git 本身识别的 index.lock，让其他 Git 写入者也能看见。
pub(super) struct IndexEdit<'a> {
    /// 借用工作树或整个仓库的写入登记。释放索引锁后，调用方仍可在仓库互斥范围内核对写入结果。
    _guard: &'a WriteGuard,
    /// 当前关联工作树自己的 Git 管理目录。
    git_dir: PathBuf,
    /// 用户正在使用的实际索引。
    index: PathBuf,
    /// 自己成功独占创建的锁。只有持有者负责移除。
    lock: PathBuf,
    /// 交给 Git 和其钩子的完整索引副本，与共享索引片段位于同一目录。
    draft: PathBuf,
    /// 提交已发生但安装索引失败时，留下可恢复的结果并向用户报告位置。
    preserve_draft: bool,
}

impl<'a> IndexEdit<'a> {
    /// 调用方先通过 Git 解析工作树专属目录并取得互斥。原索引尚未创建时仍可进行首次暂存。
    pub(super) fn lock(git_dir: PathBuf, guard: &'a WriteGuard) -> Result<Self, String> {
        let index = git_dir.join("index");
        let lock = git_dir.join("index.lock");
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&lock)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    "Git 暂存区正被其他操作锁定，请等该操作结束后刷新。".into()
                } else {
                    format!("无法锁定 Git 暂存区：{e}")
                }
            })?;
        let draft = git_dir.join(format!("codenest-index-{}", uuid::Uuid::new_v4()));
        let transaction = Self {
            _guard: guard,
            git_dir,
            index,
            lock,
            draft,
            preserve_draft: false,
        };
        match fs::copy(&transaction.index, &transaction.draft) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound && !transaction.index.exists() => {}
            Err(e) => return Err(format!("无法读取原暂存区：{e}")),
        }
        Ok(transaction)
    }

    /// 自定义索引只在这个子进程及其钩子中生效。Git 会正常加锁、运行过滤器并处理稀疏索引。
    pub(super) fn command(&self, root: &Path, args: &[&str]) -> Command {
        let mut cmd = git_command(root);
        cmd.env("GIT_INDEX_FILE", &self.draft).args(args);
        cmd
    }

    /// 只读核对待安装索引的身份和内容，避免安装后将外部新索引误认成本次结果。
    pub(super) fn draft(&self) -> &Path {
        &self.draft
    }

    /// 用户确认的目标已检出，真实分支的最终状态却无法复核。保留这份索引，不向新的分支安装。
    pub(super) fn preserve(&mut self) -> &Path {
        self.preserve_draft = true;
        &self.draft
    }

    /// 同文件系统内原子替换索引。分支已经移动时必须保留恢复副本，并说明已完成的操作。
    pub(super) fn install(&mut self, completed: Option<&str>) -> Result<(), String> {
        fs::rename(&self.draft, &self.index).map_err(|e| {
            if let Some(action) = completed {
                format!(
                    "{action}，但暂存区安装失败：{e}。请刷新历史核对后再操作，已保留恢复索引：{}",
                    self.preserve().display()
                )
            } else {
                format!("暂存区保存失败，原暂存区已保留：{e}")
            }
        })
    }
}

impl Drop for IndexEdit<'_> {
    /// 只清理本次创建的临时索引和锁，从不清理其他 Git 客户端的既有锁文件。
    fn drop(&mut self) {
        if !self.preserve_draft {
            let _ = fs::remove_file(&self.draft);
        }
        let _ = fs::remove_file(&self.lock);
    }
}

/// 重读界面已核对的分支、HEAD 和暂存内容；索引事务与分支命令各自在写入前调用。
pub(super) fn checked_snapshot(root: &Path, expected: &str) -> Result<GitRepository, String> {
    let snapshot = repository(root)?;
    if snapshot.write_token != expected {
        return Err("当前分支、HEAD 或暂存内容已变化，请刷新并核对后重试。".into());
    }
    Ok(snapshot)
}

/// 并行排空写操作的输出，仅保留有限诊断。钩子输出再多也不能中途杀掉已经开始的提交。
fn diagnostic(mut reader: impl Read) -> String {
    let mut head = Vec::new();
    let _ = (&mut reader)
        .take(ERROR_LIMIT as u64)
        .read_to_end(&mut head);
    let _ = io::copy(&mut reader, &mut io::sink());
    String::from_utf8_lossy(&head).trim().to_owned()
}

/// 运行用户明确触发的写命令，提交说明通过 stdin 原样传入。成功时保留有界诊断供分支切换展示。
pub(super) fn execute(mut cmd: Command, input: Option<&str>) -> Result<String, String> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|e| format!("无法启动 Git：{e}"))?;
    let stdout = child.stdout.take().expect("已请求 stdout 管道");
    let stderr = child.stderr.take().expect("已请求 stderr 管道");
    thread::scope(|scope| {
        let out = scope.spawn(move || diagnostic(stdout));
        let err = scope.spawn(move || diagnostic(stderr));
        if let Some(message) = input {
            // Git 可能因身份或配置问题提前退出；保留它的退出原因。
            let _ = child
                .stdin
                .take()
                .expect("已请求输入管道")
                .write_all(message.as_bytes());
        }
        let status = child
            .wait()
            .map_err(|e| format!("无法等候 Git 完成，请刷新核对当前状态：{e}"))?;
        let stderr = err.join().unwrap_or_default();
        let stdout = out.join().unwrap_or_default();
        if status.success() {
            return Ok(stderr);
        }
        let explanation = [stderr.as_str(), stdout.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if explanation.contains("identity unknown")
            || explanation.contains("auto-detect email")
            || explanation.contains("empty ident")
            || explanation.contains("auto-detection is disabled")
        {
            return Err(format!(
                "Git 提交身份未配置完整，请设置 user.name 和 user.email 后重试。\n{explanation}"
            ));
        }
        if explanation.is_empty() {
            return Err(format!(
                "Git 操作未完成（{status}），请检查本地钩子与 Git 配置。"
            ));
        }
        Err(format!("Git 操作未完成：{explanation}"))
    })
}

/// 只保留目标文件以外的暂存条目。按原始新增/删除分开比较，重命名配对变化不会误判为额外修改。
pub(super) fn other_staged(
    edit: &IndexEdit,
    root: &Path,
    paths: &[&str],
) -> Result<Vec<u8>, String> {
    let cmd = edit.command(
        root,
        &[
            "diff",
            "--cached",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=none",
            "--",
        ],
    );
    let output = run(cmd, STATUS_LIMIT)?;
    if output.stdout.len() > STATUS_LIMIT {
        return Err("暂存清单超过 32 MiB，请在终端中核对后操作。".into());
    }
    let bytes = output.checked()?;
    let mut pairs = bytes.split_inclusive(|b| *b == 0);
    let mut outside = Vec::new();
    while let Some(metadata) = pairs.next() {
        let path = pairs.next().ok_or("无法核对 Git 暂存条目")?;
        if !paths
            .iter()
            .any(|target| path.strip_suffix(&[0]) == Some(target.as_bytes()))
        {
            outside.extend_from_slice(metadata);
            outside.extend_from_slice(path);
        }
    }
    Ok(outside)
}

/// 阻止文件变成目录后被 Git 递归暂存；跟踪的子模块指针仍交由 Git 按单个条目处理。
pub(super) fn check_add_path(edit: &IndexEdit, root: &Path, path: &str) -> Result<(), String> {
    let mut current = root.to_owned();
    let mut parts = Path::new(path).components().peekable();
    while let Some(part) = parts.next() {
        current.push(part.as_os_str());
        let metadata = match fs::symlink_metadata(&current) {
            Ok(value) => value,
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(format!("无法检查待暂存路径：{e}")),
        };
        if is_link(&metadata) && (parts.peek().is_some() || !metadata.is_symlink()) {
            return Err("文件路径包含目录联接或特殊链接，请在对应目录中核对后操作。".into());
        }
        if parts.peek().is_none() && metadata.is_dir() {
            let mut cmd = edit.command(root, &["ls-files", "--stage", "-z", "--"]);
            cmd.arg(path);
            let output = run(cmd, STATUS_LIMIT)?.checked()?;
            if !output.starts_with(b"160000 ")
                || output
                    .split(|b| *b == b'\t')
                    .nth(1)
                    .is_none_or(|p| p.strip_suffix(&[0]) != Some(path.as_bytes()))
            {
                return Err("所选路径是目录，请刷新后逐个选择其中的文件。".into());
            }
        }
    }
    Ok(())
}

/// 已暂存行恢复为 HEAD 的索引内容（首次提交前移出索引）；其他层只暂存所选文件的当前完整版本。
pub fn set_staged(project: &Path, change: &GitChange, expected: &str) -> Result<(), String> {
    validate_path(&change.path)?;
    if let Some(old) = &change.original_path {
        validate_path(old)?;
    }
    let root = Worktree::find_root(project)?;
    let git_dir = git_directory(&root, "--absolute-git-dir")?;
    let guard = WriteGuard::worktree(&git_dir)?;
    let mut edit = IndexEdit::lock(git_dir, &guard)?;
    let snapshot = checked_snapshot(&root, expected)?;
    if !snapshot.changes.contains(change) {
        return Err("该文件的改动层或路径已变化，请刷新后重试。".into());
    }
    if change.status == 'U' {
        return Err("文件存在未解决的冲突，请先完成冲突处理。".into());
    }
    // 合并标记不属于工作台写入令牌。旧页面即使仍持有匹配的索引版本，也不能暂存普通文件。
    if snapshot.merge_state.is_some() {
        return Err(
            "Git 操作进行中或现场无法确认，改动只读。请先备份期间的编辑并核对状态。".into(),
        );
    }
    let mut paths = vec![change.path.as_str()];
    if change.status == 'R' {
        if let Some(old) = change.original_path.as_deref() {
            paths.push(old);
        }
    }
    let before = other_staged(&edit, &root, &paths)?;
    let args: &[&str] = if change.layer == GitLayer::Staged {
        if snapshot.head_state == "unborn" {
            &["update-index", "--force-remove", "--"]
        } else {
            &["reset", "--quiet", "HEAD", "--"]
        }
    } else if change.status == 'D' {
        &["update-index", "--force-remove", "--"]
    } else {
        for path in &paths {
            check_add_path(&edit, &root, path)?;
        }
        &["add", "--all", "--"]
    };
    let mut cmd = edit.command(&root, args);
    cmd.args(&paths);
    execute(cmd, None)?;
    if other_staged(&edit, &root, &paths)? != before {
        return Err(
            "此路径存在文件与目录冲突，会连带修改其他暂存项。原暂存区已保留，请在终端核对。".into(),
        );
    }
    // 内容转换期间外部客户端可能创建合并等标记，发布临时索引前再核对一次。
    if active_operation(&edit.git_dir)?.is_some() {
        return Err("Git 操作状态已变化，原暂存区已保留，请刷新。".into());
    }
    edit.install(None)
}

/// 使用当前索引提交，Git 执行签名、钩子与引用更新。提交已创建时成功返回，附带可选的索引恢复提示。
pub fn commit(
    project: &Path,
    expected: &str,
    message: &str,
    identity_expected: &str,
) -> Result<Option<String>, String> {
    if message.trim().is_empty() || message.contains('\0') {
        return Err("请输入有效的提交说明。".into());
    }
    let root = Worktree::find_root(project)?;
    let git_dir = git_directory(&root, "--absolute-git-dir")?;
    let guard = WriteGuard::worktree(&git_dir)?;
    let mut edit = IndexEdit::lock(git_dir, &guard)?;
    let snapshot = checked_snapshot(&root, expected)?;
    if let Some(operation) = active_operation(&edit.git_dir)? {
        return Err(format!(
            "正在进行{operation}，请先完成或中止该操作再创建普通提交。"
        ));
    }
    if snapshot.changes.iter().any(|item| item.status == 'U') {
        return Err("暂存区有未解决的冲突，请先处理冲突。".into());
    }
    if snapshot.merge_state.is_some() {
        return Err("Git 操作进行中或现场无法确认，暂不能创建普通提交。".into());
    }
    if !snapshot
        .changes
        .iter()
        .any(|item| item.layer == GitLayer::Staged)
    {
        return Err("暂存区为空，请先暂存要提交的文件。".into());
    }
    let mut cmd = edit.command(&root, &["commit", "--file=-"]);
    super::identity::bind_commit(project, identity_expected, &mut cmd)?;
    execute(cmd, Some(message))?;
    Ok(edit.install(Some("提交已创建")).err())
}
