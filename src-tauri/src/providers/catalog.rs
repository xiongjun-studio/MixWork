//! Local executable grants never travel in task exports or imported databases.
//! The workspace mutex serializes edits with admissions. A lease outlives the lock.
use super::*;
use anyhow::Context;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{atomic::AtomicUsize, Arc},
};

#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq)]
pub enum Protocol {
    #[default]
    #[serde(rename = "text")]
    Text,
    #[serde(rename = "mixwork.provider/v1")]
    V1,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Spec {
    pub label: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub protocol: Protocol,
    pub structured: bool,
    deployment: String,
    pub timeout_seconds: u16,
    max_concurrency: usize,
    enabled: bool,
}

pub(super) fn clean(s: &str) -> bool {
    !s.trim().is_empty()
        && !s
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}
pub(super) fn validate_args(args: &[String]) -> Result<()> {
    ensure!(
        args.len() <= 32 && args.iter().all(|a| clean(a) && a.len() <= 2048),
        "最多 32 个参数，每个最多 2048 字节，不能包含控制字符。"
    );
    static SECRET: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:^|[\s_-])(?:api[-_]?key|(?:access[-_]?|auth[-_]?)?token|password|secret|authorization)(?:$|[:=\s])|(?:^|[=\s])(?:sk-[a-z0-9]{8}|bearer\s)|://[^/ ]+:[^/ ]+@").unwrap()
    });
    ensure!(
        !args.iter().any(|a| SECRET.is_match(a)),
        "参数会保存在本机，请移除密钥或令牌，改用 CLI 自带的登录方式。"
    );
    Ok(())
}
impl Spec {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            clean(&self.label) && self.label.encode_utf16().count() <= 64,
            "服务名称应为 1–64 个字符。"
        );
        let path = self.command.to_str().unwrap_or_default();
        ensure!(
            self.command.is_absolute() && clean(path) && path.len() <= 4096,
            "请填写可执行文件的绝对路径。"
        );
        ensure!(
            matches!(
                self.deployment.as_str(),
                "internal" | "external" | "local" | "unspecified"
            ),
            "请选择服务位置。"
        );
        ensure!(
            (1..=900).contains(&self.timeout_seconds) && (1..=2).contains(&self.max_concurrency),
            "请检查超时和并发设置。"
        );
        validate_args(&self.args)?;
        Ok(())
    }
    fn same_target(&self, other: &Self) -> bool {
        self.command.as_os_str() == other.command.as_os_str()
            && self.args == other.args
            && self.protocol == other.protocol
            && self.deployment == other.deployment
            && self.structured == other.structured
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    id: String,
    #[serde(flatten)]
    spec: Spec,
    health: Option<Value>,
    #[serde(skip)]
    calls: Arc<AtomicUsize>,
}

pub struct Lease {
    pub spec: Spec,
    calls: Arc<AtomicUsize>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.calls.fetch_sub(1, Ordering::Release);
    }
}
impl Entry {
    fn lease(&self) -> Option<Lease> {
        self.calls
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < self.spec.max_concurrency).then_some(n + 1)
            })
            .ok()?;
        Some(Lease {
            spec: self.spec.clone(),
            calls: self.calls.clone(),
        })
    }
}

pub struct Catalog {
    file: Option<Connection>,
    revision: i64,
    entries: Vec<Entry>,
    testing: Option<String>,
}
pub type Bindings = HashMap<String, bool>;

