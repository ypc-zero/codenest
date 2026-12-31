//! 从受信任项目出发定位工作树。清单负责选出唯一记录，磁盘指针、句柄身份和
//! Git 独立解析结果必须相互印证，单独一个伪造的 .git 或 gitdir 文件不能授权删除。

use super::{absent, clone_stage, git_command, Location, STALE, UNSAFE};
use crate::git::{hidden, merge_backup, run, ERROR_LIMIT, METADATA_LIMIT, STATUS_LIMIT};
use sha2::{Digest, Sha256};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::Read,
    path::{Component, Path, PathBuf},
};

/// 仅从普通单链接文件读取指针或索引，不跟随联接，不允许以截断内容生成令牌。
fn read(path: &Path, limit: usize) -> Result<((u64, u64), Vec<u8>), String> {
    let (file, id) = merge_backup::open_checked(path, false, false)
        .map_err(|_| format!("{UNSAFE} 无法读取普通管理文件。"))?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNSAFE)?;
    if bytes.len() > limit {
        return Err("工作树管理文件超过安全读取上限。".into());
    }
    Ok((id, bytes))
}

/// 允许 Git 的绝对指针和 --relative-paths 产生的前置 ../。不得消去路径中段
/// 的父级跳转，否则遇到链接时词法路径和文件系统解析可能指向不同位置。
fn pointer(file: &Path, prefix: &str) -> Result<PathBuf, String> {
    let (_, bytes) = read(file, ERROR_LIMIT)?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| UNSAFE)?
        .trim_end_matches(['\r', '\n'])
        .strip_prefix(prefix)
        .ok_or(UNSAFE)?;
    if text.is_empty() || text.chars().any(hidden) {
        return Err(UNSAFE.into());
    }
    let path = Path::new(text);
    if path.is_absolute() {
        return Ok(path.to_owned());
    }
    let mut result = file.parent().ok_or(UNSAFE)?.to_owned();
    let mut descending = false;
    for part in path.components() {
        match part {
            Component::ParentDir if !descending && result.pop() => {}
            Component::CurDir => {}
            Component::Normal(name) => {
                descending = true;
                result.push(name);
            }
            _ => return Err(UNSAFE.into()),
        }
    }
    Ok(result)
}

/// 先在本机逐级排除链接，再读取正反指针。公共目录必须是普通主工作树的 .git，
/// 关联管理目录仅能是其 worktrees 下的直接子目录，禁止任意分离的 Git 目录。
fn checkout(root: &Path, common: &Path) -> Result<Location, String> {
    let _root = clone_stage::Parent::open(root).map_err(|_| UNSAFE)?;
    let entry = root.join(".git");
    let admin = if entry == common {
        if !absent(&common.join("commondir")) || !absent(&common.join("gitdir")) {
            return Err(UNSAFE.into());
        }
        common.to_owned()
    } else {
        let dir = pointer(&entry, "gitdir: ")?;
        if dir.parent() != Some(common.join("worktrees").as_path()) {
            return Err(UNSAFE.into());
        }
        let _admin = clone_stage::Parent::open(&dir).map_err(|_| UNSAFE)?;
        let shared = pointer(&dir.join("commondir"), "")?;
        let back = pointer(&dir.join("gitdir"), "")?;
        if shared != common || back != entry {
            return Err(format!("{UNSAFE} 管理目录的反向指针不匹配。"));
        }
        dir
    };
    let location = Location::discover(root)?;
    if location.common != common {
        return Err(UNSAFE.into());
    }
    location.verify_checkout(root, &admin).map_err(|_| UNSAFE)?;
    Ok(location)
}

/// 已保存项目可以是普通子目录；从子目录发现的根必须仍包含该项目。若来源本身
/// 是关联树，独立复核主树，避免仅凭伪造的 commondir 取得其他仓库的写权限。
pub(super) fn current(project: &Path) -> Result<Location, String> {
    let _project =
        clone_stage::Parent::open(project).map_err(|_| format!("{UNSAFE} 请检查项目路径。"))?;
    let location = Location::discover(project)?;
    let _common = clone_stage::Parent::open(&location.common)
        .map_err(|_| format!("{UNSAFE} 请检查公共目录。"))?;
    let main = location.common.parent().ok_or(UNSAFE)?;
    // Windows 保存的项目可含 8.3 短名，而 Git 展开为长名。两侧都在排除联接后
    // 再核对真实祖先关系，不能因显示名称不同而跳过项目范围检查。
    if main.join(".git") != location.common
        || checkout(&location.root, &location.common).map_err(|e| format!("来源工作树：{e}"))?
            != location
        || !project
            .canonicalize()
            .map_err(|_| UNSAFE)?
            .starts_with(location.root.canonicalize().map_err(|_| UNSAFE)?)
    {
        return Err(format!("{UNSAFE} 来源项目与仓库根不匹配。"));
    }
    if main != location.root {
        checkout(main, &location.common)?;
    }
    Ok(location)
}

/// 工作树列表的原始 NUL 字段必须完整。警告可能意味着 Git 跳过了损坏的记录。
fn listing(current: &Location) -> Result<String, String> {
    let mut cmd = git_command(&current.root);
    cmd.args([
        "--no-replace-objects",
        "worktree",
        "list",
        "--porcelain",
        "-z",
    ]);
    let out = run(cmd, METADATA_LIMIT)?;
    if !out.status.success()
        || !out.stderr.is_empty()
        || out.stdout.len() > METADATA_LIMIT
        || !out.stdout.ends_with(b"\0\0")
    {
        return Err(UNSAFE.into());
    }
    String::from_utf8(out.stdout).map_err(|_| UNSAFE.into())
}

