//! 按完整路径搁置。Git 2.56.1 的 stash push 带路径时仍可能把整个索引写进第二父提交。
//! 因此从 HEAD 建独立索引，分别生成暂存树、工作树和可选的未跟踪树。真实索引只安装
//! 已复核的副本，先用 Git 的引用事务保存记录，之后的任何失败都不回退或删除搁置。

use super::{
    advance_guard, bounded, branches,
    config::Location,
    hidden, merge_backup, run_with_input, tracking, validate_oid, validate_path,
    write::{self, IndexEdit, WriteGuard},
    GitLayer, Worktree, ERROR_LIMIT, STATUS_LIMIT,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    hash::Hasher,
    io::{self, Read},
    path::Path,
    process::Command,
};

/// 防止把被截断的索引、日志或文件误认为完整原文。单个文件的读取预算与合并备份一致。
const LIMIT: usize = 128 * 1024 * 1024;
/// 预检和确认不一致时不沿用旧的路径选择，更不按新的栈序号推断用户意图。
const STALE: &str = "搁置内容、暂存区、工作树或搁置列表已变化，请刷新后重新预览。";
/// 所选路径可能与被忽略的文件、特殊文件或其他索引条目重叠。
const UNSAFE: &str = "无法安全搁置，请检查同名文件或目录、链接、子模块和路径大小写。";
/// 使用普通文件引用的原始日志固定整个栈，既检查栈顶，也检测下层条目的变动。
const STACK: &str = "无法核实搁置引用及完整日志，请检查 refs/stash 和引用存储格式。";

/// 返回桌面端确认的准确范围。重命名包含两端，同一文件在两个比较层出现时仅显示一次。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// 将用户选择、说明及实际现场绑定在一起的本地校验值。
    pub token: String,
    /// 由 Git 改动清单重新解析、补全并去重的仓库相对路径。
    pub paths: Vec<String>,
}

/// 只接受普通文件的树条目，保存原执行位，避免复制内容时改变脚本属性。
#[derive(Serialize, PartialEq, Eq)]
struct Entry {
    /// Git 树中的八进制模式，100644 或 100755。
    mode: String,
    /// 完整本地 blob 对象标识，不接受符号引用或缩写。
    oid: String,
}

/// 同一路径的三个视图。缺失与零字节文件必须有不同表示。
#[derive(Default, Serialize)]
struct Target {
    /// 清理时需要恢复的基线，没有基线表示新增。
    base: Option<Entry>,
    /// 用户原索引中的条目，独立于工作树当前内容。
    staged: Option<Entry>,
    /// 实际磁盘字节的 SHA-256，不依赖 Git 的 stat 缓存或时间戳。
    disk: Option<[u8; 32]>,
    /// 仅显式勾选的未跟踪路径可以进入第三父提交。
    untracked: bool,
}

/// 按完整相对路径排序，同时保证预览、NUL 输入和令牌使用一致的顺序。
type Targets = BTreeMap<String, Target>;

/// 文件引用与原始日志一起复核，防止只凭 stash@{0} 忽略下层条目被删除或改写。
#[derive(Serialize, PartialEq, Eq)]
struct Stack {
    /// 当前栈顶；首次搁置时不存在，引用事务中使用全零旧值。
    top: Option<String>,
    /// 整个 reflog 的原始字节摘要。
    log: [u8; 32],
}

/// 只读预检结果，保留实际工作树和已查明的过滤器禁用项，所有子命令都从该根目录运行。
struct Plan {
    /// 当前工作树及其禁用外部过滤器的命令环境。
    tree: Worktree,
    /// 已核对的基线提交，构造所有临时树时不再动态解析 HEAD。
    head: String,
    /// 写入提交与引用日志的单行说明。
    label: String,
    /// 完整选区的三层状态。
    targets: Targets,
    /// 真实索引的原始字节摘要，用于安装前最后核对。
    index: [u8; 32],
    /// 原栈及其历史摘要。
    stack: Stack,
    /// 除搁置栈外的全部确认条件，写入栈后仍可独立复核。
    state: String,
}

/// 复用已有原件读取保护，逐级拒绝联接、符号链接、硬链接及大小写别名。
fn original(root: &Path, path: &str) -> Result<Option<Vec<u8>>, String> {
    merge_backup::original(root, path, LIMIT)
        .map_err(|_| format!("{UNSAFE} 请确认“{path}”可读且不超过 128 MiB。"))
}

