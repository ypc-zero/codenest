//! 工作树只读清单、定位复核与显式锁定。复用分支占用检查的 NUL 格式，保留主树与
//! 缺失项。列表只读根目录及管理指针，不逐棵启动 Git 或枚举文件，绝不自动清理登记。

use super::{
    advance_guard, bounded, branches,
    clone_stage::{handle_identity, Parent},
    config::Location,
    git_command, hidden, merge_backup, tracking, validate_oid,
    write::{checked_snapshot, execute, WriteGuard},
    ERROR_LIMIT, METADATA_LIMIT,
};
use serde::Serialize;
use std::{
    collections::{hash_map::RandomState, HashMap},
    hash::{BuildHasher, Hash, Hasher},
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

/// 令牌只在本进程内有效。绑定项目、工作树登记及目录身份，不能把其他项目的选择移用到这里。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 记录损坏或缺少边界时不猜测字段归属，尤其不能把后续记录认作主工作树。
const INVALID: &str = "无法识别 Git 工作树清单，请检查仓库的工作树登记。";
/// 不区分路径被替换、登记消失或确认过期，均需用户重新选择。
const STALE: &str = "工作树路径、归属或状态已变化，请刷新工作树列表并重新确认。";

/// Git 清单的一条记录。仅可用项能进一步复核，锁定不会妨碍只读打开。
#[derive(Debug, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    /// Git 给出的完整路径，保持原样以便与用户确认值逐字比较。
    pub path: String,
    /// 仅去掉 refs/heads/ 前缀；分离 HEAD 和裸仓库没有本地分支。
    pub branch: Option<String>,
    /// 完整提交号，尚无提交的分支用空值表示。
    pub oid: Option<String>,
    /// Git 固定把主工作树或裸仓库放在首位。
    pub main: bool,
    /// 发起请求的项目所属工作树，项目可以是其中的子目录。
    pub current: bool,
    /// 裸仓库仅展示，不能当作检出目录打开。
    pub bare: bool,
    /// 锁由 Git 管理，缺少原因并不代表未锁定。
    pub locked: bool,
    /// 仅保留锁原因，允许外部 Git 写入的多行文本。
    pub reason: Option<String>,
    /// Git 标记为可清理的登记，不据此执行清理。
    pub prunable: bool,
    /// 路径、管理指针和登记可核对；不代表工作树干净或允许移除。
    pub available: bool,
    /// 操作时须连同原路径回传，不能单独作为访问凭据。
    pub token: String,
}

