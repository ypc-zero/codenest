//! 用独立的临时工作树验证首次发布和关联已有分支的本地配置。跟踪引用由样本直接构造，无网络传输。

use super::*;
use crate::git::write::WriteGuard;
use std::{path::PathBuf, process::Command, sync::Barrier, thread};
use tempfile::TempDir;

/// 将测试进程的系统及全局来源都指向该仓库私有的模拟文件，避免修改进程环境或用户配置。
pub(super) fn isolate_sources(cmd: &mut Command, common: &Path) {
    cmd.env("GIT_CONFIG_SYSTEM", common.join("fixture-system"))
        .env("GIT_CONFIG_GLOBAL", common.join("fixture-global"));
}

/// 所有样本命令均继承应用的离线环境，额外固定样本身份、关闭签名和外部钩子。
fn git(root: &Path, common: &Path, args: &[&str]) -> String {
    let mut cmd = git_command(root);
    isolate_sources(&mut cmd, common);
    let output = cmd
        .args([
            "-c",
            "user.name=测试作者",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/empty-hooks",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "样本命令失败：{args:?}，{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

/// 每个用例拥有独立目录、公共配置与本地提交，不依赖其他测试创建或清理资源。
struct Fixture {
    /// 持有临时目录直至用例结束，自动清理主工作树和其中的关联工作树。
    _dir: TempDir,
    /// Git 识别的主工作树根，覆盖含空格和中文的路径。
    root: PathBuf,
    /// 主工作树和关联工作树共享的 Git 管理目录。
    common: PathBuf,
    /// 首个本地提交的完整对象名。
    head: String,
}

impl Fixture {
    /// 常规样本使用完整的 SHA-1 提交标识，独立于本机默认对象格式。
    fn new() -> Self {
        Self::with_format("sha1")
    }

    /// 使用指定对象格式建立离线样本，仅设置远端名称和标准提取映射，不运行推送或获取。
    fn with_format(format: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("codenest-首次发布 ")
            .tempdir()
            .unwrap();
        let common = dir.path().join(".git");
        let command = |args: &[&str]| git(dir.path(), &common, args);
        command(&[
            "init",
            "--template=",
            &format!("--object-format={format}"),
            "-b",
            "main",
        ]);
        command(&["commit", "--allow-empty", "-m", "本地初始提交"]);
        command(&["remote", "add", "origin", "./仅用于名称映射"]);
        let root = PathBuf::from(command(&["rev-parse", "--show-toplevel"]));
        let head = command(&["rev-parse", "HEAD"]);
        Self {
            _dir: dir,
            root,
            common,
            head,
        }
    }

    /// 在当前样本运行真实 Git 读取或构造测试状态。
    fn git(&self, args: &[&str]) -> String {
        git(&self.root, &self.common, args)
    }

    /// 完整读取公共配置的原始字节，核对失败路径以及无关项的保留情况。
    fn config(&self) -> Vec<u8> {
        fs::read(self.common.join("config")).unwrap()
    }

    /// 模拟上层发布流程已经创建对应的本地直接引用，不创建任何真实业务引用。
    fn track(&self, branch: &str) {
        self.git(&[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            &self.head,
        ]);
    }

    /// 按样本主分支固定参数预览，返回随后的确认版本。
    fn inspect(&self) -> Result<String, String> {
        inspect(&self.root, "main", "origin", &self.head)
    }

    /// 使用调用方传回的版本完成主分支的本地上游设置。
    fn install(&self, token: &str) -> Result<(), String> {
        install(&self.root, "main", "origin", &self.head, token)
    }

    /// 固定本地分支和远端，只传入上层已确认的远端分支短名、预期目标提交和配置令牌。
    fn associate(
        &self,
        remote_branch: &str,
        target: &str,
        token: &str,
    ) -> Result<Option<String>, String> {
        install_existing(
            &self.root,
            "main",
            "origin",
            &self.head,
            remote_branch,
            target,
            token,
        )
    }
}

/// 锁文件已原子落盘后另一客户端更改配置或移走目标，只报告需刷新核对，保留他人的修改。
#[test]
fn existing_upstream_reports_post_install_changes_as_warnings() {
    let repo = Fixture::new();
    repo.track("stable");
    let token = repo.inspect().unwrap();
    let _guard = WriteGuard::repository(&repo.common).unwrap();
    assert_eq!(repo.associate("stable", &repo.head, &token), Ok(None));
    let location = Location::discover(&repo.root).unwrap();
    let reference = "refs/remotes/origin/stable";
    let pair = "branch.main.remote\norigin\0branch.main.merge\nrefs/heads/stable\0";
    let check = || {
        saved_warning(
            &location,
            "main",
            &repo.head,
            Some((reference, &repo.head)),
            pair,
        )
    };
    assert!(check().is_none());
    repo.git(&["update-ref", "-d", reference]);
    assert!(check().unwrap().contains("已写入"));
    assert!(repo.git(&["for-each-ref", reference]).is_empty());
    repo.track("stable");
    repo.git(&["config", "branch.main.merge", "refs/heads/other"]);
    let concurrent = repo.config();
    assert!(check().unwrap().contains("已写入"));
    assert_eq!(repo.config(), concurrent);
    assert!(!repo.common.join("config.lock").exists());
}

/// 两端短名和提交均不同。重打包后按完整引用核对，保留无关配置、原始字节以及工作树全部现场。
#[test]
fn existing_upstream_uses_the_selected_remote_branch_and_its_own_commit() {
    let repo = Fixture::new();
    let branch = "研发/本地";
    let remote = "团队/上游";
    // 中间段 HEAD 是普通目录，不能与远端根下的默认分支别名混淆。
    let upstream = "发布/HEAD/版本.2#甲;内测";
    let reference = format!("refs/remotes/{remote}/{upstream}");
    repo.git(&["branch", "-m", branch]);
    repo.git(&["remote", "add", remote, "./仅用于关联"]);
    repo.git(&["update-ref", &reference, &repo.head]);
    repo.git(&["commit", "--allow-empty", "-m", "本地后续提交"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    assert_ne!(head, repo.head);
    repo.git(&["config", &format!("branch.{branch}.pushRemote"), "origin"]);
    repo.git(&["pack-refs", "--all"]);
    let mut original = repo.config();
    original.extend_from_slice(b"# keep \xff\r\n[other]\r\n\tkey = original");
    fs::write(repo.common.join("config"), &original).unwrap();
    let file = repo.root.join("本地修改.txt");
    fs::write(&file, "已暂存").unwrap();
    repo.git(&["add", "--", "本地修改.txt"]);
    fs::write(&file, "未暂存").unwrap();
    let refs = repo.git(&["show-ref", "--head"]);
    let index = fs::read(repo.common.join("index")).unwrap();
    let token = inspect(&repo.root, branch, remote, &head).unwrap();
    let _guard = WriteGuard::repository(&repo.common).unwrap();
    let warning = install_existing(
        &repo.root, branch, remote, &head, upstream, &repo.head, &token,
    )
    .unwrap();
    assert!(warning.is_none());

    assert_eq!(
        repo.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        reference
    );
    assert_eq!(repo.git(&["rev-parse", "@{upstream}"]), repo.head);
    assert_eq!(
        repo.git(&["config", "--get-all", &format!("branch.{branch}.remote")]),
        remote
    );
    assert_eq!(
        repo.git(&["config", "--get-all", &format!("branch.{branch}.merge")]),
        format!("refs/heads/{upstream}")
    );
    assert!(repo.config().starts_with(&original));
    assert_eq!(repo.git(&["show-ref", "--head"]), refs);
    assert_eq!(fs::read(repo.common.join("index")).unwrap(), index);
    assert_eq!(fs::read_to_string(file).unwrap(), "未暂存");
    assert!(!repo.common.join("config.lock").exists());
}

/// SHA-256 目标移动不改变配置令牌。旧目标、截断到 40 位的标识和首次发布入口均不能误用新位置。
#[test]
fn existing_upstream_rechecks_the_full_target_even_for_the_same_branch_name() {
    let repo = Fixture::with_format("sha256");
    repo.track("main");
    let token = repo.inspect().unwrap();
    let original = repo.config();
    let target = repo.git(&["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "远端提交"]);
    repo.git(&["update-ref", "refs/remotes/origin/main", &target]);
    assert_eq!(repo.inspect().unwrap(), token);
    assert!(repo.install(&token).is_err());
    for wrong in [&repo.head[..], &target[..40], &target[..12], "HEAD", ""] {
        assert!(repo.associate("main", wrong, &token).is_err());
    }
    assert_eq!(repo.config(), original);
    assert!(!repo.common.join("config.lock").exists());
    assert_eq!(repo.associate("main", &target, &token), Ok(None));
    assert_eq!(repo.git(&["rev-parse", "@{upstream}"]), target);
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), repo.head);
}

/// 即使同名本地分支和别的远端存在，所选远端仍须有独立、精确且直接指向提交的跟踪引用。
#[test]
fn existing_upstream_rejects_missing_indirect_or_non_commit_refs() {
    let repo = Fixture::new();
    let original = repo.config();
    let token = repo.inspect().unwrap();
    let reference = "refs/remotes/origin/release";
    repo.git(&["update-ref", "refs/heads/release", &repo.head]);
    repo.git(&["update-ref", "refs/remotes/other/release", &repo.head]);
    repo.track("release/child");
    assert!(repo.associate("release", &repo.head, &token).is_err());
    repo.git(&["update-ref", "-d", "refs/remotes/origin/release/child"]);
    repo.git(&["symbolic-ref", reference, "refs/heads/release"]);
    assert!(repo.associate("release", &repo.head, &token).is_err());
    assert_eq!(repo.git(&["symbolic-ref", reference]), "refs/heads/release");
    let tree = repo.git(&["rev-parse", "HEAD^{tree}"]);
    repo.git(&["update-ref", "--no-deref", reference, &tree]);
    assert!(repo.associate("release", &tree, &token).is_err());
    repo.track("release");
    repo.git(&["symbolic-ref", "refs/heads/main", "refs/heads/release"]);
    assert!(repo.associate("release", &repo.head, &token).is_err());
    assert_eq!(repo.config(), original);
    assert!(!repo.common.join("config.lock").exists());
}

/// 直接存在的 HEAD、伪装完整引用或选项也不能作为短名，控制字符和动态展开语法不得进入配置。
#[test]
fn existing_upstream_rejects_reserved_and_injected_short_names() {
    let repo = Fixture::new();
    let original = repo.config();
    let token = repo.inspect().unwrap();
    for name in ["HEAD", "refs/heads/main", "--option", "@", &repo.head] {
        repo.track(name);
        assert!(repo.associate(name, &repo.head, &token).is_err(), "{name}");
    }
    repo.git(&["update-ref", "-d", "refs/remotes/origin/HEAD"]);
    repo.track("hEaD/子分支");
    for name in ["hEaD/子分支", "", "@{-1}", "../main", "x\n[core]", "a\0b"] {
        assert!(repo.associate(name, &repo.head, &token).is_err(), "{name}");
    }
    assert_eq!(repo.config(), original);
    assert!(!repo.common.join("config.lock").exists());
}

/// 异名分支可指向同一提交。预览后出现的外部合并目标即使值相同也不能覆盖，撤去冲突后才能关联。
#[test]
fn existing_upstream_respects_late_settings_even_when_the_tips_match() {
    let repo = Fixture::new();
    repo.track("stable");
    let original = repo.config();
    let token = repo.inspect().unwrap();
    let external = repo.common.join("fixture-global");
    let entry = b"[branch \"main\"]\n\tmerge = refs/heads/stable\n";
    fs::write(&external, entry).unwrap();
    assert_eq!(
        repo.associate("stable", &repo.head, &token).unwrap_err(),
        CONFLICT
    );
    assert_eq!(repo.config(), original);
    assert_eq!(fs::read(&external).unwrap(), entry);
    assert!(!repo.common.join("config.lock").exists());
    fs::remove_file(external).unwrap();
    assert_eq!(repo.associate("stable", &repo.head, &token), Ok(None));
    assert_eq!(
        repo.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        "refs/remotes/origin/stable"
    );
}

/// 预览先于跟踪引用创建。安装时上层仓库互斥仍有效，两项配置同时生效，引用、HEAD 与索引均不变。
#[test]
fn preview_is_read_only_and_install_reuses_the_callers_guard() {
    let repo = Fixture::new();
    let original = repo.config();
    let index = fs::read(repo.common.join("index")).unwrap();
    let head = fs::read(repo.common.join("HEAD")).unwrap();
    let token = repo.inspect().unwrap();
    assert_eq!(token, repo.inspect().unwrap());
    assert!(!token.contains(&repo.head));
    assert_eq!(repo.config(), original);
    assert!(!repo.common.join("config.lock").exists());
    assert!(!repo.common.join("refs/remotes/origin/main").exists());
    assert!(repo.install(&token).is_err());
    assert_eq!(repo.config(), original);
    let _guard = WriteGuard::repository(&repo.common).unwrap();
    repo.track("main");
    assert_eq!(token, repo.inspect().unwrap());
    let refs = repo.git(&["show-ref"]);
    repo.install(&token).unwrap();
    assert_eq!(
        repo.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        "refs/remotes/origin/main"
    );
    assert_eq!(
        repo.git(&["config", "--get-all", "branch.main.remote"]),
        "origin"
    );
    assert_eq!(
        repo.git(&["config", "--get-all", "branch.main.merge"]),
        "refs/heads/main"
    );
    assert!(repo.config().starts_with(&original));
    assert_eq!(fs::read(repo.common.join("index")).unwrap(), index);
    assert_eq!(fs::read(repo.common.join("HEAD")).unwrap(), head);
    assert_eq!(repo.git(&["show-ref"]), refs);
    assert!(!repo.common.join("config.lock").exists());
    assert!(repo.inspect().is_err());
    assert!(repo.install(&token).is_err());
}

/// 同一确认并发调用时只允许一个完整事务获胜，失败方不清理获胜方的锁。
#[test]
fn concurrent_install_only_adds_one_pair() {
    let repo = Fixture::new();
    let token = repo.inspect().unwrap();
    repo.track("main");
    let barrier = Barrier::new(2);
    let results = thread::scope(|scope| {
        let first = scope.spawn(|| {
            barrier.wait();
            repo.install(&token)
        });
        barrier.wait();
        let second = repo.install(&token);
        [first.join().unwrap(), second]
    });
    assert_eq!(
        results.iter().filter(|item| item.is_ok()).count(),
        1,
        "{results:?}"
    );
    assert_eq!(
        repo.git(&["config", "--get-all", "branch.main.remote"]),
        "origin"
    );
    assert_eq!(
        repo.git(&["config", "--get-all", "branch.main.merge"]),
        "refs/heads/main"
    );
    assert!(!repo.common.join("config.lock").exists());
}

/// 中文层级分支名含有配置语法中的注释符。原件末行没有换行，另有非 UTF-8 内容和条件包含。
#[test]
fn quoted_branch_and_packed_refs_preserve_original_bytes_and_includes() {
    let repo = Fixture::new();
    let branch = "功能/版本.1#甲;内测";
    repo.git(&["branch", "-m", branch]);
    let included = repo.common.join("branch.inc");
    let inherited = format!("[branch \"{branch}\"]\n\tpushRemote = 保留\n");
    fs::write(&included, &inherited).unwrap();
    repo.git(&[
        "config",
        &format!("includeIf.onbranch:{branch}.path"),
        "branch.inc",
    ]);
    let mut raw = repo.config();
    raw.extend_from_slice(b"# comment \xff\r\n[other]\r\n\tkey = original");
    fs::write(repo.common.join("config"), &raw).unwrap();
    let token = inspect(&repo.root, branch, "origin", &repo.head).unwrap();
    repo.track(branch);
    repo.git(&["pack-refs", "--all"]);
    install(&repo.root, branch, "origin", &repo.head, &token).unwrap();
    assert!(repo.config().starts_with(&raw));
    assert_eq!(fs::read_to_string(&included).unwrap(), inherited);
    assert_eq!(repo.git(&["config", "other.key"]), "original");
    assert_eq!(
        repo.git(&["config", &format!("branch.{branch}.pushRemote")]),
        "保留"
    );
    assert_eq!(
        repo.git(&["config", &format!("branch.{branch}.merge")]),
        format!("refs/heads/{branch}")
    );
    assert_eq!(
        repo.git(&["rev-parse", "--symbolic-full-name", "@{upstream}"]),
        format!("refs/remotes/origin/{branch}")
    );
}

/// 关联工作树和主工作树可以同时检出同一提交。只允许原工作树使用其确认，不写入专属配置。
#[test]
fn linked_worktree_installs_only_the_shared_config_with_its_own_token() {
    let repo = Fixture::new();
    let path = repo.root.join("关联 工作树");
    repo.git(&["worktree", "add", "--force", path.to_str().unwrap(), "main"]);
    repo.git(&["config", "extensions.worktreeConfig", "true"]);
    let linked = PathBuf::from(git(&path, &repo.common, &["rev-parse", "--show-toplevel"]));
    let admin = PathBuf::from(git(
        &linked,
        &repo.common,
        &["rev-parse", "--absolute-git-dir"],
    ));
    let special = admin.join("config.worktree");
    fs::write(&special, b"[branch \"main\"]\n\tmerge = refs/heads/other\n").unwrap();
    assert!(inspect(&linked, "main", "origin", &repo.head).is_err());
    let private = b"[branch \"main\"]\n\trebase = false\n";
    fs::write(&special, private).unwrap();
    let original = repo.config();
    let primary = repo.inspect().unwrap();
    let linked_token = inspect(&linked, "main", "origin", &repo.head).unwrap();
    assert_ne!(primary, linked_token);
    repo.track("main");
    assert!(install(&linked, "main", "origin", &repo.head, &primary).is_err());
    assert_eq!(repo.config(), original);
    install(&linked, "main", "origin", &repo.head, &linked_token).unwrap();
    assert_eq!(
        repo.git(&["config", "--local", "branch.main.remote"]),
        "origin"
    );
    assert_eq!(
        repo.git(&["config", "--local", "branch.main.merge"]),
        "refs/heads/main"
    );
    assert_eq!(fs::read(special).unwrap(), private);
    assert!(!admin.join("config").exists());
    assert!(!admin.join("config.lock").exists());
    assert!(!repo.common.join("config.lock").exists());
}

/// 任一键的直接定义都算已有配置，即使没有值、为空、已重复或恰好等于预期值也不能覆盖。
#[test]
fn partial_empty_and_duplicate_branch_entries_block_setup() {
    let repo = Fixture::new();
    let base = repo.config();
    repo.track("main");
    for entry in [
        "remote =",
        "merge",
        "REMOTE = origin",
        "merge = refs/heads/main\n\tmerge = refs/heads/main",
    ] {
        let mut changed = base.clone();
        changed.extend_from_slice(format!("[BRANCH \"main\"]\n\t{entry}\n").as_bytes());
        fs::write(repo.common.join("config"), &changed).unwrap();
        assert!(repo.inspect().is_err(), "错误允许已有配置 {entry}");
        assert_eq!(repo.config(), changed);
        assert!(!repo.common.join("config.lock").exists());
    }
}

/// 工作树配置外的多层来源可在预览后改变。即使公共配置字节没动也必须在持锁期间再次检查。
#[test]
fn late_external_settings_in_any_scope_are_never_overwritten() {
    let repo = Fixture::new();
    repo.git(&["config", "includeIf.onbranch:main.path", "tracking.inc"]);
    repo.git(&["config", "extensions.worktreeConfig", "true"]);
    repo.git(&["config", "branch.Main.remote", "保留大小写不同的分支"]);
    repo.git(&["config", "branch.main.pushRemote", "保留独立推送目标"]);
    let original = repo.config();
    let token = repo.inspect().unwrap();
    repo.track("main");
    for (file, field) in [
        ("fixture-system", "remote = origin"),
        ("fixture-global", "merge = refs/heads/main"),
        ("tracking.inc", "remote ="),
        ("config.worktree", "merge = refs/heads/other"),
    ] {
        let path = repo.common.join(file);
        let external = format!("[branch \"main\"]\n\t{field}\n");
        fs::write(&path, &external).unwrap();
        assert_eq!(repo.inspect().unwrap_err(), CONFLICT);
        assert_eq!(repo.install(&token).unwrap_err(), CONFLICT);
        assert_eq!(repo.config(), original);
        assert_eq!(fs::read_to_string(&path).unwrap(), external);
        assert!(!repo.common.join("config.lock").exists());
        fs::remove_file(path).unwrap();
    }
}

/// 无论有无目标引用，检查结果只绑定工作树和分支。安装则严格拒绝同名子分支、符号目标和错误提交。
#[test]
fn only_a_direct_exact_tracking_ref_at_the_confirmed_commit_is_accepted() {
    let repo = Fixture::new();
    let target = "refs/remotes/origin/main";
    let child = "refs/remotes/origin/main/child";
    let original = repo.config();
    let first = repo.inspect().unwrap();
    repo.git(&["update-ref", child, &repo.head]);
    assert!(repo.install(&first).is_err());
    repo.git(&["update-ref", "-d", child]);
    repo.git(&["symbolic-ref", target, "refs/heads/main"]);
    assert_eq!(repo.inspect().unwrap(), first);
    assert!(repo.install(&first).is_err());
    assert_eq!(repo.git(&["symbolic-ref", target]), "refs/heads/main");
    repo.git(&["symbolic-ref", "--delete", target]);
    repo.git(&["commit", "--allow-empty", "-m", "另一个提交"]);
    let current = repo.git(&["rev-parse", "HEAD"]);
    let token = inspect(&repo.root, "main", "origin", &current).unwrap();
    repo.track("main");
    assert!(install(&repo.root, "main", "origin", &current, &token).is_err());
    assert!(repo.install(&first).is_err());
    assert_eq!(repo.git(&["rev-parse", target]), repo.head);
    assert_eq!(repo.config(), original);
    assert!(!repo.common.join("config.lock").exists());
}

/// HEAD 切到相同提交的其他分支、经分支别名间接落到原分支或直接分离，都不能复用原确认。
#[test]
fn branch_switch_symbolic_local_and_detached_head_block_installation() {
    let repo = Fixture::new();
    let original = repo.config();
    let token = repo.inspect().unwrap();
    repo.track("main");
    repo.git(&["update-ref", "refs/heads/other", &repo.head]);
    repo.git(&["symbolic-ref", "HEAD", "refs/heads/other"]);
    assert!(repo.install(&token).is_err());
    assert!(install(&repo.root, "other", "origin", &repo.head, &token).is_err());
    repo.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
    repo.git(&["symbolic-ref", "HEAD", "refs/heads/alias"]);
    assert!(repo.inspect().is_err());
    assert!(inspect(&repo.root, "alias", "origin", &repo.head).is_err());
    assert!(repo.install(&token).is_err());
    repo.git(&["update-ref", "--no-deref", "HEAD", &repo.head]);
    assert!(repo.inspect().is_err());
    assert!(repo.install(&token).is_err());
    assert_eq!(repo.config(), original);
    assert!(!repo.common.join("config.lock").exists());
}

/// 已存在的 Git 锁必须保留。预览与安装之间即使仅新增无关注释，旧确认也不能覆盖新版本。
#[test]
fn foreign_lock_and_changed_original_are_preserved() {
    let repo = Fixture::new();
    let token = repo.inspect().unwrap();
    repo.track("main");
    let lock = repo.common.join("config.lock");
    let original = repo.config();
    fs::write(&lock, b"held by git").unwrap();
    assert_eq!(repo.inspect().unwrap_err(), LOCKED);
    assert!(repo.install(&token).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"held by git");
    assert_eq!(repo.config(), original);
    fs::remove_file(&lock).unwrap();
    let mut modified = original.clone();
    modified.extend_from_slice(b"# concurrent edit\n");
    let config = repo.common.join("config");
    fs::write(&config, &modified).unwrap();
    assert_ne!(repo.inspect().unwrap(), token);
    assert!(repo.install(&token).is_err());
    assert_eq!(repo.config(), modified);
    // 恢复完全相同的字节，但换成另一个文件，也不能使用最初的版本。
    fs::rename(&config, repo.common.join("moved-config")).unwrap();
    fs::write(&config, &original).unwrap();
    assert_ne!(repo.inspect().unwrap(), token);
    assert!(repo.install(&token).is_err());
    assert_eq!(repo.config(), original);
    assert!(!lock.exists());
}

/// 跨项目、远端替换、无效短名和伪造提交都必须失败，诊断不向调用方暴露文件路径或配置值。
#[test]
fn confirmation_cannot_be_redirected_and_errors_stay_private() {
    let repo = Fixture::new();
    let token = repo.inspect().unwrap();
    let original = repo.config();
    repo.track("main");
    repo.git(&["update-ref", "refs/remotes/another/main", &repo.head]);
    assert!(install(&repo.root, "main", "another", &repo.head, &token).is_err());
    assert!(repo.install("伪造确认").is_err());
    let sub = repo.root.join("私有项目路径");
    fs::create_dir(&sub).unwrap();
    assert!(inspect(&sub, "main", "origin", &repo.head).is_err());
    assert!(install(&sub, "main", "origin", &repo.head, &token).is_err());
    for branch in ["", "refs/heads/main", "HEAD", "@{-1}", "main\n[core]"] {
        assert!(inspect(&repo.root, branch, "origin", &repo.head).is_err());
    }
    for remote in [
        "",
        ".",
        "@",
        "HEAD",
        "--option",
        "refs/remotes/origin",
        "ReFs/remotes/origin",
        "bad..name",
        "x\n[key]",
        "https://示例.invalid/保密路径",
    ] {
        let error = inspect(&repo.root, "main", remote, &repo.head).unwrap_err();
        assert!(!error.contains("示例.invalid"));
        assert!(!error.contains("保密路径"));
    }
    for head in ["HEAD", &repo.head[..12], &"0".repeat(40)] {
        assert!(inspect(&repo.root, "main", "origin", head).is_err());
    }
    assert_eq!(repo.config(), original);
    // 真实 Git 会向 stderr 打印损坏配置所在的路径，接口只允许返回固定提示。
    let mut invalid = original;
    invalid.extend_from_slice(b"[private-marker\n");
    fs::write(repo.common.join("config"), &invalid).unwrap();
    for error in [
        repo.inspect().unwrap_err(),
        repo.install(&token).unwrap_err(),
    ] {
        assert!(!error.contains("private-marker"));
        assert!(!error.contains("codenest-"));
        assert!(!error.contains("仅用于名称映射"));
    }
    assert_eq!(repo.config(), invalid);
    assert!(!repo.common.join("config.lock").exists());
}

/// 拒绝只读文件和硬链接替换。即使链接内容与原配置相同也不得写入或解除其他目录项。
#[test]
fn read_only_config_and_hard_links_are_not_edited() {
    let repo = Fixture::new();
    let original = repo.config();
    let config = repo.common.join("config");
    let token = repo.inspect().unwrap();
    repo.track("main");
    let permissions = fs::metadata(&config).unwrap().permissions();
    let mut readonly = permissions.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&config, readonly).unwrap();
    let preview = repo.inspect();
    let installed = repo.install(&token);
    fs::set_permissions(&config, permissions).unwrap();
    assert!(preview.is_err() && installed.is_err());
    let foreign = repo.common.join("other-config");
    fs::hard_link(&config, &foreign).unwrap();
    assert!(repo.inspect().is_err());
    assert!(repo.install(&token).is_err());
    assert_eq!(fs::read(&foreign).unwrap(), original);
    assert_eq!(repo.config(), original);
    assert!(!repo.common.join("config.lock").exists());
}

/// 只在有原生符号链接支持的 Unix 平台构造真实链接，覆盖有效目标和悬空锁两种情况。
#[cfg(unix)]
#[test]
fn symlinked_config_and_dangling_lock_are_refused() {
    use std::os::unix::fs::symlink;

    let repo = Fixture::new();
    let token = repo.inspect().unwrap();
    repo.track("main");
    let original = repo.config();
    let lock = repo.common.join("config.lock");
    symlink("missing", &lock).unwrap();
    assert!(repo.inspect().is_err());
    assert!(repo.install(&token).is_err());
    assert!(lock.is_symlink());
    fs::remove_file(&lock).unwrap();
    let config = repo.common.join("config");
    let other = repo.common.join("other-config");
    fs::rename(&config, &other).unwrap();
    symlink(&other, &config).unwrap();
    assert!(repo.inspect().is_err());
    assert!(repo.install(&token).is_err());
    assert!(config.is_symlink());
    assert_eq!(fs::read(other).unwrap(), original);
    assert!(!lock.exists());
}

/// 真实 Git 写入必须受 config.lock 阻止。精确模拟锁文件被换成内容相同的新文件，析构也不能删掉它。
#[test]
fn replaced_lock_is_neither_installed_nor_removed() {
    let repo = Fixture::new();
    let original = repo.config();
    let snapshot = Snapshot::read(&repo.root, "main", "origin", &repo.head).unwrap();
    let edit = ConfigLock::create(&snapshot.location, &snapshot.config).unwrap();
    let lock = edit.path.clone();
    let mut cmd = git_command(&repo.root);
    isolate_sources(&mut cmd, &repo.common);
    let attempt = cmd
        .args(["config", "--local", "other.key", "竞争写入"])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    let draft = edit
        .append(original.clone(), "# only in original draft\n")
        .unwrap();
    fs::rename(&lock, repo.common.join("displaced-lock")).unwrap();
    fs::write(&lock, &draft).unwrap();
    assert!(edit.install(&snapshot.config, &draft).is_err());
    assert_eq!(fs::read(&lock).unwrap(), draft);
    assert_eq!(repo.config(), original);
}

/// 绕过 Git 锁直接编辑原件或草稿，也不能让本次事务覆盖并发变化或发布未核对的内容。
#[test]
fn last_moment_config_or_draft_edits_abort_before_rename() {
    let repo = Fixture::new();
    let original = repo.config();
    let config = repo.common.join("config");
    let lock = repo.common.join("config.lock");
    for target in [&lock, &config] {
        let snapshot = Snapshot::read(&repo.root, "main", "origin", &repo.head).unwrap();
        let edit = ConfigLock::create(&snapshot.location, &snapshot.config).unwrap();
        let draft = edit.append(original.clone(), "# verified\n").unwrap();
        let mut modified = original.clone();
        modified.extend_from_slice(b"# later edit\n");
        fs::write(target, &modified).unwrap();
        assert!(edit.install(&snapshot.config, &draft).is_err());
        assert!(!lock.exists());
        assert_eq!(
            repo.config(),
            if target == &config {
                modified
            } else {
                original.clone()
            }
        );
    }
}
