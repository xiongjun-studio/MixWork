//! Local observations only. A clue cannot enqueue work or create a memory.
//! Store line numbers in the sample, never a second copy of its contents.
use super::*;
use std::collections::HashMap;

const LIMIT: usize = 6;
#[derive(PartialEq, Eq, Hash)]
enum Identity<'a> {
    Conflict(String, &'a str, &'a str),
    Pending(&'a str),
    Duplicate(&'a str),
}

fn scan(text: &str) -> HashMap<Identity<'_>, Vec<usize>> {
    let mut found = HashMap::new();
    let mut first = HashMap::new();
    let mut fields = HashMap::new();
    let mut fence = None;
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        let n = index + 1;
        if let Some(end) = fence {
            if line.starts_with(end) {
                fence = None;
            }
            continue;
        }
        fence = ["```", "~~~"].into_iter().find(|f| line.starts_with(f));
        if fence.is_some() || line.is_empty() || line.starts_with('#') || line == "---" {
            fields.clear();
            continue;
        }
        if let Some((key, Some(value))) = memory::fields::labelled_field(line) {
            let key = memory::canonical(key);
            let (other, pos) = *fields.entry(key.clone()).or_insert((value, n));
            if value != other {
                let id = Identity::Conflict(key, other.min(value), other.max(value));
                found.entry(id).or_insert_with(|| vec![pos, n]);
            }
        }
        let task = ["- ", "* ", "+ "]
            .iter()
            .find_map(|p| line.strip_prefix(p))
            .unwrap_or(line);
        if let Some(body) = task
            .trim_start()
            .strip_prefix("[ ]")
            .filter(|s| s.starts_with(char::is_whitespace) && !s.trim().is_empty())
        {
            found
                .entry(Identity::Pending(body.trim()))
                .or_insert_with(|| vec![n]);
        }
        if line.chars().nth(3).is_some() && line.chars().any(char::is_alphanumeric) {
            let pos = *first.entry(line).or_insert(n);
            if pos != n {
                found
                    .entry(Identity::Duplicate(line))
                    .or_insert_with(|| vec![pos, n]);
            }
        }
    }
    found
}

fn priority(item: &Value) -> (u8, bool, i64, i64) {
    let rank = match item["kind"].as_str() {
        Some("conflict") => 0,
        Some("pending") => 1,
        _ => 2,
    };
    (
        rank,
        item["status"] == "ongoing",
        item["source"].as_i64().unwrap_or(0),
        item["lines"][0].as_i64().unwrap_or_default(),
    )
}

fn compare(text: &str, prior: &str) -> Value {
    let mut old = scan(prior);
    let mut items: Vec<_> = scan(text)
        .into_iter()
        .map(|(id, lines)| {
            let status = if old.remove(&id).is_some() {
                "ongoing"
            } else {
                "new"
            };
            let kind = match id {
                Identity::Conflict(..) => "conflict",
                Identity::Pending(..) => "pending",
                Identity::Duplicate(..) => "duplicate",
            };
            json!({"kind":kind,"lines":lines,"status":status})
        })
        .collect();
    let total = items.len();
    items.sort_by_key(|i| (priority(i), i["lines"][1].as_i64()));
    items.truncate(LIMIT);
    json!({"items":items,"total":total,"absent":old.len()})
}

