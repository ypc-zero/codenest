//! Git 传输的进程边界。调用方决定命令、目录和环境，这里管理生命周期及脱敏诊断。

use super::{GitOutput, ERROR_LIMIT};
use std::{
    io::{self, Read},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

/// 没有诊断可读时的轮询间隔。持续输出时每读一块就重新检查取消和超时。
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// 终止请求发出后最多用这段时间核实退出，避免系统清理异常拖住调用线程。
const CLEANUP_LIMIT: Duration = Duration::from_millis(500);
/// Git 退出后只补读有限次已就绪的数据，不能等仍持有写端的助手关闭管道。
const FINAL_READS: usize = 32;
/// 相邻诊断块共享的尾部，长于所有匹配短语，避免拆开的错误被误判。
const OVERLAP: usize = 96;
/// Git 正在更新的引用可能已有一部分落盘，取消不能被解释成回滚。
const CANCELLED: &str = "获取已取消，本地引用可能已变化，请刷新后再操作。";
/// 超时同样需要重新读取仓库，避免依据旧状态继续写入。
const TIMED_OUT: &str = "获取超时，本地引用可能已变化，请刷新后重试。";
/// 进程或管道异常时不转发系统错误，其中可能包含命令行、地址或路径。
const MONITOR_FAILED: &str = "无法继续监控 Git 获取进程，请刷新并检查本地引用。";
/// 同一个本机引用检查用于两种发送模式；首次发布可将此类错误进一步提示为同名冲突。
pub(super) const PUSH_REFERENCE: &str = "远端分支与预览不符或无法更新，请先获取核对。";

/// 执行一次调用方准备好的 Fetch。只观察退出码，不接收交互输入，也不向外传递原始输出。
/// 超时从进入函数开始计时，所有提前返回路径都由进程守卫清理本次启动的进程树。
pub(super) fn execute(cmd: Command, cancel: &AtomicBool, timeout: Duration) -> Result<(), String> {
    let output = monitor(cmd, cancel, timeout, None)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(output.stderr)
    }
}

/// 获取时丢弃标准输出。本地核对需要结构化内容与退出码，只保留调用方上限加一个溢出字节。
/// 两种路径都由同一个作业守卫管理，诊断只返回固定分类，不传递原始错误流。
pub(super) fn monitor(
    cmd: Command,
    cancel: &AtomicBool,
    timeout: Duration,
    limit: Option<usize>,
) -> Result<GitOutput, String> {
    observe(cmd, cancel, timeout, limit, false)
}

