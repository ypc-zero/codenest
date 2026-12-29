//! 显式获取所选远端。进入项目、刷新引用和预览都没有执行本模块网络命令的能力。

use super::{fetch_process, git_command, write::WriteGuard};
use std::{
    collections::{btree_map::Entry, BTreeMap},
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use uuid::Uuid;

#[path = "git_fetch_target.rs"]
mod target;
pub use target::FetchPreview;

/// 启动 Git 后最长等待两分钟。超时同取消一样，清理进程后由工作台重新核对引用。
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
/// 不返回任务参数或进程诊断，避免用户目录与连接信息进入前端日志。
const JOB_ERROR: &str = "无法识别本次获取任务，请重新核对后再试。";

/// 操作标识只在所属项目下有效，迟到的取消不能命中新一轮获取。
type JobKey = (String, Uuid);
/// 持锁时间只包含登记、设置取消标志或移除记录，网络请求不会阻塞其他仓库。
static JOBS: Mutex<BTreeMap<JobKey, Arc<AtomicBool>>> = Mutex::new(BTreeMap::new());

/// 获取任务在调度到阻塞池之前就登记，确保等待工作线程时也能响应取消。
pub struct Job {
    /// 与取消命令一致的项目和本次操作编号。
    key: JobKey,
    /// 进程监视器与取消命令共享的停止标志。
    stop: Arc<AtomicBool>,
}

impl Job {
    /// 拒绝重用活跃编号，保留原有任务的取消能力。
    pub fn register(project_id: &str, operation_id: &str) -> Result<Self, String> {
        let key = (
            project_id.to_owned(),
            Uuid::parse_str(operation_id).map_err(|_| JOB_ERROR)?,
        );
        let mut jobs = JOBS.lock().map_err(|_| JOB_ERROR)?;
        let Entry::Vacant(entry) = jobs.entry(key.clone()) else {
            return Err("本次获取已经在进行中。".into());
        };
        let stop = Arc::new(AtomicBool::new(false));
        entry.insert(stop.clone());
        Ok(Self { key, stop })
    }

    /// 先按公共仓库加锁，再从原项目重新定位工作树，复查分支、暂存内容及远端的实际配置。
    pub fn fetch(
        &self,
        project: &Path,
        remote: &str,
        expected: &str,
        token: &str,
    ) -> Result<(), String> {
        let (_, common) = target::locate(project)?;
        let _guard = WriteGuard::repository(&common)?;
        let selected = target::inspect(project, remote, expected)?;
        if common != selected.common || token != selected.view.token {
            return Err(target::CHANGED.into());
        }
        fetch_process::execute(command(&selected), &self.stop, FETCH_TIMEOUT)
    }
}

impl Drop for Job {
    /// 启动失败、用户取消、预检失效以及正常结束都在此处清理任务记录。
    fn drop(&mut self) {
        if let Ok(mut jobs) = JOBS.lock() {
            jobs.remove(&self.key);
        }
    }
}

/// 按原项目编号取消，不再次解析目录。即使项目刚移除也能停止已登记的获取。
pub fn cancel(project_id: &str, operation_id: &str) -> Result<bool, String> {
    let key = (
        project_id.to_owned(),
        Uuid::parse_str(operation_id).map_err(|_| JOB_ERROR)?,
    );
    let jobs = JOBS.lock().map_err(|_| JOB_ERROR)?;
    if let Some(stop) = jobs.get(&key) {
        stop.store(true, Ordering::Release);
        return Ok(true);
    }
    Ok(false)
}

/// 面板打开、切换目标或重试只能调用本地预检，不启动任何传输。
pub fn preview(project: &Path, remote: &str, expected: &str) -> Result<FetchPreview, String> {
    Ok(target::inspect(project, remote, expected)?.view)
}

/// 只在确认并复核后给这一个进程开放所选协议。地址不进入命令行，系统凭据助手可以用已有凭据。
fn command(target: &target::Target) -> Command {
    let mut cmd = git_command(&target.root);
    cmd.env("GIT_ALLOW_PROTOCOL", target.protocol)
        .env("GCM_INTERACTIVE", "never")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env_remove("SSH_ASKPASS")
        .args(["-c", "credential.interactive=false", "-c", "core.askPass="]);
    if target.protocol == "ssh" {
        // 不弹出密钥口令或未知主机确认框，不自动信任新主机或改写 known_hosts。
        cmd.env(
            "GIT_SSH_COMMAND",
            "ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o UpdateHostKeys=no",
        );
    }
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
