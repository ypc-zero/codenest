//! 工作树命令仅以已保存项目为信任起点。列表版本用于绑定用户选择，不能替代各写入模块的最终复核。
use super::{
    git, launcher, register_project, run_project_git, store, AddedProject, AppState, Snapshot,
};
use git::{branches::worktree_add, worktree_remove, worktrees};
use serde::{Deserialize, Serialize};
use std::path::Path;
use tauri::State;

/// 目录原文和选择时的版本必须同时匹配。不能按分支名重新定位到另一棵树。
#[derive(Deserialize)]
pub(super) struct Selection {
    /// 列表给出的完整路径，绝不接受调用者提供的启动命令。
    path: String,
    /// 选中行版本，独立于来源仓库版本和移除预检版本。
    token: String,
}

impl Selection {
    /// 仅将双向归属验证通过且可访问的工作树交给项目和工具入口。
    fn checked_path(
        &self,
        dir: &Path,
        expected: &str,
    ) -> Result<(String, worktrees::Checkout), String> {
        let (entry, checkout) = worktrees::pin(dir, expected, &self.path, &self.token)?;
        if entry.bare || !entry.available || entry.prunable {
            return Err("工作树目录不可用，请检查目录后刷新。".into());
        }
        Ok((store::normalize(&entry.path)?, checkout))
    }

    /// 可访问不代表可删除。主树、操作来源、锁定或不完整的记录一律不进入移除流程。
    fn removable(&self, dir: &Path, expected: &str) -> Result<worktrees::Entry, String> {
        let entry = worktrees::verify(dir, expected, &self.path, &self.token)?;
        if entry.main
            || entry.current
            || entry.bare
            || !entry.available
            || entry.locked
            || entry.prunable
        {
            return Err("所选工作树不可移除，请刷新后核对路径和锁定状态。".into());
        }
        Ok(entry)
    }
}

/// 折叠状态下不读取，展开后仍不逐个扫描其他目录的改动。
#[tauri::command]
pub(super) async fn git_worktrees(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
) -> Result<Vec<worktrees::Entry>, String> {
    run_project_git(&state, &project_id, move |dir| {
        worktrees::list(&dir, &expected)
    })
    .await
}

/// 只传目标目录摘要，不向资源栏发送文件清单或赋予目标仓库的写入令牌。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Detail {
    /// 与项目数据库匹配的规范路径。
    path: String,
    /// 已暂存的改动条数。
    staged: usize,
    /// 未暂存的改动条数。
    unstaged: usize,
    /// Git 报告的未跟踪项数，不含被忽略的文件。
    untracked: usize,
    /// 未结束的操作、冲突、恢复或无法确认的现场。
    busy: bool,
}

/// 查看单个目录时按需复用工作台快照；展示的改动数不充当可删除证明。
#[tauri::command]
pub(super) async fn git_worktree_detail(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    selection: Selection,
) -> Result<Detail, String> {
    run_project_git(&state, &project_id, move |dir| {
        let (path, _checkout) = selection.checked_path(&dir, &expected)?;
        let repo = git::repository(Path::new(&path))?;
        if store::normalize(&repo.root)? != path {
            return Err("目标目录已不再是工作树根目录，请刷新。".into());
        }
        let count = |layer| repo.changes.iter().filter(|row| row.layer == layer).count();
        Ok(Detail {
            path,
            staged: count(git::GitLayer::Staged),
            unstaged: count(git::GitLayer::Unstaged),
            untracked: count(git::GitLayer::Untracked),
            busy: repo.merge_state.is_some(),
        })
    })
    .await
}

