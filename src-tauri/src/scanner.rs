use crate::{
    model::{now, Project, Source},
    store::merge_project_at,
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

/// 每个来源从 16 项进度边界起步，保持小目录首次入库和进度反馈的粒度。
pub(crate) const SCAN_BATCH_SIZE: usize = 16;

/// 每次报告后将进度间隔翻倍，到 128 项封顶。锁内只合并这一批，最多提交一次快照；
/// 异常中断最多有这一批未提交，正常取消仍会保存已发现的尾批。
pub(crate) const MAX_SCAN_BATCH_SIZE: usize = 128;

/// 单批合并的最终分类，事务失败时整批计数都不进入已公布的进度。
#[derive(Default)]
pub(crate) struct BatchCounts {
    /// 新导入的项目数。
    pub added: usize,
    /// 已存在的项目数，包含恢复可用状态和补来源关联的项目。
    pub existing: usize,
    /// 按提交时来源的最新忽略列表跳过的项目数。
    pub skipped: usize,
}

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

impl Progress {
    /// 记录一次实际失败。各来源共用累计计数，来源自己的诊断只取本轮新增错误。
    fn fail(&mut self, error: String) {
        self.failed += 1;
        self.error = error;
    }
}

/// 同一份记录用于进度事件和 WebView 重载后的第一次读取。仅保留最后一轮，完全退出后失效。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScanStatus {
    /// 由当前页面为每次启动创建，区分前后两轮的回执、进度与取消请求。
    pub(crate) operation_id: String,
    /// 启动时的扫描范围，多来源扫描不能只显示最后一个来源的名称。
    pub(crate) scope: String,
    /// 请求已送达但任务仍可能正常完成，不等同于最终的 progress.cancelled。
    pub(crate) cancelling: bool,
    /// 最近一次对界面公布的进度，计数仅包含已成功提交的批次。
    pub(crate) progress: Progress,
}

impl AppState {
    /// 这把锁只保护可重建的进程内记录。持锁期间不访问磁盘、不发送事件、不等待数据库锁。
    pub(crate) fn scan_record(&self) -> std::sync::MutexGuard<'_, Option<ScanStatus>> {
        self.scan
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 工作区守卫已保证只有一个扫描写入者。重置取消标记与切换当前任务必须在同一临界区。
    pub(crate) fn begin_scan(&self, operation_id: String, scope: String) -> Result<(), String> {
        uuid::Uuid::parse_str(&operation_id).map_err(|_| "扫描任务标识无效，请重新发起扫描")?;
        let mut latest = self.scan_record();
        if latest
            .as_ref()
            .is_some_and(|last| last.progress.running || last.operation_id == operation_id)
        {
            return Err("请等待当前扫描结束，再重新发起扫描".into());
        }
        self.cancel.store(false, Ordering::SeqCst);
        *latest = Some(ScanStatus {
            operation_id,
            scope,
            cancelling: false,
            progress: Progress {
                running: true,
                ..Default::default()
            },
        });
        Ok(())
    }

    /// 在锁内同时核对任务标识与运行状态，释放后由目录遍历在边界检查原子标记。
    pub(crate) fn request_scan_cancel(&self, operation_id: &str) -> bool {
        let mut latest = self.scan_record();
        let Some(status) = latest.as_mut() else {
            return false;
        };
        if status.operation_id != operation_id || !status.progress.running {
            return false;
        }
        status.cancelling = true;
        self.cancel.store(true, Ordering::SeqCst);
        true
    }

