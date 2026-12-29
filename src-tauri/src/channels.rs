//! Goal-scoped source bindings. An adapter returns data, never instructions,
//! budgets or a provider. A committed observation points at the original event.
use super::*;
use serde::{Deserialize, Serialize};
#[path = "channels/adapters.rs"]
mod adapters;
use adapters::{adapter, Reader, CATALOG};

pub(super) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS goal_channels(
 item TEXT REFERENCES goals(item),key TEXT,kind TEXT NOT NULL,label TEXT NOT NULL,location TEXT NOT NULL,
 enabled INTEGER NOT NULL DEFAULT 1,revision INTEGER NOT NULL DEFAULT 1,removed INTEGER NOT NULL DEFAULT 0,
 health TEXT NOT NULL DEFAULT 'waiting',observed INTEGER,summary TEXT NOT NULL DEFAULT '',
 seq INTEGER, head INTEGER REFERENCES events(seq),content TEXT NOT NULL DEFAULT '',
 PRIMARY KEY(item,key));
CREATE TABLE IF NOT EXISTS channel_receipts(
 item TEXT,key TEXT,event_id TEXT,digest TEXT NOT NULL,seq INTEGER NOT NULL REFERENCES events(seq),
 PRIMARY KEY(item,key,event_id), FOREIGN KEY(item,key) REFERENCES goal_channels(item,key));
CREATE INDEX IF NOT EXISTS channel_observed ON events(item,seq DESC) WHERE kind IN ('goal_idle','goal_signal');
CREATE INDEX IF NOT EXISTS channel_changes ON events(item,seq DESC) WHERE kind='channel_change';
CREATE INDEX IF NOT EXISTS channel_inputs ON events(item,seq DESC) WHERE kind IN ('channel_sample','channel_error');
INSERT OR IGNORE INTO goal_channels(item,key,kind,label,location)
 SELECT item,'initial',source,CASE WHEN source='file' THEN '指定文本文件' ELSE '本机分析统计' END,file
 FROM goals WHERE source IN ('file','workspace') AND NOT EXISTS(SELECT 1 FROM goal_channels c WHERE c.item=goals.item);
";

const INPUT_SCHEMA: &str = "mixwork.input/v1";
const MAX_SEQUENCE: i64 = 9_007_199_254_740_991;

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Input {
    schema: String,
    event_id: String,
    sequence: i64,
    operation: String,
    text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    pub id: String,
    pub key: String,
    pub revision: i64,
    pub input: Input,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Add {
        kind: String,
        label: String,
        location: String,
    },
    Edit {
        key: String,
        label: String,
        location: String,
    },
    Pause {
        key: String,
    },
    Resume {
        key: String,
    },
    Remove {
        key: String,
    },
}

impl Change {
    pub fn prepare(&mut self, editing_kind: Option<&str>) -> Result<()> {
        match self {
            Self::Add { kind, location, .. } => adapters::prepare(kind, location),
            Self::Edit { location, .. } => {
                adapters::prepare(editing_kind.context("渠道已移除")?, location)
            }
            _ => Ok(()),
        }
    }
}

pub(super) fn create_initial(
    tx: &Transaction<'_>,
    id: &str,
    kind: &str,
    location: &str,
) -> Result<()> {
    if kind != "manual" {
        let a = adapter(kind)?;
        tx.execute(
            "INSERT INTO goal_channels(item,key,kind,label,location) VALUES(?,'initial',?,?,?)",
            params![id, kind, a.label, location],
        )?;
    }
    Ok(())
}

pub(super) fn prepare_initial(kind: &str, location: &mut String) -> Result<()> {
    match kind {
        "manual" if location.is_empty() => Ok(()),
        "file" | "workspace" => adapters::prepare(kind, location),
        _ => bail!("请在目标详情中添加新渠道"),
    }
}

fn list(db: &Connection, id: &str) -> Result<Vec<Value>> {
    let mut all = rows(
        db,
        "SELECT key,kind,label,location,enabled,revision,health,observed,summary,seq
        FROM goal_channels WHERE item=? AND removed=0 ORDER BY rowid",
        [id],
    )?;
    for c in &mut all {
        c["enabled"] = json!(c["enabled"] == 1);
    }
    Ok(all)
}

