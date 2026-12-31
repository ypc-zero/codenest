mod git;
mod launcher;
mod model;
mod scanner;
mod store;
mod worktree_commands;

use model::{now, Snapshot};
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use store::{Action, Store};
use tauri::{Manager, State};

/// 应用级共享状态，锁只覆盖业务快照与短 SQLite 事务。
pub struct AppState {
    /// 持久化存储。
    store: Mutex<Store>,
    /// 扫描、克隆、替换配置和修改来源共用的排他标记。
    operation_busy: Arc<AtomicBool>,
    /// 用户取消请求，后台遍历在每个目录边界读取。
    cancel: AtomicBool,
    /// 只在当前进程保留一次扫描，供重新挂载的工作台恢复；不写入数据库或导出文件。
    scan: Mutex<Option<scanner::ScanStatus>>,
}

/// 操作开始前占用标记；所有退出路径（包括扫描线程提前退出）都会释放。
pub(crate) struct WorkspaceOperation(Arc<AtomicBool>);

impl WorkspaceOperation {
    /// 原子占用工作区，防止扫描使用已被导入或编辑替换的来源。
    fn begin(busy: &Arc<AtomicBool>) -> Result<Self, String> {
        busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| "正在扫描、克隆、导入或更新来源，请在当前操作结束后重试")?;
        Ok(Self(Arc::clone(busy)))
    }
}

impl Drop for WorkspaceOperation {
    /// 正常结束或出错时允许下一项工作开始。
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// 获取最近一次提交的数据快照。
#[tauri::command]
async fn get_snapshot(state: State<'_, AppState>) -> Result<Snapshot, String> {
    Ok(state.store.lock().map_err(|_| "数据锁异常")?.data.clone())
}

/// 从已保存的项目取得路径。锁仅用于读取配置，运行 Git 期间允许扫描和编辑继续。
fn git_project_path(state: &AppState, project_id: &str) -> Result<PathBuf, String> {
    let store = state.store.lock().map_err(|_| "数据锁异常")?;
    store
        .data
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .map(|project| PathBuf::from(&project.path))
        .ok_or_else(|| "项目记录已移除，请返回项目列表".into())
}

/// 从已保存的项目解析目录，在阻塞任务池执行 Git 操作，期间不持有数据库锁。
async fn run_project_git<T: Send + 'static>(
    state: &AppState,
    project_id: &str,
    operation: impl FnOnce(PathBuf) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let directory = git_project_path(state, project_id)?;
    tauri::async_runtime::spawn_blocking(move || operation(directory))
        .await
        .map_err(|e| format!("后台 Git 操作失败：{e}"))?
}

/// 常规状态查询失败后区分普通目录、裸仓库、Git 缺失和不可访问路径。不写项目目录。
#[tauri::command]
async fn git_init_preview(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<git::init::InitPreview, String> {
    run_project_git(&state, &project_id, |dir| git::init::inspect(&dir)).await
}

/// 初始化只接受已保存项目、预览版本、初始分支及可选模板编号。成功后不暂存或提交。
#[tauri::command]
async fn git_initialize(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    branch: String,
    template: Option<String>,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::init::initialize_project(&dir, &expected, &branch, template.as_deref())
    })
    .await
}

/// 按保存的项目定位工作树，读取实际姓名、邮箱及两项配置各自的来源。
#[tauri::command]
async fn git_identity(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<git::identity::Identity, String> {
    run_project_git(&state, &project_id, |dir| git::identity::read(&dir)).await
}

/// 只接受仓库级身份的两个字段。配置路径、作用域与锁均由后端管理。
#[tauri::command]
async fn git_save_identity(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    name: String,
    email: String,
) -> Result<git::identity::Identity, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::identity::save(&dir, &expected, &name, &email)
    })
    .await
}

/// 在所选工作树中暂存或取消暂存一个文件，写入前在索引锁内复核界面看到的状态。
#[tauri::command]
async fn git_set_staged(
    state: State<'_, AppState>,
    project_id: String,
    change: git::GitChange,
    expected: String,
) -> Result<(), String> {
    run_project_git(&state, &project_id, move |dir| {
        git::write::set_staged(&dir, &change, &expected)
    })
    .await
}

/// 在项目实际工作树中读取可选差异，返回行坐标和绑定此次预览的令牌。
#[tauri::command]
async fn git_partial_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    path: String,
    layer: git::GitLayer,
) -> Result<git::partial::Preview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::partial::preview(&dir, &expected, &path, layer)
    })
    .await
}

/// 仅接收用户确认的行范围，内容由后端在索引锁内重新读取并校验。
#[tauri::command]
async fn git_partial_apply(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    path: String,
    layer: git::GitLayer,
    token: String,
    ranges: Vec<git::partial::Range>,
) -> Result<(), String> {
    run_project_git(&state, &project_id, move |dir| {
        git::partial::apply(&dir, &expected, &path, layer, &token, &ranges)
    })
    .await
}

