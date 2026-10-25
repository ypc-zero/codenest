mod launcher;
mod model;
mod scanner;
mod store;

use model::{now, Snapshot};
use std::{
    fs,
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};
use store::{Action, Store};
use tauri::{Manager, State};

/// 应用级共享状态，锁只覆盖业务快照与短 SQLite 事务。
pub struct AppState {
    /// 持久化存储。
    store: Mutex<Store>,
    /// 防止重复启动扫描。
    scanning: AtomicBool,
    /// 用户取消请求，后台遍历在每个目录边界读取。
    cancel: AtomicBool,
}

/// 获取最近一次提交的数据快照。
#[tauri::command]
async fn get_snapshot(state: State<'_, AppState>) -> Result<Snapshot, String> {
    Ok(state.store.lock().map_err(|_| "数据锁异常")?.data.clone())
}

/// 编辑操作串行提交；扫描时禁止修改来源结构，避免来源规则中途变化。
#[tauri::command]
async fn apply_action(state: State<'_, AppState>, action: Action) -> Result<Snapshot, String> {
    if state.scanning.load(Ordering::SeqCst)
        && matches!(
            action,
            Action::SaveSource { .. } | Action::RemoveSource { .. } | Action::RestoreIgnored { .. }
        )
    {
        return Err("请先取消扫描，再修改项目来源".into());
    }
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    let mut next = store.data.clone();
    store::apply(&mut next, action)?;
    store.commit(next)?;
    Ok(store.data.clone())
}

/// 扫描请求立即返回，耗时目录访问在阻塞任务池运行并发送进度事件。
#[tauri::command]
async fn start_scan(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    source_id: Option<String>,
) -> Result<(), String> {
    if state
        .scanning
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("已有扫描正在进行".into());
    }
    let sources = match state.store.lock() {
        Ok(store) => store
            .data
            .sources
            .iter()
            .filter(|s| s.enabled && source_id.as_ref().is_none_or(|id| &s.id == id))
            .cloned()
            .collect::<Vec<_>>(),
        Err(_) => {
            state.scanning.store(false, Ordering::SeqCst);
            return Err("数据锁异常".into());
        }
    };
    if sources.is_empty() {
        state.scanning.store(false, Ordering::SeqCst);
        return Err("没有可扫描的启用来源，请先添加目录".into());
    }
    state.cancel.store(false, Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || scanner::run(app, sources));
    Ok(())
}

/// 请求取消，不删除已导入的数据。
#[tauri::command]
fn cancel_scan(state: State<'_, AppState>) {
    state.cancel.store(true, Ordering::SeqCst);
}

/// 只允许启动数据库中已保存的工具与项目组合。
#[tauri::command]
async fn open_project(
    state: State<'_, AppState>,
    project_id: String,
    tool_id: String,
) -> Result<Snapshot, String> {
    let (project, tool) = {
        let store = state.store.lock().map_err(|_| "数据锁异常")?;
        (
            store
                .data
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .cloned()
                .ok_or("项目不存在")?,
            store
                .data
                .tools
                .iter()
                .find(|t| t.id == tool_id)
                .cloned()
                .ok_or("工具不存在")?,
        )
    };
    launcher::launch(&tool, &project)?;
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    let mut next = store.data.clone();
    if let Some(p) = next.projects.iter_mut().find(|p| p.id == project_id) {
        p.last_opened = now();
        p.available = true;
    }
    store.commit(next)?;
    Ok(store.data.clone())
}

/// 返回数据位置用于设置页展示。
#[tauri::command]
fn data_directory(state: State<'_, AppState>) -> Result<String, String> {
    Ok(state
        .store
        .lock()
        .map_err(|_| "数据锁异常")?
        .directory
        .to_string_lossy()
        .into_owned())
}

/// 在文件资源管理器中打开应用数据目录，不接受任意外部命令。
#[tauri::command]
fn reveal_data(state: State<'_, AppState>) -> Result<(), String> {
    let directory = state
        .store
        .lock()
        .map_err(|_| "数据锁异常")?
        .directory
        .clone();
    let mut data = Snapshot::default();
    store::merge_project(&mut data, directory.to_string_lossy().into_owned(), None);
    let explorer = launcher::defaults()
        .into_iter()
        .find(|t| t.id == "explorer")
        .ok_or("文件管理器不可用")?;
    launcher::launch(&explorer, &data.projects[0])
}

/// 将配置导出至原生保存对话框选中的位置，不导出任何项目源文件。
#[tauri::command]
async fn export_config(state: State<'_, AppState>, path: String) -> Result<(), String> {
    let store = state.store.lock().map_err(|_| "数据锁异常")?;
    if std::path::Path::new(&path)
        .extension()
        .is_none_or(|e| !e.eq_ignore_ascii_case("json"))
    {
        return Err("请选择 .json 文件".into());
    }
    let bytes = serde_json::to_vec_pretty(&store.data).map_err(|e| e.to_string())?;
    fs::write(path, bytes).map_err(|e| format!("导出失败：{e}"))
}

/// 有界读取导入文件，仅预览和验证，不执行配置中的程序或扫描。
#[tauri::command]
async fn preview_import(path: String) -> Result<Snapshot, String> {
    if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 50 * 1024 * 1024 {
        return Err("配置文件不能超过 50MB".into());
    }
    let data: Snapshot = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("JSON 格式错误：{e}"))?;
    model::validate(&data)?;
    Ok(data)
}

/// 用户确认后替换预览过的配置，先备份且不触发任何启动或扫描。
#[tauri::command]
async fn import_config(state: State<'_, AppState>, mut data: Snapshot) -> Result<Snapshot, String> {
    if state.scanning.load(Ordering::SeqCst) {
        return Err("请先取消扫描，再导入配置".into());
    }
    model::validate(&data)?;
    for p in &mut data.projects {
        p.available = std::path::Path::new(&p.path).is_dir();
    }
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    store.backup()?;
    store.commit(data)?;
    Ok(store.data.clone())
}

/// 初始化用户级数据目录与最小权限插件，然后启动 Windows 窗口。
pub fn run() {
    tauri::Builder::default()
        // 复用已运行窗口，防止两个内存快照同时写入同一数据库。
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let directory = app.path().app_local_data_dir()?;
            let store = Store::open(directory).map_err(std::io::Error::other)?;
            app.manage(AppState {
                store: Mutex::new(store),
                scanning: AtomicBool::new(false),
                cancel: AtomicBool::new(false),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            apply_action,
            start_scan,
            cancel_scan,
            open_project,
            data_directory,
            reveal_data,
            export_config,
            preview_import,
            import_config
        ])
        .run(tauri::generate_context!())
        .expect("Fast Project 启动失败，请检查用户数据目录权限");
}

#[cfg(test)]
mod tests;