/// 推送需读取有界的 porcelain 回执。取消或异常发生时，远端可能已接收提交。
pub(super) fn push(
    cmd: Command,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<GitOutput, String> {
    observe(cmd, cancel, timeout, Some(ERROR_LIMIT), true)
}

/// 两类传输共用同一个作业。诊断按动作区分，不能让推送失败显示“获取失败”或声称远端未变化。
fn observe(
    mut cmd: Command,
    cancel: &AtomicBool,
    timeout: Duration,
    limit: Option<usize>,
    pushing: bool,
) -> Result<GitOutput, String> {
    let started = Instant::now();
    // 用耗时相减，允许调用方传入极大时长，避免构造截止时刻时溢出。
    let remaining = || {
        if cancel.load(Ordering::Acquire) {
            return Err(CANCELLED);
        }
        let left = timeout.saturating_sub(started.elapsed());
        if left.is_zero() {
            return Err(TIMED_OUT);
        }
        Ok(left)
    };
    remaining()?;
    cmd.stdin(Stdio::null()).stdout(if limit.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut process = platform::Process::spawn(cmd)?;
    // 与错误管道并行排空。超过上限立即关闭读端，不随文件或引用总数无限分配内存。
    let reader = if let Some(limit) = limit {
        let pipe = process.child.stdout.take().ok_or(MONITOR_FAILED)?;
        Some(thread::spawn(move || {
            let mut payload = Vec::new();
            pipe.take(limit as u64 + 1)
                .read_to_end(&mut payload)
                .map(|_| payload)
        }))
    } else {
        None
    };
    #[cfg(windows)]
    {
        // 创建作业和查找初始线程期间也可能收到取消，恢复执行前再检查一次。
        let initial = process.initial_thread()?;
        remaining()?;
        process.resume(initial)?;
    }
    let mut diagnostics = Diagnostics {
        bytes: [0; ERROR_LIMIT],
        used: 0,
        failure: Failure::Other,
    };
    loop {
        let left = remaining()?;
        if let Some(status) = process.child.try_wait().map_err(|_| MONITOR_FAILED)? {
            // 短命进程可能在第一次轮询前就已退出，仍需读取管道里最后的错误。
            for _ in 0..FINAL_READS {
                if !diagnostics.read_ready(&mut process)? {
                    break;
                }
            }
            // 不存在的可选配置会以状态 1 且没有诊断退出，调用方要据此区分“未设置”和读取失败。
            let stderr = if (status.success() || limit.is_some()) && diagnostics.used == 0 {
                String::new()
            } else {
                diagnostics.message(pushing).to_owned()
            };
            // 回收本次进程树，确保残余助手不持有管道写端，随后取得本机查询的完整结果。
            drop(process);
            let stdout = match reader {
                Some(handle) => handle
                    .join()
                    .map_err(|_| MONITOR_FAILED)?
                    .map_err(|_| MONITOR_FAILED)?,
                None => Vec::new(),
            };
            return Ok(GitOutput {
                status,
                stdout,
                stderr,
            });
        }
        if !diagnostics.read_ready(&mut process)? {
            thread::sleep(left.min(POLL_INTERVAL));
        }
    }
}

/// 启动错误仅区分权限与程序、工作目录不可用，不把系统路径带回界面。
fn start_error(error: io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "无法启动 Git，请检查程序和项目目录的访问权限。",
        _ => "无法启动 Git，请检查 Git 是否已安装以及项目目录是否可用。",
    }
}

/// 固定大小的错误流窗口。每次只保留分类结果和跨块匹配所需的少量字节。
struct Diagnostics {
    /// 复用 Git 诊断上限，持续排空大输出时不会随数据量扩容。
    bytes: [u8; ERROR_LIMIT],
    /// 当前窗口实际填入的字节数，包括上一窗口保留的尾部。
    used: usize,
    /// 已识别的最具体原因，后续通用提示不能覆盖它。
    failure: Failure,
}

impl Diagnostics {
    /// 仅读取已经就绪的字节，返回是否有进展。一次最多读一块，给取消检查让出机会。
    fn read_ready(&mut self, process: &mut platform::Process) -> Result<bool, &'static str> {
        let count = process.read_stderr(&mut self.bytes[self.used..])?;
        self.used += count;
        if self.used == self.bytes.len() {
            self.failure = self.failure.max(Failure::detect(&mut self.bytes));
            self.bytes.copy_within(ERROR_LIMIT - OVERLAP.., 0);
            self.used = OVERLAP;
        }
        Ok(count != 0)
    }

    /// 合并最后一个不足整块的诊断。每个分支都只返回固定文案，包括无法识别的错误。
    fn message(&mut self, pushing: bool) -> &'static str {
        match self
            .failure
            .max(Failure::detect(&mut self.bytes[..self.used]))
        {
            Failure::Other if pushing => "推送未得到完整回执，请检查远端设置和接收规则。",
            Failure::Permission if pushing => "远端拒绝写入，请检查仓库权限和分支保护规则。",
            Failure::Reference if pushing => PUSH_REFERENCE,
            Failure::Other => "Git 获取失败，请检查远端设置并刷新仓库状态。",
            Failure::Network => "无法连接远端，请检查网络、代理和证书设置。",
            Failure::Permission => "Git 获取失败，请检查仓库和本地目录的访问权限。",
            Failure::Authentication => "远端认证失败，请检查登录凭据或 SSH 密钥。",
            Failure::Reference => "无法获取或更新 Git 引用，请刷新后检查引用和锁文件。",
        }
    }
}

