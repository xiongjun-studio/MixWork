use crate::providers::catalog::{self, Catalog, Spec};
use crate::{
    analysis, providers,
    storage::{self, Folder, Storage},
    store::{Run, Store},
    team,
};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Channels {
        id: String,
    },
    ChannelChange {
        id: String,
        version: i64,
        change: crate::store::channels::Change,
    },
    ChannelInput {
        id: String,
        key: String,
        revision: i64,
        input: crate::store::channels::Input,
    },
    Memory {
        id: String,
    },
    MemoryChange {
        id: String,
        revision: i64,
        change: crate::store::memory::Change,
    },
    Artifacts {
        id: String,
    },
    ArtifactSearch {
        id: String,
        query: String,
    },
    ArtifactRead {
        id: String,
        key: String,
        version: i64,
    },
    ArtifactExport {
        id: String,
        key: String,
        version: i64,
    },
    ArtifactChange {
        id: String,
        revision: i64,
        change: crate::store::artifacts::Change,
    },
    ArtifactPreview {
        id: String,
        revision: i64,
        rules: crate::store::artifacts::Rules,
        existing: bool,
    },
    SkillDemo {
        nonce: String,
    },
    SkillStop {
        id: String,
        provider: String,
        origin: i64,
        revision: i64,
    },
    GoalCreate {
        spec: crate::store::goals::GoalSpec,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::store::Attachment>,
    },
    GoalControl {
        id: String,
        version: i64,
        action: String,
    },
    GoalNote {
        id: String,
        version: i64,
        note: String,
    },
    Watch {
        limit: Option<i64>,
    },
    WatchSet {
        enabled: bool,
        period: i64,
        hours: Option<i64>,
        version: i64,
    },
    WatchCheck,
    WatchHandled {
        run: String,
        note: String,
    },
    Providers,
    ProviderCatalog,
    ProviderSave {
        revision: i64,
        id: Option<String>,
        spec: Spec,
    },
    ProviderTest {
        revision: i64,
        id: String,
    },
    ProviderRemove {
        revision: i64,
        id: String,
    },
    StorageHold,
    StorageInfo,
    StorageExports {
        enabled: bool,
    },
    StorageOpen {
        folder: Folder,
        id: Option<String>,
    },
    Overview,
    Detail {
        id: String,
    },
    Event {
        id: String,
        seq: i64,
    },
    Log {
        before: Option<i64>,
        q: String,
    },
    Verify,
    Export {
        id: Option<String>,
    },
    Submit {
        item: Option<String>,
        input: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<crate::store::Attachment>,
        provider: String,
        nonce: String,
        #[serde(default)]
        collaborate: bool,
        reviewer: Option<String>,
    },
    Archive {
        id: String,
    },
    Restore {
        id: String,
    },
    Decide {
        id: String,
        answer: String,
    },
    Cancel {
        id: String,
    },
}

fn clock() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn available(catalog: &Catalog) -> std::collections::HashSet<String> {
    provider_list(catalog)
        .into_iter()
        .filter(|p| p["available"] == true)
        .filter_map(|p| p["id"].as_str().map(String::from))
        .collect()
}

fn validate_providers(
    catalog: &Catalog,
    primary: &str,
    reviewer: Option<&str>,
    team: bool,
) -> Result<()> {
    let models = provider_list(catalog);
    let supports = |id: &str| {
        models
            .iter()
            .any(|m| m["id"] == id && m["available"] == true && (!team || m["structured"] != false))
    };
    ensure!(
        supports(primary),
        "所选服务不可用或不支持此任务，请检查运行设置。"
    );
    if let Some(id) = reviewer {
        ensure!(
            team && primary != "preview" && id != "preview" && id != primary && supports(id),
            "交叉复核仅限自主协作或长期目标，请选择另一项可用的真实服务。"
        );
    }
    Ok(())
}

fn provider_list(catalog: &Catalog) -> Vec<Value> {
    let mut options = providers::list_providers();
    catalog.extend(&mut options);
    options.push(json!({"id":"preview","label":"本地演示","available":true,"detail":"本地规则整理，不调用模型"}));
    options
}

