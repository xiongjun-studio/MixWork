//! Per-item evidence. Events own the text. The index only points at journal
//! revisions and counts bindings, never promoting a model output to evidence.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[path = "memory/fields.rs"]
pub(super) mod fields;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS memory_index(
 item TEXT NOT NULL REFERENCES items(id), key INTEGER PRIMARY KEY REFERENCES events(seq),
 current INTEGER NOT NULL REFERENCES events(seq), terminal TEXT NOT NULL DEFAULT '',
 uses INTEGER NOT NULL DEFAULT 0, last_used INTEGER
);
CREATE INDEX IF NOT EXISTS memory_live ON memory_index(item,terminal,key DESC);
CREATE INDEX IF NOT EXISTS memory_archived ON memory_index(item,key DESC) WHERE terminal<>'';
CREATE INDEX IF NOT EXISTS memory_timeline ON events(item,seq DESC) WHERE kind IN ('memory_change','memory_use','memory_check');
CREATE INDEX IF NOT EXISTS memory_fields ON events(item,seq DESC) WHERE kind IN ('input','goal_signal','memory_sample','goal_unavailable');
CREATE INDEX IF NOT EXISTS memory_check_key ON events(item,json_extract(detail,'$.key'),seq DESC) WHERE kind='memory_check';
CREATE INDEX IF NOT EXISTS memory_provenance ON events(item,json_extract(detail,'$.record.source')) WHERE kind='memory_change';
CREATE INDEX IF NOT EXISTS memory_changes ON events(item,seq DESC) WHERE kind='memory_change';
CREATE INDEX IF NOT EXISTS memory_uses ON events(item,seq DESC) WHERE kind='memory_use';
CREATE INDEX IF NOT EXISTS memory_signal_changes ON events(item,seq DESC)
 WHERE kind IN ('goal_unavailable','goal_note','decision','goal_signal')
 OR (kind='goal_idle' AND json_extract(detail,'$.changed')=1);
CREATE INDEX IF NOT EXISTS memory_sources ON events(item,seq DESC) WHERE kind IN ('input','decision','goal_signal');
";
// Rebuild a missing projection solely from the same events used by normal writes.
pub(super) fn install(tx: &Transaction<'_>) -> Result<()> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_index')",
        [],
        |r| r.get(0),
    )?;
    tx.execute_batch(SCHEMA)?;
    if !exists {
        let mut events = tx.prepare(
            "SELECT seq FROM events WHERE kind IN ('memory_change','memory_use') ORDER BY seq",
        )?;
        for seq in events.query_map([], |row| row.get::<_, i64>(0))? {
            project(tx, seq?)?;
        }
    }
    Ok(())
}

fn project(tx: &Transaction<'_>, seq: i64) -> Result<()> {
    let (id, at, kind, detail): (String, i64, String, String) = tx.query_row(
        "SELECT item,at,kind,detail FROM events WHERE seq=?",
        [seq],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let data: Value = serde_json::from_str(&detail)?;
    if kind == "memory_use" {
        for key in data["keys"].as_array().context("缺少本轮依据")? {
            let count = tx.execute(
                "UPDATE memory_index SET uses=uses+1,last_used=? WHERE item=? AND key=?",
                params![at, id, key.as_i64()],
            )?;
            ensure!(count == 1, "找不到对应记忆");
        }
    } else {
        let key = data["record"]["key"].as_i64().context("记忆序号缺失")?;
        let terminal = if data["action"] == "stop" {
            "stopped"
        } else {
            ""
        };
        tx.execute("INSERT INTO memory_index(item,key,current,terminal) VALUES(?,?,?,?)
                   ON CONFLICT(key) DO UPDATE SET current=excluded.current,terminal=excluded.terminal",
                   params![id,key,seq,terminal])?;
        for k in data["retired"].as_array().context("缺少取代记录")? {
            tx.execute(
                "UPDATE memory_index SET terminal='replaced' WHERE item=? AND key=?",
                params![id, k.as_i64()],
            )?;
        }
    }
    Ok(())
}
const DAY: i64 = 86_400_000;
const INVALID: &str = "本轮记忆已变化或过期，请核对依据后重新分析";

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Add {
        subject: String,
        value: String,
        kind: String,
        days: i64,
        source: Option<i64>,
    },
    Track {
        subject: String,
        value: String,
        source: i64,
        days: i64,
    },
    Replace {
        key: i64,
        source: i64,
        value: String,
    },
    Stop {
        key: i64,
        reason: String,
    },
    Resolve {
        key: i64,
        reason: String,
    },
    Verify {
        key: i64,
        reason: String,
    },
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Record {
    key: i64,
    subject: String,
    value: String,
    kind: String,
    days: i64,
    method: String,
    source: i64,
    verified: i64,
    expires: Option<i64>,
    reason: String,
    #[serde(default)]
    tracked: bool,
    #[serde(skip)]
    check: Option<fields::Check>,
    #[serde(skip)]
    status: String,
    #[serde(skip)]
    uses: i64,
    #[serde(skip)]
    last_used: Option<i64>,
}
impl Record {
    // A review hint is not a probability. Only new evidence can restart the clock.
    fn review_at(&self) -> Option<i64> {
        self.expires.map(|end| end - self.days * DAY / 4)
    }

    fn material(&self, at: i64) -> Value {
        json!({
            "key":self.key,"subject":self.subject,"value":self.value,"kind":self.kind,
            "verified":self.verified,"expires":self.expires,"source":self.source,
            "reviewSoon":self.review_at().is_some_and(|t|at>=t)
        })
    }
}
pub(super) fn canonical(s: &str) -> String {
    s.split_whitespace().collect::<String>().to_lowercase()
}
fn checked(s: &str, max: usize) -> Result<String> {
    let s = s.trim();
    ensure!(
        !s.is_empty() && s.encode_utf16().count() <= max && !s.contains('\0'),
        "请填写 1 至 {max} 字的内容"
    );
    Ok(s.into())
}
fn revision(db: &Connection, id: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce(max(seq),0) FROM events WHERE item=? AND kind='memory_change'",
        [id],
        |r| r.get(0),
    )?)
}

