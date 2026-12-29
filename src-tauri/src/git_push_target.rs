//! 只读核对一次显式推送的远端、目标分支和本地跟踪规则。所有查询均在原工作树离线执行。

use super::{
    branches,
    fetch::target,
    tracking::{line, query},
};
use std::{
    hash::{BuildHasher, Hash, Hasher, RandomState},
    path::Path,
    sync::LazyLock,
};

/// 原始地址、凭据配置和重写规则只参与本进程内的复核，不向界面提供可跨进程比较的指纹。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 对远端配置中的地址、命令和组名使用固定提示，禁止拼接配置值或 Git 原始诊断。
const REMOTE: &str = "无法确认唯一的推送远端，请核对远端名称、地址和自定义传输命令。";
/// 只有获取和推送解析到同一地址，才可以用本地跟踪引用代表待推送的仓库。
const ADDRESS: &str = "获取和推送必须使用同一个有效地址，请核对远端地址和重写规则。";
/// 推送只接受能唯一映射回同名跟踪分支的显式获取规则。
const MAPPING: &str = "目标分支没有唯一的同名跟踪引用，请核对远端的获取和排除规则。";
/// 避免把符号引用、保留名称或仅大小写不同的引用当成用户指定的分支。
const REFERENCE: &str = "分支名称无效或引用有歧义，请核对分支和远端跟踪引用。";

/// 隔离仓库的进程内连接参数。包含真实地址和可能敏感的配置，不实现调试输出或序列化。
pub(super) struct Connection {
    /// 仅为本次传输开放的 Git 协议名，来自展开后的实际地址。
    pub protocol: &'static str,
    /// 仅展示协议、主机和端口，文件仓库的路径完全隐藏。
    pub endpoint: String,
    /// 按 Git 配置顺序保留必要的 HTTP、凭据和代理选项，以及唯一的已展开远端地址。
    pub settings: Vec<(String, String)>,
    /// 与目标完整分支名对应的本地跟踪引用，首次发布时允许尚不存在。
    pub reference: String,
    /// 绑定工作树、分支、目标、传输配置和引用映射的进程内版本，执行前需重新计算。
    pub version: String,
    /// 完整预检时分别读取的本地分支和跟踪分支。首次发布要求第二项真正缺失。
    tips: [Option<String>; 2],
    /// 影响推送的有效配置摘要，仅在本次操作存活，避免传输前后反复解析所有映射。
    config: u64,
}

/// 用 Git 解析包含关系，保留重复项、来源和顺序。只核对会影响推送的部分，原始值不进入模型。
pub(super) fn config_version(root: &Path, branch: &str) -> Result<u64, String> {
    let bytes = query(
        root,
        &[
            "config", "--null", "--includes", "--show-origin", "--get-regexp",
            r"^(branch|remote|url|core|credential|http|ssh|protocol|transfer|push|hook|extensions|include|includeif)\.",
        ],
    )?.ok_or(REMOTE)?;
    // --show-origin 与 --null 会将来源及配置项交替输出，每个配置项的首个换行分隔键与值。
    // 只排除其他分支的偏好。键中存在点或非 ASCII 字符时仍按分支全名逐字比较。
    let mut version = VERSIONS.build_hasher();
    let mut fields = bytes.strip_suffix(&[0]).ok_or(REMOTE)?.split(|b| *b == 0);
    while let Some(origin) = fields.next() {
        let item = fields.next().ok_or(REMOTE)?;
        let key = item.split(|b| *b == b'\n').next().ok_or(REMOTE)?;
        if let Some(local) = key.strip_prefix(b"branch.") {
            if local.rsplitn(2, |b| *b == b'.').nth(1) != Some(branch.as_bytes()) {
                continue;
            }
        }
        (origin, item).hash(&mut version);
    }
    Ok(version.finish())
}

impl Connection {
    /// 不接受配置与引用分批读取期间产生的混合状态。
    pub(super) fn points_to(&self, head: &str, previous: Option<&str>) -> bool {
        self.tips[0].as_deref() == Some(head) && self.tips[1].as_deref() == previous
    }

