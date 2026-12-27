//! One local, read-only reliability goal. No provider execution is reachable from a sweep.
use super::*;
use std::collections::HashSet;

pub(super) const ID: &str = "system-reliability";
const MINUTE: i64 = 60_000;
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS reliability_goal(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), enabled INTEGER NOT NULL DEFAULT 0,
    period INTEGER NOT NULL DEFAULT 15, version INTEGER NOT NULL DEFAULT 0,
    expires INTEGER, due INTEGER, checked INTEGER, cursor INTEGER NOT NULL DEFAULT 0,
    checks INTEGER NOT NULL DEFAULT 0);
INSERT OR IGNORE INTO reliability_goal(singleton) VALUES (1);
CREATE TABLE IF NOT EXISTS reliability_cases(
    run TEXT PRIMARY KEY REFERENCES runs(id), state TEXT NOT NULL, evidence INTEGER NOT NULL REFERENCES events(seq),
    inspected INTEGER NOT NULL, follow_up INTEGER, attempts INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS reliability_due ON reliability_cases(follow_up);
CREATE INDEX IF NOT EXISTS reliability_state ON reliability_cases(state);
CREATE UNIQUE INDEX IF NOT EXISTS one_late_receipt ON events(run) WHERE kind='late_receipt';
";

fn prepare(tx: &Transaction<'_>, at: i64) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO items(id,title,summary,state,icon,channel,created,updated)
        VALUES(?1,'分析可靠性','检查分析中断和答复交付情况','done','orbit','watch',?2,?2)",
        params![ID, at],
    )?;
    Ok(())
}

fn journal(tx: &Transaction<'_>, kind: &str, title: &str, data: Value) -> Result<()> {
    append(
        tx,
        ID,
        None,
        if matches!(kind, "watch_changed" | "watch_handled") {
            "我"
        } else {
            "本地值守"
        },
        kind,
        title,
        &data,
    )
}

fn authorized(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT enabled AND (expires IS NULL OR expires>?) FROM reliability_goal",
        [now()?],
        |row| row.get(0),
    )?)
}

// Only for a still-running attempt at startup, before the normal interruption
// handler marks it failed. Replay the local parser, never the external command.
pub(super) fn recover_answer(tx: &Transaction<'_>, r: &Run) -> Result<bool> {
    let goal = goals::view(tx, &r.item)?.is_some();
    if (!goal && !authorized(tx)?) || !memory::valid(tx, r)? {
        return Ok(false);
    }
    let saved: Option<(i64, String)> = tx
        .query_row(
            "SELECT seq,detail FROM events WHERE item=? AND run=? AND actor=? AND kind IN ('output','team_receipt')
         ORDER BY seq DESC LIMIT 1",
            params![r.item, r.id, r.provider],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((evidence, raw)) = saved else {
        return Ok(false);
    };
    // Only an accepted final answer may be recovered. Intermediate
    // coordination and individual replies are stored under other event kinds.
    let answer = match serde_json::from_str::<Value>(&raw)? {
        Value::String(text) => match crate::analysis::parse_result(&text) {
            Ok(answer) => answer,
            Err(_) => return Ok(false),
        },
        v if v["team"].is_object() && v["body"].is_string() => v,
        _ => return Ok(false),
    };
    finish_run(tx, r, "done", "", Some(&answer), None)?;
    if goal {
        append(
            tx,
            &r.item,
            Some(&r.id),
            "目标调度",
            "goal_recovered",
            "从已验收回执恢复成果",
            &json!({"evidence":evidence}),
        )?;
        return Ok(true);
    }
    journal(
        tx,
        "watch_recovered",
        "服务中断后从本地回执恢复答复",
        json!({"item":r.item,"run":r.id,"provider":r.provider,"evidence":evidence,"resubmitted":false}),
    )?;
    Ok(true)
}

// An exact, previously failed attempt may still deliver an answer. Preserve it
// separately. Do not rewrite a later conversation turn or revive cancelled work.
pub(super) fn accept_late(tx: &Transaction<'_>, r: &Run, answer: &Value) -> Result<bool> {
    if answer["body"].as_str().is_none_or(|b| b.trim().is_empty()) {
        return Ok(false);
    }
    let accept: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs r JOIN reliability_goal g
        WHERE r.id=? AND r.item=? AND r.provider=? AND r.status='failed'
        AND g.enabled=1 AND (g.expires IS NULL OR g.expires>?)
        AND NOT EXISTS(SELECT 1 FROM events e WHERE e.run=r.id AND e.kind='late_receipt'))",
        params![r.id, r.item, r.provider, now()?],
        |row| row.get(0),
    )?;
    if accept && !memory::valid(tx, r)? {
        return Ok(false);
    }
    if accept {
        append(
            tx,
            &r.item,
            Some(&r.id),
            &r.provider,
            "late_receipt",
            "原请求的迟到答复",
            answer,
        )?;
    }
    Ok(accept)
}