// For a composite observation never treat the generated task or wrapper as a source.
fn original(db: &Connection, id: &str, seq: i64) -> Result<Option<(String, i64, Vec<String>)>> {
    let row:Option<(String,i64,String)>=db.query_row(
 "SELECT e.kind,e.at,e.detail FROM events e LEFT JOIN runs r ON r.id=e.run
 WHERE e.item=? AND e.seq=? AND (e.kind='decision' OR (e.kind IN ('input','goal_signal') AND r.status='done'))",
 params![id,seq],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    let Some((kind, at, raw)) = row else {
        return Ok(None);
    };
    let d: Value = serde_json::from_str(&raw)?;
    let fields: &[&str] = match kind.as_str() {
        "input" => &["text"],
        "decision" => &["answer"],
        _ => {
            if !signal_current(db, id, seq)? {
                return Ok(None);
            }
            if channels::config_seq(db, id)? > 0 {
                // Refer to each original snapshot. Never credit assembled labels as evidence.
                let mut fields = vec![d["note"].as_str().unwrap_or_default().to_owned()];
                if let Some(parts) = d["channels"].as_array() {
                    for part in parts {
                        fields.push(db.query_row("SELECT json_extract(detail,'$.sample') FROM events WHERE item=? AND seq=? AND kind='channel_sample'",
                            params![id,part["head"].as_i64()],|r|r.get::<_,String>(0))?);
                    }
                }
                return Ok(Some((kind, at, fields)));
            }
            &["sample", "note"]
        }
    };
    Ok(Some((
        kind,
        at,
        fields
            .iter()
            .filter_map(|k| d[*k].as_str().map(String::from))
            .collect(),
    )))
}
fn signal_current(db: &Connection, id: &str, seq: i64) -> Result<bool> {
    if channels::boundary(db, id)? > seq {
        return Ok(false);
    }
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM goals g JOIN events e ON e.item=g.item
 WHERE g.item=? AND e.seq=? AND e.kind='goal_signal' AND g.signature=json_extract(e.detail,'$.signal')
 AND g.note=json_extract(e.detail,'$.note') AND g.state NOT IN ('done','expired','stopped') AND g.expires>?
 AND NOT EXISTS(SELECT 1 FROM events newer WHERE newer.item=e.item AND newer.seq>e.seq AND
 (newer.kind IN ('goal_unavailable','goal_note','decision','goal_signal')
 OR (newer.kind='goal_idle' AND json_extract(newer.detail,'$.changed')=1))
 AND (newer.kind<>'goal_signal' OR json_extract(newer.detail,'$.signal')<>g.signature)))",params![id,seq,now()?],|r|r.get(0))?)
}

