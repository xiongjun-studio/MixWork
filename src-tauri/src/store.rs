//! Durable MixWork journal. The owning process must hold the data-directory lock
//! before opening a store, as opening recovers interrupted runs.
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{
    params, types::ValueRef, Connection, OptionalExtension, Params, Row, Transaction,
    TransactionBehavior,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[path = "abilities.rs"]
mod abilities;
#[path = "artifacts.rs"]
pub mod artifacts;
#[path = "channels.rs"]
pub mod channels;
#[path = "discovery.rs"]
mod discovery;
#[path = "goal_metrics.rs"]
mod goal_metrics;
#[path = "goals.rs"]
pub mod goals;
#[path = "memory.rs"]
pub mod memory;
#[path = "watch.rs"]
mod watch;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS items (
        id TEXT PRIMARY KEY, title TEXT, summary TEXT, state TEXT, icon TEXT, channel TEXT, archived INTEGER DEFAULT 0,
        created INTEGER, updated INTEGER, question TEXT DEFAULT '', options TEXT DEFAULT '[]', error TEXT DEFAULT ''
    );
    CREATE TABLE IF NOT EXISTS runs (
        id TEXT PRIMARY KEY, item TEXT REFERENCES items(id), provider TEXT, input TEXT, created INTEGER, status TEXT, ended INTEGER
    );
    CREATE INDEX IF NOT EXISTS runs_item ON runs(item);
    CREATE INDEX IF NOT EXISTS ended_runs ON runs(ended) WHERE ended IS NOT NULL;
    CREATE INDEX IF NOT EXISTS runs_pending ON runs(status) WHERE status IN ('running','queued');
    CREATE TABLE IF NOT EXISTS events (
        seq INTEGER PRIMARY KEY, item TEXT REFERENCES items(id), run TEXT, at INTEGER, actor TEXT, kind TEXT, title TEXT, detail TEXT, prev TEXT, hash TEXT
    );
    CREATE INDEX IF NOT EXISTS event_run ON events(run,kind);
    CREATE INDEX IF NOT EXISTS goal_actions ON events(at)
        WHERE kind IN ('goal_note','decision','goal_control');
    CREATE INDEX IF NOT EXISTS event_item ON events(item,seq);
    CREATE INDEX IF NOT EXISTS visible_history ON events(item,seq,run,kind)
        WHERE kind IN ('input','result','decision','source');
    CREATE INDEX IF NOT EXISTS team_history ON events(item,actor,seq DESC) WHERE kind='team_round';
    CREATE INDEX IF NOT EXISTS skill_stops ON events(item,seq DESC) WHERE kind='skill_stop';
    CREATE INDEX IF NOT EXISTS run_item ON runs(item);
    CREATE INDEX IF NOT EXISTS run_status ON runs(status);
    CREATE INDEX IF NOT EXISTS item_updated ON items(updated);
    CREATE TABLE IF NOT EXISTS requests (channel TEXT, nonce TEXT, digest TEXT, item TEXT, PRIMARY KEY(channel,nonce));
    CREATE TRIGGER IF NOT EXISTS no_update BEFORE UPDATE ON events BEGIN SELECT RAISE(ABORT,'append only'); END;
    CREATE TRIGGER IF NOT EXISTS no_delete BEFORE DELETE ON events BEGIN SELECT RAISE(ABORT,'append only'); END;
";

#[derive(Debug, Clone)]
pub struct Run {
    pub id: String,
    pub item: String,
    pub provider: String,
    pub input: String,
}

impl Run {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            item: row.get("item")?,
            provider: row.get("provider")?,
            input: row.get("input")?,
        })
    }
}

pub struct Store {
    db: Connection,
    metrics: Option<goal_metrics::Cache>,
}

fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

// Limits use UTF-16 units like the web app, without splitting a surrogate pair.
fn prefix(text: &str, mut limit: usize) -> &str {
    for (index, ch) in text.char_indices() {
        if limit < ch.len_utf16() {
            return &text[..index];
        }
        limit -= ch.len_utf16();
    }
    text
}

fn digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}

fn append(
    tx: &Transaction<'_>,
    item: &str,
    run: Option<&str>,
    actor: &str,
    kind: &str,
    title: &str,
    detail: &Value,
) -> Result<()> {
    let prev: String = tx
        .query_row(
            "SELECT hash FROM events ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_default();
    let at = now()?;
    // Match JSON.stringify([..., JSON.stringify(detail), prev]) in lib/store.mjs.
    let detail = detail.to_string();
    let hash = digest(&json!([item, run, at, actor, kind, title, detail, prev]));
    tx.execute(
        "INSERT INTO events(item,run,at,actor,kind,title,detail,prev,hash)
                VALUES(?,?,?,?,?,?,?,?,?)",
        params![item, run, at, actor, kind, title, detail, prev, hash],
    )?;
    Ok(())
}

fn seed(tx: &Transaction<'_>) -> Result<()> {
    let docs = [
        (
            "MixWork.md",
            "产品持续演进框架",
            "让 AI 从原始想法出发，自主评估、交付并验证结果。",
            "orbit",
            include_str!("../../MixWork.md"),
        ),
        (
            "MixWork-Agents.md",
            "Agent 群体的自组织与协作",
            "多个长期成员共同决策，按议题选择负责人，动态装配工具与技能。",
            "network",
            include_str!("../../MixWork-Agents.md"),
        ),
        (
            "MixWork-Origin.md",
            "长期任务与 Agent 的生命周期",
            "从一句想法开始，按工作需要创建、保留或释放成员。",
            "sprout",
            include_str!("../../MixWork-Origin.md"),
        ),
        (
            "MixWork-Runtime.md",
            "基础运行层与故障恢复",
            "当所有 Agent 退出后，如何继续感知变化、唤醒任务并恢复运行？",
            "layers",
            include_str!("../../MixWork-Runtime.md"),
        ),
    ];
    let at = now()?;
    for (n, (file, title, summary, icon, text)) in docs.iter().enumerate() {
        let id = format!("design-{}", n + 1);
        let version = format!("v0.{}", n + 1);
        tx.execute(
            "INSERT INTO items(id,title,summary,state,icon,channel,created,updated)
                    VALUES(?,?,?,'draft',?,'project',?,?)",
            params![id, title, summary, icon, at, at],
        )?;
        append(
            tx,
            &id,
            None,
            "项目文档",
            "source",
            &format!("导入设计草案 {version}"),
            &json!({"file":file,"text":text,"version":version}),
        )?;
    }
    Ok(())
}

// Exports retain the exact serialized detail string used by both journal verifiers.
fn row_json(row: &Row<'_>) -> Result<Value> {
    let mut map = Map::new();
    for i in 0..row.as_ref().column_count() {
        let value = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => Value::from(n),
            ValueRef::Text(bytes) => Value::from(std::str::from_utf8(bytes)?),
            _ => bail!("不支持的数据库字段类型"),
        };
        map.insert(row.as_ref().column_name(i)?.into(), value);
    }
    Ok(Value::Object(map))
}

fn rows(db: &Connection, sql: &str, args: impl Params) -> Result<Vec<Value>> {
    let mut stmt = db.prepare(sql)?;
    let mut cursor = stmt.query(args)?;
    let mut out = Vec::new();
    while let Some(row) = cursor.next()? {
        out.push(row_json(row)?);
    }
    Ok(out)
}

fn decode(row: &mut Value, key: &str) -> Result<()> {
    row[key] = serde_json::from_str(row[key].as_str().context("缺少序列化字段")?)?;
    Ok(())
}

fn item(db: &Connection, id: &str) -> Result<Value> {
    let mut value = rows(db, "SELECT * FROM items WHERE id=?", [id])?
        .pop()
        .context("事项不存在")?;
    decode(&mut value, "options")?;
    Ok(value)
}