impl Catalog {
    pub fn open(dir: &Path) -> Self {
        Self::load(dir).unwrap_or(Self {
            file: None,
            revision: 0,
            entries: vec![],
            testing: None,
        })
    }
    fn load(dir: &Path) -> Result<Self> {
        let file = Connection::open(dir.join("model-services.sqlite"))?;
        file.execute_batch("CREATE TABLE IF NOT EXISTS config(singleton INTEGER PRIMARY KEY CHECK(singleton=1), revision INTEGER NOT NULL, entries TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS history(revision INTEGER PRIMARY KEY, at INTEGER NOT NULL, service TEXT NOT NULL, action TEXT NOT NULL);
        INSERT OR IGNORE INTO config VALUES(1,0,'[]');")?;
        let (revision, data): (i64, String) = file.query_row(
            "SELECT revision,entries FROM config WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let entries: Vec<Entry> = serde_json::from_str(&data)?;
        ensure!(entries.len() <= 32);
        let mut ids = HashSet::new();
        for e in &entries {
            ensure!(
                e.id.strip_prefix("mw.")
                    .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok())
                    && ids.insert(&e.id)
            );
            e.spec.validate()?;
        }
        Ok(Self {
            file: Some(file),
            revision,
            entries,
            testing: None,
        })
    }
    fn check(&self, revision: i64) -> Result<()> {
        ensure!(
            self.file.is_some(),
            "无法读取本机 model-services.sqlite，请检查文件后重新启动。原配置未覆盖。"
        );
        ensure!(
            revision == self.revision,
            "模型服务已变化，请重新打开服务管理后再试。"
        );
        Ok(())
    }
    fn commit(&mut self, entries: Vec<Entry>, id: &str, action: &str) -> Result<()> {
        let tx = self
            .file
            .as_mut()
            .context("无法保存服务设置")?
            .transaction()?;
        ensure!(
            tx.execute(
                "UPDATE config SET revision=revision+1,entries=? WHERE singleton=1 AND revision=?",
                params![serde_json::to_string(&entries)?, self.revision]
            )? == 1,
            "服务设置已变化，请重新启动。"
        );
        tx.execute(
            "INSERT INTO history VALUES(?,?,?,?)",
            params![
                self.revision + 1,
                chrono::Utc::now().timestamp_millis(),
                id,
                action
            ],
        )?;
        tx.commit()?;
        self.entries = entries;
        self.revision += 1;
        Ok(())
    }
    pub fn extend(&self, models: &mut Vec<Value>) {
        for e in &self.entries {
            let s = &e.spec;
            let available = s.enabled
                && executable(&s.command)
                && check_entry(&s.command, &s.args, true).is_ok();
            let detail = if !s.enabled {
                "已停用"
            } else if !available {
                "找不到可执行文件"
            } else if let Some(h) = &e.health {
                if h["ok"] == true {
                    "最近测试通过"
                } else {
                    "最近测试失败，请检查设置"
                }
            } else {
                "尚未测试"
            };
            models.push(json!({"id":e.id,"label":s.label,"managed":true,"structured":s.structured,"deployment":s.deployment,"available":available,"enabled":s.enabled,"detail":detail}));
        }
    }
    pub fn view(&self, bindings: &Bindings, models: Vec<Value>) -> Result<Value> {
        self.check(self.revision)?;
        let entries: Vec<_> = self
            .entries
            .iter()
            .map(|e| {
                let mut data = json!(e);
                data["available"] = json!(
                    executable(&e.spec.command)
                        && check_entry(&e.spec.command, &e.spec.args, true).is_ok()
                );
                data["bound"] = json!(bindings.contains_key(&e.id));
                data["busy"] = json!(bindings.get(&e.id) == Some(&true));
                data
            })
            .collect();
        Ok(
            json!({"revision":self.revision,"entries":entries,"models":models, "configFile":file::path().ok()}),
        )
    }
    pub fn save(
        &mut self,
        revision: i64,
        id: Option<String>,
        mut spec: Spec,
        bindings: &Bindings,
    ) -> Result<()> {
        self.check(revision)?;
        spec.label = spec.label.trim().into();
        spec.validate()?;
        let mut entries = self.entries.clone();
        ensure!(id.as_deref() != Some(""), "找不到服务");
        let id = id.unwrap_or_default();
        ensure!(
            !super::registry()
                .0
                .iter()
                .any(|p| p.label.eq_ignore_ascii_case(&spec.label))
                && spec.label != "本地演示"
                && !entries
                    .iter()
                    .any(|e| e.id != id && e.spec.label.eq_ignore_ascii_case(&spec.label)),
            "服务名称已存在，请换一个名称。"
        );
        let valid = executable(&spec.command);
        if id.is_empty() {
            check_entry(&spec.command, &spec.args, true)?;
            ensure!(entries.len() < 32, "最多添加 32 个服务。");
            ensure!(valid, "请选择可执行文件，Windows 需选择 .exe 文件。");
            let id = format!("mw.{}", uuid::Uuid::new_v4().simple());
            entries.push(Entry {
                id: id.clone(),
                spec,
                health: None,
                calls: Default::default(),
            });
            return self.commit(entries, &id, "add");
        }
        let e = entries
            .iter_mut()
            .find(|e| e.id == id)
            .context("找不到服务")?;
        ensure!(
            self.testing.as_ref() != Some(&id) && e.calls.load(Ordering::Acquire) == 0,
            "服务正在调用，请稍后再试。"
        );
        let changed = !e.spec.same_target(&spec);
        ensure!(
            !changed || !bindings.contains_key(&id),
            "已有任务绑定此服务，请另建服务或先结束任务。"
        );
        ensure!(
            spec.enabled || bindings.get(&id) != Some(&true),
            "请先暂停相关目标，等待在途任务结束并处理待裁决事项。"
        );
        ensure!(
            valid || (!changed && !spec.enabled),
            "找不到可执行文件，请检查路径和运行权限。"
        );
        if changed || spec.enabled {
            check_entry(&spec.command, &spec.args, true)?;
        }
        if changed || spec.timeout_seconds != e.spec.timeout_seconds {
            e.health = None;
        }
        let action = if !spec.enabled {
            "disable"
        } else if !e.spec.enabled {
            "enable"
        } else {
            "edit"
        };
        e.spec = spec;
        self.commit(entries, &id, action)
    }
    pub fn remove(&mut self, revision: i64, id: &str, bindings: &Bindings) -> Result<()> {
        self.check(revision)?;
        ensure!(
            !bindings.contains_key(id),
            "仍有任务绑定此服务，请先结束相关任务。"
        );
        let mut entries = self.entries.clone();
        let i = entries
            .iter()
            .position(|e| e.id == id)
            .context("找不到服务")?;
        ensure!(
            entries[i].calls.load(Ordering::Acquire) == 0 && self.testing.as_deref() != Some(id),
            "服务正在调用，请稍后再试。"
        );
        entries.remove(i);
        self.commit(entries, id, "remove")
    }
    pub fn lease(&self, id: &str, stage: &str) -> Result<Option<Lease>> {
        let e = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .context("本机未配置此模型服务，请检查运行设置。")?;
        ensure!(e.spec.enabled, "服务已停用，请在运行设置中启用。");
        ensure!(stage == "chat" || e.spec.structured, "该服务仅支持对话。");
        Ok(e.lease())
    }
    pub fn start_probe(&mut self, revision: i64, id: &str) -> Result<Lease> {
        self.check(revision)?;
        ensure!(self.testing.is_none(), "已有服务正在测试，请稍后再试。");
        let e = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .context("找不到服务")?;
        let lease = e.lease().context("服务正在调用，请稍后再试。")?;
        self.testing = Some(id.to_owned());
        Ok(lease)
    }
    pub fn end_probe(&mut self, id: &str, health: Value) -> Result<()> {
        self.testing = None;
        let mut entries = self.entries.clone();
        let e = entries
            .iter_mut()
            .find(|e| e.id == id)
            .context("找不到服务")?;
        let action = if health["ok"] == true {
            "test_ok"
        } else {
            "test_failed"
        };
        e.health = Some(health);
        self.commit(entries, id, action)
    }
}

pub fn probe(storage: &crate::storage::Storage, id: &str, spec: &Spec) -> Value {
    let start = Instant::now();
    let prompt = if spec.structured {
        r#"仅返回 JSON 对象 {"ok":true}，不要访问任何文件或工具。"#
    } else {
        "仅返回 OK，不要访问任何文件或工具。"
    };
    let result = run_provider(
        storage,
        id,
        Some(spec),
        "probe",
        prompt,
        &AtomicBool::new(false),
        |_, _| {},
    );
    let (ok, message) = match result {
        Ok(ref value)
            if spec.structured
                && serde_json::from_str::<Value>(value).ok() == Some(json!({"ok":true})) =>
        {
            (true, "已收到预期的 JSON 答复。".into())
        }
        Ok(ref value) if !spec.structured && value.trim() == "OK" => (true, "已收到 OK。".into()),
        Ok(_) if spec.structured => (false, r#"请检查输出格式，应只返回 {"ok":true}。"#.into()),
        Ok(_) => (false, "请检查输出格式，应只返回 OK。".into()),
        Err(err) => (false, err.to_string()),
    };
    json!({"at":chrono::Utc::now().timestamp_millis(),"ok":ok,"message":message,"elapsedMs":start.elapsed().as_millis()})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn spec() -> Spec {
        serde_json::from_value(json!({"label":"内部模型","command":env::current_exe().unwrap(),"args":["--batch"],
          "protocol":"mixwork.provider/v1","structured":true,"deployment":"internal","timeoutSeconds":60,"maxConcurrency":1,"enabled":true})).unwrap()
    }

    #[test]
    fn restart_retains_grant_and_health_without_reuse_of_ids() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bindings = Bindings::new();
        let mut c = Catalog::open(dir.path());
        c.save(0, None, spec(), &bindings)?;
        let id = c.entries[0].id.clone();
        let permit = c.start_probe(1, &id)?;
        assert!(c.lease(&id, "plan")?.is_none());
        assert!(c.remove(1, &id, &bindings).is_err());
        drop(permit);
        c.end_probe(
            &id,
            json!({"ok":true,"at":1,"elapsedMs":3,"message":"通过"}),
        )?;
        drop(c);
        let mut c = Catalog::load(dir.path())?;
        assert_eq!(c.revision, 2);
        assert_eq!(c.entries[0].health.as_ref().unwrap()["ok"], true);
        let mut changed = spec();
        changed.max_concurrency = 2;
        c.save(2, Some(id.clone()), changed, &bindings)?;
        let first = c.lease(&id, "chat")?.unwrap();
        let second = c.lease(&id, "review")?.unwrap();
        assert!(c.lease(&id, "chat")?.is_none());
        drop((first, second));
        c.remove(3, &id, &bindings)?;
        c.save(4, None, spec(), &bindings)?;
        assert!(c.lease(&id, "chat").is_err());
        let actions: String =
            c.file
                .unwrap()
                .query_row("SELECT group_concat(action,',') FROM history", [], |r| {
                    r.get(0)
                })?;
        assert_eq!(actions, "add,test_ok,edit,remove,add");
        Ok(())
    }

    #[test]
    fn unreadable_registry_is_not_replaced() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("model-services.sqlite");
        fs::write(&file, "unreadable")?;
        let mut c = Catalog::open(dir.path());
        assert!(c.save(0, None, spec(), &Bindings::new()).is_err());
        assert_eq!(fs::read_to_string(&file)?, "unreadable");
        Ok(())
    }

    #[test]
    fn arguments_must_be_literal_and_bounded() {
        for arg in [
            "--password=12345",
            "--token",
            "--api-key",
            "--access_token=secret",
            "--auth-token",
            "https://u:p@localhost",
            "bad\nargs",
            "hidden\u{202e}exe",
        ] {
            let mut s = spec();
            s.args = vec![arg.to_owned()];
            assert!(s.validate().is_err(), "{arg}");
        }
        let mut s = spec();
        s.args = vec!["--limit".into(), "20".into(), "file with spaces".into()];
        assert!(s.validate().is_ok());
        s.max_concurrency = 3;
        assert!(s.validate().is_err());
    }
}
