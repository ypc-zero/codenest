//! 普通双头合并的独立中止确认。只调用系统 Git 的 merge --abort，失败后不重试、不覆盖回滚。
//! 外部合并没有可靠的起点快照，恢复副本描述的是确认前现场，不能推断用户在合并前的编辑。
use super::{
    advance_guard, bounded,
    clone_stage::Parent,
    config::Location,
    merge_backup::{open_checked, original, validate_paths},
    merge_state::{self, MergeState},
    validate_oid,
    write::WriteGuard,
    Worktree, STATUS_LIMIT,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::Path,
};
use uuid::Uuid;

/// 工作树、索引、操作记录及暂存对象的合计原始字节预算。
const LIMIT: usize = 128 * 1024 * 1024;
/// 无法证明操作范围时不能让 Git 猜测恢复目标。
const UNSAFE: &str = "无法安全中止，请保留现场，在外部 Git 中核对普通合并、索引和文件。";
/// 请求过期后必须重新展示覆盖范围。
const STALE: &str = "合并现场已变化，请刷新并重新核对中止范围。";
/// Git 中止会清理的记录，以及重建操作所需的分支、索引和原始提交。
const RECORDS: &[&str] = &[
    "index",
    "HEAD",
    "ORIG_HEAD",
    "MERGE_HEAD",
    "MERGE_MSG",
    "MERGE_MODE",
    "AUTO_MERGE",
    "MERGE_RR",
    "SQUASH_MSG",
];

/// 前端只持有一次确认凭证，不能指定写入路径。
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AbortReview {
    /// 随机批次和确认现场的联合摘要。
    pub ticket: String,
    /// 当前分支完整提交号。
    pub head: String,
    /// 唯一的合并目标提交号。
    pub target: String,
    /// 包含自动合入、冲突及已暂存项的可能覆盖清单。
    pub files: Vec<String>,
    /// 独立于常规合并恢复标记的永久副本目录。
    pub backup: String,
}

/// 原件在清单中的身份；缺失和零字节文件分别记录。
#[derive(Serialize)]
struct Entry {
    /// 只使用程序生成的平面文件名，绝不按仓库中的路径创建文件。
    name: String,
    /// 卷号与文件编号，用于识别同内容替换。
    id: Option<(u64, u64)>,
    /// 原始内容校验值，缺失项为空。
    sha256: Option<String>,
    /// 仅内存持有，避免将二进制转成 JSON 数组。
    #[serde(skip)]
    bytes: Option<Vec<u8>>,
}

/// 读取同一工作树期间保持互斥和目录句柄，防止其他 CodeNest 写操作插入。
struct Session {
    /// 已禁用外部过滤器的工作树。
    tree: Worktree,
    /// 经双向核实的管理目录。
    location: Location,
    /// 本进程写互斥。
    _guard: WriteGuard,
    /// 固定工作树及其管理目录。
    _parents: [Parent; 2],
}

/// 状态及副本。最终核对只比较完整摘要，避免根据时间戳推断原件未变。
struct Plan {
    /// 显示给用户的确认范围。
    review: AbortReview,
    /// 确认时的分支名，防止同提交切换分支。
    branch: String,
    /// 工作树路径对应的 HEAD 检出结果摘要；空值表示应删除。
    results: BTreeMap<String, Option<String>>,
    /// 原件和最后写入的清单。
    entries: Vec<Entry>,
}

/// 计算独立副本及票据摘要。
fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// 只认可明确不存在，悬空链接、权限错误和其他类型均视为占用。
fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path),Err(e) if e.kind()==io::ErrorKind::NotFound)
}

/// 记录源文件并再次验证打开对象，拒绝链接、硬链接和超预算原件。
fn capture(base: &Path, path: &str, name: String, left: &mut usize) -> Result<Entry, String> {
    let bytes = original(base, path, *left)?;
    let id = if let Some(data) = &bytes {
        *left -= data.len();
        Some(open_checked(&base.join(path), false, false)?.1)
    } else {
        None
    };
    Ok(Entry {
        name,
        id,
        sha256: bytes.as_deref().map(hash),
        bytes,
    })
}

