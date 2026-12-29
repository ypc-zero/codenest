//! 使用当前测试程序充当 Git 和它的助手。只在本次构建目录创建样本，不访问仓库、网络或个人配置。

use super::*;
use std::{
    env,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process,
};

/// 测试子进程入口由父测试显式选择，不让递归启动的测试程序运行整个测试集。
const PROBE: &str = "git::fetch_process::tests::fetch_process_probe";
/// 给繁忙的并行构建机留出进程启动时间，同时限制断言失败时的等待。
const START_LIMIT: Duration = Duration::from_secs(5);
/// 模拟卡住的助手也设置最终退出时限，避免执行器回归时留下永久进程。
const PROBE_LIMIT: Duration = Duration::from_secs(15);
/// 全部是虚构的敏感信息，覆盖地址、账号、令牌和本地路径，不读取任何真实凭据。
const PRIVATE_TEXT: &str =
    "https://test-user:test-secret@private.invalid/path?token=sample-key C:\\secret\\private";

/// 在当前工作树的构建目录内独占一个新建目录，测试间不共享标记、文件锁或环境变量。
struct Sample(PathBuf);

impl Sample {
    /// 在测试二进制旁创建随机目录，保留空格和中文以验证工作目录传递。
    fn new() -> Self {
        let executable = env::current_exe().unwrap();
        let dir = executable
            .parent()
            .unwrap()
            .join(format!("获取 样本-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    /// 模拟调用方已准备好工作目录、参数和环境的命令。
    fn command(&self, mode: &str) -> Command {
        let mut cmd = probe_command(mode);
        cmd.current_dir(&self.0);
        cmd
    }

    /// 等待模拟进程真正持有锁，避免依赖固定延时来推测它已经启动。
    fn ready(&self, role: &str) {
        let marker = self.0.join(format!("{role}.ready"));
        assert!(
            until(START_LIMIT, || marker.exists()),
            "子进程未就绪：{role}"
        );
        assert!(!self.released(role), "子进程已提前退出：{role}");
    }

    /// 通过操作系统释放文件锁来判断进程已退出，无需按照名称或可复用的 PID 查找进程。
    fn released(&self, role: &str) -> bool {
        let lock = File::options()
            .read(true)
            .write(true)
            .open(self.0.join(format!("{role}.lock")))
            .unwrap();
        lock.try_lock().is_ok()
    }

    /// 确认主程序和实际启动过的助手均已退出，不能仅检查主程序的返回值。
    fn assert_tree_gone(&self) {
        for role in ["parent", "helper"] {
            assert!(
                self.0.join(format!("{role}.ready")).exists(),
                "检查退出前未观察到进程启动：{role}"
            );
            assert!(
                until(Duration::from_secs(2), || self.released(role)),
                "进程未清理：{role}"
            );
        }
    }
}

impl Drop for Sample {
    /// 只移除本次测试成功创建的独占样本，不接触其他构建产物。
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 创建仅执行指定探针的真实子进程。清空继承环境，所有参数与样本数据均由测试提供。
fn probe_command(mode: &str) -> Command {
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.args(["--ignored", "--exact", PROBE, "--nocapture"])
        .env_clear()
        .env("CODENEST_FETCH_PROBE", mode);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    cmd
}

/// 以短间隔等待样本条件，避免在测试回归时无限等待。
fn until(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if condition() {
            return true;
        }
        thread::sleep(POLL_INTERVAL);
    }
    false
}

/// 先锁定再写入就绪标记。由探针保留返回的文件，直到系统在进程退出时释放锁。
fn hold(role: &str) -> File {
    let lock = File::create(format!("{role}.lock")).unwrap();
    lock.try_lock().unwrap();
    fs::write(format!("{role}.ready"), []).unwrap();
    lock
}

/// 通过测试程序自身模拟进程树、无输入运行、错误输出和持续占用管道，不使用外部脚本。
#[test]
#[ignore = "由执行器专项测试通过 --exact 启动"]
fn fetch_process_probe() {
    let mode = env::var("CODENEST_FETCH_PROBE").unwrap();
    match mode.as_str() {
        "read" => {
            io::stdout().write_all(b"one\0two\0").unwrap();
            process::exit(0);
        }
        "no-key" => process::exit(1),
        "success" => {
            let mut byte = [0];
            assert_eq!(io::stdin().read(&mut byte).unwrap(), 0);
            println!("{PRIVATE_TEXT}");
            eprintln!("authentication failed {PRIVATE_TEXT}");
            fs::write("ran", []).unwrap();
        }
        "failure" => {
            println!("cannot lock ref {PRIVATE_TEXT}");
            io::stderr().write_all(&[0xff, 0xfe]).unwrap();
            eprintln!("{} {PRIVATE_TEXT}", env::var("REASON").unwrap());
            process::exit(23);
        }
        "large" => {
            // 强制让认证短语跨越窗口边界，随后再写入数百倍的无用数据。
            let mut stderr = io::stderr().lock();
            let mut stdout = io::stdout().lock();
            stderr.write_all(&[b' '; ERROR_LIMIT - 5]).unwrap();
            stderr.write_all(b"Authentication failed\n").unwrap();
            let block = [b'x'; ERROR_LIMIT];
            for _ in 0..512 {
                stdout.write_all(&block).unwrap();
                stderr.write_all(&block).unwrap();
            }
            fs::write("drained", []).unwrap();
            process::exit(24);
        }
        "busy" => {
            // 先确认错误流已经超过一个窗口，再通知父测试开始计量取消响应。
            let mut stderr = io::stderr().lock();
            let block = [b'x'; ERROR_LIMIT];
            stderr.write_all(&block).unwrap();
            stderr.write_all(&block).unwrap();
            let _busy = hold("busy");
            let start = Instant::now();
            while start.elapsed() < PROBE_LIMIT {
                stderr.write_all(&block).unwrap();
            }
        }
        "tree" | "leave-helper" | "fail-with-helper" => {
            let _parent = hold("parent");
            // 助手继承错误管道，模拟 Git for Windows 启动 ssh 或凭据助手。
            let mut helper = probe_command("helper").spawn().unwrap();
            assert!(until(START_LIMIT, || Path::new("helper.ready").exists()));
            assert!(helper.try_wait().unwrap().is_none());
            if mode == "tree" {
                thread::sleep(PROBE_LIMIT);
            } else if mode == "fail-with-helper" {
                eprintln!("cannot lock ref {PRIVATE_TEXT}");
                process::exit(25);
            }
        }
        "helper" => {
            let _helper = hold("helper");
            thread::sleep(PROBE_LIMIT);
        }
        "sibling" => {
            let _sibling = hold("sibling");
            assert!(until(PROBE_LIMIT, || Path::new("finish").exists()));
        }
        _ => panic!("未知的测试子进程模式"),
    }
}

/// 直接运行项目准备的 Git 命令，覆盖 Git for Windows 启动器，仅读取版本且禁止访问个人配置。
#[test]
fn runs_prepared_local_git_command() {
    let sample = Sample::new();
    let mut cmd = crate::git::git_command(&sample.0);
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", sample.0.join("empty-config"))
        .env("GIT_CEILING_DIRECTORIES", sample.0.parent().unwrap())
        .arg("--version");
    execute(cmd, &AtomicBool::new(false), START_LIMIT).unwrap();
}

/// 即便上层已绑定文件，执行器也要关闭输入、抑制输出，并以退出码判断成功。
#[test]
fn success_is_noninteractive_and_keeps_output_private() {
    let sample = Sample::new();
    let input = sample.0.join("input");
    let output = sample.0.join("output");
    let errors = sample.0.join("errors");
    fs::write(&input, b"not interactive").unwrap();
    let mut cmd = sample.command("success");
    cmd.stdin(File::open(input).unwrap())
        .stdout(File::create(&output).unwrap())
        .stderr(File::create(&errors).unwrap());
    execute(cmd, &AtomicBool::new(false), START_LIMIT).unwrap();
    assert!(sample.0.join("ran").exists());
    assert!(fs::read(output).unwrap().is_empty());
    assert!(fs::read(errors).unwrap().is_empty());
}

/// 不存在的程序必须返回固定中文提示，系统错误中的私有路径和参数不能透出。
#[test]
fn spawn_failure_does_not_echo_the_command() {
    let sample = Sample::new();
    let mut cmd = Command::new(sample.0.join("missing-private-program.exe"));
    cmd.arg(PRIVATE_TEXT);
    assert_eq!(
        execute(cmd, &AtomicBool::new(false), START_LIMIT).unwrap_err(),
        "无法启动 Git，请检查 Git 是否已安装以及项目目录是否可用。"
    );
}

/// 已取消和零预算都必须在执行命令前返回；即使同时超时也优先告知用户已取消。
#[test]
fn cancellation_and_expired_budget_prevent_start() {
    let sample = Sample::new();
    for (cancel, timeout, expected) in [
        (true, START_LIMIT, CANCELLED),
        (true, Duration::ZERO, CANCELLED),
        (false, Duration::ZERO, TIMED_OUT),
    ] {
        let error =
            execute(sample.command("success"), &AtomicBool::new(cancel), timeout).unwrap_err();
        assert_eq!(error, expected);
        assert!(!sample.0.join("ran").exists());
    }
}

/// 本地命令可以返回结构化输出，缺少可选配置不能被误判为 Git 诊断。仍然只允许一个溢出字节。
#[test]
fn monitored_local_queries_keep_limits_and_distinguish_missing_config() {
    let sample = Sample::new();
    let stop = AtomicBool::new(false);
    let mut git = crate::git::git_command(&sample.0);
    git.args(["--version"]);
    let output = monitor(git, &stop, START_LIMIT, Some(4)).unwrap();
    assert_eq!(&output.stdout, b"git v");
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let result = monitor(sample.command("read"), &stop, START_LIMIT, Some(256)).unwrap();
    assert!(result.stdout.ends_with(b"one\0two\0"));
    let missing = monitor(sample.command("no-key"), &stop, START_LIMIT, Some(1024)).unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stderr.is_empty());
}

/// 监控本地读取时也要及时关闭卡住的进程树，即便它同时保持着标准输出管道。
#[test]
fn stalled_metadata_query_obeys_shared_deadline() {
    let sample = Sample::new();
    let started = Instant::now();
    let result = monitor(
        sample.command("tree"),
        &AtomicBool::new(false),
        Duration::from_millis(250),
        Some(4096),
    );
    assert_eq!(result.err().as_deref(), Some(TIMED_OUT));
    assert!(started.elapsed() < START_LIMIT);
}

/// 原始标准输出包含误导性文本，错误流还混有非法编码与虚构凭据。只能返回对应静态文案。
#[test]
fn diagnostics_are_classified_without_disclosing_private_bytes() {
    let sample = Sample::new();
    for (reason, expected) in [
        (
            "Permission denied (publickey).",
            "远端认证失败，请检查登录凭据或 SSH 密钥。",
        ),
        (
            "fatal: could not read Username",
            "远端认证失败，请检查登录凭据或 SSH 密钥。",
        ),
        (
            "fatal: unable to get password from user",
            "远端认证失败，请检查登录凭据或 SSH 密钥。",
        ),
        (
            "Could not resolve host",
            "无法连接远端，请检查网络、代理和证书设置。",
        ),
        (
            "Permission denied",
            "Git 获取失败，请检查仓库和本地目录的访问权限。",
        ),
        (
            "cannot lock ref",
            "无法获取或更新 Git 引用，请刷新后检查引用和锁文件。",
        ),
        (
            "unknown failure",
            "Git 获取失败，请检查远端设置并刷新仓库状态。",
        ),
    ] {
        let mut cmd = sample.command("failure");
        cmd.env("REASON", reason);
        assert_eq!(
            execute(cmd, &AtomicBool::new(false), START_LIMIT).unwrap_err(),
            expected
        );
    }
}

/// 同时写满两个输出流仍能完成，窗口边界上的原因也不会被大量后续输出覆盖。
#[test]
fn large_output_drains_and_keeps_split_diagnostics() {
    let sample = Sample::new();
    let error = execute(
        sample.command("large"),
        &AtomicBool::new(false),
        PROBE_LIMIT,
    )
    .unwrap_err();
    assert!(sample.0.join("drained").exists());
    assert!(error.contains("认证"));
}

/// 子进程一直写 stderr 时也必须及时响应取消，不能在排空管道的循环中饿死取消检查。
#[test]
fn continuous_output_cannot_delay_cancellation() {
    let sample = Sample::new();
    let cancel = AtomicBool::new(false);
    thread::scope(|scope| {
        let signal = scope.spawn(|| {
            sample.ready("busy");
            let start = Instant::now();
            cancel.store(true, Ordering::Release);
            start
        });
        let error = execute(sample.command("busy"), &cancel, PROBE_LIMIT).unwrap_err();
        assert_eq!(error, CANCELLED);
        assert!(signal.join().unwrap().elapsed() < Duration::from_secs(2));
        assert!(until(Duration::from_secs(2), || sample.released("busy")));
    });
}

/// 主程序和助手已经运行后取消。本次作业应全部退出，另一个同名程序仍能独立完成。
#[test]
fn running_cancellation_reaps_only_its_own_tree() {
    let sample = Sample::new();
    let cancel = AtomicBool::new(false);
    thread::scope(|scope| {
        let sibling = scope.spawn(|| {
            execute(
                sample.command("sibling"),
                &AtomicBool::new(false),
                PROBE_LIMIT,
            )
        });
        sample.ready("sibling");
        scope.spawn(|| {
            sample.ready("helper");
            cancel.store(true, Ordering::Release);
        });
        let start = Instant::now();
        let error = execute(sample.command("tree"), &cancel, PROBE_LIMIT).unwrap_err();
        assert!(error.contains("已取消") && error.contains("本地引用可能已变化"));
        assert!(start.elapsed() < START_LIMIT + Duration::from_secs(2));
        sample.assert_tree_gone();
        assert!(!sample.released("sibling"));
        fs::write(sample.0.join("finish"), []).unwrap();
        sibling.join().unwrap().unwrap();
    });
}

/// 模拟没有输出也不主动退出的传输，核实超时不会阻塞等待子进程或管道。
#[test]
fn timeout_reaps_the_tree_and_warns_about_refs() {
    let sample = Sample::new();
    // 超时从创建进程前计起。先给父子两级进程留足常规启动预算，再观察无输出的挂起阶段。
    // 只给测试样本增加启动时间，生产传输的截止时间与超时后的退出预算均保持独立。
    let timeout = START_LIMIT + Duration::from_secs(2);
    thread::scope(|scope| {
        let ready = scope.spawn(|| {
            sample.ready("parent");
            sample.ready("helper");
        });
        let start = Instant::now();
        let error = execute(sample.command("tree"), &AtomicBool::new(false), timeout).unwrap_err();
        let elapsed = start.elapsed();
        ready.join().unwrap();
        assert!(error.contains("超时") && error.contains("本地引用可能已变化"));
        assert!(elapsed >= timeout && elapsed < timeout + Duration::from_secs(2));
    });
    sample.assert_tree_gone();
}

/// Windows 上即便 Git 自己成功退出，作业也必须回收仍持有 stderr 写端的助手。
#[cfg(windows)]
#[test]
fn successful_parent_cannot_leave_a_helper_holding_the_pipe() {
    let sample = Sample::new();
    let start = Instant::now();
    execute(
        sample.command("leave-helper"),
        &AtomicBool::new(false),
        START_LIMIT,
    )
    .unwrap();
    assert!(start.elapsed() < START_LIMIT);
    sample.assert_tree_gone();
}

/// Git 报错后助手仍持有管道时，既要取得末尾诊断，也要迅速返回并清理助手。
#[cfg(windows)]
#[test]
fn failed_parent_reports_last_error_without_waiting_for_helper_eof() {
    let sample = Sample::new();
    let start = Instant::now();
    let error = execute(
        sample.command("fail-with-helper"),
        &AtomicBool::new(false),
        START_LIMIT,
    )
    .unwrap_err();
    assert!(error.contains("引用"));
    assert!(start.elapsed() < START_LIMIT);
    sample.assert_tree_gone();
}
