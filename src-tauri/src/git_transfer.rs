//! 手动传输共享的任务登记、取消和本地复查预算。所有状态只在本进程内有效。

use super::{fetch_process, GitOutput};
use std::{
    cell::RefCell,
    collections::{btree_map::Entry, BTreeMap},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use uuid::Uuid;

/// 从登记开始计算两分钟，覆盖阻塞池排队、本地重新核对和传输。
const TIMEOUT: Duration = Duration::from_secs(120);
/// 诊断不含项目编号、外部地址或启动命令。
const JOB_ERROR: &str = "无法识别本次 Git 传输任务，请重新核对后再试。";

/// 取消时必须同时匹配动作、项目和本次 UUID。不同入口即使编号恰好相同也不得互相取消。
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Kind {
    /// 获取只在隔离仓库准备临时引用，成功之后单独写入本地跟踪分支。
    Fetch,
    /// 只向已明确确认的一个远端分支发送一个固定提交。
    Push,
    /// 尚未生成项目编号的克隆任务，独立工作区互斥和本次 UUID 共同隔离。
    Clone,
}

/// 活跃任务的唯一身份。关联工作树的互斥由仓库写入锁另行保证。
type Key = (Kind, String, Uuid);
/// Some 表示仍可中断，None 表示已进入不能强杀的本地引用事务。
static JOBS: Mutex<BTreeMap<Key, Option<Arc<AtomicBool>>>> = Mutex::new(BTreeMap::new());

/// 读命令与传输共享取消标志和开始时间，作用域不跨线程、不跨异步挂起点。
type Scope = (Arc<AtomicBool>, Instant);
thread_local! {
    /// 只影响当前阻塞工作线程内的查询，防止其他标签继承任务的剩余时间。
    static LOCAL: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// 供统一的本机 Git 查询入口读取当前任务预算。普通离线浏览不额外创建进程作业。
pub(super) fn query_budget() -> Option<(Arc<AtomicBool>, Duration)> {
    LOCAL.with_borrow(|scope| {
        scope
            .as_ref()
            .map(|(stop, started)| (stop.clone(), TIMEOUT.saturating_sub(started.elapsed())))
    })
}

/// 通过守卫恢复外层任务，即使查询返回错误或发生 panic 也不影响后续调用。
struct RestoreScope(Option<Scope>);

impl Drop for RestoreScope {
    /// 将进入作用域前的读取预算放回当前工作线程。
    fn drop(&mut self) {
        LOCAL.replace(self.0.take());
    }
}

/// 一个已登记的传输操作。只有最外层命令持有守卫，退出作用域就自动清除登记。
pub(super) struct Task {
    /// 注册、取消、结束都使用同一组键。
    key: Key,
    /// 与后台进程监视器共享的取消位，不持全局锁等待子进程。
    stop: Arc<AtomicBool>,
    /// 从命令登记时计时，避免每次核对重复获得一整个超时预算。
    started: Instant,
}

impl Task {
    /// 在调度到阻塞池之前登记，拒绝覆盖已有操作的取消标志。
    pub(super) fn register(
        kind: Kind,
        project_id: &str,
        operation_id: &str,
    ) -> Result<Self, String> {
        let key = (
            kind,
            project_id.to_owned(),
            Uuid::parse_str(operation_id).map_err(|_| JOB_ERROR)?,
        );
        let mut jobs = JOBS.lock().map_err(|_| JOB_ERROR)?;
        let Entry::Vacant(entry) = jobs.entry(key.clone()) else {
            return Err("本次 Git 传输已经在进行中。".into());
        };
        let stop = Arc::new(AtomicBool::new(false));
        entry.insert(Some(stop.clone()));
        Ok(Self {
            key,
            stop,
            started: Instant::now(),
        })
    }

    /// 在阶段边界优先报告取消或超时，不把调用方的取消显示成普通配置错误。
    fn remaining(&self) -> Result<Duration, String> {
        let remaining = TIMEOUT.saturating_sub(self.started.elapsed());
        let cause = if self.stop.load(Ordering::Acquire) {
            "已取消"
        } else if remaining.is_zero() {
            "超时"
        } else {
            return Ok(remaining);
        };
        Err(match self.key.0 {
            Kind::Fetch => format!("获取{cause}，未写入跟踪分支。"),
            Kind::Push => {
                format!("推送{cause}。远端可能已更新，请先获取并核对分支，不要直接重试。")
            }
            Kind::Clone => format!("克隆{cause}，没有加入项目。请核对目标目录后再试。"),
        })
    }

    /// 只在同步查询期间设置线程预算。耗时的本地 Git 命令也需要响应取消。
    pub(super) fn local<T>(&self, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.remaining()?;
        let _restore = RestoreScope(LOCAL.replace(Some((self.stop.clone(), self.started))));
        let result = read();
        self.remaining()?;
        result
    }

    /// 获取只核对进程终态，丢弃所有标准输出和原始诊断。
    pub(super) fn download(&self, command: Command) -> Result<(), String> {
        fetch_process::execute(command, &self.stop, self.remaining()?)?;
        self.remaining().map(|_| ())
    }

    /// 克隆只在临时目录检出。取消、超时或缺少完整的进程结果均不进入落盘阶段。
    pub(super) fn clone_into(&self, command: Command) -> Result<(), String> {
        let result = fetch_process::execute(command, &self.stop, self.remaining()?);
        self.remaining()?;
        result.map_err(|reason| {
            // 进程监控仅返回固定诊断。保留认证和连接分类，其他错误不透出传输地址或进程参数。
            if reason.contains("认证") || reason.contains("连接远端") {
                reason
            } else if reason.contains("访问权限") {
                "无法访问仓库或保存文件，请检查仓库地址和目录权限。".into()
            } else {
                "克隆失败，请检查仓库地址、默认分支、访问权限和磁盘空间。".into()
            }
        })
    }

    /// 跟踪传输的进程树。若 Git 已返回成功的回执，稍晚送达的取消请求不能把远端成功说成失败。
    pub(super) fn push(&self, command: Command) -> Result<GitOutput, String> {
        let result = fetch_process::push(command, &self.stop, self.remaining()?);
        match result {
            Ok(receipt) => Ok(receipt),
            Err(_) => {
                self.remaining()?;
                Err("推送连接中断，无法确认远端状态。请先获取并核对分支，不要直接重试。".into())
            }
        }
    }

    /// 与取消请求同锁完成最后一次检查。开始写入本地引用后只等待事务正常结束。
    pub(super) fn finish(&self) -> Result<(), String> {
        let mut jobs = JOBS.lock().map_err(|_| JOB_ERROR)?;
        self.remaining()?;
        jobs.get_mut(&self.key)
            .ok_or(JOB_ERROR)?
            .take()
            .ok_or(JOB_ERROR)?;
        Ok(())
    }
}

impl Drop for Task {
    /// 命令异常、预检过期、取消和正常结束均移除本次登记。
    fn drop(&mut self) {
        if let Ok(mut jobs) = JOBS.lock() {
            jobs.remove(&self.key);
        }
    }
}

/// 不重新解析目录。即使原项目已移除，也能结束仍登记在它名下的传输。
pub(super) fn cancel(kind: Kind, project_id: &str, operation_id: &str) -> Result<bool, String> {
    let key = (
        kind,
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

/// 同一阻塞线程连续处理不同项目，错误返回也应恢复线程原先的取消环境。
#[test]
fn local_query_scope_is_thread_bound_and_restored_after_errors() {
    let job = Task::register(Kind::Fetch, "scope", &Uuid::new_v4().to_string()).unwrap();
    assert!(query_budget().is_none());
    let result: Result<(), String> = job.local(|| {
        let (flag, time) = query_budget().unwrap();
        assert!(Arc::ptr_eq(&job.stop, &flag));
        assert!(time <= TIMEOUT);
        assert!(std::thread::spawn(|| query_budget().is_none())
            .join()
            .unwrap());
        Err("本地查询已失效".into())
    });
    assert_eq!(result.unwrap_err(), "本地查询已失效");
    assert!(query_budget().is_none());
}

/// 人工构造超时与进入本地事务两个边界，不依赖网络或墙钟延时。
#[test]
fn expired_task_stops_before_work_and_finishing_task_cannot_be_cancelled() {
    let id = Uuid::new_v4().to_string();
    let mut task = Task::register(Kind::Fetch, "boundary", &id).unwrap();
    task.started -= TIMEOUT;
    assert!(task
        .local::<()>(|| panic!("任务已经超时"))
        .unwrap_err()
        .contains("超时"));
    drop(task);
    let task = Task::register(Kind::Fetch, "boundary", &id).unwrap();
    task.finish().unwrap();
    assert!(!cancel(Kind::Fetch, "boundary", &id).unwrap());
    assert!(task.finish().is_err());
}

/// 两种传输同一时刻拿到相同 UUID，也不能由另一个入口取消。
#[test]
fn cancellation_never_crosses_transfer_kinds() {
    let id = Uuid::new_v4().to_string();
    let fetch = Task::register(Kind::Fetch, "project", &id).unwrap();
    let push = Task::register(Kind::Push, "project", &id).unwrap();
    assert!(cancel(Kind::Push, "project", &id).unwrap());
    let message = push.remaining().unwrap_err();
    assert!(message.contains("推送已取消") && message.contains("先获取"));
    fetch.finish().unwrap();
}