pub(super) fn observe(db: &Connection, id: &str, channel: &Value, text: &str) -> Result<Value> {
    // head is cleared on error, clear, or any change of authorization.
    let previous = db
        .query_row(
            "SELECT e.seq,json_extract(e.detail,'$.sample') FROM goal_channels c JOIN events e
         ON e.item=c.item AND e.seq=c.head AND e.kind='channel_sample'
         WHERE c.item=? AND c.key=? AND c.revision=? AND c.health='ok'
         AND c.enabled=1 AND c.removed=0 AND json_extract(e.detail,'$.revision')=c.revision
         AND json_extract(e.detail,'$.key')=c.key",
            params![id, channel["key"].as_str(), channel["revision"].as_i64()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let mut result = compare(
        text,
        previous.as_ref().map(|p| p.1.as_str()).unwrap_or_default(),
    );
    if let Some((seq, _)) = previous {
        result["previousHead"] = json!(seq);
    }
    Ok(result)
}

// For the planner return only structural hints, indexed by the same ordering
// as goal_signal.channels. Only the local view may expand current quotations.
pub(super) fn current(db: &Connection, id: &str, local: bool) -> Result<Value> {
    let sources = rows(
        db,
        "SELECT c.head,c.label,e.detail FROM goal_channels c JOIN events e
        ON e.item=c.item AND e.seq=c.head AND e.kind='channel_sample'
        WHERE c.item=? AND c.enabled=1 AND c.removed=0 AND c.health='ok'
        AND json_extract(e.detail,'$.revision')=c.revision AND json_extract(e.detail,'$.key')=c.key
        ORDER BY c.rowid",
        [id],
    )?;
    let (mut total, mut absent) = (0, 0);
    let mut items = Vec::new();
    for (idx, source) in sources.iter().enumerate() {
        let event: Value =
            serde_json::from_str(source["detail"].as_str().context("缺少渠道记录")?)?;
        let text = event["sample"].as_str().unwrap_or_default();
        let mut observation = if event["discovery"].is_object() {
            event["discovery"].clone()
        } else {
            // An older app did not record hints. Use the current text alone.
            compare(text, "")
        };
        total += observation["total"].as_u64().unwrap_or_default();
        absent += observation["absent"].as_u64().unwrap_or_default();
        let lines = if local {
            text.lines().collect::<Vec<_>>()
        } else {
            vec![]
        };
        for mut item in observation["items"]
            .take()
            .as_array()
            .into_iter()
            .flatten()
            .cloned()
        {
            item["source"] = json!(idx + 1);
            if local {
                let title = match item["kind"].as_str() {
                    Some("conflict") => "同一字段出现不同值",
                    Some("pending") => "待办尚未勾选",
                    _ => "相同文本重复出现",
                };
                let quotes: Vec<_> = item["lines"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|n| {
                        let line = lines.get(n.as_u64()?.checked_sub(1)? as usize)?.trim();
                        let short = prefix(line, 160);
                        Some(if short.len() < line.len() {
                            format!("{short}…")
                        } else {
                            short.to_owned()
                        })
                    })
                    .collect();
                item["title"] = json!(title);
                item["quotes"] = json!(quotes);
                item["label"] = source["label"].clone();
                item["head"] = source["head"].clone();
            }
            items.push(item);
        }
    }
    items.sort_by_key(priority);
    items.truncate(LIMIT);
    if !local {
        return Ok(Value::Array(items));
    }
    Ok(json!({"items":items,"total":total,"absent":absent}))
}

// Keep private snapshot handles out of serialized prompts. The source order
// comes from the queued signal, never from a later channel listing.
pub(super) fn material(
    db: &Connection,
    r: &Run,
) -> Result<(Vec<crate::team::Snapshot>, Option<Value>)> {
    let mut stmt=db.prepare("SELECT c.seq,c.detail FROM events s,json_each(s.detail,'$.channels') a
        JOIN events c ON c.item=s.item AND c.seq=json_extract(a.value,'$.head') AND c.kind='channel_sample'
        WHERE s.run=? AND s.item=? AND s.kind='goal_signal' ORDER BY a.key")?;
    let mut snapshots = vec![];
    let mut batch = stmt.query(params![r.id, r.item])?;
    let mut observations = Vec::<Value>::new();
    while let Some(row) = batch.next()? {
        let mut e: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
        let Some(Value::String(text)) = e.as_object_mut().and_then(|o| o.remove("sample")) else {
            bail!("本次观察缺少原始材料")
        };
        snapshots.push(crate::team::Snapshot {
            head: row.get(0)?,
            label: e["label"].as_str().unwrap_or_default().to_owned(),
            text,
        });
        observations.push(e);
    }
    if snapshots.is_empty() {
        return Ok((snapshots, None));
    }
    let last: Option<(i64, Option<String>)> = db
        .query_row(
            "SELECT seq,json_extract(detail,'$.assessment') FROM events
         WHERE item=? AND actor=? AND kind='team_round' ORDER BY seq DESC LIMIT 1",
            params![r.item, r.provider],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let mut followup = None;
    if let Some((prior, Some(raw))) = last {
        let assessment: Value = serde_json::from_str(&raw)?;
        for (now, meta) in snapshots.iter().zip(observations) {
            let Some(head) = assessment["head"].as_i64() else {
                break;
            };
            // Only a direct predecessor of this binding can be compared.
            if meta["discovery"]["previousHead"] != head {
                continue;
            }
            let before:Option<String>=db.query_row(
                "SELECT json_extract(detail,'$.sample') FROM events WHERE item=? AND seq=? AND kind='channel_sample'
                 AND json_extract(detail,'$.key')=? AND json_extract(detail,'$.revision')=?",
                params![r.item,head,meta["key"].as_str(),meta["revision"].as_i64()],|row|row.get(0)).optional()?;
            if let Some(present) =
                before.and_then(|old| still_present(&old, &now.text, &assessment))
            {
                followup = Some(
                    json!({"state":if present{"present"}else{"absent"},"label":now.label,"head":now.head,"prior":prior,"kind":assessment["kind"]}),
                );
            }
            break;
        }
    }
    Ok((snapshots, followup))
}

fn still_present(old: &str, current: &str, prior: &Value) -> Option<bool> {
    let kind = prior["kind"].as_str()?;
    if kind == "semantic" {
        let quote = prior["quotes"][0]
            .as_str()
            .filter(|q| !q.trim().is_empty())?;
        return old.contains(quote).then(|| current.contains(quote));
    }
    let lines: Vec<usize> = serde_json::from_value(prior["lines"].clone()).ok()?;
    let (identity, _) = scan(old).into_iter().find(|(id, pos)| {
        let label = match id {
            Identity::Conflict(..) => "conflict",
            Identity::Pending(..) => "pending",
            Identity::Duplicate(..) => "duplicate",
        };
        label == kind && pos == &lines
    })?;
    Some(scan(current).contains_key(&identity))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compare_priorities_uses_the_actual_issue_even_outside_top_six() {
        let initial = "姓名：甲\n姓名：乙";
        let moved = "A:1\nA:2\nA:3\nA:4\nA:5\nA:6\nA:7\n姓名：乙\n姓名：甲";
        let prior = json!({"kind":"conflict","lines":[1,2]});
        assert_eq!(still_present(initial, moved, &prior), Some(true));
        assert_eq!(
            still_present(initial, "姓名：甲\n姓名：丙", &prior),
            Some(false)
        );
        assert_eq!(
            still_present(initial, moved, &json!({"kind":"duplicate","lines":[1,2]})),
            None
        );
        let semantic = json!({"kind":"semantic","quotes":["暂停后仍然发货"]});
        assert_eq!(
            still_present("暂停后仍然发货", "16:00 暂停后仍然发货", &semantic),
            Some(true)
        );
        assert_eq!(
            still_present("暂停后仍然发货", "尚未处理", &semantic),
            Some(false)
        );
        assert_eq!(still_present("无关文本", "暂停后仍然发货", &semantic), None);
    }
    #[test]
    fn scope_and_evidence_are_preserved() {
        let result=compare("字段：甲\n\n字段：乙\n# 夜班\n字段：丙\n字段：丙\n~~~\n- [ ] 示例\n字段：丁\n~~~\n待办已经完成\n- [x] 核对\n- [ ] 核对","另一条材料");
        assert_eq!(result["total"], 2);
        assert_eq!(result["items"][0]["kind"], "pending");
        assert_eq!(result["items"][0]["lines"], json!([13]));
        assert_eq!(result["items"][1]["lines"], json!([5, 6]));
        assert!(!result.to_string().contains("字段"));
    }
    #[test]
    fn compare_distinguishes_line_moves_from_resolved_claims() {
        let prior = "项目: A\n项目: B\n- [ ] 跟进\n正在办理\n正在办理";
        let now = "资料已更新\n- [ ] 跟进\n项目：B\n项目：A";
        let result = compare(now, prior);
        assert_eq!(result["absent"], 1);
        assert_eq!(result["items"][0]["status"], "ongoing");
        assert_eq!(result["items"][0]["lines"], json!([3, 4]));
        assert_eq!(result["items"][1]["status"], "ongoing");
        assert_eq!(
            compare("项目: A\n项目: C", prior)["items"][0]["status"],
            "new"
        );
    }
    #[test]
    fn priority_is_stable_and_counts_extend_beyond_display_limit() {
        let mut input = (1..=12)
            .map(|i| format!("- [ ] 编号 {i}\n"))
            .collect::<String>();
        input.push_str("用户：甲\n用户：乙\n用户：丙\n");
        let a = compare(&input, "");
        assert_eq!(a["total"], 14);
        assert_eq!(a["items"].as_array().unwrap().len(), LIMIT);
        assert_eq!(a["items"][0]["lines"], json!([13, 14]));
        assert_eq!(a, compare(&input, ""));
        assert_eq!(compare("已完成", &input)["absent"], 14);
    }
}
