use crate::{
    launcher,
    model::*,
    scanner::{walk_source, Progress},
    store::{self, Action, Store},
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

/// 每个测试独占一个临时目录，目录名中包含中文及空格以覆盖路径处理。
struct Fixture {
    root: PathBuf,
}
impl Fixture {
    /// 创建只属于当前测试的临时目录。
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("fast-project-测试 空格-{}", id()));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }
    /// 创建相对测试目录并返回规范路径。
    fn directory(&self, name: &str) -> String {
        let path = self.root.join(name);
        fs::create_dir_all(&path).unwrap();
        store::normalize(&path.to_string_lossy()).unwrap()
    }
}
impl Drop for Fixture {
    /// 仅清理由本测试创建的临时目录，不接收用户输入路径。
    fn drop(&mut self) {
        assert!(self.root.starts_with(std::env::temp_dir()));
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// 标准来源规则，默认只读取一级目录。
fn source(path: String) -> Source {
    Source {
        id: "source".into(),
        name: "测试来源".into(),
        path,
        enabled: true,
        depth: 1,
        excludes: vec!["node_modules".into(), "target".into()],
        skip_hidden: true,
        group_id: None,
        ignored: vec![],
        last_scan: 0,
        error: String::new(),
    }
}

/// 重复扫描不得覆盖用户资料，移除记录只添加忽略项而不删除目录。
#[test]
fn rescan_preserves_metadata_and_remove_keeps_files() {
    let fixture = Fixture::new();
    let path = fixture.directory("project");
    let source = source(store::normalize(&fixture.root.to_string_lossy()).unwrap());
    let mut data = Snapshot::default();
    data.sources.push(source.clone());
    assert!(store::merge_project(&mut data, path.clone(), Some(&source)));
    data.projects[0].alias = "保留别名".into();
    data.projects[0].description = "保留说明".into();
    data.projects[0].favorite = true;
    assert!(!store::merge_project(
        &mut data,
        path.clone(),
        Some(&source)
    ));
    assert_eq!(data.projects.len(), 1);
    assert_eq!(data.projects[0].alias, "保留别名");
    assert!(data.projects[0].favorite);
    let project_id = data.projects[0].id.clone();
    store::apply(
        &mut data,
        Action::RemoveProjects {
            ids: vec![project_id],
        },
    )
    .unwrap();
    assert!(data.projects.is_empty());
    assert_eq!(data.sources[0].ignored, vec![path.clone()]);
    assert!(PathBuf::from(&path).is_dir());
    store::apply(&mut data, Action::AddProject { path }).unwrap();
    assert!(data.projects[0].manual);
    assert!(data.sources[0].ignored.is_empty());
}

/// 同项目关联两个来源，移除其中一个来源不能误删共享或手动项目。
#[test]
fn shared_sources_and_manual_records_survive_removal() {
    let fixture = Fixture::new();
    let path = fixture.directory("shared");
    let first = source(fixture.directory("first"));
    let mut second = source(fixture.directory("second"));
    second.id = "second".into();
    let mut data = Snapshot::default();
    data.sources = vec![first.clone(), second.clone()];
    store::merge_project(&mut data, path.clone(), Some(&first));
    store::merge_project(&mut data, path.clone(), Some(&second));
    store::apply(
        &mut data,
        Action::RemoveSource {
            id: first.id,
            remove_projects: true,
        },
    )
    .unwrap();
    assert_eq!(data.projects.len(), 1);
    store::merge_project(&mut data, path, None);
    store::apply(
        &mut data,
        Action::RemoveSource {
            id: second.id,
            remove_projects: true,
        },
    )
    .unwrap();
    assert_eq!(data.projects.len(), 1);
    assert!(data.projects[0].source_ids.is_empty());
}

/// SQLite 重启恢复与失败回滚：非法外键不能写入现有状态。
#[test]
fn sqlite_roundtrip_and_invalid_import_do_not_lose_data() {
    let fixture = Fixture::new();
    let db = fixture.root.join("database");
    let path = fixture.directory("project");
    let mut store = Store::open(db.clone()).unwrap();
    let mut next = store.data.clone();
    store::merge_project(&mut next, path, None);
    next.projects[0].description = "重启后保留".into();
    store.commit(next).unwrap();
    let mut invalid = store.data.clone();
    invalid.projects[0].group_id = Some("missing".into());
    assert!(store.commit(invalid).is_err());
    store.backup().unwrap();
    drop(store);
    let reopened = Store::open(db).unwrap();
    assert_eq!(reopened.data.projects[0].description, "重启后保留");
    assert!(reopened.data.projects[0].group_id.is_none());
}

/// 变量替换只遍历原模板，路径里的花括号、空格和引号不会被再解析。
#[test]
fn launcher_preserves_argument_boundaries_and_template_literals() {
    let mut data = Snapshot::default();
    store::merge_project(
        &mut data,
        "C:\\中文 空格\\{project_alias}&test".into(),
        None,
    );
    let p = &mut data.projects[0];
    p.alias = "别名 ' 字符".into();
    assert_eq!(
        launcher::expand("--folder={project_path}", p),
        "--folder=C:\\中文 空格\\{project_alias}&test"
    );
    assert_eq!(launcher::expand("{project_alias}", p), "别名 ' 字符");
    assert!(validate_template("{unknown}").is_err());
    assert!(validate_template("{project_path}").is_ok());
    assert!(launcher::resolve_program("anything.cmd").is_none());
}

/// 真正遍历磁盘以验证深度、隐藏目录、排除名、忽略项和取消。
#[test]
fn scanner_respects_depth_exclusions_and_cancellation() {
    let fixture = Fixture::new();
    fixture.directory("alpha/nested");
    fixture.directory("beta");
    fixture.directory("node_modules/package");
    fixture.directory(".hidden");
    let mut source = source(store::normalize(&fixture.root.to_string_lossy()).unwrap());
    let mut found = vec![];
    let mut progress = Progress::default();
    walk_source(
        &source,
        &mut progress,
        || false,
        |path| {
            found.push(path);
            Ok(true)
        },
        |_| {},
    )
    .unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(progress.skipped, 2);
    source.depth = 2;
    source.ignored.push(fixture.directory("beta"));
    found.clear();
    walk_source(
        &source,
        &mut Progress::default(),
        || false,
        |path| {
            found.push(path);
            Ok(true)
        },
        |_| {},
    )
    .unwrap();
    assert_eq!(found.len(), 2);
    assert!(found.iter().any(|p| p.ends_with("nested")));
    let visited = AtomicUsize::new(0);
    let mut progress = Progress::default();
    walk_source(
        &source,
        &mut progress,
        || visited.load(Ordering::Relaxed) > 0,
        |_| {
            visited.fetch_add(1, Ordering::Relaxed);
            Ok(true)
        },
        |_| {},
    )
    .unwrap();
    assert!(progress.cancelled);
    assert_eq!(visited.load(Ordering::Relaxed), 1);
}

/// 子进程探针只由下面的启动集成测试运行，不在普通测试集中单独触发。
#[test]
#[ignore]
fn launch_probe() {
    if let Ok(path) = std::env::var("FAST_PROJECT_PROBE_FILE") {
        fs::write(
            path,
            std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .as_bytes(),
        )
        .unwrap();
    }
}

/// 启动真实测试可执行文件，验证传给系统的当前工作目录确实是项目目录。
#[test]
fn launcher_starts_process_in_project_directory() {
    let fixture = Fixture::new();
    let path = fixture.directory("项目 & 空格");
    let output = fixture.root.join("probe.txt");
    std::env::set_var("FAST_PROJECT_PROBE_FILE", &output);
    let mut data = Snapshot::default();
    store::merge_project(&mut data, path.clone(), None);
    let tool = Tool {
        id: "probe".into(),
        name: "测试工具".into(),
        kind: "editor".into(),
        program: std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        args: vec![
            "--ignored".into(),
            "--exact".into(),
            "tests::launch_probe".into(),
        ],
        cwd: "{project_path}".into(),
        enabled: true,
        favorite: false,
    };
    launcher::launch(&tool, &data.projects[0]).unwrap();
    let started = Instant::now();
    while !output.exists() && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        store::normalize(&fs::read_to_string(output).unwrap()).unwrap(),
        path
    );
    std::env::remove_var("FAST_PROJECT_PROBE_FILE");
}
