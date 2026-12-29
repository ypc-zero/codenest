use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    time::{SystemTime, UNIX_EPOCH},
};

/// 当前导出和持久化格式版本；不接受未来版本以避免静默丢字段。
pub const SCHEMA_VERSION: u32 = 1;

/// 本地项目资料，扫描信息和用户元数据分开维护。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// 不随路径修正变化的唯一标识。
    pub id: String,
    /// 磁盘目录名称。
    pub name: String,
    /// 规范化后的真实绝对路径。
    pub path: String,
    /// 用户别名，可为空。
    pub alias: String,
    /// 多行说明，可为空。
    pub description: String,
    /// 自定义分组标识；空值代表未分组。
    pub group_id: Option<String>,
    /// 收藏独立于分组。
    pub favorite: bool,
    /// 多个来源可以共同关联同一项目。
    pub source_ids: Vec<String>,
    /// 是否由用户手动添加，决定移除来源时是否保留。
    pub manual: bool,
    /// 最近一次实际检查后的目录可用状态。
    pub available: bool,
    /// 项目创建时间，Unix 毫秒。
    pub created_at: u64,
    /// 资料最近修改时间，Unix 毫秒。
    pub updated_at: u64,
    /// 最近成功交给系统启动的时间；未打开时为零。
    pub last_opened: u64,
    /// 项目编辑器覆盖项，空值继承全局。
    pub editor_id: Option<String>,
    /// 项目终端覆盖项，空值继承全局。
    pub terminal_id: Option<String>,
}

/// 来源目录及有限深度的扫描规则。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    /// 稳定来源标识。
    pub id: String,
    /// 来源显示名称。
    pub name: String,
    /// 用户选定的绝对目录路径。
    pub path: String,
    /// 停用仅阻止扫描，不移除项目。
    pub enabled: bool,
    /// 最大扫描深度，1 代表直接子目录。
    pub depth: u8,
    /// 按完整目录名匹配的排除规则。
    pub excludes: Vec<String>,
    /// 跳过点开头目录和 Windows 隐藏属性目录。
    pub skip_hidden: bool,
    /// 只作用于首次导入项目的默认分组。
    pub group_id: Option<String>,
    /// 用户移除后不应自动重新导入的项目路径。
    pub ignored: Vec<String>,
    /// 最近一次完整成功扫描的时间，Unix 毫秒。取消或本来源失败时保留旧值。
    pub last_scan: u64,
    /// 最近扫描错误，空字符串表示正常。
    pub error: String,
}

/// 单层分组，数组顺序即用户排序。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Group {
    /// 稳定分组标识。
    pub id: String,
    /// 非空且不重复的显示名称。
    pub name: String,
}

/// 外部程序配置，参数数组直接传给进程，不经 shell 拼接。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    /// 工具标识，用于全局默认和项目覆盖。
    pub id: String,
    /// 用户显示名称。
    pub name: String,
    /// editor、terminal 或 other。
    pub kind: String,
    /// 可执行文件绝对路径或 PATH 程序名。
    pub program: String,
    /// 保留参数边界的模板数组。
    pub args: Vec<String>,
    /// 工作目录模板。
    pub cwd: String,
    /// 是否可供选择和启动。
    pub enabled: bool,
    /// 是否作为额外常用操作显示。
    pub favorite: bool,
}

/// 全局偏好，不存储密钥或远程配置。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// light、dark 或 system。
    pub theme: String,
    /// 默认编辑器标识。
    pub editor_id: Option<String>,
    /// 默认终端标识。
    pub terminal_id: Option<String>,
    /// 启动时是否后台扫描，默认关闭。
    pub refresh_on_start: bool,
}

/// 版本化业务快照；SQLite 事务保证整体配置更新的原子性。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// 导出格式和数据库内快照版本。
    pub schema_version: u32,
    /// 按稳定标识关联的项目集合。
    pub projects: Vec<Project>,
    /// 按用户顺序扫描的来源集合。
    pub sources: Vec<Source>,
    /// 排序后的分组集合。
    pub groups: Vec<Group>,
    /// 排序后的启动器集合。
    pub tools: Vec<Tool>,
    /// 全局偏好。
    pub settings: Settings,
}