/// 在项目所属工作树内核实未暂存选区或原件，展示实际写回的完整补丁。
#[tauri::command]
async fn git_discard_review(
    state: State<'_, AppState>,
    project_id: String,
    request: git::discard::Request,
) -> Result<git::discard::Review, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::discard::review(&dir, &request)
    })
    .await
}

/// 仅消费预览签发的单次确认，不允许前端提交正文或指定备份目录。
#[tauri::command]
async fn git_discard_apply(
    state: State<'_, AppState>,
    project_id: String,
    request: git::discard::Request,
    ticket: String,
) -> Result<git::discard::Applied, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::discard::apply(&dir, &request, &ticket)
    })
    .await
}

/// 普通本地提交只使用现有暂存内容。已创建提交的情况下，返回可选的索引恢复提示供界面显示。
#[tauri::command]
async fn git_commit_staged(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    message: String,
    identity_expected: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::write::commit(&dir, &expected, &message, &identity_expected)
    })
    .await
}

/// 仅比较本地已有的上游引用。进入工作台、恢复焦点和手动刷新都不连接远端。
#[tauri::command]
async fn git_tracking(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<git::tracking::Tracking, String> {
    run_project_git(&state, &project_id, |dir| git::tracking::read(&dir)).await
}

/// 只在已登记工作树内比较一个完整分支引用。引用与提交号必须同时匹配资源树快照。
#[tauri::command]
async fn git_branch_compare(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    reference: String,
    oid: String,
) -> Result<git::advance::AdvancePreview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::advance::branch_compare(&dir, &expected, &reference, &oid)
    })
    .await
}

/// 仅消费指定分支比较签发的快进凭据，保留当前分支的跟踪关系。
#[tauri::command]
async fn git_branch_forward(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    token: String,
    reference: String,
    oid: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::advance::branch_forward(&dir, &expected, &token, &reference, &oid)
    })
    .await
}

/// 改名和删除必须显式声明操作类型，缺少新名称的改名请求绝不能降级为删除。
#[tauri::command]
async fn git_manage_branch(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    name: String,
    oid: String,
    action: String,
    new_name: Option<String>,
) -> Result<Option<String>, String> {
    match (action.as_str(), new_name.as_deref()) {
        ("rename", Some(value)) if !value.trim().is_empty() => {}
        ("delete", None) => {}
        _ => return Err("分支操作和目标名称不匹配，请重新核对。".into()),
    }
    run_project_git(&state, &project_id, move |dir| {
        git::branches::manage(&dir, &expected, &name, &oid, new_name.as_deref())
    })
    .await
}

/// 基于本机跟踪引用生成上游预览。索引与当前工作台不符时要求重新核对。
#[tauri::command]
async fn git_advance_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<git::advance::AdvancePreview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::advance::preview(&dir, &expected)
    })
    .await
}

/// 在临时对象库模拟将已预览的上游并入当前分支，前端不能指定引用、目录或合并策略。
#[tauri::command]
async fn git_merge_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    comparison: git::advance::Comparison,
) -> Result<git::advance::merge::MergePreview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::advance::merge::preview(&dir, &expected, &comparison)
    })
    .await
}

/// 只合入用户在分叉预检中明确确认的固定上游，不接受前端指定提交、策略或工作树。
#[tauri::command]
async fn git_merge_apply(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    comparison: git::advance::Comparison,
    token: String,
) -> Result<git::advance::merge::Receipt, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::advance::merge::apply(&dir, &expected, &comparison, &token)
    })
    .await
}

/// 在用户另行核对影响范围后启动真实合并，保持当前分支不提交。
#[tauri::command]
async fn git_merge_start(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    comparison: git::advance::Comparison,
    token: String,
) -> Result<String, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::advance::merge::start::apply_start(&dir, &expected, &comparison, &token)
    })
    .await
}

/// 从真实合并索引读取每个文件的处理状态。
#[tauri::command]
async fn git_merge_flow(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<git::merge_flow::Flow, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::merge_flow::flow(&dir, &expected)
    })
    .await
}

/// 在隔离索引中核对完整提交范围并登记一次性确认。
#[tauri::command]
async fn git_merge_review(
    state: State<'_, AppState>,
    project_id: String,
    request: git::merge_flow::Request,
) -> Result<git::merge_flow::Review, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::merge_flow::review(&dir, &request)
    })
    .await
}

/// 复核现场与所选路径后写入并校验合并提交。
#[tauri::command]
async fn git_merge_continue(
    state: State<'_, AppState>,
    project_id: String,
    request: git::merge_flow::Request,
    ticket: String,
) -> Result<String, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::merge_flow::apply(&dir, &request, &ticket)
    })
    .await
}

/// 仅列出实际中止影响和恢复路径，不在预览阶段建立副本。
#[tauri::command]
async fn git_merge_abort_review(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<git::merge_abort::AbortReview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::merge_abort::review(&dir, &expected)
    })
    .await
}

/// 独立确认后保全期间编辑，执行 Git 中止并检查实际结果。
#[tauri::command]
async fn git_merge_abort_apply(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    ticket: String,
) -> Result<String, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::merge_abort::apply(&dir, &expected, &ticket)
    })
    .await
}

