//! 显式获取所选远端。进入项目、刷新引用和预览都没有执行本模块网络命令的能力。

use super::{
    transfer::{self, Kind, Task},
    write::WriteGuard,
};
use std::{path::Path, process::Command};

#[path = "git_fetch_store.rs"]
mod store;
#[path = "git_fetch_target.rs"]
pub(super) mod target;
pub use target::FetchPreview;

/// 已登记的手动获取，生命周期覆盖阻塞池排队、传输和本地引用写入。
pub struct Job(Task);

impl Job {
    /// 只接受新的获取任务，不覆盖同一项目中已有的取消标识。
    pub fn register(project_id: &str, operation_id: &str) -> Result<Self, String> {
        Task::register(Kind::Fetch, project_id, operation_id).map(Self)
    }

    /// 先按公共仓库加锁，再从原项目重新定位工作树，复查分支、暂存内容及远端的实际配置。
    pub fn fetch(
        &self,
        project: &Path,
        remote: &str,
        expected: &str,
        token: &str,
    ) -> Result<(), String> {
        let (_, common) = self.0.local(|| target::locate(project))?;
        let _guard = WriteGuard::repository(&common)?;
        let selected = self
            .0
            .local(|| target::inspect(project, remote, expected))?;
        if common != selected.common || token != selected.view.token {
            return Err(target::CHANGED.into());
        }
        let download = self.0.local(|| store::Download::prepare(&selected))?;
        let transfer = command(download.transport(&selected), &selected);
        self.0.download(transfer)?;
        // 下载期间用户可能在其他工具改名、换仓或更改配置。已下载对象可复用，过时的结果不能写入引用。
        let current = self
            .0
            .local(|| target::inspect(project, remote, expected))?;
        if current.view.token != token {
            return Err(target::CHANGED.into());
        }
        let received = self.0.local(|| download.finish(&current))?;
        self.0.finish()?;
        download.publish(&current.root, &received)
    }
}

/// 取消只作用于本次获取，最终状态由原传输请求反馈。
pub fn cancel(project_id: &str, operation_id: &str) -> Result<bool, String> {
    transfer::cancel(Kind::Fetch, project_id, operation_id)
}

/// 面板打开、切换目标或重试只能调用本地预检，不启动任何传输。
pub fn preview(project: &Path, remote: &str, expected: &str) -> Result<FetchPreview, String> {
    Ok(target::inspect(project, remote, expected)?.view)
}

/// 只使用已经固定的地址和经过核对的跟踪分支映射，不额外获取标签、子模块或执行维护。
fn command(mut cmd: Command, target: &target::Target) -> Command {
    // 明确关闭隐含的标签、清理、子模块和维护操作。空 refmap 使 Git 仅采用传入的映射。
    cmd.arg("-c")
        .arg(format!(
            "remote.{}.followRemoteHEAD=never",
            target.view.remote
        ))
        .args([
            "fetch",
            "--atomic",
            "--no-tags",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            "--no-write-fetch-head",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
            "--refmap=",
            "--",
        ])
        .arg(&target.view.remote)
        .args(&target.specs);
    cmd
}