fn idle(i: &Value) -> Result<()> {
    ensure!(i["archived"] == 0, "请先恢复已归档的事项");
    ensure!(
        !matches!(i["state"].as_str(), Some("running" | "queued")),
        "当前事项正在分析"
    );
    Ok(())
}

// User withdrawals supersede only the skill snapshot of the corresponding
// provider. They neither advance a round nor replace the last roster.
fn previous_team(
    db: &Connection,
    id: &str,
    provider: &str,
    after: i64,
) -> Result<Option<(i64, Value)>> {
    let latest:Option<(i64,String)>=db.query_row(
        "SELECT seq,detail FROM events WHERE item=? AND actor=? AND kind='team_round' AND seq>? ORDER BY seq DESC LIMIT 1",
        params![id,provider,after],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
    let Some((mut seq, raw)) = latest else {
        return Ok(None);
    };
    let mut team: Value = serde_json::from_str(&raw)?;
    let stop: Option<(i64, String)> = db
        .query_row(
            "SELECT seq,detail FROM events WHERE item=? AND seq>? AND kind='skill_stop'
            AND json_extract(detail,'$.provider')=? ORDER BY seq DESC LIMIT 1",
            params![id, seq, provider],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((revision, raw)) = stop {
        team["library"] = serde_json::from_str::<Value>(&raw)?["library"].take();
        seq = revision;
    }
    Ok(Some((seq, team)))
}

pub(crate) fn verify(db: &Connection) -> Result<Value> {
    let mut stmt = db.prepare("SELECT * FROM events ORDER BY seq")?;
    let mut cursor = stmt.query([])?;
    let mut prev = String::new();
    let mut count = 0_i64;
    while let Some(row) = cursor.next()? {
        let e = row_json(row)?;
        let entry = json!([
            e["item"],
            e["run"],
            e["at"],
            e["actor"],
            e["kind"],
            e["title"],
            e["detail"],
            e["prev"]
        ]);
        if e["prev"] != prev || e["hash"] != digest(&entry) {
            return Ok(json!({"ok":false,"count":count,"broken":e["seq"]}));
        }
        prev = row.get("hash")?;
        count += 1;
    }
    Ok(json!({"ok":true,"count":count,"head":prev}))
}

// A fixed, offline exercise. Never mix its records or its completion counts
// into a real objective. Enqueue at most one successor per committed round.
#[cfg(test)]
fn demo_step(tx: &Transaction<'_>, id: &str, step: i64) -> Result<()> {
    let at = now()?;
    tx.execute(
        "UPDATE items SET title='技能试跑 · 签收记录',updated=? WHERE id=?",
        params![at, id],
    )?;
    if !(1..=5).contains(&step) {
        return Ok(());
    }
    let run = Uuid::new_v4().to_string();
    let n = 16 + step;
    let exception = if step == 5 { "已作废" } else { "已撤销" };
    let input = format!("A{n} 未签收\nB{n} 未签收 {exception}\nC{n} 已签收");
    tx.execute("UPDATE items SET state='queued' WHERE id=?", [id])?;
    tx.execute(
        "INSERT INTO runs VALUES(?,?,'test-local',?,?,'queued',NULL)",
        params![run, id, input, at],
    )?;
    append(
        tx,
        id,
        Some(&run),
        "本地演示",
        "input",
        "载入示例记录",
        &json!({"text":input,"channel":"skill_demo","step":step}),
    )?;
    append(
        tx,
        id,
        Some(&run),
        "本地演示",
        "team_start",
        "使用示例验证技能",
        &json!({"provider":"test-local","limit":0}),
    )?;
    append(
        tx,
        id,
        Some(&run),
        "运行层",
        "queued",
        "已加入分析队列",
        &json!({"provider":"test-local"}),
    )
}

fn finish_run(
    tx: &Transaction<'_>,
    r: &Run,
    status: &str,
    message: &str,
    result: Option<&Value>,
    raw: Option<&str>,
) -> Result<()> {
    ensure!(
        matches!(status, "done" | "failed" | "cancelled") && (status == "done") == result.is_some(),
        "分析结束状态无效"
    );
    if status == "done" && !memory::valid(tx, r)? {
        return finish_run(
            tx,
            r,
            "failed",
            "本轮依据已变化或过期，结果未采用",
            None,
            None,
        );
    }
    let at = now()?;
    let changed = tx.execute(
        "UPDATE runs SET status=?,ended=? WHERE id=? AND item=? AND provider=?
                              AND status IN ('queued','running')",
        params![status, at, r.id, r.item, r.provider],
    )?;
    if changed == 0 {
        return Ok(());
    }
    if let Some(raw) = raw {
        append(
            tx,
            &r.item,
            Some(&r.id),
            &r.provider,
            "output",
            "模型原始输出",
            &json!(raw),
        )?;
    }
    if let Some(out) = result {
        let title = out["title"].as_str().context("缺少结果标题")?;
        let summary = out["summary"].as_str().context("缺少结果摘要")?;
        let question = out["question"].as_str().unwrap_or("");
        let options = out
            .get("options")
            .filter(|x| x.is_array())
            .cloned()
            .unwrap_or_else(|| json!([]));
        let (state, event) = if question.is_empty() {
            ("done", "分析完成")
        } else {
            ("decision", "分析完成，等待裁决")
        };
        tx.execute(
            "UPDATE items SET title=CASE WHEN EXISTS(
              SELECT 1 FROM events WHERE item=?7 AND kind='result'
            ) THEN title ELSE ?1 END,summary=?2,state=?3,question=?4,options=?5,updated=?6 WHERE id=?7",
            params![
                title,
                summary,
                state,
                question,
                options.to_string(),
                at,
                r.item
            ],
        )?;
        // Commit the roster and user-visible answer in the same transaction.
        if let Some(team) = out.get("team") {
            append(
                tx,
                &r.item,
                Some(&r.id),
                &r.provider,
                "team_round",
                if let Some(event) = team["skillEvents"].as_array().and_then(|list| list.last()) {
                    match event["action"].as_str() {
                        Some("created") => "新技能通过回放，开始试用",
                        Some("revised") => "旧技能已撤回，修订版开始试用",
                        Some("activated") => "新技能通过盲测，已启用",
                        Some("withdrawn") => "技能已撤回，恢复内置方法",
                        Some("requested") => "提交能力申请，等待裁决",
                        Some("access_reused") => "沿用接入裁决，访问范围不变",
                        Some("rejected") => "技能提议未采纳",
                        Some("used") => "完成协作并使用自建技能",
                        _ => "完成协作并更新技能记录",
                    }
                } else if team["reports"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|r| r["selection"]["changed"] == true))
                {
                    "完成协作并记录能力调整"
                } else {
                    "完成协作并更新成员记录"
                },
                team,
            )?;
            let mut reply = out.clone();
            reply.as_object_mut().unwrap().remove("team");
            append(
                tx,
                &r.item,
                Some(&r.id),
                &r.provider,
                "result",
                event,
                &reply,
            )?;
            #[cfg(test)]
            if r.provider == "test-local" && question.is_empty() {
                let step:Option<i64>=tx.query_row(
                    "SELECT (SELECT count(*) FROM runs WHERE item=?1)+1 FROM items WHERE id=?1 AND channel='skill_demo'",
                    [&r.item],|row|row.get(0)).optional()?;
                if let Some(n) = step {
                    demo_step(tx, &r.item, n)?;
                }
            }
        } else {
            append(tx, &r.item, Some(&r.id), &r.provider, "result", event, out)?;
        }
        if let Some(source) = tx
            .query_row(
                "SELECT seq FROM events WHERE run=? AND kind='input'",
                [&r.id],
                |row| row.get(0),
            )
            .optional()?
        {
            memory::fields::observe(tx, &r.item, "input", source, Some(&r.input))?;
        }
        artifacts::capture(tx, r)?;
    } else {
        tx.execute(
            "UPDATE items SET state=?,updated=?,error=? WHERE id=?",
            params![status, at, message, r.item],
        )?;
        let title = if status == "cancelled" {
            "取消分析"
        } else {
            "分析中断"
        };
        append(
            tx,
            &r.item,
            Some(&r.id),
            "运行层",
            status,
            title,
            &json!(message),
        )?;
    }
    goals::finish(tx, r, status, result, at)
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    name: String,
    text: String,
}