/// 从已登记项目定位专属管理目录，前端不能指定备份来源。
#[tauri::command]
async fn git_merge_recovery(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<git::merge_backup::recovery::Overview, String> {
    run_project_git(&state, &project_id, |dir| {
        git::merge_backup::recovery::inspect(&dir)
    })
    .await
}

/// 按已核对的路径选择备份差异，任何现场变动均需重新核对。
#[tauri::command]
async fn git_merge_recovery_diff(
    state: State<'_, AppState>,
    project_id: String,
    token: String,
    path: String,
) -> Result<git::GitDiff, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::merge_backup::recovery::diff(&dir, &token, &path)
    })
    .await
}

/// 用户只选择导出父目录，子目录名和全部文件由原生层生成。
#[tauri::command]
async fn git_merge_recovery_export(
    state: State<'_, AppState>,
    project_id: String,
    token: String,
    parent: String,
) -> Result<String, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::merge_backup::recovery::export(&dir, &token, std::path::Path::new(&parent))
    })
    .await
}

/// 独立导出目录无需项目记录和原仓库，阻塞读取只返回预览所需的清单字段。
#[tauri::command]
async fn git_recovery_preview(
    source: String,
) -> Result<git::merge_backup::recovery::archive::Preview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        git::merge_backup::recovery::archive::preview(&source)
    })
    .await
    .map_err(|_| "备份预览任务意外中断，请重新选择目录。")?
}

/// 前端只能指定来源、已预览版本和父目录，所有原始相对路径均由原生层重新核对。
#[tauri::command]
async fn git_recovery_rebuild(
    source: String,
    token: String,
    parent: String,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        git::merge_backup::recovery::archive::rebuild(
            std::path::Path::new(&source),
            &token,
            std::path::Path::new(&parent),
        )
    })
    .await
    .map_err(|_| "重建任务意外中断，请先检查所选目录，勿直接重试。")?
}

/// 查询本次预览目标侧独有的提交页。翻页不会访问远端或移动分支。
#[tauri::command]
async fn git_incoming_page(
    state: State<'_, AppState>,
    project_id: String,
    comparison: git::advance::Comparison,
    offset: u32,
    limit: u32,
) -> Result<git::history::HistoryPage, String> {
    run_project_git(&state, &project_id, move |dir| {
        comparison.page(&dir, offset, limit)
    })
    .await
}

/// 比较预览基点与目标提交的文件树，不叠加用户工作区或暂存区的改动。
#[tauri::command]
async fn git_incoming_files(
    state: State<'_, AppState>,
    project_id: String,
    comparison: git::advance::Comparison,
) -> Result<Vec<git::history::CommitFile>, String> {
    run_project_git(&state, &project_id, move |dir| comparison.files(&dir)).await
}

/// 只在用户选中文件时读取快照补丁，重命名保留新旧两个路径。
#[tauri::command]
async fn git_incoming_diff(
    state: State<'_, AppState>,
    project_id: String,
    comparison: git::advance::Comparison,
    path: String,
    original_path: Option<String>,
) -> Result<git::GitDiff, String> {
    run_project_git(&state, &project_id, move |dir| {
        comparison.diff(&dir, &path, original_path.as_deref())
    })
    .await
}

/// 确认后只接受预览版本。目标分支与完整提交均从工作树重新解析，禁止前端指定任意引用。
#[tauri::command]
async fn git_fast_forward(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    token: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::advance::apply(&dir, &expected, &token)
    })
    .await
}

/// 仅使用本地历史和已有的上游，返回推送范围、脱敏目标及是否允许写入。
#[tauri::command]
async fn git_push_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<git::push::PushPreview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::push::preview(&dir, &expected)
    })
    .await
}

/// 只有确认后才连接已核对的单一远端。服务端成功而跟踪状态有变时返回提示。
#[tauri::command]
async fn git_push_current(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    token: String,
    operation_id: String,
) -> Result<Option<String>, String> {
    let job = git::push::Job::register(&project_id, &operation_id)?;
    run_project_git(&state, &project_id, move |dir| {
        job.push(&dir, &expected, &token)
    })
    .await
}

/// 读取公共搁置栈和列表版本，不自动恢复记录。
#[tauri::command]
async fn git_stash_list(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<git::stash::StashList, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash::list(&dir, &expected)
    })
    .await
}

/// 按索引、工作区和未跟踪三层读取选中记录。
#[tauri::command]
async fn git_stash_files(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    source: git::StashKey,
) -> Result<Vec<git::GitChange>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash_files(&dir, &expected, &source)
    })
    .await
}

/// 只显示已存在于固定记录的对应层和路径。
#[tauri::command]
async fn git_stash_diff(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    source: git::StashKey,
    change: git::GitChange,
) -> Result<git::GitDiff, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash_diff(&dir, &expected, &source, &change)
    })
    .await
}