/// 只允许普通文件，阶段零和冲突阶段都保留模式和对象号。
#[derive(PartialEq, Eq, Serialize)]
struct Blob {
    /// Git 模式，包含可执行位。
    mode: String,
    /// 原始对象号，用于独立保存尚未提交的对象。
    oid: String,
    /// 零是暂存结果，一至三是冲突基线和双方。
    stage: u8,
}

/// 按原始路径比较 HEAD 和所有索引阶段，避免重命名检测折叠来源或漏掉删除项。
type Inventory = BTreeMap<String, Vec<Blob>>;

impl Session {
    /// 只支持普通管理目录或能反向定位的关联工作树。
    fn open(project: &Path) -> Result<Self, String> {
        let (tree, dir) = Worktree::discover_with_dir(project)?;
        let guard = WriteGuard::worktree(&dir)?;
        let parents = [Parent::open(&tree.root)?, Parent::open(&dir)?];
        let location = Location::discover(project)?;
        location
            .verify_checkout(&tree.root, &dir)
            .map_err(|_| UNSAFE)?;
        Ok(Self {
            tree,
            location,
            _guard: guard,
            _parents: parents,
        })
    }

    /// 所有命令禁用对象替换、递归子模块及可能运行的外部钩子。
    fn git(&self, args: &[&str], limit: usize) -> Result<Vec<u8>, String> {
        let mut cmd = self.tree.command(&[
            "--no-replace-objects",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "submodule.recurse=false",
            "-c",
            "maintenance.auto=false",
        ]);
        cmd.args(args);
        bounded(cmd, limit, "中止合并")
    }

    /// 最后一次检查不启动 Git，缩短检查与实际命令之间的窗口。
    fn locks(&self) -> Result<(), String> {
        let dir = &self.location.git_dir;
        for name in RECORDS.iter().map(|n| format!("{n}.lock")).chain(
            [
                "MERGE_AUTOSTASH",
                "MERGE_AUTOSTASH.lock",
                "config.lock",
                "MERGE_RR",
                "SQUASH_MSG",
            ]
            .map(String::from),
        ) {
            if !absent(&dir.join(&name)) {
                return Err(format!(
                    "检测到 {name}，请在外部核对锁、自动搁置或额外操作记录。"
                ));
            }
        }
        Ok(())
    }

    /// 配置层拒绝钩子重定向、稀疏索引以及未知驱动；系统 Git 常驻的 LFS 仍由命令覆盖禁用。
    fn policy(&self) -> Result<(), String> {
        self.locks()?;
        let hooks = self.location.common.join("hooks");
        if !absent(&hooks) {
            let _pin = open_checked(&hooks, true, false)?;
            for name in [
                "reference-transaction",
                "post-index-change",
                "post-checkout",
                "post-merge",
                "pre-auto-gc",
            ] {
                if !absent(&hooks.join(name)) {
                    return Err(format!("检测到 Git 钩子 {name}，请在外部核对。"));
                }
            }
        }
        // 查询原始配置，避免把命令层主动禁用钩子的覆盖项误判为用户自定义路径。
        let names = bounded(
            self.tree
                .command(&["config", "--name-only", "--null", "--list"]),
            STATUS_LIMIT,
            "中止配置",
        )?;
        if names.split(|&c| c == 0).any(|key| {
            matches!(
                key,
                b"core.hookspath" | b"core.sparsecheckout" | b"core.splitindex"
            ) || key.starts_with(b"hook.")
        }) || self
            .tree
            .filter_options
            .iter()
            .any(|s| !s.starts_with("filter.lfs.") || s.matches('=').count() != 1)
            || Worktree::filter_options(&self.tree.root)? != self.tree.filter_options
            || !self
                .git(&["rev-parse", "--shared-index-path"], 8192)?
                .is_empty()
        {
            return Err("检测到自定义钩子、过滤器或特殊索引，请在外部 Git 中核对。".into());
        }
        Ok(())
    }

