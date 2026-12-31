//! 只替换公共配置中的一个普通远端地址。Git 负责解释配置，原始字节仅用于
//! 定位单行字面量和生成草稿。预览与持锁复查均要求 Git 解析结果只有该值变化。

use super::*;
use crate::git::{fetch::target, run_with_input};

/// 对外统一说明可编辑范围，避免泄漏旧地址、配置来源、助手名称或 Git 诊断。
const UNSUPPORTED: &str = "仅支持仓库直接配置的单一远端地址和普通获取规则，请检查多地址、推送地址、包含项或其他特殊配置。";
/// 写入前无法证明仍是同一次确认时，不允许覆盖其他客户端的修改。
const STALE: &str = "仓库、远端或 Git 配置已变化，请刷新后重新预览编辑远端。";
/// 文件已安装后禁止自动回滚或提示重试，以免覆盖后续写入。
const SAVED_WARNING: &str =
    "远端地址已写入，但无法确认实际生效结果，请刷新并核对配置，勿重复修改。";

/// 编辑确认只传递工作树身份、远端名和脱敏摘要，两个原始地址均不参与序列化。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditPreview {
    /// 重新定位的当前工作树根目录。
    pub root: String,
    /// 完整匹配且不变更大小写的原远端名。
    pub remote: String,
    /// 当前获取和推送共用的主机摘要，本机仓库隐藏全部目录。
    pub previous_endpoint: String,
    /// 经新增远端同一套来源检查的新地址摘要。
    pub endpoint: String,
    /// 绑定两个完整地址、仓库身份、配置、引用和工作树状态的进程内版本。
    pub token: String,
}

/// 仅在原生调用期间存在。预览不会保存配置副本，确认时必须重新读取。
struct EditSnapshot {
    /// 原配置的内容、身份及权限，交给公共事务作最终比对。
    config: ConfigFile,
    /// 仅替换一个 URL 字面量、已通过 Git 逐项比对的完整配置。
    draft: Vec<u8>,
    /// 原始获取规则，供安装后逐个工作树复核。
    fetch: String,
    /// 除 URL 值外必须在安装后保持一致的状态。
    context: u64,
    /// 唯一可以返回界面的字段集合。
    view: EditPreview,
}

/// 不跟随包含指令。由系统 Git 解析原件和内存草稿，保留定义顺序、重复项和内嵌换行。
fn direct(root: &Path, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > METADATA_LIMIT || bytes.contains(&0) {
        return Err(CONFIG.into());
    }
    let mut command = git_command(root);
    command.args(["config", "--file", "-", "--no-includes", "--null", "--list"]);
    let output = checked_output(run_with_input(
        &mut command,
        METADATA_LIMIT,
        Some(bytes.to_vec()),
    ))?;
    String::from_utf8(output).map_err(|_| CONFIG.into())
}

/// 仅接受能唯一定位的单行 URL 值。保留缩进、注释、换行和其他所有字节；不猜测
/// 续行、拼接引号或重复相同地址的归属。真正修改的键由 Git 再次解析并逐项确认。
fn replace_literal(bytes: &[u8], old: &str, new: &str) -> Result<Vec<u8>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| CONFIG)?;
    let escaped = quote(old);
    let quoted = format!("\"{escaped}\"");
    let mut found = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        offset += line.len();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.trim_ascii().eq_ignore_ascii_case("url") {
            continue;
        }
        let value = value.trim_ascii_start();
        let literal = if value.starts_with('"') {
            &quoted
        } else {
            &escaped
        };
        let Some(tail) = value.strip_prefix(literal.as_str()) else {
            continue;
        };
        let tail = tail.trim_ascii_start();
        if !tail.is_empty() && !tail.starts_with(['#', ';']) {
            continue;
        }
        let start = offset - value.len();
        if found.replace(start..start + literal.len()).is_some() {
            return Err(UNSUPPORTED.into());
        }
    }
    let mut draft = text.to_owned();
    draft.replace_range(found.ok_or(UNSUPPORTED)?, &format!("\"{}\"", quote(new)));
    Ok(draft.into_bytes())
}