// A read-only SQLite backup includes committed WAL entries. Never make a copy
// of queued commands that could later run twice under two different owners.
fn import_once(source: &Path, dir: &Path, target: &Path) -> Result<()> {
    ensure!(!target.exists(), "目标数据已存在，未覆盖任何记录。");
    let tmp = tempfile::tempdir_in(dir)?;
    let copy = tmp.path().join("snapshot.sqlite");
    let src = Connection::open_with_flags(
        source.join("mixwork.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .context("无法打开原工作台数据库")?;
    src.backup(rusqlite::MAIN_DB, &copy, None)?;
    {
        let db = Connection::open(&copy)?;
        let active: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE status IN ('queued','running'))",
            [],
            |r| r.get(0),
        )?;
        ensure!(
            !active,
            "原工作台还有未结束的任务。请等待任务结束后再导入。"
        );
        ensure!(
            db.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? == "ok",
            "数据库检查未通过。"
        );
    }
    {
        let mut store = Store::open(&copy, false)?;
        ensure!(
            store.goal_deadline()?.is_none(),
            "原工作台仍有长期目标在运行。请先暂停这些目标，避免在两个工作台重复执行。"
        );
        ensure!(store.verify()?["ok"] == true, "原有操作记录未通过校验。");
    }
    fs::hard_link(copy, target).context("无法创建桌面数据副本，原始数据未修改")?;
    Ok(())
}

fn export_file(dir: &Path, data: Value, single: bool) -> Result<String> {
    fs::create_dir_all(dir)?;
    let kind = if single { "item" } else { "log" };
    let filename = format!(
        "MixWork-{kind}-{}-{}.json",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        &uuid::Uuid::new_v4().to_string()[..8]
    );
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut out = BufWriter::new(&mut tmp);
        serde_json::to_writer_pretty(&mut out, &data)?;
        out.flush()?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dir.join(&filename))?;
    Ok(filename)
}

struct Inner {
    catalog: Catalog,
    db: Store,
    _owner: Connection,
    active: HashMap<String, Arc<AtomicBool>>,
    stopping: bool,
    pending_check: bool,
}

pub struct Workspace {
    inner: Mutex<Inner>,
    ready: Condvar,
    service_free: Condvar,
    monitor: Condvar,
    goals: Condvar,
    storage: Storage,
    changed: Box<dyn Fn() + Send + Sync>,
}