/// 只读预检要保存的完整路径和文件内容。
#[tauri::command]
async fn git_stash_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    paths: Vec<String>,
    message: String,
) -> Result<git::stash_save::Preview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash_save::preview(&dir, &expected, &paths, &message)
    })
    .await
}

/// 只在确认版本仍然匹配时保存所选改动。
#[tauri::command]
async fn git_stash_save(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    paths: Vec<String>,
    message: String,
    token: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash_save::apply(&dir, &expected, &paths, &message, &token)
    })
    .await
}

/// 只恢复固定对象，是否还原暂存层和成功后删除由用户明确指定。
#[tauri::command]
async fn git_stash_apply(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    source: git::StashKey,
    drop_after: bool,
    restore_index: bool,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash::apply(
            &dir,
            &expected,
            &source.token,
            source.index,
            &source.oid,
            drop_after,
            restore_index,
        )
    })
    .await
}

/// 仅删除单条已确认搁置，不提供清空栈命令。
#[tauri::command]
async fn git_stash_drop(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    source: git::StashKey,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash::drop_entry(&dir, &expected, &source.token, source.index, &source.oid)
    })
    .await
}

/// 只读核对本进程恢复冲突的当前文件。
#[tauri::command]
async fn git_stash_resolve_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    path: String,
) -> Result<git::stash_resolve::Preview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash_resolve::preview(&dir, &expected, &path)
    })
    .await
}

/// 单文件确认仅安装临时索引，不创建提交。
#[tauri::command]
async fn git_stash_resolve(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    path: String,
    token: String,
) -> Result<(), String> {
    run_project_git(&state, &project_id, move |dir| {
        git::stash_resolve::apply(&dir, &expected, &path, &token)
    })
    .await
}

/// 读取工作树所在仓库的本地标签，不从远端获取。
#[tauri::command]
async fn git_tags(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<Vec<git::tags::Tag>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::tags::list(&dir, &expected)
    })
    .await
}

/// 在明确选中的现有提交创建本地轻量标签，不覆盖同名引用。
#[tauri::command]
async fn git_create_tag(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    name: String,
    oid: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::tags::create(&dir, &expected, &name, &oid)
    })
    .await
}

/// 删除前匹配未解引用的标签对象，避免误删被替换的附注标签。
#[tauri::command]
async fn git_delete_tag(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    name: String,
    oid: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::tags::delete(&dir, &expected, &name, &oid)
    })
    .await
}

/// 只读核对单个远端，原地址不会传给页面。
#[tauri::command]
async fn git_preview_edit_remote(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
    address: String,
) -> Result<git::add_remote::EditPreview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::add_remote::preview_edit(&dir, &expected, &remote, &address)
    })
    .await
}

/// 凭本轮预检令牌只更新地址，不连接远端或改动上游。
#[tauri::command]
async fn git_edit_remote(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
    address: String,
    token: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::add_remote::apply_edit(&dir, &expected, &remote, &address, &token)
    })
    .await
}

/// 预览新增的远端名、连接摘要和获取范围。只执行离线检查，不创建配置或跟踪引用。
#[tauri::command]
async fn git_add_remote_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
    address: String,
) -> Result<git::add_remote::Preview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::add_remote::preview(&dir, &expected, &remote, &address)
    })
    .await
}

/// 只在原项目内写入已确认的两项仓库配置。地址不进入项目数据，写入后也不会自动发起连接。
#[tauri::command]
async fn git_add_remote(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
    address: String,
    token: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::add_remote::apply(&dir, &expected, &remote, &address, &token)
    })
    .await
}

/// 只列出所选远端已保存在本机的可用跟踪分支，不启动连接或读取任意地址。
#[tauri::command]
async fn git_upstream_choices(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
) -> Result<Vec<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::link_upstream::choices(&dir, &expected, &remote)
    })
    .await
}

/// 确认前预览关联对象和两侧独有提交数。尚未设置上游时也能按本机跟踪引用比较。
#[tauri::command]
async fn git_upstream_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
    remote_branch: String,
) -> Result<git::link_upstream::Preview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::link_upstream::preview(&dir, &expected, &remote, &remote_branch)
    })
    .await
}

/// 只在两端仍与预览一致且当前分支没有现有设置时写入本机配置，不改动分支和索引。
#[tauri::command]
async fn git_link_upstream(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
    remote_branch: String,
    token: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::link_upstream::apply(&dir, &expected, &remote, &remote_branch, &token)
    })
    .await
}

/// 离线核对已有远端、当前分支的可达历史、最终文件和本机配置条件，不推断服务端是否同名。
#[tauri::command]
async fn git_publish_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
) -> Result<git::push::PushPreview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::push::publication_preview(&dir, &expected, &remote)
    })
    .await
}

/// 确认后仅在指定远端新建同名分支，再在本机设置上游。服务端成功后不会重复发送。
#[tauri::command]
async fn git_publish_branch(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    remote: String,
    token: String,
    operation_id: String,
) -> Result<Option<String>, String> {
    let job = git::push::Job::register(&project_id, &operation_id)?;
    run_project_git(&state, &project_id, move |dir| {
        job.publish(&dir, &expected, &remote, &token)
    })
    .await
}