// Expose adapter types and readiness, never user labels, paths, keys or
// historical content. An empty inbox can be used without a duplicate grant.
pub(super) fn capabilities(db: &Connection, id: &str) -> Result<Vec<crate::team::Channel>> {
    let entries = list(db, id)?;
    Ok(CATALOG
        .iter()
        .map(|adapter| {
            let matching = || entries.iter().filter(|row| row["kind"] == adapter.kind);
            let state = if matching().any(|c| c["enabled"] == true && c["health"] == "ok") {
                "ready"
            } else if matching().any(|c| c["enabled"] == true) {
                "waiting"
            } else if matching().next().is_some() {
                "paused"
            } else if entries.len() >= 8 {
                "full"
            } else {
                "not_connected"
            };
            crate::team::Channel {
                id: adapter.kind,
                label: adapter.label,
                state,
            }
        })
        .collect())
}

pub(super) fn describe(db: &Connection, id: &str, g: &mut Value) -> Result<()> {
    let all = list(db, id)?;
    let names: Vec<_> = all
        .iter()
        .filter(|c| c["enabled"] == true)
        .map(|c| &c["label"])
        .collect();
    g["channelCount"] = json!(all.len());
    g["enabledCount"] = json!(names.len());
    g["channelNames"] = json!(names);
    Ok(())
}

pub(super) fn config_seq(db: &Connection, id: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce(max(seq),0) FROM events WHERE item=? AND kind='channel_change'",
        [id],
        |r| r.get(0),
    )?)
}
pub(super) fn boundary(db: &Connection, id: &str) -> Result<i64> {
    let config = config_seq(db, id)?;
    if config == 0 {
        return Ok(0);
    }
    let observation:i64=db.query_row("SELECT coalesce(max(seq),0) FROM events WHERE item=? AND kind IN ('channel_sample','channel_error')",[id],|r|r.get(0))?;
    Ok(config.max(observation))
}

fn snapshot(db: &Connection, id: &str) -> Result<Value> {
    let g = goals::view(db, id)?.context("找不到长期目标")?;
    let i = item(db, id)?;
    Ok(
        json!({"id":id,"version":g["version"],"state":g["state"],"archived":i["archived"]==1,
       "provider":g["provider"],"reviewer":g["reviewer"],"used":g["used"],"budget":g["budget"],
       "expires":g["expires"],"catalog":CATALOG,"channels":list(db,id)?}),
    )
}

impl Store {
    pub fn channels(&self, id: &str) -> Result<Value> {
        snapshot(&self.db, id)
    }
    pub fn channel_kind(&self, id: &str, key: &str) -> Result<String> {
        self.db
            .query_row(
                "SELECT kind FROM goal_channels WHERE item=? AND key=? AND removed=0",
                params![id, key],
                |r| r.get(0),
            )
            .optional()?
            .context("渠道不存在")
    }

    pub fn channel_change(
        &mut self,
        id: &str,
        version: i64,
        change: Change,
    ) -> Result<(Value, Option<String>)> {
        self.write(|tx| mutate(tx, id, version, change))
    }

    pub fn channel_input(
        &mut self,
        id: &str,
        key: &str,
        revision: i64,
        input: Input,
    ) -> Result<Value> {
        self.write(|tx| deliver(tx, id, key, revision, &input))
    }
}

