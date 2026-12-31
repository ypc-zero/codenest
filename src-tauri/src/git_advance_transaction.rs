//! 快进引用事务。让 Git 在检出之前锁定用户核对过的分支、上游与 ORIG_HEAD。
//! 临时 HEAD 只负责检出，真实分支始终按完整引用名与预期旧提交更新，不会跟随外部切换到其他分支。

use super::super::write::{active_operation, execute, git_directory, IndexEdit, WriteGuard};
use super::{advance_guard, git_command, tracking, Plan, CHANGED};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
};

/// Git 的引用事务要在全部锁成功取得、准备钩子通过后才允许改写工作树。
const REFUSED: &str =
    "无法锁定已确认的分支和上游，未开始检出。请检查引用是否变化、Git 锁和引用事务钩子。";
/// 文件写入可能只完成了一部分，不能从命令退出状态推断磁盘已经恢复。
const INTERRUPTED: &str =
    "快进未完成，工作区可能已有部分文件更新。请先核对分支、工作区和暂存区，不要直接提交或重试。";
/// 仅向用户展示固定提示，不回显钩子的输出、地址或配置值。
const SCRATCH_ERROR: &str = "无法建立独立的快进检出环境，请核对 Git 目录、仓库格式和可用空间。";

/// 将本地分支、上游跟踪引用和恢复点置于同一事务。使用完整的固定引用名，禁止跟随符号别名。
/// Git 更新当前分支时会一并锁定 HEAD 以写入日志。此时再要求独立更新 HEAD 会导致重复引用错误。
pub(super) fn with_refs(
    plan: &Plan,
    destination: &str,
    checkout: impl FnOnce() -> Result<bool, String>,
) -> Result<bool, String> {
    let root = Path::new(&plan.snapshot.root);
    let branch = &plan.snapshot.branch;
    let pair = &plan.pair;
    // 分叉合并更新到新双亲提交，但锁定和核对的上游仍是预览时的原始跟踪端点。
    super::validate_oid(destination)?;
    let message = if destination == pair.target {
        "CodeNest: Fast-forward"
    } else {
        "CodeNest: Merge"
    };
    let input = format!(
        "start\noption no-deref\nupdate refs/heads/{branch} {} {}\noption no-deref\nverify {} {}\noption no-deref\nupdate ORIG_HEAD {}\nprepare\n",
        destination, pair.head, pair.reference, pair.target, pair.head,
    );
    let mut child = git_command(root)
        .args([
            "--no-replace-objects",
            "update-ref",
            "--stdin",
            "-m",
            message,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| REFUSED)?;
    let mut input_pipe = child.stdin.take().expect("已请求引用事务输入管道");
    let mut output = child.stdout.take().expect("已请求引用事务确认管道");
    let mut errors = child.stderr.take().expect("已请求引用事务诊断管道");
    thread::scope(|scope| {
        // 引用事务钩子可能产生大量诊断。持续排空输出，只记录是否存在诊断，不把原文带到界面。
        let diagnostics = scope.spawn(move || io::copy(&mut errors, &mut io::sink()));
        let prepared = input_pipe.write_all(input.as_bytes()).is_ok()
            && acknowledged(&mut output, b"start: ok\nprepare: ok\n");
        let result = if prepared {
            match checkout() {
                Ok(warning) => {
                    if input_pipe.write_all(b"commit\n").is_ok()
                        && acknowledged(&mut output, b"commit: ok\n")
                    {
                        Ok(warning)
                    } else {
                        Err(INTERRUPTED.to_owned())
                    }
                }
                Err(reason) => {
                    // 已成功 start 的事务不会在输入结束时自动提交，显式中止让 Git 释放自己的锁。
                    let _ = input_pipe.write_all(b"abort\n");
                    Err(reason)
                }
            }
        } else {
            Err(REFUSED.to_owned())
        };
        drop(input_pipe);
        let tail = io::copy(&mut output, &mut io::sink());
        let status = child.wait();
        let quiet = matches!(diagnostics.join(), Ok(Ok(0)));
        // 收到 commit: ok 已表示真实引用提交完成。后续诊断不足以取消安装匹配该提交的索引。
        result.map(|warning| {
            warning || !quiet || !matches!(tail, Ok(0)) || !status.is_ok_and(|code| code.success())
        })
    })
}

/// 仅读取约定的固定长度，不以可被钩子放大的无界行缓冲区接收 Git 回应。
fn acknowledged(reader: &mut impl Read, expected: &[u8]) -> bool {
    let mut message = vec![0; expected.len()];
    reader.read_exact(&mut message).is_ok() && message == expected
}

/// 独立 HEAD 依赖普通文件引用。稀疏工作树的路径规则与索引会单独存储，不能套用全量检出。
pub(super) fn check_format(root: &Path) -> Result<(), String> {
    if tracking::line(root, &["config", "--get", "extensions.refStorage"])?
        .is_some_and(|name| !name.eq_ignore_ascii_case("files"))
    {
        return Err("当前引用存储格式无法使用独立检出，请在终端核对后快进。".into());
    }
    if tracking::line(root, &["config", "--bool", "--get", "core.sparseCheckout"])?.as_deref()
        == Some("true")
    {
        return Err("当前工作树采用稀疏检出，请在终端核对检出范围后快进。".into());
    }
    Ok(())
}

/// 关联工作树可单独指定换行、链接及其他检出选项。仅在临时目录写入指向原配置的包含项，
/// 保留源配置中相对包含路径的解析方式，不复制身份或凭据。Git 自己判断是否启用 worktreeConfig。
pub(super) fn include_worktree_config(
    root: &Path,
    git_dir: &Path,
    scratch: &Path,
) -> Result<(), String> {
    let source = git_dir.join("config.worktree");
    if source.try_exists().map_err(|_| SCRATCH_ERROR)? {
        let mut command = git_command(root);
        command
            .args(["config", "--file"])
            .arg(scratch.join("config.worktree"))
            .arg("include.path")
            .arg(source);
        execute(command, None).map_err(|_| SCRATCH_ERROR)?;
    }
    Ok(())
}

/// 拆分索引的共享片段按 Git 管理目录定位。临时检出前仅展开副本，完成后在原管理目录中
/// 恢复拆分格式。禁止回收仍可能由原索引引用的旧片段，也不为副本运行用户的索引钩子。
fn set_split_index(
    root: &Path,
    edit: &IndexEdit<'_>,
    scratch: &Path,
    split: bool,
) -> Result<(), String> {
    let mut command = edit.command(root, &[]);
    command
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", scratch.join("empty-hooks"))
        .args([
            "-c",
            "hook.post-index-change.enabled=false",
            "-c",
            "splitIndex.sharedIndexExpire=never",
            "-c",
            if split {
                "core.splitIndex=true"
            } else {
                "core.splitIndex=false"
            },
            "update-index",
            if split {
                "--split-index"
            } else {
                "--no-split-index"
            },
        ]);
    execute(command, None)
        .map(|_| ())
        .map_err(|_| if split { INTERRUPTED } else { SCRATCH_ERROR }.to_owned())
}

/// 检出使用临时的独立 HEAD 和真实工作树的索引副本，读取同一对象库、属性和公共配置。
/// 实际分支由外层引用事务独占，检出期间不会再次根据真实 HEAD 解析写入目标。
pub(super) fn checkout_command(
    plan: &Plan,
    edit: &IndexEdit<'_>,
    scratch: &Path,
    common: &Path,
    destination: &str,
) -> Result<Command, String> {
    let root = Path::new(&plan.snapshot.root);
    fs::write(scratch.join("HEAD"), format!("{}\n", plan.pair.head)).map_err(|_| SCRATCH_ERROR)?;
    let hooks = scratch.join("empty-hooks");
    fs::create_dir(&hooks).map_err(|_| SCRATCH_ERROR)?;
    let mut command = edit.command(root, &[]);
    // Git for Windows 按 UTF-8 字节限制显式 GIT_DIR，中文路径未达 Windows 长度上限也会被拒绝。
    // 仅让检出子进程从独立 HEAD 所在目录启动，避免假设关联工作树的 .git 是目录。
    // 公共目录、真实工作树和索引副本仍使用已核对的绝对路径，不随启动目录变化。
    #[cfg(windows)]
    command.current_dir(scratch).env("GIT_DIR", ".");
    #[cfg(not(windows))]
    command.env("GIT_DIR", scratch);
    if destination != plan.pair.target {
        // 新合并的检出只支持 Git 内置转换，避免条件配置让检出进程意外执行外部过滤器。
        for option in super::Worktree::filter_options(root)? {
            if option.matches('=').count() != 1 {
                return Err(SCRATCH_ERROR.into());
            }
            command.arg("-c").arg(option);
        }
    }
    command
        .env("GIT_COMMON_DIR", common)
        .env("GIT_WORK_TREE", root)
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", hooks)
        .args([
            "--no-replace-objects",
            "-c",
            "core.warnAmbiguousRefs=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            "core.splitIndex=false",
            "-c",
            "maintenance.auto=false",
            "-c",
            "gc.auto=0",
            "-c",
            "hook.reference-transaction.enabled=false",
            "-c",
            "hook.post-merge.enabled=false",
            "-c",
            "hook.post-index-change.enabled=false",
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--no-edit",
            "--quiet",
            "--no-stat",
            "--",
            destination,
        ]);
    Ok(command)
}

/// 用索引和固定提交的树直接比较，忽略工作区中允许保留的未暂存文件。查询失败不能判作一致。
pub(super) fn same_index(mut command: Command, oid: &str) -> bool {
    command.args([
        "--no-replace-objects",
        "-c",
        "core.warnAmbiguousRefs=false",
        "diff-index",
        "--cached",
        "--quiet",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=none",
        oid,
        "--",
    ]);
    execute(command, None).is_ok_and(|warning| warning.is_empty())
}

/// 在索引锁与准备好的引用事务内重新定位项目，检查外部切支、切换上游和准备钩子触发的变化。
fn recheck(
    plan: &Plan,
    project: &Path,
    expected: &str,
    token: &str,
    git_dir: &Path,
) -> Result<(), String> {
    let selection = plan
        .selected
        .then_some((plan.pair.reference.as_str(), plan.pair.target.as_str()));
    let latest = Plan::resolve(project, expected, selection)?;
    let root = Path::new(&latest.snapshot.root);
    if latest.token(project) != token
        || latest.snapshot.changes != plan.snapshot.changes
        || git_directory(root, "--absolute-git-dir")? != git_dir
        || !git_dir.join("HEAD.lock").is_file()
        || active_operation(git_dir)?.is_some()
    {
        return Err(CHANGED.into());
    }
    check_format(root)?;
    advance_guard::check_files(
        project,
        root,
        &latest.snapshot,
        &latest.pair.head,
        &latest.pair.target,
    )?;
    latest.verify_branch(true)
}

/// 固定分支和目标以后再检出。引用更新或索引安装出现意外时只核对、提示，绝不强行重置用户工作树。
pub(super) fn apply(
    plan: &Plan,
    project: &Path,
    expected: &str,
    token: &str,
    guard: &WriteGuard,
) -> Result<Option<String>, String> {
    let root = Path::new(&plan.snapshot.root);
    let git_dir = git_directory(root, "--absolute-git-dir")?;
    let common = git_directory(root, "--git-common-dir")?;
    if common.canonicalize().map_err(|_| CHANGED)? != plan.common {
        return Err(CHANGED.into());
    }
    let mut edit = IndexEdit::lock(git_dir.clone(), guard)?;
    let scratch = tempfile::Builder::new()
        .prefix("codenest-advance-")
        .tempdir_in(&git_dir)
        .map_err(|_| SCRATCH_ERROR)?;
    include_worktree_config(root, &git_dir, scratch.path())?;
    let command = checkout_command(plan, &edit, scratch.path(), &common, &plan.pair.target)?;
    let split = tracking::line(root, &["rev-parse", "--shared-index-path"])?
        .is_some_and(|path| !path.is_empty());
    if split {
        set_split_index(root, &edit, scratch.path(), false)?;
    }
    let checked_out = with_refs(plan, &plan.pair.target, || {
        recheck(plan, project, expected, token, &git_dir)?;
        let diagnostic = execute(command, None).map_err(|_| INTERRUPTED)?;
        if split {
            set_split_index(root, &edit, scratch.path(), true)?;
        }
        if !same_index(edit.command(root, &[]), &plan.pair.target) {
            return Err(INTERRUPTED.into());
        }
        // 即使检出较慢，也不能在此期间追加了其他上游时静默移动分支。
        plan.verify_branch(true).map_err(|_| INTERRUPTED)?;
        Ok(!diagnostic.is_empty())
    });
    let reached = super::at_target(plan);
    let warning = match checked_out {
        Ok(warning)
            if matches!(reached, Ok(true)) && same_index(git_command(root), &plan.pair.head) =>
        {
            warning
        }
        Ok(_) => {
            // committed 钩子执行时引用已经解锁。旧索引尚未安装，不能在 HEAD 已变化时继续覆盖。
            return Err(format!(
                "快进已更新引用，但分支、HEAD 或原索引随后发生变化。请先核对工作区和分支，不要直接提交或重试。已保留恢复索引：{}",
                edit.preserve().display()
            ));
        }
        Err(reason) => {
            if reached? {
                // 外部操作或 Git 在回应前已推进了分支。不能擅自覆盖现在的索引，也不能再次执行钩子。
                let mut warning = "分支已到达目标，但无法确认快进过程完整。请核对工作区和暂存区，不要直接提交或重复快进。".to_string();
                if same_index(edit.command(root, &[]), &plan.pair.target) {
                    warning.push_str(&format!("已保留恢复索引：{}", edit.preserve().display()));
                }
                return Ok(Some(warning));
            }
            if !same_index(git_command(root), &plan.pair.head) {
                return Err(
                    "分支未快进，但暂存区已变化。请核对工作区和暂存内容，不要直接提交或重试。"
                        .into(),
                );
            }
            return Err(reason);
        }
    };
    let installed = edit.install(Some("分支已快进"));
    // 真正的 post-merge 只运行一次，运行时能看到新分支及真实索引。钩子需要正常使用自己的索引锁。
    drop(edit);
    if let Err(reason) = installed {
        return Ok(Some(format!("{reason}。请勿直接提交或重复快进。")));
    }
    let mut hook = git_command(root);
    hook.env("GIT_LFS_SKIP_SMUDGE", "1").args([
        "hook",
        "run",
        "--ignore-missing",
        "post-merge",
        "--",
        "0",
    ]);
    let quiet = execute(hook, None).is_ok_and(|message| message.is_empty());
    if !super::at_target(plan)? {
        return Err(INTERRUPTED.into());
    }
    if !same_index(git_command(root), &plan.pair.target) {
        return Ok(Some("分支已快进，但暂存区与目标提交不一致。请检查 post-merge 钩子和暂存内容，不要直接提交或重试。".into()));
    }
    Ok((warning || !quiet).then(|| "分支已快进到确认的提交。Git 返回了额外诊断，请检查工作树和 post-merge 钩子，无需重复快进。".into()))
}