fn valid_answer(db: &Connection, rid: &str) -> Result<Option<i64>> {
    Ok(db.query_row("SELECT e.seq FROM events e JOIN runs r ON r.id=e.run AND r.item=e.item AND e.actor=r.provider
        WHERE e.run=? AND e.kind IN ('result','late_receipt')
        AND json_valid(e.detail) AND json_type(e.detail,'$.body')='text'
        AND length(trim(json_extract(e.detail,'$.body'),char(9,10,13,32)))>0 ORDER BY e.seq DESC LIMIT 1",
        [rid],|r|r.get(0)).optional()?)
}

fn inspect(
    tx: &Transaction<'_>,
    rid: &str,
    seq: i64,
    at: i64,
    period: i64,
    available: &HashSet<String>,
) -> Result<()> {
    let prior: Option<(String, i64)> = tx
        .query_row(
            "SELECT state,attempts FROM reliability_cases WHERE run=?",
            [rid],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if prior
        .as_ref()
        .is_some_and(|(state, _)| matches!(state.as_str(), "handled" | "verified" | "recovered"))
    {
        return Ok(());
    }
    let (provider, status, item): (String, String, String) = tx.query_row(
        "SELECT coalesce((SELECT actor FROM events WHERE run=r.id AND kind='team_step' ORDER BY seq DESC LIMIT 1),r.provider),
                status,item FROM runs r WHERE id=?",
        [rid],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if status == "cancelled" {
        return Ok(());
    }
    let answer = valid_answer(tx, rid)?;
    let attempts = prior.as_ref().map_or(0, |(_, n)| n + 1);
    let state = if answer.is_some() {
        "verified"
    } else if status == "done" {
        "incomplete"
    } else {
        let issue: Option<String> = tx
            .query_row(
                "SELECT json_extract(detail,'$.reason') FROM events
            WHERE run=? AND kind='delivery' ORDER BY seq DESC LIMIT 1",
                [rid],
                |r| r.get(0),
            )
            .optional()?;
        let partial: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE run=? AND kind='team_reply')",
            [rid],
            |row| row.get(0),
        )?;
        match issue.as_deref() {
            Some("login") => "login",
            _ if partial => "partial",
            Some("not_started") if available.contains(&provider) => "review",
            Some("not_started") => "missing",
            _ => "unknown",
        }
    };
    // No evidence of a delivery is not evidence of non-delivery. Bound the
    // number of background rechecks; a new receipt always reopens the case.
    let follow = if matches!(state, "unknown" | "missing" | "incomplete") && attempts < 3 {
        Some(at + period * MINUTE * (1_i64 << attempts))
    } else {
        None
    };
    tx.execute("INSERT INTO reliability_cases(run,state,evidence,inspected,follow_up,attempts)
        VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(run) DO UPDATE SET state=excluded.state,
        evidence=excluded.evidence,inspected=excluded.inspected,follow_up=excluded.follow_up,attempts=excluded.attempts",
        params![rid,state,answer.unwrap_or(seq),at,follow,attempts])?;
    if prior.as_ref().is_none_or(|(old, _)| old != state)
        && (state != "verified" || prior.is_some())
    {
        let title = match state {
            "login" => "需要恢复登录",
            "partial" => "已收到阶段结果，整轮协作未完成",
            "missing" => "命令未启动，等待本机环境恢复",
            "review" => "确认未发出，建议检查后重试",
            "verified" => "已核对到原请求答复",
            "incomplete" => "完成记录缺少可读答复",
            _ => "送达情况未知，暂缓重发",
        };
        journal(
            tx,
            "watch_finding",
            title,
            json!({"item":item,"run":rid,"provider":provider,"status":state,
            "evidence":answer.unwrap_or(seq),"followUp":follow}),
        )?;
    }
    Ok(())
}

