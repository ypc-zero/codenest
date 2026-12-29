//! Fetch 预检。通过 Git 读取生效配置，连接地址只在原生进程内参与协议判断与版本核对。

use crate::git::{
    tracking::{query, remote_names},
    write::{checked_snapshot, git_directory},
    Worktree,
};
use serde::Serialize;
use std::{
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    sync::LazyLock,
};

/// 配置、工作树和暂存区任意一项变化都必须由用户重新核对。
pub(super) const CHANGED: &str = "工作树或远端配置已变化，请刷新并重新核对获取目标。";
/// 拒绝会更新本地分支、标签、其他远端或无法确定写入范围的映射。
const MAPPING: &str = "获取规则超出所选远端的同名跟踪分支范围，请在终端核对 Git 配置。";
/// 地址只用于识别传输类型，异常时也不能把配置值拼入诊断。
const ADDRESS: &str = "无法确认远端地址，请检查是否为单个 HTTP、HTTPS、SSH、Git 或文件地址。";
/// 使用进程内随机种子比较两次预检，避免把地址或固定的凭据指纹发往 WebView。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// 界面可以显示的目标说明。只给出已选名称、工作树、脱敏主机和确定的写入范围。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchPreview {
    /// 工作树目录。多个项目可以指向同一目录，不使用项目别名判断仓库。
    pub root: String,
    /// 在 Git 配置中核实过、带有实际地址的远端名。
    pub remote: String,
    /// 过滤用户信息、仓库路径、查询串和片段后的连接说明。
    pub endpoint: String,
    /// 明确标识全分支或配置中限定的目标分支。
    pub scope: String,
    /// 只在本次程序运行中有效的版本标记，提交时重新计算。
    pub token: String,
}

/// 本机执行需要的额外信息。与可序列化的确认内容分离，永远不从 IPC 接收命令参数。
pub(super) struct Target {
    /// 传给预览或用于和用户确认的版本比对。
    pub view: FetchPreview,
    /// 执行 Git 的工作目录。
    pub root: PathBuf,
    /// 共享跟踪分支的工作树按此真实目录互斥。
    pub common: PathBuf,
    /// 只为本次命令开放的单一 Git 协议。
    pub protocol: &'static str,
    /// 仅保存本次传输需要的生效配置，含 Git 已完成地址重写的单一目标。不可序列化或写入磁盘。
    pub connection: Vec<(String, String)>,
    /// 验证过源、目标和排除项的显式映射，传给 fetch 时关闭自动补充映射。
    pub specs: Vec<String>,
}

/// 验证预检和执行阶段找到的确实是同一棵工作树和同一个公共 Git 目录。
pub(super) fn locate(project: &Path) -> Result<(PathBuf, PathBuf), String> {
    let root = Worktree::find_root(project).map_err(|_| CHANGED)?;
    let common = git_directory(&root, "--git-common-dir")
        .map_err(|_| CHANGED)?
        .canonicalize()
        .map_err(|_| CHANGED)?;
    Ok((root, common))
}

/// 文件地址可能包含共享盘、用户名或私有目录，不能尝试访问路径，也不展示路径片段。
fn file_endpoint() -> (&'static str, String) {
    ("file", "文件仓库（路径已隐藏）".into())
}

/// 识别 Git 接受的常见地址。只从解析过的主机名生成说明，不截取 URL 中的原始文本。
pub(in crate::git) fn endpoint(address: &str) -> Result<(&'static str, String), String> {
    if address.is_empty() || address.trim() != address || address.chars().any(char::is_control) {
        return Err(ADDRESS.into());
    }
    let Some((prefix, tail)) = address.split_once(':') else {
        return Ok(file_endpoint());
    };
    // Git for Windows 支持盘符路径、UNC 路径和含空格的相对目录。
    if prefix.contains(['/', '\\'])
        || (prefix.len() == 1
            && prefix.as_bytes()[0].is_ascii_alphabetic()
            && tail.starts_with(['/', '\\']))
    {
        return Ok(file_endpoint());
    }
    let (protocol, url) = if tail.starts_with("//") {
        let scheme = match prefix {
            "http" => "http",
            "https" => "https",
            "ssh" => "ssh",
            "git" => "git",
            "file" => return Ok(file_endpoint()),
            _ => return Err(ADDRESS.into()),
        };
        (scheme, tauri::Url::parse(address))
    } else {
        // scp 简写只允许一个非空主机和一个非空路径，拒绝 helper:: 参数和选项。
        let host = prefix.rsplit('@').next().ok_or(ADDRESS)?;
        if tail.is_empty()
            || tail.starts_with(':')
            || host.is_empty()
            || host.starts_with('-')
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(ADDRESS.into());
        }
        ("ssh", tauri::Url::parse(&format!("ssh://{host}/")))
    };
    let url = url.map_err(|_| ADDRESS)?;
    let host = url
        .host_str()
        .filter(|host| {
            !host.is_empty()
                && !host.starts_with('-')
                && host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".:_-[]".contains(&c))
        })
        .ok_or(ADDRESS)?;
    let port = url.port().map(|n| format!(":{n}")).unwrap_or_default();
    Ok((
        protocol,
        format!("{} · {host}{port}", protocol.to_ascii_uppercase()),
    ))
}

