//! 按 Git 的配置优先级读取提交身份。仅替换公共配置文件，包含文件和工作树专属配置只读。

use super::{
    bounded,
    config::{quote, ConfigFile, ConfigLock, Location},
    git_command, run,
    write::WriteGuard,
    PREVIEW_LIMIT,
};
use serde::Serialize;
use std::{
    collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
    path::Path,
    process::Command,
};
#[cfg(test)]
use std::{fs, path::PathBuf};

/// 只向 Git 索取与提交身份有关的配置，不把凭据、远端地址等无关字段传到界面。
const IDENTITY_KEYS: &str = r"^(user|author|committer)\.(name|email)$";
/// 仓库、当前配置或其包含的有效身份已经改变时，要求用户重新确认覆盖目标。
const CHANGED: &str = "工作树或 Git 身份配置已变化，请刷新并核对后重试。";

/// 仅在存在作者或提交者专属配置时返回。未覆盖的单个字段继承 user 配置。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleIdentity {
    /// 此角色最终采用的姓名。
    pub name: String,
    /// 此角色最终采用的邮箱。
    pub email: String,
    /// 姓名的配置范围，未设置时为 none。
    pub name_scope: String,
    /// 邮箱的配置范围，未设置时为 none。
    pub email_scope: String,
}

/// 当前工作树实际读取到的 user 配置及来源。两个字段可能来自不同层级。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    /// Git 识别的工作树根目录，即使选中的是子目录也返回同一位置。
    pub root: String,
    /// 最后生效的 user.name，未配置时为空，不用系统账户猜测。
    pub name: String,
    /// 最后生效的 user.email，未配置时为空，不从系统账户推断。
    pub email: String,
    /// 姓名所在的 Git 配置层级，未配置为 none。
    pub name_scope: String,
    /// 邮箱所在的 Git 配置层级，未配置为 none。
    pub email_scope: String,
    /// 保存配置和创建提交都要核对的身份版本，独立于暂存区的 writeToken。
    pub token: String,
    /// 存在优先级更高的身份设置时，解释为什么不能通过仓库身份修改实际提交者。
    pub warning: Option<String>,
    /// author.* 覆盖时展示该角色的实际配置。无覆盖时沿用上面的 user 字段。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<RoleIdentity>,
    /// committer.* 覆盖时展示该角色的实际配置。无覆盖时沿用上面的 user 字段。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub committer: Option<RoleIdentity>,
}

impl Identity {
    /// --null --show-scope 交替返回“来源 NUL 键 LF 值 NUL”。按 Git 的读取顺序覆盖，
    /// 只切分第一个 LF，使包含换行、空白或等号的已有值也能准确展示。
    fn parse(root: &Path, token: String, bytes: &[u8]) -> Result<Self, String> {
        let mut identity = Self {
            root: root.display().to_string(),
            name: String::new(),
            email: String::new(),
            name_scope: "none".into(),
            email_scope: "none".into(),
            token,
            warning: None,
            author: None,
            committer: None,
        };
        let text = std::str::from_utf8(bytes).map_err(|_| "Git 身份配置的编码无法识别。")?;
        let mut records = text.split_terminator('\0');
        let mut overrides = BTreeSet::new();
        let mut roles = BTreeMap::new();
        while let Some(scope) = records.next() {
            if !matches!(
                scope,
                "system" | "global" | "local" | "worktree" | "command"
            ) {
                return Err("无法识别 Git 身份配置的来源。".into());
            }
            let entry = records.next().ok_or("Git 身份配置记录不完整。")?;
            let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
            match key {
                "user.name" => {
                    identity.name = value.to_owned();
                    identity.name_scope = scope.to_owned();
                }
                "user.email" => {
                    identity.email = value.to_owned();
                    identity.email_scope = scope.to_owned();
                }
                "author.name" | "author.email" | "committer.name" | "committer.email" => {
                    overrides.insert(format!("{key}（{scope}）"));
                    roles.insert(key, (value, scope));
                }
                _ => return Err("无法识别 Git 身份配置项。".into()),
            }
        }
        for (key, scope) in [
            ("user.name", &identity.name_scope),
            ("user.email", &identity.email_scope),
        ] {
            if matches!(scope.as_str(), "worktree" | "command") {
                let source = if scope == "worktree" {
                    "工作树专属"
                } else {
                    "命令行"
                };
                overrides.insert(format!("{source}配置 {key}（{scope}）"));
            }
        }
        // 先汇总完所有来源再补缺项，避免 user 配置位于角色专属设置之后时展示旧值。
        let role = |name_key: &str, email_key: &str| {
            if !roles.contains_key(name_key) && !roles.contains_key(email_key) {
                return None;
            }
            let (name, name_scope) = roles
                .get(name_key)
                .copied()
                .unwrap_or((&identity.name, &identity.name_scope));
            let (email, email_scope) = roles
                .get(email_key)
                .copied()
                .unwrap_or((&identity.email, &identity.email_scope));
            Some(RoleIdentity {
                name: name.into(),
                email: email.into(),
                name_scope: name_scope.into(),
                email_scope: email_scope.into(),
            })
        };
        identity.author = role("author.name", "author.email");
        identity.committer = role("committer.name", "committer.email");
        if !overrides.is_empty() {
            identity.warning = Some(format!(
                "{} 会覆盖仓库提交身份。请先处理这些覆盖项，再保存 user.name 和 user.email。",
                overrides.into_iter().collect::<Vec<_>>().join("、")
            ));
        }
        Ok(identity)
    }
}

