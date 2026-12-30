//! 重启后只读核对合并现场。清单是待验证的数据，不能指定读取范围、输出文件名或清理目标。
use super::{open_checked, original, validate_paths, LIMIT, RECOVERY_DIR, TOO_LARGE};
use crate::git::{
    advance_content, clone_stage, config::Location, history::incoming::validate_commits,
    recovery_diff, recovery_export, tracking, write::WriteGuard, GitDiff,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

/// 只绑定本进程的一次现场内容，不作为来源证明，也不赋予还原、删除权限。
static VERSIONS: LazyLock<RandomState> = LazyLock::new(RandomState::new);
/// 同时只构建一份只读快照，限制峰值内存，避免快速切换文件时第二次读取撞上第一次的仓库互斥。
/// 只读请求按序执行，导出仍走独立的即时互斥，绝不在队列中等待写入。
static READS: Mutex<()> = Mutex::new(());
/// 仅提示如何保留现场，不回显未经验证的路径、JSON 或 Git 诊断。
const INVALID: &str =
    "备份清单、原件或合并历史不完整，无法安全核对。请保留整个恢复目录和当前编辑，勿直接重试合并。";
/// 工作树、索引、备份或实际提交发生变化后必须由用户重新查看。
const STALE: &str = "合并现场已变化，请重新核对备份后再操作。";
/// 旧版最多 200 个路径共 64 KiB，另为转义、索引和文件描述留出余量。
const MANIFEST_LIMIT: usize = 512 * 1024;

/// 摘要与清单位于同一目录，只能发现损坏，无法证明来源。
const DAMAGED: &str = "备份摘要不匹配或缺失。请保留原件，检查是否选错目录或文件已损坏。";

/// 对原始字节计算固定长度的小写十六进制摘要，不做文本转换。
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// 旧格式没有摘要键。出现摘要键时必须是字符串，显式 null 不等于旧格式省略。
fn present<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

/// 磁盘格式固定字段顺序，版本 2 的清单摘要覆盖除摘要自身外的紧凑 JSON。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    /// 备份格式版本。
    version: u8,
    /// 本地第一父提交。
    head: String,
    /// 已获取的第二父提交。
    target: String,
    /// 写入前构造的双亲提交，可能尚未移动引用。
    commit: String,
    /// 原始索引副本。
    index: Index,
    /// 关闭改名检测后的净变化。
    files: Vec<Record>,
    /// 只在第二版存在，防止路径、缺失记录和提交标识被意外改写。
    #[serde(
        rename = "manifestSha256",
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    seal: Option<String>,
}

/// 原始索引只能来自恢复目录内唯一的 index。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    /// 固定文件名。
    backup: String,
    /// 原始字节数。
    size: usize,
    /// 第二版原索引字节摘要。
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    sha256: Option<String>,
}

/// 允许显式 null 表示原先缺失，但不能把丢失的字段静默补成 null。
fn nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    input: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(input)
}

/// 磁盘路径与内部编号的对应关系，编号由顺序独立生成。
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    /// 相对工作树根的 Git 路径。
    path: String,
    /// 新增路径检出前尚不存在。
    missing: bool,
    /// 原有文件的编号副本，空文件也必须有副本。
    #[serde(deserialize_with = "nullable")]
    backup: Option<String>,
    /// 原始长度，缺失路径没有长度。
    #[serde(deserialize_with = "nullable")]
    size: Option<usize>,
    /// 第二版的原件摘要，缺失项不生成空文件摘要。
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    sha256: Option<String>,
}

/// 用同一套字段定义生成和读取清单。规范序列化顺序是 v2 格式的一部分。
pub(super) fn encode(
    head: &str,
    target: &str,
    commit: &str,
    index: &super::CopyFile,
    files: &[(String, Option<super::CopyFile>)],
) -> Result<Vec<u8>, String> {
    let mut manifest = Manifest {
        version: 2,
        head: head.into(),
        target: target.into(),
        commit: commit.into(),
        index: Index {
            backup: index.name.clone(),
            size: index.bytes.len(),
            sha256: Some(digest(&index.bytes)),
        },
        files: files
            .iter()
            .map(|(path, copy)| Record {
                path: path.clone(),
                missing: copy.is_none(),
                backup: copy.as_ref().map(|c| c.name.clone()),
                size: copy.as_ref().map(|c| c.bytes.len()),
                sha256: copy.as_ref().map(|c| digest(&c.bytes)),
            })
            .collect(),
        seal: None,
    };
    manifest.seal = Some(digest(&serde_json::to_vec(&manifest).map_err(|_| INVALID)?));
    serde_json::to_vec(&manifest).map_err(|_| INVALID.into())
}