// Run after inspecting the entire batch. The original failure keeps its
// evidence and is never counted as a readable answer or a manual resolution.
fn close_retries(tx: &Transaction<'_>, cursor: i64, head: i64, at: i64) -> Result<()> {
    let links = rows(tx, "WITH RECURSIVE chain(item,success,previous) AS (
        SELECT e.item,e.run,json_extract(s.detail,'$.retryOf')
        FROM events e JOIN events s ON s.run=e.run AND s.kind='goal_signal'
        JOIN reliability_cases c ON c.run=e.run AND c.state='verified'
        WHERE e.seq>? AND e.seq<=? AND e.kind='result' AND json_extract(s.detail,'$.retryOf') IS NOT NULL
        UNION
        SELECT c.item,c.success,json_extract(s.detail,'$.retryOf')
        FROM chain c JOIN events s ON s.run=c.previous AND s.item=c.item AND s.kind='goal_signal'
        WHERE json_extract(s.detail,'$.retryOf') IS NOT NULL
    ) SELECT * FROM chain", params![cursor,head])?;
    for link in links {
        let old = link["previous"].as_str().context("缺少重试来源")?;
        let changed = tx.execute(
            "UPDATE reliability_cases SET state='recovered',follow_up=NULL,inspected=?
             WHERE run=? AND state NOT IN ('handled','verified','recovered')",
            params![at, old],
        )?;
        if changed == 1 {
            journal(
                tx,
                "watch_recovered",
                "同一材料已重试通过，原中断记录保留",
                link,
            )?;
        }
    }
    Ok(())
}

fn counts(db: &Connection) -> Result<Value> {
    Ok(db.query_row("SELECT count(*),count(*) FILTER(WHERE state='verified'),
        count(*) FILTER(WHERE state='handled'),count(*) FILTER(WHERE state='unknown'),
        count(*) FILTER(WHERE state NOT IN ('verified','handled','recovered')) FROM reliability_cases",[],|r|{
        Ok(json!({"total":r.get::<_,i64>(0)?,"verified":r.get::<_,i64>(1)?,"handled":r.get::<_,i64>(2)?,
            "unknown":r.get::<_,i64>(3)?,"pending":r.get::<_,i64>(4)?}))
    })?)
}