    /// 只由持有工作区守卫的扫描调用。终态先写入内存，之后再释放守卫和发送事件。
    pub(crate) fn record_scan_progress(&self, progress: &Progress) -> ScanStatus {
        let mut latest = self.scan_record();
        let status = latest.as_mut().expect("扫描线程应已登记本轮任务");
        status.progress.clone_from(progress);
        status.cancelling &= progress.running;
        status.clone()
    }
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

/// 成功处理整批后才公布新增和已有数量，事务失败时保留上一批已提交的进度。
fn flush_entries(
    paths: &mut Vec<String>,
    progress: &mut Progress,
    found: &mut impl FnMut(&[String]) -> Result<BatchCounts, String>,
) -> Result<(), String> {
    if !paths.is_empty() {
        let counts = found(paths)?;
        debug_assert_eq!(counts.added + counts.existing + counts.skipped, paths.len());
        progress.added += counts.added;
        progress.existing += counts.existing;
        progress.skipped += counts.skipped;
        paths.clear();
    }
    Ok(())
}

/// 遍历单个来源，只读目录元信息；逐项响应取消，按进度边界分批交付已发现的项目。
pub(crate) fn walk_source(
    source: &Source,
    progress: &mut Progress,
    cancelled: impl Fn() -> bool,
    mut found: impl FnMut(&[String]) -> Result<BatchCounts, String>,
    mut report: impl FnMut(&Progress),
) -> Result<(), String> {
    let mut batch_size = SCAN_BATCH_SIZE;
    let mut paths = Vec::with_capacity(MAX_SCAN_BATCH_SIZE);
    let mut stack = vec![(PathBuf::from(&source.path), 0u8)];
    'walk: while let Some((directory, depth)) = stack.pop() {
        if cancelled() {
            progress.cancelled = true;
            break;
        }
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            // 根目录只打开一次。离线时中止该来源，不能把所有项目误标为失效。
            Err(e) if depth == 0 => return Err(format!("来源不可用：{e}")),
            Err(e) => {
                progress.fail(format!("无法读取目录 {}：{e}", directory.display()));
                continue;
            }
        };
        for entry in entries {
            if cancelled() {
                progress.cancelled = true;
                break 'walk;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    progress.fail(e.to_string());
                    continue;
                }
            };
            // DirEntry::metadata 不跟随符号链接，Windows 可复用枚举时获得的隐藏和重解析属性。
            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(e) => {
                    progress.fail(e.to_string());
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
                    progress.fail(e);
                    continue;
                }
            };
            // 忽略的是当前项目记录；只有排除规则、隐藏目录或联接才跳过整棵子树。
            if depth + 1 < source.depth {
                stack.push((PathBuf::from(&path), depth + 1));
            }
            // 初始来源的忽略列表可能已因移除、撤销或手动添加而变化，留到锁内统一判断。
            paths.push(path);
            // 进度在来源间累计，排除或隐藏项可能跨过进度边界，缓冲区始终另有硬上限。
            if progress.processed.is_multiple_of(batch_size) || paths.len() == batch_size {
                flush_entries(&mut paths, progress, &mut found)?;
                report(progress);
                batch_size = (batch_size * 2).min(MAX_SCAN_BATCH_SIZE);
            }
        }
    }
    // 正常结束或取消时，已遍历的尾批仍落盘。取消之后不再访问新目录。
    let result = flush_entries(&mut paths, progress, &mut found);
    // 最后一项的进度回调或尾批落盘期间也可能收到取消，此时已没有下一轮遍历来检查。
    progress.cancelled |= cancelled();
    result
}

/// 只为本批路径建索引。锁内各遍历一次最新忽略列表和项目清单，索引不跨批次复用。
/// 键保持规范路径原有的大小写；同一批次重复命中时读取已合并的结果，保留首次发现顺序。
pub(crate) fn merge_scan_batch(
    state: &AppState,
    source: &Source,
    paths: &[String],
) -> Result<BatchCounts, String> {
    debug_assert!(paths.len() <= MAX_SCAN_BATCH_SIZE);
    let mut positions: HashMap<&str, Option<usize>> =
        paths.iter().map(|path| (path.as_str(), None)).collect();
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    let current_source = store
        .data
        .sources
        .iter()
        .find(|s| s.id == source.id)
        .ok_or("来源不存在")?;
    // 删掉忽略项后，键缺失表示跳过，值为空表示尚未匹配到项目。
    for ignored in &current_source.ignored {
        positions.remove(ignored.as_str());
    }
    // 已提交快照中的项目路径经过唯一性校验。全部忽略或已找齐时不必再遍历后续项目。
    let mut unmatched = positions.len();
    for (index, project) in store.data.projects.iter().enumerate() {
        if unmatched == 0 {
            break;
        }
        if let Some(position) = positions.get_mut(project.path.as_str()) {
            *position = Some(index);
            unmatched -= 1;
        }
    }
    let mut next = None;
    let mut counts = BatchCounts::default();
    for path in paths {
        let Some(position) = positions.get_mut(path.as_str()) else {
            counts.skipped += 1;
            continue;
        };
        if let Some(index) = *position {
            let current = next.as_ref().unwrap_or(&store.data);
            let project = &current.projects[index];
            if project.available && project.source_ids.contains(&current_source.id) {
                counts.existing += 1;
                continue;
            }
        }
        // 副本只会追加项目或补充原位置的资料，不移动已有元素，索引在本次持锁期间有效。
        let snapshot = next.get_or_insert_with(|| store.data.clone());
        if merge_project_at(snapshot, path.clone(), Some(current_source), *position) {
            *position = Some(snapshot.projects.len() - 1);
            counts.added += 1;
        } else {
            counts.existing += 1;
        }
    }
    if let Some(snapshot) = next {
        store.commit(snapshot)?;
    }
    Ok(counts)
}

/// 按批次合并目录。获取数据锁后读取最新快照，整批无变化时不复制也不写库。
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
        |paths| merge_scan_batch(state, source, paths),
        report,
    )
}

