use crate::{
    model::{now, Project, Source},
    store::merge_project,
    AppState, WorkspaceOperation,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};
use tauri::{AppHandle, Emitter, Manager};

/// 扫描进度事件，不伪造无法确定的总进度百分比。
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// 是否还有扫描任务正在执行。
    pub running: bool,
    /// 当前来源名称。
    pub source: String,
    /// 访问的目录数。
    pub processed: usize,
    /// 新导入项目数。
    pub added: usize,
    /// 已存在项目数。
    pub existing: usize,
    /// 排除、隐藏或忽略目录数。
    pub skipped: usize,
    /// 无法访问或落盘失败数。
    pub failed: usize,
    /// 是否由用户取消。
    pub cancelled: bool,
    /// 最近一次错误，完整汇总由来源设置展示。
    pub error: String,
}

/// Windows 的隐藏和重解析点属性分别用于过滤与防止目录联接循环。
fn attributes(metadata: &fs::Metadata) -> (bool, bool) {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let value = metadata.file_attributes();
        (value & 0x2 != 0, value & 0x400 != 0)
    }
    #[cfg(not(windows))]
    {
        (false, metadata.file_type().is_symlink())
    }
}

/// 遍历单个来源，只读目录元信息，扫描期间不读取项目源码。
pub(crate) fn walk_source(
    source: &Source,
    progress: &mut Progress,
    cancelled: impl Fn() -> bool,
    mut found: impl FnMut(String) -> Result<bool, String>,
    mut report: impl FnMut(&Progress),
) -> Result<(), String> {
    // 根目录不可访问时不刷新原项目可用状态，避免将离线盘误判成删除。
    fs::read_dir(&source.path).map_err(|e| format!("来源不可用：{e}"))?;
    let mut stack = vec![(PathBuf::from(&source.path), 0u8)];
    while let Some((directory, depth)) = stack.pop() {
        if cancelled() {
            progress.cancelled = true;
            break;
        }
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(e) => {
                progress.failed += 1;
                progress.error = format!("无法读取目录 {}：{e}", directory.display());
                continue;
            }
        };
        for entry in entries {
            if cancelled() {
                progress.cancelled = true;
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    progress.failed += 1;
                    progress.error = e.to_string();
                    continue;
                }
            };
            let metadata = match fs::symlink_metadata(entry.path()) {
                Ok(m) => m,
                Err(e) => {
                    progress.failed += 1;
                    progress.error = e.to_string();
                    continue;
                }
            };
            let (hidden, linked) = attributes(&metadata);
            if linked || metadata.file_type().is_symlink() {
                progress.skipped += 1;
                continue;
            }
            if !metadata.is_dir() {
                continue;
            }
            progress.processed += 1;
            let name = entry.file_name().to_string_lossy().into_owned();
            if source
                .excludes
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&name))
                || (source.skip_hidden && (hidden || name.starts_with('.')))
            {
                progress.skipped += 1;
                continue;
            }
            let path = match crate::store::normalize(&entry.path().to_string_lossy()) {
                Ok(p) => p,
                Err(e) => {
                    progress.failed += 1;
                    progress.error = e;
                    continue;
                }
            };
            // 忽略的是当前项目记录；只有排除规则、隐藏目录或联接才跳过整棵子树。
            if depth + 1 < source.depth {
                stack.push((PathBuf::from(&path), depth + 1));
            }
            if source.ignored.contains(&path) {
                progress.skipped += 1;
                continue;
            }
            if found(path)? {
                progress.added += 1;
            } else {
                progress.existing += 1;
            }
            if progress.processed % 16 == 0 {
                report(progress);
            }
        }
    }
    Ok(())
}

/// 遍历来源并逐个合并命中的目录。进度由调用方转发，收尾的可用性复查独立执行。
pub(crate) fn scan_entries(
    state: &AppState,
    source: &Source,
    progress: &mut Progress,
    report: impl FnMut(&Progress),
) -> Result<(), String> {
    walk_source(
        source,
        progress,
        || state.cancel.load(Ordering::Relaxed),
        |path| {
            let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
            // 遍历开始后用户仍可移除项目，必须先核对锁内最新的来源和忽略项。
            let current_source = store
                .data
                .sources
                .iter()
                .find(|s| s.id == source.id)
                .ok_or("来源不存在")?;
            if current_source.ignored.contains(&path) {
                return Ok(false);
            }
            // 与 merge_project 的路径比较和合并规则保持一致。无变化时仍计为已有项目，
            // 在复制快照前返回，省去整份数据的校验、序列化与 SQLite 写入。
            if store.data.projects.iter().any(|project| {
                project.path == path
                    && project.available
                    && project.source_ids.contains(&current_source.id)
            }) {
                return Ok(false);
            }
            // 新增、恢复可用及补关联仍在同一把锁内基于最新快照逐项提交。
            let mut next = store.data.clone();
            let added = merge_project(&mut next, path, Some(current_source));
            store.commit(next)?;
            Ok(added)
        },
        report,
    )
}