fn sweep(tx: &Transaction<'_>, at: i64, manual: bool, available: &HashSet<String>) -> Result<bool> {
    let (on, period, expires, due, cursor): (bool, i64, Option<i64>, Option<i64>, i64) = tx
        .query_row(
            "SELECT enabled,period,expires,due,cursor FROM reliability_goal",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
    let expired = on && expires.is_some_and(|d| d <= at);
    if expired {
        tx.execute(
            "UPDATE reliability_goal SET enabled=0,due=NULL,version=version+1",
            [],
        )?;
        journal(
            tx,
            "watch_expired",
            "值守期限已到，已暂停",
            json!({"expired":expires}),
        )?;
    }
    if !manual && (!on || expired) {
        return Ok(expired);
    }
    let active = on && !expired;
    let head: i64 = tx.query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))?;
    let mut jobs = rows(
        tx,
        "SELECT run,max(seq) AS seq FROM events WHERE seq>? AND seq<=?
        AND kind IN ('result','failed','late_receipt') AND run IS NOT NULL GROUP BY run",
        params![cursor, head],
    )?;
    let periodic = due.is_some_and(|d| d <= at);
    if jobs.is_empty() && !manual && !periodic {
        return Ok(false);
    }
    prepare(tx, at)?;
    let mut seen = HashSet::new();
    jobs.extend(rows(
        tx,
        "SELECT run,evidence AS seq FROM reliability_cases
        WHERE follow_up<=?1 OR (?2 AND state IN ('missing','unknown','incomplete'))",
        params![at, manual],
    )?);
    for row in jobs {
        let rid = row["run"].as_str().context("任务缺少编号")?;
        if seen.insert(rid.to_owned()) {
            inspect(
                tx,
                rid,
                row["seq"].as_i64().context("记录缺少序号")?,
                at,
                period,
                available,
            )?;
        }
    }
    close_retries(tx, cursor, head, at)?;
    let next = if active {
        let mut date = if periodic || manual {
            at + period * MINUTE
        } else {
            due.unwrap_or(at + period * MINUTE)
        };
        let earliest: Option<i64> =
            tx.query_row("SELECT min(follow_up) FROM reliability_cases", [], |r| {
                r.get(0)
            })?;
        for d in [earliest, expires].into_iter().flatten() {
            date = date.min(d)
        }
        Some(date)
    } else {
        None
    };
    tx.execute(
        "UPDATE reliability_goal SET checked=?,cursor=?,due=?,checks=checks+1",
        params![at, head, next],
    )?;
    let reason = if manual {
        "手动检查"
    } else if periodic {
        "到期复查"
    } else {
        "收到新结果"
    };
    let summary = counts(tx)?;
    journal(
        tx,
        "watch_sweep",
        &format!("{reason} · 核对 {} 项", seen.len()),
        json!({"trigger":reason,"inspected":seen.len(),"counts":summary,"next":next,"cursor":head}),
    )?;
    Ok(true)
}

impl Store {
    pub fn checkpoint_team(&mut self, r: &Run, answer: &Value) -> Result<()> {
        if authorized(&self.db)? || goals::view(&self.db, &r.item)?.is_some() {
            self.log(r, "team_receipt", "保存已复核的协作回执", answer)?;
        }
        Ok(())
    }

    pub fn checkpoint_answer(&mut self, r: &Run, visible: &str) -> Result<bool> {
        if visible.trim().is_empty() || !authorized(&self.db)? {
            return Ok(false);
        }
        self.log(r, "output", "模型原始输出", &json!(visible))?;
        Ok(true)
    }

    pub fn watch_summary(&self) -> Result<Value> {
        let mut goal=rows(&self.db,"SELECT enabled,period,expires,due,checked,checks,version,
            (SELECT count(*) FROM reliability_cases WHERE state NOT IN ('verified','handled','recovered')) AS pending
            FROM reliability_goal",[])?.pop().context("无法读取值守目标")?;
        goal["enabled"] = json!(goal["enabled"] == 1);
        Ok(goal)
    }

    pub fn watch_view(&self, limit: i64) -> Result<Value> {
        let cases=rows(&self.db,"SELECT c.*,i.title,i.id AS item,coalesce(
            (SELECT actor FROM events WHERE run=r.id AND kind='team_step' ORDER BY seq DESC LIMIT 1),
            r.provider) AS provider,r.ended
            FROM reliability_cases c JOIN runs r ON c.run=r.id JOIN items i ON i.id=r.item
            WHERE c.state NOT IN ('verified','handled','recovered') ORDER BY c.inspected DESC, c.evidence DESC LIMIT ?",
            [limit.clamp(20,1000)])?;
        let mut audit = rows(
            &self.db,
            "SELECT seq,at,actor,title,kind,detail FROM events WHERE item=?
            ORDER BY seq DESC LIMIT 30",
            [ID],
        )?;
        for row in &mut audit {
            decode(row, "detail")?;
        }
        Ok(
            json!({"goal":self.watch_summary()?,"counts":counts(&self.db)?,"cases":cases,"audit":audit}),
        )
    }