/// 每条正向规则只允许 refs/heads/X 到 refs/remotes/所选远端/X，保留单分支克隆和排除规则。
/// 没有显式映射时也使用受限目标。不能让 Git 根据用户配置追加标签或其他命名空间。
pub(in crate::git) fn scope(remote: &str, specs: &mut Vec<String>) -> Result<String, String> {
    let prefix = format!("refs/remotes/{remote}/");
    if specs.is_empty() {
        specs.push(format!("+refs/heads/*:{prefix}*"));
    }
    let mut positives = 0;
    let mut first = "";
    for spec in specs.iter() {
        if spec.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(MAPPING.into());
        }
        if let Some(exclusion) = spec.strip_prefix("^refs/heads/") {
            if exclusion.is_empty() || exclusion.contains(':') {
                return Err(MAPPING.into());
            }
            continue;
        }
        let (from, to) = spec
            .trim_start_matches('+')
            .split_once(':')
            .ok_or(MAPPING)?;
        let branch = from.strip_prefix("refs/heads/").ok_or(MAPPING)?;
        if branch.is_empty()
            || branch.eq_ignore_ascii_case("HEAD")
            || branch.contains("..")
            || branch.contains('\\')
            || branch.starts_with('/')
            || branch.contains("//")
            || to.strip_prefix(&prefix) != Some(branch)
        {
            return Err(MAPPING.into());
        }
        positives += 1;
        first = branch;
    }
    if positives == 0 {
        return Err(MAPPING.into());
    }
    if specs.len() == 1 {
        if first == "*" {
            return Ok(format!("{remote} 下的全部跟踪分支"));
        }
        return Ok(format!("{remote}/{first}"));
    }
    Ok(format!("{remote} 下按配置限定的跟踪分支"))
}

/// 名称必须与配置完全一致。斜杠分层或仅大小写不同的两个远端不能共用引用前缀。
pub(in crate::git) fn validate_name(root: &Path, remote: &str) -> Result<(), String> {
    let names = remote_names(root)?;
    if !names.iter().any(|name| name == remote) {
        return Err("所选远端不存在或名称无效，请重新核对。".into());
    }
    let selected = format!("{remote}/").to_lowercase();
    if names.iter().any(|name| {
        let other = format!("{name}/").to_lowercase();
        name != remote && (other.starts_with(&selected) || selected.starts_with(&other))
    }) {
        return Err("远端名称对应的跟踪引用范围重叠，请在终端核对后再获取。".into());
    }
    Ok(())
}

/// 其他远端即使名称无关，也可能把同一个跟踪引用当作自己的目标。
/// 通配符之前的前缀不足以划清边界时先拒绝，由用户在终端核对实际映射。
fn overlaps(remote: &str, rule: &str) -> bool {
    let Some((_, destination)) = rule.split_once(':') else {
        return false;
    };
    let selected = format!("refs/remotes/{remote}/").to_lowercase();
    let destination = destination.to_lowercase();
    match destination.split_once('*') {
        Some((prefix, _)) => prefix.starts_with(&selected) || selected.starts_with(prefix),
        None => destination.starts_with(&selected),
    }
}

/// 只读取影响目标与获取范围的配置。NUL 是记录边界，嵌入的换行不能伪造下一项。
pub(in crate::git) fn settings(root: &Path, remote: &str) -> Result<(String, Vec<String>), String> {
    let values = query(
        root,
        &[
            "config",
            "--null",
            "--get-regexp",
            r"^remote\..+\.(url|fetch|vcs|uploadpack)$|^remotes\..+$",
        ],
    )?
    .ok_or(CHANGED)?;
    let text = std::str::from_utf8(&values).map_err(|_| ADDRESS)?;
    let group = format!("remotes.{}", remote.to_ascii_lowercase());
    let prefix = format!("remote.{remote}.");
    let mut original = None;
    let mut specs = Vec::new();
    for row in text.split_terminator('\0') {
        let (key, value) = row.split_once('\n').unwrap_or((row, ""));
        if key == group {
            return Err("此名称也用于一组远端，无法单独获取。".into());
        }
        if key.ends_with(".fetch") && key != format!("{prefix}fetch") && overlaps(remote, value) {
            return Err("另一个远端使用了相同的跟踪引用，请先核对获取规则。".into());
        }
        match key.strip_prefix(&prefix) {
            Some("url")
                if original.is_none()
                    && !value.is_empty()
                    && !value.chars().any(char::is_control) =>
            {
                original = Some(value.to_owned());
            }
            Some("url") => return Err(ADDRESS.into()),
            Some("fetch") => specs.push(value.to_owned()),
            Some("vcs" | "uploadpack") => {
                return Err("该远端使用自定义传输命令，请在终端中获取。".into())
            }
            _ => {}
        }
    }
    Ok((original.ok_or(ADDRESS)?, specs))
}