/// 向工作台转发扫描进度，仅在遍历正常结束后复查本来源的项目目录。
fn scan_source(app: &AppHandle, source: &Source, progress: &mut Progress) -> Result<(), String> {
    let state = app.state::<AppState>();
    scan_entries(&state, source, progress, |progress| {
        let _ = app.emit("scan-progress", progress);
    })?;
    if !progress.cancelled {
        refresh_availability(&state, |p| p.source_ids.contains(&source.id))?;
    }
    Ok(())
}

/// 在锁外探测目录，只向当前仍指向同一路径的记录写回差异，保留并发编辑和路径修正。
pub(crate) fn refresh_availability(
    state: &AppState,
    include: impl Fn(&Project) -> bool,
) -> Result<(), String> {
    let paths: Vec<_> = state
        .store
        .lock()
        .map_err(|_| "数据锁异常")?
        .data
        .projects
        .iter()
        .filter(|p| include(p))
        .map(|p| (p.id.clone(), p.path.clone()))
        .collect();
    let mut results = HashMap::new();
    for (id, path) in paths {
        if state.cancel.load(Ordering::Relaxed) {
            break;
        }
        let available = Path::new(&path).is_dir();
        results.insert(id, (path, available));
    }
    if results.is_empty() {
        return Ok(());
    }
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    let mut next = store.data.clone();
    let mut changed = false;
    for project in &mut next.projects {
        if let Some((path, available)) = results.get(&project.id) {
            if &project.path == path && project.available != *available {
                project.available = *available;
                changed = true;
            }
        }
    }
    if changed {
        store.commit(next)?;
    }
    Ok(())
}

/// 后台顺序扫描来源，取消与编辑动作可以在项目边界穿插执行。
pub(crate) fn run(
    app: AppHandle,
    sources: Vec<Source>,
    refresh_all: bool,
    operation: WorkspaceOperation,
) {
    let state = app.state::<AppState>();
    let mut progress = Progress {
        running: true,
        ..Default::default()
    };
    // 没有启用来源负责的记录（包括纯手动项目）也能通过工作台“刷新”恢复状态。
    let enabled_ids: HashSet<_> = sources.iter().map(|s| s.id.clone()).collect();
    if refresh_all {
        progress.source = "项目目录状态".into();
        let _ = app.emit("scan-progress", &progress);
        if let Err(error) = refresh_availability(&state, |p| {
            !p.source_ids.iter().any(|id| enabled_ids.contains(id))
        }) {
            progress.failed += 1;
            progress.error = error;
        }
    }
    for source in sources {
        if state.cancel.load(Ordering::Relaxed) {
            progress.cancelled = true;
            break;
        }
        progress.source = source.name.clone();
        let _ = app.emit("scan-progress", &progress);
        let previous_failures = progress.failed;
        let result = scan_source(&app, &source, &mut progress);
        let source_error = result.as_ref().err().cloned().unwrap_or_else(|| {
            if progress.failed > previous_failures {
                progress.error.clone()
            } else {
                String::new()
            }
        });
        if let Err(error) = result {
            progress.failed += 1;
            progress.error = error;
        }
        if let Ok(mut store) = state.store.lock() {
            let mut next = store.data.clone();
            if let Some(s) = next.sources.iter_mut().find(|s| s.id == source.id) {
                if !progress.cancelled {
                    s.last_scan = now();
                }
                s.error = source_error;
            }
            if let Err(error) = store.commit(next) {
                progress.failed += 1;
                progress.error = error;
            }
        }
    }
    progress.running = false;
    progress.cancelled |= state.cancel.load(Ordering::Relaxed);
    drop(operation);
    let _ = app.emit("scan-progress", &progress);
}
