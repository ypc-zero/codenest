//! 用当前分支与固定上游发起普通合并。只接受完整冲突预检的单次确认，禁止自动创建提交。
use super::*;
use crate::git::{
    clone_stage::Parent,
    merge_backup::{identity, open_checked, original, validate_paths},
    merge_state, recovery_export, repository, Worktree,
};
use std::{
    fs::{self, File},
    path::PathBuf,
    sync::Mutex,
};

/// 合并开始后仍可手动恢复。与创建提交失败产生的恢复目录分开，避免误判为待恢复操作。
const LIMIT: usize = 128 * 1024 * 1024;
/// 每个确认仅生效一次，缓存中不保留原文。
static ACTIVE: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
/// 无法核实全部保护范围时只允许查看预测。
const UNSAFE: &str = "无法保护全部受影响文件，请在终端核对。本次预检未发起合并。";

/// 真实合并确认页。清单包括冲突项和可能自动合入的变化。
#[derive(Debug, Serialize)]
pub struct Start {
    /// 本进程的一次性标识，不能替代无冲突合并提交令牌。
    pub token: String,
    /// 已核实、未截断的保护范围。
    pub paths: Vec<String>,
    /// 固定工作树专属的备份目录，不能由页面传回指定。
    pub backup: PathBuf,
}