/// 与分支清单一致，字段由一个 NUL 分隔，记录由两个 NUL 结束。未知状态只展示，
/// 不能把新格式、非本地符号引用或缺失的 HEAD 误判成正常的分离检出。
fn parse(data: &str, location: &Location) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    let mut paths = HashMap::new();
    for record in data.strip_suffix("\0\0").ok_or(INVALID)?.split("\0\0") {
        let mut fields = record.split('\0');
        let path = fields
            .next()
            .and_then(|f| f.strip_prefix("worktree "))
            .filter(|p| !p.is_empty())
            .ok_or(INVALID)?;
        let main = entries.is_empty();
        let mut entry = Entry {
            path: path.to_owned(),
            branch: None,
            oid: None,
            main,
            current: main == (location.git_dir == location.common)
                && Path::new(path) == location.root,
            bare: false,
            locked: false,
            reason: None,
            prunable: false,
            available: true,
            token: String::new(),
        };
        let mut detached = false;
        for field in fields {
            let (key, value) = field
                .split_once(' ')
                .map_or((field, None), |(k, v)| (k, Some(v)));
            match (key, value) {
                ("bare", None) if !entry.bare => entry.bare = true,
                ("HEAD", Some(oid)) if entry.oid.is_none() => {
                    validate_oid(oid)?;
                    entry.oid = Some(oid.to_owned());
                }
                ("branch", Some(reference)) if entry.branch.is_none() => {
                    entry.branch = reference.strip_prefix("refs/heads/").map(str::to_owned);
                    entry.available &= entry
                        .branch
                        .as_deref()
                        .is_some_and(|name| !branches::ambiguous_name(name));
                }
                ("detached", None) if !detached => detached = true,
                ("locked", reason) if !entry.locked => {
                    entry.locked = true;
                    entry.reason = reason.filter(|s| !s.is_empty()).map(str::to_owned);
                }
                ("prunable", _) if !entry.prunable => entry.prunable = true,
                ("worktree" | "", _) => return Err(INVALID.into()),
                _ => entry.available = false,
            }
        }
        entry.available &= !entry.bare
            && !entry.prunable
            && entry.oid.is_some()
            && detached != entry.branch.is_some();
        // 未出生分支也占用名称。全零不是可以打开的分离提交。
        if entry
            .oid
            .as_ref()
            .is_some_and(|oid| oid.bytes().all(|b| b == b'0'))
        {
            entry.oid = None;
            entry.available &= !detached;
        }
        // 旧登记和新检出可以指向同一路径。Git 按路径寻址时不能替用户任选其一。
        let key = if cfg!(windows) {
            path.replace('\\', "/").to_uppercase()
        } else {
            path.to_owned()
        };
        if let Some(previous) = paths.insert(key, entries.len()) {
            let duplicate: &mut Entry = &mut entries[previous];
            duplicate.available = false;
            entry.available = false;
        }
        entries.push(entry);
    }
    Ok(entries)
}

/// 只在内存中展开 Git 相对指针开头的 ../，不沿尚未验证的目录访问磁盘。
/// 拒绝中途折返，防止 link/../ 从联接目标的上级目录继续解析。
fn resolve(base: &Path, pointer: &Path) -> Result<PathBuf, String> {
    let mut parts = pointer.components();
    // Windows 的 \dir 和 C:dir 依赖进程所在盘符或当前目录，不能拼成看似匹配的路径。
    if !pointer.is_absolute()
        && matches!(
            parts.clone().next(),
            Some(Component::Prefix(_) | Component::RootDir)
        )
    {
        return Err(STALE.into());
    }
    let mut parent = base;
    while parts.clone().next() == Some(Component::ParentDir) {
        parent = parent.parent().ok_or(STALE)?;
        parts.next();
    }
    let result = parent.join(parts.as_path());
    if result.components().any(|c| c == Component::ParentDir) {
        return Err(STALE.into());
    }
    Ok(result)
}

/// 复用普通文件检查，拒绝链接、硬链接、设备、超长内容和内嵌换行。
fn pointer(root: &Path, name: &str, prefix: &str) -> Result<PathBuf, String> {
    let bytes = merge_backup::original(root, name, ERROR_LIMIT)?.ok_or(STALE)?;
    let raw = std::str::from_utf8(&bytes)
        .map_err(|_| STALE)?
        .trim_end_matches(['\r', '\n'])
        .strip_prefix(prefix)
        .ok_or(STALE)?;
    if raw.is_empty() || raw.chars().any(hidden) {
        return Err(STALE.into());
    }
    resolve(root, Path::new(raw))
}

/// 保留检出目录、管理目录及其祖先句柄直至本次复核或锁命令结束。
pub(crate) struct Checkout {
    /// 真实管理路径，供 Git 独立核对。
    dir: PathBuf,
    /// 固定检出根及其祖先，拒绝 Windows 联接和符号链接。
    _root: Parent,
    /// 固定管理目录，防止写入时被换成另一个登记。
    _admin: Parent,
}

