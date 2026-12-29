//! 克隆来源的本地预检。远端只做语法校验，本机只定位目录，仓库身份由调用方另行核对。

use super::fetch::target;
use std::{
    net::{Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
};

/// 解析失败时只提示允许的形式，避免把原地址、用户信息或解析器的诊断带到界面。
const ADDRESS: &str = "请使用 HTTP、HTTPS、SSH 地址或本机仓库绝对路径。仅 SSH 可带用户名，地址不能含口令、查询或片段。";
/// 目录检查的所有错误使用同一说明，防止系统错误附带真实路径。
const LOCAL: &str = "请选择已存在、可访问的本机仓库目录，不支持共享路径、设备路径或目录联接。";
/// 推荐名无效或可能含有敏感信息时，不再尝试从上级目录或主机名推断项目名。
const DEFAULT_FOLDER: &str = "新仓库";

/// 仅供 Git 模块使用的来源。真实地址和本机路径均可能包含私有信息，不实现调试输出或序列化。
pub(super) struct Source {
    /// 直接作为一个 Git 参数传入的地址。远端保留原始转义和 SSH 简写的相对路径语义。
    pub address: String,
    /// Git 实际使用的传输协议，仅为 http、https、ssh 或 file。
    pub protocol: &'static str,
    /// 沿用获取预览的脱敏说明，仅包含协议和主机端口，或本机文件仓库提示。
    pub endpoint: String,
    /// 经过 Windows 单级名称校验的推荐值，用户另选名称时仍须重新校验。
    pub suggested: String,
    /// 本机来源的规范绝对目录，供调用方继续核对工作树或裸仓库。所有远端均为空。
    pub local: Option<PathBuf>,
}

/// 控制符、不可见分隔符和双向格式控制可能隐藏路径边界或改变用户看到的扩展名。
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}' | '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}'
        )
}

/// Windows 会在第一个点之前识别设备名，扩展名和设备名后的空格均不能解除保留。
fn device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| matches!(n.as_bytes(), [b'0'..=b'9']) || matches!(n, "¹" | "²" | "³"))
}

/// 只接受一个原样可用的 Windows 文件夹名，禁止盘符、备用数据流、路径分隔符和 Git 管理目录别名。
/// 单个 NTFS 名称上限按 UTF-16 代码单元计算，此处不拼接或访问目标父目录。
pub(super) fn validate_folder(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.trim() != name
        || name.ends_with('.')
        || name.encode_utf16().count() > 255
        || name.chars().any(hidden)
        || name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
        || name.eq_ignore_ascii_case(".git")
        || name.eq_ignore_ascii_case("git~1")
        || device_name(name)
    {
        return Err("请输入有效的单级文件夹名，避开保留名、特殊字符、首尾空白和末尾的点。".into());
    }
    Ok(())
}

/// 检查已转为小写的文本中是否存在常见令牌前缀。主机、SSH 用户、解码后的路径和目录推荐值共用。
fn token_marker(lower: &str) -> bool {
    [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "gldt-",
        "glrt-",
        "sk-proj-",
        "xoxb-",
        "xoxp-",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// 仅用于推荐名脱敏。额外识别密钥字段、邮箱和长串不透明标识，不限制用户手填的合法名称。
fn sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.contains(['@', '='])
        || token_marker(&lower)
        || lower.starts_with("sk-")
        || (lower.starts_with("eyj") && lower.matches('.').count() == 2)
        || [
            "token",
            "secret",
            "password",
            "passwd",
            "credential",
            "bearer",
            "oauth",
            "api_key",
            "api-key",
            "apikey",
            "accesskey",
            "access_key",
            "access-key",
            "private_key",
            "private-key",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        || name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| {
                part.len() >= 32
                    || (part.len() >= 16 && part.bytes().all(|b| b.is_ascii_hexdigit()))
            })
}

/// 仅读取末级名称，最多去掉一次不区分大小写的 .git 后缀，不能把不合规的名称修剪成其他目标。
fn suggest(last: &str) -> String {
    let name = last
        .rsplit_once('.')
        .filter(|(_, suffix)| suffix.eq_ignore_ascii_case("git"))
        .map_or(last, |(stem, _)| stem);
    if validate_folder(name).is_ok() && !sensitive(name) {
        name.into()
    } else {
        DEFAULT_FOLDER.into()
    }
}

/// 在任何目录访问之前排除 UNC、设备前缀和映射网络盘。逐级检查重新解析点，避免经由联接访问共享目录。
#[cfg(windows)]
fn check_disk(path: &Path) -> Result<(), String> {
    use std::path::{Component, Prefix};
    use windows_sys::Win32::{
        Storage::FileSystem::GetDriveTypeW,
        System::WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    };

    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return Err(LOCAL.into());
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Err(LOCAL.into());
    };
    let root = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
    // 安全性：这里仅传入栈上以 NUL 结尾的盘符根路径，调用期间数组始终有效。
    if !matches!(
        unsafe { GetDriveTypeW(root.as_ptr()) },
        DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_CDROM | DRIVE_RAMDISK
    ) {
        return Err(LOCAL.into());
    }
    let mut current = PathBuf::from(prefix.as_os_str());
    for part in parts {
        current.push(part);
        if let Component::Normal(value) = part {
            let name = value.to_str().ok_or(LOCAL)?;
            if name.contains(':') || name.ends_with([' ', '.']) || device_name(name) {
                return Err(LOCAL.into());
            }
            let metadata = current.symlink_metadata().map_err(|_| LOCAL)?;
            if !metadata.is_dir() || super::is_link(&metadata) {
                return Err(LOCAL.into());
            }
        }
    }
    Ok(())
}