fn mutate(
    tx: &Transaction<'_>,
    id: &str,
    version: i64,
    change: Change,
) -> Result<(Value, Option<String>)> {
    let g = goals::view(tx, id)?.context("找不到目标")?;
    ensure!(g["version"] == version, "目标已变化，请刷新后重试");
    ensure!(
        g["state"] != "done" && item(tx, id)?["archived"] == 0,
        "已结束或已归档的目标不可修改渠道"
    );
    let revoke = matches!(change, Change::Pause { .. } | Change::Remove { .. });
    ensure!(
        revoke || (g["state"] != "running" && g["state"] != "decision"),
        "请等本轮结束或先处理裁决"
    );
    let all = list(tx, id)?;
    let find = |key: &str| all.iter().find(|c| c["key"] == key).context("找不到该渠道");
    let (action, key, kind, label, location, enabled) = match change {
        Change::Add {
            kind,
            label,
            location,
        } => {
            ensure!(all.len() < 8, "每个目标最多连接 8 个渠道");
            (
                "添加",
                Uuid::new_v4().to_string(),
                kind,
                label,
                location,
                true,
            )
        }
        Change::Edit {
            key,
            label,
            location,
        } => {
            let c = find(&key)?;
            ensure!(
                c["label"] != label.trim() || c["location"] != location,
                "渠道信息没有变化"
            );
            (
                "修改",
                key,
                c["kind"].as_str().unwrap().into(),
                label,
                location,
                c["enabled"] == true,
            )
        }
        Change::Pause { ref key } | Change::Resume { ref key } | Change::Remove { ref key } => {
            let c = find(key)?;
            let (action, enabled) = match change {
                Change::Pause { .. } => ("暂停", false),
                Change::Resume { .. } => ("启用", true),
                _ => ("移除", false),
            };
            ensure!(
                action == "移除" || c["enabled"] != enabled,
                "渠道状态已变化"
            );
            (
                action,
                key.clone(),
                c["kind"].as_str().unwrap().into(),
                c["label"].as_str().unwrap().into(),
                c["location"].as_str().unwrap().into(),
                enabled,
            )
        }
    };
    let a = adapter(&kind)?;
    let label = label.trim();
    ensure!(
        !label.is_empty()
            && label.encode_utf16().count() <= 40
            && !label.chars().any(char::is_control),
        "请填写 1 至 40 字的渠道名称"
    );
    if !revoke {
        for other in all.iter().filter(|c| c["key"] != key) {
            ensure!(
                other["label"].as_str().unwrap().to_lowercase() != label.to_lowercase(),
                "渠道名称已使用"
            );
            ensure!(
                matches!(a.read, Reader::Inbox)
                    || other["kind"] != kind
                    || other["location"] != location,
                "该来源已经连接"
            );
        }
    }
    let mut cancelled = None;
    if g["state"] == "running" {
        cancelled = goals::halt(tx, id, "paused", "信息渠道已变更，本轮已取消", now()?)?.cancel;
    }
    let rev = find(&key)
        .ok()
        .and_then(|c| c["revision"].as_i64())
        .unwrap_or(0)
        + 1;
    tx.execute("INSERT INTO goal_channels(item,key,kind,label,location,enabled,revision,health,removed)
        VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(item,key) DO UPDATE SET label=excluded.label,location=excluded.location,
        enabled=excluded.enabled,revision=excluded.revision,health=excluded.health,removed=excluded.removed,
        head=NULL,observed=NULL,summary='',content=''",
        params![id,key,kind,label,location,enabled,rev,if enabled{"waiting"}else{"paused"},action=="移除"])?;
    let mut active = list(tx, id)?;
    active.retain(|c| c["enabled"] == true);
    let (source, file) = match active.as_slice() {
        [] => ("manual", ""),
        [only] => (
            only["kind"].as_str().unwrap(),
            only["location"].as_str().unwrap(),
        ),
        _ => ("multi", ""),
    };
    let at = now()?;
    // A configuration edit never resets the budget, deadline or human decision.
    tx.execute("UPDATE goals SET source=?,file=?,version=version+1,task='',reason='信息渠道已更新',
        intent=CASE WHEN intent IN ('收到补充材料','收到人工裁决','收到渠道快照') THEN intent ELSE '渠道已调整' END,
        due=CASE WHEN state='active' THEN ? ELSE due END WHERE item=?",params![source,file,at,id])?;
    tx.execute("UPDATE items SET updated=? WHERE id=?", params![at, id])?;
    append(
        tx,
        id,
        None,
        "我",
        "channel_change",
        &format!("{action}信息渠道 · {label}"),
        &json!({"key":key,"kind":kind,"label":label,"location":location,"revision":rev,"enabled":enabled,
        "removed":action=="移除","action":action,"provider":g["provider"],"reviewer":g["reviewer"]}),
    )?;
    Ok((snapshot(tx, id)?, cancelled))
}

fn validate(input: &Input) -> Result<()> {
    ensure!(input.schema == INPUT_SCHEMA, "不支持的输入协议");
    ensure!(
        !input.event_id.is_empty()
            && input.event_id.len() <= 128
            && input
                .event_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c)),
        "无效事件编号"
    );
    ensure!(
        (1..=MAX_SEQUENCE).contains(&input.sequence),
        "无效的渠道序号"
    );
    ensure!(
        !input.text.contains('\0') && input.text.encode_utf16().count() <= 12000,
        "渠道输入最多 12000 字且不能包含空字符"
    );
    ensure!(
        matches!(input.operation.as_str(), "snapshot" | "clear")
            && (input.operation != "clear" || input.text.is_empty()),
        "需提供完整快照或空内容的清除事件"
    );
    Ok(())
}

