//! 普通双头合并现场、统一预检与继续。

use super::{
    git_command, hidden, identity, merge_backup as backup,
    merge_state::{self, MergeState},
    read_patch, run_with_input, tracking, transport, validate_oid,
    write::{self, IndexEdit, WriteGuard},
    GitDiff, Worktree, STATUS_LIMIT,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    hash::{BuildHasher, RandomState},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{LazyLock, Mutex},
};

/// 现场版本只在当前进程内有效，重启后重新读取 Git 现场。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 只保存随机确认号和预检摘要。执行前消费，失败重试也必须重新核对。
static TICKETS: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
/// 状态、路径、转换或对象发生变化时的统一提示。
const STALE: &str = "合并现场已变化或无法完整核对，请刷新后重新确认。";
/// 备份包含原索引、受影响文件和合并元数据，限制单次内存与落盘量。
const LIMIT: usize = 128 * 1024 * 1024;
/// 无法安全复现的 Git 策略必须交还原生客户端。
const POLICY: &str = "当前钩子、签名、仓库格式或转换策略无法安全复现，请在终端核对后继续合并。";

/// 桌面请求只允许选边，不接受调用方提供的正文、模式或对象号。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// 改动页的写入版本。
    pub expected: String,
    /// 刷新时取得的完整现场版本。
    pub token: String,
    /// 仅包含显式选择的冲突项。
    pub choices: Vec<Choice>,
}
/// 某一未合并路径的整文件决定。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    /// 仓库根目录相对路径。
    pub path: String,
    /// 仅允许 ours 或 theirs，缺失侧表示删除。
    pub side: String,
}
/// 重新从真实索引和工作区恢复的进度。
#[derive(Serialize)]
pub struct Flow {
    /// 绑定文件、阶段、属性和合并两端。
    pub token: String,
    /// 第一父提交。
    pub head: String,
    /// 唯一 MERGE_HEAD。
    pub target: String,
    /// 当前分支名称。
    pub ours: String,
    /// 外部合并未必有可解析的分支，展示固定提交。
    pub theirs: String,
    /// 原冲突和自动合入路径。
    pub files: Vec<File>,
    /// 全局阻断原因，单文件未解决由 state 表达。
    pub blocked: Option<String>,
}
/// 冲突列表单行。
#[derive(Serialize)]
pub struct File {
    /// 已核实的 Git 路径。
    pub path: String,
    /// markers、ready、manual 或 staged。
    pub state: &'static str,
    /// 检出的冲突块数，残缺标记至少计一次。
    pub markers: usize,
    /// 原阶段二存在。
    pub ours: bool,
    /// 原阶段三存在。
    pub theirs: bool,
    /// 是否能直接应用阶段二或三。
    pub selectable: bool,
    /// 当前限制或后续操作。
    pub note: Option<String>,
}
/// 一次性确认的完整合并结果。
#[derive(Serialize)]
pub struct Review {
    /// 消费后立即失效。
    pub ticket: String,
    /// 当前提交。
    pub head: String,
    /// 即将合入的提交。
    pub target: String,
    /// 全量暂存树。
    pub tree: String,
    /// 逐路径结果，包含相对 HEAD 无差异的解决项。
    pub files: Vec<ResultFile>,
    /// 明确传给 Git 的提交说明。
    pub message: String,
    /// 确认后才创建的原件目录。
    pub backup: String,
}
/// 单文件确认内容。
#[derive(Serialize)]
pub struct ResultFile {
    /// 完整相对路径。
    pub path: String,
    /// 暂存来源或删除动作。
    pub action: String,
    /// 相对于第一父提交的补丁。
    pub diff: GitDiff,
}

/// 有界离线命令。临时索引写入也禁止调用 post-index-change。
fn command(mut cmd: Command, args: &[&str]) -> Command {
    cmd.args([
        "--no-replace-objects",
        "-c",
        if cfg!(windows) {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        },
        "-c",
        "core.splitIndex=false",
        "-c",
        "index.sparse=false",
    ])
    .args(args);
    cmd
}
/// 只接受完整的成功输出，路径及二进制数据不经过有损解码。
fn bytes(mut cmd: Command, input: Option<Vec<u8>>) -> Result<Vec<u8>, String> {
    let out = run_with_input(&mut cmd, STATUS_LIMIT, input)?;
    if !out.status.success() || out.stdout.len() > STATUS_LIMIT {
        return Err(STALE.into());
    }
    Ok(out.stdout)
}
/// 只解析 Git 生成的对象号，不把不受信的文本当作修订参数。
fn oid(cmd: Command, input: Option<Vec<u8>>) -> Result<String, String> {
    let id = String::from_utf8(bytes(cmd, input)?).map_err(|_| STALE)?;
    validate_oid(id.trim_end())?;
    Ok(id.trim_end().into())
}
/// 读取 NUL 分隔的完整输出，禁止截断或编码替换。
fn fields(data: &[u8]) -> Result<impl Iterator<Item = &str>, String> {
    if !data.is_empty() && !data.ends_with(&[0]) {
        return Err(STALE.into());
    }
    Ok(std::str::from_utf8(data)
        .map_err(|_| STALE)?
        .split_terminator('\0'))
}

/// 合并算法与真实索引使用相同的 mode、oid、stage 三元组。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Entry {
    /// Git 文件模式。
    mode: String,
    /// 原始 blob。
    oid: String,
}
/// 下标一至三分别对应基线、本地和对端，零留空。
type Stages = [Option<Entry>; 4];
/// 解析 merge-tree 及 ls-files -u，拒绝重复或虚构阶段。
fn stages<'a>(items: impl Iterator<Item = &'a str>) -> Result<BTreeMap<String, Stages>, String> {
    let mut map = BTreeMap::<String, Stages>::new();
    for record in items {
        let (meta, path) = record.split_once('\t').ok_or(STALE)?;
        let parts = meta.split(' ').collect::<Vec<_>>();
        let [mode, id, n] = parts.as_slice() else {
            return Err(STALE.into());
        };
        validate_oid(id)?;
        let stage = n.parse::<usize>().map_err(|_| STALE)?;
        if !(1..=3).contains(&stage)
            || map.entry(path.into()).or_default()[stage]
                .replace(Entry {
                    mode: mode.to_string(),
                    oid: id.to_string(),
                })
                .is_some()
        {
            return Err(STALE.into());
        }
    }
    Ok(map)
}

