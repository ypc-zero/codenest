//! 首次发布或关联已有远端分支时的本地上游配置。调用方负责核对远端映射并持有仓库写入锁。
//! 本模块只读取本地提交和引用，唯一写入目标为公共配置文件。

use super::{
    branches,
    config::{quote, ConfigFile, ConfigLock, Location, LOCKED},
    git_command, is_link, run, tracking, validate_oid, METADATA_LIMIT,
};
use std::{
    fs,
    hash::{BuildHasher, Hash, Hasher, RandomState},
    io,
    path::Path,
    sync::LazyLock,
};

/// 确认与安装之间任何目标变化均需停止，避免把旧确认用于新项目或新提交。
const CHANGED: &str = "工作树、分支、提交或仓库配置已变化，请刷新后核对跟踪设置。";
/// 只有两项均未设置的分支才能首次建立跟踪，不能覆盖空值、重复项或外部定义。
const CONFLICT: &str = "当前分支已有远端或合并目标配置，请先核对现有跟踪设置。";
/// 读取错误可能包含地址、配置值或真实路径，不能透传任意 Git 诊断。
const CONFIG_ERROR: &str = "无法安全核对 Git 跟踪配置，原配置已保留。";
/// 只在当前进程存活期间稳定，避免把配置内容或可跨进程比较的固定摘要交给调用方。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// 仅用于配置事务的本地快照。首次发布时跟踪引用尚未创建，关联已有分支时由业务确认单独绑定目标。
struct Snapshot {
    /// 工作树、专属管理目录及本次实际写入的公共目录。
    location: Location,
    /// 原始配置和权限，只保留在此次调用的内存中。
    config: ConfigFile,
    /// 同时绑定工作树、原配置、分支、远端和完整提交的确认版本。
    token: String,
}

impl Snapshot {
    /// 预览和传输前后都尊重其他 Git 客户端的配置锁。即使锁指向悬空链接也不能接管。
    fn unlocked(&self) -> Result<(), String> {
        match fs::symlink_metadata(self.location.common.join("config.lock")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            _ => Err(LOCKED.into()),
        }
    }

    /// 严格从调用方给出的 Git 根目录重新发现仓库，拒绝退回到父仓库或经链接重定向。
    fn read(root: &Path, branch: &str, remote: &str, head: &str) -> Result<Self, String> {
        let location = Location::discover(root).map_err(|_| CHANGED)?;
        if location.root != root
            || is_link(&fs::symlink_metadata(root.join(".git")).map_err(|_| CHANGED)?)
        {
            return Err(CHANGED.into());
        }
        let mut version = VERSIONS.build_hasher();
        (branch, remote, head).hash(&mut version);
        let config = location.config(&mut version)?;
        config.writable()?;
        let token = format!("upstream-{:016x}", version.finish());
        Ok(Self {
            location,
            config,
            token,
        })
    }
}

/// 两端分支均使用工作台的字面短名规则，提前拒绝 Git 动态展开语法和控制字符。
fn valid_branch(root: &Path, name: &str) -> bool {
    !name.contains("@{")
        && !name.chars().any(char::is_control)
        && branches::validate_name(root, name).is_ok()
}

/// 远端只验证名称安全性，实际远端是否存在及其映射由调用方确认。
fn validate(root: &Path, branch: &str, remote: &str, head: &str) -> Result<(), String> {
    validate_oid(head)?;
    if remote.is_empty()
        || remote.starts_with('-')
        || remote == "@"
        || remote.eq_ignore_ascii_case("HEAD")
        || remote
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("refs/"))
        || remote.chars().any(|c| c.is_control() || c.is_whitespace())
        || !valid_branch(root, branch)
        || tracking::query(
            root,
            &["check-ref-format", &format!("refs/remotes/{remote}")],
        )?
        .is_none()
    {
        return Err("分支或远端名称无效，请重新核对。".into());
    }
    Ok(())
}