impl Workspace {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn dispatch(&self, request: Request) -> Result<Value> {
        use Request::*;
        let id = match request {
            Memory { id } => return self.lock().db.memory(&id),
            MemoryChange {
                id,
                revision,
                change,
            } => {
                let mut state = self.lock();
                let run = state.db.pending_run(&id)?;
                let data = state.db.memory_change(&id, revision, change)?;
                if let Some(signal) = run.and_then(|rid| state.active.get(&rid)) {
                    signal.store(true, Ordering::Release);
                }
                drop(state);
                self.goals.notify_one();
                (self.changed)();
                return Ok(data);
            }
            Artifacts { id } => return self.lock().db.artifacts(&id),
            ArtifactSearch { id, query } => return self.lock().db.artifact_search(&id, &query),
            ArtifactRead { id, key, version } => {
                return self.lock().db.artifact_read(&id, &key, version)
            }
            ArtifactPreview {
                id,
                revision,
                rules,
                existing,
            } => {
                return self
                    .lock()
                    .db
                    .artifact_preview(&id, revision, &rules, existing)
            }
            ArtifactChange {
                id,
                revision,
                change,
            } => {
                let snapshot = self.lock().db.artifact_change(&id, revision, change)?;
                self.goals.notify_one();
                (self.changed)();
                return Ok(snapshot);
            }
            ArtifactExport { id, key, version } => {
                let (dir, local) = self.storage.destination(Folder::Artifacts)?;
                let result = self.lock().db.artifact_read(&id, &key, version)?;
                let (label, ext) = match key.split('-').next() {
                    Some("answer") => ("分析答复", "md"),
                    Some("review") => ("复核报告", "md"),
                    Some("evidence") => ("核查引文", "json"),
                    Some("process") => ("运行摘要", "json"),
                    _ => bail!("未知成果类型"),
                };
                let name = format!(
                    "MixWork-{label}-v{version}-{}-{}.{ext}",
                    result["seq"],
                    &uuid::Uuid::new_v4().to_string()[..8]
                );
                fs::create_dir_all(&dir)?;
                let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
                tmp.write_all(result["body"].as_str().context("成果内容缺失")?.as_bytes())?;
                tmp.as_file().sync_all()?;
                tmp.persist_noclobber(dir.join(&name))
                    .context("无法保存成果，请检查导出目录权限")?;
                self.lock()
                    .db
                    .artifact_export_log(&id, &key, version, &name, &result)
                    .with_context(|| format!("已保存 {name}，但未能写入导出记录"))?;
                (self.changed)();
                return Ok(json!({"file":name,"local":local}));
            }
            SkillDemo { nonce } => {
                let id = self.lock().db.skill_demo(&nonce)?;
                self.ready.notify_one();
                id
            }
            SkillStop {
                id,
                provider,
                origin,
                revision,
            } => {
                self.lock()
                    .db
                    .stop_skill(&id, &provider, origin, revision)?;
                id
            }
            Channels { id } => return self.lock().db.channels(&id),
            ChannelChange {
                id,
                version,
                mut change,
            } => {
                let kind = if let crate::store::channels::Change::Edit { key, .. } = &change {
                    Some(self.lock().db.channel_kind(&id, key)?)
                } else {
                    None
                };
                change.prepare(kind.as_deref())?;
                let mut state = self.lock();
                let (data, cancel) = state.db.channel_change(&id, version, change)?;
                if let Some(token) = cancel.and_then(|rid| state.active.get(&rid)) {
                    token.store(true, Ordering::Release);
                }
                drop(state);
                self.goals.notify_one();
                (self.changed)();
                return Ok(data);
            }
            ChannelInput {
                id,
                key,
                revision,
                input,
            } => {
                let data = self.lock().db.channel_input(&id, &key, revision, input)?;
                if data["duplicate"] != true {
                    self.goals.notify_one();
                    (self.changed)();
                }
                return Ok(data);
            }
            GoalCreate {
                mut spec,
                origin,
                attachments,
            } => {
                let mut state = self.lock();
                validate_providers(
                    &state.catalog,
                    &spec.provider,
                    spec.reviewer.as_deref(),
                    true,
                )?;
                spec.prepare()?;
                state
                    .db
                    .create_linked_goal(&spec, origin.as_deref(), &attachments, clock())?
            }
            GoalControl {
                id,
                version,
                action,
            } => {
                let mut state = self.lock();
                if matches!(
                    action.as_str(),
                    "resume" | "renew" | "retry" | "renew_retry"
                ) {
                    let (primary, reviewer) = state.db.goal_providers(&id)?;
                    validate_providers(&state.catalog, &primary, reviewer.as_deref(), true)?;
                }
                let change = state.db.goal_control(&id, version, &action, clock())?;
                if let Some(rid) = change.cancel {
                    if let Some(token) = state.active.get(&rid) {
                        token.store(true, Ordering::Release)
                    }
                }
                id
            }
            GoalNote { id, version, note } => {
                self.lock().db.goal_note(&id, version, &note, clock())?;
                id
            }
            Watch { limit } => return self.lock().db.watch_view(limit.unwrap_or(30)),
            WatchSet {
                enabled,
                period,
                hours,
                version,
            } => {
                let mut state = self.lock();
                state
                    .db
                    .watch_set(enabled, period, hours, version, clock())?;
                state.pending_check = enabled;
                self.monitor.notify_one();
                String::new()
            }
            WatchCheck => {
                let paths = available(&self.lock().catalog);
                self.lock().db.watch_tick(clock(), true, &paths)?;
                String::new()
            }
            WatchHandled { run, note } => {
                self.lock().db.watch_handled(&run, &note, clock())?;
                String::new()
            }
            Providers => return Ok(Value::Array(provider_list(&self.lock().catalog))),
            ProviderCatalog | ProviderSave { .. } | ProviderRemove { .. } | ProviderTest { .. } => {
                let mut state = self.lock();
                let changed = !matches!(&request, ProviderCatalog);
                match request {
                    ProviderSave { revision, id, spec } => {
                        let bindings = state.db.provider_bindings()?;
                        state.catalog.save(revision, id, spec, &bindings)?;
                    }
                    ProviderRemove { revision, id } => {
                        let bindings = state.db.provider_bindings()?;
                        state.catalog.remove(revision, &id, &bindings)?;
                    }
                    ProviderTest { revision, id } => {
                        let lease = state.catalog.start_probe(revision, &id)?;
                        drop(state);
                        let health = catalog::probe(&self.storage, &id, &lease.spec);
                        state = self.lock();
                        state.catalog.end_probe(&id, health)?;
                        self.service_free.notify_all();
                    }
                    _ => {}
                }
                let data = state.catalog.view(
                    &state.db.provider_bindings()?,
                    provider_list(&state.catalog),
                )?;
                drop(state);
                if changed {
                    (self.changed)();
                }
                return Ok(data);
            }
            StorageHold => bail!("只能由桌面端发起目录操作"),
            StorageInfo => return Ok(self.storage.info()),
            StorageExports { enabled } => {
                self.storage.set_exports(enabled)?;
                return Ok(self.storage.info());
            }
            StorageOpen { folder, id } => {
                if matches!(folder, Folder::Goal) {
                    self.lock()
                        .db
                        .goal_providers(id.as_deref().context("目标不存在")?)?;
                }
                let path = self.storage.folder(folder, id.as_deref())?;
                storage::open(&path)?;
                return Ok(Value::Null);
            }
            Overview => return self.lock().db.overview(),
            Detail { id } => return self.lock().db.conversation(&id),
            Event { id, seq } => return self.lock().db.event_data(&id, seq),
            Log { before, q } => return self.lock().db.recent(before.unwrap_or(i64::MAX), &q),
            Verify => return self.lock().db.verify(),
            Export { id } => {
                let (dir, local) = self.storage.destination(if id.is_some() {
                    Folder::Archives
                } else {
                    Folder::Logs
                })?;
                let data = if let Some(ref id) = id {
                    self.lock().db.detail(id)?
                } else {
                    let mut data = self.lock().db.export()?;
                    data["exported"] = Value::String(chrono::Utc::now().to_rfc3339());
                    data
                };
                let name = export_file(&dir, data, id.is_some())
                    .context("无法保存记录，请检查导出目录权限")?;
                return Ok(json!({"file":name,"local":local}));
            }
            Submit {
                item,
                input,
                attachments,
                provider,
                nonce,
                collaborate,
                reviewer,
            } => {
                let mut state = self.lock();
                validate_providers(&state.catalog, &provider, reviewer.as_deref(), collaborate)?;
                ensure!(!state.stopping, "工作台正在退出");
                let id = state.db.submit_message(
                    item.as_deref(),
                    (&input, &attachments),
                    &provider,
                    &nonce,
                    collaborate,
                    reviewer.as_deref(),
                )?;
                self.ready.notify_one();
                id
            }
            Archive { id } => {
                self.lock().db.archive(&id, true)?;
                id
            }
            Restore { id } => {
                self.lock().db.archive(&id, false)?;
                id
            }
            Decide { id, answer } => {
                self.lock().db.decide(&id, &answer)?;
                id
            }
            Cancel { id } => {
                let mut state = self.lock();
                let rid = state.db.cancel(&id)?;
                if let Some(signal) = state.active.get(&rid) {
                    signal.store(true, Ordering::Release)
                }
                id
            }
        };
        self.goals.notify_one();
        (self.changed)();
        Ok(json!({"id":id}))
    }