impl Default for Snapshot {
    /// 初次启动使用空项目列表和可编辑工具模板，不插入虚构项目。
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            projects: vec![],
            sources: vec![],
            groups: vec![],
            tools: vec![],
            settings: Settings {
                theme: "system".into(),
                editor_id: None,
                terminal_id: None,
                refresh_on_start: false,
            },
        }
    }
}

/// 获取单调不保证但可序列化的墙上时间，用于展示和排序。
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// 生成与文件路径无关的随机实体标识。
pub fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// 验证模板中的花括号变量，允许三个已定义的业务变量。
pub fn validate_template(value: &str) -> Result<(), String> {
    let stripped = value
        .replace("{project_path}", "")
        .replace("{project_name}", "")
        .replace("{project_alias}", "");
    if stripped.contains(['{', '}']) {
        return Err("启动参数含未知变量，请使用项目路径或名称变量".into());
    }
    if value.contains('\0') {
        return Err("启动参数不能包含空字符".into());
    }
    Ok(())
}

/// 校验导入文件和编辑结果的全部引用关系，在事务写入前执行。
pub fn validate(data: &Snapshot) -> Result<(), String> {
    if data.schema_version != SCHEMA_VERSION {
        return Err("不支持此配置版本".into());
    }
    if data.projects.len() > 100_000 {
        return Err("项目数量超过导入上限 100000".into());
    }
    for ids in [
        data.projects.iter().map(|p| &p.id).collect::<Vec<_>>(),
        data.sources.iter().map(|s| &s.id).collect(),
        data.groups.iter().map(|g| &g.id).collect(),
        data.tools.iter().map(|t| &t.id).collect(),
    ] {
        let mut seen = HashSet::new();
        for id in ids {
            if id.is_empty() || !seen.insert(id) {
                return Err("配置包含空标识或重复标识".into());
            }
        }
    }
    let group_exists = |id: &Option<String>| {
        id.as_ref()
            .is_none_or(|id| data.groups.iter().any(|g| &g.id == id))
    };
    let tool_exists = |id: &Option<String>, kind: &str| {
        id.as_ref()
            .is_none_or(|id| data.tools.iter().any(|t| &t.id == id && t.kind == kind))
    };
    let mut group_names = HashSet::new();
    for g in &data.groups {
        if g.name.trim().is_empty()
            || g.name.chars().count() > 30
            || !group_names.insert(g.name.trim().to_lowercase())
        {
            return Err("分组名称必须为 1～30 字且不能重复".into());
        }
    }
    let mut paths = HashSet::new();
    for p in &data.projects {
        if !std::path::Path::new(&p.path).is_absolute() || !paths.insert(&p.path) {
            return Err("项目路径必须为绝对路径且不能重复".into());
        }
        if p.alias.chars().count() > 80 || p.description.chars().count() > 500 {
            return Err("自定义项目名称最多 80 字，说明最多 500 字".into());
        }
        if !group_exists(&p.group_id)
            || !tool_exists(&p.editor_id, "editor")
            || !tool_exists(&p.terminal_id, "terminal")
            || p.source_ids
                .iter()
                .any(|id| !data.sources.iter().any(|s| &s.id == id))
        {
            return Err("项目引用了不存在的分组、来源或错误类型的工具".into());
        }
    }
    for s in &data.sources {
        if s.name.trim().is_empty()
            || !(1..=5).contains(&s.depth)
            || !std::path::Path::new(&s.path).is_absolute()
            || !group_exists(&s.group_id)
        {
            return Err("来源名称、路径、扫描深度或默认分组不合法".into());
        }
    }
    for t in &data.tools {
        if t.name.trim().is_empty()
            || t.name.chars().count() > 40
            || !["editor", "terminal", "other"].contains(&t.kind.as_str())
        {
            return Err("工具名称或类型不合法".into());
        }
        if t.enabled && t.program.trim().is_empty() {
            return Err("启用工具前请配置程序路径".into());
        }
        if t.program.contains('\0') || t.program.starts_with(['"', '\'']) {
            return Err("程序路径不要包含外层引号或空字符".into());
        }
        for arg in &t.args {
            validate_template(arg)?;
        }
        validate_template(&t.cwd)?;
    }
    if !["light", "dark", "system"].contains(&data.settings.theme.as_str())
        || !tool_exists(&data.settings.editor_id, "editor")
        || !tool_exists(&data.settings.terminal_id, "terminal")
    {
        return Err("主题或默认工具配置不合法".into());
    }
    Ok(())
}