/// 已收录项目只定位，保留扫描来源与手动标记。未收录时需要明确的添加意图。
#[tauri::command]
pub(super) async fn git_worktree_open(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    selection: Selection,
    add: bool,
) -> Result<AddedProject, String> {
    let (path, _checkout) = run_project_git(&state, &project_id, move |dir| {
        selection.checked_path(&dir, &expected)
    })
    .await?;
    {
        let store = state.store.lock().map_err(|_| "数据锁异常")?;
        if let Some(item) = store.data.projects.iter().find(|item| item.path == path) {
            return Ok(AddedProject {
                snapshot: store.data.clone(),
                project_id: item.id.clone(),
                created: false,
            });
        }
    }
    if !add {
        return Err("项目记录已变化，请重新核对后添加。".into());
    }
    register_project(&state, &path)
}

/// 资源管理器使用内置配置，编辑器和终端仅允许当前启用的已存工具。临时打开不登记项目。
#[tauri::command]
pub(super) async fn git_worktree_launch(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    selection: Selection,
    tool_id: Option<String>,
) -> Result<(), String> {
    let tool = if let Some(id) = tool_id {
        let store = state.store.lock().map_err(|_| "数据锁异常")?;
        store
            .data
            .tools
            .iter()
            .find(|tool| {
                tool.id == id && tool.enabled && matches!(tool.kind.as_str(), "editor" | "terminal")
            })
            .cloned()
    } else {
        launcher::defaults()
            .into_iter()
            .find(|tool| tool.id == "explorer")
    }
    .ok_or("工具已停用或不可用，请检查设置。")?;
    run_project_git(&state, &project_id, move |dir| {
        let (path, _checkout) = selection.checked_path(&dir, &expected)?;
        let mut temporary = Snapshot::default();
        store::merge_project(&mut temporary, path, None);
        launcher::launch(&tool, &temporary.projects[0])
    })
    .await
}

/// 显式设置目标锁状态，不根据可能已变化的当前状态执行反转。
#[tauri::command]
pub(super) async fn git_worktree_lock(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    selection: Selection,
    locked: bool,
    reason: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        worktrees::set_locked(
            &dir,
            &expected,
            &selection.path,
            &selection.token,
            locked,
            &reason,
        )
    })
    .await
}

/// 只核对新目录、分支占用和起点，不能借预览创建文件。
#[tauri::command]
pub(super) async fn git_worktree_add_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    path: String,
    branch: String,
    new_branch: bool,
) -> Result<worktree_add::Preview, String> {
    run_project_git(&state, &project_id, move |dir| {
        worktree_add::preview(&dir, &expected, &path, &branch, new_branch)
    })
    .await
}

/// 执行时保留用户预检的输入和令牌，不从目录名猜测关联分支。
#[tauri::command]
pub(super) async fn git_worktree_add(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    path: String,
    branch: String,
    new_branch: bool,
    token: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        worktree_add::apply(&dir, &expected, &path, &branch, new_branch, &token)
    })
    .await
}

/// 对比资源栏所选行与独立预检结果，避免分支在读取间隔内被换成同名新提交。
#[tauri::command]
pub(super) async fn git_worktree_remove_preview(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    selection: Selection,
) -> Result<worktree_remove::Preview, String> {
    run_project_git(&state, &project_id, move |dir| {
        let entry = selection.removable(&dir, &expected)?;
        let preview = worktree_remove::preview(&dir, &expected, &entry.path)?;
        if preview.branch != entry.branch
            || Some(&preview.oid) != entry.oid.as_ref()
            || store::normalize(&preview.path)? != store::normalize(&entry.path)?
        {
            return Err("移除目标已变化，请刷新后重新核对。".into());
        }
        Ok(preview)
    })
    .await
}

/// 执行时重新核对选择与安全预检两份版本。仅移除关联目录，保留分支和项目资料。
#[tauri::command]
pub(super) async fn git_worktree_remove(
    state: State<'_, AppState>,
    project_id: String,
    expected: String,
    selection: Selection,
    token: String,
) -> Result<Option<String>, String> {
    run_project_git(&state, &project_id, move |dir| {
        let entry = selection.removable(&dir, &expected)?;
        worktree_remove::apply(&dir, &expected, &entry.path, &token)
    })
    .await
}