    pub fn watch_set(
        &mut self,
        enabled: bool,
        period: i64,
        hours: Option<i64>,
        version: i64,
        at: i64,
    ) -> Result<()> {
        ensure!(matches!(period, 1 | 15 | 60 | 360), "检查间隔无效");
        ensure!(matches!(hours, None | Some(1 | 24 | 168)), "值守期限无效");
        self.write(|tx|{
            prepare(tx,at)?;
            let expires=hours.map(|h|at+h*60*MINUTE);
            let changed=tx.execute("UPDATE reliability_goal SET enabled=?,period=?,expires=?,due=?,version=version+1 WHERE version=?",
                params![enabled,period,expires,enabled.then_some(at),version])?;
            ensure!(changed==1,"目标已在别处更改，请刷新后重试");
            journal(tx,"watch_changed",if enabled{"开启本地值守"}else{"暂停本地值守"},
                json!({"version":version+1,"enabled":enabled,"period":period,"expires":expires}))
        })
    }

    pub fn watch_handled(&mut self, run: &str, note: &str, at: i64) -> Result<()> {
        ensure!(
            !note.trim().is_empty() && note.chars().count() <= 500,
            "请填写 1 至 500 字处理说明"
        );
        self.write(|tx| {
            let changed = tx.execute(
                "UPDATE reliability_cases SET state='handled',follow_up=NULL,inspected=?
                WHERE run=? AND state NOT IN ('handled','verified','recovered')",
                params![at, run],
            )?;
            ensure!(changed == 1, "该记录已处理或不存在");
            let (item, evidence): (String,i64) = tx.query_row(
                "SELECT r.item,c.evidence FROM reliability_cases c JOIN runs r ON r.id=c.run WHERE c.run=?",
                [run],|r| Ok((r.get(0)?,r.get(1)?)))?;
            journal(
                tx,
                "watch_handled",
                "已人工处理，保留原始状态",
                json!({"item":item,"evidence":evidence,"run":run,"note":note.trim()}),
            )
        })
    }

    pub fn watch_tick(
        &mut self,
        at: i64,
        manual: bool,
        available: &HashSet<String>,
    ) -> Result<bool> {
        self.write(|tx| sweep(tx, at, manual, available))
    }

    pub fn watch_deadline(&self) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT due FROM reliability_goal WHERE enabled=1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(s: &mut Store, tag: &str) -> Result<Run> {
        s.submit(None, tag, "fixture", tag)?;
        Ok(s.claim()?.unwrap())
    }

