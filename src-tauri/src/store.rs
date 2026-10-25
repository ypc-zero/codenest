use crate::model::*;
use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

/// 数据库连接与当前快照；通过外层 Mutex 串行化每次短事务。
pub struct Store {
    /// 只有此连接写入业务数据，避免多个快照互相覆盖。
    connection: Connection,
    /// 最近成功提交的内存快照。
    pub data: Snapshot,
    /// 用户应用数据目录，备份存放在同目录。
    pub directory: PathBuf,
}

impl Store {
    /// 打开或创建 SQLite 数据库；遇到未知配置版本时返回错误而不重置用户数据。
    pub fn open(directory: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
        let connection =
            Connection::open(directory.join("projects.sqlite3")).map_err(|e| e.to_string())?;
        connection.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS application_state (id INTEGER PRIMARY KEY CHECK(id=1), payload TEXT NOT NULL);").map_err(|e| e.to_string())?;
        let saved: Option<String> = connection
            .query_row(
                "SELECT payload FROM application_state WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let mut data = match saved {
            Some(json) => {
                serde_json::from_str(&json).map_err(|e| format!("数据库中的配置无法读取：{e}"))?
            }
            None => {
                let mut data = Snapshot::default();
                data.tools = crate::launcher::defaults();
                data.settings.editor_id = data
                    .tools
                    .iter()
                    .find(|t| t.kind == "editor" && t.enabled)
                    .map(|t| t.id.clone());
                data.settings.terminal_id = data
                    .tools
                    .iter()
                    .find(|t| t.kind == "terminal" && t.enabled)
                    .map(|t| t.id.clone());
                data
            }
        };
        validate(&data)?;
        for project in &mut data.projects {
            project.available = Path::new(&project.path).is_dir();
        }
        Ok(Self {
            connection,
            data,
            directory,
        })
    }

    /// 先验证并事务落盘，再替换内存状态，写入失败不会假装保存成功。
    pub fn commit(&mut self, next: Snapshot) -> Result<(), String> {
        validate(&next)?;
        let json = serde_json::to_string(&next).map_err(|e| e.to_string())?;
        let transaction = self.connection.transaction().map_err(|e| e.to_string())?;
        transaction.execute("INSERT INTO application_state(id,payload) VALUES(1,?1) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload", [json]).map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        self.data = next;
        Ok(())
    }

    /// 导入前保存可直接重新导入的 JSON 备份，失败则停止导入。
    pub fn backup(&self) -> Result<(), String> {
        let file = self
            .directory
            .join(format!("backup-{}-{}.json", now(), id()));
        fs::write(
            file,
            serde_json::to_vec_pretty(&self.data).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("备份失败：{e}"))
    }
}

/// 前端允许发起的业务动作，禁止通用 shell 和任意 SQL。
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// 添加单个真实目录。
    AddProject { path: String },
    /// 仅更新用户可编辑资料，不接受前端篡改来源和时间。
    SaveProject { project: Project },
    /// 修正路径但保留项目身份和备注。
    RepairProject { id: String, path: String },
    /// 移除管理记录，并给每个关联来源添加忽略项。
    RemoveProjects { ids: Vec<String> },
    /// 批量分组或收藏；change_group 区分不修改和移入未分组。
    BatchProjects {
        ids: Vec<String>,
        change_group: bool,
        group_id: Option<String>,
        favorite: Option<bool>,
    },
    /// 新增或编辑来源扫描规则。
    SaveSource { source: Source },
    /// 移除来源；可清理其独占且非手动的项目记录。
    RemoveSource { id: String, remove_projects: bool },
    /// 恢复来源忽略项，空路径表示全部恢复。
    RestoreIgnored { id: String, path: Option<String> },
    /// 新增或编辑分组。
    SaveGroup { group: Group },
    /// 删除分组并将项目移入未分组。
    RemoveGroup { id: String },
    /// 分组上下移动，direction 只接受 -1 或 1。
    MoveGroup { id: String, direction: i32 },
    /// 新增或编辑可执行工具。
    SaveTool { tool: Tool },
    /// 删除工具并清理所有引用。
    RemoveTool { id: String },
    /// 调整工具按钮与菜单顺序。
    MoveTool { id: String, direction: i32 },
    /// 更新全局偏好。
    SaveSettings { settings: Settings },
}

