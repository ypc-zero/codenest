//! 实际启动本机 Git，但只访问本轮创建的临时工作树和裸仓库。远端 URL 仅用于离线预览。
use super::*;
use crate::git::clone::{self, Input, Job};
use uuid::Uuid;

/// 测试目标目录。预览和确认前均不应自动创建此路径。
const FOLDER: &str = "克隆 项目";

/// 每次请求均分配自己的取消编号。项目编号只有在用户的工作树正式落盘后才会生成。
fn job() -> Job {
    Job::register(&Uuid::new_v4().to_string()).unwrap()
}

/// 正常样本只有在最终位置的配置和工作树都通过复核后才能自动登记。
fn registered_target(saved: clone::SavedClone) -> PathBuf {
    assert!(saved.can_register, "正常样本应通过最终目录与配置复核");
    saved.target
}

/// 准备一个普通工作树，内容包括多字节路径、指向另一个分支的提交和附注标签。
fn worktree() -> Fixture {
    let source = Fixture::new();
    source.init();
    // 显式规则应优先于系统和用户对 Windows 行尾的偏好。这份样本在不同机器上都应逐字节检出 LF。
    fs::write(source.0.join(".gitattributes"), "*.md text eol=lf\n").unwrap();
    fs::write(source.0.join("中文 文件.md"), "已提交内容\n").unwrap();
    source.git(&["add", "."]);
    source.git(&["commit", "-m", "首次提交"]);
    source.git(&["branch", "feature/另一条分支"]);
    source.git(&["tag", "-a", "release-test", "-m", "样本标签"]);
    fs::write(source.0.join("文档.txt"), "第二次提交\n").unwrap();
    source.git(&["add", "."]);
    source.git(&["commit", "-m", "本地提交"]);
    source
}

/// 来源和输出使用独立样本。所有路径接近真实页面提交的绝对路径，不让系统 Git 查找父项目。
fn request(source: &Fixture, parent: &Fixture) -> Input {
    Input {
        address: source.0.to_str().unwrap().into(),
        parent: parent.0.to_str().unwrap().into(),
        folder: FOLDER.into(),
    }
}

