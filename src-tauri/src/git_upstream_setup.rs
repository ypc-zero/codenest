//! 首次发布后的本地上游配置。调用方负责核对远端映射、创建同名跟踪引用并持有仓库写入锁。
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

/// 仅用于配置事务的本地快照。跟踪引用由调用方在确认后创建，不得参与预览版本。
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

/// 分支复用工作台短名规则，远端只验证名称安全性。实际远端是否存在及其映射由发布流程确认。
fn validate(root: &Path, branch: &str, remote: &str, head: &str) -> Result<(), String> {
    validate_oid(head)?;
    if branch.contains("@{")
        || branch.chars().any(char::is_control)
        || remote.is_empty()
        || remote.starts_with('-')
        || remote.starts_with("refs/")
        || remote.chars().any(|c| c.is_control() || c.is_whitespace())
        || branches::validate_name(root, branch).is_err()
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

/// HEAD 必须直接指向指定的本地分支。完整引用名、对象类型和空的 symref 字段都要逐字匹配，
/// 防止同名前缀、符号别名、标签或恰好指向同一提交的其他分支通过检查。
fn check_refs(root: &Path, branch: &str, remote: Option<&str>, head: &str) -> Result<(), String> {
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
    let target;
    if let Some(remote) = remote {
        target = format!("refs/remotes/{remote}/{branch}");
        args.push(&target);
        expected.push_str(&format!("{target}\0{head}\0commit\0\0 \n"));
    }
    if tracking::query(root, &args)?.as_deref() != Some(expected.as_bytes()) {
        return Err("本地分支或同名跟踪引用未直接指向已确认的提交，请刷新后核对。".into());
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

/// 只读检查首次发布是否能够建立跟踪。此时跟踪引用可以尚不存在，既不解析它也不接触远端。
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
    check_refs(root, branch, None, head)?;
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

/// 在调用方已持有的仓库写锁内执行。公共配置锁覆盖草稿生成与最后一次检查，整对配置原子生效。
/// 分支名只从同一参数派生，外部无法指定不同的合并目标，检查失败不修改任何引用或原有配置。
pub(super) fn install(
    root: &Path,
    branch: &str,
    remote: &str,
    head: &str,
    token: &str,
) -> Result<(), String> {
    validate(root, branch, remote, head)?;
    let snapshot = Snapshot::read(root, branch, remote, head)?;
    if token != snapshot.token {
        return Err(CHANGED.into());
    }
    let edit = ConfigLock::create(&snapshot.location, &snapshot.config)?;
    let source = format!("refs/heads/{branch}");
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
    check_refs(root, branch, Some(remote), head)?;
    edit.install(&snapshot.config, &draft)?;

    // 外部配置不受公共锁保护。写入后若有并发覆盖，只报告需核对，绝不以旧配置回滚并发写入。
    if settings(&current.location, branch).ok().as_deref() != Some(pair.as_bytes()) {
        return Err("跟踪配置已写入，但无法确认实际生效值，请刷新并核对配置来源。".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "git_upstream_setup_tests.rs"]
mod tests;