/// 获得真实目录绝对路径，去除 Windows 扩展路径前缀供外部工具使用。
pub fn normalize(path: &str) -> Result<String, String> {
    let canonical = fs::canonicalize(path).map_err(|e| format!("无法访问目录：{e}"))?;
    if !canonical.is_dir() {
        return Err("请选择文件夹，而不是文件".into());
    }
    let value = canonical.to_string_lossy().into_owned();
    Ok(if let Some(unc) = value.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{unc}")
    } else {
        value.strip_prefix("\\\\?\\").unwrap_or(&value).to_string()
    })
}

/// 把目录合并进快照；已有项目只补来源和可用状态，保留所有用户资料。
pub fn merge_project(data: &mut Snapshot, path: String, source: Option<&Source>) -> bool {
    if let Some(project) = data.projects.iter_mut().find(|p| p.path == path) {
        project.available = true;
        if let Some(s) = source {
            if !project.source_ids.contains(&s.id) {
                project.source_ids.push(s.id.clone());
            }
        } else {
            project.manual = true;
        }
        return false;
    }
    let name = Path::new(&path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());
    data.projects.push(Project {
        id: id(),
        name,
        path,
        alias: String::new(),
        description: String::new(),
        group_id: source.and_then(|s| s.group_id.clone()),
        favorite: false,
        source_ids: source.map(|s| vec![s.id.clone()]).unwrap_or_default(),
        manual: source.is_none(),
        available: true,
        created_at: now(),
        updated_at: now(),
        last_opened: 0,
        editor_id: None,
        terminal_id: None,
    });
    true
}