/// HEAD 必须直接指向指定的本地分支。安装时还要逐字核对跟踪引用全名和它自己的完整提交标识。
/// 两端都只接受直接指向提交的引用，防止同名前缀、符号别名或可剥离为提交的标签通过检查。
fn check_refs(
    root: &Path,
    branch: &str,
    head: &str,
    upstream: Option<(&str, &str)>,
) -> Result<(), String> {
    let local = format!("refs/heads/{branch}");
    if tracking::line(root, &["symbolic-ref", "--quiet", "--no-recurse", "HEAD"])?.as_deref()
        != Some(&local)
    {
        return Err(CHANGED.into());
    }
    let mut args = vec![
        "for-each-ref",
        "--sort=refname",
        "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)%00%(HEAD)",
        "--",
        &local,
    ];
    // 再次用同一次引用枚举中的 HEAD 标记确认当前分支，防止两条查询之间发生切换。
    let mut expected = format!("{local}\0{head}\0commit\0\0*\n");
    if let Some((reference, target)) = upstream {
        args.push(reference);
        expected.push_str(&format!("{reference}\0{target}\0commit\0\0 \n"));
    }
    if tracking::query(root, &args)?.as_deref() != Some(expected.as_bytes()) {
        return Err("本地分支或跟踪引用未直接指向已确认的提交，请刷新后核对。".into());
    }
    Ok(())
}

/// 在同一次 Git 查询中核对两个键，覆盖系统、全局、公共、条件包含和工作树专属配置。
/// 正则只用常量，分支名按原始字节精确比较。空值、无值或重复定义都保留各自的记录边界。
fn settings(location: &Location, branch: &str) -> Result<Vec<u8>, String> {
    let mut cmd = git_command(&location.root);
    #[cfg(test)]
    tests::isolate_sources(&mut cmd, &location.common);
    cmd.args([
        "config",
        "--includes",
        "--null",
        "--get-regexp",
        r"^branch\..+\.(remote|merge)$",
    ]);
    let output = run(cmd, METADATA_LIMIT).map_err(|_| CONFIG_ERROR)?;
    if !output.stderr.is_empty() || output.stdout.len() > METADATA_LIMIT {
        return Err(CONFIG_ERROR.into());
    }
    if output.status.code() == Some(1) && output.stdout.is_empty() {
        return Ok(Vec::new());
    }
    if !output.status.success() || !output.stdout.ends_with(&[0]) {
        return Err(CONFIG_ERROR.into());
    }
    let remote = format!("branch.{branch}.remote");
    let merge = format!("branch.{branch}.merge");
    let mut matched = Vec::new();
    for entry in output.stdout.split(|b| *b == 0) {
        let key = entry.split(|b| *b == b'\n').next().ok_or(CONFIG_ERROR)?;
        if key == remote.as_bytes() || key == merge.as_bytes() {
            matched.extend_from_slice(entry);
            matched.push(0);
        }
    }
    Ok(matched)
}

/// 不能由 Git 展示的上游为空推断没有残缺配置。
fn require_empty(location: &Location, branch: &str) -> Result<(), String> {
    if !settings(location, branch)?.is_empty() {
        return Err(CONFLICT.into());
    }
    Ok(())
}

/// 仅比较目标文件中的直接定义，保持原始字节和顺序，包含指令所指文件从不作为写入目标。
fn direct_entries(root: &Path, file: &Path) -> Result<Vec<u8>, String> {
    let mut cmd = git_command(root);
    cmd.args(["config", "--file"])
        .arg(file)
        .args(["--no-includes", "--null", "--list"]);
    let result = run(cmd, METADATA_LIMIT).map_err(|_| CONFIG_ERROR)?;
    if result.status.success() && result.stderr.is_empty() && result.stdout.len() <= METADATA_LIMIT
    {
        Ok(result.stdout)
    } else {
        Err(CONFIG_ERROR.into())
    }
}

/// 只读检查当前分支是否允许建立跟踪。此时跟踪引用可以尚不存在，既不解析它也不接触远端。
pub(super) fn inspect(
    root: &Path,
    branch: &str,
    remote: &str,
    head: &str,
) -> Result<String, String> {
    validate(root, branch, remote, head)?;
    let snapshot = Snapshot::read(root, branch, remote, head)?;
    snapshot.unlocked()?;
    require_empty(&snapshot.location, branch)?;
    check_refs(root, branch, head, None)?;
    Ok(snapshot.token)
}