/// 本机只接受绝对目录。沿用项目的路径规范化逻辑，移除 Windows 扩展前缀，并复查规范结果仍为本机路径。
fn local_source(input: &str) -> Result<Source, String> {
    if input.starts_with("//") || input.starts_with(r"\\") || input.contains("://") {
        return Err(LOCAL.into());
    }
    #[cfg(windows)]
    check_disk(Path::new(input))?;
    let address = crate::store::normalize(input).map_err(|_| LOCAL)?;
    let path = PathBuf::from(&address);
    if !path.is_absolute()
        || address.starts_with("//")
        || address.starts_with(r"\\")
        || address.chars().any(hidden)
    {
        return Err(LOCAL.into());
    }
    let (protocol, endpoint) = target::endpoint(&address).map_err(|_| LOCAL)?;
    Ok(Source {
        address,
        protocol,
        endpoint,
        suggested: suggest(
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default(),
        ),
        local: Some(path),
    })
}

/// 只解析主机字面量，不做 DNS 查询。拒绝空标签、选项、转义主机以及浏览器会改写的缩写或进制 IPv4。
fn valid_host(host: &str) -> bool {
    if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return ip.parse::<Ipv6Addr>().is_ok();
    }
    if host.len() > 253
        || !host.split('.').all(|label| {
            label.bytes().any(|c| c.is_ascii_alphanumeric())
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
    {
        return false;
    }
    let numeric = host.split('.').all(|label| {
        label.bytes().all(|c| c.is_ascii_digit())
            || label
                .strip_prefix("0x")
                .or_else(|| label.strip_prefix("0X"))
                .is_some_and(|hex| hex.bytes().all(|c| c.is_ascii_hexdigit()))
    });
    !numeric || host.parse::<Ipv4Addr>().is_ok()
}

/// 在 URL 库规范化之前检查原始授权部分。HTTP 不允许任何用户信息，SSH 只允许单个普通用户名。
fn validate_authority(authority: &str, ssh: bool) -> Result<(), String> {
    if token_marker(&authority.to_ascii_lowercase()) {
        return Err(ADDRESS.into());
    }
    let server = if let Some((login, server)) = authority.split_once('@') {
        if !ssh
            || login.is_empty()
            || login.starts_with('-')
            || !login
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-+".contains(&c))
        {
            return Err(ADDRESS.into());
        }
        server
    } else {
        authority
    };
    // 方括号内的冒号属于 IPv6 地址，只有右括号后的冒号才引入端口。
    let host =
        if let Some((host, port)) = server.rsplit_once(':').filter(|_| !server.ends_with(']')) {
            if !port.bytes().all(|c| c.is_ascii_digit()) || port.parse::<u16>().unwrap_or(0) == 0 {
                return Err(ADDRESS.into());
            }
            host
        } else {
            server
        };
    if !valid_host(host) {
        return Err(ADDRESS.into());
    }
    Ok(())
}

/// 只把 URL 转义解码一次以检查路径并生成可读推荐名。拒绝隐藏的分隔符、嵌套转义和无效 UTF-8。
fn decode_path(path: &str) -> Result<String, String> {
    let mut bytes = path.bytes();
    let mut decoded = Vec::with_capacity(path.len());
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            decoded.push(byte);
            continue;
        }
        let mut digit = || {
            bytes
                .next()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or(ADDRESS)
        };
        let value = (digit()? * 16 + digit()?) as u8;
        if matches!(value, b'/' | b'%') {
            return Err(ADDRESS.into());
        }
        decoded.push(value);
    }
    String::from_utf8(decoded).map_err(|_| ADDRESS.into())
}