/// 申请取消指定的普通推送或首次发布。连接断开不能证明服务端没有收到更新。
#[tauri::command]
fn git_cancel_push(project_id: String, operation_id: String) -> Result<bool, String> {
    git::push::cancel(&project_id, &operation_id)
}

/// 在本机检查已保存项目的远端配置，传给前端的说明不含地址、用户和认证信息。
#[tauri::command]
async fn git_fetch_preview(
    state: State<'_, AppState>,
    project_id: String,
    remote: String,
    expected: String,
) -> Result<git::fetch::FetchPreview, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::fetch::preview(&dir, &remote, &expected)
    })
    .await
}

/// 必须携带原工作树和已核对目标的版本。只有此命令能为所选远端启动获取进程。
#[tauri::command]
async fn git_fetch_remote(
    state: State<'_, AppState>,
    project_id: String,
    remote: String,
    expected: String,
    token: String,
    operation_id: String,
) -> Result<(), String> {
    let job = git::fetch::Job::register(&project_id, &operation_id)?;
    run_project_git(&state, &project_id, move |dir| {
        job.fetch(&dir, &remote, &expected, &token)
    })
    .await
}

/// 只通知已登记的本次任务，实际退出及最终结果仍由原获取请求报告。
#[tauri::command]
fn git_cancel_fetch(project_id: String, operation_id: String) -> Result<bool, String> {
    git::fetch::cancel(&project_id, &operation_id)
}

/// 只读获取保存项目所属工作树的本地分支、占用路径与禁止切换原因，版本须匹配当前仓库快照。
#[tauri::command]
async fn git_local_branches(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<git::branches::LocalBranches, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::branches::list(&dir, &expected)
    })
    .await
}

/// 仅在资源栏请求时枚举本机远端引用，不发起获取。
#[tauri::command]
async fn git_remote_branches(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<Vec<git::branches::RemoteBranch>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::branches::remote_list(&dir, &expected)
    })
    .await
}

/// 远端和已有本地目标各自固定提交，新建时只接受远端起点。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn git_switch_tracking_branch(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    name: String,
    create: bool,
    target_oid: Option<String>,
    remote_ref: String,
    remote_oid: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::branches::switch_tracking(
            &dir,
            &expected,
            &name,
            create,
            target_oid.as_deref(),
            &remote_ref,
            &remote_oid,
        )
    })
    .await
}

/// 切换已核对的本地分支，或从当前 HEAD 新建并切换。已切换但钩子异常时返回可展示的警告。
#[tauri::command]
async fn git_switch_branch(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    name: String,
    create: bool,
    target_oid: Option<String>,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::branches::switch(&dir, &expected, &name, create, target_oid.as_deref())
    })
    .await
}

/// 在后台读取所选工作树，首页和其他项目不会触发查询。
#[tauri::command]
async fn git_repository(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<git::GitRepository, String> {
    run_project_git(&state, &project_id, |dir| git::repository(&dir)).await
}

/// 只读检查当前列表中的未解决路径。对象和合并两端均从本机 Git 状态取得。
#[tauri::command]
async fn git_conflict_detail(
    state: State<'_, AppState>,
    project_id: String,
    path: String,
    expected: String,
) -> Result<git::conflict::GitConflictDetail, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::conflict::detail(&dir, &path, &expected)
    })
    .await
}

/// 后端按未解决索引和块选择重建写入候选。此步骤不创建备份、不改工作区。
#[tauri::command]
async fn git_conflict_review(
    state: State<'_, AppState>,
    project_id: String,
    request: git::conflict_save::Request,
) -> Result<git::conflict_save::Review, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::conflict_save::review(&dir, &request)
    })
    .await
}

/// 只接受本进程签发的单次确认，写回与还原共用相同的单文件保护。
#[tauri::command]
async fn git_conflict_apply(
    state: State<'_, AppState>,
    project_id: String,
    request: git::conflict_save::Request,
    ticket: String,
) -> Result<git::conflict_save::Applied, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::conflict_save::apply(&dir, &request, &ticket)
    })
    .await
}

/// 使用用户选中的改动层与仓库相对路径读取差异，重命名项同时传入旧路径。
#[tauri::command]
async fn git_file_diff(
    state: State<'_, AppState>,
    project_id: String,
    layer: git::GitLayer,
    path: String,
    original_path: Option<String>,
    expected: Option<String>,
) -> Result<git::GitDiff, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::file_diff(
            &dir,
            layer,
            &path,
            original_path.as_deref(),
            expected.as_deref(),
        )
    })
    .await
}