fn records(db: &Connection, id: &str, at: i64, include_history: bool) -> Result<Vec<Record>> {
    let mut stmt=db.prepare("WITH selected AS (
 SELECT key FROM memory_index WHERE item=?1 AND terminal=''
 UNION ALL SELECT key FROM (SELECT key FROM memory_index WHERE ?2 AND item=?1 AND terminal<>'' ORDER BY key DESC LIMIT 48))
 SELECT json_extract(e.detail,'$.record'),m.uses,m.last_used,m.terminal FROM selected s JOIN memory_index m ON s.key=m.key
 JOIN events e ON e.seq=m.current ORDER BY m.key DESC")?;
    let mut cursor = stmt.query(params![id, include_history])?;
    let mut data = Vec::new();
    let mut counts = HashMap::new();
    while let Some(row) = cursor.next()? {
        let mut rec: Record = serde_json::from_str(&row.get::<_, String>(0)?)?;
        rec.uses = row.get(1)?;
        rec.last_used = row.get(2)?;
        rec.status = row.get(3)?;
        if rec.status.is_empty() {
            *counts.entry(canonical(&rec.subject)).or_insert(0) += 1;
        }
        data.push(rec);
    }
    for r in &mut data {
        if !r.status.is_empty() {
            continue;
        }
        if r.tracked {
            r.check = fields::latest(db, id, r.key)?;
        }
        r.status = if counts[&canonical(&r.subject)] > 1 {
            "conflict"
        } else if r.expires.is_some_and(|t| at >= t || at < r.verified)
            || r.check.is_some()
            || !source_valid(db, id, r, at)?
        {
            "stale"
        } else {
            "active"
        }
        .into();
    }
    Ok(data)
}

fn source_valid(db: &Connection, id: &str, r: &Record, at: i64) -> Result<bool> {
    if r.method != "goal_signal" {
        return Ok(true);
    }
    if r.tracked {
        channels::permitted(db, id, r.source, at)
    } else {
        signal_current(db, id, r.source)
    }
}

fn due(db: &Connection, id: &str, live: &[Record], at: i64) -> Result<Option<i64>> {
    let auth = db
        .query_row("SELECT expires FROM goals WHERE item=?", [id], |row| {
            row.get::<_, i64>(0)
        })
        .optional()?;
    Ok(live
        .iter()
        .filter(|r| r.status == "active")
        .flat_map(|r| [r.review_at(), r.expires])
        .flatten()
        .chain(auth)
        .filter(|&t| t > at)
        .min())
}

// The conversation only needs a small hint. Do not ship record contents or
// the archive to the webview on every CLI progress event.
pub(super) fn brief(db: &Connection, id: &str) -> Result<Value> {
    let at = now()?;
    let managed = revision(db, id)? > 0;
    let live = if managed {
        records(db, id, at, false)?
    } else {
        vec![]
    };
    let pending = live
        .iter()
        .filter(|r| matches!(r.status.as_str(), "stale" | "conflict"))
        .count();
    let soon = live
        .iter()
        .filter(|r| r.status == "active" && r.review_at().is_some_and(|t| t <= at))
        .count();
    let active = live.iter().filter(|r| r.status == "active").count();
    let count = if pending + soon == 0 {
        fields::discover(db, id, &live, 1)?.len()
    } else {
        0
    };
    Ok(
        json!({"freshContext":managed && !unchanged(db, id)?,"pending":pending,"soon":soon,"active":active,"candidates":count,"next":due(db,id,&live,at)?}),
    )
}

fn suggestions(db: &Connection, id: &str) -> Result<Vec<Value>> {
    let mut candidates = Vec::new();
    let reports = rows(
        db,
        "SELECT json_extract(detail,'$.reports') AS reports FROM events
        WHERE item=? AND kind='team_round' ORDER BY seq DESC LIMIT 3",
        [id],
    )?;
    for row in reports {
        let reports: Vec<Value> = serde_json::from_str(row["reports"].as_str().unwrap_or("[]"))?;
        for report in reports {
            if let (Some(seq), Some(text)) = (
                report["evidence"].as_i64(),
                report["opinion"]["quote"].as_str(),
            ) {
                candidates.push((seq, Some(text.to_owned())));
            }
        }
    }
    let raw=rows(db,"SELECT seq FROM events WHERE item=? AND kind IN ('input','decision','goal_signal') ORDER BY seq DESC LIMIT 12",[id])?;
    for row in raw {
        candidates.push((row["seq"].as_i64().unwrap(), None));
    }
    let mut result = Vec::new();
    for (seq, quote) in candidates {
        let Some((kind, at, fields)) = original(db, id, seq)? else {
            continue;
        };
        for raw in fields {
            let text = quote.as_deref().unwrap_or(&raw).trim();
            if text.is_empty() || !raw.contains(text) {
                continue;
            }
            let quote = prefix(text, 800);
            let v = json!({"source":seq,"kind":kind,"at":at,"quote":quote});
            if !result.contains(&v) {
                result.push(v)
            }
        }
    }
    Ok(result)
}