    /// 已经固定传输地址和两端提交之后，只需核对可变输入，无需重新遍历提交图和解析两套 URL。
    /// 引用枚举同时检查别名和大小写冲突，首次发布依然会复核悬空的符号引用。
    pub(super) fn recheck(&self, root: &Path, branch: &str, remote: &str) -> Result<(), String> {
        if self.tips != verify_references(root, branch, remote, &self.reference)?
            || self.config != config_version(root, branch)?
        {
            return Err(REFERENCE.into());
        }
        Ok(())
    }
}

/// 逐层检查引用是否重名或彼此占用父目录。大小写不敏感的文件系统会沿用已存在的目录名，
/// 因此 Team/one 和 team/two 也不能混用；同层的 main 和 main-2 则可以共存。
fn overlaps(left: &str, right: &str) -> bool {
    for (a, b) in left.split('/').zip(right.split('/')) {
        if a != b {
            return a.to_lowercase() == b.to_lowercase();
        }
    }
    true
}

/// Git 的单个星号可以跨越斜杠并匹配空串。先去掉前缀，避免把同一段文字同时算作前缀和后缀。
fn matches_source(pattern: &str, destination: &str) -> bool {
    match pattern.split_once('*') {
        Some((prefix, suffix)) => destination
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.ends_with(suffix)),
        None => pattern == destination,
    }
}

/// 先复用获取预检的命名空间限制，再检查本次具体分支。没有规则时不能借用获取的默认通配映射。
fn verify_mapping(remote: &str, destination: &str, specs: &mut Vec<String>) -> Result<(), String> {
    if specs.is_empty() {
        return Err(MAPPING.into());
    }
    target::scope(remote, specs).map_err(|_| MAPPING)?;
    mapped_branch(destination, specs)
}

/// 获取规则已按远端命名空间整体核对后，逐个检查具体分支是否存在唯一生效的映射。
pub(super) fn mapped_branch(destination: &str, specs: &[String]) -> Result<(), String> {
    let folded = destination.to_lowercase();
    let mut found = false;
    for spec in specs {
        let (negative, source) = match spec.strip_prefix('^') {
            Some(source) => (true, source),
            None => {
                let (source, _) = spec.split_once(':').ok_or(MAPPING)?;
                (false, source.strip_prefix('+').unwrap_or(source))
            }
        };
        if !source.starts_with("refs/heads/") || source.matches('*').count() > 1 {
            return Err(MAPPING.into());
        }
        if matches_source(source, destination) {
            if negative || found {
                return Err(MAPPING.into());
            }
            found = true;
        } else if !negative
            && (overlaps(source, destination) || matches_source(&source.to_lowercase(), &folded))
        {
            return Err(MAPPING.into());
        }
    }
    found.then_some(()).ok_or_else(|| MAPPING.into())
}

/// 检查引用名称及符号关系，不读取提交内容，也不要求本地分支或上游已经存在。
/// 允许正常的远端 HEAD 指向目标，拒绝其他别名或大小写、目录前缀冲突。
pub(super) fn verify_references(
    root: &Path,
    branch: &str,
    remote: &str,
    reference: &str,
) -> Result<[Option<String>; 2], String> {
    let local = format!("refs/heads/{branch}");
    let head = format!("refs/remotes/{remote}/HEAD");
    let names = [local.as_str(), reference];
    let folded = reference.to_lowercase();
    let mut tips = [None, None];
    // 仅给普通前缀加 --ignore-case 仍可能漏掉 refs/Remotes/ 等非标准大小写，使用递归通配匹配。
    let refs = query(
        root,
        &[
            "for-each-ref",
            "--ignore-case",
            "--format=%(refname)%00%(symref)%00%(objectname)",
            "--",
            "refs/heads/**",
            "refs/remotes/**",
        ],
    )?
    .ok_or(REFERENCE)?;
    for row in std::str::from_utf8(&refs).map_err(|_| REFERENCE)?.lines() {
        let (name, record) = row.split_once('\0').ok_or(REFERENCE)?;
        let (alias, oid) = record.split_once('\0').ok_or(REFERENCE)?;
        for (i, expected) in names.iter().enumerate() {
            if name == *expected && alias.is_empty() {
                tips[i] = Some(oid.to_owned());
            } else if overlaps(name, expected) {
                return Err(REFERENCE.into());
            }
        }
        if !alias.is_empty()
            && alias.to_lowercase() == folded
            && (name != head || alias != reference)
        {
            return Err(REFERENCE.into());
        }
    }
    // for-each-ref 会略过目标不存在的符号引用，首次发布前必须再区分悬空别名和真正缺失。
    for (name, tip) in names.into_iter().zip(&tips) {
        if tip.is_none()
            && query(root, &["symbolic-ref", "--quiet", "--no-recurse", name])?.is_some()
        {
            return Err(REFERENCE.into());
        }
    }
    Ok(tips)
}