impl Location {
    /// 包含条件、作用域及多值顺序全部由 Git 判断。没有匹配项时 Git 返回 1。
    fn values(&self) -> Result<Vec<u8>, String> {
        let mut cmd = git_command(&self.root);
        #[cfg(test)]
        tests::isolate_sources(&mut cmd, &self.common);
        cmd.args([
            "config",
            "--includes",
            "--null",
            "--show-scope",
            "--get-regexp",
            IDENTITY_KEYS,
        ]);
        let result = run(cmd, PREVIEW_LIMIT)?;
        if result.stdout.len() > PREVIEW_LIMIT {
            return Err("Git 身份配置超过读取上限。".into());
        }
        if result.status.code() == Some(1) && result.stderr.is_empty() && result.stdout.is_empty() {
            return Ok(Vec::new());
        }
        result.checked()
    }

    /// 将本地配置的原始字节与生效值一起纳入版本。即使只有其他键、注释、包含项
    /// 或全局身份发生变化，旧表单也不会无意覆盖刚编辑过的配置。
    fn snapshot(&self) -> Result<Snapshot, String> {
        let mut version = DefaultHasher::new();
        let config = self.config(&mut version)?;
        let values = self.values()?;
        values.hash(&mut version);
        let token = format!("identity-{:016x}", version.finish());
        Ok(Snapshot {
            identity: Identity::parse(&self.root, token, &values)?,
            config,
        })
    }
}

/// 仅保存在本次请求内的原始配置，不将完整配置或权限序列化到桌面端。
struct Snapshot {
    /// 允许展示的身份和版本。
    identity: Identity,
    /// 与该身份版本对应的原文和权限，供共享锁安装前复核。
    config: ConfigFile,
}

/// 读取当前工作树生效的身份。空仓库也能读取，不要求存在 HEAD 提交。
pub fn read(project: &Path) -> Result<Identity, String> {
    Ok(Location::discover(project)?.snapshot()?.identity)
}

/// 在工作树写锁内重新读取用户看过的配置，拒绝身份已变化的提交。
/// 只给这一次 Git 子进程传入核实的作者和提交者，避免外部程序在检查后改写配置导致署名变化。
pub(super) fn bind_commit(
    project: &Path,
    expected: &str,
    command: &mut Command,
) -> Result<(), String> {
    let identity = read(project)?;
    if identity.token != expected {
        return Err("提交身份或仓库配置已变化，请核对最新姓名和邮箱后再次提交。".into());
    }
    for (name_key, email_key, role) in [
        (
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            identity.author.as_ref(),
        ),
        (
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            identity.committer.as_ref(),
        ),
    ] {
        let name = role.map_or(&identity.name, |item| &item.name);
        let email = role.map_or(&identity.email, |item| &item.email);
        if name.trim().is_empty() || email.trim().is_empty() {
            return Err("Git 提交身份未配置完整，请核对作者与提交者的姓名和邮箱。".into());
        }
        command.env(name_key, name).env(email_key, email);
    }
    Ok(())
}

impl ConfigLock {
    /// 从已经确认的身份快照开始编辑，避免把其他版本的配置混入本次事务。
    fn begin(location: &Location, snapshot: &Snapshot) -> Result<Self, String> {
        Self::create(location, &snapshot.config)
    }

