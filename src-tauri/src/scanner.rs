use crate::{
    model::{now, Source},
    store::merge_project,
    AppState,
};
use serde::Serialize;
use std::{fs, path::PathBuf, sync::atomic::Ordering};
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
            if source.ignored.contains(&path) {
                progress.skipped += 1;
                continue;
            }
            if found(path.clone())? {
                progress.added += 1;
            } else {
                progress.existing += 1;
            }
            if depth + 1 < source.depth {
                stack.push((PathBuf::from(path), depth + 1));
            }
            if progress.processed % 16 == 0 {
                report(progress);
            }
        }
    }
    Ok(())
}

/// 将可独立测试的目录遍历绑定到真实数据事务与 Tauri 事件。
fn scan_source(app: &AppHandle, source: &Source, progress: &mut Progress) -> Result<(), String> {
    let state = app.state::<AppState>();
    walk_source(
        source,
        progress,
        || state.cancel.load(Ordering::Relaxed),
        |path| {
            let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
            let mut next = store.data.clone();
            // 读取当前忽略项，允许用户在扫描进行中移除项目而不被再次导入。
            let current_source = next
                .sources
                .iter()
                .find(|s| s.id == source.id)
                .cloned()
                .ok_or("来源不存在")?;
            if current_source.ignored.contains(&path) {
                return Ok(false);
            }
            let added = merge_project(&mut next, path, Some(&current_source));
            // ponytail: 千项目规模采用每项目短事务；性能基线不达标时再批量提交。
            store.commit(next)?;
            Ok(added)
        },
        |progress| {
            let _ = app.emit("scan-progress", progress);
        },
    )?;
    if !progress.cancelled {
        let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
        let mut next = store.data.clone();
        for p in next
            .projects
            .iter_mut()
            .filter(|p| p.source_ids.contains(&source.id))
        {
            p.available = std::path::Path::new(&p.path).is_dir();
        }
        store.commit(next)?;
    }
    Ok(())
}

/// 后台顺序扫描来源，取消与编辑动作可以在项目边界穿插执行。
pub fn run(app: AppHandle, sources: Vec<Source>) {
    let state = app.state::<AppState>();
    let mut progress = Progress {
        running: true,
        ..Default::default()
    };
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
    state.scanning.store(false, Ordering::SeqCst);
    let _ = app.emit("scan-progress", &progress);
}
