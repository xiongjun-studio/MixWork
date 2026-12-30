//! Read-only projection. Execution and the library both start from the last
//! committed team for an item/provider, including subsequent withdrawals.
use super::*;

// An indexed, read-only projection of committed method codes. No donor
// rows, names, identifiers, paths, labels or training hashes cross this API.
pub(super) fn pair_recipes(
    db: &Connection,
    r: &Run,
    at: i64,
) -> Result<Vec<crate::team::PairRecipe>> {
    const AGE: i64 = 30 * 24 * 60 * 60 * 1000;
    let mut stmt = db.prepare(
        "WITH recent AS MATERIALIZED (
            SELECT i.id FROM items i JOIN goals g ON g.item=i.id
            WHERE i.id<>?1 AND i.archived=0 AND g.provider=?2
              AND g.state IN ('active','done','spent')
            ORDER BY i.updated DESC LIMIT 32
        )
        SELECT DISTINCT json_extract(t.detail,'$.reconciliation.recipe')
        FROM recent d JOIN events t ON t.seq=(
           SELECT seq FROM events WHERE item=d.id AND actor=?2 AND kind='team_round'
           ORDER BY seq DESC LIMIT 1)
        JOIN runs x ON x.id=t.run AND x.item=d.id AND x.provider=?2 AND x.status='done'
        WHERE t.at>?3 AND t.at<=?4
          AND json_type(t.detail,'$.reconciliation.recipe')='text'
          AND json_extract(t.detail,'$.check.accept')=1
          AND json_extract(t.detail,'$.library.pairing.borrowed')=0
          AND json_extract(t.detail,'$.library.pairing.stopped')=0
          AND json_array_length(t.detail,'$.library.pairing.training')=3
          AND NOT EXISTS(SELECT 1 FROM events n WHERE n.item=d.id AND n.seq>t.seq
            AND n.kind IN ('decision','channel_change','channel_error','channel_sample',
                           'goal_control','memory_change','skill_stop'))",
    )?;
    let codes = stmt.query_map(params![r.item, r.provider, at - AGE, at], |row| {
        row.get::<_, String>(0)
    })?;
    let mut recipes = Vec::new();
    for code in codes {
        if let Ok(recipe) = serde_json::from_value(Value::String(code?)) {
            recipes.push(recipe);
        }
    }
    Ok(recipes)
}

fn boundary(db: &Connection, id: &str) -> Result<(Option<i64>, Option<i64>)> {
    let channel = channels::boundary(db, id)?;
    let (after, next) = memory::current_boundary(db, id)?;
    Ok((after.map(|m| m.max(channel)), next))
}

fn decision(db: &Connection, id: &str, after: i64) -> Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce(max(seq),0) FROM events WHERE item=? AND kind='decision' AND seq>?",
        params![id, after],
        |row| row.get(0),
    )?)
}

pub(super) fn current(db: &Connection, id: &str, provider: &str) -> Result<(i64, Value, i64)> {
    let after = boundary(db, id)?.0.context("依据已变化，请刷新后再试")?;
    let (revision, team) = previous_team(db, id, provider, after)?.context("没有可停用的技能")?;
    Ok((revision, team, decision(db, id, after)?))
}

// The conversation already has the events, including any later skill_stop.
// Return only current origin IDs so it can filter the existing rule cards.
pub(super) fn shelf(db: &Connection, id: &str, events: &[Value]) -> Result<Vec<i64>> {
    let mut origins = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut context = None;
    for e in events.iter().rev().take_while(|e| e["kind"] != "decision") {
        if e["kind"] != "team_round"
            || !seen.insert(e["actor"].as_str())
            || (e["detail"]["library"]["entries"]
                .as_array()
                .is_none_or(|a| a.is_empty())
                && !e["detail"]["library"]["pairing"].is_object())
        {
            continue;
        }
        let (after, decision) = if let Some(pair) = context {
            pair
        } else {
            let Some(after) = boundary(db, id)?.0 else {
                break;
            };
            let pair = (after, decision(db, id, after)?);
            context = Some(pair);
            pair
        };
        if e["seq"].as_i64().unwrap_or_default() <= after {
            break;
        }
        for s in crate::team::current_skills(&e["detail"], decision)? {
            if let Some(origin) = s["origin"].as_i64() {
                origins.push(origin)
            }
        }
    }
    Ok(origins)
}