/// 按诊断优先级排列。具体的引用、认证错误优先于伴随的访问受限或连接中断。
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Failure {
    /// 未知退出码或尚未读到可识别的错误。
    Other,
    /// 连接、代理、名称解析或证书校验异常。
    Network,
    /// 无权读取远端仓库，或无法写入本地 Git 目录。
    Permission,
    /// 登录凭据、非交互认证或 SSH 身份验证失败。
    Authentication,
    /// 远端缺失指定引用，或本地更新引用受阻。
    Reference,
}

impl Failure {
    /// 只匹配 Git 在 C 语言环境下的固定短语，允许诊断混入非 UTF-8 文件名和进度信息。
    fn detect(bytes: &mut [u8]) -> Self {
        bytes.make_ascii_lowercase();
        let text = String::from_utf8_lossy(bytes);
        let contains = |patterns: &[&str]| patterns.iter().any(|pattern| text.contains(pattern));
        if contains(&[
            "cannot lock ref",
            "unable to update local ref",
            "some local refs could not be updated",
            "failed to update ref",
            "unable to resolve reference",
            "couldn't find remote ref",
            "invalid refspec",
            "would clobber existing tag",
            "non-fast-forward",
            "unable to write ref",
            "bad ref",
            "not our ref",
            "codenest-push-ref-changed",
        ]) {
            Self::Reference
        } else if contains(&[
            "authentication failed",
            "authentication required",
            "http basic: access denied",
            "could not read username",
            "could not read password",
            // Git 2.56 在 credential.interactive=false 且凭据助手没有结果时使用此诊断。
            "unable to get password from user",
            "terminal prompts disabled",
            "permission denied (",
            "host key verification failed",
            "publickey",
            "returned error: 401",
            "401 unauthorized",
        ]) {
            Self::Authentication
        } else if contains(&[
            "permission denied",
            "access denied",
            "access is denied",
            "repository not found",
            "returned error: 403",
            "403 forbidden",
            "insufficient permission",
            "not authorized",
            "read-only file system",
        ]) {
            Self::Permission
        } else if contains(&[
            "could not resolve",
            "couldn't resolve",
            "failed to connect",
            "unable to connect",
            "connection refused",
            "connection reset",
            "connection timed out",
            "operation timed out",
            "network is unreachable",
            "no route to host",
            "ssl certificate",
            "ssl_connect",
            "unable to access",
            "could not read from remote repository",
        ]) {
            Self::Network
        } else {
            Self::Other
        }
    }
}