    /// 读取完整清单，拒绝跳过工作树、假定未改动、特殊文件及不完整输出。
    fn inventory(&self, head: Option<&str>) -> Result<Inventory, String> {
        let raw = match head {
            Some(oid) => self.git(&["ls-tree", "-r", "-z", oid], STATUS_LIMIT)?,
            None => self.git(&["ls-files", "--stage", "-v", "-z"], STATUS_LIMIT)?,
        };
        let mut files = Inventory::new();
        for row in std::str::from_utf8(&raw)
            .map_err(|_| UNSAFE)?
            .split_terminator('\0')
        {
            let (meta, path) = row.split_once('\t').ok_or(UNSAFE)?;
            let fields: Vec<_> = meta.split(' ').collect();
            let (mode, oid, stage) = match fields.as_slice() {
                [mode, "blob", oid] if head.is_some() => (*mode, *oid, 0),
                ["H" | "M", mode, oid, s] if head.is_none() => {
                    (*mode, *oid, s.parse::<u8>().map_err(|_| UNSAFE)?)
                }
                _ => return Err(UNSAFE.into()),
            };
            validate_oid(oid)?;
            if !matches!(mode, "100644" | "100755") || stage > 3 {
                return Err(UNSAFE.into());
            }
            files.entry(path.into()).or_default().push(Blob {
                mode: mode.into(),
                oid: oid.into(),
                stage,
            });
        }
        Ok(files)
    }

    /// 绑定两端、操作文件、暂存对象、原始工作树内容及 Git 内置转换后的预计结果。
    fn plan(&self, expected: &str, nonce: Uuid) -> Result<Plan, String> {
        self.policy()?;
        let dir = &self.location.git_dir;
        let root = &self.tree.root;
        let state = merge_state::snapshot(&self.tree, dir)?;
        if state.write_token != expected {
            return Err(STALE.into());
        }
        if state.head_state != "branch"
            || !matches!(
                state.merge_state,
                Some(MergeState::Conflicted | MergeState::PendingCommit)
            )
        {
            return Err(UNSAFE.into());
        }
        let head = state.head_oid.ok_or(UNSAFE)?;
        let target = merge_state::conflict_head(dir).ok_or(UNSAFE)?;
        if head == target {
            return Err(UNSAFE.into());
        }
        advance_guard::protect_checkout(root, &state.branch)?;
        advance_guard::protect_references(root, dir, &state.branch)?;
        let mut left = LIMIT;
        let mut entries = Vec::new();
        for &name in RECORDS {
            let item = capture(dir, name, name.into(), &mut left)?;
            if matches!(name, "index" | "HEAD" | "MERGE_HEAD" | "MERGE_MSG") && item.bytes.is_none()
            {
                return Err(UNSAFE.into());
            }
            if name == "ORIG_HEAD"
                && item
                    .bytes
                    .as_deref()
                    .is_none_or(|v| v.strip_suffix(b"\n").unwrap_or(v) != head.as_bytes())
            {
                return Err(UNSAFE.into());
            }
            entries.push(item);
        }
        let before = self.inventory(Some(&head))?;
        let index = self.inventory(None)?;
        let mut results = BTreeMap::new();
        let mut stages = BTreeMap::new();
        for path in before.keys().chain(index.keys()) {
            if before.get(path) != index.get(path) {
                results.insert(path.clone(), None);
            }
        }
        validate_paths(results.keys().map(String::as_str).collect())?;
        for (i, (path, result)) in results.iter_mut().enumerate() {
            let item = capture(root, path, format!("work-{i}"), &mut left)?;
            if !index.contains_key(path) && item.bytes.is_some() {
                return Err(format!("未跟踪文件占用待恢复路径，请先移走：{path}"));
            }
            entries.push(item);
            for source in ["--cached", "--source=HEAD", "--no-cached"] {
                let attr = self.git(&["check-attr", source, "-z", "filter", "--", path], 8192)?;
                if !attr.ends_with(b"\0unspecified\0") && !attr.ends_with(b"\0unset\0") {
                    return Err(format!("路径涉及外部过滤器：{path}"));
                }
            }
            if let Some(old) = before.get(path) {
                let data = self.git(
                    &[
                        "cat-file",
                        "--filters",
                        &format!("--path={path}"),
                        &old[0].oid,
                    ],
                    LIMIT,
                )?;
                *result = Some(hash(&data));
            }
            if let Some(blobs) = index.get(path) {
                stages.insert(path.clone(), blobs);
                for blob in blobs {
                    let name = format!("blob-{}", blob.oid);
                    if entries.iter().any(|e| e.name == name) {
                        continue;
                    }
                    let data = self.git(&["cat-file", "blob", &blob.oid], left)?;
                    left = left.checked_sub(data.len()).ok_or(UNSAFE)?;
                    entries.push(Entry {
                        name,
                        id: None,
                        sha256: Some(hash(&data)),
                        bytes: Some(data),
                    });
                }
            }
        }
        let manifest = serde_json::to_vec_pretty(&serde_json::json!({
            "batch":nonce.to_string(), "root":root, "dir":dir,
            "head":head, "branch":state.branch, "target":target,
            "expected":expected, "files":results.keys().collect::<Vec<_>>(),
            "checkout":results, "stages":stages, "entries":entries
        }))
        .map_err(|_| UNSAFE)?;
        if manifest.len() > left {
            return Err(UNSAFE.into());
        }
        let ticket = format!("{nonce}.{}", hash(&manifest));
        entries.push(Entry {
            name: "manifest.json".into(),
            id: None,
            sha256: Some(hash(&manifest)),
            bytes: Some(manifest),
        });
        let backup = dir
            .join(format!("codenest-merge-abort-{nonce}"))
            .to_str()
            .ok_or(UNSAFE)?
            .to_owned();
        Ok(Plan {
            review: AbortReview {
                ticket,
                head,
                target,
                files: results.keys().cloned().collect(),
                backup,
            },
            branch: state.branch,
            results,
            entries,
        })
    }