/// 传输前后快速复核配置文件本身和锁。调用方同时核对有效配置来源、分支和引用。
pub(super) fn recheck(
    root: &Path,
    branch: &str,
    remote: &str,
    head: &str,
    token: &str,
) -> Result<(), String> {
    let snapshot = Snapshot::read(root, branch, remote, head)?;
    if snapshot.token != token {
        return Err(CHANGED.into());
    }
    snapshot.unlocked()
}

/// 仅供首次发布使用。调用方已创建跟踪引用，目标必须与本地分支同名且指向同一提交。
pub(super) fn install(
    root: &Path,
    branch: &str,
    remote: &str,
    head: &str,
    token: &str,
) -> Result<(), String> {
    // 首次发布由外层统一提示「已发布，需核对上游」，这里只在确认配置生效后继续读回。
    match install_existing(root, branch, remote, head, branch, head, token)? {
        Some(warning) => Err(warning),
        None => Ok(()),
    }
}

/// 在调用方持有仓库写锁时，关联已存在的远端跟踪引用。两端短名和完整提交可以各不相同。
/// token 沿用 inspect 的本地配置版本，调用方另行绑定并复核 remote_branch、target 和地址映射。
/// 公共配置锁覆盖草稿生成与最后一次检查，整对配置原子生效，事务本身不创建或移动引用。
/// 锁文件成功安装后只返回可选的核对提示，工作台不能把已经保存的设置误当作写入失败。
pub(super) fn install_existing(
    root: &Path,
    branch: &str,
    remote: &str,
    head: &str,
    remote_branch: &str,
    target: &str,
    token: &str,
) -> Result<Option<String>, String> {
    validate(root, branch, remote, head)?;
    validate_oid(target)?;
    // 短名规则已拒绝 HEAD 本身。与推送预检一致，额外保留远端根下的 HEAD/ 前缀。
    if remote_branch
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("HEAD/"))
        || (remote_branch != branch && !valid_branch(root, remote_branch))
    {
        return Err("远端分支名称无效，请重新核对。".into());
    }
    let snapshot = Snapshot::read(root, branch, remote, head)?;
    if token != snapshot.token {
        return Err(CHANGED.into());
    }
    let edit = ConfigLock::create(&snapshot.location, &snapshot.config)?;
    let source = format!("refs/heads/{remote_branch}");
    let reference = format!("refs/remotes/{remote}/{remote_branch}");
    let upstream = Some((reference.as_str(), target));
    let section = format!(
        "[branch \"{}\"]\n\tremote = \"{}\"\n\tmerge = \"{}\"\n",
        quote(branch),
        quote(remote),
        quote(&source)
    );
    let draft = edit.append(snapshot.config.bytes.clone(), &section)?;
    // 核对全部直接定义，避免文件末尾的续行吞掉新节或改变上一项配置的含义。
    let mut expected = if snapshot.config.bytes.is_empty() {
        Vec::new()
    } else {
        direct_entries(root, &snapshot.location.common.join("config"))?
    };
    let pair = format!("branch.{branch}.remote\n{remote}\0branch.{branch}.merge\n{source}\0");
    expected.extend_from_slice(pair.as_bytes());
    edit.verify_owner()?;
    if direct_entries(root, &edit.path)? != expected {
        return Err(CONFIG_ERROR.into());
    }
    let current = Snapshot::read(root, branch, remote, head)?;
    if current.token != token || current.location != snapshot.location {
        return Err(CHANGED.into());
    }
    require_empty(&current.location, branch)?;
    check_refs(root, branch, head, upstream)?;
    edit.install(&snapshot.config, &draft)?;
    Ok(saved_warning(
        &current.location,
        branch,
        head,
        upstream,
        &pair,
    ))
}

/// 外部配置和引用不受公共配置锁保护。检查失败时保留并发编辑，提示核对而不自动重试或回滚。
fn saved_warning(
    location: &Location,
    branch: &str,
    head: &str,
    upstream: Option<(&str, &str)>,
    pair: &str,
) -> Option<String> {
    (settings(location, branch).ok().as_deref() != Some(pair.as_bytes())
        || check_refs(&location.root, branch, head, upstream).is_err())
    .then(|| "跟踪配置已写入，但无法确认实际生效值或分支位置，请刷新后核对。".to_owned())
}

#[cfg(test)]
#[path = "git_upstream_setup_tests.rs"]
mod tests;