/// 处理一个来源的遍历、复查和状态保存。进度发送与目录探测均在数据锁外执行。
/// 即使遍历因写盘失败中断，也应尝试保存诊断，方便下次扫描定位故障。
pub(crate) fn scan_source(
    state: &AppState,
    source: &Source,
    progress: &mut Progress,
    report: impl FnMut(&Progress),
    is_dir: impl Fn(&Path) -> bool,
) {
    let previous_failures = progress.failed;
    let result = scan_entries(state, source, progress, report).and_then(|()| {
        if progress.cancelled || state.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        refresh_availability(state, |p| p.source_ids.contains(&source.id), is_dir)
    });
    if let Err(error) = result {
        progress.fail(error);
    }
    if let Err(error) = finish_source(state, source, progress, previous_failures) {
        progress.fail(error);
    }
}

/// 只有完整成功才推进最近完成时间。失败保留旧时间并记录本来源的错误；
/// 取消（包括复查期间取消）保留原时间和诊断，不额外提交快照。
fn finish_source(
    state: &AppState,
    source: &Source,
    progress: &mut Progress,
    previous_failures: usize,
) -> Result<(), String> {
    progress.cancelled |= state.cancel.load(Ordering::Relaxed);
    if progress.cancelled {
        return Ok(());
    }
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    let index = store
        .data
        .sources
        .iter()
        .position(|s| s.id == source.id)
        .ok_or("来源不存在")?;
    let failed = progress.failed > previous_failures;
    if failed && store.data.sources[index].error == progress.error {
        return Ok(());
    }
    let mut next = store.data.clone();
    let current = &mut next.sources[index];
    if failed {
        current.error.clone_from(&progress.error);
    } else {
        current.last_scan = now();
        current.error.clear();
    }
    // 等待其他编辑释放数据锁、复制大快照期间也可能收到取消，提交前再确认一次。
    if state.cancel.load(Ordering::Relaxed) {
        progress.cancelled = true;
        return Ok(());
    }
    store.commit(next)
}

/// 在锁外逐项探测目录，只向当前仍指向同一路径的记录写回差异，保留并发编辑和路径修正。
pub(crate) fn refresh_availability(
    state: &AppState,
    include: impl Fn(&Project) -> bool,
    is_dir: impl Fn(&Path) -> bool,
) -> Result<(), String> {
    let paths: Vec<_> = state
        .store
        .lock()
        .map_err(|_| "数据锁异常")?
        .data
        .projects
        .iter()
        .take_while(|_| !state.cancel.load(Ordering::Relaxed))
        .filter(|p| include(p))
        .map(|p| (p.id.clone(), p.path.clone(), p.available))
        .collect();
    let mut results = HashMap::new();
    for (id, path, previous) in paths {
        if state.cancel.load(Ordering::Relaxed) {
            break;
        }
        let available = is_dir(Path::new(&path));
        // 没有变化时不覆盖探测期间其他操作写入的状态，也不为全量重扫复制快照。
        if available != previous {
            results.insert(id, (path, available));
        }
    }
    if results.is_empty() {
        return Ok(());
    }
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    let mut next = None;
    for (index, project) in store.data.projects.iter().enumerate() {
        if let Some((path, available)) = results.get(&project.id) {
            if &project.path == path && project.available != *available {
                let snapshot = next.get_or_insert_with(|| store.data.clone());
                snapshot.projects[index].available = *available;
            }
        }
    }
    if let Some(next) = next {
        store.commit(next)?;
    }
    Ok(())
}

/// 后台顺序扫描来源，逐项检查取消，允许在批次间编辑项目。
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
    // 按批保存同一份进度后再广播，页面暂时不存在时也能恢复。
    let report = |value: &Progress| {
        let _ = app.emit("scan-progress", state.record_scan_progress(value));
    };
    if refresh_all {
        progress.source = "项目目录状态".into();
        report(&progress);
        if let Err(error) = refresh_availability(
            &state,
            |p| !p.source_ids.iter().any(|id| enabled_ids.contains(id)),
            Path::is_dir,
        ) {
            progress.fail(error);
        }
        progress.cancelled |= state.cancel.load(Ordering::Relaxed);
    }
    for source in sources {
        if state.cancel.load(Ordering::Relaxed) {
            progress.cancelled = true;
            break;
        }
        progress.source = source.name.clone();
        report(&progress);
        scan_source(&state, &source, &mut progress, report, Path::is_dir);
    }
    // 最后一个来源已确认完成后才送达的取消不能把已完成的扫描改成已取消。
    progress.running = false;
    let finished = state.record_scan_progress(&progress);
    drop(operation);
    let _ = app.emit("scan-progress", finished);
}
