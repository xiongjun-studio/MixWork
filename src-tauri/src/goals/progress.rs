//! Scheduling feedback never rewrites a review or grants another round.
use super::*;

pub(super) const HOLD: &str = "这项核对已做过，等待新材料后再继续";
pub(super) const STALLED: &str = "连续核对没有新结果，等待新材料后再继续";

fn normalized(s: &str) -> String {
    // Preserve case, units, operators, decimals and word boundaries.
    s.trim()
        .trim_end_matches(['。', '！', '!'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// Only reviewed advances reach this check. At most ten rounds per epoch.
// The current run has no goal_outcome yet.
pub(super) fn assess(
    db: &Connection,
    r: &Run,
    g: &Value,
    answer: &Value,
    next: &str,
) -> Result<Value> {
    let team = &answer["team"];
    let key = normalized(next);
    let matched = |field: &Value| {
        field
            .as_str()
            .is_some_and(|s| !key.is_empty() && normalized(s) == key)
    };
    if matched(&team["issue"]) || matched(&g["task"]) {
        return Ok(json!({"action":"wait","reason":HOLD,"matchedRun":r.id}));
    }
    let after = memory::bound(db, r)?
        .map_or(0, |(_, a)| a)
        .max(channels::boundary(db, &r.item)?);
    let history = rows(
        db,
        "SELECT t.run,gr.signal,json_extract(t.detail,'$.issue') AS issue,
           json_extract(s.detail,'$.task') AS task, json_extract(a.detail,'$.body') AS body,
           json_array_length(t.detail,'$.roadmap.pending') AS pending,
           json_extract(o.detail,'$.progress.action') AS action
         FROM goal_runs gr JOIN events t ON t.run=gr.run AND t.kind='team_round'
         JOIN events s ON s.run=gr.run AND s.kind='goal_signal'
         JOIN events a ON a.run=gr.run AND a.kind='result'
         JOIN events o ON o.run=gr.run AND o.kind='goal_outcome'
         WHERE gr.item=? AND gr.epoch=? AND t.seq>? AND t.actor=?
         ORDER BY t.seq DESC LIMIT 10",
        params![r.item, g["epoch"].as_i64(), after, r.provider],
    )?;
    let mut same = history
        .iter()
        .take_while(|row| row["signal"] == g["signature"]);
    for row in same.clone() {
        if matched(&row["issue"]) || matched(&row["task"]) {
            return Ok(json!({"action":"wait","reason":HOLD,"matchedRun":row["run"]}));
        }
    }
    if let Some(last) = same.next() {
        let pending = team["roadmap"]["pending"].as_array().map_or(0, Vec::len);
        let body = normalized(answer["body"].as_str().unwrap_or_default());
        if !body.is_empty()
            && body == normalized(last["body"].as_str().unwrap_or_default())
            && pending >= last["pending"].as_u64().unwrap_or(0) as usize
        {
            if last["action"] == "refocus" {
                return Ok(json!({"action":"wait","reason":STALLED,"matchedRun":last["run"]}));
            }
            return Ok(
                json!({"action":"refocus","reason":"本轮结果与上轮相同，下轮将核对尚未确认的内容","matchedRun":last["run"]}),
            );
        }
    }
    Ok(Value::Null)
}

// Only link a confirmed replay of the same input. Never forward raw errors.
pub(super) fn failure(db: &Connection, r: &Run) -> Result<Value> {
    let kind: Option<String> = db
        .query_row(
            "SELECT json_extract(detail,'$.reason') FROM events
         WHERE run=? AND kind='delivery' ORDER BY seq DESC LIMIT 1",
            [&r.id],
            |row| row.get(0),
        )
        .optional()?;
    let kind = kind.as_deref().unwrap_or("unknown");
    let previous: Option<i64> = db.query_row(
        "SELECT json_extract(o.detail,'$.failure.count') FROM events s
         JOIN events o ON o.run=json_extract(s.detail,'$.retryOf') AND o.kind='goal_outcome'
         WHERE s.run=? AND s.kind='goal_signal' AND o.item=s.item AND json_extract(o.detail,'$.failure.kind')=?",
        params![r.id,kind],
        |row|row.get(0),
    ).optional()?;
    Ok(json!({"kind":kind,"count":previous.unwrap_or_default()+1}))
}

pub(super) fn strategy(
    db: &Connection,
    id: &str,
    task: &str,
    retry_of: Option<&str>,
) -> Result<Option<&'static str>> {
    if let Some(run) = retry_of {
        let brief: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE item=? AND run=? AND kind='goal_outcome'
            AND json_extract(detail,'$.failure.kind') IN ('timeout','output_limit'))",
            params![id, run],
            |row| row.get(0),
        )?;
        return Ok(brief.then_some("brief"));
    }
    if task.is_empty() {
        return Ok(None);
    }
    let refocus: Option<bool> = db.query_row(
        "SELECT coalesce(json_extract(detail,'$.progress.action')='refocus'
        AND json_extract(detail,'$.task')=?,0) FROM events WHERE item=? AND kind='goal_outcome' ORDER BY seq DESC LIMIT 1",
        params![task,id],
        |row|row.get(0),
    ).optional()?;
    Ok(refocus.unwrap_or_default().then_some("refocus"))
}