/// 临时仓库不读取原配置文件，只复用已核对的 HTTP 和凭据参数。
/// 不复制 url.*.insteadOf、其他远端、包含指令或钩子，防止启动时再次改写已确认的目标。
pub(in crate::git) fn connection(
    root: &Path,
    remote: &str,
    protocol: &str,
    address: &str,
) -> Result<Vec<(String, String)>, String> {
    let values = query(root, &[
        "config", "--null", "--get-regexp",
        r"^(credential|http)\..+|^remote\..+\.(proxy|proxyauthmethod|promisor)$|^core\.sshcommand$|^ssh\.variant$|^protocol(\..+)?\.allow$",
    ])?.unwrap_or_default();
    connection_settings(&values, remote, protocol, address)
}

/// 已有工作树从本机仓库读取，首次克隆只从目标位置适用的系统和用户配置读取。
/// 仅挑选指定协议与远端需要的设置，避免继承额外的 URL 重写和钩子。
pub(in crate::git) fn connection_settings(
    values: &[u8],
    remote: &str,
    protocol: &str,
    address: &str,
) -> Result<Vec<(String, String)>, String> {
    let text = std::str::from_utf8(values).map_err(|_| ADDRESS)?;
    let mut options = Vec::new();
    let mut fallback = None;
    let mut allowed = None;
    let policy = format!("protocol.{protocol}.allow");
    let prefix = format!("remote.{remote}.");
    for row in text.split_terminator('\0') {
        let (key, value) = row.split_once('\n').unwrap_or((row, "true"));
        if key == "protocol.allow" {
            fallback = Some(value);
        } else if key == policy {
            allowed = Some(value);
        } else if protocol == "ssh"
            && ((key == "core.sshcommand" && !value.is_empty())
                || (key == "ssh.variant" && !matches!(value, "ssh" | "auto")))
        {
            return Err(
                "当前仓库使用自定义 SSH 命令或客户端，请在终端中获取以沿用密钥设置。".into(),
            );
        } else if key.strip_prefix(&prefix) == Some("promisor")
            && !matches!(value, "false" | "no" | "0")
        {
            return Err("此远端用于部分克隆，请在终端获取以保留原有对象过滤规则。".into());
        } else if matches!(protocol, "http" | "https")
            && (key.starts_with("http.")
                || key.starts_with("credential.")
                || matches!(key.strip_prefix(&prefix), Some("proxy" | "proxyauthmethod")))
        {
            options.push((key.to_owned(), value.to_owned()));
        }
    }
    if allowed
        .or(fallback)
        .is_some_and(|v| !v.eq_ignore_ascii_case("always") && !v.eq_ignore_ascii_case("user"))
    {
        return Err("本机 Git 配置不允许此传输协议，请在终端核对设置。".into());
    }
    options.push((format!("{prefix}url"), address.to_owned()));
    Ok(options)
}

/// 预检和真正执行共用这条路径。地址经 Git 展开 insteadOf 后再判断协议，原值与有效值都参与版本核对。
pub(super) fn inspect(project: &Path, remote: &str, expected: &str) -> Result<Target, String> {
    let (root, common) = locate(project)?;
    checked_snapshot(&root, expected).map_err(|_| CHANGED)?;
    validate_name(&root, remote)?;
    let (original, mut specs) = settings(&root, remote)?;
    let resolved = query(&root, &["remote", "get-url", "--all", "--", remote])?.ok_or(ADDRESS)?;
    let address = std::str::from_utf8(&resolved)
        .map_err(|_| ADDRESS)?
        .strip_suffix('\n')
        .ok_or(ADDRESS)?;
    let address = address.strip_suffix('\r').unwrap_or(address);
    let (protocol, endpoint) = endpoint(address)?;
    let connection = connection(&root, remote, protocol, address)?;
    let version = VERSIONS.hash_one((
        &root,
        &common,
        expected,
        remote,
        &original,
        &connection,
        &specs,
    ));
    let view = FetchPreview {
        root: root.display().to_string(),
        remote: remote.to_owned(),
        endpoint,
        scope: scope(remote, &mut specs)?,
        token: format!("{version:016x}"),
    };
    Ok(Target {
        view,
        root,
        common,
        protocol,
        connection,
        specs,
    })
}