/// Windows 的大小写变体只能用于发现冲突，不能替代原始路径授权移除。
fn key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_uppercase())
    } else {
        path.to_owned()
    }
}

/// 只接受与完整绝对路径匹配的唯一非首条记录。额外的 locked、prunable、bare
/// 以及未来未知字段都阻止移除。禁止目标与任何其他登记的工作树相互嵌套。
fn selected(current: &Location, root: &Path) -> Result<(String, String), String> {
    let list = listing(current)?;
    let mut found = None;
    let mut source = false;
    let wanted = key(root);
    for (index, record) in list.split_terminator("\0\0").enumerate() {
        let mut fields = record.split('\0');
        let path = Path::new(
            fields
                .next()
                .and_then(|s| s.strip_prefix("worktree "))
                .ok_or(UNSAFE)?,
        );
        if !path.is_absolute() || (index == 0 && path.join(".git") != current.common) {
            return Err(UNSAFE.into());
        }
        source |= path == current.root;
        if path != root {
            let other = key(path);
            if wanted.starts_with(&other) || other.starts_with(&wanted) {
                return Err("目标工作树与其他工作树嵌套或路径重名，不能安全移除。".into());
            }
            continue;
        }
        if index == 0 || path == current.root || found.is_some() {
            return Err("不能移除主工作树、当前工作树或重复登记的目录。".into());
        }
        let oid = fields
            .next()
            .and_then(|s| s.strip_prefix("HEAD "))
            .ok_or(STALE)?;
        let state = fields.next().ok_or(STALE)?;
        if fields.next().is_some()
            || !(state == "detached" || state.starts_with("branch refs/heads/"))
        {
            return Err("目标工作树已锁定、登记过期或状态无法确认，请先核对。".into());
        }
        found = Some((oid.to_owned(), state.to_owned()));
    }
    found.filter(|_| source).ok_or_else(|| STALE.into())
}

/// 选择完成前不在调用方给出的目录执行 Git。还要核对磁盘身份，防止短文件名、
/// 大小写或挂载别名让目标目录与受保护的根目录实际相同。
pub(super) fn target(project: &Path, current: &Location, path: &str) -> Result<Location, String> {
    let root = Path::new(path);
    if !root.is_absolute()
        || path.chars().any(hidden)
        || path.trim() != path
        || path
            .split(['/', '\\'])
            .any(|part| matches!(part, "." | ".."))
    {
        return Err(UNSAFE.into());
    }
    selected(current, root).map_err(|e| format!("工作树列表：{e}"))?;
    let location = checkout(root, &current.common).map_err(|e| format!("目标工作树：{e}"))?;
    let id = clone_stage::identity(root)?;
    if location.git_dir == current.git_dir
        || location.git_dir == current.common
        || [
            project,
            &current.root,
            current.common.parent().ok_or(UNSAFE)?,
        ]
        .into_iter()
        .any(|p| !clone_stage::identity(p).is_ok_and(|protected| protected != id))
    {
        return Err(UNSAFE.into());
    }
    Ok(location)
}

/// 复核原始 HEAD 指针，禁止间接符号引用被解析成同一个显示分支。标准的分离
/// HEAD 文件必须直接存放完整提交标识，无法识别的引用存储布局按不安全处理。
pub(super) fn confirm(
    project: &Path,
    source: &Location,
    target: &Location,
    branch: Option<&str>,
    oid: &str,
) -> Result<(), String> {
    if current(project)? != *source || checkout(&target.root, &source.common)? != *target {
        return Err(STALE.into());
    }
    let (commit, state) = selected(source, &target.root)?;
    let (expected, head) = match branch {
        Some(name) => (
            format!("branch refs/heads/{name}"),
            format!("ref: refs/heads/{name}"),
        ),
        None => ("detached".to_owned(), oid.to_owned()),
    };
    let (_, raw) = read(&target.git_dir.join("HEAD"), ERROR_LIMIT)?;
    if commit != oid
        || state != expected
        || std::str::from_utf8(&raw)
            .map_err(|_| STALE)?
            .trim_end_matches(['\r', '\n'])
            != head
    {
        return Err(STALE.into());
    }
    Ok(())
}

/// 绑定目录真实身份、公共配置、双向登记、HEAD 和完整索引原文。即使删除后同名
/// 重建、重新检出相同提交或仅替换索引，原确认也不能自动沿用。
pub(super) fn version(current: &Location, target: &Location) -> Result<String, String> {
    let mut version = DefaultHasher::new();
    current.config(&mut version)?;
    target.hash(&mut version);
    for dir in [
        &current.root,
        &current.common,
        &current.git_dir,
        &target.root,
        &target.git_dir,
    ] {
        clone_stage::identity(dir)?.hash(&mut version);
    }
    for file in [
        target.root.join(".git"),
        target.git_dir.join("gitdir"),
        target.git_dir.join("commondir"),
        target.git_dir.join("HEAD"),
    ] {
        read(&file, ERROR_LIMIT)?.hash(&mut version);
    }
    let (id, index) = read(&target.git_dir.join("index"), STATUS_LIMIT)?;
    id.hash(&mut version);
    Ok(format!(
        "{:016x}{:x}",
        version.finish(),
        Sha256::digest(index)
    ))
}

/// Git 返回成功后仍需确认登记已经消失，不能把清单读取失败解释为删除成功。
pub(super) fn removed(current: &Location, target: &Path) -> bool {
    listing(current).is_ok_and(|list| {
        list.split_terminator("\0\0").all(|row| {
            row.split('\0')
                .next()
                .and_then(|s| s.strip_prefix("worktree "))
                .is_some_and(|path| key(Path::new(path)) != key(target))
        })
    })
}
