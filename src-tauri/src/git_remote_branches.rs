//! 资源栏按需查询本机引用。用 Git 解析上游，远端名、源分支和本机引用三者必须一致。
use super::{ambiguous_name, occupations, verify_resolution, LocalBranch};
use crate::git::{
    bounded,
    fetch::target,
    git_command, push_target, tracking, validate_oid,
    write::{checked_snapshot, git_directory},
    Worktree, METADATA_LIMIT,
};
use serde::Serialize;
use std::{collections::BTreeMap, path::Path};

/// 一个直接指向提交的本机远端跟踪引用，不包含远端地址。
#[derive(Debug, Serialize)]
pub struct RemoteBranch {
    /// 去掉 refs/remotes/ 的引用名，保留完整层级。
    pub name: String,
    /// 本机缓存的远端提交，不能用本地分支的提交替代。
    pub oid: String,
    /// 已配置的远端名，可含斜杠。
    pub remote: String,
    /// 远端分支短名，保留所有子目录。
    pub branch: String,
    /// 真实上游指向此引用的本地分支，包含工作树占用信息。
    pub tracking: Vec<LocalBranch>,
}

/// 一次枚举两类引用。先按 Git 给出的完整上游聚合，避免按提交或同名误配。
fn read(root: &Path) -> Result<Vec<RemoteBranch>, String> {
    let remotes = tracking::remote_names(root)?;
    let mut cmd = git_command(root);
    cmd.args([
        "for-each-ref", "--sort=refname",
        "--format=%(refname)%00%(objectname)%00%(symref)%00%(objecttype)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)",
        "refs/heads/", "refs/remotes/",
    ]);
    let bytes = bounded(cmd, METADATA_LIMIT, "分支与上游清单")?;
    let rows = std::str::from_utf8(&bytes).map_err(|_| "分支名称编码无法识别。")?;
    let mut occupied = occupations(root)?;
    let mut locals = BTreeMap::<_, Vec<LocalBranch>>::new();
    let mut result = Vec::new();
    // refs/heads 排在 refs/remotes 之前，同一上游允许对应多个异名分支。
    for row in rows.lines() {
        let fields: Vec<_> = row.split('\0').collect();
        let &[reference, oid, alias, kind, upstream, owner, source] = fields.as_slice() else {
            return Err("分支与上游记录不完整。".into());
        };
        if !alias.is_empty() || kind != "commit" {
            continue;
        }
        validate_oid(oid)?;
        if let Some(name) = reference.strip_prefix("refs/heads/") {
            if let Some(source) = source.strip_prefix("refs/heads/") {
                locals
                    .entry((upstream, owner, source))
                    .or_default()
                    .push(LocalBranch {
                        name: name.into(),
                        oid: oid.into(),
                        worktree_path: occupied.remove(name),
                    });
            }
            continue;
        }
        let Some(name) = reference.strip_prefix("refs/remotes/") else {
            continue;
        };
        let Some((remote, branch)) = remotes.iter().rev().find_map(|remote| {
            name.strip_prefix(remote.as_str())?
                .strip_prefix('/')
                .map(|b| (remote, b))
        }) else {
            continue;
        };
        if ambiguous_name(branch) || !tracking::displayable(branch) {
            continue;
        }
        result.push(RemoteBranch {
            name: name.into(),
            oid: oid.into(),
            remote: remote.clone(),
            branch: branch.into(),
            tracking: locals
                .remove(&(reference, remote.as_str(), branch))
                .unwrap_or_default(),
        });
    }
    Ok(result)
}

/// 读取完毕后核对原项目令牌，避免跨工作树拼接结果。
pub fn remote_list(project: &Path, expected: &str) -> Result<Vec<RemoteBranch>, String> {
    let rows = read(&Worktree::find_root(project)?)?;
    checked_snapshot(project, expected)?;
    Ok(rows)
}

/// 确认时绑定的远端完整引用和提交。写入前必须同时成立。
#[derive(Clone, Copy)]
pub(super) struct Selection<'a> {
    /// 已确认的 refs/remotes 下完整引用。
    pub reference: &'a str,
    /// 用户看见的完整远端提交。
    pub oid: &'a str,
}

impl Selection<'_> {
    /// 重新核对占用之外的上游关系、配置和公共目录锁。无映射的残留引用只允许浏览。
    pub fn verify(&self, root: &Path, name: &str, local: Option<&str>) -> Result<(), String> {
        let changed = "远端引用或跟踪关系已变化，请刷新分支列表。";
        let short = self
            .reference
            .strip_prefix("refs/remotes/")
            .ok_or(changed)?;
        let row = read(root)?
            .into_iter()
            .find(|r| r.name == short && r.oid == self.oid)
            .ok_or(changed)?;
        let common = git_directory(root, "--git-common-dir")?;
        for file in [
            "config.lock".into(),
            "packed-refs.lock".into(),
            "reftable/tables.list.lock".into(),
            format!("refs/heads/{name}.lock"),
            format!("{}.lock", self.reference),
        ] {
            if common
                .join(file)
                .try_exists()
                .map_err(|_| "无法检查仓库锁。")?
            {
                return Err("仓库配置或引用正被锁定，请稍后刷新。".into());
            }
        }
        let (_, mut specs) = target::settings(root, &row.remote)?;
        if specs.is_empty() {
            return Err(changed.into());
        }
        target::scope(&row.remote, &mut specs)?;
        let source = format!("refs/heads/{}", row.branch);
        push_target::mapped_branch(&source, &specs)?;
        if let Some(oid) = local {
            if !row.tracking.iter().any(|b| b.name == name && b.oid == oid) {
                return Err(changed.into());
            }
        }
        // Git 可能只展示多个 merge 值中的第一个，或在新建时覆盖残留配置。
        for (key, value) in [("remote", row.remote.as_str()), ("merge", source.as_str())] {
            let actual = tracking::query(
                root,
                &[
                    "config",
                    "--null",
                    "--get-all",
                    &format!("branch.{name}.{key}"),
                ],
            )?;
            if actual != local.map(|_| format!("{value}\0").into_bytes()) {
                return Err("本地分支上游配置已存在或不唯一，请刷新核对。".into());
            }
        }
        verify_resolution(root, self.reference, Some(self.oid))
    }
}

/// 远端入口仍走统一切换流程，已有分支保留自己的提交，新建时明确指定上游。
pub fn switch_tracking(
    project: &Path,
    expected: &str,
    name: &str,
    create: bool,
    target_oid: Option<&str>,
    reference: &str,
    oid: &str,
) -> Result<Option<String>, String> {
    validate_oid(oid)?;
    super::switch_checked(
        project,
        expected,
        name,
        create,
        target_oid,
        Some(Selection { reference, oid }),
    )
}
