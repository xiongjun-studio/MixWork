//! Durable goal scheduler. The application, never model output, chooses the
//! observation scope, clock, provider, authorization and maximum run count.
use super::*;
use serde::{Deserialize, Serialize};
use std::{fs, io::Read, path::PathBuf};

#[path = "goals/progress.rs"]
mod progress;
#[path = "goals/strategy.rs"]
pub(super) mod strategy;

const MINUTE: i64 = 60_000;
pub(super) fn task_id(task: &str) -> String {
    digest(&json!(task.split_whitespace().collect::<String>()))
}
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS goals(
 item TEXT PRIMARY KEY REFERENCES items(id), target TEXT NOT NULL, criterion TEXT NOT NULL,
 source TEXT NOT NULL, file TEXT NOT NULL, provider TEXT NOT NULL, period INTEGER NOT NULL,
 hours INTEGER NOT NULL, budget INTEGER NOT NULL, used INTEGER NOT NULL DEFAULT 0,
 expires INTEGER NOT NULL, due INTEGER, observed INTEGER, version INTEGER NOT NULL DEFAULT 1,
 state TEXT NOT NULL DEFAULT 'active', signature TEXT NOT NULL DEFAULT '',
 task TEXT NOT NULL DEFAULT '', note TEXT NOT NULL DEFAULT '', reason TEXT NOT NULL DEFAULT '',
 epoch INTEGER NOT NULL DEFAULT 1, intent TEXT NOT NULL DEFAULT '启动目标');
CREATE INDEX IF NOT EXISTS goal_due ON goals(state,due);
CREATE TABLE IF NOT EXISTS goal_runs(
 run TEXT PRIMARY KEY REFERENCES runs(id), item TEXT NOT NULL REFERENCES goals(item),
 epoch INTEGER NOT NULL, signal TEXT NOT NULL, issue TEXT NOT NULL,
 UNIQUE(item,epoch,signal,issue));";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalSpec {
    pub target: String,
    pub criterion: String,
    pub source: String,
    pub file: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
    pub period: i64,
    pub hours: i64,
    pub budget: i64,
    pub nonce: String,
}

pub(super) fn valid_file(path: &str) -> Result<PathBuf> {
    let p = Path::new(path);
    ensure!(
        p.is_absolute()
            && path.len() < 2048
            && !path.starts_with("//")
            && !path.starts_with(r"\\")
            && p.extension()
                .and_then(|v| v.to_str())
                .is_some_and(|e| matches!(e.to_lowercase().as_str(), "md" | "txt")),
        "请选择本机 .txt 或 .md 文件的绝对路径"
    );
    ensure!(fs::symlink_metadata(p)?.is_file(), "只允许常规文本文件");
    let actual = p.canonicalize()?;
    #[cfg(windows)]
    let actual = PathBuf::from(
        actual
            .to_string_lossy()
            .strip_prefix(r"\\?\")
            .unwrap_or(&actual.to_string_lossy()),
    );
    Ok(actual)
}

pub(super) fn read_file(path: &str) -> Result<String> {
    ensure!(valid_file(path)? == Path::new(path), "观察路径已变化");
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = options.open(path)?;
    ensure!(f.metadata()?.is_file(), "只允许读取普通文件");
    let mut text = String::new();
    f.take(65537).read_to_string(&mut text)?;
    ensure!(
        text.len() <= 65536 && text.encode_utf16().count() <= 12000 && !text.contains('\0'),
        "请提供不超过 12000 字符的 UTF-8 文本文件"
    );
    Ok(text)
}

impl GoalSpec {
    pub fn prepare(&mut self) -> Result<()> {
        self.target = self.target.trim().to_owned();
        self.criterion = self.criterion.trim().to_owned();
        ensure!(
            !self.target.is_empty()
                && self.target.encode_utf16().count() <= 1600
                && self.criterion.encode_utf16().count() <= 500,
            "目标限 1 至 1600 字，验收要求限 500 字"
        );
        ensure!(
            !self.nonce.is_empty() && self.nonce.len() <= 160,
            "需要目标请求编号"
        );
        ensure!(
            matches!(self.period, 1 | 15 | 60 | 360)
                && matches!(self.hours, 1 | 24 | 168)
                && matches!(self.budget, 1 | 3 | 5 | 10),
            "请检查目标期限、间隔与轮次上限"
        );
        channels::prepare_initial(&self.source, &mut self.file)
    }
}

pub struct Wake {
    item: String,
    version: i64,
    probes: Vec<channels::Probe>,
    expired: bool,
}
impl Wake {
    pub fn observe(&self) -> Vec<channels::Reading> {
        if self.expired {
            return Vec::new();
        }
        self.probes.iter().map(channels::Probe::observe).collect()
    }
}
pub struct Change {
    pub changed: bool,
    pub cancel: Option<String>,
}
fn changed(cancel: Option<String>) -> Change {
    Change {
        changed: true,
        cancel,
    }
}
fn nothing() -> Change {
    Change {
        changed: false,
        cancel: None,
    }
}

fn journal(tx: &Transaction<'_>, id: &str, kind: &str, title: &str, data: Value) -> Result<()> {
    let actor = if matches!(
        kind,
        "goal_created" | "goal_control" | "goal_note" | "goal_link"
    ) {
        "我"
    } else {
        "目标调度"
    };
    append(tx, id, None, actor, kind, title, &data)
}

// Scope the host's record of explicit access choices to this authorization.
// A new sample does not change permissions. A new binding or memory context
// does. Only a host-issued request followed by the actual decision qualifies.
pub(super) fn access_choices(
    db: &Connection,
    r: &Run,
    epoch: i64,
    memory_after: i64,
) -> Result<Vec<Value>> {
    let after = memory_after.max(channels::config_seq(db, &r.item)?);
    rows(db,"SELECT d.seq, json_extract(d.detail,'$.question') AS question,
        CASE json_extract(d.detail,'$.answer')
            WHEN '维持当前范围' THEN 'keep' WHEN '登记需求，另行评估' THEN 'record' END AS choice
        FROM goal_runs gr JOIN runs x ON x.id=gr.run AND x.item=gr.item
        JOIN events t ON t.run=x.id AND t.item=x.item AND t.kind='team_round' AND t.actor=x.provider
        JOIN events a ON a.run=x.id AND a.item=x.item AND a.kind='result'
        JOIN events d ON d.seq=(SELECT min(e.seq) FROM events e
            WHERE e.item=x.item AND e.kind='decision' AND e.seq>a.seq)
        WHERE gr.item=? AND gr.epoch=? AND x.provider=? AND x.status='done' AND t.seq>?
            AND json_extract(t.detail,'$.skillEvents[#-1].action')='requested'
            AND d.actor='我' AND json_extract(a.detail,'$.question')=json_extract(d.detail,'$.question')
        ORDER BY d.seq DESC LIMIT 10",params![r.item,epoch,r.provider,after])
}

pub(super) fn view(db: &Connection, id: &str) -> Result<Option<Value>> {
    // Authorization belongs to the original, immutable goal request.
    let mut goal=rows(db, "SELECT g.*, (SELECT json_extract(e.detail,'$.settings.reviewer')
        FROM events e WHERE e.item=g.item AND e.kind='goal_created' ORDER BY e.seq LIMIT 1) AS reviewer
        FROM goals g WHERE g.item=?", [id])?.pop();
    if let Some(g) = goal.as_mut() {
        channels::describe(db, id, g)?;
    }
    Ok(goal)
}

pub(super) fn is_valid(db: &Connection, id: &str, at: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM goals WHERE item=? AND (state!='running' OR expires<=?))",
        params![id, at],
        |r| r.get(0),
    )?)
}