    // Wait without a timer or a SQLite poll. Claim and register the cancellation
    // token under the same lock, before allowing cancel or shutdown to proceed.
    fn next(&self) -> Option<(Run, Arc<AtomicBool>)> {
        let mut state = self.lock();
        while !state.stopping {
            match state.db.claim() {
                Ok(Some(run)) => {
                    let stop = Arc::new(AtomicBool::new(false));
                    state.active.insert(run.id.clone(), Arc::clone(&stop));
                    return Some((run, stop));
                }
                Ok(None) => state = self.ready.wait(state).unwrap_or_else(|p| p.into_inner()),
                Err(e) => {
                    eprintln!("读取分析队列失败，稍后重试。{e}");
                    state = self
                        .ready
                        .wait_timeout(state, Duration::from_secs(3))
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                }
            }
        }
        None
    }

    fn run(&self, r: &Run, cancel: &AtomicBool, raw: &mut Option<String>) -> Result<Value> {
        let context = self.lock().db.team_context(r)?;
        if let Some(data) = context {
            let driver = TeamDriver {
                workspace: self,
                run: r,
                reviewer: data.reviewer.clone(),
                cancel,
            };
            let answer = team::run(data, &driver)?;
            self.lock().db.checkpoint_team(r, &answer)?;
            return Ok(answer);
        }
        let (history, omitted, knowledge) = self.lock().db.prompt_material(r)?;
        if r.provider == "preview" {
            let mut answer = analysis::local_preview(&r.input, &history);
            if !knowledge.is_empty() {
                let records = knowledge
                    .iter()
                    .map(|x| {
                        format!(
                            "{} · {}",
                            x["subject"].as_str().unwrap(),
                            x["value"].as_str().unwrap()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                answer["body"] = json!(format!(
                    "{}\n\n本轮有效记忆\n{records}",
                    answer["body"].as_str().unwrap_or_default()
                ));
            }
            return Ok(answer);
        }
        let prompt = analysis::build_prompt(&r.input, &history, omitted, &knowledge);
        self.lock()
            .db
            .log(r, "prompt", "准备模型输入", &Value::String(prompt.clone()))?;
        (self.changed)();
        let answer = self.invoke(r, &r.provider, "chat", cancel, &prompt);
        let visible = analysis::safe_text(&answer?);
        // When watching, checkpoint only a successful CLI's final, filtered
        // output. A partial stream, stderr or unsuccessful exit never qualifies.
        let saved = self.lock().db.checkpoint_answer(r, &visible);
        let result = analysis::parse_result(&visible);
        if !matches!(saved, Ok(true)) {
            // Normal finish also persists the output if checkpointing was off
            // or failed. Keep the existing atomic write/retry path.
            *raw = Some(visible);
        }
        result
    }

    fn invoke(
        &self,
        r: &Run,
        provider: &str,
        stage: &str,
        cancel: &AtomicBool,
        prompt: &str,
    ) -> Result<String> {
        ensure!(!cancel.load(Ordering::Acquire), "本轮已取消");
        let mut state = self.lock();
        let lease = if provider.starts_with("mw.") {
            loop {
                ensure!(
                    !state.stopping && !cancel.load(Ordering::Acquire),
                    "本轮已取消"
                );
                if let Some(permit) = state.catalog.lease(provider, stage)? {
                    break Some(permit);
                }
                state = self
                    .service_free
                    .wait_timeout(state, Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        } else {
            None
        };
        state.db.guard_goal(r)?;
        state.db.check_memory(r)?;
        drop(state);
        let mut journal_error = None;
        let answer = providers::run_provider(
            &self.storage,
            provider,
            lease.as_ref().map(|l| &l.spec),
            stage,
            prompt,
            cancel,
            |title, detail| {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                if let Err(err) =
                    self.lock()
                        .db
                        .log_as(r, provider, "cli", title, &Value::String(detail.into()))
                {
                    journal_error = Some(err);
                    cancel.store(true, Ordering::Release);
                }
                (self.changed)();
            },
        );
        if lease.is_some() {
            drop(lease);
            self.service_free.notify_all();
        }
        if let Some(e) = journal_error {
            bail!("无法记录模型调用。{e}")
        }
        answer
    }

    // Keep workers and the scheduler out while the native host snapshots the
    // journal, model catalog and folders. The event loop also stops mutations.
    pub fn hold_storage(&self) -> Result<impl Drop + '_> {
        let state = self.lock();
        ensure!(state.active.is_empty(), "请等待正在分析的任务结束。");
        ensure!(
            state.db.watch_deadline()?.is_none() && state.db.goal_deadline()?.is_none(),
            "请暂停长期目标并关闭运行值守，再操作工作目录。"
        );
        Ok(state)
    }

    pub fn watching(&self) -> bool {
        let state = self.lock();
        !matches!(state.db.watch_deadline(), Ok(None))
            || !matches!(state.db.goal_deadline(), Ok(None))
    }

    fn goal_loop(&self) {
        let mut state = self.lock();
        let mut check_files = 0;
        while !state.stopping {
            let at = clock();
            if at >= check_files {
                check_files = at + 60_000;
                match state.db.archive_due(at) {
                    Ok(true) => {
                        check_files = at + 1000;
                        drop(state);
                        (self.changed)();
                        state = self.lock();
                        continue;
                    }
                    Ok(false) => {}
                    Err(e) => eprintln!("自动归档暂时中断，将稍后重试。{e}"),
                }
            }
            let wait = match state.db.goal_deadline() {
                Ok(None) => 60_000,
                Ok(Some(due)) if due > at => (due - at).min(60_000),
                Ok(Some(_)) => {
                    match state.db.goal_wake(at) {
                        Ok(Some(job)) => {
                            // Disk reads must not block cancel, expiry checks on
                            // dispatch, or unrelated workers holding the store.
                            drop(state);
                            let material = job.observe();
                            state = self.lock();
                            if state.stopping {
                                break;
                            }
                            match state.db.goal_apply(job, material, clock()) {
                                Ok(change) => {
                                    if let Some(rid) = change.cancel {
                                        if let Some(token) = state.active.get(&rid) {
                                            token.store(true, Ordering::Release)
                                        }
                                    }
                                    if change.changed {
                                        self.ready.notify_one();
                                        drop(state);
                                        (self.changed)();
                                        state = self.lock();
                                    }
                                    continue;
                                }
                                Err(e) => {
                                    eprintln!("目标观察失败，将稍后重试。{e}");
                                    10_000
                                }
                            }
                        }
                        _ => 1_000,
                    }
                }
                Err(_) => 10_000,
            };
            state = self
                .goals
                .wait_timeout(
                    state,
                    Duration::from_millis(wait.min((check_files - at).max(1)) as u64),
                )
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    // A committed result wakes this loop. Absolute deadlines survive restarts.
    // Spurious wakeups and sleep/resume always re-evaluate the stored deadline.
    fn watch_loop(&self) {
        let mut state = self.lock();
        while !state.stopping {
            match state.db.watch_deadline() {
                Ok(None) => {
                    state = self.monitor.wait(state).unwrap_or_else(|p| p.into_inner());
                    continue;
                }
                Ok(Some(due)) if !state.pending_check && due > clock() => {
                    let wait = (due - clock()).clamp(1, 60_000) as u64;
                    state = self
                        .monitor
                        .wait_timeout(state, Duration::from_millis(wait))
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                    continue;
                }
                _ => {}
            }
            state.pending_check = false;
            drop(state);
            let paths = available(&self.lock().catalog);
            state = self.lock();
            if state.stopping {
                break;
            }
            match state.db.watch_tick(clock(), false, &paths) {
                Ok(true) => {
                    drop(state);
                    (self.changed)();
                    state = self.lock();
                }
                Ok(false) => {}
                Err(e) => {
                    eprintln!("本地检查暂时失败，将重试。{e}");
                    state.pending_check = true;
                    state = self
                        .monitor
                        .wait_timeout(state, Duration::from_secs(10))
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                }
            }
        }
    }

    fn worker(&self) {
        while let Some((r, cancel)) = self.next() {
            (self.changed)();
            let mut raw = None;
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.run(&r, &cancel, &mut raw)
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("本轮分析异常中断，已保留原始输入。")));
            let mut state = self.lock();
            if let Err(err) = &result {
                if let Some(issue) = err.downcast_ref::<providers::DeliveryIssue>() {
                    if let Err(e) =
                        state
                            .db
                            .log(&r, "delivery", "核对命令状态", &json!({"reason":issue.0}))
                    {
                        eprintln!("无法保存送达证据，按未知状态处理。{e}");
                    }
                }
            }
            let (status, error, answer) = match result {
                Ok(value) => ("done", String::new(), Some(value)),
                Err(_) if state.stopping => ("failed", "工作台退出，本轮分析已中断。".into(), None),
                Err(err) => ("failed", err.to_string().chars().take(2000).collect(), None),
            };
            // finish is conditional on a live run. A cancellation that committed
            // while the command was exiting always wins over a late result.
            let mut retry = 0;
            while let Err(e) = state
                .db
                .finish(&r, status, &error, answer.as_ref(), raw.as_deref())
            {
                eprintln!("无法写入本轮结果。{e}");
                if state.stopping {
                    break;
                }
                retry = (retry + 1).min(5);
                state = self
                    .ready
                    .wait_timeout(state, Duration::from_secs(retry))
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            }
            state.active.remove(&r.id);
            state.pending_check = true;
            self.monitor.notify_one();
            self.goals.notify_one();
            drop(state);
            (self.changed)();
        }
    }
}

struct TeamDriver<'a> {
    workspace: &'a Workspace,
    run: &'a Run,
    reviewer: Option<String>,
    cancel: &'a AtomicBool,
}
impl team::Driver for TeamDriver<'_> {
    fn record(&self, kind: &str, title: &str, detail: &Value) -> Result<()> {
        ensure!(!self.cancel.load(Ordering::Acquire), "协作已停止");
        let actor = if matches!(kind, "team_step" | "team_reply") {
            detail["provider"].as_str().unwrap_or(&self.run.provider)
        } else {
            &self.run.provider
        };
        self.workspace
            .lock()
            .db
            .log_as(self.run, actor, kind, title, detail)?;
        (self.workspace.changed)();
        Ok(())
    }
    fn infer(&self, provider: &str, stage: &str, prompt: &str) -> Result<String> {
        ensure!(
            provider == self.run.provider || self.reviewer.as_deref() == Some(provider),
            "未授权的协作服务"
        );
        self.workspace
            .invoke(self.run, provider, stage, self.cancel, prompt)
    }
}

pub struct Pool {
    pub workspace: Arc<Workspace>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}
impl Pool {
    pub fn start(
        dir: &Path,
        import: Option<&Path>,
        downloads: Option<PathBuf>,
        seed: bool,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(dir).context("无法创建工作台数据目录")?;
        let owner = Connection::open(dir.join("owner.sqlite"))?;
        owner
            .execute_batch("PRAGMA busy_timeout=100; BEGIN IMMEDIATE")
            .context("此数据目录已在使用。请切换到已打开的工作台，或先关闭另一实例。")?;
        let file = dir.join("mixwork.sqlite");
        if let Some(source) = import {
            import_once(source, dir, &file)?;
        }
        let db = Store::open(&file, seed).context("无法打开工作台数据库")?;
        let workspace = Arc::new(Workspace {
            inner: Mutex::new(Inner {
                catalog: Catalog::open(dir),
                db,
                _owner: owner,
                active: HashMap::new(),
                stopping: false,
                pending_check: true,
            }),
            ready: Condvar::new(),
            service_free: Condvar::new(),
            monitor: Condvar::new(),
            goals: Condvar::new(),
            storage: Storage::new(dir, downloads)?,
            changed: Box::new(changed),
        });
        let pool = Pool {
            workspace,
            workers: Mutex::new(Vec::new()),
        };
        for idx in 0..2 {
            let workspace = pool.workspace.clone();
            let handle = thread::Builder::new()
                .name(format!("mixwork-worker-{idx}"))
                .spawn(move || workspace.worker())?;
            pool.workers.lock().unwrap().push(handle);
        }
        let workspace = pool.workspace.clone();
        let monitor = thread::Builder::new()
            .name("mixwork-watch".into())
            .spawn(move || workspace.watch_loop())?;
        pool.workers.lock().unwrap().push(monitor);
        let workspace = pool.workspace.clone();
        let goals = thread::Builder::new()
            .name("mixwork-goals".into())
            .spawn(move || workspace.goal_loop())?;
        pool.workers.lock().unwrap().push(goals);
        Ok(pool)
    }

    pub fn shutdown(&self) {
        {
            let mut state = self.workspace.lock();
            state.stopping = true;
            for token in state.active.values() {
                token.store(true, Ordering::Release)
            }
            self.workspace.ready.notify_all();
            self.workspace.service_free.notify_all();
            self.workspace.monitor.notify_all();
            self.workspace.goals.notify_all();
        }
        for worker in self.workers.lock().unwrap().drain(..) {
            let _ = worker.join();
        }
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn send(w: &Workspace, n: usize) -> Result<String> {
        let value = w.dispatch(serde_json::from_value(json!({
            "op":"submit","input":format!("长期目标 {n}"),"item":null,
            "provider":"preview","nonce":n.to_string()
        }))?)?;
        Ok(value["id"].as_str().unwrap().to_string())
    }

    #[test]
    fn native_dispatch_wakes_workers_and_exports_without_clobbering() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let out = dir.path().join("downloads");
        let (notify, events) = mpsc::channel();
        let pool = Pool::start(dir.path(), None, Some(out.clone()), false, move || {
            let _ = notify.send(());
        })?;
        let w = &pool.workspace;
        let ids = (1..=6).map(|n| send(w, n)).collect::<Result<Vec<_>>>()?;
        assert_eq!(ids[0], send(w, 1)?);
        loop {
            let snapshot = w.dispatch(Request::Overview)?;
            let all = snapshot["items"].as_array().unwrap();
            assert_eq!(all.len(), 6);
            if all.iter().all(|v| v["state"] == "done") {
                break;
            }
            events.recv_timeout(Duration::from_secs(5))?;
        }
        let id = ids[0].clone();
        let view = w.dispatch(Request::Detail { id: id.clone() })?;
        assert_eq!(view["events"][3]["kind"], "result");
        let result = w.dispatch(Request::Export {
            id: Some(id.clone()),
        })?;
        let path = out.join(result["file"].as_str().unwrap());
        let file: Value = serde_json::from_reader(fs::File::open(&path)?)?;
        assert_eq!(file["events"][3]["detail"], view["events"][3]["detail"]);
        let name = w.dispatch(Request::Export { id: None })?;
        let log: Value =
            serde_json::from_reader(fs::File::open(out.join(name["file"].as_str().unwrap()))?)?;
        assert_eq!(log["verification"]["ok"], true);
        assert_eq!(log["verification"]["count"], 30);
        assert!(path.exists());
        w.dispatch(Request::Archive { id: id.clone() })?;
        w.dispatch(Request::Restore { id: id.clone() })?;
        assert_eq!(w.dispatch(Request::Verify)?["count"], 32);
        let snapshot = w.dispatch(Request::Artifacts { id: id.clone() })?;
        for f in snapshot["files"].as_array().unwrap() {
            let key = f["key"].as_str().unwrap().to_string();
            let content = w.dispatch(Request::ArtifactRead {
                id: id.clone(),
                key: key.clone(),
                version: 1,
            })?;
            let mut paths = Vec::new();
            for _ in 0..2 {
                let name = w.dispatch(Request::ArtifactExport {
                    id: id.clone(),
                    key: key.clone(),
                    version: 1,
                })?;
                let file = out.join(name["file"].as_str().unwrap());
                assert_eq!(fs::read_to_string(&file)?, content["body"]);
                assert_eq!(file.parent(), Some(out.as_path()));
                paths.push(file);
            }
            assert_ne!(paths[0], paths[1]);
            assert!(paths[0].exists());
        }
        assert_eq!(
            w.dispatch(Request::Artifacts { id })?["revision"],
            snapshot["revision"]
        );
        assert_eq!(w.dispatch(Request::Verify)?["count"], 36);
        Ok(())
    }

    #[test]
    fn only_one_owner_can_recover_the_journal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let start = || Pool::start(dir.path(), None, None, false, || {});
        let first = start()?;
        assert!(start().is_err());
        drop(first);
        assert!(start().is_ok());
        Ok(())
    }

    #[test]
    fn read_only_backup_sees_wal_and_refuses_pending_jobs_and_overwrites() -> Result<()> {
        let src = tempfile::tempdir()?;
        let dst = tempfile::tempdir()?;
        let mut source = Store::open(&src.path().join("mixwork.sqlite"), false)?;
        let id = source.submit(None, "需要处理的输入", "preview", "xyz")?;
        let start = || Pool::start(dst.path(), Some(src.path()), None, false, || {});
        assert!(start().is_err());
        assert!(!dst.path().join("mixwork.sqlite").exists());
        source.cancel(&id)?;
        let pool = start()?;
        assert_eq!(source.verify()?, pool.workspace.dispatch(Request::Verify)?);
        pool.workspace
            .dispatch(Request::Archive { id: id.clone() })?;
        assert_eq!(source.detail(&id)?["item"]["archived"], 0);
        drop(pool);
        assert!(start().is_err());
        Ok(())
    }

    #[test]
    fn opening_a_thread_does_not_transfer_raw_model_io() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(&dir.path().join("mixwork.sqlite"), false)?;
        let id = db.submit(None, "test", "fixture", "abc")?;
        let run = db.claim()?.unwrap();
        let big = "x".repeat(512 * 1024);
        db.log(&run, "prompt", "准备模型输入", &json!(big))?;
        db.finish(
            &run,
            "done",
            "",
            Some(&analysis::local_preview("test", &[])),
            Some(&big),
        )?;
        let small = db.conversation(&id)?;
        let full = db.detail(&id)?;
        let seq = full["events"][3]["seq"].as_i64().unwrap();
        assert!(db.event_data("other", seq).is_err());
        assert_eq!(db.event_data(&id, seq)?, big);
        assert!(small.to_string().len() < 8192);
        assert!(full.to_string().len() > 1024 * 1024);
        Ok(())
    }
}