/// 应用单个经过限定的编辑动作，所有动作均在克隆快照上执行以支持失败回滚。
pub fn apply(data: &mut Snapshot, action: Action) -> Result<(), String> {
    match action {
        Action::AddProject { path } => {
            let path = normalize(&path)?;
            for source in &mut data.sources {
                source.ignored.retain(|p| p != &path);
            }
            merge_project(data, path, None);
        }
        Action::SaveProject { project } => {
            let target = data
                .projects
                .iter_mut()
                .find(|p| p.id == project.id)
                .ok_or("项目不存在")?;
            target.alias = project.alias;
            target.description = project.description;
            target.group_id = project.group_id;
            target.favorite = project.favorite;
            target.editor_id = project.editor_id;
            target.terminal_id = project.terminal_id;
            target.updated_at = now();
        }
        Action::RepairProject { id, path } => {
            let path = normalize(&path)?;
            if data.projects.iter().any(|p| p.id != id && p.path == path) {
                return Err("此路径已经由另一个项目使用".into());
            }
            let p = data
                .projects
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or("项目不存在")?;
            p.name = Path::new(&path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            p.path = path;
            p.available = true;
            p.updated_at = now();
        }
        Action::RemoveProjects { ids } => {
            for p in data.projects.iter().filter(|p| ids.contains(&p.id)) {
                for s in data
                    .sources
                    .iter_mut()
                    .filter(|s| p.source_ids.contains(&s.id))
                {
                    if !s.ignored.contains(&p.path) {
                        s.ignored.push(p.path.clone());
                    }
                }
            }
            data.projects.retain(|p| !ids.contains(&p.id));
        }
        Action::BatchProjects {
            ids,
            change_group,
            group_id,
            favorite,
        } => {
            for p in data.projects.iter_mut().filter(|p| ids.contains(&p.id)) {
                if change_group {
                    p.group_id = group_id.clone();
                }
                if let Some(value) = favorite {
                    p.favorite = value;
                }
                p.updated_at = now();
            }
        }
        Action::SaveSource { mut source } => {
            let existing = data.sources.iter().find(|s| s.id == source.id).cloned();
            // 离线来源仍允许停用或编辑规则；只有新建或修改路径时要求目录可访问。
            if existing.as_ref().is_none_or(|s| s.path != source.path) {
                source.path = normalize(&source.path)?;
            }
            if data
                .sources
                .iter()
                .any(|s| s.id != source.id && s.path == source.path)
            {
                return Err("此来源目录已经存在".into());
            }
            if let Some(old) = existing {
                source.ignored = old.ignored;
                source.last_scan = old.last_scan;
                source.error = old.error;
            }
            if let Some(target) = data.sources.iter_mut().find(|s| s.id == source.id) {
                *target = source;
            } else {
                source.ignored.clear();
                source.last_scan = 0;
                source.error.clear();
                data.sources.push(source);
            }
        }
        Action::RemoveSource {
            id,
            remove_projects,
        } => {
            data.sources.retain(|s| s.id != id);
            if remove_projects {
                data.projects
                    .retain(|p| p.manual || !p.source_ids.contains(&id) || p.source_ids.len() > 1);
            }
            for p in &mut data.projects {
                p.source_ids.retain(|s| s != &id);
            }
        }
        Action::RestoreIgnored { id, path } => {
            let s = data
                .sources
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or("来源不存在")?;
            if let Some(path) = path {
                s.ignored.retain(|p| p != &path);
            } else {
                s.ignored.clear();
            }
        }
        Action::SaveGroup { mut group } => {
            group.name = group.name.trim().into();
            if let Some(g) = data.groups.iter_mut().find(|g| g.id == group.id) {
                *g = group;
            } else {
                data.groups.push(group);
            }
        }
        Action::RemoveGroup { id } => {
            data.groups.retain(|g| g.id != id);
            for p in &mut data.projects {
                if p.group_id.as_ref() == Some(&id) {
                    p.group_id = None;
                }
            }
            for s in &mut data.sources {
                if s.group_id.as_ref() == Some(&id) {
                    s.group_id = None;
                }
            }
        }
        Action::MoveGroup { id, direction } => {
            if let Some(index) = data.groups.iter().position(|g| g.id == id) {
                move_item(&mut data.groups, index, direction)?;
            }
        }
        Action::SaveTool { tool } => {
            if let Some(t) = data.tools.iter_mut().find(|t| t.id == tool.id) {
                *t = tool;
            } else {
                data.tools.push(tool);
            }
        }
        Action::RemoveTool { id } => {
            data.tools.retain(|t| t.id != id);
            if data.settings.editor_id.as_ref() == Some(&id) {
                data.settings.editor_id = None;
            }
            if data.settings.terminal_id.as_ref() == Some(&id) {
                data.settings.terminal_id = None;
            }
            for p in &mut data.projects {
                if p.editor_id.as_ref() == Some(&id) {
                    p.editor_id = None;
                }
                if p.terminal_id.as_ref() == Some(&id) {
                    p.terminal_id = None;
                }
            }
        }
        Action::MoveTool { id, direction } => {
            if let Some(index) = data.tools.iter().position(|t| t.id == id) {
                move_item(&mut data.tools, index, direction)?;
            }
        }
        Action::SaveSettings { settings } => data.settings = settings,
    }
    validate(data)
}

/// 在有界数组中移动一项；边界操作保持原排序。
fn move_item<T>(items: &mut [T], index: usize, direction: i32) -> Result<(), String> {
    if ![-1, 1].contains(&direction) {
        return Err("排序方向不合法".into());
    }
    let next = index as i32 + direction;
    if next >= 0 && next < items.len() as i32 {
        items.swap(index, next as usize);
    }
    Ok(())
}