/// 先核对本机普通路径，再读取 .git，只有公共目录 worktrees 下的直接子项能作为管理目录。
/// 反向 gitdir 和 commondir 必须同时吻合，单独复制一个 .git 文件不能获得打开权限。
fn checkout(
    location: &Location,
    entry: &Entry,
    version: &mut impl Hasher,
) -> Result<Checkout, String> {
    let root = Path::new(&entry.path);
    if !entry.available
        || entry.path.chars().any(hidden)
        || root
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return Err(STALE.into());
    }
    let tree = Parent::open(root)?;
    let dir = if entry.main {
        if root.join(".git") != location.common {
            return Err(STALE.into());
        }
        location.common.clone()
    } else {
        let dir = pointer(root, ".git", "gitdir: ")?;
        if dir.parent() != Some(location.common.join("worktrees").as_path()) {
            return Err(STALE.into());
        }
        dir
    };
    let admin = Parent::open(&dir)?;
    if !entry.main {
        let back = location.linked_checkout(&dir)?;
        let back = resolve(&dir, back.strip_prefix(&dir).unwrap_or(&back))?;
        if back != root || pointer(&dir, "commondir", "")? != location.common {
            return Err(STALE.into());
        }
        // Git 可能将断开的 locked 链接当作未锁定。仅允许确实缺失或普通的独立文件。
        let lock = merge_backup::original(&dir, "locked", ERROR_LIMIT)?;
        match lock {
            Some(bytes) if entry.locked => {
                // 不能只比较原因。同一原因的新锁可能由其他用户创建，原确认不能用于解锁它。
                let (file, id) = merge_backup::open_checked(&dir.join("locked"), false, false)?;
                let metadata = file.metadata().map_err(|_| STALE)?;
                let reason = std::str::from_utf8(&bytes).map_err(|_| STALE)?.trim_ascii();
                if reason.contains('\0') || reason != entry.reason.as_deref().unwrap_or_default() {
                    return Err(STALE.into());
                }
                (id, metadata.modified().ok(), bytes).hash(version);
            }
            None if !entry.locked => {}
            _ => return Err(STALE.into()),
        }
    }
    dir.hash(version);
    handle_identity(&tree.directory)?.hash(version);
    handle_identity(&admin.directory)?.hash(version);
    Ok(Checkout {
        dir,
        _root: tree,
        _admin: admin,
    })
}

/// 复查当前项目令牌，仅使用一次有界清单查询获取所有工作树的分支、提交及登记状态。
fn records(project: &Path, expected: &str, location: &Location) -> Result<Vec<Entry>, String> {
    let snapshot = checked_snapshot(project, expected)?;
    if Path::new(&snapshot.root) != location.root {
        return Err(STALE.into());
    }
    let mut cmd = git_command(&location.root);
    cmd.args(["worktree", "list", "--porcelain", "-z"]);
    let bytes = bounded(cmd, METADATA_LIMIT, "关联工作树清单")?;
    parse(std::str::from_utf8(&bytes).map_err(|_| INVALID)?, location)
}

/// 缺失、离线或不能确认的单项保留展示，不影响其他工作树，也不给它签发可操作的令牌。
fn stamp(location: &Location, expected: &str, entry: &mut Entry) -> Option<Checkout> {
    let mut version = VERSIONS.build_hasher();
    let checkout = checkout(location, entry, &mut version).ok();
    entry.available = checkout.is_some();
    // 同一记录在目标 Git 查询结束后会再次核对，已有令牌本身不参与版本计算。
    entry.token.clear();
    (location, expected, &*entry).hash(&mut version);
    entry.token = format!("{:016x}", version.finish());
    checkout
}

/// 列出项目所在仓库的所有登记，保留 Git 的主树优先顺序和原始锁原因。
pub fn list(project: &Path, expected: &str) -> Result<Vec<Entry>, String> {
    let location = Location::discover(project)?;
    let mut entries = records(project, expected, &location)?;
    for entry in &mut entries {
        stamp(&location, expected, entry);
    }
    Ok(entries)
}

