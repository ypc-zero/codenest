//! 在独立的临时仓库中验证真实 Git 配置、身份和文件锁，不改进程环境或用户配置。

use super::*;
use std::{process::Command, sync::Barrier, thread};

/// 测试身份查询和样本 Git 命令都只使用临时目录内的两份模拟上级配置。
/// 每个子进程单独指定来源，允许不同仓库并行测试，避免污染其他测试线程。
pub(super) fn isolate_sources(cmd: &mut Command, common: &Path) {
    cmd.env("GIT_CONFIG_SYSTEM", common.join("fixture-system"))
        .env("GIT_CONFIG_GLOBAL", common.join("fixture-global"));
}

/// 一个独立的临时工作树。关联工作树和模拟配置也只在其唯一目录中创建。
struct Fixture(PathBuf);

impl Fixture {
    /// 路径包含中文和空格，初始仓库没有任何提交或默认测试身份。
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("codenest-身份 {}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.git(&["init", "-b", "main"]);
        fixture
    }

    /// 使用 Git 原生读写命令建立或验证样本，禁止读取真实用户和系统的身份、签名与钩子。
    fn git(&self, args: &[&str]) -> String {
        let mut cmd = git_command(&self.0);
        isolate_sources(&mut cmd, &self.0.join(".git"));
        let output = cmd
            .args(["-c", "commit.gpgSign=false", "-c", "core.autocrlf=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "样本命令失败 {args:?}：{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    /// 获取主工作树公共配置的完整字节，失败场景下连注释和空白也不能改变。
    fn config(&self) -> Vec<u8> {
        fs::read(self.0.join(".git/config")).unwrap()
    }

    /// 预置仓库级身份，便于比较失败前后值或创建关联工作树所需的首次提交。
    fn local_identity(&self) {
        self.git(&["config", "--local", "user.name", "样本用户"]);
        self.git(&["config", "--local", "user.email", "old@example.invalid"]);
    }
}

impl Drop for Fixture {
    /// 仅清理本样本创建的、位于系统临时目录下一层并带有专属前缀的目录。
    fn drop(&mut self) {
        if self.0.parent() == Some(std::env::temp_dir().as_path())
            && self
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("codenest-身份 ")
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// 首次提交前从子目录读写，暂存区变动不使身份版本失效，保存也不会改变 HEAD、索引和工作文件。
#[test]
fn unborn_subdirectory_and_real_commit_use_the_saved_identity() {
    let repo = Fixture::new();
    let sub = repo.0.join("子 项目");
    fs::create_dir(&sub).unwrap();
    let initial = read(&sub).unwrap();
    assert_eq!(
        serde_json::to_value(&initial).unwrap(),
        serde_json::json!({
            "root": repo.git(&["rev-parse", "--show-toplevel"]).trim_end(),
            "name": "", "email": "", "nameScope": "none", "emailScope": "none",
            "token": initial.token, "warning": null
        })
    );
    fs::write(sub.join("file"), "暂存版本").unwrap();
    repo.git(&["add", "--", "子 项目/file"]);
    fs::write(sub.join("file"), "工作版本").unwrap();
    let head = fs::read(repo.0.join(".git/HEAD")).unwrap();
    let index = fs::read(repo.0.join(".git/index")).unwrap();
    let saved = save(&sub, &initial.token, "陈 小明", "demo+1@example.invalid").unwrap();
    assert_ne!(initial.token, saved.token);
    assert_eq!(saved.token, read(&repo.0).unwrap().token);
    assert_eq!(saved.name_scope, "local");
    assert_eq!(saved.email_scope, "local");
    assert!(saved.warning.is_none());
    assert_eq!(head, fs::read(repo.0.join(".git/HEAD")).unwrap());
    assert_eq!(index, fs::read(repo.0.join(".git/index")).unwrap());
    assert_eq!(fs::read_to_string(sub.join("file")).unwrap(), "工作版本");
    repo.git(&["commit", "-m", "首次提交"]);
    assert_eq!(
        repo.git(&["log", "-1", "--format=%an|%ae|%cn|%ce"])
            .trim_end(),
        "陈 小明|demo+1@example.invalid|陈 小明|demo+1@example.invalid"
    );
}

/// 真实 Git 的命令行覆盖与多行旧值仍应完整解析。仅在此子进程传入 -c，不修改任何磁盘配置。
#[test]
fn command_scope_and_multiline_values_keep_their_record_boundaries() {
    let repo = Fixture::new();
    repo.local_identity();
    let records = repo.git(&[
        "-c",
        "user.name=第一行\n第二行=姓名",
        "config",
        "--includes",
        "--null",
        "--show-scope",
        "--get-regexp",
        IDENTITY_KEYS,
    ]);
    let view = Identity::parse(&repo.0, "test".into(), records.as_bytes()).unwrap();
    assert_eq!(view.name_scope, "command");
    assert_eq!(view.name, "第一行\n第二行=姓名");
    assert_eq!(view.email_scope, "local");
    assert_eq!(view.email, "old@example.invalid");
    assert!(view.author.is_none() && view.committer.is_none());
    assert!(view.warning.unwrap().contains("command"));
}

/// 分层来源分别展示。两个本地多值键后接条件包含时，新值必须最终生效且不能回写任何被包含文件。
#[test]
fn mixed_scopes_includes_duplicates_and_quoted_values_round_trip() {
    let repo = Fixture::new();
    let common = repo.0.join(".git");
    let system = "[user]\n\tname = 系统\n\temail = system@example.invalid\n";
    let global = "[user]\n\tname = 全局\n";
    let included = "[user]\n\tname = 包含\n\temail = included@example.invalid\n";
    fs::write(common.join("fixture-system"), system).unwrap();
    fs::write(common.join("fixture-global"), global).unwrap();
    let inherited = read(&repo.0).unwrap();
    assert_eq!(inherited.name_scope, "global");
    assert_eq!(inherited.name, "全局");
    assert_eq!(inherited.email_scope, "system");
    assert_eq!(inherited.email, "system@example.invalid");

    repo.local_identity();
    repo.git(&["config", "--add", "user.name", "重复"]);
    repo.git(&["config", "--add", "user.email", "second@example.invalid"]);
    repo.git(&["config", "user.signingKey", "keep-me"]);
    fs::write(common.join("included"), included).unwrap();
    repo.git(&["config", "includeIf.onbranch:main.path", "included"]);
    let current = read(&repo.0).unwrap();
    assert_eq!(current.name, "包含");
    assert_eq!(current.name_scope, "local");
    assert_eq!(current.email, "included@example.invalid");
    let name = "-张 \"示例\" #1 ; A\\B";
    let saved = save(&repo.0, &current.token, name, "new@local").unwrap();
    assert_eq!(saved.name, name);
    assert_eq!(saved.email, "new@local");
    assert_eq!(
        repo.git(&[
            "config",
            "--local",
            "--no-includes",
            "--get-all",
            "user.name"
        ]),
        format!("{name}\n")
    );
    assert_eq!(
        repo.git(&[
            "config",
            "--local",
            "--no-includes",
            "--get-all",
            "user.email"
        ]),
        "new@local\n"
    );
    assert_eq!(repo.git(&["config", "user.signingKey"]), "keep-me\n");
    assert_eq!(
        repo.git(&["config", "includeIf.onbranch:main.path"]),
        "included\n"
    );
    for (file, original) in [
        ("fixture-system", system),
        ("fixture-global", global),
        ("included", included),
    ] {
        assert_eq!(fs::read_to_string(common.join(file)).unwrap(), original);
    }
}

/// 文件末尾没有换行时保留最后一项，后续更新不累积多余空行，也不触发、禁用或覆盖提交钩子。
#[test]
fn repeated_updates_preserve_unterminated_config_and_commit_hooks() {
    let repo = Fixture::new();
    let hooks = repo.0.join(".git/fixture-hooks");
    fs::create_dir(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    let marker = repo.0.join(".git/hook-fired");
    fs::write(&hook, "#!/bin/sh\n: > .git/hook-fired\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    repo.git(&["config", "core.hooksPath", ".git/fixture-hooks"]);
    let mut original = repo.config();
    original.extend_from_slice("# 保留注释\n[other]\n\tkey = 最后一行".as_bytes());
    fs::write(repo.0.join(".git/config"), &original).unwrap();
    let initial = read(&repo.0).unwrap();
    let first = save(&repo.0, &initial.token, "甲", "one@local").unwrap();
    let before = repo.config();
    assert!(before.starts_with(&original));
    save(&repo.0, &first.token, "乙", "two@local").unwrap();
    let after = repo.config();
    assert!(after.starts_with(&original));
    assert_eq!(after.len(), before.len());
    assert_eq!(repo.git(&["config", "other.key"]), "最后一行\n");
    assert!(!marker.exists());
    repo.git(&["commit", "--allow-empty", "-m", "运行原钩子"]);
    assert!(marker.is_file());
}

/// 复核完成后即使外部工具立即改变配置，当前子进程仍使用用户看到的作者和提交者。
#[test]
fn commit_binds_each_confirmed_role_until_the_child_process_finishes() {
    let repo = Fixture::new();
    repo.local_identity();
    repo.git(&["config", "author.name", "确认作者"]);
    repo.git(&["config", "committer.email", "confirmed@example.invalid"]);
    let view = read(&repo.0).unwrap();
    let mut cmd = git_command(&repo.0);
    isolate_sources(&mut cmd, &repo.0.join(".git"));
    cmd.args(["commit", "--allow-empty", "-m", "核对两种身份"]);
    bind_commit(&repo.0, &view.token, &mut cmd).unwrap();
    repo.git(&["config", "author.name", "之后的作者"]);
    repo.git(&["config", "user.email", "after@example.invalid"]);
    repo.git(&["config", "committer.email", "after@example.invalid"]);
    run(cmd, PREVIEW_LIMIT).unwrap().checked().unwrap();
    assert_eq!(
        repo.git(&["log", "-1", "--format=%an|%ae|%cn|%ce"])
            .trim_end(),
        "确认作者|old@example.invalid|样本用户|confirmed@example.invalid"
    );
}

/// 角色专属配置可以来自全局或本地。即使某一项恰好与用户输入相同，也不能承诺以后使用仓库身份。
#[test]
fn role_overrides_warn_and_refuse_to_change_the_repository() {
    let repo = Fixture::new();
    repo.local_identity();
    fs::write(
        repo.0.join(".git/fixture-global"),
        "[author]\n\tname = 全局作者\n",
    )
    .unwrap();
    repo.git(&["config", "committer.email", "committer@example.invalid"]);
    let config = repo.config();
    let view = read(&repo.0).unwrap();
    assert_eq!(view.name, "样本用户");
    assert_eq!(view.email, "old@example.invalid");
    let author = view.author.as_ref().unwrap();
    assert_eq!(author.name, "全局作者");
    assert_eq!(author.name_scope, "global");
    assert_eq!(author.email, "old@example.invalid");
    let committer = view.committer.as_ref().unwrap();
    assert_eq!(committer.name, "样本用户");
    assert_eq!(committer.email, "committer@example.invalid");
    assert_eq!(committer.email_scope, "local");
    let warning = view.warning.unwrap();
    assert!(warning.contains("author.name"));
    assert!(warning.contains("committer.email"));
    assert_eq!(
        save(&repo.0, &view.token, "新", "new@local").unwrap_err(),
        warning
    );
    assert_eq!(repo.config(), config);
    assert!(!repo.0.join(".git/config.lock").exists());
}

/// 同一路径下项目变成独立仓库、配置的其他键变化或包含文件被编辑时，旧界面必须先刷新。
#[test]
fn stale_token_cannot_write_another_repository_or_configuration_version() {
    let repo = Fixture::new();
    let sub = repo.0.join("原子目录");
    fs::create_dir(&sub).unwrap();
    let initial = read(&sub).unwrap();
    repo.git(&["config", "test.unrelated", "保留"]);
    let changed = repo.config();
    assert_eq!(
        save(&sub, &initial.token, "新", "new@local").unwrap_err(),
        CHANGED
    );
    assert_eq!(repo.config(), changed);

    let included = repo.0.join(".git/identity.inc");
    repo.git(&["config", "include.path", "identity.inc"]);
    fs::write(&included, "[user]\n\tname = 版本一\n").unwrap();
    let first = read(&sub).unwrap();
    fs::write(&included, "[user]\n\tname = 版本二\n").unwrap();
    let parent = repo.config();
    assert_eq!(
        save(&sub, &first.token, "新", "new@local").unwrap_err(),
        CHANGED
    );
    let second = read(&sub).unwrap();
    assert_eq!(second.name, "版本二");
    repo.git(&["-C", sub.to_str().unwrap(), "init", "-b", "other"]);
    let nested = fs::read(sub.join(".git/config")).unwrap();
    assert_eq!(
        save(&sub, &second.token, "新", "new@local").unwrap_err(),
        CHANGED
    );
    assert_eq!(repo.config(), parent);
    assert_eq!(fs::read(sub.join(".git/config")).unwrap(), nested);
}

/// 关联工作树使用公共配置，不能复用另一工作树的版本。工作树专属身份有更高优先级时拒绝保存。
#[test]
fn linked_worktrees_share_config_and_guard_but_keep_distinct_tokens() {
    let repo = Fixture::new();
    repo.local_identity();
    repo.git(&["commit", "--allow-empty", "-m", "初始"]);
    let linked = repo.0.join("关联 工作树");
    let path = linked.to_str().unwrap();
    repo.git(&["worktree", "add", "-b", "linked", path, "main"]);
    let main = read(&repo.0).unwrap();
    let view = read(&linked).unwrap();
    assert_ne!(main.root, view.root);
    assert_ne!(main.token, view.token);
    assert_eq!(
        save(&linked, &main.token, "新", "new@local").unwrap_err(),
        CHANGED
    );

    let location = Location::discover(&linked).unwrap();
    {
        // 关联工作树提交或运行钩子期间，主工作树不应改变身份。普通索引写入间仍独立。
        let _linked = WriteGuard::worktree(&location.git_dir).unwrap();
        let main_guard = WriteGuard::worktree(&location.common).unwrap();
        drop(main_guard);
        let result = save(&repo.0, &main.token, "新", "new@local").unwrap_err();
        assert!(result.contains("其他 Git 写入"), "{result}");
    }
    {
        // 反向检查：保存身份持锁时，主工作树和关联工作树的提交都不能启动。
        let _saving = WriteGuard::repository(&location.common).unwrap();
        assert!(WriteGuard::worktree(&location.git_dir).is_err());
        assert!(WriteGuard::worktree(&location.common).is_err());
    }
    let saved = save(&linked, &view.token, "关联用户", "linked@local").unwrap();
    assert_eq!(saved.name_scope, "local");
    assert_eq!(read(&repo.0).unwrap().name, "关联用户");
    assert_eq!(
        repo.git(&["config", "--local", "user.email"]),
        "linked@local\n"
    );
    assert!(!location.git_dir.join("config").exists());

    repo.git(&["config", "extensions.worktreeConfig", "true"]);
    repo.git(&[
        "-C",
        path,
        "config",
        "--worktree",
        "user.email",
        "override@local",
    ]);
    let shared = repo.config();
    let special = fs::read(location.git_dir.join("config.worktree")).unwrap();
    let blocked = read(&linked).unwrap();
    assert_eq!(blocked.name_scope, "local");
    assert_eq!(blocked.email_scope, "worktree");
    assert_eq!(blocked.email, "override@local");
    let warning = blocked.warning.unwrap();
    assert!(warning.contains("worktree") && warning.contains("user.email"));
    assert_eq!(
        save(&linked, &blocked.token, "新", "new@local").unwrap_err(),
        warning
    );
    assert_eq!(repo.config(), shared);
    assert_eq!(
        fs::read(location.git_dir.join("config.worktree")).unwrap(),
        special
    );
    assert!(read(&repo.0).unwrap().warning.is_none());
}

/// 输入无效、外部锁存在或草稿编辑中途失败时，原配置及其他客户端已经持有的锁都保持原样。
#[test]
fn invalid_values_and_foreign_locks_never_leave_half_an_identity() {
    let repo = Fixture::new();
    repo.local_identity();
    let config = repo.config();
    let token = read(&repo.0).unwrap().token;
    let lock = repo.0.join(".git/config.lock");
    for (name, email) in [
        ("   ", "a@b"),
        ("新\n[core]", "a@b"),
        ("新\0姓名", "a@b"),
        ("<新>", "a@b"),
        ("新", "no-at"),
        ("新", "a@"),
        ("新", "a b@local"),
        ("新", "a@b\n"),
    ] {
        assert!(save(&repo.0, &token, name, email).is_err());
        assert_eq!(repo.config(), config);
        assert!(!lock.exists());
    }
    fs::write(&lock, "外部锁").unwrap();
    let error = save(&repo.0, &token, "新", "new@local").unwrap_err();
    assert!(error.contains("config.lock"), "{error}");
    assert_eq!(fs::read_to_string(&lock).unwrap(), "外部锁");
    fs::remove_file(&lock).unwrap();

    // 让真实 Git 在改完草稿的第一项后，因其自身的锁已存在而无法修改第二项。
    let second_lock = repo.0.join(".git/config.lock.lock");
    {
        let location = Location::discover(&repo.0).unwrap();
        let edit = ConfigLock::begin(&location, &location.snapshot().unwrap()).unwrap();
        edit.remove_direct(&repo.0, "user.name").unwrap();
        fs::write(&second_lock, "其他进程").unwrap();
        assert!(edit.remove_direct(&repo.0, "user.email").is_err());
    }
    assert!(!lock.exists());
    assert_eq!(fs::read_to_string(second_lock).unwrap(), "其他进程");
    assert_eq!(repo.config(), config);
}

/// 两次并发保存使用同一快照时至多一个请求成功，落盘姓名和邮箱必须完整属于同一请求。
#[test]
fn concurrent_saves_install_exactly_one_complete_pair() {
    let repo = Fixture::new();
    repo.local_identity();
    let token = read(&repo.0).unwrap().token;
    let ready = Barrier::new(2);
    let results = thread::scope(|scope| {
        let first = scope.spawn(|| {
            ready.wait();
            save(&repo.0, &token, "用户甲", "one@local")
        });
        ready.wait();
        let second = save(&repo.0, &token, "用户乙", "two@local");
        [first.join().unwrap(), second]
    });
    assert_eq!(
        results.iter().filter(|item| item.is_ok()).count(),
        1,
        "{results:?}"
    );
    let saved = results.into_iter().find_map(Result::ok).unwrap();
    let actual = read(&repo.0).unwrap();
    assert_eq!(saved.token, actual.token);
    assert!(matches!(
        (actual.name.as_str(), actual.email.as_str()),
        ("用户甲", "one@local") | ("用户乙", "two@local")
    ));
    assert!(!repo.0.join(".git/config.lock").exists());
}

/// Windows 查看器允许读取但禁止替换真实配置时，最终安装失败，保留完整原文件并释放自己的锁。
#[cfg(windows)]
#[test]
fn denied_atomic_replace_preserves_both_values_and_allows_retry() {
    use std::os::windows::fs::OpenOptionsExt;

    let repo = Fixture::new();
    repo.local_identity();
    let config = repo.config();
    let token = read(&repo.0).unwrap().token;
    let viewer = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(repo.0.join(".git/config"))
        .unwrap();
    let error = save(&repo.0, &token, "新", "new@local").unwrap_err();
    assert!(error.contains("原配置已保留"), "{error}");
    assert_eq!(repo.config(), config);
    assert!(!repo.0.join(".git/config.lock").exists());
    drop(viewer);
    assert_eq!(
        save(&repo.0, &token, "新", "new@local").unwrap().email,
        "new@local"
    );
}