impl Manifest {
    /// 独立导出副本也必须满足与现场相同的大小、路径、编号和摘要约束。
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let mut manifest: Self = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        let seal = manifest.seal.take();
        let checked = match manifest.version {
            1 if seal.is_none() => false,
            2 if seal == Some(digest(&serde_json::to_vec(&manifest).map_err(|_| INVALID)?)) => true,
            1 | 2 => return Err(DAMAGED.into()),
            _ => return Err(INVALID.into()),
        };
        if manifest.index.sha256.is_some() != checked {
            return Err(DAMAGED.into());
        }
        for (n, row) in manifest.files.iter().enumerate() {
            if row.backup != (!row.missing).then(|| format!("file-{n:04}"))
                || row.size.is_none() != row.missing
                || row.sha256.is_some() != (checked && !row.missing)
            {
                return Err(INVALID.into());
            }
        }
        manifest.validate()?;
        Ok(manifest)
    }

    /// 不依赖 Git 仓库的格式检查。独立预览不能把提交标识当成本地历史证明。
    fn validate(&self) -> Result<(), String> {
        for oid in [&self.head, &self.target, &self.commit] {
            super::validate_oid(oid).map_err(|_| INVALID)?;
        }
        if self.head.len() != self.target.len()
            || self.head.len() != self.commit.len()
            || self.head == self.target
            || self.commit == self.head
            || self.commit == self.target
            || self.index.backup != "index"
            || self.index.size == 0
            || self.files.len() > 200
            || self.files.iter().map(|r| r.path.len()).sum::<usize>() > 64 * 1024
        {
            return Err(INVALID.into());
        }
        validate_paths(self.files.iter().map(|r| r.path.as_str()).collect())
            .map_err(|_| INVALID.into())
    }

    /// 现场读取还需要用 Git 独立核对父序与变动范围，不能从导出清单直接读取工作树。
    fn check(&self, root: &Path) -> Result<(), String> {
        validate_commits(root, &[&self.head, &self.target, &self.commit]).map_err(|_| INVALID)?;
        let parents = tracking::line(
            root,
            &[
                "show",
                "-s",
                "--no-notes",
                "--no-show-signature",
                "--format=%P",
                &self.commit,
                "--",
            ],
        )
        .map_err(|_| INVALID)?;
        if parents != Some(format!("{} {}", self.head, self.target)) || self.head == self.target {
            return Err(INVALID.into());
        }
        let paths =
            advance_content::recovery_paths(root, &self.head, &self.commit).map_err(|_| INVALID)?;
        if paths.len() != self.files.len() {
            return Err(INVALID.into());
        }
        for ((path, missing), row) in paths.iter().zip(&self.files) {
            if &row.path != path || row.missing != *missing {
                return Err(INVALID.into());
            }
        }
        Ok(())
    }
}

/// 传给工作台的只读快照，不传原始索引和文件正文。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Overview {
    /// 版本 1 仅核对结构与长度，版本 2 额外核对 SHA-256。
    version: u8,
    /// 与本次磁盘内容和仓库位置绑定的版本。
    pub(crate) token: String,
    /// 当前工作树根目录。
    root: String,
    /// 第一父提交。
    head: String,
    /// 第二父提交。
    target: String,
    /// 拟写入的合并提交。
    commit: String,
    /// 实际 HEAD，未指向提交时为空。
    current_head: Option<String>,
    /// 当前索引与备份的字节比较，不能据此认定有无暂存改动。
    index_status: &'static str,
    /// 每个受影响路径的缺失状态和字节比较。
    files: Vec<Row>,
}