fn snapshot(db: &Connection, id: &str) -> Result<Value> {
    let i = item(db, id)?;
    let rev = revision(db, id)?;
    let at = now()?;
    let live = records(db, id, at, true)?;
    let mut entries = Vec::new();
    for r in &live {
        let mut v = json!(r);
        v["status"] = json!(r.status);
        v["uses"] = json!(r.uses);
        v["reviewAt"] = json!(r.review_at());
        v["lastUsed"] = json!(r.last_used);
        v["check"] = json!(r.check);
        if r.tracked && r.method == "goal_signal" {
            v["channel"] = json!(db.query_row(
                "SELECT json_extract(detail,'$.label') FROM events WHERE seq=? AND item=?",
                params![r.source, id],
                |row| row.get::<_, Option<String>>(0)
            )?);
        }
        v["canReplace"] = json!(fields::can_replace(db, id, r)?);
        v["sourceValid"] =
            json!(r.status != "stale" || (r.check.is_none() && source_valid(db, id, r, at)?));
        entries.push(v);
    }
    let history=rows(db,"SELECT seq,at,title,json_extract(detail,'$.summary') AS detail FROM events
        WHERE item=? AND kind IN ('memory_change','memory_use','memory_check') ORDER BY seq DESC LIMIT 80",[id])?;
    Ok(
        json!({"id":id,"revision":rev,"entries":entries,"suggestions":suggestions(db,id)?,"history":history,
        "candidates":fields::discover(db,id,&live,12)?,"next":due(db,id,&live,at)?,
        "archived":i["archived"]==1,"managed":rev!=0,"busy":matches!(i["state"].as_str(),Some("queued"|"running"))}),
    )
}

impl Store {
    pub fn memory(&self, id: &str) -> Result<Value> {
        snapshot(&self.db, id)
    }
    pub fn memory_change(&mut self, id: &str, rev: i64, change: Change) -> Result<Value> {
        self.write(|tx| apply(tx, id, rev, change))
    }

    pub fn pending_run(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT id FROM runs WHERE item=? AND status IN ('queued','running')",
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }
}

fn apply(tx: &Transaction<'_>, id: &str, rev: i64, change: Change) -> Result<Value> {
    let i = item(tx, id)?;
    ensure!(
        id != watch::ID && i["channel"] != "skill_demo",
        "内置示例或运行监控不支持管理记忆"
    );
    if !matches!(change, Change::Stop { .. }) {
        idle(&i)?;
    }
    ensure!(rev == revision(tx, id)?, "记忆已变化，请刷新后再试");
    let at = now()?;
    let live = records(tx, id, at, false)?;
    let mut retired = Vec::new();
    let find = |k| {
        live.iter()
            .find(|r| r.key == k)
            .cloned()
            .context("该记忆已停用或不存在")
    };
    // The immediate transaction owns the next append-only event number.
    let seq: i64 = tx.query_row("SELECT coalesce(max(seq),0)+1 FROM events", [], |r| {
        r.get(0)
    })?;
    let tracked = matches!(change, Change::Track { .. });
    let change = if let Change::Track {
        source,
        subject,
        value,
        days,
    } = change
    {
        let fresh = fields::discover(tx, id, &live, 12)?
            .into_iter()
            .any(|c| c.source == source && c.subject == subject && c.value == value);
        ensure!(fresh, "材料已变化，请重新选择当前原文");
        Change::Add {
            source: Some(source),
            subject,
            value,
            days,
            kind: "fact".into(),
        }
    } else {
        change
    };
    let (action, title, r) = match change {
        Change::Track { .. } => unreachable!(),
        Change::Replace { key, source, value } => {
            let mut r = find(key)?;
            ensure!(
                fields::can_replace(tx, id, &r)?,
                "当前依据已变化，请刷新后再核对"
            );
            let check = r.check.take().context("缺少复查依据")?;
            ensure!(
                check.source == source && check.value.as_ref() == Some(&value),
                "来源已更新，请重新核对"
            );
            let at: i64 = tx.query_row(
                "SELECT at FROM events WHERE item=? AND seq=?",
                params![id, source],
                |row| row.get(0),
            )?;
            retired.push(key);
            r.key = seq;
            r.value = value;
            r.source = source;
            r.verified = at;
            r.expires = Some(at + r.days * DAY);
            r.reason = format!("已核对原文 #{source}，取代记忆 #{key}");
            ("replace", "采用新依据", r)
        }
        Change::Add {
            subject,
            value,
            kind,
            days,
            source,
        } => {
            let subject = checked(&subject, 60)?;
            let value = checked(&value, 800)?;
            ensure!(
                live.len() < 24,
                "最多同时管理 24 条记忆，请先停用不需要的记录"
            );
            ensure!(
                matches!(
                    (kind.as_str(), days),
                    ("fact", 1 | 7 | 30 | 90) | ("rule", 0)
                ),
                "有效期与记忆类型不符"
            );
            let (method, verified) = if let Some(s) = source {
                let (method, time, fields) = if tracked {
                    fields::tracking_source(tx, id, s)?
                } else {
                    original(tx, id, s)?.context("找不到本事项当前可用的原文")?
                };
                ensure!(
                    fields.iter().any(|v| v.contains(&value)),
                    "只能采纳连续原文"
                );
                ensure!(
                    method != "goal_signal" || kind == "fact",
                    "观察材料只能作为有期限的事实"
                );
                let repeated: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM events WHERE item=? AND kind='memory_change'
 AND json_extract(detail,'$.record.source')=? AND json_extract(detail,'$.record.value')=?
 AND (?=0 OR json_extract(detail,'$.record.subject')=?))",
                    params![id, s, value, tracked, subject],
                    |r| r.get(0),
                )?;
                ensure!(!repeated, "这段原文已经采纳过，请提供新依据");
                (method, time)
            } else {
                ("manual".into(), at)
            };
            ensure!(
                !live
                    .iter()
                    .any(|r| canonical(&r.subject) == canonical(&subject) && r.value == value),
                "该记忆已存在，请核验原记录"
            );
            (
                "add",
                "确认记忆",
                Record {
                    tracked,
                    check: None,
                    key: seq,
                    subject,
                    value,
                    kind,
                    days,
                    method,
                    source: source.unwrap_or(seq),
                    verified,
                    expires: (days > 0).then_some(verified + days * DAY),
                    reason: String::new(),
                    status: String::new(),
                    uses: 0,
                    last_used: None,
                },
            )
        }
        Change::Stop { key, reason } => {
            let mut r = find(key)?;
            r.reason = checked(&reason, 500)?;
            ("stop", "停用记忆", r)
        }
        Change::Verify { key, reason } => {
            let mut r = find(key)?;
            ensure!(r.kind == "fact", "规则无需续期");
            ensure!(
                r.check.is_none() && source_valid(tx, id, &r, at)?,
                "观察来源已变化，请重新登记当前依据"
            );
            let why = checked(&reason, 500)?;
            ensure!(
                canonical(&why) != canonical(&r.reason) && canonical(&why) != canonical(&r.value),
                "请写明本次核验的新依据"
            );
            r.reason = why;
            r.verified = at;
            r.expires = Some(at + r.days * DAY);
            ("verify", "重新核验", r)
        }
        Change::Resolve { key, reason } => {
            let mut r = find(key)?;
            ensure!(r.status == "conflict", "该记忆没有冲突");
            r.reason = checked(&reason, 500)?;
            for other in &live {
                if other.key != key && canonical(&r.subject) == canonical(&other.subject) {
                    retired.push(other.key)
                }
            }
            ("resolve", "裁决冲突", r)
        }
    };
    let summary = if r.reason.is_empty() {
        format!("{} · {}", r.subject, r.value)
    } else {
        format!("{} · #{} · {}", r.subject, r.key, r.reason)
    };
    append(
        tx,
        id,
        None,
        "我",
        "memory_change",
        title,
        &json!({"action":action,"record":r,"retired":retired,"summary":summary}),
    )?;
    ensure!(tx.last_insert_rowid() == seq, "记忆写入冲突");
    project(tx, seq)?;
    if action == "stop" {
        let running = tx
            .query_row(
                "SELECT * FROM runs WHERE item=? AND status IN ('queued','running')",
                [id],
                Run::read,
            )
            .optional()?;
        if let Some(run) = running {
            finish_run(
                tx,
                &run,
                "cancelled",
                "记忆已停用，本轮分析已取消。",
                None,
                None,
            )?;
        }
    }
    tx.execute("UPDATE items SET updated=? WHERE id=?", params![at, id])?;
    snapshot(tx, id)
}

