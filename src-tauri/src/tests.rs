use crate::{
    launcher,
    model::*,
    scanner::{
        merge_scan_batch, scan_entries, scan_source, walk_source, BatchCounts, Progress,
        MAX_SCAN_BATCH_SIZE, SCAN_BATCH_SIZE,
    },
    store::{self, Action, Store},
};
use std::{
    fs,
    path::{Path, PathBuf},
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
        let root = std::env::temp_dir().join(format!("codenest-测试 空格-{}", id()));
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

/// 旧库仍打开时也能读到已提交的项目。新库一旦写入，后续启动不再覆盖。
#[test]
fn migrate_workspace_once() {
    let fixture = Fixture::new();
    let old = fixture.root.join("old");
    let new = fixture.root.join("new");
    let mut previous = Store::open(old.clone(), None).unwrap();
    let mut data = previous.data.clone();
    store::merge_project(&mut data, fixture.directory("repo"), None);
    data.projects[0].alias = "旧版别名".into();
    previous.commit(data.clone()).unwrap();
    let current = Store::open(new.clone(), Some(&old)).unwrap();
    assert_eq!(current.data.projects[0].alias, "旧版别名");
    drop(current);
    let mut current = Store::open(new.clone(), None).unwrap();
    assert_eq!(current.data.projects[0].alias, "旧版别名");
    data.projects[0].alias = "新版别名".into();
    current.commit(data).unwrap();
    drop(current);
    assert_eq!(
        Store::open(new, Some(&old)).unwrap().data.projects[0].alias,
        "新版别名"
    );
    assert_eq!(
        Store::open(old, None).unwrap().data.projects[0].alias,
        "旧版别名"
    );
}

/// 损坏的旧库不应导致新库写入空快照，修复旧库后可再次迁移。
#[test]
fn retry_failed_workspace_migration() {
    let fixture = Fixture::new();
    let old = fixture.root.join("old");
    let new = fixture.root.join("new");
    fs::create_dir_all(&old).unwrap();
    let path = old.join("projects.sqlite3");
    fs::write(&path, b"invalid sqlite database").unwrap();
    assert!(Store::open(new.clone(), Some(&old)).is_err());
    fs::remove_file(path).unwrap();
    let mut previous = Store::open(old.clone(), None).unwrap();
    let mut data = previous.data.clone();
    store::merge_project(&mut data, fixture.directory("restored"), None);
    previous.commit(data).unwrap();
    assert_eq!(Store::open(new, Some(&old)).unwrap().data.projects.len(), 1);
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

/// 撤销恢复被移除的全部资料及来源忽略项，不能回滚其后已保存的操作。
#[test]
fn undo_removal_restores_ignored_paths_and_respects_later_writes() {
    let fixture = Fixture::new();
    let path = fixture.directory("repo");
    let mut store = Store::open(fixture.root.clone(), None).unwrap();
    let rule = source(store::normalize(&fixture.root.to_string_lossy()).unwrap());
    let mut snapshot = store.data.clone();
    snapshot.sources.push(rule.clone());
    store::merge_project(&mut snapshot, path.clone(), Some(&rule));
    snapshot.projects[0].alias = "别名".into();
    let ids = vec![snapshot.projects[0].id.clone()];
    store.commit(snapshot).unwrap();
    store
        .commit_action(Action::RemoveProjects { ids: ids.clone() })
        .unwrap();
    assert_eq!(store.data.sources[0].ignored, vec![path]);
    store.undo_removal().unwrap();
    assert_eq!(store.data.projects[0].alias, "别名");
    assert!(store.data.sources[0].ignored.is_empty());
    assert!(store.undo_removal().is_err());
    store.commit_action(Action::RemoveProjects { ids }).unwrap();
    store.commit(store.data.clone()).unwrap();
    assert!(store.undo_removal().is_err());
    assert!(store.data.projects.is_empty());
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
    let mut data = Snapshot {
        sources: vec![first.clone(), second.clone()],
        ..Snapshot::default()
    };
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
    let mut store = Store::open(db.clone(), None).unwrap();
    let mut next = store.data.clone();
    store::merge_project(&mut next, path, None);
    next.projects[0].description = "重启后保留".into();
    store.commit(next).unwrap();
    let mut invalid = store.data.clone();
    invalid.projects[0].group_id = Some("missing".into());
    assert!(store.commit(invalid).is_err());
    store.backup().unwrap();
    drop(store);
    let reopened = Store::open(db, None).unwrap();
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

/// 将扫描来源写入独立的真实数据库，扫描期间与工作台共用同一套锁和事务逻辑。
fn scan_state(fixture: &Fixture, sources: Vec<Source>) -> crate::AppState {
    let mut store = Store::open(fixture.root.join("db"), None).unwrap();
    let mut data = store.data.clone();
    data.sources = sources;
    store.commit(data).unwrap();
    crate::AppState {
        store: std::sync::Mutex::new(store),
        operation_busy: Default::default(),
        cancel: Default::default(),
        scan: Default::default(),
    }
}

/// 在同一个进程中模拟重载与迟到取消，验证事件和当前记录一致，旧任务不会取消下一轮。
#[test]
fn scan_session_scopes_cancellation_and_restores_progress() {
    let fixture = Fixture::new();
    let state = scan_state(&fixture, vec![]);
    let first = uuid::Uuid::new_v4().to_string();
    let second = uuid::Uuid::new_v4().to_string();
    assert!(state.scan_record().is_none());
    assert!(!state.request_scan_cancel(&first));
    assert!(state.begin_scan(String::new(), "无效".into()).is_err());
    state.begin_scan(first.clone(), "单项来源".into()).unwrap();
    assert!(!state.request_scan_cancel(&second));
    assert!(!state.cancel.load(Ordering::SeqCst));
    assert!(state.request_scan_cancel(&first));
    assert!(state.cancel.load(Ordering::SeqCst));
    let mut progress = Progress {
        running: true,
        processed: 16,
        added: 15,
        skipped: 1,
        ..Default::default()
    };
    let event = state.record_scan_progress(&progress);
    let current = state.scan_record().clone().unwrap();
    assert_eq!(current.operation_id, first);
    assert_eq!(current.scope, "单项来源");
    assert!(current.cancelling);
    assert!(!current.progress.cancelled);
    assert_eq!(current.progress.added, 15);
    let serialized = serde_json::to_value(event).unwrap();
    assert_eq!(serde_json::to_value(current).unwrap(), serialized);
    assert_eq!(serialized["operationId"], first);
    assert_eq!(serialized["progress"]["processed"], 16);
    progress.running = false;
    progress.cancelled = true;
    let done = state.record_scan_progress(&progress);
    assert!(!done.cancelling && done.progress.cancelled);
    assert!(!state.request_scan_cancel(&first));
    assert!(state.begin_scan(first.clone(), "不可复用".into()).is_err());
    state.begin_scan(second.clone(), "全部来源".into()).unwrap();
    assert!(!state.request_scan_cancel(&first));
    assert!(!state.cancel.load(Ordering::SeqCst));
    let next = state.scan_record().clone().unwrap();
    assert_eq!(next.operation_id, second);
    assert_eq!(next.progress.processed, 0);
    assert!(next.progress.running && !next.cancelling);
}

/// 扫描记录只在进程内恢复，工作区快照、SQLite 和重新打开的 Store 都不含任务编号。
#[test]
fn scan_session_never_persists_operation_id_or_transient_scope() {
    let fixture = Fixture::new();
    let rule = source(fixture.directory("来源"));
    let state = scan_state(&fixture, vec![rule.clone()]);
    let db = count_scan_writes(&fixture);
    let operation = uuid::Uuid::new_v4().to_string();
    let scope = "当前扫描专属范围";
    state.begin_scan(operation.clone(), scope.into()).unwrap();
    let mut progress = Progress {
        running: true,
        ..Default::default()
    };
    scan_source(&state, &rule, &mut progress, |_| {}, Path::is_dir);
    progress.running = false;
    state.record_scan_progress(&progress);
    assert_eq!(scan_writes(&db), 1);
    let loaded = Store::open(fixture.root.join("db"), None).unwrap();
    for snapshot in [
        saved_scan_snapshot(&db),
        state.store.lock().unwrap().data.clone(),
        loaded.data,
    ] {
        let value = serde_json::to_string(&snapshot).unwrap();
        assert!(!value.contains(&operation));
        assert!(!value.contains(scope));
        assert!(snapshot.sources[0].last_scan > 0);
    }
}

/// 仅在样本库中记录成功提交的快照更新，事务回滚时计数同步回滚。
/// 在 scan_state 写入初始行后安装，连重复提交相同 JSON 的情况也能识别。
fn count_scan_writes(fixture: &Fixture) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(fixture.root.join("db/projects.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE scan_writes (n INTEGER NOT NULL);
         INSERT INTO scan_writes VALUES (0);
         CREATE TRIGGER count_writes AFTER UPDATE ON application_state BEGIN
             UPDATE scan_writes SET n = n + 1;
         END;",
    )
    .unwrap();
    db
}

/// 通过独立的 SQLite 连接读取累计写入次数，每个 Store::commit 只更新一次快照行。
fn scan_writes(db: &rusqlite::Connection) -> usize {
    db.query_row("SELECT n FROM scan_writes", [], |row| row.get(0))
        .unwrap()
}

/// 从独立连接读取提交后的原始快照，避免 Store::open 重新探测目录而掩盖可用性写入错误。
fn saved_scan_snapshot(db: &rusqlite::Connection) -> Snapshot {
    let json: String = db
        .query_row(
            "SELECT payload FROM application_state WHERE id=1",
            [],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&json).unwrap()
}

/// 在来源收尾前统计真实快照写入，区分批量合并、可用性复查和来源状态保存。
#[test]
fn scan_entries_writes_only_new_recovered_or_newly_linked_projects() {
    let fixture = Fixture::new();
    let mut outer = source(fixture.directory("来源"));
    outer.depth = 2;
    let mut inner = source(fixture.directory("来源/子目录"));
    inner.id = "inner".into();
    let shared = fixture.directory("来源/子目录/共享项目");
    let state = scan_state(&fixture, vec![outer.clone(), inner.clone()]);
    let db = count_scan_writes(&fixture);
    let writes = || scan_writes(&db);
    let scan = |rule: &Source| {
        let mut progress = Progress::default();
        scan_entries(&state, rule, &mut progress, |_| {}).unwrap();
        (progress.added, progress.existing)
    };
    assert_eq!(scan(&outer), (2, 0));
    assert_eq!(writes(), 1);
    assert_eq!(scan(&outer), (0, 2));
    assert_eq!(writes(), 1);

    // 模拟上次扫描后已保存的用户资料和失效标记，下一次命中只应恢复这一个项目。
    {
        let mut store = state.store.lock().unwrap();
        let mut next = store.data.clone();
        let project = next.projects.iter_mut().find(|p| p.path == shared).unwrap();
        project.alias = "保留别名".into();
        project.available = false;
        store.commit(next).unwrap();
    }
    let before = writes();
    assert_eq!(scan(&outer), (0, 2));
    assert_eq!(writes(), before + 1);
    // 先单独确认恢复已落盘，防止补关联时顺带恢复可用性而误报通过。
    let saved_project = || {
        saved_scan_snapshot(&db)
            .projects
            .into_iter()
            .find(|p| p.path == shared)
            .unwrap()
    };
    assert!(saved_project().available);
    assert_eq!(scan(&inner), (0, 1));
    assert_eq!(writes(), before + 2);
    assert_eq!(scan(&inner), (0, 1));
    assert_eq!(writes(), before + 2);
    let project = saved_project();
    assert!(project.available);
    assert_eq!(project.alias, "保留别名");
    assert_eq!(project.source_ids, vec![outer.id, inner.id]);
}

/// 手动对照真实目录、真实 SQLite 上的首次导入与原样重扫。建目录、建库与读取计数均在计时外。
/// 单独列出可用性复查，排除桌面事件和来源完成时间写入。耗时受机器负载影响，不设毫秒断言。
#[test]
#[ignore = "仅在独立临时目录中手动运行千到万目录的扫描耗时对照"]
fn scan_directory_benchmark() {
    for total in [100, 1_000, 10_000] {
        let fixture = Fixture::new();
        let rule = source(fixture.directory("来源"));
        for i in 0..total {
            fs::create_dir(fixture.root.join(format!("来源/项目{i:05}"))).unwrap();
        }
        let state = scan_state(&fixture, vec![rule.clone()]);
        let db = count_scan_writes(&fixture);
        for (phase, added) in [("首次", total), ("重扫", 0)] {
            let mut progress = Progress::default();
            let before = scan_writes(&db);
            let mut longest = Duration::ZERO;
            let start = Instant::now();
            // 使用与 scan_entries 相同的遍历和合并，额外记录单批最长耗时。
            // 计时包含锁前建索引和等待锁的开销，不能将其解释为纯持锁时间或固定时限。
            walk_source(
                &rule,
                &mut progress,
                || state.cancel.load(Ordering::Relaxed),
                |paths| {
                    let batch_start = Instant::now();
                    let result = merge_scan_batch(&state, &rule, paths);
                    longest = longest.max(batch_start.elapsed());
                    result
                },
                |_| {},
            )
            .unwrap();
            let walk = start.elapsed();
            crate::scanner::refresh_availability(
                &state,
                |p| p.source_ids.contains(&rule.id),
                Path::is_dir,
            )
            .unwrap();
            let elapsed = start.elapsed();
            let writes = scan_writes(&db) - before;
            eprintln!(
                "{total} 目录{phase}：合并遍历 {walk:?}，复查 {:?}，共 {elapsed:?}，写入 {writes} 次，最长单批 {longest:?}",
                elapsed - walk
            );
            assert_eq!((progress.added, progress.existing), (added, total - added));
            assert_eq!((progress.processed, progress.failed), (total, 0));
            assert_eq!(state.store.lock().unwrap().data.projects.len(), total);
            assert_eq!(writes > 0, added > 0);
        }
    }
}

/// 第一个目录探测期间发出取消，第二个目录不得再访问，已提交的尾批和来源旧诊断都应保留。
#[test]
fn scan_cancel_during_refresh_preserves_source_status() {
    let fixture = Fixture::new();
    let mut rule = source(fixture.directory("来源"));
    rule.last_scan = 123;
    rule.error = "保留上次诊断".into();
    fixture.directory("来源/甲");
    fixture.directory("来源/乙");
    let state = scan_state(&fixture, vec![rule.clone()]);
    let db = count_scan_writes(&fixture);
    let probes = AtomicUsize::new(0);
    let mut progress = Progress::default();
    scan_source(
        &state,
        &rule,
        &mut progress,
        |_| {},
        |path| {
            assert!(state.store.try_lock().is_ok(), "目录探测应在锁外进行");
            probes.fetch_add(1, Ordering::Relaxed);
            state.cancel.store(true, Ordering::Relaxed);
            path.is_dir()
        },
    );
    assert_eq!(probes.load(Ordering::Relaxed), 1);
    assert!(progress.cancelled);
    assert_eq!((progress.added, progress.failed), (2, 0));
    let saved = saved_scan_snapshot(&db);
    assert_eq!(saved.projects.len(), 2);
    assert_eq!(saved.sources[0].last_scan, rule.last_scan);
    assert_eq!(saved.sources[0].error, rule.error);
    assert_eq!(scan_writes(&db), 1);
}

/// 离线来源只更新诊断，保留既有项目可用性。恢复后即使累计进度已有错误，也能正常完成。
#[test]
fn scan_failure_preserves_completion_time_and_success_clears_error() {
    let fixture = Fixture::new();
    let mut rule = source(fixture.directory("来源"));
    rule.last_scan = 123;
    let project = fixture.directory("来源/项目");
    let state = scan_state(&fixture, vec![rule.clone()]);
    scan_entries(&state, &rule, &mut Progress::default(), |_| {}).unwrap();
    let db = count_scan_writes(&fixture);
    fs::remove_dir(&project).unwrap();
    fs::remove_dir(&rule.path).unwrap();

    let mut progress = Progress::default();
    scan_source(&state, &rule, &mut progress, |_| {}, Path::is_dir);
    assert_eq!(progress.failed, 1);
    assert!(progress.error.contains("来源不可用"));
    let saved = saved_scan_snapshot(&db);
    assert_eq!(saved.sources[0].last_scan, rule.last_scan);
    assert_eq!(saved.sources[0].error, progress.error);
    assert!(saved.projects[0].available);

    fixture.directory("来源/项目");
    scan_source(&state, &rule, &mut progress, |_| {}, Path::is_dir);
    assert_eq!((progress.failed, progress.existing), (1, 1));
    let saved = saved_scan_snapshot(&db);
    assert!(saved.sources[0].last_scan > rule.last_scan);
    assert!(saved.sources[0].error.is_empty());
    assert_eq!(scan_writes(&db), 2);
}

/// 复查期间修复路径时，旧路径的失效结果不能覆盖当前记录，也不能引起一次无效提交。
#[test]
fn scan_refresh_respects_concurrent_path_repair() {
    let fixture = Fixture::new();
    let rule = source(fixture.directory("来源"));
    let old = fixture.directory("来源/旧目录");
    let repaired = fixture.directory("修复目录");
    let state = scan_state(&fixture, vec![rule.clone()]);
    scan_entries(&state, &rule, &mut Progress::default(), |_| {}).unwrap();
    let db = count_scan_writes(&fixture);
    fs::remove_dir(&old).unwrap();
    crate::scanner::refresh_availability(
        &state,
        |_| true,
        |path| {
            let mut store = state.store.try_lock().unwrap();
            let id = store.data.projects[0].id.clone();
            store
                .commit_action(Action::RepairProject {
                    id,
                    path: repaired.clone(),
                })
                .unwrap();
            path.is_dir()
        },
    )
    .unwrap();
    let saved = saved_scan_snapshot(&db);
    assert_eq!(saved.projects[0].path, repaired);
    assert!(saved.projects[0].available);
    assert_eq!(scan_writes(&db), 1);
}

/// 首批成功后让尾批事务回滚，来源诊断单独落盘，重扫只补未提交的目录。
#[test]
fn scan_failed_tail_reports_only_committed_projects_and_can_resume() {
    let fixture = Fixture::new();
    let mut rule = source(fixture.directory("来源"));
    rule.last_scan = 123;
    let total = SCAN_BATCH_SIZE + 1;
    for i in 0..total {
        fixture.directory(&format!("来源/项目{i}"));
    }
    let state = scan_state(&fixture, vec![rule.clone()]);
    let db = count_scan_writes(&fixture);
    db.execute_batch(&format!(
        "CREATE TRIGGER fail_tail BEFORE UPDATE ON application_state
         WHEN json_array_length(NEW.payload, '$.projects') > {SCAN_BATCH_SIZE} BEGIN
             SELECT RAISE(ABORT, '尾批写入失败');
         END;"
    ))
    .unwrap();
    let mut progress = Progress::default();
    let mut reports = Vec::new();
    scan_source(
        &state,
        &rule,
        &mut progress,
        |event| reports.push(event.added),
        Path::is_dir,
    );
    assert_eq!(reports, [SCAN_BATCH_SIZE]);
    assert_eq!((progress.added, progress.failed), (SCAN_BATCH_SIZE, 1));
    assert!(progress.error.contains("尾批写入失败"));
    let saved = saved_scan_snapshot(&db);
    assert_eq!(saved.projects.len(), SCAN_BATCH_SIZE);
    assert_eq!(saved.sources[0].last_scan, rule.last_scan);
    assert_eq!(saved.sources[0].error, progress.error);
    assert_eq!(scan_writes(&db), 2);

    db.execute_batch("DROP TRIGGER fail_tail").unwrap();
    let mut resumed = Progress::default();
    scan_source(&state, &rule, &mut resumed, |_| {}, Path::is_dir);
    assert_eq!(
        (resumed.added, resumed.existing, resumed.failed),
        (1, SCAN_BATCH_SIZE, 0)
    );
    let saved = saved_scan_snapshot(&db);
    assert_eq!(saved.projects.len(), total);
    assert!(saved.sources[0].last_scan > rule.last_scan);
    assert!(saved.sources[0].error.is_empty());
    assert_eq!(scan_writes(&db), 4);
}

/// 真实分批导入时，取消须保留已报告的批次。继续扫描时保留期间的用户编辑并导入尾批。
#[test]
fn scan_batches_resume_after_cancel_and_preserve_edits() {
    let fixture = Fixture::new();
    let mut rule = source(fixture.directory("来源"));
    rule.last_scan = 123;
    rule.error = "保留旧诊断".into();
    let total = SCAN_BATCH_SIZE * 2 + 3;
    for i in 0..total {
        fixture.directory(&format!("来源/项目{i}"));
    }
    let state = scan_state(&fixture, vec![rule.clone()]);
    let db = rusqlite::Connection::open(fixture.root.join("db/projects.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TABLE batches (size INTEGER);
         CREATE TRIGGER count_batch AFTER UPDATE ON application_state BEGIN
             INSERT INTO batches VALUES (json_array_length(NEW.payload, '$.projects'));
         END;",
    )
    .unwrap();
    let mut progress = Progress::default();
    scan_source(
        &state,
        &rule,
        &mut progress,
        |event| {
            let store = state.store.try_lock().expect("报告进度时不应占用写锁");
            assert_eq!(event.added, store.data.projects.len());
            state.cancel.store(true, Ordering::Relaxed);
        },
        |_| panic!("取消后不应复查目录"),
    );
    assert!(progress.cancelled);
    assert_eq!(progress.added, SCAN_BATCH_SIZE);
    let saved = saved_scan_snapshot(&db);
    assert_eq!(saved.sources[0].last_scan, rule.last_scan);
    assert_eq!(saved.sources[0].error, rule.error);
    {
        let mut store = state.store.lock().unwrap();
        let mut next = store.data.clone();
        next.projects[0].alias = "批次间编辑".into();
        store.commit(next).unwrap();
    }
    state.cancel.store(false, Ordering::Relaxed);
    let mut resumed = Progress::default();
    scan_entries(&state, &rule, &mut resumed, |_| {}).unwrap();
    assert_eq!(resumed.existing, SCAN_BATCH_SIZE);
    assert_eq!(resumed.added, total - SCAN_BATCH_SIZE);
    let batches = db
        .prepare("SELECT size FROM batches ORDER BY rowid")
        .unwrap()
        .query_map([], |row| row.get::<_, usize>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    // 首批、用户编辑、恢复后的第二批和不足一批的尾部各一次。已有首批不重写。
    assert_eq!(
        batches,
        [SCAN_BATCH_SIZE, SCAN_BATCH_SIZE, SCAN_BATCH_SIZE * 2, total]
    );
    assert_eq!(
        state.store.lock().unwrap().data.projects[0].alias,
        "批次间编辑"
    );
}

/// 在上限批次之后逐项触发取消，验证进度台阶、尾批落盘、无变化重扫与写入次数上界。
#[test]
fn scan_grows_batches_with_a_hard_limit_and_saves_cancelled_tail() {
    let fixture = Fixture::new();
    let rule = source(fixture.directory("来源"));
    let total = MAX_SCAN_BATCH_SIZE * 3 + 3;
    for i in 0..total {
        fs::create_dir(fixture.root.join(format!("来源/项目{i}"))).unwrap();
    }
    let state = scan_state(&fixture, vec![rule.clone()]);
    let db = count_scan_writes(&fixture);
    let mut progress = Progress::default();
    let mut reports = Vec::new();
    let mut sizes = Vec::new();
    let visits = AtomicUsize::new(0);
    let stop = MAX_SCAN_BATCH_SIZE * 2 + 3;
    walk_source(
        &rule,
        &mut progress,
        // 第一次检查发生在打开根目录之前，此后每个直接子目录各检查一次。
        || visits.fetch_add(1, Ordering::Relaxed) > stop,
        |paths| {
            sizes.push(paths.len());
            merge_scan_batch(&state, &rule, paths)
        },
        |event| {
            assert_eq!(event.added, saved_scan_snapshot(&db).projects.len());
            reports.push(event.added);
        },
    )
    .unwrap();
    assert!(progress.cancelled);
    assert_eq!((progress.processed, progress.added), (stop, stop));
    assert_eq!(reports, [16, 32, 64, 128, 256]);
    assert_eq!(sizes, [16, 16, 32, 64, 128, 3]);
    assert_eq!(scan_writes(&db), sizes.len());
    assert_eq!(saved_scan_snapshot(&db).projects.len(), stop);

    let mut resumed = Progress::default();
    scan_entries(&state, &rule, &mut resumed, |event| {
        if event.processed == SCAN_BATCH_SIZE {
            let mut store = state.store.try_lock().unwrap();
            let mut project = store.data.projects[0].clone();
            project.description = "本轮扫描期间保存的说明".into();
            store
                .commit_action(Action::SaveProject { project })
                .unwrap();
        }
    })
    .unwrap();
    assert_eq!((resumed.existing, resumed.added), (stop, total - stop));
    assert_eq!(
        saved_scan_snapshot(&db).projects[0].description,
        "本轮扫描期间保存的说明"
    );
    let before = scan_writes(&db);
    let mut unchanged = Progress::default();
    scan_entries(&state, &rule, &mut unchanged, |_| {}).unwrap();
    assert_eq!(unchanged.existing, total);
    assert_eq!(scan_writes(&db), before);
}

/// 最后一项恰好跨过进度边界时，回调发出的取消也必须可见，已公布的项目仍然在库中。
#[test]
fn scan_entries_detects_cancel_on_final_report() {
    let fixture = Fixture::new();
    let rule = source(fixture.directory("来源"));
    fixture.directory("来源/最后一项");
    let state = scan_state(&fixture, vec![rule.clone()]);
    let db = count_scan_writes(&fixture);
    let mut progress = Progress {
        processed: SCAN_BATCH_SIZE - 1,
        ..Default::default()
    };
    scan_entries(&state, &rule, &mut progress, |event| {
        assert_eq!(event.added, 1);
        state.cancel.store(true, Ordering::Relaxed);
    })
    .unwrap();
    assert!(progress.cancelled);
    assert_eq!(progress.added, saved_scan_snapshot(&db).projects.len());
    assert_eq!(scan_writes(&db), 1);
}

/// 同批重复路径只创建一次，大小写不同的路径键不折叠，已有手动项目只补可用性和来源。
#[test]
fn scan_batch_deduplicates_exact_paths_and_keeps_project_details() {
    let fixture = Fixture::new();
    let mut rule = source(fixture.directory("来源"));
    let manual = fixture.directory("来源/手动");
    let project = fixture.directory("来源/Alpha");
    let ignored = fixture.directory("来源/忽略");
    // 用扫描器接收的路径字符串验证大小写，不要求文件系统允许创建仅大小写不同的两个目录。
    rule.ignored = vec![ignored.clone(), project.replace("Alpha", "alpha")];
    let state = scan_state(&fixture, vec![rule.clone()]);
    {
        let mut store = state.store.lock().unwrap();
        let mut data = store.data.clone();
        store::add_manual_project(&mut data, &manual).unwrap();
        let saved = &mut data.projects[0];
        saved.alias = "自定义名称".into();
        saved.description = "保留说明".into();
        saved.favorite = true;
        saved.available = false;
        saved.last_opened = 321;
        store.commit(data).unwrap();
    }
    let db = count_scan_writes(&fixture);
    let paths = [
        manual.clone(),
        project.clone(),
        ignored.clone(),
        manual,
        project.clone(),
        ignored,
    ];
    let counts = merge_scan_batch(&state, &rule, &paths).unwrap();
    assert_eq!((counts.added, counts.existing, counts.skipped), (1, 3, 2));
    let counts = merge_scan_batch(&state, &rule, &paths).unwrap();
    assert_eq!((counts.added, counts.existing, counts.skipped), (0, 4, 2));
    assert_eq!(scan_writes(&db), 1);
    let saved = saved_scan_snapshot(&db);
    assert_eq!(saved.projects.len(), 2);
    assert_eq!(saved.projects[1].path, project);
    let first = &saved.projects[0];
    assert_eq!(first.alias, "自定义名称");
    assert_eq!(first.description, "保留说明");
    assert!(first.favorite && first.manual && first.available);
    assert_eq!(first.last_opened, 321);
    assert_eq!(first.source_ids, [rule.id]);
}

/// 初始来源已忽略两项，首批后撤销移除。后续目录必须按恢复后的项目和忽略列表重新识别。
#[test]
fn scan_entries_respects_undo_after_starting_with_ignored_paths() {
    let fixture = Fixture::new();
    let rule = source(fixture.directory("来源"));
    fixture.directory("来源/甲");
    fixture.directory("来源/乙");
    let state = scan_state(&fixture, vec![rule.clone()]);
    scan_entries(&state, &rule, &mut Progress::default(), |_| {}).unwrap();
    let stale = {
        let mut store = state.store.lock().unwrap();
        let ids = store.data.projects.iter().map(|p| p.id.clone()).collect();
        store.commit_action(Action::RemoveProjects { ids }).unwrap();
        store.data.sources[0].clone()
    };
    assert_eq!(stale.ignored.len(), 2);
    let db = count_scan_writes(&fixture);
    let mut progress = Progress {
        processed: SCAN_BATCH_SIZE - 1,
        ..Default::default()
    };
    scan_entries(&state, &stale, &mut progress, |event| {
        assert_eq!(event.skipped, 1);
        state.store.try_lock().unwrap().undo_removal().unwrap();
    })
    .unwrap();
    assert_eq!(
        (progress.added, progress.existing, progress.skipped),
        (0, 1, 1)
    );
    let saved = saved_scan_snapshot(&db);
    assert_eq!(saved.projects.len(), 2);
    assert!(saved.sources[0].ignored.is_empty());
    assert_eq!(scan_writes(&db), 1);
}

/// 扫描在进度回调中穿插用户移除，后续命中必须遵循最新忽略项，不得重新导入。
#[test]
fn scan_entries_respects_removal_between_directories() {
    let fixture = Fixture::new();
    let rule = source(fixture.directory("来源"));
    fixture.directory("来源/甲");
    fixture.directory("来源/乙");
    let state = scan_state(&fixture, vec![rule.clone()]);
    scan_entries(&state, &rule, &mut Progress::default(), |_| {}).unwrap();

    // 进度在来源之间累计，前一来源已访问 15 个目录，本来源首个命中便触发第 16 项通知。
    let mut progress = Progress {
        processed: 15,
        ..Default::default()
    };
    scan_entries(&state, &rule, &mut progress, |event| {
        assert_eq!((event.processed, event.existing), (16, 1));
        let mut store = state.store.try_lock().expect("报告进度前应释放数据锁");
        // 一次移除两项，使测试不依赖文件系统的目录枚举顺序。
        let ids = store.data.projects.iter().map(|p| p.id.clone()).collect();
        store.commit_action(Action::RemoveProjects { ids }).unwrap();
    })
    .unwrap();
    assert_eq!(
        (progress.added, progress.existing, progress.skipped),
        (0, 1, 1)
    );
    let store = state.store.lock().unwrap();
    assert!(store.data.projects.is_empty());
    assert_eq!(store.data.sources[0].ignored.len(), 2);
}

/// 新项目提交失败时，保留原内存快照且不把失败项计为已处理成功。
#[test]
fn scan_entries_propagates_write_failure() {
    let fixture = Fixture::new();
    let rule = source(fixture.directory("来源"));
    fixture.directory("来源/项目甲");
    fixture.directory("来源/项目乙");
    let state = scan_state(&fixture, vec![rule.clone()]);
    let db = rusqlite::Connection::open(fixture.root.join("db/projects.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_write BEFORE UPDATE ON application_state BEGIN
             SELECT RAISE(ABORT, '模拟写入失败');
         END;",
    )
    .unwrap();
    let mut progress = Progress::default();
    let error = scan_entries(&state, &rule, &mut progress, |_| {}).unwrap_err();
    assert!(error.contains("模拟写入失败"));
    assert_eq!(
        (progress.processed, progress.added, progress.existing),
        (2, 0, 0)
    );
    assert!(state.store.lock().unwrap().data.projects.is_empty());
}

/// 模拟克隆结束前后的数据库写入，确认已有资料与恢复路径都保留，数据库错误也不回传给页面。
#[test]
fn clone_record_survives_sqlite_failure_and_allows_manual_recovery() {
    let fixture = Fixture::new();
    let state = scan_state(&fixture, Vec::new());
    let path = fixture.directory("克隆结果");
    let marker = PathBuf::from(&path).join("README.md");
    fs::write(&marker, "保留内容").unwrap();
    let db = rusqlite::Connection::open(fixture.root.join("db/projects.sqlite3")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER clone_fail BEFORE UPDATE ON application_state BEGIN
             SELECT RAISE(ABORT, 'private-database-detail');
         END;",
    )
    .unwrap();
    let result = crate::record_cloned_project(
        &state,
        crate::git::clone::SavedClone {
            target: PathBuf::from(&path),
            can_register: true,
        },
    );
    assert!(result.added.is_none());
    assert_eq!(result.target, path);
    assert!(result.warning.unwrap().contains("无需重新克隆"));
    assert!(!serde_json::to_string(&result)
        .unwrap()
        .contains("private-database-detail"));
    assert!(crate::registered_paths(&state).unwrap().is_empty());
    assert_eq!(fs::read_to_string(marker).unwrap(), "保留内容");
    db.execute_batch("DROP TRIGGER clone_fail").unwrap();
    let recovered = crate::register_project(&state, &path).unwrap();
    assert!(recovered.created && recovered.snapshot.projects[0].manual);
    let same = crate::record_cloned_project(
        &state,
        crate::git::clone::SavedClone {
            target: PathBuf::from(&path),
            can_register: true,
        },
    );
    assert!(same.warning.is_none());
    let added = same.added.unwrap();
    assert!(!added.created);
    assert_eq!(added.project_id, recovered.project_id);
    drop(db);
    drop(state);
    let store = Store::open(fixture.root.join("db"), None).unwrap();
    assert_eq!(store.data.projects.len(), 1);
    assert_eq!(store.data.projects[0].path, path);
}

/// 已落盘但目录或配置与预览不同，必须保留结果、说明核对步骤，并且不能写入项目数据库。
#[test]
fn clone_record_requires_review_when_final_settings_cannot_be_verified() {
    let fixture = Fixture::new();
    let state = scan_state(&fixture, Vec::new());
    let target = PathBuf::from(fixture.directory("待核对的副本"));
    let marker = target.join("说明.md");
    fs::write(&marker, "已保存").unwrap();
    let result = crate::record_cloned_project(
        &state,
        crate::git::clone::SavedClone {
            target: target.clone(),
            can_register: false,
        },
    );
    assert_eq!(PathBuf::from(&result.target), target);
    assert!(result.added.is_none());
    let warning = result.warning.unwrap();
    assert!(
        warning.contains("origin")
            && warning.contains("手动添加")
            && warning.contains("无需重新克隆")
    );
    assert!(crate::registered_paths(&state).unwrap().is_empty());
    assert_eq!(fs::read_to_string(marker).unwrap(), "已保存");
    drop(state);
    assert!(Store::open(fixture.root.join("db"), None)
        .unwrap()
        .data
        .projects
        .is_empty());
}

/// Windows 目录枚举返回的元数据必须保留隐藏和重解析点属性，避免把联接目标引入来源。
#[cfg(windows)]
#[test]
fn scan_windows_keeps_hidden_attributes_and_rejects_junctions() {
    use std::os::windows::process::CommandExt;

    /// CREATE_NO_WINDOW 使两个只操作固定样本名称的系统命令不弹出控制台。
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let fixture = Fixture::new();
    let mut rule = source(fixture.directory("root"));
    rule.depth = 2;
    fixture.directory("root/hidden/child");
    fixture.directory("target/child");
    let visible = fixture.directory("root/visible");
    let junction = std::process::Command::new("cmd.exe")
        .current_dir(&rule.path)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["/d", "/c", "mklink", "/J", "junction", r"..\target"])
        .output()
        .unwrap();
    assert!(junction.status.success(), "{junction:?}");
    let hidden = std::process::Command::new("attrib.exe")
        .current_dir(&rule.path)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["+h", "hidden"])
        .output()
        .unwrap();
    assert!(hidden.status.success(), "{hidden:?}");
    let state = scan_state(&fixture, vec![rule.clone()]);
    let mut progress = Progress::default();
    scan_entries(&state, &rule, &mut progress, |_| {}).unwrap();
    assert_eq!(
        (progress.added, progress.skipped, progress.failed),
        (1, 2, 0)
    );
    assert_eq!(state.store.lock().unwrap().data.projects[0].path, visible);
}

/// 真正遍历磁盘以验证深度、隐藏目录、排除名、忽略项和取消。
#[test]
fn scanner_respects_depth_exclusions_and_cancellation() {
    let fixture = Fixture::new();
    fixture.directory("来源/alpha/nested");
    let beta = fixture.directory("来源/beta");
    fixture.directory("来源/Node_Modules/package");
    fixture.directory("来源/.hidden");
    let mut source = source(fixture.directory("来源"));
    let mut found = vec![];
    let mut progress = Progress::default();
    walk_source(
        &source,
        &mut progress,
        || false,
        |paths| {
            found.extend_from_slice(paths);
            Ok(BatchCounts {
                added: paths.len(),
                ..Default::default()
            })
        },
        |_| {},
    )
    .unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(progress.skipped, 2);
    source.depth = 2;
    source.ignored.push(beta);
    let state = scan_state(&fixture, vec![source.clone()]);
    let mut progress = Progress::default();
    scan_entries(&state, &source, &mut progress, |_| {}).unwrap();
    assert_eq!((progress.added, progress.skipped), (2, 3));
    assert!(state
        .store
        .lock()
        .unwrap()
        .data
        .projects
        .iter()
        .any(|p| p.path.ends_with("nested")));
    // 直接在目录边界触发取消，验证不足一批时也不必等到下一次进度通知。
    let visited = AtomicUsize::new(0);
    let mut progress = Progress::default();
    walk_source(
        &source,
        &mut progress,
        || visited.fetch_add(1, Ordering::Relaxed) >= 2,
        |paths| {
            Ok(BatchCounts {
                added: paths.len(),
                ..Default::default()
            })
        },
        |_| {},
    )
    .unwrap();
    assert!(progress.cancelled);
    assert_eq!(progress.processed, 1);
    assert_eq!(progress.added + progress.skipped, 1);
}

/// 子进程探针只由下面的启动集成测试运行，不在普通测试集中单独触发。
#[test]
#[ignore]
fn launch_probe() {
    if let Ok(path) = std::env::var("CODENEST_PROBE_FILE") {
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
    std::env::set_var("CODENEST_PROBE_FILE", &output);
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
    std::env::remove_var("CODENEST_PROBE_FILE");
}

/// 忽略父项目仍应发现其子项目，排除名称则继续阻止整棵子树。
#[test]
fn ignored_project_does_not_hide_children() {
    let fixture = Fixture::new();
    let mut origin = source(fixture.directory("来源"));
    origin.depth = 2;
    origin.ignored.push(fixture.directory("来源/parent"));
    let child = fixture.directory("来源/parent/child");
    fixture.directory("来源/target/child");
    let state = scan_state(&fixture, vec![origin.clone()]);
    let mut progress = Progress::default();
    scan_entries(&state, &origin, &mut progress, |_| {}).unwrap();
    let store = state.store.lock().unwrap();
    assert_eq!(store.data.projects.len(), 1);
    assert_eq!(store.data.projects[0].path, child);
    assert_eq!((progress.added, progress.skipped), (1, 2));
}

/// 核对手动添加的返回标识、导入等价路径去重和离线项目保留。
#[test]
fn add_and_import_respect_directory_identity() {
    let fixture = Fixture::new();
    let path = fixture.directory("project");
    let alias = format!("{path}/.");
    let mut data = Snapshot::default();
    let (id, created) = store::add_manual_project(&mut data, &path).unwrap();
    assert!(created);
    assert_eq!(
        store::add_manual_project(&mut data, &alias).unwrap(),
        (id, false)
    );
    let mut duplicate = data.projects[0].clone();
    duplicate.id = "duplicate".into();
    duplicate.path = alias;
    data.projects.push(duplicate);
    assert!(store::prepare_import(data.clone()).is_err());
    data.projects[1].path = fixture.root.join("offline").to_string_lossy().into_owned();
    let result = store::prepare_import(data).unwrap();
    assert!(result.projects[0].available);
    assert!(!result.projects[1].available);
}

/// 从真实启动失败到工作台刷新恢复，同一条手动记录应保留最近打开时间和备注。
#[test]
fn missing_manual_project_recovers_on_refresh() {
    let fixture = Fixture::new();
    let path = fixture.directory("manual");
    let mut store = Store::open(fixture.root.join("db"), None).unwrap();
    let mut data = store.data.clone();
    let (id, _) = store::add_manual_project(&mut data, &path).unwrap();
    data.projects[0].last_opened = 123;
    data.projects[0].alias = "原别名".into();
    data.tools[0].enabled = true;
    data.tools[0].program = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let tool_id = data.tools[0].id.clone();
    store.commit(data).unwrap();
    let state = crate::AppState {
        store: std::sync::Mutex::new(store),
        operation_busy: Default::default(),
        cancel: Default::default(),
        scan: Default::default(),
    };
    fs::remove_dir(&path).unwrap();
    assert!(crate::open_stored_project(&state, &id, &tool_id)
        .unwrap_err()
        .contains("目录不可用"));
    assert!(!state.store.lock().unwrap().data.projects[0].available);
    fixture.directory("manual");
    crate::scanner::refresh_availability(&state, |p| p.source_ids.is_empty(), Path::is_dir)
        .unwrap();
    let store = state.store.lock().unwrap();
    let project = &store.data.projects[0];
    assert!(project.available);
    assert_eq!(
        (project.last_opened, project.alias.as_str()),
        (123, "原别名")
    );
}

/// 一个线程持有扫描或导入资格时，另一个请求立即失败；持有者退出后可以重试。
#[test]
fn scan_and_import_cannot_overlap() {
    let busy = std::sync::Arc::default();
    let first = crate::WorkspaceOperation::begin(&busy).unwrap();
    let other = busy.clone();
    std::thread::spawn(move || assert!(crate::WorkspaceOperation::begin(&other).is_err()))
        .join()
        .unwrap();
    drop(first);
    assert!(crate::WorkspaceOperation::begin(&busy).is_ok());
}