/// 只从最新清单精确匹配，不解析调用方传入的路径。确认身份后才允许在目标目录启动 Git。
fn confirmed(
    project: &Path,
    expected: &str,
    location: &Location,
    path: &str,
    token: &str,
) -> Result<(Entry, Checkout), String> {
    let mut entry = records(project, expected, location)?
        .into_iter()
        .find(|item| item.path == path)
        .ok_or(STALE)?;
    let checkout = stamp(location, expected, &mut entry).ok_or(STALE)?;
    if entry.token != token || Location::discover(project)? != *location {
        return Err(STALE.into());
    }
    location
        .verify_checkout(&location.root, &location.git_dir)
        .map_err(|_| STALE)?;
    let root = Path::new(&entry.path);
    let actual = Location::discover(root).map_err(|_| STALE)?;
    actual
        .verify_checkout(root, &checkout.dir)
        .map_err(|_| STALE)?;
    if actual.common != location.common || entry.current != (actual.git_dir == location.git_dir) {
        return Err(STALE.into());
    }
    if let Some(branch) = &entry.branch {
        advance_guard::protect_checkout(root, branch)?;
    }
    let branch = tracking::line(root, &["symbolic-ref", "-q", "--no-recurse", "HEAD"])?;
    let oid = tracking::line(root, &["rev-parse", "--verify", "-q", "HEAD^{commit}"])?;
    if branch
        != entry
            .branch
            .as_ref()
            .map(|name| format!("refs/heads/{name}"))
        || oid != entry.oid
    {
        return Err(STALE.into());
    }
    // 查询目标引用期间其他客户端可能重写锁或管理指针。保留第一轮目录句柄，
    // 最后再按同一份清单核对文件系统，不再扫描工作区或启动新的 Git 进程。
    let checked = stamp(location, expected, &mut entry).ok_or(STALE)?;
    if entry.token != token {
        return Err(STALE.into());
    }
    Ok((entry, checked))
}

/// 定位、打开或移除前的共同复核。允许打开已锁定的工作树；移除方另行检查锁、改动和确认范围。
pub fn verify(project: &Path, expected: &str, path: &str, token: &str) -> Result<Entry, String> {
    pin(project, expected, path, token).map(|(entry, _)| entry)
}

/// 需要读取、打开或登记目标时，调用方持有句柄直至本次操作结束，避免验证后目录被换走。
pub(crate) fn pin(
    project: &Path,
    expected: &str,
    path: &str,
    token: &str,
) -> Result<(Entry, Checkout), String> {
    let location = Location::discover(project)?;
    confirmed(project, expected, &location, path, token)
}

/// 调用方确认锁定或解锁后提交期望的新状态。仓库级互斥覆盖重新定位和 Git 命令，
/// 不允许用过期选择反转锁，也不直接改写锁文件、分支、索引或检出内容。
pub fn set_locked(
    project: &Path,
    expected: &str,
    path: &str,
    token: &str,
    locked: bool,
    reason: &str,
) -> Result<Option<String>, String> {
    let location = Location::discover(project)?;
    let _guard = WriteGuard::repository(&location.common)?;
    let (entry, _checkout) = confirmed(project, expected, &location, path, token)?;
    if entry.main || entry.current {
        return Err("不能更改主工作树或当前工作树的锁。".into());
    }
    if locked == entry.locked {
        return Err(STALE.into());
    }
    let mut cmd = git_command(&location.root);
    cmd.args(["worktree", if locked { "lock" } else { "unlock" }]);
    if locked {
        // Git 写入锁原因时还会追加换行，必须为它保留读取空间。
        if reason.len() >= ERROR_LIMIT || reason.chars().any(hidden) {
            return Err("锁定原因过长或包含不可见字符，请修改后重试。".into());
        }
        if !reason.trim().is_empty() {
            cmd.arg("--reason").arg(reason.trim());
        }
    }
    cmd.arg("--").arg(&entry.path);
    let warning = execute(cmd, None)?;
    Ok((!warning.is_empty()).then_some(warning))
}

#[cfg(test)]
#[path = "git_worktrees_tests.rs"]
mod tests;