/// 对真实原文计算摘要。显式缺失只能与缺失匹配。
fn fingerprint(root: &Path, path: &str) -> Result<Option<[u8; 32]>, String> {
    Ok(original(root, path)?.map(|bytes| Sha256::digest(bytes).into()))
}

/// 固定原始日志并检查直接引用。即使是指向不存在分支的悬空符号引用，也不能跟随或覆盖。
fn stack(location: &Location) -> Result<Stack, String> {
    let loose = original(&location.common, "refs/stash")?;
    let log = original(&location.common, "logs/refs/stash")?.unwrap_or_default();
    let top = tracking::line(
        &location.root,
        &["rev-parse", "--verify", "--quiet", "refs/stash"],
    )?;
    if let Some(oid) = &top {
        validate_oid(oid)?;
        if loose
            .as_ref()
            .is_some_and(|v| v.trim_ascii_end() != oid.as_bytes())
            || log
                .trim_ascii_end()
                .rsplit(|b| *b == b'\n')
                .next()
                .and_then(|line| line.split(|b| *b == b' ').nth(1))
                != Some(oid.as_bytes())
        {
            return Err(STACK.into());
        }
    } else if loose.is_some() || !log.is_empty() {
        return Err(STACK.into());
    }
    Ok(Stack {
        top,
        log: Sha256::digest(log).into(),
    })
}

/// 不接管任何已有锁。确认阶段会持有本工作树自己的 index.lock，其他锁仍须逐项复查。
fn check_locks(location: &Location, owned_index: bool) -> Result<(), String> {
    let dir = &location.git_dir;
    let common = &location.common;
    if let Some(operation) = write::active_operation(dir)? {
        return Err(format!("正在进行{operation}，请先完成或中止该操作。"));
    }
    for path in [
        dir.join("HEAD.lock"),
        dir.join("MERGE_AUTOSTASH"),
        dir.join("AUTO_MERGE"),
        dir.join("BISECT_START"),
        dir.join("BISECT_LOG"),
        dir.join("REBASE_HEAD"),
        dir.join("config.worktree.lock"),
        common.join("config.lock"),
        common.join("packed-refs.lock"),
        common.join("refs/stash.lock"),
        common.join("logs/refs/stash.lock"),
        common.join("shallow.lock"),
    ]
    .into_iter()
    .chain((!owned_index).then(|| dir.join("index.lock")))
    {
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return Err("Git 操作尚未完成或仓库已锁定，请稍后刷新再搁置。".into()),
        }
    }
    Ok(())
}

/// stdin 中的路径以 NUL 分隔，不展开通配符、不拼接命令行，也不会把文件夹当作递归选择。
fn names<'a>(paths: impl Iterator<Item = &'a String>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for path in paths {
        bytes.extend_from_slice(path.as_bytes());
        bytes.push(0);
    }
    bytes
}

/// 复用有界管道，结构化输出不能截断。Git 读取失败时不继续构造记录。
fn pipe(mut command: Command, input: Vec<u8>) -> Result<Vec<u8>, String> {
    let out = run_with_input(&mut command, STATUS_LIMIT, Some(input))?;
    if out.stdout.len() > STATUS_LIMIT {
        return Err("搁置路径清单过大，请减少所选文件。".into());
    }
    out.checked()
}

/// 外部过滤器、编码及关键字替换可能导致保存与再检出的字节不同。工作树与 HEAD 两侧都需核对。
fn attributes(tree: &Worktree, head: &str, targets: &Targets) -> Result<(), String> {
    for source in [None, Some(format!("--source={head}"))] {
        let mut cmd = tree.command(&["check-attr"]);
        cmd.args(source)
            .args(["-z", "--stdin", "filter", "working-tree-encoding", "ident"]);
        let bytes = pipe(cmd, names(targets.keys()))?;
        let mut fields = bytes.split(|&b| b == 0);
        for _ in 0..targets.len() * 3 {
            let value = fields.nth(2).ok_or(STALE)?;
            if !matches!(value, b"unspecified" | b"unset") {
                return Err(
                    "所选路径需要过滤器、编码或标识替换，无法确保无损还原，请在终端核对。".into(),
                );
            }
        }
    }
    Ok(())
}