/// 原件连同文件身份一起比较，等长修改及同内容换件均令确认失效。
#[derive(Hash, PartialEq, Eq)]
struct Image {
    /// 卷号及文件编号。
    id: (u64, u64),
    /// 未经 Git 转换的磁盘字节。
    data: Vec<u8>,
}
/// 先核对每级目录、链接及文件类型，累计使用同一个预算。
fn image(root: &Path, path: &str, left: &mut usize) -> Result<Option<Image>, String> {
    let Some(data) = backup::original(root, path, *left)? else {
        return Ok(None);
    };
    *left -= data.len();
    let (_, id) = backup::open_checked(&root.join(path), false, false)?;
    Ok(Some(Image { id, data }))
}
/// 合并期间必须保持不变的管理文件。缺失也是现场的一部分。
const META: [&str; 7] = [
    "index",
    "HEAD",
    "MERGE_HEAD",
    "MERGE_MSG",
    "MERGE_MODE",
    "AUTO_MERGE",
    "ORIG_HEAD",
];
/// 获取管理文件，验证真实索引存在。
fn metadata(dir: &Path, left: &mut usize) -> Result<Vec<Option<Image>>, String> {
    let items = META
        .iter()
        .map(|p| image(dir, p, left))
        .collect::<Result<Vec<_>, _>>()?;
    if items[..3].iter().any(Option::is_none) {
        return Err(STALE.into());
    }
    Ok(items)
}

/// 未合并路径的证据。已暂存项永远不从磁盘生成新内容。
struct Row {
    /// 列表公开状态。
    file: File,
    /// 工作区原文，缺失与空文件分开。
    before: Option<Image>,
    /// 模拟出的原始阶段。
    entries: Stages,
    /// 属性原值，绑定冲突标记宽度和转换配置。
    attrs: Vec<String>,
    /// 此路径是否由 Git 自动合入。
    automatic: bool,
}
/// 单次预检拥有独立对象库和索引，销毁时只清理隔离目录。
struct Scene {
    /// 真实工作树，仅用于读取配置、属性和已确认的写入。
    work: Worktree,
    /// 当前工作树专属 Git 目录。
    dir: PathBuf,
    /// 裸仓的 alternates 只读引用真实对象。
    sandbox: transport::Sandbox,
    /// 管理文件原件。
    meta: Vec<Option<Image>>,
    /// 合并进度，路径列表由 rows 生成。
    view: Flow,
    /// 有序路径及其现场。
    rows: Vec<Row>,
    /// 确认的提交身份版本。
    identity: String,
    /// 配置只保留摘要，避免在确认期间把变化的属性或钩子策略带入提交。
    config: u64,
}

/// 不在日志或前端保留配置内容，包含工作树覆盖项及 Git 生效的全局设置。
fn settings(work: &Worktree) -> Result<u64, String> {
    Ok(VERSIONS.hash_one(bytes(work.command(&["config", "--null", "--list"]), None)?))
}

/// 检查本轮无法保证语义一致的策略。继续使用 git commit，禁止绕过用户钩子。
fn policy(root: &Path, dir: &Path) -> Result<(), String> {
    for name in [
        "MERGE_AUTOSTASH",
        "HEAD.lock",
        "MERGE_HEAD.lock",
        "MERGE_MSG.lock",
    ] {
        if !absent(&dir.join(name)) {
            return Err(POLICY.into());
        }
    }
    // 只读一次有效布尔配置。遇到矛盾的多级设置时保守处理，不猜测用户的策略。
    if let Some(flags) = tracking::query(
        root,
        &[
            "config",
            "--bool",
            "--get-regexp",
            r"^(core\.(sparsecheckout|splitindex)|commit\.gpgsign|merge\.verifysignatures)$",
        ],
    )? {
        if flags
            .split(|c| *c == b'\n')
            .any(|v| !v.is_empty() && !v.ends_with(b" false"))
        {
            return Err(POLICY.into());
        }
    }
    if tracking::line(root,&["rev-parse","--shared-index-path"])?.is_some_and(|v|!v.is_empty())||
    tracking::query(root,&["config","--name-only","--get-regexp",r"^(hook\.|extensions\.partialclone|remote\..*\.promisor|i18n\.commitencoding|merge\..*\.driver)"])?.is_some(){return Err(POLICY.into())}
    let hooks = PathBuf::from(
        tracking::line(
            root,
            &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
        )?
        .ok_or(POLICY)?,
    );
    if !hooks.is_absolute()
        || [
            "pre-commit",
            "pre-merge-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit",
            "post-index-change",
            "reference-transaction",
        ]
        .iter()
        .any(|n| !absent(&hooks.join(n)))
    {
        return Err(POLICY.into());
    }
    Ok(())
}
/// 权限错误和失效链接均不能视作不存在。
fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
}

/// 在裸仓重新执行默认合并算法，既获取原冲突阶段，又得到自动合入的完整树。
fn simulate(
    sandbox: &transport::Sandbox,
    head: &str,
    target: &str,
) -> Result<(String, BTreeMap<String, Stages>), String> {
    let mut cmd = transport::isolated(sandbox.directory());
    cmd.env("GIT_DIR", sandbox.directory())
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_ATTR_SOURCE", head)
        .args([
            "merge-tree",
            "--write-tree",
            "--no-messages",
            "-z",
            head,
            target,
        ]);
    let out = super::run(cmd, STATUS_LIMIT)?;
    if !matches!(out.status.code(), Some(0 | 1))
        || out.stdout.len() > STATUS_LIMIT
        || !out.stderr.is_empty()
    {
        return Err("无法隔离复现当前合并，请在终端核对。".into());
    }
    let mut parts = fields(&out.stdout)?;
    let tree = parts.next().ok_or(STALE)?;
    validate_oid(tree)?;
    let conflicts = stages(parts)?;
    if conflicts.is_empty() != out.status.success() {
        return Err(STALE.into());
    }
    Ok((tree.into(), conflicts))
}
/// 真实仓库仅提供属性和配置，所有新对象及缓存树写入临时目录。
fn scratch(work: &Worktree, sandbox: &transport::Sandbox, args: &[&str]) -> Command {
    let mut cmd = command(work.command(&[]), args);
    cmd.env("GIT_OBJECT_DIRECTORY", sandbox.directory().join("objects"))
        .env("GIT_INDEX_FILE", sandbox.directory().join("index"));
    cmd
}