/// 读取推送独有的限制及影响复核的原始配置。按 NUL 逐项散列，保留重复项、顺序和嵌入的换行。
/// 不把推送偏好、重写规则或远端命令复制给隔离进程，避免它们再次改变目标或扩大写入范围。
fn verify_options(
    root: &Path,
    branch: &str,
    remote: &str,
    version: &mut impl Hasher,
) -> Result<(), String> {
    let values = query(
        root,
        &[
            "config",
            "--null",
            "--get-regexp",
            concat!(
                r"^remote\..+\.(pushurl|push|mirror|receivepack|promisor|fetch)$|^remote\.pushdefault$|",
                r"^branch\..+\.pushremote$|^push\..+$|^url\..+\.(insteadof|pushinsteadof)$|",
                r"^protocol(\..+)?\.allow$|^core\.sshcommand$|^ssh\.variant$|^transfer\.credentialsinurl$"
            ),
        ],
    )?
    .unwrap_or_default();
    let selected = format!("remote.{remote}");
    let branch_key = format!("branch.{branch}.pushremote");
    let namespace = format!("refs/remotes/{remote}");
    let mut push_url = false;
    for row in std::str::from_utf8(&values)
        .map_err(|_| REMOTE)?
        .split_terminator('\0')
    {
        let (key, value) = row.split_once('\n').unwrap_or((row, "true"));
        if key == branch_key || key == "remote.pushdefault" {
            if value != remote {
                return Err("Git 配置指定了其他推送远端，请核对分支和默认推送远端。".into());
            }
        } else if key.starts_with("branch.") {
            continue;
        } else if key.starts_with("remote.") {
            let (owner, field) = key.rsplit_once('.').ok_or(REMOTE)?;
            if owner != selected {
                // 只有 pushurl、没有 url 的远端不会出现在获取列表中，仍可能占用相同的名称。
                if field == "pushurl" && overlaps(owner, &selected) {
                    return Err(REMOTE.into());
                }
                // 获取预检已检查其他远端写入所选命名空间的规则，另排除直接占用父引用的情况。
                if field == "fetch"
                    && value
                        .split_once(':')
                        .is_some_and(|(_, to)| overlaps(&namespace, to))
                {
                    return Err(MAPPING.into());
                }
                continue;
            }
            match field {
                // 同名远端的获取规则已按顺序保存在 specs 中，版本计算直接使用通过验证的那一份。
                "fetch" => continue,
                "pushurl"
                    if push_url || value.is_empty() || value.chars().any(char::is_control) =>
                {
                    return Err(ADDRESS.into())
                }
                "pushurl" => push_url = true,
                "receivepack" => return Err(REMOTE.into()),
                "mirror"
                    if !matches!(
                        value.to_ascii_lowercase().as_str(),
                        "" | "false" | "no" | "off" | "0"
                    ) =>
                {
                    return Err("镜像远端可能更新多个引用，请在终端核对后推送。".into());
                }
                "push" if !value.is_empty() => {
                    return Err("远端配置了自定义推送规则，请在终端核对后推送。".into());
                }
                _ => {}
            }
        }
        row.hash(version);
    }
    Ok(())
}