/// 只区分磁盘字节是否变化，不应用过滤器、换行转换或编码修正。
#[derive(Serialize)]
struct Row {
    /// 经 Git 校验的相对路径。
    path: String,
    /// 备份长度，缺失为 null。
    before: Option<usize>,
    /// 当前长度，缺失为 null。
    current: Option<usize>,
    /// 相同、修改、新增、删除或两边都不存在。
    status: &'static str,
}

/// 同一请求内使用已核对的原始字节，防止导出时按不可信路径二次打开。
struct Snapshot {
    /// UI 可见的摘要。
    view: Overview,
    /// 只能导出清单、原索引和编号副本。
    copies: Vec<(String, Vec<u8>)>,
    /// 仅在请求差异时保留选中项的两端内容。
    selected: Option<Selection>,
    /// 工作树和 Git 管理目录不得作为导出父目录。
    protected: Vec<PathBuf>,
    /// 核对并使用快照期间，禁止本应用修改同一仓库。
    _guard: WriteGuard,
}

/// 选中路径原件用已读副本下标引用，新增文件原先没有副本。
struct Selection {
    /// 已核对的原件位置。
    copy: Option<usize>,
    /// 读取时的工作区内容。
    current: Option<Vec<u8>>,
}

/// 读取单个必需副本。文件名已在清单检查中固定，缺失或长度不符一概停止。
fn copy(
    dir: &Path,
    name: &str,
    size: usize,
    expected: Option<&str>,
    budget: &mut usize,
) -> Result<Vec<u8>, String> {
    *budget = budget.checked_sub(size).ok_or(TOO_LARGE)?;
    let bytes = original(dir, name, size)
        .map_err(|_| INVALID)?
        .filter(|data| data.len() == size)
        .ok_or(INVALID)?;
    if expected.is_some_and(|value| value != digest(&bytes)) {
        return Err(DAMAGED.into());
    }
    Ok(bytes)
}

/// 现场与独立副本共用的完整记录，按清单顺序保存副本下标，缺失项不占副本位置。
struct Bundle {
    /// 已经核对版本、路径、缺失项和摘要的清单。
    manifest: Manifest,
    /// 清单原文、原始索引，随后是实际存在的编号原件。
    copies: Vec<(String, Vec<u8>)>,
    /// 每个路径对应的副本，缺失时不能创建空文件代替。
    positions: Vec<Option<usize>>,
}

/// 只读取固定名称。现场须额外查 Git 历史，独立导出目录不调用 Git。
fn load(dir: &Path, root: Option<&Path>) -> Result<Bundle, String> {
    let bytes = original(dir, "manifest.json", MANIFEST_LIMIT)
        .map_err(|_| INVALID)?
        .ok_or(INVALID)?;
    let manifest = Manifest::parse(&bytes)?;
    if let Some(root) = root {
        manifest.check(root)?;
    }
    let mut remaining = LIMIT - bytes.len();
    let index = copy(
        dir,
        "index",
        manifest.index.size,
        manifest.index.sha256.as_deref(),
        &mut remaining,
    )?;
    let mut copies = vec![("manifest.json".into(), bytes), ("index".into(), index)];
    let mut positions = Vec::with_capacity(manifest.files.len());
    for row in &manifest.files {
        let position = if let (Some(name), Some(size)) = (&row.backup, row.size) {
            let data = copy(dir, name, size, row.sha256.as_deref(), &mut remaining)?;
            copies.push((name.clone(), data));
            Some(copies.len() - 1)
        } else {
            None
        };
        positions.push(position);
    }
    super::exact_entries(dir, copies.iter().map(|(name, _)| name.as_str())).map_err(|_| INVALID)?;
    Ok(Bundle {
        manifest,
        copies,
        positions,
    })
}