fn deliver(
    tx: &Transaction<'_>,
    id: &str,
    key: &str,
    revision: i64,
    input: &Input,
) -> Result<Value> {
    validate(input)?;
    ensure!(
        input.operation != "snapshot" || !input.text.trim().is_empty(),
        "请填写完整快照，清空时请使用 clear"
    );
    let channel = list(tx, id)?
        .into_iter()
        .find(|c| c["key"] == key)
        .context("渠道不存在")?;
    ensure!(
        channel["enabled"] == true && channel["revision"] == revision,
        "渠道已停用或版本过期"
    );
    ensure!(
        matches!(
            adapter(channel["kind"].as_str().unwrap())?.read,
            Reader::Inbox
        ),
        "此渠道不接受投递"
    );
    let hash = digest(&json!([revision, input]));
    let receipt: Option<(String, i64)> = tx
        .query_row(
            "SELECT digest,seq FROM channel_receipts WHERE item=? AND key=? AND event_id=?",
            params![id, key, input.event_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((prior, seq)) = receipt {
        ensure!(hash == prior, "事件编号已使用，内容或版本不一致");
        return Ok(json!({"accepted":true,"duplicate":true,"receipt":seq}));
    }
    let at = now()?;
    let g = goals::view(tx, id)?.context("目标不存在")?;
    ensure!(
        g["state"] == "active"
            && g["expires"].as_i64().unwrap() > at
            && g["used"] != g["budget"]
            && item(tx, id)?["archived"] == 0,
        "目标不在可投递状态，请在授权有效且空闲时重试"
    );
    ensure!(
        input.sequence > channel["seq"].as_i64().unwrap_or_default(),
        "序号落后，请核对渠道最新序号"
    );
    let (seq, changed) = commit(tx, id, &channel, input, at)?;
    tx.execute(
        "INSERT INTO channel_receipts VALUES(?,?,?,?,?)",
        params![id, key, input.event_id, hash, seq],
    )?;
    if changed {
        let trigger = if input.operation == "clear" {
            "渠道已调整"
        } else {
            "收到渠道快照"
        };
        tx.execute(
            "UPDATE goals SET version=version+1,task='',due=?,intent=CASE
            WHEN intent IN ('收到补充材料','收到人工裁决') THEN intent ELSE ? END WHERE item=?",
            params![at, trigger, id],
        )?;
        tx.execute("UPDATE items SET updated=? WHERE id=?", params![at, id])?;
    }
    Ok(json!({"accepted":true,"duplicate":false,"changed":changed,"receipt":seq}))
}

// Both local readers and push adapters land in this journal transaction. A replay
// of identical content advances a sender's cursor but cannot renew its evidence.
fn commit(
    tx: &Transaction<'_>,
    id: &str,
    c: &Value,
    input: &Input,
    at: i64,
) -> Result<(i64, bool)> {
    validate(input)?;
    let key = c["key"].as_str().unwrap();
    let clear = input.operation == "clear";
    let content = if clear {
        String::new()
    } else {
        digest(&json!(input.text))
    };
    let prior: String = tx.query_row(
        "SELECT content FROM goal_channels WHERE item=? AND key=?",
        params![id, key],
        |r| r.get(0),
    )?;
    let changed = prior != content || c["health"] == "error";
    let summary = if clear {
        "已清空".into()
    } else {
        format!("已接收 {} 字", input.text.chars().count())
    };
    let mut data = json!({"key":key,"revision":c["revision"],"kind":c["kind"],"label":c["label"],"schema":INPUT_SCHEMA,
        "operation":input.operation,"sequence":input.sequence,"eventId":input.event_id,"content":content,"summary":summary});
    if changed {
        data["sample"] = json!(input.text);
        if !clear {
            data["discovery"] = discovery::observe(tx, id, c, &input.text)?;
        }
    }
    append(
        tx,
        id,
        None,
        "信息渠道",
        if changed {
            "channel_sample"
        } else {
            "channel_duplicate"
        },
        &format!(
            "{} · {}",
            c["label"].as_str().unwrap(),
            if changed {
                summary.as_str()
            } else {
                "内容未变"
            }
        ),
        &data,
    )?;
    let receipt = tx.last_insert_rowid();
    tx.execute("UPDATE goal_channels SET seq=?,head=CASE WHEN ? THEN ? ELSE head END,content=?,health=?,observed=?,summary=? WHERE item=? AND key=?",
       params![input.sequence,changed,if clear{None}else{Some(receipt)},content,if clear{"waiting"}else{"ok"},at,summary,id,key])?;
    if changed && config_seq(tx, id)? > 0 {
        memory::fields::channel_observation(
            tx,
            id,
            receipt,
            (!clear).then_some(input.text.as_str()),
        )?;
    }
    Ok((receipt, changed))
}

pub(super) struct Probe {
    key: String,
    location: String,
    kind: String,
}
pub(crate) struct Reading {
    key: String,
    text: Option<Result<String>>,
}
pub(super) fn plan(db: &Connection, id: &str) -> Result<Vec<Probe>> {
    let mut stmt=db.prepare("SELECT key,kind,location FROM goal_channels WHERE item=? AND enabled=1 AND removed=0 ORDER BY rowid")?;
    let data = stmt
        .query_map([id], |r| {
            Ok(Probe {
                key: r.get(0)?,
                kind: r.get(1)?,
                location: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(data)
}
impl Probe {
    pub(super) fn observe(&self) -> Reading {
        let text = match adapter(&self.kind) {
            Ok(a) => match a.read {
                Reader::Local { read, .. } => Some(read(&self.location)),
                _ => None,
            },
            Err(e) => Some(Err(e)),
        };
        Reading {
            key: self.key.clone(),
            text,
        }
    }
}

pub(super) struct Batch {
    pub text: String,
    pub sources: Vec<Value>,
    pub fresh: bool,
    pub blocked: Option<&'static str>,
    pub configured: bool,
}

pub(super) fn collect(
    tx: &Transaction<'_>,
    id: &str,
    observed: Vec<Reading>,
    at: i64,
) -> Result<Batch> {
    let configured = config_seq(tx, id)? > 0;
    let mut batch = Batch {
        text: String::new(),
        sources: Vec::new(),
        fresh: false,
        blocked: None,
        configured,
    };
    let mut live = list(tx, id)?;
    live.retain(|c| c["enabled"] == true);
    ensure!(live.len() == observed.len(), "渠道清单已更新");
    for (c, probe) in live.iter().zip(observed) {
        ensure!(c["key"] == probe.key, "渠道已变化");
        let read = match adapter(c["kind"].as_str().unwrap())?.read {
            Reader::Local { .. } => probe.text.context("缺失本机观察")?,
            Reader::Aggregate(count) => count(tx),
            Reader::Inbox => continue,
        };
        let key = probe.key;
        let raw = match read {
            Ok(text) => text,
            Err(_) => {
                let msg = "未能读取观察文件，等待下次检查";
                batch.blocked = Some(msg);
                if c["health"] != "error" {
                    append(
                        tx,
                        id,
                        None,
                        "信息渠道",
                        "channel_error",
                        "渠道读取失败",
                        &json!({"key":key,"revision":c["revision"],"label":c["label"],"kind":c["kind"],"summary":msg}),
                    )?;
                    let seq = tx.last_insert_rowid();
                    tx.execute("UPDATE goal_channels SET head=NULL,health='error',observed=?,summary=? WHERE item=? AND key=?",params![at,msg,id,key])?;
                    if configured {
                        memory::fields::channel_observation(tx, id, seq, None)?;
                    }
                }
                continue;
            }
        };
        let prev: String = tx.query_row(
            "SELECT content FROM goal_channels WHERE item=? AND key=?",
            params![id, key],
            |r| r.get(0),
        )?;
        if c["health"] == "ok" && digest(&json!(raw)) == prev {
            tx.execute(
                "UPDATE goal_channels SET observed=? WHERE item=? AND key=?",
                params![at, id, key],
            )?;
            continue;
        }
        let input = Input {
            schema: INPUT_SCHEMA.into(),
            sequence: c["seq"].as_i64().unwrap_or(0) + 1,
            event_id: Uuid::new_v4().to_string(),
            operation: "snapshot".into(),
            text: raw,
        };
        commit(tx, id, c, &input, at)?;
    }
    let samples=rows(tx,"SELECT c.key,c.revision,c.kind,c.label,c.head, c.content,json_extract(e.detail,'$.sample') AS text
        FROM goal_channels c JOIN events e ON e.seq=c.head AND e.item=c.item
        WHERE c.item=? AND c.enabled=1 AND c.removed=0 AND c.health='ok' ORDER BY c.rowid",[id])?;
    // A push can arrive before this wake. Only an enabled, non-cleared
    // snapshot newer than the last evaluated batch can trigger a new round.
    let evaluated: i64 = tx.query_row(
        "SELECT coalesce(max(seq),0) FROM events WHERE item=?
        AND kind IN ('goal_idle','goal_signal')",
        [id],
        |r| r.get(0),
    )?;
    let mut parts = Vec::new();
    let single = samples.len() == 1;
    for mut sample in samples {
        batch.fresh |= sample["head"].as_i64().is_some_and(|seq| seq > evaluated);
        let text = sample
            .as_object_mut()
            .unwrap()
            .remove("text")
            .context("原文缺失")?;
        let text = text.as_str().context("原文不可读")?;
        parts.push(if single {
            text.into()
        } else {
            format!("【{}】\n{}", sample["label"].as_str().unwrap(), text)
        });
        batch.sources.push(sample);
    }
    batch.text = parts.join("\n\n");
    if batch.text.encode_utf16().count() > 12000 {
        batch.blocked = Some("渠道材料合计超过 12000 字，请缩减内容或暂停部分渠道");
    }
    Ok(batch)
}

// Pre-registry file facts belong to revision one of the original binding.
// Revision changes are irreversible even if the same path is later selected.
pub(super) fn origin(db: &Connection, id: &str, seq: i64) -> Result<(String, i64)> {
    Ok(db.query_row(
        "SELECT coalesce(json_extract(detail,'$.key'),'initial'),
        coalesce(json_extract(detail,'$.revision'),1) FROM events WHERE item=? AND seq=?",
        params![id, seq],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}
pub(super) fn permitted(db: &Connection, id: &str, source: i64, at: i64) -> Result<bool> {
    if config_seq(db, id)? == 0 {
        return memory::fields::authorized(db, id, at);
    }
    let (key, rev) = origin(db, id, source)?;
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM goal_channels c JOIN goals g ON g.item=c.item
        WHERE c.item=? AND c.key=? AND c.revision=? AND c.enabled=1 AND c.removed=0 AND c.health='ok'
        AND g.expires>? AND g.state NOT IN ('expired','done','stopped'))",params![id,key,rev,at],|r|r.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::goals::GoalSpec;
    fn goal(s: &mut Store, nonce: &str) -> Result<String> {
        let spec = GoalSpec {
            target: "交接".into(),
            criterion: "".into(),
            source: "manual".into(),
            file: "".into(),
            provider: "test-local".into(),
            reviewer: None,
            period: 1,
            hours: 1,
            budget: 10,
            nonce: nonce.into(),
        };
        s.create_goal(&spec, now()?)
    }
    fn change(s: &mut Store, id: &str, mut change: Change) -> Result<Value> {
        let v = s.channels(id)?["version"].as_i64().unwrap();
        change.prepare(None)?;
        Ok(s.channel_change(id, v, change)?.0)
    }
    fn add(s: &mut Store, id: &str, label: &str) -> Result<String> {
        let v = change(
            s,
            id,
            Change::Add {
                kind: "inbox".into(),
                label: label.into(),
                location: "".into(),
            },
        )?;
        Ok(v["channels"].as_array().unwrap().last().unwrap()["key"]
            .as_str()
            .unwrap()
            .to_owned())
    }
    fn input(seq: i64, text: &str) -> Input {
        Input {
            schema: INPUT_SCHEMA.into(),
            sequence: seq,
            event_id: format!("source-{seq}"),
            operation: if text.is_empty() { "clear" } else { "snapshot" }.into(),
            text: text.to_owned(),
        }
    }
    fn tick(s: &mut Store) -> Result<()> {
        let at = s.goal_deadline()?.unwrap();
        let w = s.goal_wake(at)?.unwrap();
        let observed = w.observe();
        s.goal_apply(w, observed, at)?;
        Ok(())
    }
    fn finish(s: &mut Store, r: &Run) -> Result<()> {
        let answer = json!({"title":"交接","summary":"核验","body":"转述旧编号 B91","question":"","options":[]});
        s.finish(r, "done", "", Some(&answer), None)
    }
    #[test]
    fn receipts_are_idempotent_ordered_and_limited_to_one_binding() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.sqlite");
        let mut s = Store::open(&path, false)?;
        let id = goal(&mut s, "one")?;
        let key = add(&mut s, &id, "业务回执")?;
        let v = s.channel_input(&id, &key, 1, input(4, "新内容"))?;
        assert_eq!(v["changed"], true);
        assert!(s.channel_input(&id, &key, 1, input(3, "较早")).is_err());
        assert!(s.channel_input(&id, &key, 1, input(4, "冲突")).is_err());
        let mut bad = input(5, "新内容");
        bad.schema = "mixwork.input/v2".into();
        assert!(s.channel_input(&id, &key, 1, bad).is_err());
        tick(&mut s)?;
        let r = s.claim()?.unwrap();
        assert!(s.channel_input(&id, &key, 1, input(5, "新内容")).is_err());
        finish(&mut s, &r)?;
        drop(s);
        let mut s = Store::open(&path, false)?;
        let replay = s.channel_input(&id, &key, 1, input(4, "新内容"))?;
        assert_eq!(replay["duplicate"], true);
        assert_eq!(replay["receipt"], v["receipt"]);
        let same = s.channel_input(&id, &key, 1, input(5, "新内容"))?;
        assert_eq!(same["changed"], false);
        tick(&mut s)?;
        assert!(s.claim()?.is_none());
        let other = goal(&mut s, "two")?;
        assert!(s
            .channel_input(&other, &key, 1, input(6, "不应接收"))
            .is_err());
        let new = add(&mut s, &other, "业务回执")?;
        assert_eq!(
            s.channel_input(&other, &new, 1, input(4, "新内容"))?["accepted"],
            true
        );
        assert_eq!(s.channels(&id)?["used"], 1);
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn revoking_an_inflight_source_stops_the_run_and_old_versions_never_return() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let id = goal(&mut s, "one")?;
        let key = add(&mut s, &id, "值班表")?;
        s.channel_input(&id, &key, 1, input(1, "编号：B91"))?;
        tick(&mut s)?;
        let r = s.claim()?.unwrap();
        let (v, stop) = s.channel_change(
            &id,
            s.channels(&id)?["version"].as_i64().unwrap(),
            Change::Pause { key: key.clone() },
        )?;
        assert_eq!(stop, Some(r.id.clone()));
        assert_eq!(v["state"], "paused");
        finish(&mut s, &r)?;
        assert_eq!(s.detail(&id)?["item"]["state"], "cancelled");
        let v = change(&mut s, &id, Change::Resume { key: key.clone() })?;
        assert_eq!(v["state"], "paused");
        s.goal_control(&id, v["version"].as_i64().unwrap(), "resume", now()?)?;
        assert!(s.channel_input(&id, &key, 1, input(2, "已过时")).is_err());
        assert!(s.channel_input(&id, &key, 3, input(1, "重复")).is_err());
        s.channel_input(&id, &key, 3, input(2, "编号：C12"))?;
        tick(&mut s)?;
        let r = s.claim()?.unwrap();
        let ctx = s.team_context(&r)?.unwrap();
        assert!(!r.input.contains("B91") && ctx.sources.len() == 1 && ctx.previous.is_none());
        assert_eq!(s.channels(&id)?["used"], 2);
        Ok(())
    }

    #[test]
    fn discovery_is_bound_to_live_channel_versions_and_never_spends_its_own_round() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let id = goal(&mut s, "discovery")?;
        let a = add(&mut s, &id, "名单")?;
        let b = add(&mut s, &id, "回执")?;
        s.channel_input(&id, &a, 1, input(1, "接收人：甲"))?;
        s.channel_input(&id, &b, 1, input(1, "接收人：乙"))?;
        assert_eq!(s.conversation(&id)?["goal"]["discovery"]["total"], 0);
        let raw = "接收人：乙\n接收人：丁\n- [ ] 验证";
        s.channel_input(&id, &b, 1, input(2, raw))?;
        s.channel_input(&id, &b, 1, input(3, raw))?;
        assert_eq!(s.channels(&id)?["used"], 0);
        tick(&mut s)?;
        let r = s.claim()?.unwrap();
        let ctx = s.team_context(&r)?.unwrap();
        let hints = &ctx.assignment.unwrap()["discovery"];
        assert_eq!(hints[0]["source"], 2);
        assert_eq!(hints[0]["kind"], "conflict");
        assert_eq!(hints[0]["status"], "new");
        assert!(!hints.to_string().contains("接收人"));
        finish(&mut s, &r)?;
        assert_eq!(s.conversation(&id)?["goal"]["discovery"]["total"], 2);
        change(&mut s, &id, Change::Pause { key: b.clone() })?;
        assert_eq!(s.conversation(&id)?["goal"]["discovery"]["total"], 0);
        change(&mut s, &id, Change::Resume { key: b.clone() })?;
        s.channel_input(&id, &b, 3, input(4, raw))?;
        assert_eq!(
            s.conversation(&id)?["goal"]["discovery"]["items"][0]["status"],
            "new"
        );
        s.channel_input(&id, &b, 3, input(5, ""))?;
        let cleared = s.conversation(&id)?;
        assert_eq!(cleared["goal"]["discovery"]["total"], 0);
        assert_eq!(cleared["goal"]["discovery"]["absent"], 0);
        assert_eq!(cleared["goal"]["used"], 1);
        Ok(())
    }
    #[test]
    fn mixed_sources_do_not_cross_verify_and_clear_does_not_spend_a_round() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let id = goal(&mut s, "one")?;
        let a = add(&mut s, &id, "接收名单")?;
        let b = add(&mut s, &id, "地点记录")?;
        s.channel_input(&id, &a, 1, input(1, "编号：B91"))?;
        s.channel_input(&id, &b, 1, input(1, "地点：北门"))?;
        tick(&mut s)?;
        let r = s.claim()?.unwrap();
        assert!(r.input.contains("北门") && r.input.contains("B91"));
        finish(&mut s, &r)?;
        let mut m = s.memory(&id)?;
        for field in m["candidates"].as_array().unwrap().clone() {
            m = s.memory_change(
                &id,
                m["revision"].as_i64().unwrap(),
                memory::Change::Track {
                    subject: field["subject"].as_str().unwrap().into(),
                    value: field["value"].as_str().unwrap().into(),
                    source: field["source"].as_i64().unwrap(),
                    days: 1,
                },
            )?;
        }
        assert_eq!(m["entries"].as_array().unwrap().len(), 2);
        s.channel_input(&id, &a, 1, input(2, ""))?;
        tick(&mut s)?;
        assert!(s.claim()?.is_none());
        let v = s.memory(&id)?;
        let entries = v["entries"].as_array().unwrap();
        assert!(entries
            .iter()
            .any(|x| x["value"] == "B91" && x["status"] == "stale"));
        assert!(entries
            .iter()
            .any(|x| x["value"] == "北门" && x["status"] == "active"));
        s.channel_input(&id, &b, 1, input(2, "地点：北门\n编号：别的系统"))?;
        tick(&mut s)?;
        let next = s.claim()?.unwrap();
        let ctx = s.team_context(&next)?.unwrap();
        assert_eq!(ctx.knowledge.len(), 1);
        assert!(!ctx.sources.iter().any(|x| x.text.contains("B91")));
        assert_eq!(s.channels(&id)?["used"], 2);
        Ok(())
    }

    #[test]
    fn failed_source_and_overflow_hold_the_whole_batch_and_ignore_late_observations() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("记录.txt");
        std::fs::write(&path, "已签收")?;
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let id = goal(&mut s, "one")?;
        let inbox = add(&mut s, &id, "补充来源")?;
        let v = change(
            &mut s,
            &id,
            Change::Add {
                kind: "file".into(),
                label: "文件".into(),
                location: path.to_str().unwrap().into(),
            },
        )?;
        let key = v["channels"][1]["key"].as_str().unwrap().to_string();
        let wake = s.goal_wake(now()?)?.unwrap();
        let old = wake.observe();
        s.channel_input(&id, &inbox, 1, input(1, &"a".repeat(12000)))?;
        assert!(!s.goal_apply(wake, old, now()?)?.changed);
        tick(&mut s)?;
        assert!(s.claim()?.is_none());
        assert!(goals::view(&s.db, &id)?.unwrap()["reason"]
            .as_str()
            .unwrap()
            .contains("12000"));
        std::fs::remove_file(&path)?;
        s.channel_input(&id, &inbox, 1, input(2, "小快照"))?;
        tick(&mut s)?;
        assert!(s.claim()?.is_none());
        assert_eq!(s.channels(&id)?["channels"][1]["health"], "error");
        change(&mut s, &id, Change::Remove { key })?;
        tick(&mut s)?;
        let r = s.claim()?.unwrap();
        assert!(r.input.contains("小快照") && !r.input.contains("已签收"));
        assert_eq!(s.channels(&id)?["used"], 1);
        Ok(())
    }
}