pub(super) fn halt(
    tx: &Transaction<'_>,
    id: &str,
    state: &str,
    reason: &str,
    at: i64,
) -> Result<Change> {
    let run = tx
        .query_row(
            "SELECT * FROM runs WHERE item=? AND status IN ('queued','running')",
            [id],
            Run::read,
        )
        .optional()?;
    tx.execute(
        "UPDATE goals SET state=?,reason=?,due=NULL,version=version+1 WHERE item=?",
        params![state, reason, id],
    )?;
    if let Some(r) = &run {
        finish_run(tx, r, "cancelled", reason, None, None)?;
    }
    journal(
        tx,
        id,
        if state == "expired" {
            "goal_expired"
        } else {
            "goal_control"
        },
        reason,
        json!({"state":state,"at":at,"cancelled":run.as_ref().map(|r|&r.id)}),
    )?;
    Ok(changed(run.map(|r| r.id)))
}

impl Store {
    #[cfg(test)]
    pub fn create_goal(&mut self, s: &GoalSpec, at: i64) -> Result<String> {
        self.create_linked_goal(s, None, &[], at)
    }

    // A link only provides navigation. Never load messages or infer file access
    // from it. Only the explicitly selected text snapshots become goal input.
    pub fn create_linked_goal(
        &mut self,
        s: &GoalSpec,
        origin: Option<&str>,
        files: &[Attachment],
        at: i64,
    ) -> Result<String> {
        let hash = if origin.is_none() && files.is_empty() {
            digest(&json!(s))
        } else {
            digest(&json!([s, origin, files]))
        };
        let initial = if files.is_empty() {
            None
        } else {
            Some(message_input("初始参考材料（仅供核对）", files)?)
        };
        self.write(|tx|{
            if let Some((prior,id))=tx.query_row("SELECT digest,item FROM requests WHERE channel='goal' AND nonce=?",
                [&s.nonce],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
                ensure!(prior==hash,"目标请求编号已被占用");
                return Ok(id)
            }
            let id=Uuid::new_v4().to_string();
            let expires=at+s.hours*60*MINUTE;
            tx.execute("INSERT INTO items(id,title,summary,state,icon,channel,created,updated)
                VALUES(?1,?2,'等待首次观察','done','orbit','goal',?3,?3)",params![id,prefix(&s.target,36),at])?;
            tx.execute("INSERT INTO requests VALUES('goal',?,?,?)",params![s.nonce,hash,id])?;
            tx.execute("INSERT INTO goals(item,target,criterion,source,file,provider,period,hours,budget,expires,due)
             VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![id,s.target,s.criterion,s.source,s.file,s.provider,s.period,s.hours,s.budget,expires,at])?;
            channels::create_initial(tx,&id,&s.source,&s.file)?;
            journal(tx,&id,"goal_created","建立长期目标",json!({"settings":s,"expires":expires,"limit":s.budget*crate::team::MAX_CALLS as i64}))?;
            if let Some(parent) = origin {
                let i = item(tx, parent)?;
                ensure!(i["state"] == "done" && i["archived"] == 0
                    && i["channel"] != "goal" && i["channel"] != "skill_demo",
                    "原对话状态已变化，请返回后重新选择");
                journal(tx, parent, "goal_link", "已创建长期目标", json!({"id":id}))?;
                journal(tx, &id, "goal_link", "返回原对话", json!({"id":parent}))?;
            }
            if let Some((note, ranges)) = initial {
                tx.execute("UPDATE goals SET note=? WHERE item=?", params![note,id])?;
                journal(tx, &id, "goal_note", "已选参考材料", json!({"text":note,"attachments":ranges}))?;
            }
            Ok(id)
        })
    }

    pub fn goal_deadline(&self) -> Result<Option<i64>> {
        Ok(self.db.query_row(
            "SELECT min(min(coalesce(due,expires),expires)) FROM goals
            WHERE state IN ('active','running','decision')",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn goal_wake(&self, at: i64) -> Result<Option<Wake>> {
        let due:Option<(String,i64,bool)>=self.db.query_row(
            "SELECT item,version,expires<=?1 FROM goals WHERE state IN ('active','running','decision')
             AND (expires<=?1 OR due<=?1) ORDER BY expires<=?1 DESC,due,item LIMIT 1",[at],
            |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
        due.map(|(item, version, expired)| {
            Ok(Wake {
                probes: channels::plan(&self.db, &item)?,
                item,
                version,
                expired,
            })
        })
        .transpose()
    }

    pub fn goal_control(
        &mut self,
        id: &str,
        version: i64,
        action: &str,
        at: i64,
    ) -> Result<Change> {
        self.write(|tx| {
            let g = view(tx, id)?.context("目标不存在")?;
            let i = item(tx, id)?;
            ensure!(
                g["version"] == version && i["archived"] == 0,
                "目标已变化，请查看最新状态"
            );
            let state = g["state"].as_str().unwrap_or_default();
            let live = matches!(state, "active" | "running" | "decision");
            let expired = g["expires"].as_i64().unwrap_or_default() <= at;
            match action {
                "pause" if live => halt(tx, id, "paused", "已暂停目标", at),
                "stop" if state != "done" => halt(tx, id, "done", "已结束目标", at),
                "resume" | "renew" | "retry" | "renew_retry" if !live && state != "done" => {
                    let retry = matches!(action, "retry" | "renew_retry");
                    ensure!(!retry || (state == "failed" && i["state"] == "failed"),
                        "只有中断的目标可以重试");
                    let renew = matches!(action, "renew" | "renew_retry");
                    let spent = g["used"] == g["budget"];
                    ensure!(renew == (spent || expired), "请核对期限与剩余轮次后再继续");
                    let state = if i["state"] == "decision" {
                        "decision"
                    } else {
                        "active"
                    };
                    let text = if retry {
                        "重试中断的核对"
                    } else if renew {
                        "重新授权目标"
                    } else {
                        "继续目标"
                    };
                    tx.execute(
                        "UPDATE goals SET state=?1,due=?2,version=version+1,reason='',intent=?3,
                        epoch=epoch+CASE WHEN ?4 THEN 1 ELSE 0 END,used=CASE WHEN ?4 THEN 0 ELSE used END,
                        expires=CASE WHEN ?4 THEN ?5+hours*3600000 ELSE expires END WHERE item=?6",
                        params![
                            state,
                            (state == "active").then_some(at),
                            text,
                            renew,
                            at,
                            id
                        ],
                    )?;
                    journal(
                        tx,
                        id,
                        "goal_control",
                        text,
                        json!({"renew":renew,"retry":retry,"budget":g["budget"],"hours":g["hours"]}),
                    )?;
                    Ok(changed(None))
                }
                _ => bail!("当前目标不支持该操作"),
            }
        })
    }

    pub fn goal_note(&mut self, id: &str, version: i64, note: &str, at: i64) -> Result<()> {
        let note = note.trim();
        ensure!(
            !note.is_empty() && note.encode_utf16().count() <= 2000,
            "请填写 1 至 2000 字补充材料"
        );
        self.write(|tx| {
            let count = tx.execute(
                "UPDATE goals SET note=?1,intent='收到补充材料',task='',due=?2,version=version+1
                WHERE item=?3 AND version=?4 AND state='active' AND expires>?2 AND note!=?1",
                params![note, at, id, version],
            )?;
            ensure!(count == 1, "目标已变化或补充材料与上次相同");
            journal(tx, id, "goal_note", "补充观察材料", json!({"text":note}))
        })
    }

    pub fn goal_apply(
        &mut self,
        w: Wake,
        observed: Vec<channels::Reading>,
        at: i64,
    ) -> Result<Change> {
        self.write(|tx|{
            let id=&w.item;
            let g=view(tx,id)?.context("找不到长期目标")?;
            if g["version"]!=w.version{return Ok(nothing())}
            if g["expires"].as_i64().unwrap_or_default()<=at {
                return halt(tx,id,"expired","授权已到期，停止推进",at)
            }
            if g["state"]!="active" || g["due"].as_i64().is_none_or(|d|d>at){return Ok(nothing())}
            let next=at+g["period"].as_i64().unwrap()*MINUTE;
            let batch=channels::collect(tx,id,observed,at)?;
            if let Some(msg)=batch.blocked{
                // A temporary failure of an original source must not discard an
                // approved next step. Recheck its signature and memory on recovery.
                tx.execute("UPDATE goals SET due=?,observed=?,reason=?,task=CASE WHEN ? THEN '' ELSE task END WHERE item=?",params![next,at,msg,batch.configured,id])?;
                journal(tx,id,"goal_unavailable",msg,json!({"next":next}))?;
                if !batch.configured{memory::fields::observe(tx,id,"goal_signal",tx.last_insert_rowid(),None)?;}
                return Ok(changed(None))
            }
            let material=batch.text;
            let decision:i64=tx.query_row("SELECT coalesce(max(seq),0) FROM events WHERE item=? AND kind='decision'",[id],|r|r.get(0))?;
            // A migrated goal may sample its original source for the first time after
            // an empty inbox is added. Retain the pre-channel signature in that case.
            let original=matches!(batch.sources.as_slice(),[only] if only["key"]=="initial" && only["revision"]==1);
            let signature=if batch.configured && !original{
                let identity:Vec<_>=batch.sources.iter().map(|c|json!([c["key"],c["revision"],c["content"]])).collect();
                digest(&json!([identity,g["note"],decision]))
            }else{digest(&json!([material.trim(),g["note"],decision]))};
            let changed_input=g["signature"]!=signature;
            let same_basis=!changed_input && memory::unchanged(tx,id)?;
            let task=if !same_basis{""}else{g["task"].as_str().unwrap_or_default()};
            let issue=task_id(task);
            let epoch=g["epoch"].as_i64().unwrap();
            let duplicate:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM goal_runs WHERE item=? AND epoch=? AND signal=? AND issue=?)",
                params![id,epoch,signature,issue],|r|r.get(0))?;
            let suppressed=batch.configured && task.is_empty() && !batch.fresh
                && !matches!(g["intent"].as_str(),Some("收到补充材料"|"收到人工裁决"|"启动目标"));
            // Only one explicitly confirmed retry may bypass the idle check.
            // Keep the original rows and the epoch, including all budget usage.
            let retry = g["intent"] == "重试中断的核对";
            if !retry && (duplicate || suppressed || (!changed_input && task.is_empty())){
                let msg=match g["reason"].as_str(){
                    Some(held @ (progress::HOLD | progress::STALLED)) if same_basis=>held,
                    _ if suppressed=>"渠道已更新，等待新材料",
                    _ if duplicate&&!task.is_empty()=>"后续任务重复，等待新证据",
                    _=>"材料没有变化，继续等待",
                };
                tx.execute("UPDATE goals SET due=?,observed=?,task='',intent='',signature=?,reason=? WHERE item=?",
                    params![next,at,signature,msg,id])?;
                journal(tx,id,"goal_idle",msg,json!({"next":next,"signal":signature,"changed":changed_input}))?;
                if !batch.configured && g["source"]=="file" {memory::fields::idle_sample(tx,id,&material,changed_input)?;}
                return Ok(changed(None))
            }
            if g["used"]==g["budget"]{return halt(tx,id,"spent","已用完授权轮次",at)}
            let trigger=match g["intent"].as_str().unwrap_or_default(){
                "" if !task.is_empty()=>"执行上轮提出的任务",
                ""=>"观察到材料变化",
                s=>s
            };
            let issue = if retry && duplicate {
                format!("retry:{}:{}", w.version, issue)
            } else { issue };
            let run=Uuid::new_v4().to_string();
            let provider=g["provider"].as_str().unwrap();
            let input=format!("本次观察\n{}\n补充材料\n{}\n本轮任务\n{}\n原始目标\n{}",
                material,g["note"].as_str().unwrap(),if task.is_empty(){"判断当前差距并推进一项可核对的只读工作"}else{task},g["target"].as_str().unwrap());
            // Correlate only an explicit replay of exactly the last failed input.
            // A newer observation is a separate evaluation, not a receipt for it.
            let retry_of: Option<String> = if retry && same_basis {
                tx.query_row("SELECT id FROM runs WHERE rowid=(SELECT max(rowid) FROM runs WHERE item=?1)
                    AND status='failed' AND provider=?2 AND input=?3
                    AND EXISTS(SELECT 1 FROM events e WHERE e.run=runs.id AND e.kind='goal_signal' AND e.seq>?4)",
                    params![id,provider,input,channels::boundary(tx,id)?], |r| r.get(0)).optional()?
            } else { None };
            let strategy=progress::strategy(tx,id,task,retry_of.as_deref())?;
            tx.execute("INSERT INTO runs VALUES(?,?,?,?,?,'queued',NULL)",params![run,id,provider,input,at])?;
            tx.execute("INSERT INTO goal_runs VALUES(?,?,?,?,?)",params![run,id,epoch,signature,issue])?;
            tx.execute("UPDATE goals SET state='running',version=version+1,used=used+1,observed=?,due=NULL,reason=?,
                intent='',signature=?,task=? WHERE item=?",params![at,trigger,signature,task,id])?;
            tx.execute("UPDATE items SET state='queued',updated=?,error='' WHERE id=?",params![at,id])?;
            append(tx,id,Some(&run),"目标调度","goal_signal",trigger,&json!({"text":input,"sample":material,"note":g["note"],"signal":signature,"task":task,"retryOf":retry_of,"strategy":strategy,
                "channels":batch.sources,"discovery":discovery::current(tx,id,false)?,"source":g["source"],"used":g["used"].as_i64().unwrap()+1,"budget":g["budget"]}))?;
            if !batch.configured && g["source"]=="file" {memory::fields::observe(tx,id,"goal_signal",tx.last_insert_rowid(),Some(&material))?;}
            append(tx,id,Some(&run),"目标调度","team_start","按长期目标授权召集成员",&json!({"provider":provider,"reviewer":g["reviewer"]}))?;
            append(tx,id,Some(&run),"运行层","queued","已加入分析队列",&json!({"provider":provider}))?;
            Ok(changed(None))
        })
    }

    pub fn guard_goal(&self, r: &Run) -> Result<()> {
        ensure!(
            is_valid(&self.db, &r.item, now()?)?,
            "目标已暂停或授权已到期"
        );
        Ok(())
    }
}

pub(super) fn decided(tx: &Transaction<'_>, id: &str, at: i64) -> Result<()> {
    let count=tx.execute("UPDATE goals SET state='active',intent='收到人工裁决',due=?,version=version+1 WHERE item=? AND state='decision'",
        params![at,id])?;
    if count > 0 {
        journal(
            tx,
            id,
            "goal_wake",
            "已收到裁决，将重新评估",
            json!({"at":at}),
        )?;
    }
    Ok(())
}

// A completion arriving during a deadline race must not update the roster.
// Check the exact run so an older worker cannot stop its replacement.
pub(super) fn reject_expired(tx: &Transaction<'_>, r: &Run, at: i64) -> Result<bool> {
    let blocked: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM goals g JOIN runs r ON g.item=r.item
        WHERE r.id=? AND r.item=? AND (g.state!='running' OR g.expires<=? OR r.status!='running'))",
        params![r.id, r.item, at],
        |row| row.get(0),
    )?;
    if blocked {
        let live: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id=? AND status='running')",
            [&r.id],
            |row| row.get(0),
        )?;
        if live {
            halt(tx, &r.item, "expired", "授权已到期，停止推进", at)?;
        }
    }
    Ok(blocked)
}

