//! 本地标签。浏览时区分引用对象与最终提交，写入时只操作完整的 refs/tags 引用。

use super::{
    advance_guard, bounded, branches, clone_source,
    config::Location,
    git_command,
    history::incoming,
    is_link, run, run_with_input, tracking, validate_oid,
    write::{checked_snapshot, execute, WriteGuard},
    ERROR_LIMIT, METADATA_LIMIT,
};
use serde::Serialize;
use std::{fs, io, path::Path};

/// 资源栏的一条直接标签引用。定位和删除使用不同的对象标识，不能相互代替。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tag {
    /// 仅去掉 refs/tags/ 的短名，保留斜线层级、原始大小写及多字节字符。
    pub name: String,
    /// 引用原样指向的完整对象标识。附注标签必须用最外层标签对象确认删除。
    pub oid: String,
    /// 递归剥离附注后的提交。树和文件对象没有历史定位入口，序列化为 null。
    pub commit: Option<String>,
    /// 原始对象的类型是否为 tag，与最终对象是不是提交无关。
    pub annotated: bool,
}

/// 记录损坏或被截断时拒绝返回部分清单，避免将未知目标显示成可以创建。
const INVALID: &str = "无法完整读取本地标签，请核对标签引用和本地对象。";
/// 旧清单不能确认当前引用，调用方应刷新再让用户选择。
const CHANGED: &str = "本地标签已变化或名称大小写不匹配，请刷新后重新核对。";

/// 按完整名称排序。用原始对象判断附注类型，不依赖短名解析、替换引用或用户的 tag.sort。
/// 符号引用可能指向分支，不将它当作一个可管理的标签。悬空别名还需在写入前单独检查。
fn direct_tags(project: &Path) -> Result<Vec<Tag>, String> {
    let mut cmd = git_command(project);
    cmd.args([
        "--no-replace-objects",
        "for-each-ref",
        "--sort=refname",
        "--format=%(refname:strip=2)%00%(objectname)%00%(objecttype)%00%(symref)",
        "refs/tags/",
    ]);
    let bytes = bounded(cmd, METADATA_LIMIT, "本地标签清单")?;
    let mut tags = Vec::new();
    for row in std::str::from_utf8(&bytes).map_err(|_| INVALID)?.lines() {
        let mut fields = row.split('\0');
        let (Some(name), Some(oid), Some(kind), Some(alias), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err(INVALID.into());
        };
        if !alias.is_empty() {
            continue;
        }
        validate_oid(oid)?;
        if name.is_empty() || !matches!(kind, "tag" | "commit" | "tree" | "blob") {
            return Err(INVALID.into());
        }
        tags.push(Tag {
            name: name.into(),
            oid: oid.into(),
            commit: (kind == "commit").then(|| oid.to_owned()),
            annotated: kind == "tag",
        });
    }
    Ok(tags)
}

/// 仅对附注标签批量查询一次。对固定对象使用 ^{} 递归剥离，兼容只剥一层的旧版
/// for-each-ref，也避免两次查询之间标签移动后将旧标签对象与新提交错误配对。
fn peel(project: &Path, tags: &mut [Tag]) -> Result<(), String> {
    let mut input = String::new();
    for tag in tags.iter().filter(|tag| tag.annotated) {
        input.push_str(&tag.oid);
        input.push_str("^{}\n");
    }
    if input.is_empty() {
        return Ok(());
    }
    let mut cmd = git_command(project);
    cmd.args([
        "--no-replace-objects",
        "cat-file",
        "--batch-check=%(objectname) %(objecttype)",
    ]);
    let output = run_with_input(&mut cmd, METADATA_LIMIT, Some(input.into_bytes()))?;
    if output.stdout.len() > METADATA_LIMIT {
        return Err(INVALID.into());
    }
    let bytes = output.checked()?;
    let mut lines = std::str::from_utf8(&bytes).map_err(|_| INVALID)?.lines();
    for tag in tags.iter_mut().filter(|tag| tag.annotated) {
        let (oid, kind) = lines
            .next()
            .and_then(|s| s.split_once(' '))
            .ok_or(INVALID)?;
        validate_oid(oid).map_err(|_| INVALID)?;
        match kind {
            "commit" => tag.commit = Some(oid.into()),
            "tree" | "blob" => {}
            _ => return Err(INVALID.into()),
        }
    }
    if lines.next().is_some() {
        return Err(INVALID.into());
    }
    Ok(())
}

