//! 复用新增远端的隔离仓库和离线命令。所有域名均为保留测试域名，不执行获取或推送。

use super::*;
use crate::git::add_remote::tests::{config, expected, git, sample, URL};
use crate::git::add_remote::{apply_edit, preview_edit, EditPreview};
use tempfile::TempDir;

/// 原始用户名和路径用于验证返回值确实只含协议和主机。
const OLD: &str = "gituser@old.invalid:private/old.git";
/// 与目标同主机、不同路径，专门验证不能凭相同的摘要复用确认。
const OTHER: &str = "https://example.invalid/another/private.git";

/// 构造普通远端，沿用 Git 自己的默认获取映射。
fn repository() -> TempDir {
    let dir = sample();
    git(dir.path(), &["remote", "add", "origin", OLD]);
    dir
}

/// 单分支映射、打包跟踪引用、符号 HEAD、上游、索引和私有注释都须原样保留。
#[test]
fn only_url_changes_and_both_endpoints_are_redacted() {
    let dir = repository();
    let root = dir.path();
    git(root, &["commit", "--allow-empty", "-m", "基线"]);
    git(
        root,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    );
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git(root, &["branch", "--set-upstream-to=origin/main", "main"]);
    git(root, &["config", "remote.pushDefault", "origin"]);
    git(root, &["config", "branch.main.pushRemote", "origin"]);
    git(root, &["pack-refs", "--all"]);
    let project = root.join("工程");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("暂存"), "未提交").unwrap();
    git(root, &["add", "."]);
    let before = String::from_utf8(config(root)).unwrap().replace(
        &format!("url = {OLD}\n"),
        &format!("URL = \"{OLD}\" # 原行注释\r\n"),
    );
    fs::write(root.join(".git/config"), &before).unwrap();
    let files = ["HEAD", "index", "packed-refs", "refs/remotes/origin/HEAD"];
    let read_files = || files.map(|f| fs::read(root.join(".git").join(f)).unwrap());
    let originals = read_files();
    let stamp = expected(&project);
    let view: EditPreview = preview_edit(&project, &stamp, "origin", URL).unwrap();
    assert_eq!(config(root), before.as_bytes());
    assert!(!root.join(".git/config.lock").exists());
    assert_eq!(
        serde_json::to_value(&view).unwrap(),
        serde_json::json!({
            "root":git(root, &["rev-parse", "--show-toplevel"]),
            "remote":"origin",
            "previousEndpoint":"SSH · old.invalid",
            "endpoint":"HTTPS · example.invalid",
            "token":view.token,
        })
    );
    assert!(view.token.starts_with("edit-remote-"));
    assert_eq!(
        apply_edit(&project, &stamp, "origin", URL, &view.token),
        Ok(None)
    );
    assert_eq!(config(root), before.replace(OLD, URL).as_bytes());
    assert_eq!(read_files(), originals);
    assert_eq!(
        git(root, &["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        "refs/remotes/origin/main"
    );
    assert_eq!(
        git(root, &["remote", "get-url", "--push", "--all", "origin"]),
        URL
    );
    assert!(!root.join(".git/FETCH_HEAD").exists());
    assert!(!root.join(".git/config.lock").exists());
    assert!(apply_edit(&project, &stamp, "origin", URL, &view.token).is_err());
}

/// 旧地址和新地址都不允许凭据、助手、重写、推送专用地址或模糊的配置来源。
#[test]
fn refuses_ambiguous_or_sensitive_targets_without_echoing_input() {
    let dir = repository();
    let root = dir.path();
    let stamp = expected(root);
    let original = config(root);
    for address in [
        OLD,
        "https://private:password@old.invalid/path",
        "ext::private",
        "https://old.invalid/private?token=hidden",
        root.to_str().unwrap(),
    ] {
        let error = preview_edit(root, &stamp, "origin", address).unwrap_err();
        assert!(
            !error.contains("private")
                && !error.contains("old.invalid")
                && !error.contains(address)
        );
    }
    assert!(preview_edit(root, &stamp, "missing", URL).is_err());
    assert!(preview_edit(root, &stamp, "ORIGIN", URL).is_err());
    assert_eq!(config(root), original);
    let included = root.join(".git/extra.inc");
    fs::write(&included, "[remote \"origin\"]\n pushurl = private\n").unwrap();
    for extra in [
        "[remote \"origin\"]\n url = gituser@old.invalid:private/old.git\n",
        "[remote \"origin\"]\n pushurl = https://private:password@old.invalid/secret\n",
        "[remote \"origin\"]\n pushurl =\n",
        "[remote \"origin\"]\n fetch = +refs/heads/*:refs/remotes/origin/*\n",
        "[remote \"origin\"]\n mirror = true\n",
        "[remote \"origin\"]\n push = +refs/*:refs/*\n",
        "[remote \"origin\"]\n uploadpack = private\n",
        "[remote \"ORIGIN\"]\n url = private\n",
        "[remote \"other\"]\n fetch = +refs/heads/*:refs/remotes/origin/*\n",
        "[include]\n path = extra.inc\n",
        "[includeIf \"hasconfig:remote.*.url:https://example.invalid/**\"]\n path = dormant.inc\n",
        "[url \"ssh://private.invalid/\"]\n insteadOf = gituser@old.invalid:\n",
        "[url \"ssh://private.invalid/\"]\n pushInsteadOf = https://example.invalid/\n",
    ] {
        let mut bytes = original.clone();
        bytes.extend_from_slice(extra.as_bytes());
        fs::write(root.join(".git/config"), &bytes).unwrap();
        let error = preview_edit(root, &stamp, "origin", URL).unwrap_err();
        assert!(
            !error.contains("private")
                && !error.contains("old.invalid")
                && !error.contains("extra.inc")
        );
        assert_eq!(config(root), bytes);
        assert!(!root.join(".git/config.lock").exists());
    }
    for old in [
        "https://private:password@old.invalid/secret",
        "ext::private",
        "https://old.invalid/private?token=hidden",
    ] {
        let bytes = String::from_utf8(original.clone())
            .unwrap()
            .replace(OLD, old);
        fs::write(root.join(".git/config"), &bytes).unwrap();
        assert_eq!(
            preview_edit(root, &stamp, "origin", URL).unwrap_err(),
            UNSUPPORTED
        );
        assert_eq!(config(root), bytes.as_bytes());
    }
}

/// 即使对外摘要相同，变更实际地址、配置注释、有效包含项或引用也要重新确认。
#[test]
fn rejects_stale_inputs_config_and_refs_and_respects_writers() {
    let dir = repository();
    let root = dir.path();
    git(root, &["commit", "--allow-empty", "-m", "基线"]);
    git(root, &["config", "include.path", "settings.inc"]);
    let stamp = expected(root);
    let view = preview_edit(root, &stamp, "origin", URL).unwrap();
    let original = config(root);
    let apply = |address: &str| apply_edit(root, &stamp, "origin", address, &view.token);
    assert_eq!(apply(OTHER).unwrap_err(), STALE);
    let lock = root.join(".git/config.lock");
    fs::write(&lock, "外部持锁").unwrap();
    assert_eq!(apply(URL).unwrap_err(), LOCKED);
    assert_eq!(fs::read_to_string(&lock).unwrap(), "外部持锁");
    fs::remove_file(&lock).unwrap();
    let location = Location::discover(root).unwrap();
    let guard = WriteGuard::repository(&location.common).unwrap();
    assert!(apply(URL).is_err());
    drop(guard);
    let include = root.join(".git/settings.inc");
    fs::write(&include, "[user]\n name = 其他配置\n").unwrap();
    assert_eq!(apply(URL).unwrap_err(), STALE);
    fs::remove_file(include).unwrap();
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    assert!(apply(URL).is_err());
    assert_eq!(config(root), original);
    let next = preview_edit(root, &stamp, "origin", URL).unwrap();
    let mut edited = original;
    edited.extend_from_slice(b"# changed\n");
    fs::write(root.join(".git/config"), &edited).unwrap();
    assert_eq!(
        apply_edit(root, &stamp, "origin", URL, &next.token).unwrap_err(),
        STALE
    );
    assert_eq!(config(root), edited);
    assert!(!lock.exists());
}

/// 确认后其他客户端仍可能修改包含文件或调换草稿。安装前拒绝覆盖，安装后不回滚。
#[test]
fn rechecks_locked_draft_and_reports_post_install_drift() {
    let dir = repository();
    let root = dir.path();
    git(root, &["config", "include.path", "late.inc"]);
    let stamp = expected(root);
    let input = RemoteInput {
        project: root,
        expected: &stamp,
        remote: "origin",
        address: URL,
    };
    let (location, _guard) = input.begin().unwrap();
    let snapshot = input.edit_snapshot(&location).unwrap();
    let before = config(root);
    let lock = input.prepare_edit(&location, &snapshot).unwrap();
    let late = root.join(".git/late.inc");
    fs::write(&late, "[remote \"origin\"]\n pushurl = private\n").unwrap();
    assert!(input.install_edit(&location, &snapshot, lock).is_err());
    assert_eq!(config(root), before);
    assert!(!root.join(".git/config.lock").exists());
    fs::remove_file(&late).unwrap();
    let lock = input.prepare_edit(&location, &snapshot).unwrap();
    let path = lock.path.clone();
    fs::rename(&path, root.join(".git/replaced")).unwrap();
    fs::write(&path, "其他客户端").unwrap();
    assert!(input.install_edit(&location, &snapshot, lock).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "其他客户端");
    assert_eq!(config(root), before);
    fs::remove_file(path).unwrap();
    let lock = input.prepare_edit(&location, &snapshot).unwrap();
    input.install_edit(&location, &snapshot, lock).unwrap();
    fs::write(&late, "[remote \"origin\"]\n pushurl = private\n").unwrap();
    assert_eq!(
        input.edit_warning(&location, &snapshot).as_deref(),
        Some(SAVED_WARNING)
    );
    assert_eq!(config(root), snapshot.draft);
}

/// 任何关联树独有的目标覆盖都要拦截。正常配置从关联树编辑时只能写回公共文件。
#[test]
fn checks_each_worktree_and_preserves_local_path_privacy() {
    let dir = repository();
    let root = dir.path();
    git(root, &["commit", "--allow-empty", "-m", "共享"]);
    git(root, &["config", "extensions.worktreeConfig", "true"]);
    let linked = root.join("关联树");
    git(
        root,
        &["worktree", "add", "-b", "peer", linked.to_str().unwrap()],
    );
    let original = config(root);
    let primary = expected(root);
    let stale = preview_edit(root, &primary, "origin", URL).unwrap();
    git(
        &linked,
        &["config", "--worktree", "remote.origin.pushurl", "private"],
    );
    assert!(preview_edit(root, &primary, "origin", URL).is_err());
    assert!(apply_edit(root, &primary, "origin", URL, &stale.token).is_err());
    assert_eq!(config(root), original);
    git(
        &linked,
        &["config", "--worktree", "--unset", "remote.origin.pushurl"],
    );
    git(&linked, &["config", "--worktree", "user.name", "独立身份"]);
    let file = Location::discover(&linked)
        .unwrap()
        .git_dir
        .join("config.worktree");
    let private = fs::read(&file).unwrap();
    let other = tempfile::Builder::new()
        .prefix("本机 #保密; ")
        .tempdir()
        .unwrap();
    git(
        other.path(),
        &["init", "--template=", "--bare", "-b", "main"],
    );
    let local = other.path().to_str().unwrap();
    let stamp = expected(&linked);
    assert!(preview_edit(&linked, &stamp, "origin", root.to_str().unwrap()).is_err());
    let view = preview_edit(&linked, &stamp, "origin", local).unwrap();
    assert_eq!(view.endpoint, "文件仓库（路径已隐藏）");
    assert!(!serde_json::to_string(&view).unwrap().contains("保密"));
    assert_eq!(
        apply_edit(&linked, &stamp, "origin", local, &view.token),
        Ok(None)
    );
    assert_eq!(
        git(root, &["config", "--get-all", "remote.origin.url"]),
        local
    );
    let next = preview_edit(root, &primary, "origin", URL).unwrap();
    assert_eq!(next.previous_endpoint, view.endpoint);
    assert!(!serde_json::to_string(&next).unwrap().contains("保密"));
    assert_eq!(
        apply_edit(root, &primary, "origin", URL, &next.token),
        Ok(None)
    );
    assert_eq!(git(&linked, &["remote", "get-url", "origin"]), URL);
    assert_eq!(fs::read(&file).unwrap(), private);
    assert!(!root.join(".git/FETCH_HEAD").exists());
}