/// 以相同口径读取树和索引，直接比较模式及对象号，不受 stat 缓存或重命名启发式影响。
fn listing(data: &[u8], index: bool) -> Result<BTreeMap<String, Entry>, String> {
    let mut map = BTreeMap::new();
    for line in fields(data)? {
        let (meta, path) = line.split_once('\t').ok_or(STALE)?;
        let parts = meta.split(' ').collect::<Vec<_>>();
        let [mode, second, last] = parts.as_slice() else {
            return Err(STALE.into());
        };
        if index && *last != "0" {
            continue;
        }
        let id = if index { second } else { last };
        validate_oid(id)?;
        if map
            .insert(
                path.into(),
                Entry {
                    mode: mode.to_string(),
                    oid: id.to_string(),
                },
            )
            .is_some()
        {
            return Err(STALE.into());
        }
    }
    Ok(map)
}
/// 每个属性位置固定，Git 未指定属性时显式返回 unspecified。
fn attributes(work: &Worktree, path: &str) -> Result<Vec<String>, String> {
    let out = bytes(
        command(
            work.command(&[]),
            &[
                "check-attr",
                "-z",
                "merge",
                "diff",
                "text",
                "filter",
                "working-tree-encoding",
                "conflict-marker-size",
                "eol",
                "ident",
                "--",
                path,
            ],
        ),
        None,
    )?;
    let values = fields(&out)?
        .skip(2)
        .step_by(3)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if values.len() != 8 {
        return Err(STALE.into());
    }
    Ok(values)
}
/// 只要残留任一段标记就阻止自动放行。支持 diff3、非默认宽度及 UTF-8 BOM。
fn markers(data: &[u8], width: usize) -> Option<usize> {
    if data.contains(&0) || data.len() > STATUS_LIMIT {
        return None;
    }
    let text = std::str::from_utf8(data)
        .ok()?
        .trim_start_matches('\u{feff}');
    let mut counts = [0usize; 4];
    for line in text.lines() {
        let line = line.trim_start().as_bytes();
        if let Some(i) = b"<|=>".iter().position(|c| Some(c) == line.first()) {
            let n = line.iter().take_while(|c| **c == line[0]).count();
            if n >= width.min(7) {
                counts[i] += 1
            }
        }
    }
    counts.into_iter().max()
}

/// 普通文本还必须检查三方原始 blob，不能把碰巧没有 NUL 的工作区副本当作文本冲突。
fn classify(
    work: &Worktree,
    path: &str,
    entries: &Stages,
    attrs: &[String],
    before: Option<&Image>,
    pending: bool,
) -> Result<File, String> {
    let mut file = File {
        path: path.into(),
        ours: entries[2].is_some(),
        theirs: entries[3].is_some(),
        state: "staged",
        markers: 0,
        selectable: false,
        note: None,
    };
    if !pending {
        return Ok(file);
    }
    file.state = "manual";
    file.note = Some("请明确选整文件版本，或在外部处理并暂存。".into());
    let ordinary = entries
        .iter()
        .flatten()
        .all(|e| matches!(e.mode.as_str(), "100644" | "100755"));
    if !ordinary
        || (!file.ours && !file.theirs)
        || !matches!(attrs[3].as_str(), "unspecified" | "unset")
        || attrs[4] != "unspecified"
    {
        file.note = Some("文件类型或转换规则不受支持，请在外部处理并暂存。".into());
        return Ok(file);
    }
    file.selectable = true;
    let width = match attrs[5].as_str() {
        "unspecified" => 7,
        s => match s.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => return Ok(file),
        },
    };
    let Some(count) = before.and_then(|b| markers(&b.data, width)) else {
        return Ok(file);
    };
    if !file.ours
        || !file.theirs
        || entries[2].as_ref().map(|e| &e.mode) != entries[3].as_ref().map(|e| &e.mode)
        || !matches!(attrs[0].as_str(), "unspecified" | "set" | "text")
        || attrs[1] == "unset"
        || attrs[2] == "unset"
    {
        return Ok(file);
    }
    for e in entries.iter().flatten() {
        let raw = bytes(
            command(git_command(&work.root), &["cat-file", "blob", &e.oid]),
            None,
        )?;
        if markers(&raw, width).is_none() {
            return Ok(file);
        }
    }
    file.markers = count;
    file.state = if count > 0 { "markers" } else { "ready" };
    file.note = None;
    Ok(file)
}