/// 从完整 HEAD 与真实索引中只取已确认的文件。隐藏标记或文件/目录互换会破坏精确选区，提前拒绝。
fn entries(tree: &Worktree, head: &str, targets: &mut Targets) -> Result<(), String> {
    let mut paths = targets.keys().cloned().collect::<BTreeSet<_>>();
    for (index, command) in [
        (
            false,
            tree.command(&["--no-replace-objects", "ls-tree", "-rz", head]),
        ),
        (true, tree.command(&["ls-files", "--stage", "-v", "-z"])),
    ] {
        let bytes = bounded(command, STATUS_LIMIT, "搁置文件清单")?;
        let rows = std::str::from_utf8(&bytes).map_err(|_| UNSAFE)?;
        for row in rows.split_terminator('\0') {
            let row = if index {
                row.strip_prefix("H ")
                    .ok_or("索引包含冲突、跳过工作树或假定不变标记，无法安全搁置。")?
            } else {
                row
            };
            let (info, path) = row.split_once('\t').ok_or(UNSAFE)?;
            paths.insert(path.to_owned());
            let Some(target) = targets.get_mut(path) else {
                continue;
            };
            let mut fields = info.split(' ');
            let mode = fields.next().ok_or(UNSAFE)?;
            let oid = fields.nth(usize::from(!index)).ok_or(UNSAFE)?;
            validate_oid(oid)?;
            if !matches!(mode, "100644" | "100755") {
                return Err(UNSAFE.into());
            }
            let entry = Some(Entry {
                mode: mode.to_owned(),
                oid: oid.to_owned(),
            });
            if index {
                target.staged = entry;
            } else {
                target.base = entry;
            }
        }
    }
    advance_guard::protect_target_paths(paths.iter().map(String::as_str).collect())
        .map_err(|_| UNSAFE)?;
    for (path, target) in targets {
        target.disk = fingerprint(&tree.root, path)?;
        if target.untracked {
            if target.base.is_some() || target.staged.is_some() || target.disk.is_none() {
                return Err("所选未跟踪文件与已暂存删除或改名重叠，请先分开处理。".into());
            }
        } else if target.staged.is_none() && (target.base.is_none() || target.disk.is_some()) {
            return Err(format!(
                "已删除或改名路径存在同名文件（可能被忽略），不能覆盖：{path}"
            ));
        }
    }
    Ok(())
}

/// 结构化序列化消除路径或说明拼接的歧义。令牌中不保存文件正文。
fn digest(value: impl Serialize) -> Result<String, String> {
    let data = serde_json::to_vec(&value).map_err(|_| STALE)?;
    Ok(format!("{:x}", Sha256::digest(data)))
}