    /// 让 Git 识别重复的键和跨行配置，只删除草稿中的直接定义，绝不写入 include 文件。
    /// 未设置该键时 --unset-all 返回 5；其他错误都必须中止，不能留下半套身份。
    fn remove_direct(&self, root: &Path, key: &str) -> Result<(), String> {
        self.verify_owner()?;
        let mut cmd = git_command(root);
        cmd.args(["config", "--file"])
            .arg(&self.path)
            .args(["--no-includes", "--unset-all", key]);
        let result = run(cmd, PREVIEW_LIMIT)?;
        if result.status.code() == Some(5) && result.stderr.is_empty() {
            return Ok(());
        }
        result.checked()?;
        self.accept_git_edit()
    }

    /// 将两项放在文件末尾，使前面的 include 或 includeIf 不会再次覆盖新值。
    /// 安装前由 Git 逐字核对，确认每个键都只有一条直接定义。
    fn prepare(&self, root: &Path, name: &str, email: &str) -> Result<Vec<u8>, String> {
        self.remove_direct(root, "user.name")?;
        self.remove_direct(root, "user.email")?;
        let section = format!(
            "[user]\n\tname = \"{}\"\n\temail = \"{}\"\n",
            quote(name),
            quote(email)
        );
        let draft = self.append(self.draft()?, &section)?;
        let mut check = git_command(root);
        check.args(["config", "--file"]).arg(&self.path).args([
            "--no-includes",
            "--null",
            "--get-regexp",
            r"^user\.(name|email)$",
        ]);
        let actual = bounded(check, PREVIEW_LIMIT, "Git 身份配置")?;
        if actual != format!("user.name\n{name}\0user.email\n{email}\0").as_bytes() {
            return Err("Git 未能准确解析新身份，原配置已保留。".into());
        }
        Ok(draft)
    }
}

/// 拒绝 Git 身份分隔符、换行和空字段。允许中文姓名、带加号的邮箱以及本地邮件域。
fn validate(name: &str, email: &str) -> Result<(), String> {
    if name.len().saturating_add(email.len()) > PREVIEW_LIMIT {
        return Err("Git 身份配置超过读取上限。".into());
    }
    if [name, email]
        .iter()
        .any(|value| value.contains(['<', '>']) || value.chars().any(char::is_control))
    {
        return Err("姓名和邮箱不能包含尖括号、换行或控制字符。".into());
    }
    if name.trim().is_empty() {
        return Err("请填写 Git 提交姓名。".into());
    }
    let email = email.trim();
    if email.chars().any(char::is_whitespace)
        || !email
            .split_once('@')
            .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty() && !host.contains('@'))
    {
        return Err("请填写有效的 Git 提交邮箱。".into());
    }
    Ok(())
}

/// 仅更新当前仓库共享的 user.name 与 user.email。持锁后从原项目再次确认位置和版本，
/// 避免保存到已切换的嵌套仓库；安装后重读实际值，不将覆盖、读取失败误报为保存成功。
pub fn save(project: &Path, expected: &str, name: &str, email: &str) -> Result<Identity, String> {
    validate(name, email)?;
    let (name, email) = (name.trim(), email.trim());
    let location = Location::discover(project)?;
    let _guard = WriteGuard::repository(&location.common)?;
    let snapshot = location.snapshot()?;
    if snapshot.identity.token != expected {
        return Err(CHANGED.into());
    }
    if let Some(warning) = &snapshot.identity.warning {
        return Err(warning.clone());
    }

    let edit = ConfigLock::begin(&location, &snapshot)?;
    let draft = edit.prepare(&location.root, name, email)?;
    if read(project)?.token != expected {
        return Err(CHANGED.into());
    }
    edit.install(&snapshot.config, &draft)?;

    let saved = Location::discover(project)
        .and_then(|current| {
            if current != location {
                return Err(CHANGED.into());
            }
            current.snapshot().map(|snapshot| snapshot.identity)
        })
        .map_err(|e| {
            format!("仓库配置已整体写入，但无法核对实际身份。请刷新后检查，勿重复保存：{e}")
        })?;
    if let Some(warning) = saved.warning {
        return Err(format!("仓库配置已整体写入，请刷新后核对。{warning}"));
    }
    if saved.name_scope != "local"
        || saved.email_scope != "local"
        || saved.name != name
        || saved.email != email
    {
        return Err("仓库配置已整体写入，但实际生效的身份不符，请刷新并核对配置来源。".into());
    }
    Ok(saved)
}

#[cfg(test)]
#[path = "git_identity_tests.rs"]
mod tests;