impl Scene {
    /// expected 先绑定仓库快照，再以文件身份、实际内容及属性补足 write_token 没有覆盖的部分。
    fn read(project: &Path, expected: &str, locked: bool) -> Result<Self, String> {
        let (work, dir) = Worktree::discover_with_dir(project)?;
        let root = &work.root;
        super::config::Location::discover(root)?.verify_checkout(root, &dir)?;
        let repo = write::checked_snapshot(project, expected)?;
        if repo.head_state != "branch"
            || !matches!(
                repo.merge_state,
                Some(MergeState::Conflicted | MergeState::PendingCommit)
            )
            || Path::new(&repo.root) != root
        {
            return Err("当前没有可继续的普通双头分支合并，请刷新改动页。".into());
        }
        let head = repo.head_oid.ok_or(STALE)?;
        let target = merge_state::conflict_head(&dir).ok_or(STALE)?;
        let mut left = LIMIT;
        let meta = metadata(&dir, &mut left)?;
        let mut blocked = policy(root, &dir).err();
        if !locked && !absent(&dir.join("index.lock")) {
            blocked = Some("暂存区已锁定，请等待其他操作完成。".into())
        }
        let sandbox = transport::Sandbox::simulation(root)?;
        let (tree, conflicts) = simulate(&sandbox, &head, &target)?;
        let index = &meta[0].as_ref().ok_or(STALE)?.data;
        fs::write(sandbox.directory().join("index"), index).map_err(|_| STALE)?;
        let run = |args: &[&str]| bytes(scratch(&work, &sandbox, args), None);
        let actual = stages(fields(&run(&["ls-files", "-u", "-z"])?)?)?;
        if actual.iter().any(|(p, s)| conflicts.get(p) != Some(s)) {
            return Err("未合并阶段与双端模拟不一致，请在外部核对改名或合并策略。".into());
        }
        let automatic = listing(&run(&["ls-tree", "-r", "-z", &tree])?, false)?;
        let staged = listing(&run(&["ls-files", "--stage", "-z"])?, true)?;
        let initial = listing(&run(&["ls-tree", "-r", "-z", &head])?, false)?;
        let incoming = listing(&run(&["ls-tree", "-r", "-z", &target])?, false)?;
        let mut paths = BTreeSet::new();
        for p in automatic
            .keys()
            .chain(staged.keys())
            .chain(initial.keys())
            .chain(conflicts.keys())
        {
            if !conflicts.contains_key(p) && automatic.get(p) != staged.get(p) {
                blocked = Some("发现无关暂存或自动合入结果已改变，请先在外部核对暂存区。".into());
            }
            if conflicts.contains_key(p) || automatic.get(p) != initial.get(p) {
                paths.insert(p.as_str());
            }
        }
        backup::validate_paths(paths.iter().copied().collect())?;
        let renames = super::conflict::merge_renames(root, &head, &target).ok();
        let mut rows = Vec::new();
        for path in paths {
            if path.chars().any(hidden)
                || [".gitattributes", ".gitmodules"].iter().any(|name| {
                    path.rsplit('/')
                        .next()
                        .is_some_and(|v| v.eq_ignore_ascii_case(name))
                })
            {
                return Err(POLICY.into());
            }
            let mut entries = conflicts.get(path).cloned().unwrap_or_default();
            let auto = !conflicts.contains_key(path);
            if auto {
                entries[2] = initial.get(path).cloned();
                entries[3] = incoming.get(path).cloned();
            }
            let before = image(root, path, &mut left)?;
            let attrs = attributes(&work, path)?;
            let mut file = classify(
                &work,
                path,
                &entries,
                &attrs,
                before.as_ref(),
                actual.contains_key(path),
            )?;
            // 改名冲突可能把其他路径的 blob 分配给某个阶段，不能把阶段缺失直接解释为删除。
            if actual.contains_key(path)
                && (renames
                    .as_ref()
                    .is_none_or(|pairs| pairs.iter().any(|r| r.from == path || r.to == path))
                    || entries[2].as_ref() != initial.get(path)
                    || entries[3].as_ref() != incoming.get(path))
            {
                file.state = "manual";
                file.selectable = false;
                file.note = Some("无法排除改名或路径变化，请在外部核对后暂存。".into());
            }
            rows.push(Row {
                file,
                before,
                entries,
                attrs,
                automatic: auto,
            });
        }
        let identity = identity::read(project)?.token;
        let config = settings(&work)?;
        let evidence = rows
            .iter()
            .map(|r| (&r.file.path, &r.before, &r.entries, &r.attrs, r.file.state))
            .collect::<Vec<_>>();
        let stamp = VERSIONS.hash_one((
            project,
            root,
            &dir,
            expected,
            &head,
            &target,
            &meta,
            evidence,
            config,
            &identity,
            backup::open_checked(root, true, false)?.1,
            backup::open_checked(&dir, true, false)?.1,
        ));
        // MERGE_HEAD 只记录提交。仅展示唯一匹配的引用作为提示，保留固定提交号。
        let short = &target[..12];
        let theirs = tracking::line(
            root,
            &[
                "for-each-ref",
                "--count=2",
                "--format=%(refname:short)",
                "--points-at",
                &target,
                "refs/heads",
                "refs/remotes",
            ],
        )
        .ok()
        .flatten()
        .filter(|s| !s.is_empty() && !s.chars().any(hidden) && !s.contains(['\r', '\n']))
        .map_or_else(|| short.to_owned(), |name| format!("{name} ({short})"));
        let view = Flow {
            token: format!("{stamp:016x}"),
            head,
            theirs,
            target,
            ours: repo.branch,
            files: vec![],
            blocked,
        };
        Ok(Self {
            work,
            dir,
            sandbox,
            meta,
            view,
            rows,
            identity,
            config,
        })
    }
}
/// 刷新只读取真实现场，临时裸仓随函数返回释放。
pub fn flow(project: &Path, expected: &str) -> Result<Flow, String> {
    let mut scene = Scene::read(project, expected, false)?;
    scene.view.files = scene.rows.into_iter().map(|r| r.file).collect();
    Ok(scene.view)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 在临时目录创建独立仓库，系统配置及钩子不参与造样。
    pub(super) fn git(root: &Path, args: &[&str]) -> String {
        let out = transport::isolated(root).args(args).output().unwrap();
        assert!(out.status.success(), " {:?} {:?}", args, out.stderr);
        String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
    }
    /// 用真实 merge 创建文本、二进制、修改删除及自动合入混合现场。
    pub(super) fn sample() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        git(r, &["init", "-b", "main"]);
        git(r, &["config", "user.name", "测试"]);
        git(r, &["config", "user.email", "merge@example.org"]);
        git(r, &["config", "core.autocrlf", "false"]);
        for p in ["文本.txt", "stage", "remove", "unrelated"] {
            fs::write(r.join(p), "base\n").unwrap();
        }
        fs::write(r.join("bin"), b"\0base").unwrap();
        git(r, &["add", "."]);
        git(r, &["commit", "-m", "base"]);
        git(r, &["branch", "other"]);
        for p in ["文本.txt", "stage", "remove"] {
            fs::write(r.join(p), "ours\n").unwrap();
        }
        fs::write(r.join("bin"), b"\0ours").unwrap();
        git(r, &["commit", "-am", "ours"]);
        git(r, &["switch", "other"]);
        for p in ["文本.txt", "stage", "auto"] {
            fs::write(r.join(p), "theirs\n").unwrap();
        }
        fs::write(r.join("bin"), b"\0theirs").unwrap();
        git(r, &["rm", "remove"]);
        git(r, &["add", "."]);
        git(r, &["commit", "-m", "theirs"]);
        git(r, &["switch", "main"]);
        assert_eq!(
            transport::isolated(r)
                .args(["merge", "other"])
                .output()
                .unwrap()
                .status
                .code(),
            Some(1)
        );
        tmp
    }
    /// 现场恢复必须区分三类冲突，自动合入的文件不要求重复选择。
    #[test]
    fn external() {
        let tmp = sample();
        let r = tmp.path();
        let view = flow(r, &super::super::repository(r).unwrap().write_token).unwrap();
        assert_eq!(view.blocked, None);
        assert_eq!(
            view.files
                .iter()
                .map(|f| (f.path.as_str(), f.state))
                .collect::<Vec<_>>(),
            [
                ("auto", "staged"),
                ("bin", "manual"),
                ("remove", "manual"),
                ("stage", "markers"),
                ("文本.txt", "markers")
            ]
        );
    }
}