fn summary(db: &Connection, id: &str, provider: &str, seq: i64, decision: i64) -> Result<Value> {
    let (revision, team) = previous_team(db, id, provider, seq - 1)?.context("缺少协作记录")?;
    let roster = team["roster"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let used = team["reports"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|r| r["task"]["key"] == m["key"])
                .unwrap_or(&Value::Null);
            json!({"key":m["key"],"focus":m["focus"],"status":m["status"],"reason":m["reason"],
                "skill":used["task"]["skill"],"tool":used["task"]["tool"],"evidence":used["evidence"],
                "adjustment":if used["selection"]["changed"]==true { &used["selection"]["reason"] } else { &Value::Null }})
        })
        .collect::<Vec<_>>();
    let skills = crate::team::current_skills(&team, decision)?;
    let references = team["assessment"]["lookup"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["via"] == "reference")
        .count();
    let display_round = team.get("goalRound").unwrap_or(&team["round"]);
    let change = if revision > seq {
        let name: String = db.query_row(
            "SELECT json_extract(detail,'$.name') FROM events WHERE seq=?",
            [revision],
            |row| row.get(0),
        )?;
        json!({"action":"stopped","name":name})
    } else if team["library"]["decision"]
        .as_i64()
        .is_some_and(|d| d != decision)
        && (team["library"]["entries"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
            || team["library"]["pairing"]["stopped"] == false)
    {
        json!({"action":"expired","reason":"人工裁决已更新，停止沿用旧技能"})
    } else if let Some(e) = team["skillEvents"].as_array().and_then(|v| v.last()) {
        json!({"action":e["action"],"name":e["name"],"reason":e["reason"]})
    } else {
        Value::Null
    };
    Ok(
        json!({"actor":provider,"seq":seq,"revision":revision,"round":display_round,
        "roster":roster,"skills":skills,"change":change,"references":references,
        "reserve":if team["organization"]["activated"]==true{&Value::Null}else{&team["organization"]["reserve"]}}),
    )
}

impl Store {
    pub fn abilities(&mut self, id: Option<&str>, offset: usize) -> Result<Value> {
        const PAGE: usize = 12;
        let tx = self.db.transaction()?;
        let mut scopes=rows(&tx,"SELECT i.id,i.title,i.state,i.archived,g.state AS goalState
          FROM items i LEFT JOIN goals g ON g.item=i.id
          WHERE i.channel!='skill_demo' AND i.id!='system-reliability' AND
          (i.id=?1 OR (?1 IS NULL AND i.archived=0 AND (g.item IS NOT NULL OR EXISTS(
            SELECT 1 FROM events e WHERE e.item=i.id AND e.kind='team_round' AND e.actor NOT IN ('preview','test-local')))))
          ORDER BY i.updated DESC,i.rowid DESC LIMIT ?2 OFFSET ?3",params![id,(PAGE+1) as i64,i64::try_from(offset)?])?;
        let more = scopes.len() > PAGE;
        scopes.truncate(PAGE);
        for scope in &mut scopes {
            let id = scope["id"].as_str().context("缺少事项编号")?;
            let tools = rows(
                &tx,
                "SELECT label,kind,enabled,revision,health,head FROM goal_channels
                WHERE item=? AND removed=0 ORDER BY rowid",
                [id],
            )?;
            let (after, next) = boundary(&tx, id)?;
            let mut teams = Vec::new();
            let latest = rows(
                &tx,
                "SELECT actor,max(seq) AS seq FROM events WHERE item=? AND kind='team_round'
                AND actor NOT IN ('preview','test-local') GROUP BY actor ORDER BY seq DESC",
                [id],
            )?;
            if let Some(after) = after {
                let decision = decision(&tx, id, after)?;
                for row in &latest {
                    let seq = row["seq"].as_i64().context("缺少协作记录编号")?;
                    if seq > after {
                        teams.push(summary(
                            &tx,
                            id,
                            row["actor"].as_str().context("缺少服务")?,
                            seq,
                            decision,
                        )?);
                    }
                }
            }
            if teams.is_empty() && !latest.is_empty() {
                scope["previous"] = latest[0]["seq"].clone();
            }
            scope["next"] = json!(next);
            scope["teams"] = json!(teams);
            scope["sources"] = json!(tools);
        }
        tx.commit()?;
        Ok(
            json!({"scopes":scopes,"more":more,"pageSize":PAGE,"tools":crate::team::TOOLS,"methods":crate::team::METHODS}),
        )
    }
}