/// 打开 Git 文件或在资源管理器定位。编辑器从已保存设置中取得，不接受前端指定的程序。
#[tauri::command]
async fn git_open_file(
    state: State<'_, AppState>,
    project_id: String,
    root: String,
    path: String,
    reveal: bool,
    tool_id: Option<String>,
) -> Result<(), String> {
    let (project, editor) = {
        let store = state.store.lock().map_err(|_| "数据锁异常")?;
        let project = store
            .data
            .projects
            .iter()
            .find(|item| item.id == project_id)
            .ok_or("项目记录已移除")?;
        let editor = if reveal {
            None
        } else {
            // 指定工具只允许命中已登记且启用的编辑器。未指定时按项目、全局顺序回退。
            let find = |id: &String| {
                store
                    .data
                    .tools
                    .iter()
                    .find(|tool| &tool.id == id && tool.enabled && tool.kind == "editor")
            };
            let tool = match tool_id.as_ref() {
                Some(id) => find(id),
                None => project
                    .editor_id
                    .as_ref()
                    .and_then(find)
                    .or_else(|| store.data.settings.editor_id.as_ref().and_then(find)),
            }
            .ok_or("编辑器不可用，请检查打开方式")?;
            Some(tool.clone())
        };
        (project.clone(), editor)
    };
    tauri::async_runtime::spawn_blocking(move || {
        let file = git::changed_file(std::path::Path::new(&project.path), &root, &path)?;
        launcher::open_file(editor.as_ref(), &project, &file)
    })
    .await
    .map_err(|e| format!("打开 Git 文件失败：{e}"))?
}

/// 读取本地引用快照，不访问远端服务。
#[tauri::command]
async fn git_history_refs(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<git::history::HistoryRefs, String> {
    run_project_git(&state, &project_id, |dir| git::history::refs(&dir)).await
}

/// 按快照中已选引用的固定提交标识分页，后续刷新不会改变先前页面的比较基准。
#[tauri::command]
async fn git_history_page(
    state: State<'_, AppState>,
    project_id: String,
    tips: Vec<String>,
    offset: u32,
    limit: u32,
) -> Result<git::history::HistoryPage, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::history::page(&dir, &tips, offset, limit)
    })
    .await
}

/// 从指定父提交或空树比较，返回所选提交的说明及变更清单。
#[tauri::command]
async fn git_commit_detail(
    state: State<'_, AppState>,
    project_id: String,
    oid: String,
    parent: Option<String>,
) -> Result<git::history::CommitDetail, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::history::detail(&dir, &oid, parent.as_deref())
    })
    .await
}

/// 在后台读取单个历史文件的补丁，与当前工作目录中的文件内容无关。
#[tauri::command]
async fn git_commit_diff(
    state: State<'_, AppState>,
    project_id: String,
    oid: String,
    parent: Option<String>,
    path: String,
    original_path: Option<String>,
) -> Result<git::GitDiff, String> {
    run_project_git(&state, &project_id, move |dir| {
        git::history::commit_diff(
            &dir,
            &oid,
            parent.as_deref(),
            &path,
            original_path.as_deref(),
        )
    })
    .await
}

/// 编辑操作串行提交；扫描时禁止修改来源结构，避免来源规则中途变化。
#[tauri::command]
async fn apply_action(state: State<'_, AppState>, action: Action) -> Result<Snapshot, String> {
    let _operation = if matches!(
        action,
        Action::SaveSource { .. } | Action::RemoveSource { .. } | Action::RestoreIgnored { .. }
    ) {
        Some(WorkspaceOperation::begin(&state.operation_busy)?)
    } else {
        None
    };
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    store.commit_action(action)?;
    Ok(store.data.clone())
}

/// 在同一把锁内验证撤销有效性并恢复清单，前端不参与构造恢复数据。
#[tauri::command]
async fn undo_removal(state: State<'_, AppState>) -> Result<Snapshot, String> {
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    store.undo_removal()?;
    Ok(store.data.clone())
}

/// 手动添加的确认结果，用实际目录对应的标识定位新增或已有的项目。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AddedProject {
    /// 本次持久化成功后的完整数据。
    snapshot: Snapshot,
    /// 新增或合并后的项目标识。
    project_id: String,
    /// 仅首次添加该目录时为真。
    created: bool,
}

/// 在同一事务中完成目录去重、手动标记和定位，避免前端比较路径拼写。
#[tauri::command]
async fn add_project(state: State<'_, AppState>, path: String) -> Result<AddedProject, String> {
    register_project(&state, &path)
}

/// 手动选择和克隆成功共用同一个项目合并与保存入口。基于最新快照写入，保留传输期间的编辑。
fn register_project(state: &AppState, path: &str) -> Result<AddedProject, String> {
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    let mut next = store.data.clone();
    let (project_id, created) = store::add_manual_project(&mut next, path)?;
    store.commit(next)?;
    Ok(AddedProject {
        snapshot: store.data.clone(),
        project_id,
        created,
    })
}

/// 只复制已登记的路径，包括暂时离线的项目。整个网络传输和 Git 核查期间均不占用数据锁。
fn registered_paths(state: &AppState) -> Result<Vec<PathBuf>, String> {
    let store = state.store.lock().map_err(|_| "数据锁异常")?;
    Ok(store
        .data
        .projects
        .iter()
        .map(|item| PathBuf::from(&item.path))
        .collect())
}