/// 单个未合并项的确定结果。None 表示删除，保留缺失和零字节的区别。
#[derive(Hash)]
struct Change {
    /// 对应 rows 中的位置。
    row: usize,
    /// 阶段零目标。
    entry: Option<Entry>,
    /// 整文件决定才需要触碰工作区。
    chosen: bool,
    /// 经过 smudge 和换行转换的最终正文。
    disk: Option<Vec<u8>>,
}
/// 以 Git 原生转换计算 blob，只有 apply 才会把对象写到真实仓库。
fn hash(mut cmd: Command, path: &str, data: &[u8]) -> Result<String, String> {
    cmd.args(["hash-object", "-w", "--stdin", "--path", path]);
    oid(cmd, Some(data.to_vec()))
}
/// 写入明确的阶段零记录并核对不存在遗漏的未合并项。
fn stage(scene: &Scene, changes: &[Change], make: impl Fn() -> Command) -> Result<String, String> {
    let mut input = String::new();
    for ch in changes {
        let path = &scene.rows[ch.row].file.path;
        input.push_str(&format!(
            "0 {}\t{path}\0",
            "0".repeat(scene.view.head.len())
        ));
        if let Some(entry) = &ch.entry {
            input.push_str(&format!("{} {}\t{path}\0", entry.mode, entry.oid));
        }
    }
    if !input.is_empty() {
        bytes(
            command(make(), &["update-index", "-z", "--index-info"]),
            Some(input.into_bytes()),
        )?;
    }
    if !bytes(command(make(), &["ls-files", "-u", "-z"]), None)?.is_empty() {
        return Err(STALE.into());
    }
    oid(command(make(), &["write-tree"]), None)
}

/// 生成完整预检，整文件以 Git 原始阶段为准，外部暂存按原样保留，文本仅使用已读取的字节。
fn prepare(
    scene: &Scene,
    req: &Request,
    ticket: String,
) -> Result<(Review, Vec<Change>, u64), String> {
    let view = &scene.view;
    if view.token != req.token {
        return Err(STALE.into());
    }
    if let Some(reason) = &view.blocked {
        return Err(reason.clone());
    }
    let mut choices = BTreeMap::new();
    for c in &req.choices {
        let side = match c.side.as_str() {
            "ours" => 2,
            "theirs" => 3,
            _ => return Err(STALE.into()),
        };
        if choices.insert(&c.path, side).is_some() {
            return Err(STALE.into());
        }
    }
    let make = || scratch(&scene.work, &scene.sandbox, &[]);
    let mut changes = vec![];
    let mut actions = vec![];
    let mut budget = LIMIT;
    for (i, r) in scene.rows.iter().enumerate() {
        let path = &r.file.path;
        let side = choices.remove(path);
        if r.file.state == "staged" && side.is_none() {
            actions.push(if r.automatic {
                "自动合入"
            } else {
                "保留已暂存版本"
            });
            continue;
        }
        let (entry, disk, action) = if let Some(n) = side {
            if !r.file.selectable {
                return Err(STALE.into());
            }
            let entry = r.entries[n].clone();
            if let Some(e) = &entry {
                let data = bytes(
                    command(make(), &["cat-file", "--filters", "--path", path, &e.oid]),
                    None,
                )?;
                budget = budget.checked_sub(data.len()).ok_or(POLICY)?;
                if hash(make(), path, &data)? != e.oid {
                    return Err("整文件版本无法无损往返转换，请在外部处理并暂存。".into());
                }
                (
                    entry,
                    Some(data),
                    if n == 2 {
                        "采用当前分支整文件"
                    } else {
                        "采用合入分支整文件"
                    },
                )
            } else {
                (
                    None,
                    None,
                    if n == 2 {
                        "按当前分支删除"
                    } else {
                        "按合入分支删除"
                    },
                )
            }
        } else {
            if r.file.state != "ready" {
                return Err(format!("请先处理冲突或明确选择版本：{path}"));
            }
            let mode = r.entries[2].as_ref().ok_or(STALE)?.mode.clone();
            let id = hash(make(), path, &r.before.as_ref().ok_or(STALE)?.data)?;
            (Some(Entry { mode, oid: id }), None, "暂存已处理正文")
        };
        changes.push(Change {
            row: i,
            entry,
            chosen: side.is_some(),
            disk,
        });
        actions.push(action);
    }
    if !choices.is_empty() {
        return Err(STALE.into());
    }
    let tree = stage(scene, &changes, make)?;
    let mut files = vec![];
    let mut limit = super::METADATA_LIMIT;
    for (r, action) in scene.rows.iter().zip(actions) {
        let path = r.file.path.clone();
        let mut diff = read_patch(command(
            make(),
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                &view.head,
                &tree,
                "--",
                &path,
            ],
        ))?;
        if diff.kind == "notice" {
            diff.content = "结果与当前提交相同。".into()
        }
        limit = limit
            .checked_sub(diff.content.len())
            .ok_or("合并补丁总量过大，请在终端核对。")?;
        files.push(ResultFile {
            path,
            action: action.into(),
            diff,
        });
    }
    let message = format!("合并 {} 到 {}", view.target, view.ours);
    let backup = scene
        .dir
        .join(format!("codenest-continue-{ticket}"))
        .display()
        .to_string();
    let stamp = VERSIONS.hash_one((&req.token, &tree, &changes, &message, &backup));
    Ok((
        Review {
            ticket,
            tree,
            files,
            message,
            backup,
            head: view.head.clone(),
            target: view.target.clone(),
        },
        changes,
        stamp,
    ))
}
/// 预检只在内存登记确认，禁止把临时对象或暂存结果写回仓库。
pub fn review(project: &Path, req: &Request) -> Result<Review, String> {
    let scene = Scene::read(project, &req.expected, false)?;
    let (view, _, stamp) = prepare(&scene, req, uuid::Uuid::new_v4().to_string())?;
    // 单文件补丁可能耗时，返回前拒绝已经变化的工作区、索引和分支。
    let mut left = LIMIT;
    if metadata(&scene.dir, &mut left)? != scene.meta
        || branch(&scene)? != scene.view.head
        || !absent(&scene.dir.join("index.lock"))
    {
        return Err(STALE.into());
    }
    verify_files(&scene, &[])?;
    let mut tickets = TICKETS.lock().map_err(|_| STALE)?;
    if tickets.len() >= 64 {
        tickets.remove(0);
    }
    tickets.push((view.ticket.clone(), stamp));
    Ok(view)
}