impl Plan {
    /// 界面只传当前名称。从同一份受保护的状态快照解析重命名原名，两层始终视为一个文件。
    fn read(
        project: &Path,
        location: &Location,
        expected: &str,
        paths: &[String],
        message: &str,
        owned_index: bool,
    ) -> Result<Self, String> {
        if paths.is_empty() || paths.len() > 4096 {
            return Err("请勾选 1 至 4096 个改动路径。".into());
        }
        if message.len() > 4096 || message.chars().any(hidden) {
            return Err("搁置说明请使用不含控制字符的单行文本，最多 4096 字节。".into());
        }
        check_locks(location, owned_index)?;
        let mut stamp = std::collections::hash_map::DefaultHasher::new();
        location.config(&mut stamp)?;
        let (tree, dir) = Worktree::discover_with_dir(project)?;
        location.verify_checkout(&tree.root, &dir)?;
        if tracking::line(&tree.root, &["rev-parse", "--show-ref-format"])?.as_deref()
            != Some("files")
        {
            return Err(STACK.into());
        }
        if tracking::line(
            &tree.root,
            &["config", "--bool", "--get", "core.sparseCheckout"],
        )?
        .as_deref()
            == Some("true")
            || tracking::line(&tree.root, &["rev-parse", "--shared-index-path"])?
                .is_some_and(|s| !s.is_empty())
        {
            return Err("稀疏检出或拆分索引无法完整核对，请在终端搁置。".into());
        }
        let snapshot = write::checked_snapshot(project, expected)?;
        if !owned_index {
            if let Some(reason) = branches::blocked_reason(&dir, &snapshot)? {
                return Err(reason);
            }
        }
        if snapshot.head_state == "branch" {
            advance_guard::protect_references(&tree.root, &dir, &snapshot.branch)
                .map_err(|_| "当前分支或引用已锁定，请稍后刷新再搁置。")?;
        }
        let head = snapshot.head_oid.ok_or("请在首次提交后再搁置。")?;
        validate_oid(&head)?;
        let selected = paths.iter().collect::<BTreeSet<_>>();
        let mut targets = Targets::new();
        for change in &snapshot.changes {
            if change.status == 'U' {
                return Err("请先处理索引冲突。".into());
            }
            if !selected.contains(&change.path) {
                continue;
            }
            if change.status == 'C' || (change.layer == GitLayer::Unstaged && change.status == 'A')
            {
                return Err("请先处理复制或意向添加的文件，再搁置。".into());
            }
            let target = targets.entry(change.path.clone()).or_default();
            target.untracked |= change.layer == GitLayer::Untracked;
            if let Some(old) = &change.original_path {
                targets.entry(old.clone()).or_default();
            }
        }
        if selected.iter().any(|path| !targets.contains_key(*path)) {
            return Err("只能搁置当前清单中明确勾选的文件，不能选择目录或忽略项。".into());
        }
        for path in targets.keys() {
            validate_path(path)?;
            if path.chars().any(hidden)
                || path
                    .split('/')
                    .any(|s| s.is_empty() || s == "." || s.eq_ignore_ascii_case(".gitattributes"))
            {
                return Err(
                    "所选路径含隐藏字符或涉及 .gitattributes 规则，请单独在终端处理。".into(),
                );
            }
            #[cfg(windows)]
            for component in path.split('/') {
                super::clone_source::validate_folder(component).map_err(|_| UNSAFE)?;
            }
        }
        attributes(&tree, &head, &targets)?;
        entries(&tree, &head, &mut targets)?;
        let index = fingerprint(&dir, "index")?.ok_or("无法核实原始索引，请先检查暂存区。")?;
        let label = format!(
            "On {}: {}",
            snapshot.branch,
            if message.trim().is_empty() {
                "CodeNest"
            } else {
                message.trim()
            }
        );
        let state = digest((
            stamp.finish(),
            expected,
            &head,
            message,
            &snapshot.changes,
            &targets,
            index,
            &tree.filter_options,
        ))?;
        Ok(Self {
            tree,
            head,
            label,
            targets,
            index,
            stack: stack(location)?,
            state,
        })
    }

    /// 记录发布后栈顶必然变化，因此只在发布前比较完整令牌。
    fn token(&self) -> Result<String, String> {
        digest((&self.state, &self.stack))
    }
}

/// 预检只读取现有对象、索引与普通文件，不写对象、引用、临时索引或工作树。
pub fn preview(
    project: &Path,
    expected: &str,
    paths: &[String],
    message: &str,
) -> Result<Preview, String> {
    let location = Location::discover(project)?;
    let plan = Plan::read(project, &location, expected, paths, message, false)?;
    Ok(Preview {
        token: plan.token()?,
        paths: plan.targets.into_keys().collect(),
    })
}

/// 所有对象和索引命令都禁用替换对象、外部钩子以及拆分索引回收。
/// 命令可能以独立索引或真实索引的草稿为目标，不能让钩子接触任何一份索引。
fn protected(mut command: Command, args: &[&str]) -> Command {
    command
        .args([
            "--no-replace-objects",
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
            "-c",
            "hook.post-index-change.enabled=false",
            "-c",
            "hook.reference-transaction.enabled=false",
            "-c",
            "core.splitIndex=false",
            "-c",
            "splitIndex.sharedIndexExpire=never",
        ])
        .args(args);
    command
}

/// 用 Git 的 index-info 格式覆盖精确条目。缺失时只删除该路径，不对上层目录做 reset。
fn overlay(command: Command, plan: &Plan, baseline: bool) -> Result<(), String> {
    let mut input = Vec::new();
    for (path, target) in &plan.targets {
        if target.untracked {
            continue;
        }
        let row = match if baseline {
            &target.base
        } else {
            &target.staged
        } {
            Some(entry) => format!("{} {}\t{path}\0", entry.mode, entry.oid),
            None => format!("0 {}\t{path}\0", "0".repeat(plan.head.len())),
        };
        input.extend_from_slice(row.as_bytes());
    }
    pipe(command, input).map(|_| ())
}