pub(super) fn finish(
    tx: &Transaction<'_>,
    r: &Run,
    status: &str,
    result: Option<&Value>,
    at: i64,
) -> Result<()> {
    let Some(g) = view(tx, &r.item)? else {
        return Ok(());
    };
    if g["state"] != "running" {
        return Ok(());
    }
    let reused = result
        .and_then(|v| v["team"]["skillEvents"].as_array())
        .and_then(|events| events.last())
        .filter(|e| e["action"] == "access_reused")
        .and_then(|e| e["decision"].as_i64());
    let reviewed = result.map(|v| &v["team"]["check"]);
    let route = reviewed
        .and_then(|v| v["outcome"].as_str())
        .unwrap_or("wait");
    let pending = reviewed
        .and_then(|v| v["next"].as_str())
        .unwrap_or_default();
    let expired = g["expires"].as_i64().unwrap() <= at;
    let mut progress = Value::Null;
    let (state, msg) = if expired {
        ("expired", "目标授权到期")
    } else if status == "cancelled" {
        ("paused", "已取消本轮并暂停目标")
    } else if status != "done" {
        ("failed", "本轮中断，已暂停自动推进")
    } else if result.is_some_and(|v| v["question"].as_str().is_some_and(|q| !q.is_empty())) {
        ("decision", "等待人工裁决")
    } else if route == "complete" {
        ("done", "复核判定目标已完成")
    } else {
        if route == "advance" {
            if let Some(answer) = result {
                progress = progress::assess(tx, r, &g, answer, pending)?;
            }
        }
        if g["used"] == g["budget"] {
            ("spent", "已达到授权轮次上限")
        } else if let Some(reason) = progress["reason"].as_str() {
            ("active", reason)
        } else if route == "advance" {
            ("active", "已有下一项任务")
        } else {
            ("active", "等待新证据")
        }
    };
    let failure = if state == "failed" {
        progress::failure(tx, r)?
    } else {
        Value::Null
    };
    let task = if state == "failed" {
        // Re-evaluate this assignment on retry only if its inputs are unchanged.
        g["task"].as_str().unwrap_or_default()
    } else if route == "advance"
        && matches!(state, "active" | "spent")
        && progress["action"] != "wait"
    {
        pending
    } else {
        ""
    };
    let adaptation = strategy::evaluate(tx, r, state, &progress, result.map(|v| &v["team"]))?;
    let due = (state == "active").then_some(at + g["period"].as_i64().unwrap() * MINUTE);
    tx.execute(
        "UPDATE goals SET state=?,task=?,due=?,reason=?,version=version+1 WHERE item=?",
        params![state, task, due, msg, r.item],
    )?;
    tx.execute(
        "UPDATE items SET title=? WHERE id=?",
        params![prefix(g["target"].as_str().unwrap(), 36), r.item],
    )?;
    append(
        tx,
        &r.item,
        Some(&r.id),
        "目标调度",
        "goal_outcome",
        msg,
        &json!({"state":state,"task":task,"next":due,"used":g["used"],"budget":g["budget"],"review":reviewed,"progress":progress,"failure":failure,"adaptation":adaptation,"reusedDecision":reused}),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Local;
    impl crate::team::Driver for Local {
        fn record(&self, _: &str, _: &str, _: &Value) -> Result<()> {
            Ok(())
        }
        fn infer(&self, _: &str, _: &str, _: &str) -> Result<String> {
            panic!("model invoked in local goal test")
        }
    }

    pub(super) fn config() -> GoalSpec {
        GoalSpec {
            target: "减少交接遗漏".into(),
            criterion: "统计遗漏记录".into(),
            source: "workspace".into(),
            file: String::new(),
            provider: "test-local".into(),
            reviewer: None,
            period: 1,
            hours: 1,
            budget: 3,
            nonce: "first".into(),
        }
    }
    pub(super) fn tick(s: &mut Store, at: i64) -> Result<()> {
        let w = s.goal_wake(at)?.context("expected due goal")?;
        let obs = w.observe();
        s.goal_apply(w, obs, at)?;
        Ok(())
    }
    fn answer(s: &mut Store, r: &Run) -> Result<Value> {
        crate::team::run(s.team_context(r)?.unwrap(), &Local)
    }
    pub(super) fn get(s: &Store, id: &str) -> Value {
        view(&s.db, id).unwrap().unwrap()
    }
    fn complete(s: &mut Store) -> Result<()> {
        let r = s.claim()?.unwrap();
        let a = answer(s, &r)?;
        s.finish(&r, "done", "", Some(&a), None)
    }

    #[test]
    fn legacy_work_is_retired_once_before_workers_can_pick_it_up() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("legacy.sqlite");
        let mut s = Store::open(&path, false)?;
        let mut spec = config();
        spec.provider = "preview".into();
        let at = now()?;
        let id = s.create_goal(&spec, at)?;
        tick(&mut s, at)?;
        let chat = s.submit(None, "旧的消息", "preview", "legacy-chat")?;
        let normal = s.submit(None, "新任务", "real", "real-chat")?;
        drop(s);
        let mut s = Store::open(&path, false)?;
        assert_eq!(get(&s, &id)["state"], "done");
        assert_eq!(s.detail(&chat)?["item"]["state"], "cancelled");
        assert_eq!(s.detail(&chat)?["runs"][0]["input"], "旧的消息");
        let audit = s.verify()?;
        assert_eq!(audit["ok"], true);
        drop(s);
        let mut s = Store::open(&path, false)?;
        assert_eq!(audit, s.verify()?);
        assert_eq!(s.claim()?.unwrap().item, normal);
        assert!(s.claim()?.is_none());
        Ok(())
    }

    // Advance the scheduler's input clock only. This checks durable decisions
    // under repeated sampling, not elapsed wall time or process resource use.
    #[test]
    fn simulated_day_reopens_db_and_never_spends_on_idle_missing_or_replayed_input() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("handoff.md");
        let db = dir.path().join("day.sqlite");
        fs::write(&file, "记录 A")?;
        let mut spec = config();
        spec.hours = 24;
        spec.budget = 10;
        spec.source = "file".into();
        spec.file = file.to_string_lossy().into_owned();
        spec.prepare()?;
        let mut s = Store::open(&db, false)?;
        let start = now()?;
        let id = s.create_goal(&spec, start)?;
        let mut runs = Vec::new();
        for minute in 0..1440 {
            if matches!(minute, 1 | 361 | 750 | 1200) {
                drop(s);
                s = Store::open(&db, false)?;
            }
            match minute {
                360 => fs::write(&file, "记录 B")?,
                720 => fs::remove_file(&file)?,
                780 => fs::write(&file, "记录 C")?,
                990 => fs::write(&file, "记录 B")?,
                1080 => fs::write(&file, "记录 D")?,
                _ => {}
            }
            // Poll halfway through the minute. The first completion stamps its
            // deadline with the real clock a little later than the start.
            let at = start + minute * MINUTE + MINUTE / 2;
            tick(&mut s, at).with_context(|| format!("minute {minute}"))?;
            if let Some(run) = s.claim()? {
                runs.push(minute);
                let result = answer(&mut s, &run)?;
                s.finish(&run, "done", "", Some(&result), None)?;
            }
        }
        assert_eq!(runs, [0, 1, 360, 361, 780, 781, 1080, 1081]);
        let missing: i64 = s.db.query_row(
            "SELECT count(*) FROM events WHERE item=? AND kind='goal_unavailable'",
            [&id],
            |row| row.get(0),
        )?;
        assert_eq!(missing, 60);
        fs::write(&file, "过期后不得发起分析")?;
        tick(&mut s, start + 1440 * MINUTE)?;
        let goal = get(&s, &id);
        assert_eq!(goal["state"], "expired");
        assert_eq!(goal["used"], 8);
        assert!(s.claim()?.is_none());
        assert!(s.goal_deadline()?.is_none());
        let audit = s.verify()?;
        assert_eq!(audit["ok"], true);
        println!(
            "runs at minutes {runs:?}, missing {missing}, events {}",
            audit["count"]
        );
        Ok(())
    }

    #[test]
    fn retry_is_one_user_authorized_round_and_does_not_disable_deduplication() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let mut spec = config();
        spec.source = "manual".into();
        let id = s.create_goal(&spec, now()?)?;
        tick(&mut s, now()?)?;
        let first = s.claim()?.unwrap();
        s.finish(&first, "failed", "复核失败", None, None)?;
        let v = get(&s, &id)["version"].as_i64().unwrap();
        assert!(s.goal_control(&id, v, "renew_retry", now()?).is_err());
        s.goal_control(&id, v, "retry", now()?)?;
        assert!(s.goal_control(&id, v, "retry", now()?).is_err());
        tick(&mut s, now()?)?;
        let retry = s.claim()?.unwrap();
        assert_eq!(retry.input, first.input);
        let result = answer(&mut s, &retry)?;
        s.finish(&retry, "done", "", Some(&result), None)?;
        let g = get(&s, &id);
        assert_eq!(g["epoch"], 1);
        assert_eq!(g["used"], 2);
        assert!(s
            .goal_control(&id, g["version"].as_i64().unwrap(), "retry", now()?)
            .is_err());
        tick(&mut s, g["due"].as_i64().unwrap())?;
        assert!(s.claim()?.is_none());
        assert_eq!(get(&s, &id)["used"], 2);
        Ok(())
    }

    #[test]
    fn adding_an_empty_inbox_after_upgrade_does_not_spend_a_round() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let id = s.create_goal(&config(), now()?)?;
        tick(&mut s, now()?)?;
        complete(&mut s)?;
        // Emulate a pre-channel goal with a signature but no snapshot head.
        s.db.execute("DELETE FROM goal_channels WHERE item=?", [&id])?;
        s.db.execute_batch(channels::SCHEMA)?;
        let version = s.channels(&id)?["version"].as_i64().unwrap();
        s.channel_change(
            &id,
            version,
            channels::Change::Add {
                kind: "inbox".into(),
                label: "夜班".into(),
                location: String::new(),
            },
        )?;
        tick(&mut s, now()?)?;
        assert_eq!(get(&s, &id)["used"], 1);
        assert!(s.claim()?.is_none());
        Ok(())
    }
    #[test]
    fn tracked_file_rechecks_one_field_without_reviving_rollbacks_or_repeating_model_calls(
    ) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("字段.txt");
        let text = "接收人：甲\n地点：南门";
        fs::write(&path, text)?;
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let mut spec = config();
        spec.source = "file".into();
        spec.file = path.to_str().unwrap().into();
        spec.budget = 10;
        spec.prepare()?;
        let id = s.create_goal(&spec, now()?)?;
        tick(&mut s, now()?)?;
        complete(&mut s)?;
        let mut snap = s.memory(&id)?;
        let source = snap["candidates"][0]["source"].as_i64().unwrap();
        for (subject, value) in [("接收人", "甲"), ("地点", "南门")] {
            snap = s.memory_change(
                &id,
                snap["revision"].as_i64().unwrap(),
                memory::Change::Track {
                    subject: subject.into(),
                    value: value.into(),
                    source,
                    days: 7,
                },
            )?;
        }
        let rev = snap["revision"].as_i64().unwrap();
        let expiry = snap["entries"][0]["expires"].clone();
        let advance = |s: &mut Store| -> Result<()> {
            let at = s.goal_deadline()?.context("missing next check")?;
            tick(s, at)
        };
        advance(&mut s)?;
        assert_eq!(get(&s, &id)["used"], 1);
        for (content, condition) in [
            ("接收人：乙\n地点：南门", "changed"),
            ("地点：南门", "missing"),
            ("接收人：甲\n接收人：乙\n地点：南门", "ambiguous"),
        ] {
            fs::write(&path, content)?;
            advance(&mut s)?;
            let r = s.claim()?.unwrap();
            let ctx = s.team_context(&r)?.unwrap();
            assert_eq!(ctx.knowledge.len(), 1);
            assert_eq!(ctx.knowledge[0]["value"], "南门");
            let a = answer(&mut s, &r)?;
            s.finish(&r, "done", "", Some(&a), None)?;
            let v = s.memory(&id)?;
            assert_eq!(v["entries"][1]["check"]["condition"], condition);
            assert_eq!(v["entries"][0]["expires"], expiry);
            assert_eq!(v["revision"], rev);
        }
        // Same signature as the very first call. Review still happens locally.
        fs::write(&path, text)?;
        advance(&mut s)?;
        assert!(s.claim()?.is_none());
        let v = s.memory(&id)?;
        assert_eq!(v["entries"][1]["check"]["condition"], "returned");
        assert_eq!(v["entries"][1]["status"], "stale");
        assert_eq!(v["entries"][0]["status"], "active");
        assert_eq!(v["entries"][1]["canReplace"], true);
        fs::remove_file(&path)?;
        advance(&mut s)?;
        let unavailable = s.memory(&id)?;
        assert_eq!(
            unavailable["entries"][0]["check"]["condition"],
            "unavailable"
        );
        assert!(unavailable["candidates"].as_array().unwrap().is_empty());
        advance(&mut s)?;
        assert_eq!(s.memory(&id)?["history"], unavailable["history"]);
        fs::write(&path, text)?;
        advance(&mut s)?;
        let recovered = s.memory(&id)?;
        assert_eq!(recovered["entries"][0]["check"]["condition"], "returned");
        assert_eq!(recovered["entries"][0]["status"], "stale");
        assert_eq!(get(&s, &id)["used"], 4);
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn observation_changes_end_reuse_even_if_file_reverts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("handoff.txt");
        fs::write(&file, "A17 转交白班")?;
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let mut spec = config();
        spec.source = "file".into();
        spec.file = file.to_str().unwrap().into();
        spec.prepare()?;
        let id = s.create_goal(&spec, now()?)?;
        tick(&mut s, now()?)?;
        complete(&mut s)?;
        let src = s.memory(&id)?["suggestions"][0]["source"].as_i64().unwrap();
        let record = |text: &str| memory::Change::Add {
            subject: "A17".into(),
            value: text.into(),
            kind: "fact".into(),
            days: 1,
            source: Some(src),
        };
        assert!(s.memory_change(&id, 0, record("本轮任务")).is_err());
        let v = s.memory_change(&id, 0, record("A17 转交白班"))?;
        assert_eq!(v["entries"][0]["status"], "active");
        for text in ["A17 转交夜班", "A17 转交白班"] {
            fs::write(&file, text)?;
            let at = s.goal_deadline()?.unwrap();
            tick(&mut s, at)?;
            if text == "A17 转交白班" {
                // The scheduler recognizes the original material and skips a second paid run.
                assert!(s.claim()?.is_none());
                assert_eq!(s.memory(&id)?["entries"][0]["status"], "stale");
                continue;
            }
            let run = s.claim()?.unwrap();
            let ctx = s.team_context(&run)?.unwrap();
            assert!(ctx.knowledge.is_empty() && ctx.samples.is_empty() && ctx.previous.is_none());
            assert_eq!(s.memory(&id)?["entries"][0]["status"], "stale");
            let result = answer(&mut s, &run)?;
            s.finish(&run, "done", "", Some(&result), None)?;
        }
        Ok(())
    }

    #[test]
    fn workspace_stats_ignore_own_runs_and_no_user_content_crosses_the_boundary() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let mut spec = config();
        spec.prepare()?;
        let id = s.create_goal(&spec, now()?)?;
        assert_eq!(id, s.create_goal(&spec, now()?)?);
        spec.budget = 10;
        assert!(s.create_goal(&spec, now()?).is_err());
        assert!(s.archive(&id, true).is_err());
        assert!(s.submit(Some(&id), "强制执行", "test-local", "x").is_err());
        tick(&mut s, now()?)?;
        complete(&mut s)?;
        let due = s.goal_deadline()?.unwrap();
        tick(&mut s, due)?;
        assert!(s.claim()?.is_none());
        assert_eq!(get(&s, &id)["used"], 1);
        s.submit(None, "private-user-note", "test-local", "unrelated")?;
        let ordinary = s.claim()?.unwrap();
        s.finish(&ordinary, "failed", "private-message", None, None)?;
        tick(&mut s, due + MINUTE)?;
        let r = s.claim()?.unwrap();
        assert!(r.input.contains("失败 1 次"));
        assert!(!r.input.contains("private"));
        assert_eq!(get(&s, &id)["used"], 2);
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn stale_observation_cannot_create_work_after_pause_and_late_result_cannot_win() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let id = s.create_goal(&config(), now()?)?;
        let old = s.goal_wake(now()?)?.unwrap();
        s.goal_control(&id, 1, "pause", now()?)?;
        assert!(!s.goal_apply(old, vec![], now()?)?.changed);
        assert!(s.goal_control(&id, 1, "resume", now()?).is_err());
        assert!(s.goal_control(&id, 2, "renew", now()?).is_err());
        s.goal_control(&id, 2, "resume", now()?)?;
        tick(&mut s, now()?)?;
        let r = s.claim()?.unwrap();
        let a = answer(&mut s, &r)?;
        assert_eq!(
            s.goal_control(&id, 4, "pause", now()?)?.cancel,
            Some(r.id.clone())
        );
        assert!(s.guard_goal(&r).is_err());
        s.finish(&r, "done", "", Some(&a), None)?;
        assert_eq!(s.detail(&id)?["item"]["state"], "cancelled");
        assert_eq!(get(&s, &id)["state"], "paused");
        assert!(s.goal_deadline()?.is_none());
        let context = s.team_context(&r)?.unwrap();
        assert!(context.previous.is_none());
        assert!(context.samples.is_empty());
        s.archive(&id, true)?;
        assert!(s.goal_control(&id, 5, "resume", now()?).is_err());
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn expiry_prevents_queued_work_and_rejects_a_late_completion() -> Result<()> {
        for claim in [false, true] {
            let mut s = Store::open(Path::new(":memory:"), false)?;
            let id = s.create_goal(&config(), now()?)?;
            tick(&mut s, now()?)?;
            let run = if claim { s.claim()? } else { None };
            s.db.execute("UPDATE goals SET expires=1", [])?;
            if let Some(r) = run {
                let a = answer(&mut s, &r)?;
                s.finish(&r, "done", "", Some(&a), None)?;
            } else {
                assert!(s.claim()?.is_none());
                tick(&mut s, now()?)?;
            }
            assert_eq!(get(&s, &id)["state"], "expired");
            assert_eq!(s.detail(&id)?["item"]["state"], "cancelled");
            assert_eq!(s.verify()?["ok"], true);
        }
        Ok(())
    }

    #[test]
    fn restarting_with_a_receipt_restores_once_and_file_failures_use_no_rounds() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("source.txt");
        let db = dir.path().join("test.sqlite");
        fs::write(&file, "第一条\n第一条")?;
        let mut spec = config();
        spec.source = "file".into();
        spec.file = file.to_string_lossy().to_string();
        spec.prepare()?;
        let mut s = Store::open(&db, false)?;
        let id = s.create_goal(&spec, now()?)?;
        tick(&mut s, now()?)?;
        let r = s.claim()?.unwrap();
        let a = answer(&mut s, &r)?;
        s.checkpoint_team(&r, &a)?;
        drop(s);
        let mut s = Store::open(&db, false)?;
        assert_eq!(s.detail(&id)?["item"]["state"], "done");
        assert_eq!(get(&s, &id)["used"], 1);
        assert!(s.claim()?.is_none());
        fs::remove_file(&file)?;
        let due = s.goal_deadline()?.unwrap();
        tick(&mut s, due)?;
        assert_eq!(get(&s, &id)["used"], 1);
        assert!(s.claim()?.is_none());
        fs::write(&file, "第二版")?;
        tick(&mut s, due + MINUTE)?;
        let r = s.claim()?.unwrap();
        assert!(r.input.contains("第二版"));
        assert!(!r.input.contains("交叉检查待办标记与重复内容"));
        drop(s);
        let mut s = Store::open(&db, false)?;
        assert_eq!(get(&s, &id)["state"], "failed");
        assert!(s.goal_deadline()?.is_none());
        assert!(s.claim()?.is_none());
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }
    #[test]
    fn local_exercise_cannot_wake_a_workspace_goal_or_enqueue_more_than_five() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let id = s.create_goal(&config(), now()?)?;
        tick(&mut s, now()?)?;
        complete(&mut s)?;
        let demo = s.skill_demo("one")?;
        assert_eq!(demo, s.skill_demo("one")?);
        for n in 1..=5 {
            let r = s.claim()?.unwrap();
            assert_eq!(r.item, demo);
            assert_eq!(r.provider, "test-local");
            let a = answer(&mut s, &r)?;
            assert_eq!(a["team"]["round"], n);
            s.finish(&r, "done", "", Some(&a), None)?;
            s.finish(&r, "done", "", Some(&a), None)?;
        }
        let due = s.goal_deadline()?.unwrap();
        tick(&mut s, due)?;
        assert!(s.claim()?.is_none());
        assert_eq!(get(&s, &id)["used"], 1);
        assert_eq!(s.detail(&demo)?["runs"].as_array().unwrap().len(), 5);
        assert!(s.submit(Some(&demo), "追加命令", "fixture", "bad").is_err());
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn file_skill_recovers_once_and_a_cancelled_counterexample_cannot_replace_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("goal.sqlite");
        let file = dir.path().join("交接.txt");
        let put = |n: i64, exception: &str| {
            fs::write(
                &file,
                format!("A{n} 未签收\nB{n} 未签收 {exception}\nC{n} 已签收"),
            )
        };
        put(1, "已撤销")?;
        let mut spec = config();
        spec.source = "file".into();
        spec.file = file.to_string_lossy().to_string();
        spec.budget = 10;
        spec.prepare()?;
        let mut s = Store::open(&path, false)?;
        let id = s.create_goal(&spec, now()?)?;
        for (i, action) in ["created", "held", "tested", "activated", "used"]
            .into_iter()
            .enumerate()
        {
            if i >= 2 {
                put(i as i64, "已撤销")?;
            }
            let due = s.goal_deadline()?.unwrap();
            tick(&mut s, due)?;
            let r = s.claim()?.unwrap();
            let a = answer(&mut s, &r)?;
            assert_eq!(a["team"]["skillEvents"][0]["action"], action);
            if i == 2 {
                s.checkpoint_team(&r, &a)?;
                drop(s);
                s = Store::open(&path, false)?;
                drop(s);
                s = Store::open(&path, false)?;
            } else {
                s.finish(&r, "done", "", Some(&a), None)?;
            }
        }
        put(8, "已作废")?;
        let due = s.goal_deadline()?.unwrap();
        tick(&mut s, due)?;
        let r = s.claim()?.unwrap();
        let a = answer(&mut s, &r)?;
        assert_eq!(a["team"]["skillEvents"][1]["action"], "revised");
        s.checkpoint_team(&r, &a)?;
        let version = get(&s, &id)["version"].as_i64().unwrap();
        s.goal_control(&id, version, "pause", now()?)?;
        s.finish(&r, "done", "", Some(&a), None)?;
        drop(s);
        let mut s = Store::open(&path, false)?;
        let (_, team) = previous_team(&s.db, &id, "test-local", 0)?.unwrap();
        assert_eq!(team["round"], 5);
        assert_eq!(team["library"]["entries"][0]["passed"], 2);
        assert_eq!(
            team["library"]["entries"][0]["rule"]["except"],
            json!(["已撤销"])
        );
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }
}

#[cfg(test)]
#[path = "goals/plan_tests.rs"]
mod plan_tests;

#[cfg(test)]
#[path = "goals/progress_tests.rs"]
mod progress_tests;

#[cfg(test)]
#[path = "goals/metrics_tests.rs"]
mod metrics_tests;