impl RemoteInput<'_> {
    /// 从公共文件的直接定义确定旧值，并建立只允许 URL 改动的 Git 解析结果。
    /// 原值只在进程内使用，绝不作为正则、命令参数或诊断文本传出。
    fn edit_snapshot(&self, location: &Location) -> Result<EditSnapshot, String> {
        if self.address.len() > crate::git::PREVIEW_LIMIT {
            return Err(ADDRESS.into());
        }
        let mut version = VERSIONS.build_hasher();
        let config = location.config(&mut version)?;
        config.writable()?;
        let rows = direct(&location.root, &config.bytes)?;
        let url_key = format!("remote.{}.url", self.remote);
        let fetch_key = format!("remote.{}.fetch", self.remote);
        let mut previous = None;
        let mut fetch = None;
        let mut expected = String::new();
        for row in rows.split_terminator('\0') {
            let (key, value) = row.split_once('\n').unwrap_or((row, ""));
            if key == url_key {
                if previous.replace(value).is_some() {
                    return Err(UNSUPPORTED.into());
                }
                expected.push_str(&url_key);
                expected.push('\n');
                expected.push_str(self.address);
            } else {
                if key == fetch_key && fetch.replace(value).is_some() {
                    return Err(UNSUPPORTED.into());
                }
                expected.push_str(row);
            }
            expected.push('\0');
        }
        let previous = previous.ok_or(UNSUPPORTED)?;
        let fetch = fetch.ok_or(UNSUPPORTED)?;
        target::scope(self.remote, &mut vec![fetch.to_owned()]).map_err(|_| UNSUPPORTED)?;
        if previous.len() > crate::git::PREVIEW_LIMIT {
            return Err(UNSUPPORTED.into());
        }
        let old = clone_source::parse(previous).map_err(|_| UNSUPPORTED)?;
        if previous == self.address {
            return Err("新地址与当前地址相同，无需修改。".into());
        }
        let phase = Phase::Edit {
            address: previous,
            fetch,
        };
        let (context, endpoint) = self.context(location, phase).map_err(|error| {
            if error == CONFLICT {
                UNSUPPORTED.to_owned()
            } else {
                error
            }
        })?;
        if !self.matches_urls(location, previous) {
            return Err(REWRITE.into());
        }
        let draft = replace_literal(&config.bytes, previous, self.address)?;
        if direct(&location.root, &draft)? != expected {
            return Err(UNSUPPORTED.into());
        }
        context.hash(&mut version);
        let view = EditPreview {
            root: location.root.display().to_string(),
            remote: self.remote.to_owned(),
            previous_endpoint: old.endpoint,
            endpoint,
            token: format!("edit-remote-{:016x}", version.finish()),
        };
        Ok(EditSnapshot {
            config,
            draft,
            fetch: fetch.to_owned(),
            context,
            view,
        })
    }

    /// 复用配置事务的排他创建和受保护句柄。将确认过的字节直接复制到新锁，
    /// 无需按路径重新打开并截断文件，也无需让 Git 命令行携带新旧 URL。
    fn prepare_edit(
        &self,
        location: &Location,
        snapshot: &EditSnapshot,
    ) -> Result<ConfigLock, String> {
        let mut staged = location.config(&mut VERSIONS.build_hasher())?;
        if staged != snapshot.config {
            return Err(STALE.into());
        }
        staged.bytes.clone_from(&snapshot.draft);
        ConfigLock::create(location, &staged)
    }

    /// 仍持有公共锁时从原项目完整重做预检。最后一次身份、权限和逐字检查由锁负责。
    fn install_edit(
        &self,
        location: &Location,
        snapshot: &EditSnapshot,
        lock: ConfigLock,
    ) -> Result<(), String> {
        if self.locate()? != *location
            || self.edit_snapshot(location)?.view.token != snapshot.view.token
        {
            return Err(STALE.into());
        }
        lock.install(&snapshot.config, &snapshot.draft)
    }

    /// 成功安装后检查真实目标、配置原文、生效配置、原引用和上游。仅返回固定警告。
    fn edit_warning(&self, location: &Location, snapshot: &EditSnapshot) -> Option<String> {
        let phase = Phase::Edit {
            address: self.address,
            fetch: &snapshot.fetch,
        };
        if self.locate().as_ref().ok() != Some(location)
            || !self
                .context(location, phase)
                .is_ok_and(|(context, _)| context == snapshot.context)
            || !self.matches_urls(location, self.address)
            || !location
                .config(&mut VERSIONS.build_hasher())
                .is_ok_and(|file| file.bytes == snapshot.draft)
        {
            return Some(SAVED_WARNING.into());
        }
        None
    }
}

/// 离线预览单一远端地址的变更。仅取得应用互斥，不创建配置锁或访问远端。
pub fn preview_edit(
    project: &Path,
    expected: &str,
    remote: &str,
    address: &str,
) -> Result<EditPreview, String> {
    let input = RemoteInput {
        project,
        expected,
        remote,
        address,
    };
    let (location, _guard) = input.begin()?;
    Ok(input.edit_snapshot(&location)?.view)
}

/// 按用户确认版本更新公共配置。安装前失败保留原件，安装后的读回异常只作警告。
pub fn apply_edit(
    project: &Path,
    expected: &str,
    remote: &str,
    address: &str,
    token: &str,
) -> Result<Option<String>, String> {
    let input = RemoteInput {
        project,
        expected,
        remote,
        address,
    };
    let (location, _guard) = input.begin()?;
    let snapshot = input.edit_snapshot(&location)?;
    if snapshot.view.token != token {
        return Err(STALE.into());
    }
    let lock = input.prepare_edit(&location, &snapshot)?;
    input.install_edit(&location, &snapshot, lock)?;
    Ok(input.edit_warning(&location, &snapshot))
}

#[cfg(test)]
#[path = "edit_tests.rs"]
mod tests;