/// 按 Git 的地址语义区分 URL 与 SSH 简写。简写必须有明确的用户，避免把盘符相对路径或未知协议当成主机。
fn remote_name(address: &str) -> Result<String, String> {
    if address.contains(['\\', '#', '?']) || address.chars().any(char::is_whitespace) {
        return Err(ADDRESS.into());
    }
    let path = if let Some((scheme, rest)) = address.split_once("://") {
        if !matches!(scheme, "http" | "https" | "ssh") {
            return Err(ADDRESS.into());
        }
        let (authority, path) = rest.split_once('/').ok_or(ADDRESS)?;
        validate_authority(authority, scheme == "ssh")?;
        decode_path(path)?
    } else {
        let (authority, path) = address.split_once(':').ok_or(ADDRESS)?;
        if !authority.contains('@') || path.starts_with('-') || path.contains('%') {
            return Err(ADDRESS.into());
        }
        validate_authority(authority, true)?;
        path.strip_prefix('/').unwrap_or(path).to_owned()
    };
    let path = path.strip_suffix('/').unwrap_or(&path);
    // Git 会把来源完整写入 origin。即使错误地把令牌填在仓库路径中，也不能只隐藏预览后继续执行。
    let lower = path.to_ascii_lowercase();
    if token_marker(&lower)
        || [
            "token=",
            "password=",
            "passwd=",
            "secret=",
            "apikey=",
            "api_key=",
            "api-key=",
            "bearer ",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        || path.contains(['\\', ':', '#', '?'])
        || path.chars().any(hidden)
        || path
            .split('/')
            .any(|part| matches!(part.trim(), "" | "." | ".."))
    {
        return Err(ADDRESS.into());
    }
    Ok(suggest(path.rsplit('/').next().ok_or(ADDRESS)?))
}

/// 解析一次用户输入，不修剪空白、不运行 Git、不连接主机。真实地址只保存在返回的原生对象内。
pub(super) fn parse(address: &str) -> Result<Source, String> {
    if address.is_empty() || address.trim() != address || address.chars().any(hidden) {
        return Err(ADDRESS.into());
    }
    if Path::new(address).is_absolute() {
        return local_source(address);
    }
    let suggested = remote_name(address)?;
    let (protocol, endpoint) = target::endpoint(address).map_err(|_| ADDRESS)?;
    Ok(Source {
        address: address.into(),
        protocol,
        endpoint,
        suggested,
        local: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::transport;

    /// 只使用保留测试域名和文档地址。端点不得带用户名或仓库路径，实际交给 Git 的字符串必须原样保留。
    #[test]
    fn preserves_remote_addresses_and_displays_only_endpoints() {
        for (address, protocol, endpoint, suggested) in [
            (
                "https://Example.invalid/private/项目.git/",
                "https",
                "HTTPS · example.invalid",
                "项目",
            ),
            (
                "http://127.0.0.1:8080/r/task-manager",
                "http",
                "HTTP · 127.0.0.1:8080",
                "task-manager",
            ),
            (
                "ssh://dev.user@host.invalid:2222/~/组/仓库.GIT",
                "ssh",
                "SSH · host.invalid:2222",
                "仓库",
            ),
            (
                "ssh://[2001:db8::1]:2222/owner/repo",
                "ssh",
                "SSH · [2001:db8::1]:2222",
                "repo",
            ),
            ("git@host:owner/repo.git", "ssh", "SSH · host", "repo"),
            (
                "dev@company_git:/srv/项目.v2.git",
                "ssh",
                "SSH · company_git",
                "项目.v2",
            ),
            (
                "https://example.invalid/a/%E5%BA%93%20A+B.git",
                "https",
                "HTTPS · example.invalid",
                "库 A+B",
            ),
        ] {
            let source = parse(address).unwrap();
            assert_eq!(source.address, address);
            assert_eq!(source.protocol, protocol);
            assert_eq!(source.endpoint, endpoint);
            assert_eq!(source.suggested, suggested);
            assert!(source.local.is_none());
        }
    }

    /// 原始用户信息必须先检查，不能让 URL 解析器消去空用户名、空口令或有歧义的斜杠。
    #[test]
    fn rejects_credentials_and_never_echoes_inputs() {
        for address in [
            "http://user@example.invalid/private",
            "https://@example.invalid/private",
            "https://:pass@example.invalid/private",
            "https://user:pass@example.invalid/private",
            "https://user%40example.invalid/private",
            "ssh://@example.invalid/private",
            "ssh://user:@example.invalid/private",
            "ssh://user:pass@example.invalid/private",
            "ssh://user%3Apass@example.invalid/private",
            "ssh://u@v@example.invalid/private",
            "ssh://-option@example.invalid/private",
            "user:pass@example.invalid:private",
            "user@v@example.invalid:private",
            "https://example.invalid/private?token=sample",
            "ssh://git@example.invalid/private#branch",
            "git@example.invalid:private?token=sample",
        ] {
            assert_eq!(parse(address).err().as_deref(), Some(ADDRESS));
        }
    }

    /// 凭据若误贴在主机或 SSH 用户位置，不能被误当作主机别名展示或继续传给 Git。
    #[test]
    fn rejects_token_markers_in_host_and_login() {
        for address in [
            "https://ghp_sample/owner/repo",
            "https://github_pat_sample.example.invalid/repo",
            "ssh://git@glpat-sample/private",
            "git@ghs_sample:owner/repo",
            "ssh://gho_sample@example.invalid/private",
            "ghu_sample@example.invalid:private",
        ] {
            assert_eq!(parse(address).err().as_deref(), Some(ADDRESS));
        }
    }

    /// 明确限制传输形式，禁止远端助手、缺失协议分隔符的地址、文件 URL 和非本机绝对路径。
    #[test]
    fn rejects_helpers_relative_paths_and_windows_namespaces() {
        for address in [
            "",
            " example.invalid:repo",
            "git@example.invalid:repo ",
            "git://example.invalid/repo",
            "ext::command",
            "helper::https://example.invalid/repo",
            "git@example.invalid::helper",
            "ssh:example.invalid/repo",
            "https:/example.invalid/repo",
            "https:owner/repo",
            "user.example:repo",
            "file:///tmp/repo",
            "file://example.invalid/share/repo",
            "foo.git",
            "./repo",
            "../repo",
            "C:repo",
            r"\repo",
            r"\\example.invalid\share\repo",
            "//example.invalid/share/repo",
            r"\\?\C:\repo",
            r"\\.\C:\repo",
            r"\\?\UNC\example.invalid\share",
            r"\\.\pipe\sample",
            r"\??\C:\repo",
        ] {
            assert!(
                matches!(parse(address).err().as_deref(), Some(ADDRESS | LOCAL)),
                "{address}"
            );
        }
    }

    /// 在解析前拒绝会被 URL 库自动纠正的主机、旧式 IPv4 写法、选项和非法端口。
    #[test]
    fn rejects_ambiguous_hosts_and_ports() {
        for authority in [
            "",
            ".",
            "..",
            ".host",
            "host.",
            "a..b",
            "-host",
            "a.-b",
            "_",
            "host-",
            "ho st",
            "host%2einvalid",
            "127.1",
            "127.0.0.01",
            "0x7f000001",
            "2130706433",
            "999.0.0.1",
            "host:",
            "host:0",
            "host:+22",
            "host:65536",
            "host:abc",
            "host:22:33",
            "[2001:db8::1",
            "2001:db8::1",
            "[]",
            "[::1]:0",
            "[::1]other",
        ] {
            for scheme in ["https", "ssh"] {
                let address = format!("{scheme}://{authority}/owner/repo.git");
                assert!(parse(&address).is_err(), "{address}");
            }
        }
        for address in [
            "git@-host:repo",
            "git@:repo",
            "git@a..b:repo",
            "git@127.1:repo",
        ] {
            assert!(parse(address).is_err(), "{address}");
        }
    }

    /// 缺失路径、控制符、反斜线和隐藏在转义中的路径边界都不能成为可执行来源。
    #[test]
    fn rejects_empty_ambiguous_or_disguised_paths() {
        for address in [
            "https://example.invalid",
            "http://example.invalid/",
            "ssh://git@example.invalid",
            "git@example.invalid:",
            "git@example.invalid:/",
            "git@example.invalid:-option",
            "https:///example.invalid/repo",
            "ssh://git@example.invalid//repo",
            "https://example.invalid/%20",
            r"https://example.invalid\other/repo",
            r"https://example.invalid/team\repo",
            r"git@example.invalid:team\repo",
            "https://example.invalid/a/../repo",
            "ssh://example.invalid/./repo",
            "git@example.invalid:owner//repo",
            "https://example.invalid/a\r\nrepo",
            "ssh://example.invalid/a\0repo",
            "git@example.invalid:a\u{202e}repo",
            "https://example.invalid/a/%2E%2e/repo",
        ] {
            assert!(parse(address).is_err(), "{address}");
        }
        for escape in [
            "%", "%0", "%xx", "%FF", "%00", "%0A", "%5C", "%2F", "%3f", "%23", "%250a",
        ] {
            let address = format!("ssh://git@example.invalid/a{escape}repo");
            assert!(parse(&address).is_err(), "{escape}");
        }
    }

    /// 误贴在路径中的常见令牌和明文凭据在写入 Git 配置前拒绝。解码和错误消息都不能泄露原值。
    #[test]
    fn rejects_known_secrets_in_remote_path_before_origin_can_store_them() {
        for address in [
            "https://example.invalid/private/ghp_sample.git",
            "https://example.invalid/github_pat_sample/project",
            "https://example.invalid/private/%67hp_sample",
            "https://example.invalid/token%3Dsample/project.git",
            "https://example.invalid/private/Password%3dsample",
            "https://example.invalid/private/bearer%20sample",
            "git@example.invalid:private/glpat-sample",
            "ssh://git@example.invalid/private/api_key=sample",
        ] {
            assert_eq!(parse(address).err().as_deref(), Some(ADDRESS));
        }
    }

    /// 不合法的末级名称和像凭据的内容均回退到固定的安全名称，不回溯到可能含有隐私的上级路径。
    #[test]
    fn suggestions_hide_sensitive_or_invalid_names() {
        for last in [
            ".git",
            ".git.git",
            "Nul.txt.git",
            "a*.git",
            "repo..git",
            "a%40b.git",
            "eyJexample.payload.signature.git",
            "API_key-sample.git",
            "%74oken-sample.git",
            "sample-password",
            "sample-secret",
            "1234567890abcdef1234567890abcdef.git",
        ] {
            let source = parse(&format!("https://example.invalid/private/{last}")).unwrap();
            assert_eq!(source.suggested, DEFAULT_FOLDER, "{last}");
            assert_eq!(source.endpoint, "HTTPS · example.invalid");
        }
        validate_folder(DEFAULT_FOLDER).unwrap();
    }

    /// 工作树和裸仓都由隔离的本机 Git 初始化，关闭外部配置、模板及传输，测试不接触任何真实仓库。
    #[test]
    fn resolves_local_worktree_and_bare_directories_without_exposing_paths() {
        let sample = tempfile::tempdir().unwrap();
        for (directory, bare) in [("开发 样本", false), ("上游 样本.git", true)] {
            let mut init = transport::isolated(sample.path());
            init.args(["init", "--quiet", "--template=", "--initial-branch=main"]);
            if bare {
                init.arg("--bare");
            }
            assert!(init.arg(directory).output().unwrap().status.success());
            let path = sample.path().join(directory);
            let input = path.join(".");
            let source = parse(input.to_str().unwrap()).unwrap();
            assert_eq!(source.protocol, "file");
            assert_eq!(source.endpoint, "文件仓库（路径已隐藏）");
            assert_eq!(source.suggested, directory.trim_end_matches(".git"));
            assert_eq!(source.local.as_deref(), Some(Path::new(&source.address)));
            assert_eq!(
                Path::new(&source.address).canonicalize().unwrap(),
                path.canonicalize().unwrap()
            );
            assert!(!source.address.starts_with(r"\\?\"));
        }
    }

    /// 只把存在的目录交给后续仓库核验。文件及不存在的来源不回显系统诊断，也不能产生任何目录。
    #[test]
    fn rejects_missing_and_non_directory_local_sources() {
        let sample = tempfile::tempdir().unwrap();
        let path = sample.path().join("私有 文件");
        assert_eq!(parse(path.to_str().unwrap()).err().as_deref(), Some(LOCAL));
        assert!(!path.exists());
        std::fs::write(&path, b"sample").unwrap();
        assert_eq!(parse(path.to_str().unwrap()).err().as_deref(), Some(LOCAL));
        assert_eq!(std::fs::read(path).unwrap(), b"sample");
    }

    /// 使用真实存在的同一目录验证设备前缀和中间联接均被拒绝，避免把路径不存在误判为防护生效。
    #[cfg(windows)]
    #[test]
    fn rejects_windows_device_and_junction_aliases_of_existing_sources() {
        use std::{os::windows::process::CommandExt, process::Command};
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        let sample = tempfile::tempdir().unwrap();
        let path = sample.path().join("original").join("repository");
        std::fs::create_dir_all(&path).unwrap();
        let ordinary = path.to_str().unwrap().replace('\\', "/");
        let source = parse(&ordinary).unwrap();
        assert_eq!(source.suggested, "repository");
        let device = format!(r"\\?\{}", source.address);
        assert!(Path::new(&device).is_dir());
        assert_eq!(parse(&device).err().as_deref(), Some(LOCAL));

        // 使用固定的相对名称，只在临时样本内建立联接，不要求开发者模式或符号链接特权。
        let result = Command::new("cmd.exe")
            .current_dir(sample.path())
            .creation_flags(CREATE_NO_WINDOW)
            .args(["/d", "/c", "mklink", "/J", "alias", "original"])
            .output()
            .unwrap();
        assert!(result.status.success());
        let alias = sample.path().join("alias").join("repository");
        assert!(alias.is_dir());
        assert_eq!(parse(alias.to_str().unwrap()).err().as_deref(), Some(LOCAL));
        assert!(path.is_dir());
    }

    /// 验证器在所有平台执行同一套 Windows 规则，既覆盖盘符、设备名和 NTFS 别名，也保留合法的内部空格。
    #[test]
    fn windows_folder_names_reject_aliases_and_preserve_normal_text() {
        for name in [
            "",
            ".",
            "..",
            "...",
            ".GiT",
            "Git~1",
            "项目.",
            " 项目",
            "项目 ",
            "\u{3000}项目",
            "a/b",
            r"a\b",
            "/absolute",
            r"C:\absolute",
            "C:relative",
            r"\\host\share",
            "file:stream",
            "CON",
            "nul.txt",
            "AuX .log",
            "prn.test.bin",
            "CONIN$",
            "CONOUT$.txt",
            "CLOCK$",
            "COM1",
            "com9.txt",
            "LPT1",
            "Lpt9",
            "COM¹",
            "lpt².txt",
            "COM³.dat",
            "a\0b",
            "a\tb",
            "a\nb",
            "a\u{007f}b",
            "a\u{202e}b",
            ".g\u{200b}it",
        ] {
            assert!(validate_folder(name).is_err(), "{name:?}");
        }
        for ch in ['<', '>', ':', '"', '/', '\\', '|', '?', '*'] {
            assert!(validate_folder(&format!("项目{ch}一")).is_err());
        }
        for name in [
            "研发 项目",
            "库  2",
            ".github",
            "app.git",
            "a..b",
            "COM10",
            "LPT项目",
            "conifer",
        ] {
            validate_folder(name).unwrap();
        }
    }

    /// 中文、补充平面字符和 ASCII 混合时按 Windows 文件系统实际使用的 UTF-16 长度测量。
    #[test]
    fn folder_limit_counts_utf16_code_units() {
        validate_folder(&"项".repeat(255)).unwrap();
        assert!(validate_folder(&"项".repeat(256)).is_err());
        validate_folder(&format!("{}A", "📁".repeat(127))).unwrap();
        assert!(validate_folder(&"📁".repeat(128)).is_err());
    }
}