/// 按完整条目对比草稿与原索引，验证所有未选项保持原样、选区已精确回到 HEAD。
/// 只有通过此检查的草稿才可安装；路径大小写或目录冲突造成的连带删除也会被发现。
fn check_draft(plan: &Plan, edit: &IndexEdit<'_>) -> Result<(), String> {
    let args = ["ls-files", "--stage", "-z"];
    let before = bounded(plan.tree.command(&args), STATUS_LIMIT, "原索引条目")?;
    let after = bounded(
        edit.command(&plan.tree.root, &args),
        STATUS_LIMIT,
        "搁置索引草稿",
    )?;
    let mut expected = BTreeSet::new();
    for row in std::str::from_utf8(&before)
        .map_err(|_| UNSAFE)?
        .split_terminator('\0')
    {
        let (_, path) = row.split_once('\t').ok_or(UNSAFE)?;
        if !plan.targets.contains_key(path) {
            expected.insert(row.to_owned());
        }
    }
    for (path, target) in &plan.targets {
        if let Some(entry) = &target.base {
            expected.insert(format!("{} {} 0\t{path}", entry.mode, entry.oid));
        }
    }
    for row in std::str::from_utf8(&after)
        .map_err(|_| UNSAFE)?
        .split_terminator('\0')
    {
        if !expected.remove(row) {
            return Err(UNSAFE.into());
        }
    }
    if !expected.is_empty() {
        return Err(UNSAFE.into());
    }
    Ok(())
}

/// write-tree 和 commit-tree 均应只返回一个完整对象标识。
fn object(command: Command) -> Result<String, String> {
    let bytes = bounded(command, ERROR_LIMIT, "搁置对象标识")?;
    let oid = std::str::from_utf8(&bytes).map_err(|_| STALE)?.trim_end();
    validate_oid(oid)?;
    Ok(oid.to_owned())
}

/// 一个独立索引反复复用，初始树始终取自 HEAD 或空树，绝不复制未勾选的暂存内容。
struct Builder<'a> {
    /// 经用户确认的版本和选区。
    plan: &'a Plan,
    /// 仅工作树管理目录内的本次私有临时目录，随调用方退出清理。
    dir: &'a Path,
}

impl Builder<'_> {
    /// 显式指定临时索引，仅该子进程生效。
    fn command(&self, args: &[&str]) -> Command {
        let mut command = protected(self.plan.tree.command(&[]), args);
        command.env("GIT_INDEX_FILE", self.dir.join("index"));
        command
    }

    /// 按原生 stash 结构生成提交，父提交顺序固定为 HEAD、暂存、可选未跟踪。
    fn commit(&self, label: &str, parents: &[&str]) -> Result<String, String> {
        let tree = object(self.command(&["write-tree"]))?;
        let mut cmd = self.command(&["commit-tree", "--no-gpg-sign", &tree, "-m", label]);
        for parent in parents {
            cmd.args(["-p", parent]);
        }
        object(cmd)
    }

    /// 仅检出已核对的普通路径到仓库管理目录内，拒绝检出失败或无法往返的内容。
    fn checkout(&self, destination: &str, paths: Vec<u8>) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let prefix = self.dir.join(destination);
        let prefix = prefix.to_str().ok_or(UNSAFE)?;
        pipe(
            self.command(&[
                "checkout-index",
                &format!("--prefix={prefix}/"),
                "-z",
                "--stdin",
            ]),
            paths,
        )?;
        Ok(())
    }

    /// 用 Git 读取实际内容与执行位。先导出到独立目录再比对原始字节，检查换行转换等损失。
    fn worktree(&self, untracked: bool) -> Result<(), String> {
        let paths = self
            .plan
            .targets
            .iter()
            .filter(|(_, t)| t.untracked == untracked);
        let input = names(paths.clone().map(|(p, _)| p));
        if input.is_empty() {
            return Ok(());
        }
        pipe(
            self.command(&["update-index", "--add", "--remove", "-z", "--stdin"]),
            input,
        )?;
        self.checkout(
            "check",
            names(
                paths
                    .clone()
                    .filter(|(_, t)| t.disk.is_some())
                    .map(|(p, _)| p),
            ),
        )?;
        for (path, target) in paths {
            if fingerprint(&self.dir.join("check"), path)? != target.disk {
                return Err(format!(
                    "“{path}”无法原样检出，请检查外部改动、换行或过滤规则，未清理文件。"
                ));
            }
        }
        Ok(())
    }

    /// 生成标准对象，并在本地准备好所有待恢复的 HEAD 文件，确保对象缺失时不开始清理。
    fn build(&self) -> Result<String, String> {
        let head = &self.plan.head;
        let mut untracked = None;
        if self.plan.targets.values().any(|t| t.untracked) {
            write::execute(self.command(&["read-tree", "--empty"]), None)?;
            self.worktree(true)?;
            untracked = Some(self.commit("untracked files on CodeNest", &[])?);
        }
        write::execute(self.command(&["read-tree", head]), None)?;
        self.checkout(
            "base",
            names(
                self.plan
                    .targets
                    .iter()
                    .filter(|(_, t)| t.base.is_some())
                    .map(|(p, _)| p),
            ),
        )?;
        overlay(
            self.command(&["update-index", "-z", "--index-info"]),
            self.plan,
            false,
        )?;
        let staged = self.commit("index on CodeNest", &[head])?;
        self.worktree(false)?;
        let mut parents = vec![head.as_str(), staged.as_str()];
        if let Some(oid) = untracked.as_deref() {
            parents.push(oid);
        }
        self.commit(&self.plan.label, &parents)
    }
}