/// 对照目标父目录，确认所有失败与取消都只清理本次持有的临时文件。
fn names(parent: &Fixture) -> Vec<String> {
    let mut items = fs::read_dir(&parent.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    items.sort();
    items
}

/// 克隆只包含已提交内容。远端、跟踪分支及本地历史完整，标签和其他分支保留，索引与来源均独立。
#[test]
fn clone_local_repository_is_independent_and_only_copies_committed_files() {
    let source = worktree();
    let parent = Fixture::new();
    let head = source.git(&["rev-parse", "HEAD"]);
    fs::write(source.0.join("中文 文件.md"), "暂存内容\n").unwrap();
    source.git(&["add", "."]);
    fs::write(source.0.join("中文 文件.md"), "未提交内容\n").unwrap();
    fs::write(source.0.join("忽略我"), "草稿\n").unwrap();
    let index = fs::read(source.0.join(".git/index")).unwrap();
    let input = request(&source, &parent);
    let preview = input.preview(&[]).unwrap();
    assert_eq!(Path::new(&preview.target), parent.0.join(FOLDER));
    assert!(names(&parent).is_empty());
    assert!(!serde_json::to_string(&preview)
        .unwrap()
        .contains(source.0.file_name().unwrap().to_str().unwrap()));
    let target = registered_target(job().run(&input, &[], &preview.token).unwrap());
    assert_eq!(target, parent.0.join(FOLDER));
    assert_eq!(names(&parent), [FOLDER]);
    assert_eq!(
        fs::read_to_string(target.join("中文 文件.md")).unwrap(),
        "已提交内容\n"
    );
    assert!(!target.join("忽略我").exists());
    assert!(!target.join(".git/objects/info/alternates").exists());
    assert_eq!(fs::read(source.0.join(".git/index")).unwrap(), index);
    assert_eq!(
        fs::read_to_string(source.0.join("中文 文件.md")).unwrap(),
        "未提交内容\n"
    );
    let snapshot = repository(&target).unwrap();
    assert_eq!(snapshot.head_oid.as_deref(), Some(head.trim()));
    assert_eq!(snapshot.branch, "main");
    assert!(snapshot.changes.is_empty());
    let tracking = tracking::read(&target).unwrap();
    assert_eq!(tracking.upstream.as_deref(), Some("origin/main"));
    assert_eq!((tracking.ahead, tracking.behind), (Some(0), Some(0)));
    let output = target.to_str().unwrap();
    for name in [
        "refs/remotes/origin/feature/另一条分支",
        "refs/tags/release-test",
    ] {
        let version = parent.git(&["-C", output, "rev-parse", "--verify", name]);
        assert!(validate_oid(version.trim()).is_ok());
    }
    assert!(job().run(&input, &[], &preview.token).is_err());
    drop(source);
    assert_eq!(
        parent.git(&["-C", output, "show", "HEAD:文档.txt"]),
        "第二次提交\n"
    );
    parent.git(&["-C", output, "fsck", "--full"]);
}

/// 两个项目通过空裸仓协作。每一步重取工作台版本，防止单项测试漏掉跨功能的状态不兼容。
/// 发布端使用含中文和点号的自定义远端，克隆端从异名分支跟踪 main。传输只允许访问本次临时目录。
#[test]
fn add_remote_and_publish_then_clone_link_push_and_advance() {
    let author = local_write_tests::writable_fixture();
    let bare = Fixture::new();
    bare.git(&["init", "--bare", "--template=", "-b", "main"]);
    let parent = Fixture::new();
    let input = request(&bare, &parent);
    let root = &author.0;
    let remote = "_协作.1";
    let file = "协作说明.txt";

    // 首次提交前只加入配置。仓库中尚无提交，不能因添加远端自动更改任何一方的引用。
    let stamp = repository(root).unwrap().write_token;
    let add = add_remote::preview(root, &stamp, remote, &input.address).unwrap();
    assert_eq!(
        add_remote::apply(root, &stamp, remote, &input.address, &add.token),
        Ok(None)
    );
    assert!(author.git(&["for-each-ref"]).is_empty());
    assert!(bare.git(&["for-each-ref"]).is_empty());
    fs::write(root.join(file), "第一版").unwrap();
    author.git(&["add", file]);
    author.git(&["commit", "-m", "建立协作起点"]);
    let first = author.git(&["rev-parse", "HEAD"]);
    let stamp = repository(root).unwrap().write_token;
    let publish = push::publication_preview(root, &stamp, remote).unwrap();
    assert_eq!(publish.destination, "refs/heads/main");
    let publisher = push::Job::register("author", &Uuid::new_v4().to_string()).unwrap();
    assert_eq!(
        publisher.publish(root, &stamp, remote, &publish.token.unwrap()),
        Ok(None)
    );
    assert_eq!(bare.git(&["rev-parse", "main"]), first);
    assert_eq!(author.git(&["rev-parse", "@{upstream}"]), first);

    // 克隆后的 origin 独立于发布端的远端命名。新建异名分支，选择已有的 origin/main。
    let view = input.preview(&[]).unwrap();
    let copy = registered_target(job().run(&input, &[], &view.token).unwrap());
    parent.git(&[
        "-C",
        copy.to_str().unwrap(),
        "switch",
        "--no-track",
        "-c",
        "本机开发",
    ]);
    let stamp = repository(&copy).unwrap().write_token;
    let pick = link_upstream::preview(&copy, &stamp, "origin", "main").unwrap();
    assert_eq!(pick.target, first.trim());
    assert_eq!(
        link_upstream::apply(&copy, &stamp, "origin", "main", &pick.token),
        Ok(None)
    );
    assert_eq!(
        tracking::read(&copy).unwrap().upstream.as_deref(),
        Some("origin/main")
    );

    // 普通推送只前进发布端和裸仓。仍未获取的另一副本只能看到旧版本。
    fs::write(root.join(file), "第二版").unwrap();
    author.git(&["commit", "-am", "继续开发"]);
    let next = author.git(&["rev-parse", "HEAD"]);
    let stamp = repository(root).unwrap().write_token;
    let send = push::preview(root, &stamp).unwrap();
    assert_eq!((send.ahead, send.behind), (1, 0));
    let writer = push::Job::register("author", &Uuid::new_v4().to_string()).unwrap();
    assert_eq!(writer.push(root, &stamp, &send.token.unwrap()), Ok(None));
    assert_eq!(bare.git(&["rev-parse", "main"]), next);
    assert_eq!(tracking::read(&copy).unwrap().behind, Some(0));

    // 获取仅下载对象和更新跟踪引用。用户再次确认快进后才更新检出内容，原 main 保持不动。
    let stamp = repository(&copy).unwrap().write_token;
    let fetch = fetch::preview(&copy, "origin", &stamp).unwrap();
    let reader = fetch::Job::register("copy", &Uuid::new_v4().to_string()).unwrap();
    reader.fetch(&copy, "origin", &stamp, &fetch.token).unwrap();
    let before = repository(&copy).unwrap();
    assert_eq!(before.head_oid.as_deref(), Some(first.trim()));
    assert_eq!(fs::read_to_string(copy.join(file)).unwrap(), "第一版");
    let update = advance::preview(&copy, &before.write_token).unwrap();
    assert_eq!((update.ahead, update.behind), (0, 1));
    assert_eq!(update.comparison.target, next.trim());
    assert_eq!(
        advance::apply(&copy, &before.write_token, &update.token.unwrap()),
        Ok(None)
    );
    let after = repository(&copy).unwrap();
    assert_eq!(after.branch, "本机开发");
    assert_eq!(after.head_oid.as_deref(), Some(next.trim()));
    assert!(after.changes.is_empty());
    assert_eq!(fs::read_to_string(copy.join(file)).unwrap(), "第二版");
    assert_eq!(
        parent.git(&["-C", copy.to_str().unwrap(), "rev-parse", "main"]),
        first
    );
}

/// 已有裸仓可克隆，空仓保留未诞生分支。非空仓的 HEAD 指向缺失分支时不可交付看似空白的项目。
#[test]
fn clone_bare_empty_and_missing_default_branch_are_distinguished() {
    let bare = Fixture::new();
    bare.git(&["init", "--bare", "--template=", "-b", "main"]);
    let parent = Fixture::new();
    let mut input = request(&bare, &parent);
    input.folder.clear();
    let preview = input.preview(&[]).unwrap();
    assert_eq!(
        preview.folder,
        bare.0.file_name().unwrap().to_str().unwrap()
    );
    let empty = registered_target(job().run(&input, &[], &preview.token).unwrap());
    assert_eq!(repository(&empty).unwrap().head_state, "unborn");
    let work = worktree();
    // 默认样本命令禁止全部传输。这里仅开放文件协议，地址由本测试生成且仅指向临时裸仓。
    let mut seed = transport::isolated(&work.0);
    seed.env("GIT_ALLOW_PROTOCOL", "file")
        .args(["push", "--"])
        .arg(&bare.0)
        .arg("main");
    write::execute(seed, None).unwrap();
    input.folder = FOLDER.into();
    let preview = input.preview(&[]).unwrap();
    let target = registered_target(job().run(&input, &[], &preview.token).unwrap());
    assert_eq!(
        repository(&target).unwrap().head_oid,
        repository(&work.0).unwrap().head_oid
    );
    bare.git(&["symbolic-ref", "HEAD", "refs/heads/missing"]);
    input.folder = "无效默认分支".into();
    let before = names(&parent);
    let preview = input.preview(&[]).unwrap();
    assert!(job().run(&input, &[], &preview.token).is_err());
    assert_eq!(names(&parent), before);
}

/// 表单、来源、父目录、离线项目或同名路径有变化都必须重新确认，已有文件和空文件夹也不得覆盖。
#[test]
fn clone_preview_binds_input_and_protects_occupied_and_registered_names() {
    let source = worktree();
    let second = worktree();
    let parent = Fixture::new();
    let another = Fixture::new();
    let input = request(&source, &parent);
    let view = input.preview(&[]).unwrap();
    let target = parent.0.join(FOLDER);
    let paths = std::slice::from_ref(&target);
    let resolved = PathBuf::from(crate::store::normalize(&input.parent).unwrap()).join(FOLDER);
    assert!(input.preview(&[resolved]).is_err());
    assert!(input.preview(paths).is_err());
    assert!(job().run(&input, paths, &view.token).is_err());
    #[cfg(windows)]
    assert!(input
        .preview(&[PathBuf::from(view.target.to_lowercase().replace('\\', "/"))])
        .is_err());
    assert!(job()
        .run(&request(&second, &parent), &[], &view.token)
        .is_err());
    assert!(job()
        .run(&request(&source, &another), &[], &view.token)
        .is_err());
    let mut changed = request(&source, &parent);
    changed.folder = "另一个目录".into();
    assert!(job().run(&changed, &[], &view.token).is_err());
    assert!(names(&another).is_empty() && names(&parent).is_empty());
    fs::create_dir(&target).unwrap();
    assert!(input.preview(&[]).is_err());
    assert!(job().run(&input, &[], &view.token).is_err());
    assert!(fs::read_dir(&target).unwrap().next().is_none());
    fs::write(target.join("保留"), "原始内容").unwrap();
    assert!(job().run(&input, &[], &view.token).is_err());
    assert_eq!(fs::read_to_string(target.join("保留")).unwrap(), "原始内容");
    assert_eq!(names(&parent), [FOLDER]);
}

/// 数十个中文字符仍是合法目录。Git for Windows 会按 UTF-8 字节限制显式 GIT_DIR 的长度，
/// 预览不能将这种路径误报为未安装 Git，保存后的仓库应能按常规工作树读取。
#[test]
fn clone_long_chinese_folder_preserves_the_full_target_and_configuration() {
    let source = worktree();
    let parent = Fixture::new();
    let mut input = request(&source, &parent);
    input.folder = format!("中文 工作树 {}", "长目录".repeat(17));
    let target = parent.0.join(&input.folder);
    assert!(target.join(".git").to_str().unwrap().len() > 225);
    let view = input.preview(&[]).unwrap();
    assert!(names(&parent).is_empty());
    assert_eq!(Path::new(&view.target), target);
    let saved = registered_target(job().run(&input, &[], &view.token).unwrap());
    assert_eq!(saved, target);
    let snapshot = repository(&target).unwrap();
    assert_eq!(snapshot.head_oid, repository(&source.0).unwrap().head_oid);
    assert!(snapshot.changes.is_empty());
    assert_eq!(
        fs::read_to_string(target.join("中文 文件.md")).unwrap(),
        "已提交内容\n"
    );
    assert_eq!(names(&parent), [input.folder]);
}

/// 本机来源不接受普通目录或子项目，输出也不能藏入来源仓库或任何 Git 管理目录。
#[test]
fn clone_refuses_ancestor_fallback_and_admin_paths() {
    let source = worktree();
    let other = Fixture::new();
    let parent = Fixture::new();
    let child = source.0.join("嵌套目录");
    fs::create_dir(&child).unwrap();
    assert!(request(&other, &parent).preview(&[]).is_err());
    assert!(request(&source, &source).preview(&[]).is_err());
    let mut nested = request(&source, &source);
    nested.parent = child.to_string_lossy().into_owned();
    assert!(nested.preview(&[]).is_err());
    let mut input = request(&source, &parent);
    input.address = child.to_str().unwrap().into();
    assert!(input.preview(&[]).is_err());
    input.address = "https://example.invalid/private/repo.git".into();
    input.parent = source.0.join(".git/objects").to_str().unwrap().into();
    assert!(input.preview(&[]).is_err());
    assert!(names(&parent).is_empty());
}

/// 目标可能位于一个无关工作树下。只能读取全局和系统连接设置，不得带入父仓库的 origin 或重写规则。
#[test]
fn clone_ignores_settings_of_an_unrelated_parent_repository() {
    let source = worktree();
    let parent = worktree();
    parent.git(&[
        "config",
        "remote.origin.url",
        "https://example.invalid/unrelated.git",
    ]);
    parent.git(&[
        "config",
        "url.https://example.invalid/rewrite.insteadOf",
        source.0.to_str().unwrap(),
    ]);
    parent.git(&["config", "protocol.file.allow", "never"]);
    let config = fs::read(parent.0.join(".git/config")).unwrap();
    let input = request(&source, &parent);
    let preview = input.preview(&[]).unwrap();
    let target = registered_target(job().run(&input, &[], &preview.token).unwrap());
    assert_eq!(
        repository(&target).unwrap().head_oid,
        repository(&source.0).unwrap().head_oid
    );
    assert_eq!(fs::read(parent.0.join(".git/config")).unwrap(), config);
}

/// 离线预览不查域名、不创建临时目录。用户和私有路径不进入预览、错误或取消回执。
#[test]
fn clone_preview_and_cancellation_are_offline_and_do_not_leak_addresses() {
    let parent = Fixture::new();
    let input = Input {
        address: "ssh://qa-reader@example.invalid:2222/private-path/repo.git".into(),
        parent: parent.0.to_str().unwrap().into(),
        folder: String::new(),
    };
    let preview = input.preview(&[]).unwrap();
    assert_eq!(preview.folder, "repo");
    assert!(preview.endpoint.contains("example.invalid"));
    let text = serde_json::to_string(&preview).unwrap();
    assert!(
        !text.contains("qa-reader") && !text.contains("private-path") && !text.contains("ssh://")
    );
    let id = Uuid::new_v4().to_string();
    let request = Job::register(&id).unwrap();
    assert!(Job::register(&id).is_err());
    assert!(!push::cancel("", &id).unwrap());
    assert!(clone::cancel(&id).unwrap());
    let error = request.run(&input, &[], &preview.token).unwrap_err();
    assert!(error.contains("克隆已取消") && !error.contains("qa-reader"));
    drop(request);
    assert!(!clone::cancel(&id).unwrap());
    assert!(Job::register("invalid").is_err());
    assert!(names(&parent).is_empty());
}

/// 本机来源在同一路径换成另一份有效仓库时，不能只靠路径或时间戳沿用旧确认。
#[test]
fn clone_directory_replacement_at_the_same_path_invalidates_preview() {
    let container = Fixture::new();
    let parent = Fixture::new();
    let path = container.0.join("本机来源");
    container.git(&["init", "--template=", "-b", "main", path.to_str().unwrap()]);
    let input = Input {
        address: path.to_str().unwrap().into(),
        parent: parent.0.to_str().unwrap().into(),
        folder: FOLDER.into(),
    };
    let first = input.preview(&[]).unwrap();
    fs::rename(&path, container.0.join("原始库")).unwrap();
    container.git(&["init", "--template=", "-b", "main", path.to_str().unwrap()]);
    let second = input.preview(&[]).unwrap();
    assert_ne!(first.token, second.token);
    assert!(job().run(&input, &[], &first.token).is_err());
    assert!(names(&parent).is_empty());
    assert!(path.join(".git/HEAD").is_file() && container.0.join("原始库/.git/HEAD").is_file());
}