/// Windows 先挂起 Git 并加入独占作业，再恢复唯一的初始线程，消除助手抢先启动的窗口。
#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        mem::size_of,
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{
            ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_NOT_CONNECTED, HANDLE,
            INVALID_HANDLE_VALUE,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD,
                THREADENTRY32,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
                JobObjectExtendedLimitInformation, QueryInformationJobObject,
                SetInformationJobObject, TerminateJobObject,
                JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            },
            Pipes::PeekNamedPipe,
            Threading::{
                GetProcessIdOfThread, OpenThread, ResumeThread, CREATE_NO_WINDOW, CREATE_SUSPENDED,
                THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
            },
        },
    };

    /// 无法保证完整进程树受控时拒绝执行，不回退到只管理 Git 主进程的模式。
    const ISOLATION_FAILED: &str = "无法安全启动 Git 获取进程，请检查系统权限后重试。";

    /// 管理一次 Fetch 的进程和独占作业，任何返回路径都会触发清理。
    pub(super) struct Process {
        /// 由标准库保管进程和错误管道句柄，供主循环查询退出状态及读取诊断。
        pub(super) child: Child,
        /// 匿名、不可继承的作业句柄，最后一个句柄关闭时系统也会清理作业内的进程。
        job: OwnedHandle,
    }

    /// 接管新建的 Win32 句柄。快照失败返回 INVALID_HANDLE_VALUE，作业和线程失败返回空指针。
    /// 安全要求：调用者只能交出尚未被接管、需要由 CloseHandle 关闭的独占句柄。
    unsafe fn owned(raw: HANDLE) -> Result<OwnedHandle, &'static str> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return Err(ISOLATION_FAILED);
        }
        // 安全性：已排除两种失败值，调用方转移所有权后仅由 OwnedHandle 关闭一次。
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    impl Process {
        /// 作业不允许子进程脱离。保留 git_command 的无窗口标识，创建时额外挂起初始线程。
        pub(super) fn spawn(mut cmd: Command) -> Result<Self, &'static str> {
            // 安全性：空安全属性和名称创建不可继承的匿名作业，返回值立即交给守卫。
            let job = unsafe { owned(CreateJobObjectW(null(), null()))? };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // 安全性：作业句柄仍存活，指针和大小都对应扩展限制结构，调用期间不移动。
            if unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            } == 0
            {
                return Err(ISOLATION_FAILED);
            }
            let mut child = cmd
                .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
                .stderr(Stdio::piped())
                .spawn()
                .map_err(start_error)?;
            // 安全性：两个句柄均来自本次创建，Git 还未执行，不可能已派生 ssh 或凭据助手。
            if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0
            {
                // 例如宿主作业不允许嵌套。此时只能按本次 Child 句柄终止尚未运行的进程。
                let _ = child.kill();
                return Err(ISOLATION_FAILED);
            }
            Ok(Self { child, job })
        }

        /// 稳定版标准库没有公开主线程句柄。只打开快照中属于本次挂起进程的唯一线程。
        pub(super) fn initial_thread(&self) -> Result<OwnedHandle, &'static str> {
            // 安全性：仅请求线程快照，句柄由局部守卫在所有分支上关闭。
            let snapshot = unsafe { owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))? };
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut thread_id = None;
            // 安全性：结构体长度已初始化，枚举期间快照及可写缓冲区均有效。
            let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
            while found != 0 {
                if entry.th32OwnerProcessID == self.child.id()
                    && thread_id.replace(entry.th32ThreadID).is_some()
                {
                    // 出现额外线程时无法可靠确定初始线程，交给作业统一回收。
                    return Err(ISOLATION_FAILED);
                }
                // 安全性：继续使用同一快照和同一结构，仅遍历线程编号和归属。
                found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
            }
            let id = thread_id.ok_or(ISOLATION_FAILED)?;
            // 安全性：仅申请归属核验与恢复权限，不允许继承；实际操作前还会按句柄复核归属。
            unsafe {
                owned(OpenThread(
                    THREAD_QUERY_LIMITED_INFORMATION | THREAD_SUSPEND_RESUME,
                    0,
                    id,
                ))
            }
        }

        /// 通过线程句柄重新核验归属，避免快照过期或编号复用导致误操作其他进程。
        pub(super) fn resume(&self, initial: OwnedHandle) -> Result<(), &'static str> {
            // 安全性：从归属检查到恢复持有同一线程和进程句柄，仅接受一次挂起的初始线程。
            unsafe {
                if GetProcessIdOfThread(initial.as_raw_handle()) != self.child.id()
                    || ResumeThread(initial.as_raw_handle()) != 1
                {
                    return Err(ISOLATION_FAILED);
                }
            }
            Ok(())
        }

        /// PeekNamedPipe 也支持匿名管道。唯一读者只取当前可读的字节，永远不等助手发来 EOF。
        pub(super) fn read_stderr(&mut self, buffer: &mut [u8]) -> Result<usize, &'static str> {
            let pipe = self.child.stderr.as_mut().ok_or(MONITOR_FAILED)?;
            let mut available = 0;
            // 安全性：只请求可用字节数，管道由 Child 持有，其他可选输出指针均为空。
            if unsafe {
                PeekNamedPipe(
                    pipe.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                return match io::Error::last_os_error().raw_os_error().map(|e| e as u32) {
                    Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA) => Ok(0),
                    _ => Err(MONITOR_FAILED),
                };
            }
            let count = buffer.len().min(available as usize);
            if count == 0 {
                return Ok(0);
            }
            pipe.read(&mut buffer[..count]).map_err(|_| MONITOR_FAILED)
        }
    }

    impl Drop for Process {
        /// 主进程正常退出也可能留下助手。只清理本次作业，限时核实退出，不按程序名查杀。
        fn drop(&mut self) {
            let job = self.job.as_raw_handle();
            // 安全性：独占作业句柄在析构函数结束后才关闭，失败时仍有关闭作业即终止的保障。
            if unsafe { TerminateJobObject(job, 1) } == 0 {
                let _ = self.child.kill();
                return;
            }
            let started = Instant::now();
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            while started.elapsed() < CLEANUP_LIMIT {
                // 安全性：指定的统计信息类型、可写缓冲区及大小匹配，不需要返回长度。
                let ok = unsafe {
                    QueryInformationJobObject(
                        job,
                        JobObjectBasicAccountingInformation,
                        (&raw mut info).cast(),
                        size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                        null_mut(),
                    )
                };
                if ok == 0 || info.ActiveProcesses == 0 {
                    break;
                }
                thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

/// Unix 将 Git 放入独立进程组。错误流使用本地套接字对，只有父端采用非阻塞读取。
#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::CommandExt},
    };

    /// POSIX 进程组的强制终止信号，避免等待交互式助手自行处理退出请求。
    const SIGKILL: i32 = 9;

    unsafe extern "C" {
        /// 给指定的独立进程组发送信号。绝不传入当前进程组或根据程序名选择目标。
        fn killpg(group: i32, signal: i32) -> i32;
    }

    /// 与 Windows 守卫提供相同的轮询接口，退出时负责回收尚未结束的直接子进程。
    pub(super) struct Process {
        /// 作为新进程组组长启动的 Git。
        pub(super) child: Child,
        /// 即使后代保留写端，也不会阻塞当前调用的本地错误流读端。
        stderr: UnixStream,
    }

    impl Process {
        /// 通过标准库在执行程序前创建独立进程组，调用方传入的环境和参数保持原样。
        pub(super) fn spawn(mut cmd: Command) -> Result<Self, &'static str> {
            let (stderr, writer) = UnixStream::pair().map_err(start_error)?;
            stderr.set_nonblocking(true).map_err(start_error)?;
            let child = cmd
                .process_group(0)
                .stderr(OwnedFd::from(writer))
                .spawn()
                .map_err(start_error)?;
            Ok(Self { child, stderr })
        }

        /// 暂无数据或系统调用被信号打断时交还控制权，下次轮询再读。
        pub(super) fn read_stderr(&mut self, buffer: &mut [u8]) -> Result<usize, &'static str> {
            match self.stderr.read(buffer) {
                Ok(count) => Ok(count),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    Ok(0)
                }
                Err(_) => Err(MONITOR_FAILED),
            }
        }
    }

    impl Drop for Process {
        /// 只在组长尚未被回收时按组终止，避免使用已经可被系统复用的组号。
        fn drop(&mut self) {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            let group = self.child.id() as i32;
            // 安全性：组长仍由本次 Child 持有，且组号大于 1，不会作用于调用者所在的组。
            if group <= 1 || unsafe { killpg(group, SIGKILL) } != 0 {
                let _ = self.child.kill();
            }
            let started = Instant::now();
            while started.elapsed() < CLEANUP_LIMIT && matches!(self.child.try_wait(), Ok(None)) {
                thread::sleep(POLL_INTERVAL);
            }
        }
    }
}

#[cfg(test)]
#[path = "git_fetch_process_tests.rs"]
mod tests;