/// Git 所用的 HTTP 客户端可能对复用连接上没有回执的 POST 重新发送整个请求。
/// 让分支通告和实际写入各用独立连接。用户的认证头、代理和按 URL 清空头部的指令保持原顺序。
fn single_request(settings: &mut Vec<(String, String)>) {
    super::transport::pin_endpoint(settings);
    let original = std::mem::take(settings);
    settings.push(("http.version".into(), "HTTP/1.1".into()));
    settings.push(("http.extraheader".into(), "Connection: close".into()));
    for (key, value) in original {
        if key.starts_with("http.") && key.ends_with(".version") {
            continue;
        }
        if key.starts_with("http.") && key.ends_with(".extraheader") && value.is_empty() {
            // Git 用空值清空之前累积的所有额外请求头，须在同一个作用域补回关闭连接的要求。
            settings.push((key.clone(), value));
            settings.push((key, "Connection: close".into()));
        } else {
            settings.push((key, value));
        }
    }
}

/// 为本地短分支选择完整的 refs/heads/ 目标。允许异名上游和首次发布，调用方另行核对工作树和提交。
/// Git 分别展开获取与推送地址，逐字相同后才保留一个固定地址，防止同一主机下的不同仓库混用。
pub(super) fn select(
    root: &Path,
    branch: &str,
    remote: &str,
    destination: &str,
) -> Result<Connection, String> {
    let short = destination.strip_prefix("refs/heads/").ok_or(REFERENCE)?;
    branches::validate_name(root, branch).map_err(|_| REFERENCE)?;
    if short != branch {
        branches::validate_name(root, short).map_err(|_| REFERENCE)?;
    }
    if remote.eq_ignore_ascii_case("HEAD")
        || remote == "@"
        || short.to_ascii_lowercase().starts_with("head/")
    {
        return Err(REFERENCE.into());
    }
    let config = config_version(root, branch)?;
    target::validate_name(root, remote).map_err(|_| REMOTE)?;
    let (original, mut specs) = target::settings(root, remote).map_err(|_| REMOTE)?;
    verify_mapping(remote, destination, &mut specs)?;
    let reference = format!("refs/remotes/{remote}/{short}");
    let mut version = VERSIONS.build_hasher();
    verify_options(root, branch, remote, &mut version)?;
    let fetch = line(root, &["remote", "get-url", "--all", "--", remote])?.ok_or(ADDRESS)?;
    let push = line(
        root,
        &["remote", "get-url", "--push", "--all", "--", remote],
    )?
    .ok_or(ADDRESS)?;
    if push != fetch || push.starts_with('-') {
        return Err(ADDRESS.into());
    }
    // HTTP URL 解析器会把多余的斜杠或反斜杠归一化，可能将私有路径的首段误显示为主机名。
    if let Some(("http" | "https", rest)) = push.split_once("://") {
        if rest.starts_with('/') || rest.contains('\\') {
            return Err(ADDRESS.into());
        }
        if tauri::Url::parse(&push)
            .map_err(|_| ADDRESS)?
            .password()
            .is_some()
        {
            return Err("请先从 HTTP 地址中移除密码或令牌，改用本机 Git 凭据管理器。".into());
        }
    }
    let (protocol, endpoint) = target::endpoint(&push)?;
    let mut settings = target::connection(root, remote, protocol, &push)
        .map_err(|_| "无法使用当前传输配置推送，请核对协议策略、SSH 客户端和部分克隆设置。")?;
    if matches!(protocol, "http" | "https") {
        single_request(&mut settings);
    }
    let tips = verify_references(root, branch, remote, &reference)?;
    (root, branch, remote, destination, config, &tips).hash(&mut version);
    (original, specs, &settings).hash(&mut version);
    Ok(Connection {
        protocol,
        endpoint,
        settings,
        reference,
        tips,
        config,
        version: format!("{:016x}", version.finish()),
    })
}

#[cfg(test)]
#[path = "git_push_target_tests.rs"]
mod tests;