// Keep one canonical text snapshot. Offsets refer to UTF-16 units so WebViews
// can reopen the exact excerpt without reading the user's files again.
fn message_input(message: &str, files: &[Attachment]) -> Result<(String, Value)> {
    ensure!(
        !message.trim().is_empty(),
        "请输入问题或说明希望如何处理附件"
    );
    ensure!(files.len() <= 8, "每条消息最多 8 个附件");
    let mut text = message.to_owned();
    let message_end = text.encode_utf16().count();
    let mut ranges = Vec::new();
    for file in files {
        let name = &file.name;
        ensure!(
            !name.trim().is_empty()
                && name.encode_utf16().count() <= 255
                && !name.chars().any(|c| c.is_control()
                    || matches!(c,'/'|'\\'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')),
            "附件名称无效"
        );
        ensure!(
            !file.text.trim().is_empty() && !file.text.contains('\0'),
            "附件没有可用文字"
        );
        text.push_str(&format!("\n\n【参考文件：{name}】\n"));
        let start = text.encode_utf16().count();
        text.push_str(&file.text);
        ranges
            .push(json!({"name":name,"start":start,"end":start+file.text.encode_utf16().count()}));
    }
    ensure!(
        text.encode_utf16().count() <= 20000,
        "消息与附件合计不能超过 20000 字"
    );
    Ok((text, json!({"messageEnd":message_end,"files":ranges})))
}

impl Store {
    pub fn goal_providers(&self, id: &str) -> Result<(String, Option<String>)> {
        let g = goals::view(&self.db, id)?.context("目标不存在")?;
        Ok((
            g["provider"].as_str().context("缺少目标服务")?.into(),
            g["reviewer"].as_str().map(String::from),
        ))
    }

    // Both primary and reviewer are pinned while the task can run again.
    // A paused goal may keep its binding while its service is switched off.
    pub fn provider_bindings(&self) -> Result<crate::providers::catalog::Bindings> {
        let mut q=self.db.prepare("SELECT g.provider,(SELECT json_extract(e.detail,'$.settings.reviewer') FROM events e WHERE e.item=g.item AND e.kind='goal_created' ORDER BY e.seq LIMIT 1),
            g.state IN ('active','running','decision') FROM goals g WHERE g.state!='done'
            UNION ALL
            SELECT r.provider,(SELECT json_extract(e.detail,'$.reviewer') FROM events e WHERE e.run=r.id AND e.kind='team_start' LIMIT 1),1
            FROM runs r WHERE r.rowid IN (
                SELECT rowid FROM runs WHERE status IN ('running','queued')
                UNION ALL SELECT (SELECT max(x.rowid) FROM runs x WHERE x.item=i.id) FROM items i
                WHERE i.state='decision' AND i.channel!='goal')")?;
        let mut rows = q.query([])?;
        let mut out = crate::providers::catalog::Bindings::new();
        while let Some(row) = rows.next()? {
            let busy: bool = row.get(2)?;
            for i in 0..2 {
                if let Some(id) = row.get::<_, Option<String>>(i)? {
                    *out.entry(id).or_default() |= busy;
                }
            }
        }
        Ok(out)
    }

    pub fn open(path: &Path, should_seed: bool) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.execute_batch("PRAGMA busy_timeout=3000; PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(SCHEMA)?;
        tx.execute_batch(watch::SCHEMA)?;
        tx.execute_batch(goals::SCHEMA)?;
        tx.execute_batch(channels::SCHEMA)?;
        tx.execute_batch(artifacts::SCHEMA)?;
        memory::install(&tx)?;
        if should_seed
            && !tx.query_row("SELECT EXISTS(SELECT 1 FROM items)", [], |r| {
                r.get::<_, bool>(0)
            })?
        {
            seed(&tx)?;
        }
        // Stop legacy rule-based work before any scheduler or worker starts.
        // Never transfer its authorization or queue to an installed CLI.
        let retired = "旧版演示已停止，记录已保留。";
        let legacy = tx
            .prepare("SELECT item FROM goals WHERE provider='preview' AND state IN ('active','running','decision')")?
            .query_map([], |row| row.get::<_,String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for id in legacy {
            goals::halt(&tx, &id, "done", retired, now()?)?;
        }
        let pending = tx
            .prepare(
                "SELECT * FROM runs WHERE provider='preview' AND status IN ('queued','running')",
            )?
            .query_map([], Run::read)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for run in pending {
            finish_run(&tx, &run, "cancelled", retired, None, None)?;
        }
        let interrupted = tx
            .prepare("SELECT * FROM runs WHERE status='running' ORDER BY rowid")?
            .query_map([], Run::read)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for r in interrupted {
            if goals::reject_expired(&tx, &r, now()?)? {
                continue;
            }
            if watch::recover_answer(&tx, &r)? {
                continue;
            }
            finish_run(
                &tx,
                &r,
                "failed",
                "上次服务中断，无法确认上轮是否已完成。请查看记录后决定是否重新分析。",
                None,
                None,
            )?;
        }
        tx.commit()?;
        Ok(Self { db, metrics: None })
    }

    fn write<T>(&mut self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    pub fn overview(&mut self) -> Result<Value> {
        let tx = self.db.transaction()?;
        let mut items = rows(
            &tx,
            "SELECT i.*,g.state AS goal_state FROM items i LEFT JOIN goals g ON g.item=i.id WHERE i.id != 'system-reliability' ORDER BY updated DESC,i.rowid DESC",
            [],
        )?;
        for i in &mut items {
            decode(i, "options")?;
        }
        let revision: i64 =
            tx.query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))?;
        tx.commit()?;
        let watch = self.watch_summary()?;
        Ok(json!({"items":items,"revision":revision,"watch":watch}))
    }

    pub fn detail(&mut self, id: &str) -> Result<Value> {
        let tx = self.db.transaction()?;
        let i = item(&tx, id)?;
        let runs = rows(&tx, "SELECT * FROM runs WHERE item=? ORDER BY rowid", [id])?;
        let mut events = rows(&tx, "SELECT * FROM events WHERE item=? ORDER BY seq", [id])?;
        for e in &mut events {
            decode(e, "detail")?;
        }
        tx.commit()?;
        Ok(json!({"item":i,"runs":runs,"events":events}))
    }

    // Keep audit-only payloads out of the webview until a user expands a record.
    // A raw model output can be several MiB, and prompts repeat earlier turns.
    pub fn conversation(&mut self, id: &str) -> Result<Value> {
        let tx = self.db.transaction()?;
        let current = item(&tx, id)?;
        let runs = rows(
            &tx,
            "SELECT id,provider,
            CASE WHEN rowid=(SELECT max(rowid) FROM runs WHERE item=?1) THEN input END AS input
            FROM runs WHERE item=?1 ORDER BY rowid",
            [id],
        )?;
        let mut events=rows(&tx,"SELECT seq,run,at,actor,kind,title,hash,
            CASE WHEN kind IN ('source','input','decision','result','cancelled','failed','late_receipt','team_round','skill_stop','goal_signal','goal_note','goal_link','goal_outcome') THEN detail END AS detail
            FROM events WHERE item=? ORDER BY seq",[id])?;
        for event in &mut events {
            if event["detail"].is_null() {
                event.as_object_mut().unwrap().remove("detail");
            } else {
                decode(event, "detail")?;
            }
        }
        let mut goal = goals::view(&tx, id)?;
        if let Some(g) = &mut goal {
            g["discovery"] = discovery::current(&tx, id, true)?;
            if let Some(last) = events.iter().rev().find(|e| e["kind"] == "team_round") {
                let plan = &last["detail"]["roadmap"];
                if !plan.is_null() {
                    g["planCurrent"] = json!(
                        last["seq"].as_i64().unwrap_or_default() > channels::boundary(&tx, id)?
                            && plan["signal"] == g["signature"]
                            && memory::unchanged(&tx, id)?
                            && !matches!(
                                g["intent"].as_str(),
                                Some("收到补充材料" | "收到人工裁决" | "收到渠道快照")
                            )
                    );
                }
            }
        }
        let memory = if current["channel"] == "skill_demo"
            || current["archived"] == 1
            || matches!(current["state"].as_str(), Some("running" | "queued"))
        {
            Value::Null
        } else {
            memory::brief(&tx, id)?
        };
        let skill_origins = abilities::shelf(&tx, id, &events)?;
        tx.commit()?;
        Ok(
            json!({"item":current,"runs":runs,"events":events,"goal":goal,"memory":memory,"skillOrigins":skill_origins}),
        )
    }

    pub fn event_data(&mut self, id: &str, seq: i64) -> Result<Value> {
        let detail: String = self
            .db
            .query_row(
                "SELECT detail FROM events WHERE item=? AND seq=?",
                params![id, seq],
                |r| r.get(0),
            )
            .context("没有找到该操作记录")?;
        Ok(serde_json::from_str(&detail)?)
    }

    pub fn recent(&mut self, before: i64, query: &str) -> Result<Value> {
        // Do not concatenate or lowercase potentially large prompts when simply
        // paging through activity without a search term.
        Ok(Value::Array(rows(&self.db,
            "SELECT e.seq,e.item,e.run,e.at,e.actor,e.kind,e.title,e.hash,i.title AS itemTitle
             FROM events e JOIN items i ON i.id=e.item WHERE e.seq<?1 AND
             (?2='' OR instr(lower(e.title||e.actor||i.title||e.kind||coalesce(e.run,'')||e.item||e.hash||e.detail),lower(?2))>0)
             ORDER BY e.seq DESC LIMIT 80",
            params![before,query])?))
    }

    pub fn verify(&mut self) -> Result<Value> {
        verify(&self.db)
    }

    pub fn export(&mut self) -> Result<Value> {
        let tx = self.db.transaction()?;
        let verification = verify(&tx)?;
        let events = rows(&tx, "SELECT * FROM events ORDER BY seq", [])?;
        tx.commit()?;
        Ok(json!({"verification":verification,"events":events}))
    }

    #[cfg(test)]
    pub fn skill_demo(&mut self, nonce: &str) -> Result<String> {
        ensure!(!nonce.is_empty() && nonce.len() <= 160, "缺少试跑请求编号");
        self.write(|tx| {
            if let Some(id) = tx
                .query_row(
                    "SELECT item FROM requests WHERE channel='skill_demo' AND nonce=?",
                    [nonce],
                    |r| r.get(0),
                )
                .optional()?
            {
                return Ok(id);
            }
            let id = Uuid::new_v4().to_string();
            let at = now()?;
            tx.execute(
                "INSERT INTO items(id,title,summary,state,icon,channel,created,updated)
                VALUES(?1,'技能试跑 · 签收记录','离线示例','queued','sprout','skill_demo',?2,?2)",
                params![id, at],
            )?;
            tx.execute(
                "INSERT INTO requests VALUES('skill_demo',?,'local-v1',?)",
                params![nonce, id],
            )?;
            append(
                tx,
                &id,
                None,
                "我",
                "demo_start",
                "试跑五批签收记录",
                &json!({"provider":"test-local","limit":0}),
            )?;
            demo_step(tx, &id, 1)?;
            Ok(id)
        })
    }

    pub fn stop_skill(
        &mut self,
        id: &str,
        provider: &str,
        origin: i64,
        revision: i64,
    ) -> Result<()> {
        self.write(|tx| {
            idle(&item(tx, id)?)?;
            let (seq, team, decision) = abilities::current(tx, id, provider)?;
            ensure!(seq == revision, "技能已变化，请刷新后再试");
            ensure!(
                crate::team::current_skills(&team, decision)?
                    .iter()
                    .any(|s| s["origin"] == origin),
                "技能已失效，请刷新后再试"
            );
            let mut detail = crate::team::disable_skill(&team["library"], origin, decision)?;
            detail["provider"] = json!(provider);
            append(tx, id, None, "我", "skill_stop", "停用自建技能", &detail)?;
            tx.execute("UPDATE items SET updated=? WHERE id=?", params![now()?, id])?;
            Ok(())
        })
    }

    pub fn team_context(&self, r: &Run) -> Result<Option<crate::team::ContextData>> {
        let request: Option<Option<String>> = self.db.query_row(
            "SELECT json_extract(detail,'$.reviewer') FROM events WHERE item=? AND run=? AND kind='team_start'",
            params![r.item, r.id],
            |row| row.get(0),
        ).optional()?;
        let Some(reviewer) = request else {
            return Ok(None);
        };
        let (memory_after, knowledge) = memory::context(&self.db, r)?;
        let after = memory_after.max(channels::boundary(&self.db, &r.item)?);
        // Only this conversation's completed turns, its human decisions and
        // this attempt. Failed or cancelled prompts never enter a later round.
        // Give human decisions a separate window so unrelated turns cannot
        // silently displace the last applicable decision.
        let entries=rows(&self.db,
            "WITH turns AS (
                SELECT e.seq,e.kind,e.detail FROM events e LEFT JOIN runs x ON x.id=e.run
                WHERE e.item=?1 AND e.seq>?3 AND (e.kind='source' OR (e.kind IN ('input','result','goal_signal') AND
                (e.run=?2 OR x.status='done'))) ORDER BY e.seq DESC LIMIT 16
            ), decisions AS (
                SELECT seq,kind,detail FROM events WHERE item=?1 AND seq>?3 AND kind='decision' ORDER BY seq DESC LIMIT 4
            )
            SELECT * FROM turns UNION ALL SELECT * FROM decisions ORDER BY seq DESC",
            params![r.item,r.id,after])?;
        let mut sources = Vec::new();
        let mut fragments = std::collections::HashMap::new();
        for row in entries {
            let payload: Value =
                serde_json::from_str(row["detail"].as_str().context("无法读取协作材料")?)?;
            let seq = row["seq"].as_i64().context("缺少材料序号")?;
            let fields: &[&str] = match row["kind"].as_str() {
                Some("goal_signal") => &["sample", "note"],
                Some("decision") => &["answer"],
                _ => &[],
            };
            if let Some(channels) = payload["channels"].as_array().filter(|v| v.len() > 1) {
                // Exclude synthesized source headings from evidence and skill examples.
                let mut parts = vec![
                    String::new(),
                    payload["note"].as_str().unwrap_or_default().into(),
                ];
                for c in channels {
                    let text:String=self.db.query_row("SELECT json_extract(detail,'$.sample') FROM events WHERE item=? AND seq=? AND kind='channel_sample'",
                        params![r.item,c["head"].as_i64()],|row|row.get(0))?;
                    parts.push(text);
                }
                fragments.insert(seq, parts);
            } else if !fields.is_empty() {
                fragments.insert(
                    seq,
                    fields
                        .iter()
                        .filter_map(|key| payload[*key].as_str().map(str::to_owned))
                        .collect(),
                );
            }
            let (kind, text, limit) = match row["kind"].as_str() {
                Some("result") => (
                    "results",
                    payload["body"].as_str().unwrap_or_default().to_owned(),
                    2400,
                ),
                Some("decision") => (
                    "decisions",
                    format!(
                        "{}　{}",
                        prefix(payload["question"].as_str().unwrap_or_default(), 500),
                        payload["answer"].as_str().unwrap_or_default()
                    ),
                    4501,
                ),
                _ => (
                    "input",
                    payload["text"].as_str().unwrap_or_default().to_owned(),
                    if sources.is_empty() { 20000 } else { 2400 },
                ),
            };
            sources.push(crate::team::Source {
                seq,
                kind: kind.into(),
                text: prefix(&text, limit).to_owned(),
            });
        }
        let goal: String = if after > 0 {
            r.input.clone()
        } else {
            self.db.query_row(
            "SELECT input FROM runs WHERE item=? AND (status='done' OR id=?) ORDER BY rowid LIMIT 1",
            params![r.item,r.id],|row|row.get(0))?
        };
        let mut previous =
            previous_team(&self.db, &r.item, &r.provider, after)?.map(|(_, team)| team);
        // Keep only one delta in each committed event. A bounded lookup avoids
        // copying a growing history into every subsequent receipt and UI card.
        let mut query = self.db.prepare(
            "SELECT coalesce(json_extract(detail,'$.samples'),'[]') FROM events
             WHERE item=? AND actor=? AND kind='team_round' AND seq>? ORDER BY seq DESC LIMIT ?",
        )?;
        let mut samples = Vec::new();
        for row in query.query_map(
            params![r.item, r.provider, after, crate::team::WINDOW as i64],
            |row| row.get::<_, String>(0),
        )? {
            samples.push(serde_json::from_str(&row?)?);
        }
        let objective = goals::view(&self.db, &r.item)?;
        // Supply a bounded history of accepted checks only to the coordinator.
        // Scope changes cut off the plan and the summary at the same boundary.
        if let (Some(_), Some(team)) = (&objective, &mut previous) {
            let checks = rows(&self.db,
                "SELECT json_extract(detail,'$.issue') AS issue, json_extract(detail,'$.check.outcome') AS outcome,
                    json_extract(detail,'$.check.proof') AS proof
                 FROM events WHERE item=? AND actor=? AND kind='team_round' AND seq>?
                 ORDER BY seq DESC LIMIT 5", params![r.item,r.provider,after])?;
            team["recentChecks"] = json!(checks);
        }
        let (hints, strategy) = if objective.is_some() {
            let (raw,strategy):(String,Option<String>)=self.db.query_row("SELECT coalesce(json_extract(detail,'$.discovery'),'[]'),json_extract(detail,'$.strategy') FROM events WHERE run=? AND kind='goal_signal'",[&r.id],|r|Ok((r.get(0)?,r.get(1)?)))?;
            (serde_json::from_str(&raw)?, strategy)
        } else {
            (Value::Null, None)
        };
        let demo = cfg!(test) && r.provider == "test-local";
        let sample = if objective.is_some() && demo {
            self.db.query_row("SELECT json_extract(detail,'$.sample') FROM events WHERE run=? AND kind='goal_signal'",
                 [&r.id], |r|r.get::<_,String>(0))?
        } else {
            String::new()
        };
        let goal = objective
            .as_ref()
            .and_then(|g| g["target"].as_str())
            .unwrap_or(&goal);
        let (snapshots, followup) = if objective.is_some() {
            discovery::material(&self.db, r)?
        } else {
            (vec![], None)
        };
        let channels = if objective.is_some() {
            channels::capabilities(&self.db, &r.item)?
        } else {
            Vec::new()
        };
        let (review_trial, staffing) = match &objective {
            Some(g) if !demo && reviewer.is_none() && strategy.is_none() => {
                goals::strategy::choose(&self.db, r, g, memory_after, after)?
            }
            _ => (None, None),
        };
        let access_choices = objective
            .as_ref()
            .map(|g| {
                goals::access_choices(
                    &self.db,
                    r,
                    g["epoch"].as_i64().context("缺少目标授权期")?,
                    memory_after,
                )
            })
            .transpose()?;
        // Channel samples cut off earlier prompts and observations. Restore
        // only the two-list method, never the earlier team or its evidence.
        let pairing = if snapshots.len() == 2 && !demo {
            let raw:Option<Option<String>>=self.db.query_row(
                "SELECT json_extract(detail,'$.library.pairing') FROM events
                 WHERE item=?1 AND seq>max(?2,coalesce((SELECT max(seq) FROM events WHERE item=?1 AND
                   (kind IN ('decision','channel_change','channel_error') OR
                    (kind='goal_control' AND json_extract(detail,'$.renew')=1))),0))
                 AND ((kind='team_round' AND actor=?3) OR
                      (kind='skill_stop' AND json_extract(detail,'$.provider')=?3))
                 ORDER BY seq DESC LIMIT 1",
                 params![r.item,memory_after,r.provider], |row|row.get(0)).optional()?;
            raw.flatten()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        // A target that completed its own two trials owns a local skill.
        // Pending trials still require an eligible anonymous recommendation.
        let pair_recipes = if snapshots.len() == 2
            && !demo
            && pairing["stopped"] != true
            && crate::team::PairRecipe::applicable(
                goal,
                objective
                    .as_ref()
                    .and_then(|g| g["criterion"].as_str())
                    .unwrap_or_default(),
            ) {
            if pairing["borrowed"] == true
                && pairing["training"].as_array().is_some_and(|v| v.len() == 3)
            {
                serde_json::from_value(pairing["recipe"].clone())
                    .ok()
                    .into_iter()
                    .collect()
            } else {
                abilities::pair_recipes(&self.db, r, now()?)?
            }
        } else {
            vec![]
        };
        Ok(Some(crate::team::ContextData {
            pair_recipes,
            pairing,
            goal_round:objective.as_ref().and_then(|g|g["used"].as_u64()).unwrap_or_default(),
            access_choices,
            review_trial,staffing,
            strategy,channels,
            snapshots,followup,
            provider:r.provider.clone(),reviewer,
            assignment:objective.as_ref().map(|g|json!({"sample":sample,"discovery":hints,"note":g["note"],"signal":g["signature"],"criterion":g["criterion"],"task":g["task"],"trigger":g["reason"],
                "source":g["source"],"remaining":g["budget"].as_i64().unwrap()-g["used"].as_i64().unwrap()})),
            input: r.input.clone(),
            goal: prefix(goal, 2000).to_owned(),
            sources,
            fragments,
            knowledge,
            samples,
            previous,
            demo,
        }))
    }

    #[cfg(test)]
    pub fn submit(
        &mut self,
        item_id: Option<&str>,
        input: &str,
        provider: &str,
        nonce: &str,
    ) -> Result<String> {
        self.submit_mode(item_id, input, provider, nonce, false, None)
    }

    #[cfg(test)]
    pub fn submit_mode(
        &mut self,
        item_id: Option<&str>,
        input: &str,
        provider: &str,
        nonce: &str,
        team: bool,
        reviewer: Option<&str>,
    ) -> Result<String> {
        self.submit_message(item_id, (input, &[]), provider, nonce, team, reviewer)
    }

    pub fn submit_message(
        &mut self,
        item_id: Option<&str>,
        message: (&str, &[Attachment]),
        provider: &str,
        nonce: &str,
        team: bool,
        reviewer: Option<&str>,
    ) -> Result<String> {
        let (input, ranges) = message_input(message.0, message.1)?;
        let mut event = json!({"text":input,"channel":"desktop","nonce":nonce});
        let mut identity = json!(input);
        if !message.1.is_empty() {
            identity = json!([input, ranges]);
            event["attachments"] = ranges;
        }
        ensure!(
            !nonce.is_empty() && nonce.encode_utf16().count() <= 160,
            "缺少有效的请求编号"
        );
        let hash = if let Some(other) = reviewer {
            ensure!(team && provider != other, "交叉复核需选择不同的真实服务");
            digest(&json!([item_id, identity, provider, "team", other]))
        } else if team {
            digest(&json!([item_id, identity, provider, "team"]))
        } else {
            digest(&json!([item_id, identity, provider]))
        };
        self.write(|tx| {
            let known = tx
                .query_row(
                    "SELECT digest,item FROM requests WHERE channel='desktop' AND nonce=?",
                    [nonce],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?;
            if let Some((prior, id)) = known {
                ensure!(prior == hash, "此请求编号已被使用");
                return Ok(id);
            }
            let at = now()?;
            let rid = Uuid::new_v4().to_string();
            let id = if let Some(id) = item_id.filter(|id| !id.is_empty()) {
                ensure!(id != watch::ID, "请在持续关注页管理目标");
                let current = item(tx, id)?;
                ensure!(current["channel"]!="goal","请在目标内补充材料");
                ensure!(current["channel"]!="skill_demo","示例仅使用内置记录，请在新对话里提交想法");
                idle(&current)?;
                ensure!(
                    current["state"] != "decision",
                    "请先处理当前裁决，或将你的意见作为裁决提交。"
                );
                tx.execute(
                    "UPDATE items SET updated=?,state='queued',error='' WHERE id=?",
                    params![at, id],
                )?;
                id.to_owned()
            } else {
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO items(id,title,summary,state,icon,channel,created,updated)
                            VALUES(?,?,?,'queued','idea','desktop',?,?)",
                    params![id, prefix(input.trim(), 36), "等待分析", at, at],
                )?;
                id
            };
            tx.execute(
                "INSERT INTO requests VALUES('desktop',?,?,?)",
                params![nonce, hash, id],
            )?;
            tx.execute(
                "INSERT INTO runs VALUES(?,?,?,?,?,'queued',NULL)",
                params![rid, id, provider, input, at],
            )?;
            append(
                tx,
                &id,
                Some(&rid),
                "我",
                "input",
                "提交想法",
                &event,
            )?;
            if team {
                append(tx,&id,Some(&rid),"我","team_start","本轮启用自主协作",
                    &json!({"provider":provider,"reviewer":reviewer,"limit":if cfg!(test) && provider=="test-local"{0}else{crate::team::MAX_CALLS}}))?;
            }
            append(
                tx,
                &id,
                Some(&rid),
                "运行层",
                "queued",
                "已加入分析队列",
                &json!({"provider":provider}),
            )?;
            Ok(id)
        })
    }

    pub fn archive(&mut self, id: &str, archived: bool) -> Result<()> {
        self.write(|tx| {
            ensure!(id != watch::ID, "请在持续关注页管理目标");
            let i = item(tx, id)?;
            if i["archived"] == i64::from(archived) {
                return Ok(());
            }
            if archived {
                idle(&i)?;
                ensure!(
                    !goals::view(tx, id)?.is_some_and(|g| matches!(
                        g["state"].as_str(),
                        Some("active" | "running" | "decision")
                    )),
                    "请先暂停或结束目标"
                );
            }
            tx.execute(
                "UPDATE items SET archived=?,updated=? WHERE id=?",
                params![archived, now()?, id],
            )?;
            let (kind, title) = if archived {
                ("archive", "归档事项")
            } else {
                ("restore", "恢复事项")
            };
            append(tx, id, None, "我", kind, title, &json!(""))
        })
    }

    pub fn decide(&mut self, id: &str, answer: &str) -> Result<()> {
        ensure!(
            !answer.trim().is_empty() && answer.encode_utf16().count() <= 4000,
            "请填写裁决意见"
        );
        self.write(|tx|{
            let i = item(tx,id)?;
            idle(&i)?;
            ensure!(i["state"]=="decision","当前没有待裁决事项");
            append(tx,id,None,"我","decision","记录本次裁决",&json!({"question":i["question"],"answer":answer}))?;
            tx.execute("UPDATE items SET state='done',summary=?,updated=?,question='',options='[]' WHERE id=?",
                params![prefix(&format!("已裁决 · {answer}"),140),now()?,id])?;
            goals::decided(tx,id,now()?)
        })
    }

    pub fn claim(&mut self) -> Result<Option<Run>> {
        self.write(|tx| loop {
            let run = tx
                .query_row(
                    "SELECT r.* FROM runs r LEFT JOIN goals g ON g.item=r.item WHERE r.status='queued'
                        AND (g.item IS NULL OR (g.state='running' AND g.expires>?)) ORDER BY r.rowid LIMIT 1",
                    [now()?],
                    Run::read,
                )
                .optional()?;
            if let Some(r) = &run {
                // A queued follow-up can outlive a fact used to generate it.
                let followup:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM goals WHERE item=? AND task<>'')",[&r.item],|row|row.get(0))?;
                if followup && !memory::unchanged(tx,&r.item)? {
                    finish_run(tx,r,"failed","后续任务依据已变化，请重新核对",None,None)?;
                    continue;
                }
                tx.execute("UPDATE runs SET status='running' WHERE id=?", [&r.id])?;
                tx.execute(
                    "UPDATE items SET state='running',updated=? WHERE id=?",
                    params![now()?, r.item],
                )?;
                append(
                    tx,
                    &r.item,
                    Some(&r.id),
                    "运行层",
                    "start",
                    "开始分析",
                    &json!({"provider":r.provider}),
                )?;
                memory::bind(tx,r)?;
            }
            return Ok(run)
        })
    }

    #[cfg(test)]
    fn history(&self, r: &Run) -> Result<(Vec<Value>, usize)> {
        self.history_since(r, memory::context(&self.db, r)?.0)
    }
    fn history_since(&self, r: &Run, after: i64) -> Result<(Vec<Value>, usize)> {
        // Only read JSON bodies for turns we will use.
        let mut stmt = self.db.prepare(
            "WITH eligible AS NOT MATERIALIZED (
              SELECT e.seq,e.kind FROM events e LEFT JOIN runs r ON r.id=e.run
              WHERE e.item=?1 AND e.seq>?3 AND (e.run IS NULL OR (e.run!=?2 AND r.status='done'))
              AND e.kind IN ('input','result','decision','source')
            ), visible AS (
              SELECT seq FROM (SELECT seq FROM eligible ORDER BY seq DESC LIMIT 10)
              UNION SELECT min(seq) FROM eligible
            )
            SELECT e.kind,e.detail,(SELECT count(*) FROM eligible)
            FROM visible v JOIN events e ON v.seq=e.seq ORDER BY e.seq",
        )?;
        let mut cursor = stmt.query(params![r.item, r.id, after])?;
        let mut total: usize = 0;
        let mut history = Vec::new();
        while let Some(row) = cursor.next()? {
            total = usize::try_from(row.get::<_, i64>(2)?)?;
            let kind: String = row.get(0)?;
            let detail: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
            if kind == "decision" {
                let q = detail["question"].as_str().unwrap_or("");
                let a = detail["answer"].as_str().unwrap_or("");
                history.push(
                    json!({"role":"user","text":format!("针对「{q}」，我本次的决定是「{a}」。")}),
                );
            } else {
                let text = detail["text"]
                    .as_str()
                    .or_else(|| detail["body"].as_str())
                    .unwrap_or("");
                let role = if kind == "input" { "user" } else { "assistant" };
                history.push(json!({"role":role,"text":text}));
            }
        }
        let omitted = total.saturating_sub(history.len());
        Ok((history, omitted))
    }

    pub fn cancel(&mut self, id: &str) -> Result<String> {
        self.write(|tx| {
            let r = tx
                .query_row(
                    "SELECT * FROM runs WHERE item=? AND status IN ('queued','running')",
                    [id],
                    Run::read,
                )
                .optional()?
                .context("没有可取消的分析")?;
            append(
                tx,
                id,
                Some(&r.id),
                "我",
                "stop",
                "请求停止分析",
                &json!(""),
            )?;
            finish_run(
                tx,
                &r,
                "cancelled",
                "本轮已取消，已有记录继续保留。",
                None,
                None,
            )?;
            Ok(r.id)
        })
    }

    pub fn log(&mut self, r: &Run, kind: &str, title: &str, detail: &Value) -> Result<()> {
        self.log_as(r, &r.provider, kind, title, detail)
    }

    pub fn log_as(
        &mut self,
        r: &Run,
        actor: &str,
        kind: &str,
        title: &str,
        detail: &Value,
    ) -> Result<()> {
        self.write(|tx|{
            let active:bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM runs WHERE id=? AND item=? AND provider=? AND status='running')",
                params![r.id,r.item,r.provider],|row|row.get(0))?;
            if active { append(tx,&r.item,Some(&r.id),actor,kind,title,detail)?; }
            Ok(())
        })
    }

    pub fn finish(
        &mut self,
        r: &Run,
        status: &str,
        message: &str,
        result: Option<&Value>,
        raw: Option<&str>,
    ) -> Result<()> {
        self.write(|tx| {
            if goals::reject_expired(tx, r, now()?)? {
                return Ok(());
            }
            if let ("done", Some(answer)) = (status, result) {
                if watch::accept_late(tx, r, answer)? {
                    return Ok(());
                }
            }
            finish_run(tx, r, status, message, result, raw)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Result<Store> {
        Store::open(Path::new(":memory:"), false)
    }

    fn result() -> Value {
        json!({"title":"夜班提醒","summary":"先作验证","body":"核对记录","question":"","options":[]})
    }

    #[test]
    fn attachment_ranges_keep_one_copy_and_retry_identity() -> Result<()> {
        let mut s = memory()?;
        let f = Attachment {
            name: "笔记🌟.md".into(),
            text: "💡 复核\n第二行".into(),
        };
        let files = std::slice::from_ref(&f);
        let id = s.submit_message(None, ("核对💬", files), "test-local", "same", true, None)?;
        assert_eq!(
            s.submit_message(None, ("核对💬", files), "test-local", "same", true, None)?,
            id
        );
        let data = s.conversation(&id)?;
        let first = &data["events"][0]["detail"];
        let offsets = &first["attachments"]["files"][0];
        let text = first["text"]
            .as_str()
            .unwrap()
            .encode_utf16()
            .collect::<Vec<_>>();
        let range =
            offsets["start"].as_u64().unwrap() as usize..offsets["end"].as_u64().unwrap() as usize;
        assert_eq!(String::from_utf16(&text[range])?, f.text);
        assert_eq!(first["attachments"]["messageEnd"], 4);
        assert_eq!(data["runs"][0]["input"], first["text"]);
        assert!(s
            .submit_mode(
                None,
                first["text"].as_str().unwrap(),
                "test-local",
                "same",
                true,
                None
            )
            .is_err());
        assert!(message_input(
            "x",
            &[Attachment {
                name: "../secret.txt".into(),
                text: "private".into()
            }]
        )
        .is_err());
        assert!(message_input(&"x".repeat(19999), files).is_err());
        assert!(s.verify()?["ok"] == true);
        Ok(())
    }

    #[test]
    fn journal_verifies_previous_web_json_and_preserves_serialized_details() -> Result<()> {
        let mut s = memory()?;
        // Generated by the Node implementation. Object keys are deliberately not sorted.
        let payload = r#"{"text":"第一条消息\n💡","channel":"web","nonce":"n1"}"#;
        let head = "6f737008518c9f9deb5c90afbcf7c301f59f10c18dcdd82f4f5c780610d356c1";
        s.db.execute("INSERT INTO items(id,channel) VALUES('legacy','web')", [])?;
        s.db.execute(
            "INSERT INTO events(item,run,at,actor,kind,title,detail,prev,hash)
                    VALUES ('legacy',NULL,1734567890123,'我','input','提交想法',?,'',?)",
            params![payload, head],
        )?;
        assert_eq!(s.verify()?, json!({"ok":true,"count":1,"head":head}));
        assert_eq!(
            s.detail("legacy")?["events"][0]["detail"]["text"],
            "第一条消息\n💡"
        );
        s.submit(None, "另一条记录", "fixture", "n1")?;
        let export = s.export()?;
        assert_eq!(export["events"][0]["detail"], payload);
        assert_eq!(export["events"][1]["prev"], head);
        assert_eq!(export["verification"]["ok"], true);
        assert!(s.db.execute("UPDATE events SET title='变更'", []).is_err());
        assert!(s.db.execute("DELETE FROM events", []).is_err());
        s.db.execute(
            "INSERT INTO events(item,prev,hash) VALUES('legacy',?,'invalid')",
            [export["verification"]["head"].as_str().unwrap()],
        )?;
        assert_eq!(s.verify()?, json!({"ok":false,"count":3,"broken":4}));
        Ok(())
    }

    #[test]
    fn seeds_only_on_first_open_and_recovers_interrupted_work_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.sqlite");
        let mut s = Store::open(&path, true)?;
        assert_eq!(s.overview()?["items"].as_array().unwrap().len(), 4);
        s.submit(Some("design-1"), "请展开说明", "fixture", "q1")?;
        let r = s.claim()?.unwrap();
        assert_eq!(
            s.history(&r)?.0[0]["text"],
            include_str!("../../MixWork.md")
        );
        let next = s.submit(None, "下一项", "fixture", "q2")?;
        drop(s);
        let mut s = Store::open(&path, true)?;
        assert_eq!(s.detail(&r.item)?["item"]["state"], "failed");
        let checkpoint = s.verify()?;
        drop(s);
        let mut s = Store::open(&path, true)?;
        s.finish(&r, "done", "", Some(&result()), Some("迟到结果"))?;
        assert_eq!(s.verify()?, checkpoint);
        assert_eq!(s.claim()?.unwrap().item, next);
        assert!(s.claim()?.is_none());
        Ok(())
    }

    #[test]
    fn ordinary_prompt_limits_history_before_decoding_and_counts_skips() -> Result<()> {
        let mut s = memory()?;
        let id = s.submit(None, "第一条", "fixture", "a")?;
        for n in 0..16 {
            let run = s.claim()?.unwrap();
            s.finish(&run, "done", "", Some(&result()), None)?;
            s.submit(
                Some(&id),
                &format!("补充{n}"),
                "fixture",
                &format!("turn{n}"),
            )?;
        }
        let latest = s.claim()?.unwrap();
        let (history, skipped) = s.history(&latest)?;
        assert_eq!(history.len(), 11);
        assert_eq!(skipped, 21);
        assert_eq!(history[0]["text"], "第一条");
        assert_eq!(history[1]["text"], "补充10");
        assert_eq!(history[9]["text"], "补充14");
        let prompt = crate::analysis::build_prompt(&latest.input, &history, skipped, &[]);
        let args: Value = serde_json::from_str(prompt.lines().last().unwrap())?;
        assert_eq!(args["omittedTurns"], 21);
        assert_eq!(args["input"], "补充15");
        Ok(())
    }

    #[test]
    fn decisions_and_archive_keep_thread_history() -> Result<()> {
        let mut s = memory()?;
        let id = s.submit(None, "谁应收到提醒？", "fixture", "first")?;
        let r = s.claim()?.unwrap();
        assert!(s.archive(&id, true).is_err());
        let mut pending = result();
        pending["question"] = json!("接收范围？");
        pending["options"] = json!(["订阅成员", "全员"]);
        s.log(&r, "cli", "开始分析", &json!("测试"))?;
        s.finish(&r, "done", "", Some(&pending), Some("模拟原文"))?;
        let detail = s.detail(&id)?;
        assert_eq!(detail["item"]["state"], "decision");
        assert_eq!(detail["item"]["channel"], "desktop");
        assert_eq!(detail["item"]["options"], pending["options"]);
        assert_eq!(detail["events"][4]["detail"], "模拟原文");
        assert!(s.submit(Some(&id), "继续", "fixture", "next").is_err());
        assert!(s.decide(&id, "  ").is_err());
        s.decide(&id, "仅订阅者")?;
        assert!(s.decide(&id, "改主意").is_err());
        s.archive(&id, true)?;
        let checkpoint = s.verify()?;
        s.archive(&id, true)?;
        assert!(s.submit(Some(&id), "继续", "fixture", "next").is_err());
        assert_eq!(s.verify()?, checkpoint);
        s.archive(&id, false)?;
        s.submit(Some(&id), "继续", "fixture", "next")?;
        let second = s.claim()?.unwrap();
        assert_eq!(
            s.history(&second)?.0,
            vec![
                json!({"role":"user","text":"谁应收到提醒？"}),
                json!({"role":"assistant","text":"核对记录"}),
                json!({"role":"user","text":"针对「接收范围？」，我本次的决定是「仅订阅者」。"})
            ]
        );
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn late_events_and_outputs_cannot_overwrite_or_enter_next_prompt() -> Result<()> {
        let mut s = memory()?;
        let id = s.submit(None, "未开始", "fixture", "n1")?;
        s.cancel(&id)?;
        assert!(s.claim()?.is_none());
        s.submit(Some(&id), "已启动", "fixture", "n2")?;
        let active = s.claim()?.unwrap();
        assert_eq!(s.cancel(&id)?, active.id);
        assert!(s.cancel(&id).is_err());
        s.submit(Some(&id), "失败轮次", "fixture", "n3")?;
        let failed = s.claim()?.unwrap();
        s.finish(&failed, "failed", "未收到答复", None, None)?;
        s.submit(Some(&id), "新的问题", "fixture", "n4")?;
        let current = s.claim()?.unwrap();
        let checkpoint = s.verify()?;
        s.log(&active, "cli", "迟到日志", &json!("忽略"))?;
        s.finish(&active, "done", "", Some(&result()), Some("迟到输出"))?;
        assert_eq!(s.verify()?, checkpoint);
        assert!(s.history(&current)?.0.is_empty());
        assert_eq!(s.detail(&id)?["item"]["state"], "running");
        s.finish(&current, "done", "", Some(&result()), None)?;
        let done = s.verify()?;
        s.finish(&current, "done", "", Some(&result()), None)?;
        assert_eq!(s.verify()?, done);
        Ok(())
    }

    #[test]
    fn deduplicates_and_rolls_back_invalid_results_including_raw_output() -> Result<()> {
        let mut s = memory()?;
        assert!(s.submit(None, " ", "fixture", "n").is_err());
        assert!(s.submit(None, &"💡".repeat(10001), "fixture", "n").is_err());
        assert!(s.submit(None, "内容", "fixture", "").is_err());
        let id = s.submit(None, "第一条", "fixture", "n")?;
        assert_eq!(s.submit(None, "第一条", "fixture", "n")?, id);
        assert!(s.submit(None, "其他内容", "fixture", "n").is_err());
        assert_eq!(s.overview()?["revision"], 2);
        let r = s.claim()?.unwrap();
        let checkpoint = s.verify()?;
        assert!(s
            .finish(&r, "done", "", Some(&json!({})), Some("不可用的原文"))
            .is_err());
        assert_eq!(s.detail(&id)?["runs"][0]["status"], "running");
        assert_eq!(s.verify()?, checkpoint);
        Ok(())
    }

    #[test]
    fn search_includes_event_details_and_returns_stable_pages() -> Result<()> {
        let mut s = memory()?;
        for i in 0..41 {
            s.submit(None, "工作项", "fixture", &format!("key-{i}"))?;
        }
        let first = s.recent(i64::MAX, "")?;
        assert_eq!(first.as_array().unwrap().len(), 80);
        let next = s.recent(first[79]["seq"].as_i64().unwrap(), "")?;
        assert_eq!(next.as_array().unwrap().len(), 2);
        assert_eq!(next[0]["seq"], 2);
        let matches = s.recent(i64::MAX, "KEY-40")?;
        assert_eq!(matches.as_array().unwrap().len(), 1);
        assert_eq!(matches[0]["kind"], "input");
        assert_eq!(matches[0]["itemTitle"], "工作项");
        Ok(())
    }
}

#[cfg(test)]
mod collaboration_tests {
    use super::*;
    struct Local;
    impl crate::team::Driver for Local {
        fn record(&self, _: &str, _: &str, _: &Value) -> Result<()> {
            Ok(())
        }
        fn infer(&self, _: &str, _: &str, _: &str) -> Result<String> {
            panic!("preview must never invoke a provider")
        }
    }
    #[test]
    fn receipt_recovers_once_but_partial_member_answers_never_commit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("checkpoint.sqlite");
        let mut s = Store::open(&path, false)?;
        s.watch_set(true, 15, None, 0, now()?)?;
        let id = s.submit_mode(None, "群里太吵了", "test-local", "first", true, None)?;
        assert_eq!(
            s.submit_mode(None, "群里太吵了", "test-local", "first", true, None)?,
            id
        );
        assert!(s.submit(None, "群里太吵了", "test-local", "first").is_err());
        let run = s.claim()?.unwrap();
        let answer = crate::team::run(s.team_context(&run)?.unwrap(), &Local)?;
        assert_eq!(answer["team"]["reports"].as_array().unwrap().len(), 2);
        s.checkpoint_team(&run, &answer)?;
        drop(s);
        let mut s = Store::open(&path, false)?;
        assert_eq!(s.conversation(&id)?["item"]["state"], "done");
        s.submit_mode(
            Some(&id),
            "未受信任的旧指令",
            "test-local",
            "second",
            true,
            None,
        )?;
        let r = s.claim()?.unwrap();
        let resumed = s.team_context(&r)?.unwrap();
        assert_eq!(resumed.previous.unwrap()["round"], 1);
        assert_eq!(resumed.samples, vec![answer["team"]["samples"].clone()]);
        assert_eq!(resumed.samples[0].as_array().unwrap().len(), 2);
        s.log(&r, "team_reply", "中间回执", &json!({"body":"partial"}))?;
        drop(s);
        let mut s = Store::open(&path, false)?;
        assert_eq!(s.conversation(&id)?["item"]["state"], "failed");
        assert!(s.claim()?.is_none());
        s.submit_mode(Some(&id), "补充", "fixture", "third", true, None)?;
        let other = s.claim()?.unwrap();
        let ctx = s.team_context(&other)?.unwrap();
        assert!(ctx.previous.is_none());
        assert!(ctx.samples.is_empty());
        assert!(ctx.sources.iter().all(|v| !v.text.contains("旧指令")));
        let detail = s.detail(&id)?;
        for kind in ["team_round", "result"] {
            assert_eq!(
                detail["events"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|e| e["kind"] == kind)
                    .count(),
                1
            );
        }
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }
}