/// 从当前项目离线列举本地标签。操作进行中仍可浏览，返回前核对工作树令牌。
pub fn list(project: &Path, expected: &str) -> Result<Vec<Tag>, String> {
    let mut tags = direct_tags(project)?;
    peel(project, &mut tags)?;
    checked_snapshot(project, expected)?;
    Ok(tags)
}

/// 只接受可明确辨认的短名。Git 校验完整引用格式，额外拦截 Windows 设备名与锁文件别名。
fn reference(root: &Path, name: &str) -> Result<String, String> {
    let invalid = "标签名无效或有歧义，请输入有效的本地标签短名。";
    if branches::ambiguous_name(name)
        || name.split('/').any(|part| {
            part.to_ascii_lowercase().ends_with(".lock")
                || (cfg!(windows) && clone_source::validate_folder(part).is_err())
        })
    {
        return Err(invalid.into());
    }
    let full = format!("refs/tags/{name}");
    let mut cmd = git_command(root);
    cmd.args(["check-ref-format", &full]);
    if !run(cmd, ERROR_LIMIT)?.status.success() {
        return Err(invalid.into());
    }
    Ok(full)
}

/// 创建需无同名引用，删除需与清单中的名称和原始对象逐字相符。仅按路径查找会在
/// Windows 上命中大小写不同的松散引用，也会漏掉已经压入 packed-refs 的标签。
fn verify_target(
    root: &Path,
    name: &str,
    full: &str,
    expected: Option<&str>,
) -> Result<(), String> {
    let folded = name.to_uppercase();
    let mut found = None;
    for tag in direct_tags(root)? {
        if tag.name.to_uppercase() == folded {
            if tag.name != name || found.is_some() {
                return Err(CHANGED.into());
            }
            found = Some(tag.oid);
        }
    }
    if found.as_deref() != expected {
        return Err(if expected.is_none() {
            "该本地标签已存在，请更换名称。"
        } else {
            CHANGED
        }
        .into());
    }
    // for-each-ref 不列出悬空别名。只看第一跳，目标分支是否存在都拒绝写入。
    if tracking::query(root, &["symbolic-ref", "-q", "--no-recurse", full])?.is_some() {
        return Err("标签名已被符号引用占用，不能创建或删除。".into());
    }
    Ok(())
}

/// 非常规仓库允许 HEAD 经符号引用指向标签。检查全部工作树的最终引用，避免创建时
/// 接管悬空 HEAD，或删除时让另一棵工作树失去当前提交。正常分离 HEAD 只持有对象，不受影响。
fn protect_checkouts(root: &Path, full: &str) -> Result<(), String> {
    let mut cmd = git_command(root);
    cmd.args(["worktree", "list", "--porcelain", "-z"]);
    let bytes = bounded(cmd, METADATA_LIMIT, "关联工作树清单")?;
    let folded = full.to_uppercase();
    for field in bytes.split(|byte| *byte == 0) {
        if let Some(reference) = field.strip_prefix(b"branch ") {
            let name = std::str::from_utf8(reference).map_err(|_| "无法确认工作树当前引用。")?;
            if name.to_uppercase() == folded {
                return Err("该标签正被工作树的 HEAD 引用，请先切换到其他分支。".into());
            }
        }
    }
    Ok(())
}

