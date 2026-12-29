//! 显式获取所选远端。进入项目、刷新引用和预览都没有执行本模块网络命令的能力。

use super::{fetch_process, write::WriteGuard};
use std::{
    cell::RefCell,
    collections::{btree_map::Entry, BTreeMap},
    path::Path,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

#[path = "git_fetch_store.rs"]
mod store;
#[path = "git_fetch_target.rs"]
pub(super) mod target;
pub use target::FetchPreview;

/// 预检、下载和确认共用两分钟预算。本地引用提交开始后不再强制中断。
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
/// 不返回任务参数或进程诊断，避免用户目录与连接信息进入前端日志。
const JOB_ERROR: &str = "无法识别本次获取任务，请重新核对后再试。";

/// 操作标识只在所属项目下有效，迟到的取消不能命中新一轮获取。
type JobKey = (String, Uuid);
/// 持锁时间只包含登记、设置取消标志或移除记录，网络请求不会阻塞其他仓库。
static JOBS: Mutex<BTreeMap<JobKey, Option<Arc<AtomicBool>>>> = Mutex::new(BTreeMap::new());

/// 仅在运行同步本地查询的阻塞线程内传递预算。不会进入其他仓库的浏览、写入或异步任务。
type ReadScope = (Arc<AtomicBool>, Instant);
thread_local! {
    /// 作用域守卫退出时恢复旧值，即使查询返回错误或发生 panic，也不会污染下次复用该线程的任务。
    static LOCAL_FETCH: RefCell<Option<ReadScope>> = const { RefCell::new(None) };
}

/// 返回当前同步查询的取消标志和剩余时间。其他调用方保留原有的本地命令行为。
pub(super) fn query_budget() -> Option<(Arc<AtomicBool>, Duration)> {
    LOCAL_FETCH.with_borrow(|scope| {
        scope.as_ref().map(|(stop, started)| {
            (
                stop.clone(),
                FETCH_TIMEOUT.saturating_sub(started.elapsed()),
            )
        })
    })
}

/// 保存外层的读取预算，禁止把本次查询的标志泄露给阻塞池的后续调用。
struct RestoreScope(Option<ReadScope>);

impl Drop for RestoreScope {
    /// 只在创建本守卫的同步调用内恢复，不跨越异步挂起点。
    fn drop(&mut self) {
        LOCAL_FETCH.replace(self.0.take());
    }
}

/// 获取任务在调度到阻塞池之前就登记，确保等待工作线程时也能响应取消。
pub struct Job {
    /// 与取消命令一致的项目和本次操作编号。
    key: JobKey,
    /// 进程监视器与取消命令共享的停止标志。
    stop: Arc<AtomicBool>,
    /// 登记时间包含阻塞池的排队耗时。各阶段不得重新开始计时。
    started: Instant,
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
        entry.insert(Some(stop.clone()));
        Ok(Self {
            key,
            stop,
            started: Instant::now(),
        })
    }

    /// 每次本机复查前后都检查停止标志，拒绝在用户已取消或超时后启动网络或写入引用。
    fn remaining(&self) -> Result<Duration, String> {
        if self.stop.load(Ordering::Acquire) {
            return Err("获取已取消，未写入跟踪分支。".into());
        }
        let remaining = FETCH_TIMEOUT.saturating_sub(self.started.elapsed());
        if remaining.is_zero() {
            return Err("获取超时，未写入跟踪分支。".into());
        }
        Ok(remaining)
    }

    /// 所有只读 Git 子进程都能在取消时停止。退出时先检查预算，避免底层通用提示覆盖取消原因。
    fn local<T>(&self, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.remaining()?;
        let _restore = RestoreScope(LOCAL_FETCH.replace(Some((self.stop.clone(), self.started))));
        let result = read();
        self.remaining()?;
        result
    }

    /// 先按公共仓库加锁，再从原项目重新定位工作树，复查分支、暂存内容及远端的实际配置。
    pub fn fetch(
        &self,
        project: &Path,
        remote: &str,
        expected: &str,
        token: &str,
    ) -> Result<(), String> {
        let (_, common) = self.local(|| target::locate(project))?;
        let _guard = WriteGuard::repository(&common)?;
        let selected = self.local(|| target::inspect(project, remote, expected))?;
        if common != selected.common || token != selected.view.token {
            return Err(target::CHANGED.into());
        }
        let download = self.local(|| store::Download::prepare(&selected))?;
        let transfer = command(download.transport(&selected), &selected);
        fetch_process::execute(transfer, &self.stop, self.remaining()?)?;
        self.remaining()?;
        // 下载期间用户可能在其他工具改名、换仓或更改配置。已下载对象可复用，过时的结果不能写入引用。
        let current = self.local(|| target::inspect(project, remote, expected))?;
        if current.view.token != token {
            return Err(target::CHANGED.into());
        }
        let received = self.local(|| download.finish(&current))?;
        {
            // 与取消命令同锁完成最后一次检查。此后只能等待 Git 提交或自行回滚，不杀正在持锁的进程。
            let mut jobs = JOBS.lock().map_err(|_| JOB_ERROR)?;
            self.remaining()?;
            jobs.get_mut(&self.key).ok_or(JOB_ERROR)?.take();
        }
        download.publish(&current.root, &received)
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
    if let Some(Some(stop)) = jobs.get(&key) {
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
fn command(mut cmd: Command, target: &target::Target) -> Command {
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

/// 在同一阻塞线程连续模拟不同项目，查询失败也要恢复外层状态，避免其他标签继承停止标志。
#[test]
fn local_query_scope_is_thread_bound_and_restored_after_errors() {
    let job = Job::register("scope", &Uuid::new_v4().to_string()).unwrap();
    assert!(query_budget().is_none());
    let result: Result<(), String> = job.local(|| {
        let (flag, time) = query_budget().unwrap();
        assert!(Arc::ptr_eq(&job.stop, &flag));
        assert!(time <= FETCH_TIMEOUT);
        assert!(std::thread::spawn(|| query_budget().is_none())
            .join()
            .unwrap());
        Err("本地查询已失效".into())
    });
    assert_eq!(result.unwrap_err(), "本地查询已失效");
    assert!(query_budget().is_none());
}