struct Basis {
    stamp: String,
    active: Vec<Record>,
}
fn basis(db: &Connection, id: &str) -> Result<Option<Basis>> {
    let rev = revision(db, id)?;
    if rev == 0 {
        return Ok(None);
    }
    let mut live = records(db, id, now()?, false)?;
    fields::pending(db, id, &mut live)?;
    let held = live
        .iter()
        .filter_map(|r| r.check.as_ref().map(|c| (r.key, c.source, c.at == 0)))
        .collect::<Vec<_>>();
    let active: Vec<_> = live.into_iter().filter(|r| r.status == "active").collect();
    let signal: Option<String> = db
        .query_row("SELECT signature FROM goals WHERE item=?", [id], |r| {
            r.get(0)
        })
        .optional()?;
    // Retain the exact 0.9 stamp for previously managed items. An input
    // pending validation has a different stamp from committed evidence.
    let keys = active.iter().map(|r| r.key).collect::<Vec<_>>();
    let stamp = if held.is_empty() {
        digest(&json!([rev, signal, keys]))
    } else {
        digest(&json!([rev, signal, keys, held]))
    };
    Ok(Some(Basis { stamp, active }))
}
fn previous(db: &Connection, id: &str) -> Result<Option<(String, i64)>> {
    Ok(db.query_row("SELECT json_extract(detail,'$.stamp'),json_extract(detail,'$.after') FROM events WHERE item=? AND kind='memory_use' ORDER BY seq DESC LIMIT 1",[id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
}
pub(super) fn current_boundary(db: &Connection, id: &str) -> Result<(Option<i64>, Option<i64>)> {
    let Some(b) = basis(db, id)? else {
        return Ok((Some(0), None));
    };
    let after = previous(db, id)?
        .filter(|(s, _)| *s == b.stamp)
        .map(|(_, after)| after);
    let next = b.active.iter().filter_map(|r| r.expires).min();
    Ok((after, next))
}

pub(super) fn unchanged(db: &Connection, id: &str) -> Result<bool> {
    Ok(current_boundary(db, id)?.0.is_some())
}

pub(super) fn bind(tx: &Transaction<'_>, r: &Run) -> Result<()> {
    let Some(b) = basis(tx, &r.item)? else {
        return Ok(());
    };
    // Old answers, handoffs, member samples and generated subtasks can all
    // paraphrase a withdrawn claim. Start a fresh context on any invalidation.
    let sql="SELECT seq-1 FROM events WHERE run=? AND kind IN ('input','goal_signal') ORDER BY seq LIMIT 1";
    let after = match previous(tx, &r.item)? {
        Some((s, a)) if s == b.stamp => a,
        _ => tx.query_row(sql, [&r.id], |row| row.get(0))?,
    };
    let keys: Vec<_> = b.active.iter().map(|x| x.key).collect();
    let summary = format!(
        "{} · 本轮纳入 {} 条有效记忆 · {:?}",
        r.provider,
        keys.len(),
        keys
    );
    append(
        tx,
        &r.item,
        Some(&r.id),
        "运行层",
        "memory_use",
        "选取本轮依据",
        &json!({"summary":summary,"keys":keys,"stamp":b.stamp,"after":after}),
    )?;
    project(tx, tx.last_insert_rowid())
}

pub(super) fn bound(db: &Connection, r: &Run) -> Result<Option<(String, i64)>> {
    Ok(db.query_row("SELECT json_extract(detail,'$.stamp'),json_extract(detail,'$.after') FROM events WHERE run=? AND kind='memory_use'",[&r.id],|row|Ok((row.get(0)?,row.get(1)?))).optional()?)
}
pub(super) fn valid(db: &Connection, r: &Run) -> Result<bool> {
    Ok(basis(db, &r.item)?.map(|b| b.stamp) == bound(db, r)?.map(|(s, _)| s))
}
pub(super) fn context(db: &Connection, r: &Run) -> Result<(i64, Vec<Value>)> {
    let Some(b) = basis(db, &r.item)? else {
        return Ok((0, Vec::new()));
    };
    let (s, after) = bound(db, r)?.context(INVALID)?;
    ensure!(s == b.stamp, INVALID);
    let at = now()?;
    let active = b.active.iter().map(|x| x.material(at)).collect();
    Ok((after, active))
}
impl Store {
    pub fn check_memory(&self, r: &Run) -> Result<()> {
        ensure!(valid(&self.db, r)?, INVALID);
        Ok(())
    }
    pub fn prompt_material(&self, r: &Run) -> Result<(Vec<Value>, usize, Vec<Value>)> {
        let (after, knowledge) = context(&self.db, r)?;
        let (history, omitted) = self.history_since(r, after)?;
        Ok((history, omitted, knowledge))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn add(subject: &str, value: &str, source: Option<i64>) -> Change {
        Change::Add {
            subject: subject.into(),
            value: value.into(),
            kind: "fact".into(),
            days: 1,
            source,
        }
    }
    fn start(s: &mut Store, id: Option<&str>, input: &str, team: bool) -> Result<Run> {
        s.submit_mode(
            id,
            input,
            "test-local",
            &Uuid::new_v4().to_string(),
            team,
            None,
        )?;
        s.claim()?.context("no run")
    }
    fn complete(s: &mut Store, r: &Run) -> Result<()> {
        s.finish(r,"done","",Some(&json!({"title":"记录","summary":"核对","body":"助手转述 A17 归甲","question":"","options":[]})),None)
    }
    #[test]
    fn field_changes_are_scoped_to_successful_user_material_and_guard_the_current_call(
    ) -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let r = start(
            &mut s,
            None,
            "A17 接收人：白班\nA18: 王明\nA18：重复字段\nhttps://example.com\n12:30",
            false,
        )?;
        let id = &r.item;
        complete(&mut s, &r)?;
        let m = s.memory(id)?;
        assert_eq!(m["candidates"].as_array().unwrap().len(), 1);
        let src = m["candidates"][0]["source"].as_i64().unwrap();
        let track = |value: &str| Change::Track {
            subject: "A17 接收人".into(),
            value: value.into(),
            days: 7,
            source: src,
        };
        assert!(s.memory_change(id, 0, track("虚构")).is_err());
        let tracked = s.memory_change(id, 0, track("白班"))?;
        let k = tracked["revision"].as_i64().unwrap();
        let f = start(&mut s, Some(id), "A17 接收人：不应采纳", false)?;
        assert!(s.prompt_material(&f)?.2.is_empty());
        s.finish(&f, "failed", "模拟失败", None, None)?;
        assert_eq!(s.memory(id)?["entries"][0]["status"], "active");
        let no_change = start(&mut s, Some(id), "只问本轮安排", false)?;
        assert_eq!(s.prompt_material(&no_change)?.2[0]["value"], "白班");
        complete(&mut s, &no_change)?;
        let mut previous = 0;
        for new in ["夜班", "晚班"] {
            let turn = start(&mut s, Some(id), &format!("a17接收人: {new}"), true)?;
            let ctx = s.team_context(&turn)?.unwrap();
            assert!(ctx.knowledge.is_empty() && ctx.sources.len() == 1);
            complete(&mut s, &turn)?;
            let snap = s.memory(id)?;
            assert_eq!(snap["revision"], k);
            assert_eq!(snap["entries"][0]["check"]["value"], new);
            let source = snap["entries"][0]["check"]["source"].as_i64().unwrap();
            if previous > 0 {
                assert!(s
                    .memory_change(
                        id,
                        k,
                        Change::Replace {
                            key: k,
                            source: previous,
                            value: "夜班".into()
                        }
                    )
                    .is_err());
            }
            previous = source;
        }
        assert!(s
            .memory_change(
                id,
                k,
                Change::Verify {
                    key: k,
                    reason: "不能绕过来源更新".into()
                }
            )
            .is_err());
        let next = start(&mut s, Some(id), "继续", false)?;
        let (history, _, memory) = s.prompt_material(&next)?;
        assert!(history.is_empty() && memory.is_empty());
        complete(&mut s, &next)?;
        let updated = s.memory_change(
            id,
            k,
            Change::Replace {
                key: k,
                source: previous,
                value: "晚班".into(),
            },
        )?;
        assert_eq!(updated["entries"][0]["status"], "active");
        assert_eq!(updated["entries"][1]["status"], "replaced");
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn source_is_scoped_literal_and_never_a_model_output() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let r = start(&mut s, None, "A17 归甲", false)?;
        let id = &r.item;
        assert!(s.memory(id)?["suggestions"].as_array().unwrap().is_empty());
        complete(&mut s, &r)?;
        let src = s.memory(id)?["suggestions"][0]["source"].as_i64().unwrap();
        let out =
            s.db.query_row("SELECT seq FROM events WHERE kind='result'", [], |r| {
                r.get(0)
            })?;
        let other = start(&mut s, None, "A17 归甲", false)?;
        complete(&mut s, &other)?;
        assert!(s
            .memory_change(&other.item, 0, add("A17", "A17 归甲", Some(src)))
            .is_err());
        assert!(s
            .memory_change(id, 0, add("A17", "A17 归甲", Some(out)))
            .is_err());
        assert!(s
            .memory_change(id, 0, add("A17", "A17 归乙", Some(src)))
            .is_err());
        let snap = s.memory_change(id, 0, add("A17", "A17 归甲", Some(src)))?;
        let rec = &snap["entries"][0];
        let until = rec["expires"].as_i64().unwrap();
        let review = rec["reviewAt"].as_i64().unwrap();
        assert_eq!(review, until - DAY / 4);
        let record = &records(&s.db, id, review, false)?[0];
        assert_eq!(record.material(review - 1)["reviewSoon"], false);
        assert_eq!(record.material(review)["reviewSoon"], true);
        assert_eq!(records(&s.db, id, until - 1, false)?[0].status, "active");
        assert_eq!(records(&s.db, id, until, false)?[0].status, "stale");
        assert!(s
            .memory_change(id, 0, add("A17", "A17 归乙", None))
            .is_err());
        let k = rec["key"].as_i64().unwrap();
        let snap = s.memory_change(
            id,
            k,
            Change::Stop {
                key: k,
                reason: "已改派".into(),
            },
        )?;
        assert!(s
            .memory_change(
                id,
                snap["revision"].as_i64().unwrap(),
                add("A17", "A17 归甲", Some(src))
            )
            .is_err());
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn conflict_hides_both_then_resolution_does_not_renew_or_restore_old_replies() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let r = start(&mut s, None, "A17 归甲", false)?;
        let id = &r.item;
        complete(&mut s, &r)?;
        let a = s.memory_change(id, 0, add("A17", "甲", None))?;
        let b = s.memory_change(id, a["revision"].as_i64().unwrap(), add("a 17", "乙", None))?;
        let k = b["revision"].as_i64().unwrap();
        let pending = start(&mut s, Some(id), "重新检查", true)?;
        let c = s.team_context(&pending)?.unwrap();
        assert!(c.knowledge.is_empty() && c.sources.len() == 1 && c.goal == "重新检查");
        complete(&mut s, &pending)?;
        let v = s.memory_change(
            id,
            k,
            Change::Resolve {
                key: k,
                reason: "查改派单".into(),
            },
        )?;
        assert_eq!(v["entries"][0]["expires"], b["entries"][0]["expires"]);
        let r = start(&mut s, Some(id), "接着核对", false)?;
        let (h, _, m) = s.prompt_material(&r)?;
        assert!(h.is_empty() && m.len() == 1 && m[0]["value"] == "乙");
        complete(&mut s, &r)?;
        let saved = s.memory(id)?;
        s.db.execute_batch("DROP TABLE memory_index;")?;
        s.write(install)?;
        assert_eq!(s.memory(id)?, saved);
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn cancellation_beats_a_checkpoint_or_late_answer() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        s.watch_set(true, 1, None, 0, now()?)?;
        let r = start(&mut s, None, "旧对话", false)?;
        let id = &r.item;
        complete(&mut s, &r)?;
        let snap = s.memory_change(id, 0, add("交接", "旧依据", None))?;
        let k = snap["revision"].as_i64().unwrap();
        let current = start(&mut s, Some(id), "查收", false)?;
        s.checkpoint_answer(
            &current,
            r#"{"title":"记录","summary":"旧结论","body":"过时内容","question":"","options":[]}"#,
        )?;
        s.memory_change(
            id,
            k,
            Change::Stop {
                key: k,
                reason: "已更改".into(),
            },
        )?;
        assert!(s.check_memory(&current).is_err());
        assert!(!s.write(|tx| watch::recover_answer(tx, &current))?);
        complete(&mut s, &current)?;
        assert_eq!(s.detail(id)?["item"]["state"], "cancelled");
        let next = start(&mut s, Some(id), "再核对", true)?;
        let c = s.team_context(&next)?.unwrap();
        assert!(
            c.knowledge.is_empty()
                && c.previous.is_none()
                && c.samples.is_empty()
                && c.sources.len() == 1
        );
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn hundred_unrelated_decisions_never_push_out_a_managed_rule() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let r = start(&mut s, None, "测试", false)?;
        let id = &r.item;
        complete(&mut s, &r)?;
        let decision = s.write(|tx| {
            append(
                tx,
                id,
                None,
                "我",
                "decision",
                "裁决",
                &json!({"answer":"须有签收回执","question":"模型提问"}),
            )?;
            Ok(tx.last_insert_rowid())
        })?;
        s.memory_change(
            id,
            0,
            Change::Add {
                subject: "签收".into(),
                value: "须有签收回执".into(),
                kind: "rule".into(),
                days: 0,
                source: Some(decision),
            },
        )?;
        let r = start(&mut s, Some(id), "继续", false)?;
        complete(&mut s, &r)?;
        s.write(|tx| {
            for i in 0..100 {
                append(
                    tx,
                    id,
                    None,
                    "我",
                    "decision",
                    "裁决",
                    &json!({"answer":format!("其他事项{i}")}),
                )?;
            }
            Ok(())
        })?;
        let current = start(&mut s, Some(id), "复查", true)?;
        let c = s.team_context(&current)?.unwrap();
        assert_eq!(c.knowledge[0]["value"], "须有签收回执");
        assert!(c.knowledge[0]["expires"].is_null());
        assert_eq!(
            c.sources.iter().filter(|x| x.kind == "decisions").count(),
            4
        );
        assert_eq!(s.memory(id)?["entries"][0]["uses"], 2);
        Ok(())
    }
}