/// 文件与项目清单分开确认，克隆成功后即使数据库异常也保留目录并提供恢复办法。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ClonedProject {
    /// 只有已完成最终同卷改名的本机目录才会出现在成功结果中。
    target: String,
    /// 项目保存成功后的定位信息和最新快照，保存失败时为空。
    added: Option<AddedProject>,
    /// 本机登记失败时提示用户手动加入，避免泄露数据库诊断或误导用户重复下载。
    warning: Option<&'static str>,
}

/// 只接收已落盘的目录。若真实路径启用了新的条件配置，先请用户核对，不能自动登记或尝试重新下载。
fn record_cloned_project(state: &AppState, saved: git::clone::SavedClone) -> ClonedProject {
    let target = saved.target.to_string_lossy().into_owned();
    if !saved.can_register {
        return ClonedProject {
            target,
            added: None,
            warning: Some("目录已保存，但无法确认目录身份或 Git 配置与预览一致。请核对目录、origin 地址和换行设置，再手动添加。无需重新克隆。"),
        };
    }
    let added = register_project(state, &target).ok();
    let warning = added.is_none().then_some(
        "仓库已克隆，未能加入项目总览。请保留目标目录，稍后通过“添加项目”手动加入，无需重新克隆。",
    );
    ClonedProject {
        target,
        added,
        warning,
    }
}

/// 离线解析单个仓库来源及尚不存在的本机目录。阻塞任务异常时不转发可能包含原始输入的消息。
#[tauri::command]
async fn git_clone_preview(
    state: State<'_, AppState>,
    address: String,
    parent: String,
    folder: String,
) -> Result<git::clone::Preview, String> {
    let paths = registered_paths(&state)?;
    let input = git::clone::Input {
        address,
        parent,
        folder,
    };
    tauri::async_runtime::spawn_blocking(move || input.preview(&paths))
        .await
        .map_err(|_| "无法完成克隆预览，请重新核对来源与目录。")?
}

/// 在工作区互斥下仅执行已确认的一次克隆。守卫由阻塞任务持有，页面提前关闭也会覆盖落盘和入库。
#[tauri::command]
async fn git_clone_repository(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    address: String,
    parent: String,
    folder: String,
    token: String,
    operation_id: String,
) -> Result<ClonedProject, String> {
    let operation = WorkspaceOperation::begin(&state.operation_busy)?;
    let job = git::clone::Job::register(&operation_id)?;
    let paths = registered_paths(&state)?;
    let input = git::clone::Input {
        address,
        parent,
        folder,
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _operation = operation;
        let saved = job.run(&input, &paths, &token)?;
        Ok(record_cloned_project(&app.state::<AppState>(), saved))
    })
    .await
    .map_err(|_| "克隆任务意外中断，请先核对目标目录及项目清单。")?
}

/// 克隆开始时尚无项目编号，按操作类型及唯一任务编号取消，不影响获取和推送。
#[tauri::command]
fn git_cancel_clone(operation_id: String) -> Result<bool, String> {
    git::clone::cancel(&operation_id)
}

/// 扫描请求立即返回，耗时目录访问在阻塞任务池运行并发送进度事件。
#[tauri::command]
async fn start_scan(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    source_id: Option<String>,
    operation_id: String,
) -> Result<(), String> {
    let operation = WorkspaceOperation::begin(&state.operation_busy)?;
    let refresh_all = source_id.is_none();
    let sources = {
        let store = state.store.lock().map_err(|_| "数据锁异常")?;
        let sources = store
            .data
            .sources
            .iter()
            .filter(|s| s.enabled && source_id.as_ref().is_none_or(|id| &s.id == id))
            .cloned()
            .collect::<Vec<_>>();
        if sources.is_empty() && (!refresh_all || store.data.projects.is_empty()) {
            return Err("没有可刷新的项目或启用来源，请先添加目录".into());
        }
        sources
    };
    // 启动回执与首批事件可交错。先注册前端生成的唯一标识，重载时也能找回这一轮。
    let scope = if refresh_all {
        "全部来源".to_string()
    } else {
        sources
            .first()
            .ok_or("选定的扫描来源已不可用")?
            .name
            .clone()
    };
    state.begin_scan(operation_id, scope)?;
    tauri::async_runtime::spawn_blocking(move || {
        scanner::run(app, sources, refresh_all, operation)
    });
    Ok(())
}

/// 仅返回当前应用进程内的扫描状态，不会启动任务或读取项目目录。
#[tauri::command]
fn scan_status(state: State<'_, AppState>) -> Option<scanner::ScanStatus> {
    state.scan_record().clone()
}

/// 只接受本轮扫描的取消请求，上一轮迟到的命令不能中断新扫描。
#[tauri::command]
fn cancel_scan(state: State<'_, AppState>, operation_id: String) -> bool {
    state.request_scan_cancel(&operation_id)
}

/// 只允许启动数据库中已保存的工具与项目组合。
#[tauri::command]
async fn open_project(
    state: State<'_, AppState>,
    project_id: String,
    tool_id: String,
) -> Result<Snapshot, String> {
    open_stored_project(&state, &project_id, &tool_id)
}