#[cfg(test)]
mod checks {
    use super::tests::{git, sample};
    use super::*;
    /// 模拟外部编辑器保存、外部暂存后继续编辑、二进制和删除选边。
    fn resolve(r: &Path) -> Request {
        fs::write(r.join("stage"), "saved\n").unwrap();
        git(r, &["add", "stage"]);
        fs::write(r.join("stage"), "later\n").unwrap();
        fs::write(r.join("文本.txt"), "ready\n").unwrap();
        let expected = super::super::repository(r).unwrap().write_token;
        let token = flow(r, &expected).unwrap().token;
        Request {
            expected,
            token,
            choices: ["bin", "remove"]
                .into_iter()
                .map(|p| Choice {
                    path: p.into(),
                    side: "theirs".into(),
                })
                .collect(),
        }
    }
    /// 实际创建提交后读回树、双亲、已暂存后编辑和二进制原件。
    #[test]
    fn finish() {
        let tmp = sample();
        let r = tmp.path();
        let req = resolve(r);
        let view = review(r, &req).unwrap();
        apply(r, &req, &view.ticket).unwrap();
        assert_eq!(
            git(r, &["show", "-s", "--format=%T %P"]).trim(),
            format!("{} {} {}", view.tree, view.head, view.target)
        );
        assert_eq!(git(r, &["show", "HEAD:stage"]), "saved\n");
        assert_eq!(git(r, &["show", "HEAD:文本.txt"]), "ready\n");
        assert_eq!(fs::read(r.join("stage")).unwrap(), b"later\n");
        assert_eq!(fs::read(r.join("bin")).unwrap(), b"\0theirs");
        assert_eq!(
            fs::read(Path::new(&view.backup).join("file-1")).unwrap(),
            b"\0ours"
        );
        assert!(absent(&r.join("remove")));
        assert_eq!(git(r, &["status", "--porcelain"]), " M stage\n");
        assert!(apply(r, &req, &view.ticket).is_err());
    }
    /// 等长编辑使确认失效，不得覆盖新正文，也不允许重放。
    #[test]
    fn stale() {
        let tmp = sample();
        let r = tmp.path();
        let req = resolve(r);
        let view = review(r, &req).unwrap();
        fs::write(r.join("bin"), b"\0edit").unwrap();
        let before = fs::read(r.join(".git/index")).unwrap();
        assert!(apply(r, &req, &view.ticket).is_err());
        assert_eq!(fs::read(r.join("bin")).unwrap(), b"\0edit");
        assert_eq!(before, fs::read(r.join(".git/index")).unwrap());
        assert!(absent(Path::new(&view.backup)));
        assert!(apply(r, &req, &view.ticket).is_err());
    }
    /// 已暂存但不属于本次合并的内容必须保留，禁用继续。
    #[test]
    fn unrelated() {
        let tmp = sample();
        let r = tmp.path();
        fs::write(r.join("unrelated"), "private\n").unwrap();
        git(r, &["add", "unrelated"]);
        let req = resolve(r);
        assert!(review(r, &req).err().unwrap().contains("无关暂存"));
        assert_eq!(git(r, &["show", ":unrelated"]), "private\n");
    }
    /// 只允许读取第二项，模拟第一项写回后第二项删除失败。不得回滚覆盖，也不得推进分支。
    #[cfg(windows)]
    #[test]
    fn partial() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let tmp = sample();
        let r = tmp.path();
        let req = resolve(r);
        let view = review(r, &req).unwrap();
        let before = fs::read(r.join(".git/index")).unwrap();
        let _held = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(r.join("remove"))
            .unwrap();
        let err = apply(r, &req, &view.ticket).unwrap_err();
        assert!(
            err.contains(&view.backup) && err.contains("bin") && err.contains("remove"),
            "{err}"
        );
        assert_eq!(git(r, &["rev-parse", "HEAD"]).trim(), view.head);
        assert_eq!(before, fs::read(r.join(".git/index")).unwrap());
        assert_eq!(fs::read(r.join("bin")).unwrap(), b"\0theirs");
        assert_eq!(fs::read(r.join("remove")).unwrap(), b"ours\n");
        assert_eq!(
            fs::read(Path::new(&view.backup).join("file-1")).unwrap(),
            b"\0ours"
        );
    }
    /// 预检后出现的锁不可接管，提交钩子不可静默跳过。
    #[test]
    fn locks_and_hooks() {
        let tmp = sample();
        let r = tmp.path();
        let req = resolve(r);
        let view = review(r, &req).unwrap();
        let lock = r.join(".git/index.lock");
        fs::write(&lock, b"owner").unwrap();
        assert!(apply(r, &req, &view.ticket).is_err());
        assert_eq!(fs::read(&lock).unwrap(), b"owner");
        fs::remove_file(lock).unwrap();
        let hooks = r.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        git(r, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
        fs::write(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n").unwrap();
        let req = resolve(r);
        assert!(review(r, &req).err().unwrap().contains("钩子"));
        assert!(r.join(".git/MERGE_HEAD").exists());
    }
    /// 所有冲突均由外部客户端暂存时，即使工作区继续编辑，也只提交原来的阶段零。
    #[test]
    fn pending_commit() {
        let tmp = sample();
        let r = tmp.path();
        for p in ["stage", "文本.txt"] {
            fs::write(r.join(p), "outside\n").unwrap();
        }
        git(r, &["add", "-A"]);
        fs::write(r.join("文本.txt"), "later\n").unwrap();
        let expected = super::super::repository(r).unwrap().write_token;
        let view = flow(r, &expected).unwrap();
        assert!(view
            .files
            .iter()
            .all(|file| file.state == "staged" && !file.selectable));
        let req = Request {
            expected,
            token: view.token,
            choices: vec![],
        };
        let plan = review(r, &req).unwrap();
        apply(r, &req, &plan.ticket).unwrap();
        assert_eq!(git(r, &["show", "HEAD:文本.txt"]), "outside\n");
        assert_eq!(fs::read(r.join("文本.txt")).unwrap(), b"later\n");
    }
    /// 对比预检前后真实对象库及索引，不能只断言工作区没变。
    #[test]
    fn offline() {
        let tmp = sample();
        let r = tmp.path();
        let req = resolve(r);
        let before = fs::read(r.join(".git/index")).unwrap();
        let objects = git(r, &["count-objects", "-v"]);
        let view = review(r, &req).unwrap();
        assert_eq!(view.files.len(), 5);
        assert_eq!(objects, git(r, &["count-objects", "-v"]));
        assert_eq!(before, fs::read(r.join(".git/index")).unwrap());
        assert!(absent(Path::new(&view.backup)));
    }
}

/// 备份只允许新建文件，写入后同步并通过独立读取核验。保留失败现场，不自动清理。
fn copy(dir: &Path, name: &str, data: &[u8]) -> Result<(), String> {
    let path = dir.join(name);
    let mut f = fs::File::create_new(&path).map_err(|_| "无法创建原件副本")?;
    f.write_all(data)
        .and_then(|_| f.sync_all())
        .map_err(|_| "原件备份写入失败")?;
    if backup::original(dir, name, data.len())?.as_deref() != Some(data) {
        return Err("原件副本核验失败".into());
    }
    Ok(())
}
/// 继续合并已有未合并索引，不能套用无冲突合并的恢复清单。单独保留原始文件及路径映射。
fn archive(scene: &Scene, view: &Review) -> Result<fs::File, String> {
    let dir = Path::new(&view.backup);
    fs::create_dir(dir).map_err(|_| "无法创建合并原件目录，已停止继续合并。")?;
    let guard = backup::open_checked(dir, true, false)?.0;
    for (name, item) in META.iter().zip(&scene.meta) {
        if let Some(raw) = item {
            copy(dir, name, &raw.data)?;
        }
    }
    let mut files = vec![];
    for (i, row) in scene.rows.iter().enumerate() {
        let name = format!("file-{i}");
        if let Some(raw) = &row.before {
            copy(dir, &name, &raw.data)?;
        }
        files.push(
            serde_json::json!({"path":row.file.path,"copy":row.before.as_ref().map(|_|name)}),
        );
    }
    let manifest =
        serde_json::json!({"head":view.head,"target":view.target,"tree":view.tree,"files":files});
    copy(dir, "manifest.json", manifest.to_string().as_bytes())?;
    Ok(guard)
}

/// 删除必须绑定已核实的文件句柄，避免按路径误删被替换的同名文件。
#[cfg(windows)]
fn remove(file: fs::File, _path: &Path) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // 安全性：open_checked 已取得 DELETE 权限，调用结束前保持句柄和结构体有效。
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    };
    if ok == 0 {
        return Err("无法删除已确认的冲突原件".into());
    }
    Ok(())
}
/// Unix 删除前重新核对设备及 inode，拒绝删除同名替换件。
#[cfg(unix)]
fn remove(file: fs::File, path: &Path) -> Result<(), String> {
    if backup::open_checked(path, false, true)?.1 != backup::identity(&file, false)? {
        return Err(STALE.into());
    }
    fs::remove_file(path).map_err(|_| STALE.into())
}
/// 创建和替换均只在已保护的父目录中进行，删除与覆盖前核对句柄身份和全部字节。
fn replace(root: &Path, r: &Row, ch: &Change) -> Result<(), String> {
    use std::io::{Seek, SeekFrom};
    let path = root.join(&r.file.path);
    let _parent = super::clone_stage::Parent::open(path.parent().ok_or(STALE)?)?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        opts.share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = if let Some(before) = &r.before {
        let mut f = if ch.disk.is_none() {
            backup::open_checked(&path, false, true)?.0
        } else {
            opts.open(&path)
                .map_err(|_| "无法独占冲突文件，请关闭占用程序。")?
        };
        let mut current = vec![];
        if backup::identity(&f, false)? != before.id {
            return Err(STALE.into());
        }
        (&mut f)
            .take(before.data.len() as u64 + 1)
            .read_to_end(&mut current)
            .map_err(|_| STALE)?;
        if current != before.data {
            return Err(STALE.into());
        }
        if ch.disk.is_none() {
            return remove(f, &path);
        }
        f.seek(SeekFrom::Start(0)).map_err(|_| STALE)?;
        f
    } else {
        if ch.disk.is_none() {
            return if absent(&path) {
                Ok(())
            } else {
                Err(STALE.into())
            };
        }
        opts.create_new(true).open(&path).map_err(|_| STALE)?
    };
    let data = ch.disk.as_ref().ok_or(STALE)?;
    file.write_all(data)
        .and_then(|_| file.set_len(data.len() as u64))
        .and_then(|_| file.sync_all())
        .map_err(|_| "定稿写入失败，请保留原件备份。".to_owned())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = file.metadata().map_err(|_| STALE)?.permissions();
        let mode = perms.mode();
        perms.set_mode(if ch.entry.as_ref().ok_or(STALE)?.mode == "100755" {
            mode | 0o100
        } else {
            mode & !0o111
        });
        file.set_permissions(perms).map_err(|_| STALE)?;
    }
    Ok(())
}