/// 实际 HEAD 允许与备份记录不同，未出生分支也可以查看仍在对象库中的合并历史。
fn current_head(root: &Path) -> Result<Option<String>, String> {
    let head = tracking::line(root, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    if let Some(oid) = &head {
        super::validate_oid(oid)?;
    }
    Ok(head)
}

/// 每次重新解析本项目对应的管理目录。重新读取后按内容而非修改时间核对版本。
fn snapshot(project: &Path, selected: Option<&str>) -> Result<Snapshot, String> {
    let loc = Location::discover(project)?;
    let guard = WriteGuard::repository(&loc.common)?;
    let dir = loc.git_dir.join(RECOVERY_DIR);
    let root_id = clone_stage::identity(&loc.root)?;
    let admin_id = clone_stage::identity(&loc.git_dir)?;
    let _root = open_checked(&loc.root, true, false)?;
    let _admin = open_checked(&loc.git_dir, true, false)?;
    let (_folder, folder_id) = open_checked(&dir, true, false).map_err(|_| INVALID)?;
    let Bundle {
        manifest,
        copies,
        positions,
    } = load(&dir, Some(&loc.root))?;
    let head = current_head(&loc.root)?;
    let mut stamp = VERSIONS.build_hasher();
    (project, &loc, &root_id, &admin_id, folder_id, &head).hash(&mut stamp);
    let current = original(&loc.git_dir, "index", LIMIT)?;
    let mut work_budget = LIMIT - current.as_ref().map_or(0, Vec::len);
    current.hash(&mut stamp);
    let index_status = match &current {
        None => "missing",
        Some(data) if data == &copies[1].1 => "same",
        _ => "changed",
    };
    drop(current);
    let mut files = Vec::with_capacity(manifest.files.len());
    let mut selection = None;
    for (row, position) in manifest.files.into_iter().zip(positions) {
        let current = original(&loc.root, &row.path, work_budget)?;
        let size = current.as_ref().map(Vec::len);
        work_budget -= size.unwrap_or(0);
        current.hash(&mut stamp);
        let status = match (position, &current) {
            (None, None) => "absent",
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (Some(i), Some(data)) if &copies[i].1 == data => "same",
            _ => "changed",
        };
        if selected == Some(row.path.as_str()) {
            selection = Some(Selection {
                copy: position,
                current,
            });
        }
        files.push(Row {
            path: row.path,
            before: row.size,
            current: size,
            status,
        });
    }
    copies.hash(&mut stamp);
    if Location::discover(project)? != loc
        || current_head(&loc.root)? != head
        || clone_stage::identity(&loc.root)? != root_id
        || clone_stage::identity(&loc.git_dir)? != admin_id
        || open_checked(&dir, true, false)?.1 != folder_id
    {
        return Err(STALE.into());
    }
    let view = Overview {
        version: manifest.version,
        token: format!("{:016x}", stamp.finish()),
        root: loc.root.to_str().ok_or(INVALID)?.to_owned(),
        head: manifest.head,
        target: manifest.target,
        commit: manifest.commit,
        current_head: head,
        index_status,
        files,
    };
    Ok(Snapshot {
        view,
        copies,
        selected: selection,
        protected: vec![loc.root, loc.git_dir, loc.common],
        _guard: guard,
    })
}

/// 只在用户主动打开或刷新核对界面时读取内容。
pub(crate) fn inspect(project: &Path) -> Result<Overview, String> {
    let _read = READS.lock().map_err(|_| STALE)?;
    Ok(snapshot(project, None)?.view)
}

/// 只允许查看本次核对过的单一清单条目，前端字符串不参与磁盘路径拼接。
pub(crate) fn diff(project: &Path, token: &str, path: &str) -> Result<GitDiff, String> {
    let _read = READS.lock().map_err(|_| STALE)?;
    let data = snapshot(project, Some(path))?;
    if data.view.token != token {
        return Err(STALE.into());
    }
    let row = data.selected.ok_or(STALE)?;
    recovery_diff::compare(
        row.copy.map(|i| data.copies[i].1.as_slice()),
        row.current.as_deref(),
    )
}

/// 导出仅使用二次核对后内存中固定的原件副本，不触碰当前索引、外部编辑或源备份。
pub(crate) fn export(project: &Path, token: &str, parent: &Path) -> Result<String, String> {
    let data = snapshot(project, None)?;
    if data.view.token != token {
        return Err(STALE.into());
    }
    let entries: Vec<_> = data
        .copies
        .iter()
        .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
        .collect();
    let dir = recovery_export::export(parent, &data.protected, &entries)?;
    Ok(dir.to_string_lossy().into_owned())
}

#[path = "git_recovery_archive.rs"]
pub(crate) mod archive;