/// 启动已存工具，按实际结果更新目录状态；失败时保留最近成功打开时间。
fn open_stored_project(
    state: &AppState,
    project_id: &str,
    tool_id: &str,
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
    let launched = launcher::launch(&tool, &project);
    let available = launched.is_ok() || std::path::Path::new(&project.path).is_dir();
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    let mut next = store.data.clone();
    if let Some(p) = next
        .projects
        .iter_mut()
        .find(|p| p.id == project_id && p.path == project.path)
    {
        if launched.is_ok() || p.available != available {
            if launched.is_ok() {
                p.last_opened = now();
            }
            p.available = available;
            store.commit(next)?;
        }
    }
    launched?;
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
    store::prepare_import(data)
}

/// 用户确认后替换预览过的配置，先备份且不触发任何启动或扫描。
#[tauri::command]
async fn import_config(state: State<'_, AppState>, data: Snapshot) -> Result<Snapshot, String> {
    let _operation = WorkspaceOperation::begin(&state.operation_busy)?;
    let data = store::prepare_import(data)?;
    let mut store = state.store.lock().map_err(|_| "数据锁异常")?;
    store.backup()?;
    store.commit(data)?;
    // 已经替换了清单，上一份配置中的来源与统计不再属于当前会话。
    *state.scan_record() = None;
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
            // 旧版和新版各自维护 SQLite 快照；保留旧文件，允许回退到历史版本。
            let legacy = directory.with_file_name("local.fast-project.desktop");
            let store =
                Store::open(directory.clone(), Some(&legacy)).map_err(std::io::Error::other)?;
            app.manage(AppState {
                store: Mutex::new(store),
                operation_busy: Arc::new(AtomicBool::new(false)),
                cancel: AtomicBool::new(false),
                scan: Mutex::default(),
            });
            // Windows 的 localStorage 属于 WebView2 配置目录。已有用户沿用原配置，
            // 避免直接拷贝可能被占用的浏览器数据库。全新安装使用新版默认路径。
            let mut window = tauri::WebviewWindowBuilder::from_config(
                app.handle(),
                &app.config().app.windows[0],
            )?;
            if !directory.join("EBWebView").exists() && legacy.join("EBWebView").is_dir() {
                window = window.data_directory(legacy);
            }
            window.build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            apply_action,
            undo_removal,
            add_project,
            git_clone_preview,
            git_clone_repository,
            git_cancel_clone,
            git_repository,
            git_init_preview,
            git_initialize,
            git_identity,
            git_save_identity,
            git_conflict_detail,
            git_conflict_review,
            git_conflict_apply,
            git_file_diff,
            git_open_file,
            git_set_staged,
            git_partial_preview,
            git_partial_apply,
            git_discard_review,
            git_discard_apply,
            git_commit_staged,
            git_tracking,
            git_advance_preview,
            git_branch_compare,
            git_branch_forward,
            git_manage_branch,
            git_merge_preview,
            git_merge_apply,
            git_merge_start,
            git_merge_flow,
            git_merge_review,
            git_merge_continue,
            git_merge_abort_review,
            git_merge_abort_apply,
            git_merge_recovery,
            git_merge_recovery_diff,
            git_merge_recovery_export,
            git_recovery_preview,
            git_recovery_rebuild,
            git_incoming_page,
            git_incoming_files,
            git_incoming_diff,
            git_fast_forward,
            git_push_preview,
            git_push_current,
            git_stash_list,
            git_stash_files,
            git_stash_diff,
            git_stash_preview,
            git_stash_save,
            git_stash_apply,
            git_stash_drop,
            git_stash_resolve_preview,
            git_stash_resolve,
            worktree_commands::git_worktrees,
            worktree_commands::git_worktree_detail,
            worktree_commands::git_worktree_open,
            worktree_commands::git_worktree_launch,
            worktree_commands::git_worktree_lock,
            worktree_commands::git_worktree_add_preview,
            worktree_commands::git_worktree_add,
            worktree_commands::git_worktree_remove_preview,
            worktree_commands::git_worktree_remove,
            git_tags,
            git_create_tag,
            git_delete_tag,
            git_preview_edit_remote,
            git_edit_remote,
            git_add_remote_preview,
            git_add_remote,
            git_upstream_choices,
            git_upstream_preview,
            git_link_upstream,
            git_publish_preview,
            git_publish_branch,
            git_cancel_push,
            git_fetch_preview,
            git_fetch_remote,
            git_cancel_fetch,
            git_local_branches,
            git_remote_branches,
            git_switch_tracking_branch,
            git_switch_branch,
            git_history_refs,
            git_history_page,
            git_commit_detail,
            git_commit_diff,
            start_scan,
            scan_status,
            cancel_scan,
            open_project,
            data_directory,
            reveal_data,
            export_config,
            preview_import,
            import_config
        ])
        .run(tauri::generate_context!())
        .expect("CodeNest 启动失败，请检查用户数据目录权限");
}

#[cfg(test)]
mod tests;