    #[test]
    fn no_implicit_permission_no_duplicate_and_no_blind_retry() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let run = claim(&mut s, "unknown")?;
        s.finish(&run, "failed", "connection lost", None, None)?;
        let at = now()?;
        let paths = HashSet::new();
        assert!(!s.watch_tick(at, false, &paths)?);
        assert_eq!(s.watch_deadline()?, None);
        assert!(s.watch_set(true, 0, Some(1), 0, at).is_err());
        s.watch_set(true, 1, Some(1), 0, at)?;
        assert!(s.watch_set(false, 1, None, 0, at).is_err());
        assert!(s.watch_tick(at, false, &paths)?);
        assert!(!s.watch_tick(at + 1, false, &paths)?);
        assert_eq!(s.watch_view(20)?["counts"]["unknown"], 1);
        for (i, m) in [1, 3, 7, 9].into_iter().enumerate() {
            s.watch_tick(at + m * MINUTE, false, &paths)?;
            assert_eq!(s.watch_view(20)?["cases"][0]["attempts"], (i + 1).min(3));
        }
        assert!(s.watch_view(20)?["cases"][0]["follow_up"].is_null());
        assert!(s.watch_tick(at + 60 * MINUTE, false, &paths)?);
        assert_eq!(s.watch_deadline()?, None);
        assert_eq!(s.watch_summary()?["version"], 2);
        assert_eq!(s.watch_view(20)?["audit"][0]["kind"], "watch_expired");
        assert!(!s.watch_tick(at + 61 * MINUTE, false, &paths)?);
        assert!(s.watch_tick(at + 61 * MINUTE, true, &paths)?);
        assert_eq!(s.watch_deadline()?, None);
        assert!(s.claim()?.is_none());
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn only_a_matching_visible_late_answer_counts_once_after_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("journal.sqlite");
        let mut s = Store::open(&path, false)?;
        let run = claim(&mut s, "original")?;
        s.finish(&run, "failed", "timeout", None, None)?;
        let cancelled = claim(&mut s, "cancelled")?;
        s.cancel(&cancelled.item)?;
        let at = now()?;
        let paths = HashSet::new();
        s.watch_set(true, 15, None, 0, at)?;
        s.watch_tick(at, false, &paths)?;
        drop(s);
        let mut s = Store::open(&path, false)?;
        assert_eq!(s.watch_view(20)?["counts"]["pending"], 1);
        let answer = json!({"body":"original response"});
        s.finish(&cancelled, "done", "", Some(&answer), None)?;
        s.finish(&run, "done", "", Some(&json!({"body":"  \n"})), None)?;
        assert!(!s.watch_tick(at + 1, false, &paths)?);
        for _ in 0..2 {
            s.finish(&run, "done", "", Some(&answer), None)?;
        }
        assert!(s.watch_tick(at + 2, false, &paths)?);
        assert_eq!(
            s.watch_view(20)?["counts"],
            json!({"total":1,"pending":0,"handled":0,"verified":1,"unknown":0})
        );
        let detail = s.conversation(&run.item)?;
        assert_eq!(detail["item"]["state"], "failed");
        let receipts: Vec<_> = detail["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "late_receipt")
            .collect();
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0]["detail"], answer);
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }

    #[test]
    fn distinguish_missing_command_login_and_manual_resolution() -> Result<()> {
        let mut s = Store::open(Path::new(":memory:"), false)?;
        let at = now()?;
        for issue in ["login", "not_started"] {
            let r = claim(&mut s, issue)?;
            s.log(&r, "delivery", "evidence", &json!({"reason":issue}))?;
            s.finish(&r, "failed", "failed", None, None)?;
        }
        let r = claim(&mut s, "empty response")?;
        s.finish(
            &r,
            "done",
            "",
            Some(&json!({"title":"example","summary":"","body":" \r\n\t"})),
            None,
        )?;
        s.watch_set(true, 1, None, 0, at)?;
        s.watch_tick(at, false, &HashSet::new())?;
        let view = s.watch_view(20)?;
        assert_eq!(view["cases"][0]["state"], "incomplete");
        assert_eq!(view["cases"][1]["state"], "missing");
        assert_eq!(view["cases"][2]["state"], "login");
        assert!(view["cases"][2]["follow_up"].is_null());
        let login = view["cases"][2]["run"].as_str().unwrap();
        assert!(s.watch_handled(login, " ", at).is_err());
        s.watch_handled(login, "手动确认，停止跟进", at)?;
        assert!(s.watch_handled(login, "重复", at).is_err());
        s.watch_tick(at + MINUTE, false, &HashSet::from(["fixture".into()]))?;
        let updated = s.watch_view(20)?;
        assert!(updated["cases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["state"] == "review"));
        assert_eq!(updated["counts"]["handled"], 1);
        assert_eq!(updated["counts"]["verified"], 0);
        assert_eq!(updated["counts"]["pending"], 2);
        assert!(s.claim()?.is_none());
        assert_eq!(s.verify()?["ok"], true);
        Ok(())
    }
}