/// 在同一原生事务中核对 HEAD 和旧栈顶。日志说明由独立参数传入，不允许构造额外事务指令。
fn publish(plan: &Plan, oid: &str) -> Result<(), String> {
    if plan.stack.top.as_deref() == Some(oid) {
        return Err("与栈顶记录完全相同，请稍后重新预览。".into());
    }
    let zero = "0".repeat(plan.head.len());
    let old = plan.stack.top.as_deref().unwrap_or(&zero);
    let input = format!(
        "start\nverify HEAD {}\noption no-deref\nupdate refs/stash {oid} {old}\nprepare\ncommit\n",
        plan.head
    );
    let cmd = protected(
        plan.tree.command(&[]),
        &[
            "update-ref",
            "--create-reflog",
            "--stdin",
            "-m",
            &plan.label,
        ],
    );
    write::execute(cmd, Some(&input))
        .map_err(|e| format!("搁置引用写入未确认，工作树未清理，请刷新核对。{e}"))?;
    Ok(())
}

/// 仅通过刚刚比对过原文的句柄删除。独占删除和写入权限，不能误删其他程序替换的新文件。
#[cfg(windows)]
fn remove(file: File, _path: &Path) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // 安全性：open_checked 持有 DELETE 权限，传入结构和长度匹配，调用期间文件句柄始终有效。
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    };
    if ok == 0 {
        return Err("原文件被占用或禁止删除。".into());
    }
    Ok(())
}

/// Unix 在删除前再核对设备与 inode，拒绝对已被替换的目录项操作。
#[cfg(unix)]
fn remove(file: File, path: &Path) -> Result<(), String> {
    if merge_backup::identity(&file, false)? != merge_backup::open_checked(path, false, true)?.1 {
        return Err(STALE.into());
    }
    fs::remove_file(path).map_err(|e| format!("无法移除已搁置的文件：{e}"))
}

/// 保持逐级目录句柄，原文件缺失时只创建确有需要的空目录，不进入任何已有联接。
fn parents(root: &Path, path: &str, create: bool) -> Result<Vec<File>, String> {
    let mut guards = Vec::new();
    let mut dir = root.to_owned();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            break;
        }
        dir.push(part);
        if create
            && matches!(fs::symlink_metadata(&dir), Err(e) if e.kind() == io::ErrorKind::NotFound)
        {
            fs::create_dir(&dir).map_err(|_| STALE)?;
        }
        guards.push(
            merge_backup::open_checked(&dir, true, false)
                .map_err(|_| UNSAFE)?
                .0,
        );
        if dir.canonicalize().map_err(|_| UNSAFE)?.file_name() != dir.file_name() {
            return Err(UNSAFE.into());
        }
    }
    Ok(guards)
}

