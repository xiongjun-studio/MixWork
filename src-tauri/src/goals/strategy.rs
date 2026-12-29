//! One intervention at a time for recurring review or team inefficiencies. Never
//! schedule work, infer new permissions, or train on the text of old reviews.
use super::*;
use crate::team::{staffing, ReviewTrial};

// At most ten attempts per authorization. Share the dashboard's observations,
// but never use its time window or mix results across goals. New readings are
// useful test cases. Changes to the authorized sources reset the experiment.
pub(in crate::store) fn choose(
    db: &Connection,
    r: &Run,
    goal: &Value,
    memory_after: i64,
    team_after: i64,
) -> Result<(Option<ReviewTrial>, Option<staffing::Advice>)> {
    if goal["used"].as_i64().unwrap_or_default() < 3 {
        return Ok((None, None));
    }
    let after = memory_after.max(channels::config_seq(db, &r.item)?);
    let history = rows(db, &format!(
        "SELECT o.seq, gr.signal,s.seq AS inputSeq, u.detail AS teamTrial,
         json_extract(b.detail,'$.reports') AS reports,json_extract(b.detail,'$.owner') AS owner,
         json_extract(b.detail,'$.organization.reserve') AS reserve,
         json_array_length(b.detail,'$.organization.signals') AS risk, json_extract(o.detail,'$.state') AS state,
         json_extract(o.detail,'$.adaptation.action') AS action, t.detail AS trial,
         (SELECT json_extract(detail,'$.kind') FROM events WHERE run=r.id AND kind='repair_start') AS correction,
         {}
         FROM goal_runs gr JOIN runs r ON gr.run=r.id
         JOIN events s ON s.run=r.id AND s.kind='goal_signal'
         LEFT JOIN events o ON o.run=r.id AND o.kind='goal_outcome'
         LEFT JOIN events b ON b.run=r.id AND b.kind='team_round' AND b.actor=r.provider
         LEFT JOIN events u ON u.run=r.id AND u.kind='team_trial'
         LEFT JOIN events t ON t.run=r.id AND t.kind='review_trial'
         WHERE gr.item=? AND gr.epoch=? AND r.provider=? AND r.id<>? AND s.seq>?
         ORDER BY s.seq DESC LIMIT 10",
        goal_metrics::OBSERVATIONS
    ), params![r.item,goal["epoch"].as_i64(),r.provider,r.id,after])?;
    if let Some(review) = decide(&history, goal) {
        return Ok((Some(review), None));
    }
    let decision: i64 = db.query_row(
        "SELECT coalesce(max(seq),0) FROM events WHERE item=? AND kind='decision'",
        [&r.item],
        |r| r.get(0),
    )?;
    let count = history
        .iter()
        .take_while(|r| {
            r["inputSeq"]
                .as_i64()
                .is_some_and(|s| s > team_after.max(decision))
        })
        .count();
    Ok((None, staffing::suggest(&history[..count], goal)))
}

fn decide(history: &[Value], goal: &Value) -> Option<ReviewTrial> {
    let fresh = history.iter().all(|row| row["signal"] != goal["signature"]);
    // Only the latest intervention can authorize continued use. Cancellation
    // or an unknown outcome leaves no such authorization.
    if let Some(last) = history.iter().find(|row| !row["trial"].is_null()) {
        let mut plan: ReviewTrial = serde_json::from_str(last["trial"].as_str()?).ok()?;
        match (last["action"].as_str()?, plan.passed.len()) {
            ("observe", 0) if fresh => plan.passed.push(last["seq"].as_i64()?),
            ("retain", 1) => plan.passed.push(last["seq"].as_i64()?),
            ("keep", 2) => (),
            _ => return None,
        }
        return Some(plan);
    }

    // Only start when the current authorization can accommodate two
    // ordinary rounds on distinct inputs.
    let [newer, older, ..] = history else {
        return None;
    };
    let corrected = |row: &Value| {
        row["reviewed"] == 1
            && row["repaired"] == 1
            && row["repeated"] == 0
            && row["state"] == "active"
            && row["correction"] == "review_format"
            && row["calls"].as_i64().is_some_and(|n| n >= 3)
    };
    if !fresh
        || goal["used"] == goal["budget"]
        || newer["signal"] == older["signal"]
        || !corrected(older)
        || !corrected(newer)
    {
        return None;
    }
    Some(ReviewTrial {
        baseline: [older["seq"].as_i64()?, newer["seq"].as_i64()?],
        baseline_calls: [older["calls"].as_i64()?, newer["calls"].as_i64()?],
        passed: Vec::new(),
    })
}

pub(super) fn evaluate(
    tx: &Transaction<'_>,
    r: &Run,
    state: &str,
    progress: &Value,
    team: Option<&Value>,
) -> Result<Value> {
    let trial: Option<(i64, String, String)> = tx
        .query_row(
            "SELECT seq,detail,kind FROM events WHERE run=? AND kind IN ('review_trial','team_trial')",
            [&r.id],
            |row| Ok((row.get(0)?, row.get(1)?,row.get(2)?)),
        )
        .optional()?;
    let Some((seq, raw, kind)) = trial else {
        return Ok(Value::Null);
    };
    let (calls, repair, committed, input_seq): (i64, bool, bool, i64) = tx.query_row(
        "SELECT (SELECT count(*) FROM events WHERE run=?1 AND kind='team_step'),
         EXISTS(SELECT 1 FROM events WHERE run=?1 AND kind='repair_start'),
         EXISTS(SELECT 1 FROM events WHERE run=?1 AND kind='team_round' AND actor=?2),
         (SELECT seq FROM events WHERE run=?1 AND kind='goal_signal')",
        params![r.id, r.provider],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let reason = if !matches!(state, "active" | "done" | "spent")
        || !committed
        || !team.is_some_and(|v| v["check"]["accept"] == true)
        || calls < 2
    {
        Some("本轮没有可确认的复核结果")
    } else if repair {
        Some("本轮仍需自动修正")
    } else if matches!(progress["action"].as_str(), Some("refocus" | "wait")) {
        Some("本轮出现重复核对")
    } else {
        None
    };
    if kind == "team_trial" {
        return Ok(staffing::outcome(
            &raw,
            seq,
            team.unwrap_or(&Value::Null),
            input_seq,
            calls,
            reason,
            state == "active",
        )
        .unwrap_or_default());
    }
    let Ok(plan) = serde_json::from_str::<ReviewTrial>(&raw) else {
        return Ok(Value::Null);
    };
    let reason = reason.or_else(|| {
        plan.baseline_calls
            .iter()
            .any(|&before| calls >= before)
            .then_some("本轮调用次数没有减少")
    });
    let (action, message) = match (plan.passed.len(), reason) {
        (2, Some(why)) => ("rollback", format!("{why}，已恢复原复核提示")),
        (_, Some(why)) => ("discard", format!("{why}，停止试用精简复核提示")),
        (0, None) if state != "active" => {
            ("observe", "精简复核提示首次通过，样本不足，未保留".into())
        }
        (0, None) => (
            "observe",
            "首次试用精简复核提示，一次通过，待新材料验证".into(),
        ),
        (1, None) => ("retain", "两批新材料都一次通过，已保留精简复核提示".into()),
        _ => ("keep", "沿用精简复核提示，一次通过".into()),
    };
    Ok(
        json!({"trial":seq,"action":action,"message":message,"calls":calls,"baselineCalls":plan.baseline_calls}),
    )
}
