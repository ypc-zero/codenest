//! 在隔离的本地文件远端验证 Git 推送检查。每个场景只有当前测试生成的对象和引用。
use super::{local_write_tests::writable_fixture, *};
use crate::git::{
    push_wire::{self, Update},
    transfer::{Kind, Task},
};

/// 即使同时创建多个工作树样本，各场景也只有自己的一个可写裸仓。
pub(super) fn fixture() -> (Fixture, Fixture, String, String) {
    let local = writable_fixture();
    let bare = Fixture::new();
    bare.git(&["init", "--bare", "--template=", "-b", "main"]);
    local.git(&["commit", "--allow-empty", "-m", "起点"]);
    let base = local.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let mut create = git_command(&local.0);
    create
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(["push", "--"])
        .arg(&bare.0)
        .arg("HEAD:refs/heads/main");
    write::execute(create, None).unwrap();
    local.git(&["commit", "--allow-empty", "-m", "已核对"]);
    let tip = local.git(&["rev-parse", "HEAD"]).trim().to_owned();
    (local, bare, base, tip)
}

/// 只把裸仓绝对路径通过进程级配置传入。预检闭包可模拟传输准备期间的本机变化。
fn send(
    local: &Fixture,
    bare: &Fixture,
    head: &str,
    previous: &str,
    destination: &str,
    check: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let key = uuid::Uuid::new_v4().to_string();
    let task = Task::register(Kind::Push, "test", &key).unwrap();
    Update {
        root: &local.0,
        remote: "east",
        destination,
        head,
        previous: Some(previous),
        protocol: "file",
        settings: &[("remote.east.url".into(), bare.0.display().to_string())],
    }
    .send(&task, check)
}

/// 外部客户端后来创建的提交、标签及 push 配置不能混入已组装的命令。
#[test]
fn checked_commit_is_the_only_object_ref_sent_to_selected_branch() {
    let (local, bare, base, head) = fixture();
    local.git(&["tag", "-a", "extra", "-m", "额外标记"]);
    local.git(&["config", "push.followTags", "true"]);
    local.git(&["config", "remote.east.mirror", "true"]);
    send(&local, &bare, &head, &base, "refs/heads/main", || {
        local.git(&["commit", "--allow-empty", "-m", "后来的提交"]);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        bare.git(&["show-ref"]).trim(),
        format!("{head} refs/heads/main")
    );
    assert_ne!(local.git(&["rev-parse", "HEAD"]).trim(), head);
}

/// 服务端删除了目标，普通推送也不能顺手创建分支。远端仍为祖先但旧值不符时同样拒绝。
#[test]
fn missing_branch_or_stale_ancestor_is_never_implicitly_updated() {
    let (local, bare, base, head) = fixture();
    let before = bare.git(&["show-ref"]);
    for (destination, old) in [
        ("refs/heads/new", &base),
        ("refs/heads/main", &"a".repeat(base.len())),
    ] {
        let error = send(&local, &bare, &head, old, destination, || Ok(())).unwrap_err();
        assert!(error.contains("获取"), "{error}");
        assert!(!error.contains(&bare.0.display().to_string()));
        assert_eq!(bare.git(&["show-ref"]), before);
    }
}

/// 接收端可以在最后一刻拒绝写入，分支保护原因按固定文案提示，不能将钩子原文传给页面。
#[test]
fn receive_hook_rejection_is_classified_without_leaking_diagnostics() {
    let (local, bare, base, head) = fixture();
    let hook = bare.0.join("hooks/pre-receive");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\necho private-marker >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let error = send(&local, &bare, &head, &base, "refs/heads/main", || Ok(())).unwrap_err();
    assert!(
        error.contains("分支保护") && !error.contains("private-marker"),
        "{error}"
    );
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
}

/// 存在推送钩子、签名或附加选项时保持只读，不能绕过本地检查。
#[test]
fn hook_and_signing_requirements_are_respected_without_running_hooks() {
    let local = writable_fixture();
    push_wire::check_policy(&local.0).unwrap();
    for (key, value) in [
        ("hook.custom.event", "pre-push"),
        ("push.gpgSign", "if-asked"),
        ("push.pushOption", "private"),
    ] {
        local.git(&["config", key, value]);
        assert!(push_wire::check_policy(&local.0).is_err());
        local.git(&["config", "--unset", key]);
    }
    fs::write(
        local.0.join(".git/fixture-hooks/pre-push"),
        "#!/bin/sh\ntouch unexpected\n",
    )
    .unwrap();
    assert!(push_wire::check_policy(&local.0).is_err());
    assert!(!local.0.join("unexpected").exists());
}

/// 最后一步引用核对失败时，传输命令本身不得启动。
#[test]
fn failed_final_check_cannot_contact_remote() {
    let (local, bare, base, head) = fixture();
    assert_eq!(
        send(&local, &bare, &head, &base, "refs/heads/main", || Err(
            "已过期".into()
        )),
        Err("已过期".into())
    );
    assert_eq!(bare.git(&["rev-parse", "main"]).trim(), base);
}