    /// 对象查询可能耗时，执行前再次核实管理目录、分支和原件，避免使用查询初期的旧字节。
    fn final_check(&self, plan: &Plan) -> Result<(), String> {
        self.policy()?;
        let dir = &self.location.git_dir;
        let root = &self.tree.root;
        let now = Location::discover(root)?;
        if now.git_dir != *dir
            || now.root != *root
            || now.common != self.location.common
            || merge_state::conflict_head(dir).as_ref() != Some(&plan.review.target)
            || merge_state::needs_recovery(dir)
            || self.git(&["rev-parse", "--verify", "HEAD"], 128)?
                != format!("{}\n", plan.review.head).as_bytes()
        {
            return Err(STALE.into());
        }
        advance_guard::protect_references(root, dir, &plan.branch)?;
        let mut left = LIMIT;
        for item in &plan.entries {
            let (base, path) = if let Some(i) = item.name.strip_prefix("work-") {
                let n = i.parse::<usize>().map_err(|_| UNSAFE)?;
                (root, plan.review.files.get(n).ok_or(UNSAFE)?.as_str())
            } else if RECORDS.contains(&item.name.as_str()) {
                (dir, item.name.as_str())
            } else {
                continue;
            };
            let now = capture(base, path, item.name.clone(), &mut left)?;
            if now.id != item.id || now.bytes != item.bytes {
                return Err(STALE.into());
            }
        }
        self.locks()
    }

    /// 无论 Git 退出码如何都重新读取，分别报告文件结果和未完成的管理状态。
    fn verify(&self, plan: &Plan) -> Result<(), String> {
        let mut done = Vec::new();
        let mut pending = Vec::new();
        for (path, want) in &plan.results {
            match original(&self.tree.root, path, LIMIT) {
                Ok(data) if data.as_deref().map(hash) == *want => done.push(path),
                _ => pending.push(path),
            }
        }
        let state = merge_state::snapshot(&self.tree, &self.location.git_dir);
        let branch = state.is_ok_and(|s| {
            s.branch == plan.branch
                && s.head_state == "branch"
                && s.head_oid.as_ref() == Some(&plan.review.head)
                && s.merge_state.is_none()
        });
        let index = matches!((self.inventory(None),self.inventory(Some(&plan.review.head))),(Ok(a),Ok(b)) if a==b);
        let cleared = [
            "MERGE_HEAD",
            "MERGE_MSG",
            "MERGE_MODE",
            "AUTO_MERGE",
            "MERGE_AUTOSTASH",
        ]
        .iter()
        .all(|p| absent(&self.location.git_dir.join(p)));
        if branch && index && cleared && pending.is_empty() {
            Ok(())
        } else {
            Err(format!("已符合目标：{done:?}；待核对：{pending:?}；分支与现场一致：{branch}，索引一致：{index}，标记已清理：{cleared}。"))
        }
    }
}