/// 禁止松散引用及其日志通过目录联接、软链接写向其他分支或仓库外的文件。
/// 仅检查现存层级，缺少的目录和实际锁始终交给 Git 原生引用事务创建。
fn check_storage(location: &Location, full: &str) -> Result<(), String> {
    let error = "无法安全确认标签引用路径或锁状态，请核对 Git 管理目录。";
    for relative in [full, &format!("logs/{full}")] {
        let mut path = location.common.clone();
        for component in relative.split('/') {
            path.push(component);
            match fs::symlink_metadata(&path) {
                Ok(meta) if is_link(&meta) => return Err(error.into()),
                Ok(_) => {
                    // 已有 Release/ 时，Windows 可能把新建的 release/v2 写成 Release/v2。
                    // 同时拒绝短文件名别名，确保实际写入路径与用户看到的每一级都相同。
                    #[cfg(windows)]
                    if path.canonicalize().map_err(|_| error)?.file_name() != path.file_name() {
                        return Err(CHANGED.into());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                Err(_) => return Err(error.into()),
            }
        }
    }
    for lock in [
        location.common.join("config.lock"),
        location.common.join("packed-refs.lock"),
        location.common.join("reftable/tables.list.lock"),
        location.common.join("shallow.lock"),
        location.common.join(format!("{full}.lock")),
        location.git_dir.join("reftable/tables.list.lock"),
        location.git_dir.join("MERGE_AUTOSTASH"),
    ] {
        match fs::symlink_metadata(lock) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => return Err("Git 正在更新仓库或标签，请稍后刷新再试。".into()),
            Err(_) => return Err(error.into()),
        }
    }
    Ok(())
}

/// 标签的两种本地写入意图。两者均不允许覆盖、跟随符号引用或修改工作树。
enum Action {
    /// 只向缺失的引用写入已验证的提交对象。
    Create,
    /// 仅当原始对象与用户确认的一致时删除。
    Delete,
}

/// 在仓库级互斥内核对项目、标签及操作状态，再由 Git 同时验证 HEAD 和标签旧值。
/// 显式事务在输入中断时自动中止。关闭引用事务钩子，避免本地标签操作间接执行外部命令。
fn change(
    project: &Path,
    expected: &str,
    name: &str,
    oid: &str,
    action: Action,
) -> Result<Option<String>, String> {
    validate_oid(oid)?;
    let location = Location::discover(project)?;
    let _guard = WriteGuard::repository(&location.common)?;
    let root = &location.root;
    let full = reference(root, name)?;
    let (command, before, after) = match action {
        Action::Create => {
            incoming::validate_commits(root, &[oid])?;
            ("create", None, Some(oid))
        }
        Action::Delete => ("delete", Some(oid), None),
    };
    protect_checkouts(root, &full)?;
    let snapshot = checked_snapshot(project, expected)?;
    if let Some(reason) = branches::blocked_reason(&location.git_dir, &snapshot)? {
        return Err(reason);
    }
    if snapshot.head_state == "branch" {
        advance_guard::protect_references(root, &location.git_dir, &snapshot.branch)
            .map_err(|_| "无法确认当前分支或引用锁状态，请稍后刷新。")?;
    }
    let head = snapshot.head_oid.as_deref().ok_or(CHANGED)?;
    validate_oid(head)?;
    let current = Location::discover(project)?;
    if current != location {
        return Err("项目所在仓库已变化，请刷新。".into());
    }
    current.verify_checkout(root, &location.git_dir)?;
    check_storage(&location, &full)?;
    verify_target(root, name, &full, before)?;

    // 名称已通过 check-ref-format，两个对象均为完整十六进制值，不能注入额外的事务行。
    let input = format!("start\nverify HEAD {head}\n{command} {full} {oid}\nprepare\ncommit\n");
    let mut cmd = git_command(root);
    cmd.args([
        "--no-replace-objects",
        "-c",
        if cfg!(windows) {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        },
        // 新版 Git 还可通过配置注册钩子，不依赖 hooks 目录。
        "-c",
        "hook.reference-transaction.enabled=false",
        "update-ref",
        "--no-deref",
        "--stdin",
        "-m",
        "CodeNest Tag",
    ]);
    let message = execute(cmd, Some(&input))
        .map_err(|e| format!("本地标签操作未完成，请刷新核对标签或引用锁。{e}"))?;
    // 外部客户端仍可能在事务结束后移动引用。成功后无法确认时提示刷新，不能引导用户重复删除。
    if verify_target(root, name, &full, after).is_err()
        || checked_snapshot(project, expected).is_err()
    {
        return Ok(Some(
            "本地标签操作已执行，但仓库状态已变化或无法复核，请刷新后核对。".into(),
        ));
    }
    Ok((!message.is_empty()).then_some(message))
}

/// 只向用户明确选择的本地完整提交创建轻量标签，允许历史提交，不回退到 HEAD。
pub fn create(
    project: &Path,
    expected: &str,
    name: &str,
    oid: &str,
) -> Result<Option<String>, String> {
    change(project, expected, name, oid, Action::Create)
}

/// 仅删除与确认时原始对象一致的本地标签，不删除对象、同名分支或远端标签。
pub fn delete(
    project: &Path,
    expected: &str,
    name: &str,
    oid: &str,
) -> Result<Option<String>, String> {
    change(project, expected, name, oid, Action::Delete)
}

#[cfg(test)]
#[path = "git_tags_tests.rs"]
mod tests;