/// 读取真实分支及提交，防止相同提交上的分支切换。
fn branch(scene: &Scene) -> Result<String, String> {
    let root = &scene.work.root;
    let name = format!("refs/heads/{}", scene.view.ours);
    if tracking::line(root, &["symbolic-ref", "--no-recurse", "HEAD"])?.as_ref() != Some(&name) {
        return Err(STALE.into());
    }
    tracking::line(root, &["rev-parse", "--verify", "HEAD"])?.ok_or(STALE.into())
}
/// 写前、提交前和提交后均从磁盘重新读取，不把执行返回码当成文件校验。
fn verify_files(scene: &Scene, changes: &[Change]) -> Result<(), String> {
    let mut left = LIMIT * 2;
    for (i, r) in scene.rows.iter().enumerate() {
        let current = image(&scene.work.root, &r.file.path, &mut left)?;
        if let Some(ch) = changes.iter().find(|v| v.row == i && v.chosen) {
            if current.as_ref().map(|b| &b.data) != ch.disk.as_ref() {
                return Err(STALE.into());
            }
        } else if current != r.before {
            return Err(STALE.into());
        }
    }
    Ok(())
}
/// 检查合并管理信息、索引和锁，确保没有在另一份现场上继续。
fn recheck(scene: &Scene, lock: (u64, u64)) -> Result<(), String> {
    let mut left = LIMIT;
    if settings(&scene.work)? != scene.config
        || metadata(&scene.dir, &mut left)? != scene.meta
        || merge_state::conflict_head(&scene.dir).as_ref() != Some(&scene.view.target)
        || backup::open_checked(&scene.dir.join("index.lock"), false, false)?.1 != lock
        || branch(scene)? != scene.view.head
    {
        return Err(STALE.into());
    }
    policy(&scene.work.root, &scene.dir)
}
/// 将已核对的 blob 安装到临时索引。整文件选择取原始对象，文本则复算 clean 后的对象号。
fn publish(
    project: &Path,
    scene: &Scene,
    view: &Review,
    changes: &[Change],
    edit: &mut IndexEdit<'_>,
    done: &mut Vec<String>,
) -> Result<String, String> {
    let root = &scene.work.root;
    let lock = backup::open_checked(&scene.dir.join("index.lock"), false, false)?.1;
    let _archive = archive(scene, view)?;
    recheck(scene, lock)?;
    verify_files(scene, &[])?;
    let make = || {
        let mut cmd = edit.command(root, &[]);
        for option in &scene.work.filter_options {
            cmd.arg("-c").arg(option);
        }
        cmd
    };
    for ch in changes {
        let r = &scene.rows[ch.row];
        let path = &r.file.path;
        if let Some(e) = &ch.entry {
            let raw = if ch.chosen {
                ch.disk.as_ref().ok_or(STALE)?
            } else {
                &r.before.as_ref().ok_or(STALE)?.data
            };
            if hash(command(make(), &[]), path, raw)? != e.oid {
                return Err(STALE.into());
            }
        }
    }
    if stage(scene, changes, make)? != view.tree {
        return Err(STALE.into());
    }
    for ch in changes.iter().filter(|c| c.chosen) {
        let r = &scene.rows[ch.row];
        replace(root, r, ch)?;
        done.push(r.file.path.clone());
    }
    let mut commit = make();
    identity::bind_commit(project, &scene.identity, &mut commit)?;
    commit.args([
        "--no-replace-objects",
        "commit",
        "--no-edit",
        "--cleanup=verbatim",
        "-F",
        "-",
    ]);
    for r in &scene.rows {
        if attributes(&scene.work, &r.file.path)? != r.attrs {
            return Err(STALE.into());
        }
    }
    if stage(scene, &[], make)? != view.tree {
        return Err(STALE.into());
    }
    recheck(scene, lock)?;
    verify_files(scene, changes)?;
    write::execute(commit, Some(&format!("{}\n", view.message)))
        .map_err(|_| "Git 未能正常完成提交，请检查身份、钩子及分支锁。")?;
    let id = branch(scene)?;
    let expected = format!("{} {} {}", view.tree, view.head, view.target);
    if tracking::line(
        root,
        &[
            "show",
            "-s",
            "--no-show-signature",
            "--no-notes",
            "--format=%T %P",
            &id,
            "--",
        ],
    )?
    .as_ref()
        != Some(&expected)
        || !absent(&scene.dir.join("MERGE_HEAD"))
        || stage(scene, &[], make)? != view.tree
    {
        return Err("合并提交的树、双亲或暂存区复核失败。".into());
    }
    verify_files(scene, changes)?;
    let mut left = LIMIT;
    if image(&scene.dir, "index", &mut left)? != scene.meta[0]
        || backup::open_checked(&scene.dir.join("index.lock"), false, false)?.1 != lock
        || branch(scene)? != id
    {
        return Err(STALE.into());
    }
    edit.install(Some("合并提交已创建"))?;
    let actual = bytes(
        command(git_command(root), &["ls-files", "--stage", "-z"]),
        None,
    )?;
    let tree = bytes(
        command(git_command(root), &["ls-tree", "-r", "-z", &view.tree]),
        None,
    )?;
    if branch(scene)? != id
        || listing(&actual, true)? != listing(&tree, false)?
        || !bytes(command(git_command(root), &["ls-files", "-u", "-z"]), None)?.is_empty()
    {
        return Err(STALE.into());
    }
    verify_files(scene, changes)?;
    Ok(format!(
        "合并成功，已核对提交 {} 的完整树和双亲。原件备份位于 {}",
        &id[..12],
        view.backup
    ))
}
/// 消费一次确认，在仓库写保护与真实索引锁下重新演算，不复用桌面传来的结果。
pub fn apply(project: &Path, req: &Request, ticket: &str) -> Result<String, String> {
    let stamp = {
        let mut tickets = TICKETS.lock().map_err(|_| STALE)?;
        let pos = tickets.iter().position(|(t, _)| t == ticket).ok_or(STALE)?;
        tickets.remove(pos).1
    };
    let (_, dir) = Worktree::discover_with_dir(project)?;
    let guard = WriteGuard::worktree(&dir)?;
    let _dir = super::clone_stage::Parent::open(&dir)?;
    // 先核实真实索引不是链接，IndexEdit 才可以复制原件。
    backup::open_checked(&dir.join("index"), false, false)?;
    let mut edit = IndexEdit::lock(dir.clone(), &guard)?;
    let scene = Scene::read(project, &req.expected, true)?;
    let _root = super::clone_stage::Parent::open(&scene.work.root)?;
    let (view, changes, current) = prepare(&scene, req, ticket.into())?;
    if dir != scene.dir || stamp != current {
        return Err(STALE.into());
    }
    let mut done = vec![];
    match publish(project, &scene, &view, &changes, &mut edit, &mut done) {
        Ok(receipt) => Ok(receipt),
        Err(e) => {
            let remaining = changes
                .iter()
                .filter(|c| c.chosen)
                .map(|c| &scene.rows[c.row].file.path)
                .filter(|p| !done.contains(p))
                .cloned()
                .collect::<Vec<_>>();
            let state = if branch(&scene).is_ok_and(|id| id == view.head) {
                "分支未移动"
            } else {
                "分支可能已提交或切换，切勿重复提交"
            };
            let draft = edit.preserve();
            Err(format!("{e} {state}。整文件已写回 {done:?}，待核对 {remaining:?}。请刷新检查真实索引和现场，不自动回滚。原件目录 {}，临时索引 {}",view.backup,draft.display()))
        }
    }
}