/// 先核对即将删除的文件，再以不覆盖方式安装检出的基线。绝不调用 clean 或递归删除工作目录。
fn restore(root: &Path, base: &Path, path: &str, target: &Target) -> Result<(), String> {
    if target.base.is_none() && target.disk.is_none() {
        return Ok(());
    }
    let _guards = parents(root, path, target.base.is_some())?;
    let actual = root.join(path);
    let source = base.join(path);
    if target.base.is_some() {
        merge_backup::open_checked(&source, false, false).map_err(|_| UNSAFE)?;
    }
    if let Some(expected) = target.disk {
        let (file, _) = merge_backup::open_checked(&actual, false, true).map_err(|_| STALE)?;
        let mut hash = Sha256::new();
        io::copy(&mut (&file).take(LIMIT as u64 + 1), &mut hash).map_err(|_| STALE)?;
        if <[u8; 32]>::from(hash.finalize()) != expected {
            return Err(STALE.into());
        }
        remove(file, &actual)?;
    }
    if target.base.is_some() {
        // 只移动本次检出的临时文件。Windows 下使用不允许替换的移动，避免依赖创建硬链接权限。
        tempfile::TempPath::try_from_path(source)
            .map_err(|_| UNSAFE)?
            .persist_noclobber(&actual)
            .map_err(|e| format!("无法安全恢复“{path}”的原版本：{e}"))?;
    }
    Ok(())
}

/// 确认写入。互斥覆盖共享搁置栈，真实索引锁只属于当前工作树。记录发布后，任何异常只报告
/// 已完成的部分并保留记录，不尝试按可能已改变的栈序号回滚，也不重复覆盖用户原件。
pub fn apply(
    project: &Path,
    expected: &str,
    paths: &[String],
    message: &str,
    token: &str,
) -> Result<Option<String>, String> {
    let location = Location::discover(project)?;
    let guard = WriteGuard::repository(&location.common)?;
    let dir = &location.git_dir;
    // 先只读验证归属、索引及令牌，拒绝伪造 gitfile 或过期确认时不创建任何锁和副本。
    let plan = Plan::read(project, &location, expected, paths, message, false)?;
    if plan.token()? != token {
        return Err(STALE.into());
    }
    let _root = merge_backup::open_checked(&location.root, true, false).map_err(|_| UNSAFE)?;
    let _admin = merge_backup::open_checked(dir, true, false).map_err(|_| UNSAFE)?;
    let mut edit = IndexEdit::lock(dir.clone(), &guard)?;
    if fingerprint(dir, "index")? != Some(plan.index) {
        return Err(STALE.into());
    }
    let read = || Plan::read(project, &location, expected, paths, message, true);
    let scratch = tempfile::Builder::new()
        .prefix("codenest-stash-")
        .tempdir_in(dir)
        .map_err(|_| "无法创建搁置临时索引，请检查权限和空间。")?;
    let oid = Builder {
        plan: &plan,
        dir: scratch.path(),
    }
    .build()?;
    let staged = plan.targets.values().any(|t| t.base != t.staged);
    if staged {
        overlay(
            protected(
                edit.command(&plan.tree.root, &[]),
                &["update-index", "-z", "--index-info"],
            ),
            &plan,
            true,
        )?;
        check_draft(&plan, &edit)?;
    }
    if read()?.token()? != token {
        return Err(STALE.into());
    }
    publish(&plan, &oid)?;
    let mut cleanup = || -> Result<(), String> {
        let current = read()?;
        if current.state != plan.state || current.stack.top.as_deref() != Some(&oid) {
            return Err(STALE.into());
        }
        for (path, target) in &plan.targets {
            restore(&plan.tree.root, &scratch.path().join("base"), path, target)?;
        }
        if staged {
            check_locks(&location, true)?;
            check_draft(&plan, &edit)?;
            if fingerprint(dir, "index")? != Some(plan.index) || stack(&location)? != current.stack
            {
                return Err(STALE.into());
            }
            edit.install(None)?;
        }
        Ok(())
    };
    match cleanup() {
        Ok(()) => Ok(None),
        Err(error) => Ok(Some(format!("已写入搁置 {oid}，但工作树或暂存区清理未全部完成。已保留记录，请刷新核对后再操作。{error}"))),
    }
}

#[cfg(test)]
#[path = "git_stash_save_tests.rs"]
mod tests;