/// 一次完整读取。每个文件按清单顺序编号，显式记录缺失和零字节文件。
struct Image {
    /// 原始索引与可选的旧 ORIG_HEAD。
    metadata: Vec<(&'static str, Option<Vec<u8>>)>,
    /// 相对路径、磁盘原件及其真实身份。
    files: Vec<Entry>,
    /// 绑定审核范围与原始字节的进程内校验值。
    stamp: u64,
}
/// 未跟踪且不存在的目标保持 None，禁止检出前出现同名文件。
#[derive(Hash)]
struct Entry {
    /// 仓库相对路径。
    path: String,
    /// 现有文件的卷与编号。
    id: Option<(u64, u64)>,
    /// 保存前的原始字节。
    bytes: Option<Vec<u8>>,
}

/// 合并可能重写的管理标记不得已有残留、链接或锁。
fn check_admin(dir: &Path) -> Result<(), String> {
    for name in [
        "MERGE_HEAD",
        "MERGE_MSG",
        "MERGE_MODE",
        "MERGE_AUTOSTASH",
        "AUTO_MERGE",
        "MERGE_RR",
        "index.lock",
        "HEAD.lock",
        "ORIG_HEAD.lock",
        "AUTO_MERGE.lock",
        "MERGE_HEAD.lock",
    ] {
        if !matches!(fs::symlink_metadata(dir.join(name)),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        {
            return Err(format!(
                "Git 管理目录中存在或无法检查 {name}，请先核对原有操作。"
            ));
        }
    }
    Ok(())
}

impl Image {
    /// 复用模拟净变化和真实工作树对象检查，额外保护冲突树内容恰好等于 HEAD 的路径。
    fn read(
        project: &Path,
        plan: &Plan,
        comparison: &Comparison,
        conflicts: &[String],
        mut net: Vec<String>,
    ) -> Result<Self, String> {
        if conflicts.is_empty() || conflicts.len() > PATH_LIMIT {
            return Err(UNSAFE.into());
        }
        let root = Path::new(&plan.snapshot.root);
        let dir = git_directory(root, "--absolute-git-dir")?;
        check_admin(&dir)?;
        crate::git::config::Location::discover(root)?.verify_checkout(root, &dir)?;
        apply::policy(root, &plan.snapshot.branch, true)?;
        let root_pin = Parent::open(root)?;
        let admin = Parent::open(&dir)?;
        // 对于修改/删除或二进制冲突，模拟树可能保留当前版本。另检查两端差异，避免漏保全。
        if conflicts.iter().any(|p| !net.contains(p)) {
            let pair =
                advance_content::merged_paths(root, &plan.pair.head, &plan.pair.target, || {
                    git_command(root)
                })?;
            if conflicts
                .iter()
                .any(|p| !net.contains(p) && !pair.contains(p))
            {
                return Err(UNSAFE.into());
            }
        }
        net.extend_from_slice(conflicts);
        net.sort();
        net.dedup();
        validate_paths(net.iter().map(String::as_str).collect())?;
        if display(&mut net)
            || net.iter().any(|p| {
                p.rsplit('/').next().is_some_and(|s| {
                    s.eq_ignore_ascii_case(".gitattributes")
                        || s.eq_ignore_ascii_case(".gitmodules")
                })
            })
        {
            return Err(UNSAFE.into());
        }
        let mut remaining = LIMIT;
        let mut read = |base: &Path, path: &str| -> Result<Option<Vec<u8>>, String> {
            let bytes = original(base, path, remaining)?;
            remaining -= bytes.as_ref().map_or(0, Vec::len);
            Ok(bytes)
        };
        let metadata = vec![
            ("index", read(&dir, "index")?),
            ("ORIG_HEAD", read(&dir, "ORIG_HEAD")?),
        ];
        if metadata[0].1.is_none() {
            return Err(UNSAFE.into());
        }
        let mut files = Vec::new();
        for path in net {
            let bytes = read(root, &path)?;
            let id = bytes
                .as_ref()
                .map(|_| open_checked(&root.join(&path), false, false).map(|v| v.1))
                .transpose()?;
            files.push(Entry { path, id, bytes });
        }
        let stamp = VERSIONS.hash_one((
            "start-merge-v1",
            version(project, plan, comparison),
            conflicts,
            &files,
            &metadata,
            identity(&root_pin.directory, true)?,
            identity(&admin.directory, true)?,
            open_checked(&dir.join("index"), false, false)?.1,
        ));
        Ok(Self {
            metadata,
            files,
            stamp,
        })
    }

    /// 只在新建目录写入编号文件。最后保存清单，保留所有句柄至真实 Git 命令结束。
    fn save(&self, dir: &Path, plan: &Plan) -> Result<Vec<File>, String> {
        fs::create_dir(dir).map_err(|_| UNSAFE)?;
        let mut pins = vec![open_checked(dir, true, false)?.0];
        let mut save = |name: &str, bytes: &[u8]| -> Result<(), String> {
            let path = dir.join(name);
            let file = recovery_export::save(&path, bytes)?;
            recovery_export::verify(&path, bytes, identity(&file, false)?)?;
            pins.push(file);
            Ok(())
        };
        for (name, bytes) in &self.metadata {
            if let Some(content) = bytes {
                save(name, content)?;
            }
        }
        let mut files = Vec::new();
        for (index, entry) in self.files.iter().enumerate() {
            let name = if let Some(bytes) = &entry.bytes {
                let name = format!("file-{index:04}");
                save(&name, bytes)?;
                Some(name)
            } else {
                None
            };
            files.push(serde_json::json!({"path":entry.path,"copy":name}));
        }
        let manifest = serde_json::json!({"head":plan.pair.head,"target":plan.pair.target,"branch":plan.snapshot.branch,"files":files});
        save(
            "manifest.json",
            &serde_json::to_vec_pretty(&manifest).map_err(|_| UNSAFE)?,
        )?;
        Ok(pins)
    }
}

/// 只向当前预检发放独立票据。令牌是服务端生成的 UUID，路径始终从本机定位。
pub(super) fn issue(
    project: &Path,
    plan: &Plan,
    comparison: &Comparison,
    conflicts: &[String],
    net: Vec<String>,
) -> Result<Start, String> {
    let image = Image::read(project, plan, comparison, conflicts, net)?;
    let token = uuid::Uuid::new_v4().to_string();
    let backup = git_directory(Path::new(&plan.snapshot.root), "--absolute-git-dir")?
        .join(format!("codenest-start-{token}"));
    let mut active = ACTIVE.lock().map_err(|_| CHANGED)?;
    if active.len() >= 32 {
        active.remove(0);
    }
    active.push((token.clone(), image.stamp));
    Ok(Start {
        token,
        paths: image.files.into_iter().map(|v| v.path).collect(),
        backup,
    })
}

/// 预检仅作预测。确认后重新模拟并保护原件，再由 Git 写入真实未合并阶段，禁止直接提交。
pub fn apply_start(
    project: &Path,
    expected: &str,
    comparison: &Comparison,
    token: &str,
) -> Result<String, String> {
    let stamp = {
        let mut active = ACTIVE.lock().map_err(|_| CHANGED)?;
        let at = active.iter().position(|v| v.0 == token).ok_or(CHANGED)?;
        active.remove(at).1
    };
    let common = common_dir(&comparison.root(project)?)?;
    let _guard = WriteGuard::repository(&common)?;
    let plan = resolve(project, expected, comparison, &common)?;
    ready(&plan, comparison)?;
    let Simulation::Conflict(conflicts, affected) = simulate(project, &plan, false)? else {
        return Err(CHANGED.into());
    };
    let net = affected?;
    let image = Image::read(project, &plan, comparison, &conflicts, net.clone())?;
    if image.stamp != stamp {
        return Err(CHANGED.into());
    }
    let root = Path::new(&plan.snapshot.root);
    let dir = git_directory(root, "--absolute-git-dir")?;
    let _root = Parent::open(root)?;
    let _admin = Parent::open(&dir)?;
    let backup = dir.join(format!("codenest-start-{token}"));
    let _copies = image
        .save(&backup, &plan)
        .map_err(|e| format!("备份未完成，尚未启动合并。{e} 请检查 {}", backup.display()))?;
    let verify = || -> Result<(), String> {
        let latest = resolve(project, expected, comparison, &common)?;
        ready(&latest, comparison)?;
        if Image::read(project, &latest, comparison, &conflicts, net)?.stamp != stamp {
            return Err(CHANGED.into());
        }
        Ok(())
    };
    verify().map_err(|e| format!("{e} 未发起合并，备份保留在 {}", backup.display()))?;
    // 不执行自定义钩子、自动复用旧解决方案或自动搁置。按完整对象号启动，禁止快进和直接提交。
    let mut cmd = Worktree::discover(root)?.command(&[
        "--no-replace-objects",
        "-c",
        "rerere.enabled=false",
        "-c",
        "gc.auto=0",
        "-c",
        "maintenance.auto=false",
        "-c",
        if cfg!(windows) {
            "core.hooksPath=NUL"
        } else {
            "core.hooksPath=/dev/null"
        },
        "merge",
        "--no-commit",
        "--no-ff",
        "--no-edit",
        "--no-autostash",
        "--no-overwrite-ignore",
        "--no-stat",
        "-s",
        "ort",
    ]);
    cmd.arg(&plan.pair.target);
    let result = fetch_process::monitor(cmd, &AtomicBool::new(false), TIMEOUT, Some(STATUS_LIMIT));
    let actual = repository(project);
    let verified = actual.as_ref().is_ok_and(|repo| {
        repo.branch == plan.snapshot.branch
            && repo.head_oid.as_ref() == Some(&plan.pair.head)
            && merge_state::conflict_head(&dir).as_ref() == Some(&plan.pair.target)
            && matches!(
                (
                    &repo.merge_state,
                    result.as_ref().ok().and_then(|r| r.status.code())
                ),
                (Some(merge_state::MergeState::Conflicted), Some(1))
                    | (Some(merge_state::MergeState::PendingCommit), Some(0))
            )
            && repo
                .changes
                .iter()
                .all(|c| image.files.iter().any(|entry| entry.path == c.path))
    });
    if !verified {
        return Err(format!("无法确认合并是否完整启动，请刷新并核对实际索引和工作区，不要自动重试。原件和索引保留在 {}",backup.display()));
    }
    Ok(format!(
        "已发起本地合并，尚未提交。请核对实际改动。明文备份位于 {}",
        backup.display()
    ))
}