impl Plan {
    /// 使用独占目录防止重放。先同步所有原件再落清单，逐项重读，失败时不清理半成品。
    fn save(&self) -> Result<File, String> {
        let dir = Path::new(&self.review.backup);
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder
            .create(dir)
            .map_err(|_| "恢复目录已占用或无法创建")?;
        let pin = open_checked(dir, true, false)?.0;
        for e in &self.entries {
            if let Some(bytes) = &e.bytes {
                let mut file = OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(dir.join(&e.name))
                    .map_err(|_| UNSAFE)?;
                file.write_all(bytes)
                    .and_then(|_| file.sync_all())
                    .map_err(|_| UNSAFE)?;
            }
        }
        #[cfg(unix)]
        pin.sync_all().map_err(|_| UNSAFE)?;
        self.check_backup()?;
        Ok(pin)
    }

    /// 再次按实际文件内容校验，缺失项也不得出现同名替代文件。
    fn check_backup(&self) -> Result<(), String> {
        for e in &self.entries {
            if original(Path::new(&self.review.backup), &e.name, LIMIT)? != e.bytes {
                return Err("恢复副本核对失败".into());
            }
        }
        Ok(())
    }
}

/// 只读预览；取消时没有目录、索引或工作树改动。
pub fn review(project: &Path, expected: &str) -> Result<AbortReview, String> {
    let review = Session::open(project)?
        .plan(expected, Uuid::new_v4())?
        .review;
    let mut pending = PENDING.lock().map_err(|_| STALE)?;
    if pending.len() >= 32 {
        pending.remove(0);
    }
    pending.push(review.ticket.clone());
    Ok(review)
}

/// 本进程签发的中止确认，先消费再复核。过期、备份失败或重启后不可重放。
static PENDING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// 只接受重新计算一致的凭证。备份写入后再重建一次现场，绝不根据前端传回的路径执行。
pub fn apply(project: &Path, expected: &str, ticket: &str) -> Result<String, String> {
    {
        let mut pending = PENDING.lock().map_err(|_| STALE)?;
        let pos = pending
            .iter()
            .position(|current| current == ticket)
            .ok_or(STALE)?;
        pending.remove(pos);
    }
    let nonce = ticket
        .split_once('.')
        .and_then(|(s, _)| Uuid::parse_str(s).ok())
        .ok_or(STALE)?;
    let session = Session::open(project)?;
    let plan = session.plan(expected, nonce)?;
    if plan.review.ticket != ticket {
        return Err(STALE.into());
    }
    let backup = &plan.review.backup;
    let _pin = plan
        .save()
        .map_err(|e| format!("备份失败，未执行中止。请检查 {backup}：{e}"))?;
    let check = || -> Result<(), String> {
        if session.plan(expected, nonce)?.review.ticket != ticket {
            return Err(STALE.into());
        }
        plan.check_backup()?;
        session.final_check(&plan)
    };
    check().map_err(|e| format!("未执行中止，副本位于 {backup}。{e}"))?;
    let result = session.git(&["merge", "--abort"], STATUS_LIMIT);
    let verify = session.verify(&plan);
    let saved = plan.check_backup();
    if result.is_err() || verify.is_err() || saved.is_err() {
        return Err(format!(
            "中止后请人工核对，未自动重试。恢复目录：{backup}。{} {} {}",
            result.err().unwrap_or_default(),
            verify
                .err()
                .unwrap_or_else(|| format!("文件、分支和索引已核对：{:?}", plan.review.files)),
            saved.err().unwrap_or_default()
        ));
    }
    Ok(format!(
        "已中止合并并核对分支、索引及文件。恢复副本：{backup}"
    ))
}

#[cfg(test)]
#[path = "git_merge_abort_tests.rs"]
mod tests;
