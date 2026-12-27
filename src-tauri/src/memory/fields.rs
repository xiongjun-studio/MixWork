//! Opt-in tracking of one labelled fact in a conversation or an authorized file.
//! Only the raw input or sample may supply a value. Never inspect assistant prose.
use super::*;
use std::collections::HashSet;

#[derive(Clone, Serialize, Deserialize, Debug)]
pub(super) struct Check {
    pub source: i64,
    pub at: i64,
    pub condition: String,
    pub value: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Candidate {
    pub source: i64,
    pub at: i64,
    pub subject: String,
    pub value: String,
    pub method: String,
    pub channel: Option<String>,
}

struct Evidence {
    at: i64,
    method: String,
    text: String,
}

struct Fields<'a>(Vec<(&'a str, Option<&'a str>)>);

// A valid label with an unusable value must still count for ambiguity.
pub(in crate::store) fn labelled_field(line: &str) -> Option<(&str, Option<&str>)> {
    let line = line.trim();
    let line = line.strip_prefix("- ").unwrap_or(line);
    let (key, value) = line.split_once(['：', ':'])?;
    let (key, value) = (key.trim(), value.trim());
    if key.encode_utf16().count() > 60
        || !key.chars().any(char::is_alphabetic)
        || !key
            .chars()
            .all(|c| c.is_alphanumeric() || " _-（）()".contains(c))
    {
        return None;
    }
    let valid = !value.is_empty()
        && value.encode_utf16().count() <= 800
        && !value.starts_with("//")
        && !value.contains('\0');
    Some((key, valid.then_some(value)))
}

impl<'a> Fields<'a> {
    // Preserve order for the UI. Even two identical definitions are ambiguous.
    fn parse(text: &'a str) -> Self {
        let mut entries: Vec<(&str, Option<&str>)> = Vec::new();
        let mut positions = HashMap::<String, usize>::new();
        for line in text.lines() {
            let Some((key, value)) = labelled_field(line) else {
                continue;
            };
            let name = canonical(key);
            if let Some(&i) = positions.get(&name) {
                entries[i].1 = None;
                continue;
            }
            positions.insert(name, entries.len());
            entries.push((key, value));
        }
        Self(entries)
    }

    fn get(&self, key: &str) -> Option<Option<&str>> {
        let key = canonical(key);
        self.0
            .iter()
            .find(|(k, _)| canonical(k) == key)
            .map(|(_, v)| *v)
    }
}

pub(super) fn latest(db: &Connection, id: &str, key: i64) -> Result<Option<Check>> {
    let row: Option<String> = db
        .query_row(
            "SELECT detail FROM events WHERE item=? AND kind='memory_check'
         AND json_extract(detail,'$.key')=? ORDER BY seq DESC LIMIT 1",
            params![id, key],
            |row| row.get(0),
        )
        .optional()?;
    row.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
}

pub(in crate::store) fn authorized(db: &Connection, id: &str, at: i64) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM goals WHERE item=? AND source='file'
        AND expires>? AND state NOT IN ('done','expired','stopped'))",
        params![id, at],
        |r| r.get(0),
    )?)
}

fn evidence(db: &Connection, id: &str, source: i64) -> Result<Option<Evidence>> {
    let row: Option<(String, String, i64)> = db
        .query_row(
            "SELECT e.kind,e.detail,e.at FROM events e LEFT JOIN runs r ON r.id=e.run
        WHERE e.item=? AND e.seq=? AND (e.kind IN ('memory_sample','channel_sample') OR
          (e.kind IN ('input','goal_signal') AND r.status='done'))",
            params![id, source],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((kind, raw, at)) = row else {
        return Ok(None);
    };
    let data: Value = serde_json::from_str(&raw)?;
    let (method, field) = if kind == "input" {
        ("input", "text")
    } else if kind == "channel_sample" {
        if !channels::permitted(db, id, source, now()?)? || data["operation"] != "snapshot" {
            return Ok(None);
        }
        ("goal_signal", "sample")
    } else {
        if data["source"] != "file" || !authorized(db, id, now()?)? {
            return Ok(None);
        }
        ("goal_signal", "sample")
    };
    Ok(Some(Evidence {
        at,
        method: method.into(),
        text: data[field].as_str().context("缺少原始材料")?.to_owned(),
    }))
}

pub(super) fn tracking_source(
    db: &Connection,
    id: &str,
    seq: i64,
) -> Result<(String, i64, Vec<String>)> {
    let raw = evidence(db, id, seq)?.context("原文不可用")?;
    Ok((raw.method, raw.at, vec![raw.text]))
}

// Only one current file snapshot. Do not offer an older field just because it
// disappeared, was duplicated or couldn't be read on the latest observation.
pub(super) fn discover(
    db: &Connection,
    id: &str,
    records: &[Record],
    limit: i64,
) -> Result<Vec<Candidate>> {
    let mut seen: HashSet<_> = records
        .iter()
        .filter(|r| !matches!(r.status.as_str(), "stopped" | "replaced"))
        .map(|r| canonical(&r.subject))
        .collect();
    let mut out = Vec::new();
    let sql = "SELECT seq,kind FROM events WHERE item=? AND kind IN
       ('input','goal_signal','memory_sample','goal_unavailable') ORDER BY seq DESC LIMIT ?";
    let dynamic = channels::config_seq(db, id)? > 0;
    let entries = if dynamic {
        rows(db,"SELECT head AS seq,'channel_sample' AS kind,label FROM goal_channels WHERE item=? AND enabled=1
            AND removed=0 AND health='ok' AND head IS NOT NULL ORDER BY head DESC",[id])?
    } else {
        rows(db, sql, params![id, limit])?
    };
    let mut duplicates = HashSet::new();
    for row in entries {
        let file = !dynamic && row["kind"] != "input";
        let source = row["seq"].as_i64().context("缺少材料编号")?;
        if file && row["kind"] == "goal_signal" {
            let current: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM goals g JOIN events e ON g.item=e.item
                WHERE g.item=? AND e.seq=? AND g.signature=json_extract(e.detail,'$.signal'))",
                params![id, source],
                |r| r.get(0),
            )?;
            if !current {
                break;
            }
        }
        if let Some(raw) = evidence(db, id, source)? {
            for (subject, value) in Fields::parse(&raw.text).0 {
                if !seen.insert(canonical(subject)) {
                    if dynamic {
                        duplicates.insert(canonical(subject));
                    }
                    continue;
                }
                let Some(value) = value else { continue };
                let prior:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE item=? AND kind='memory_change'
                   AND json_extract(detail,'$.record.source')=? AND json_extract(detail,'$.record.subject')=?)",
                   params![id,source,subject],|r|r.get(0))?;
                if prior {
                    continue;
                }
                out.push(Candidate {
                    source,
                    at: raw.at,
                    subject: subject.into(),
                    value: value.into(),
                    method: raw.method.clone(),
                    channel: row["label"].as_str().map(str::to_owned),
                });
                if !dynamic && out.len() == 12 {
                    return Ok(out);
                }
            }
        }
        if file {
            break;
        }
    }
    out.retain(|c| !duplicates.contains(&canonical(&c.subject)));
    out.truncate(12);
    Ok(out)
}

pub(super) fn can_replace(db: &Connection, id: &str, rec: &Record) -> Result<bool> {
    let Some(check) = &rec.check else {
        return Ok(false);
    };
    if rec.status != "stale" || check.value.is_none() {
        return Ok(false);
    }
    if rec.method == "goal_signal"
        && (!channels::permitted(db, id, rec.source, now()?)?
            || channels::origin(db, id, rec.source)? != channels::origin(db, id, check.source)?)
    {
        return Ok(false);
    }
    let Some(raw) = evidence(db, id, check.source)? else {
        return Ok(false);
    };
    Ok(raw.method == rec.method
        && Fields::parse(&raw.text).get(&rec.subject) == Some(check.value.as_deref()))
}

fn difference(rec: &Record, fields: Option<&Fields<'_>>) -> Option<(&'static str, Option<String>)> {
    let (condition, value) = match fields.map(|f| f.get(&rec.subject)) {
        None => ("unavailable", None),
        Some(None) if rec.method == "input" => return None, // an unrelated message is not a deletion
        Some(None) => ("missing", None),
        Some(Some(None)) => ("ambiguous", None),
        Some(Some(Some(v))) if v == rec.value && rec.check.is_none() => return None,
        Some(Some(Some(v))) if v == rec.value => ("returned", Some(v.to_owned())),
        Some(Some(Some(v))) => ("changed", Some(v.to_owned())),
    };
    Some((condition, value))
}

// Hold contradicted facts before dispatch. A failed or cancelled user message
// must not become a lasting source, so its check is committed only on success.
pub(super) fn pending(db: &Connection, id: &str, records: &mut [Record]) -> Result<()> {
    if !records.iter().any(|r| r.tracked && r.method == "input") {
        return Ok(());
    }
    let pending: Option<(i64, String)> = db
        .query_row(
            "SELECT e.seq,r.input FROM runs r JOIN events e ON e.run=r.id AND e.kind='input'
        WHERE r.item=? AND r.status='running' LIMIT 1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((source, text)) = pending {
        let input = Fields::parse(&text);
        for record in records
            .iter_mut()
            .filter(|r| r.tracked && r.method == "input")
        {
            if let Some((condition, value)) = difference(record, Some(&input)) {
                record.check = Some(Check {
                    source,
                    at: 0,
                    condition: condition.into(),
                    value,
                });
                if record.status == "active" {
                    record.status = "stale".into()
                }
            }
        }
    }
    Ok(())
}

pub(in crate::store) fn channel_observation(
    tx: &Transaction<'_>,
    id: &str,
    source: i64,
    text: Option<&str>,
) -> Result<()> {
    observe(tx, id, "goal_signal", source, text)
}

pub(in crate::store) fn observe(
    tx: &Transaction<'_>,
    id: &str,
    method: &str,
    source: i64,
    text: Option<&str>,
) -> Result<()> {
    if revision(tx, id)? == 0 {
        return Ok(());
    }
    let fields = text.map(Fields::parse);
    for r in records(tx, id, now()?, false)?
        .iter()
        .filter(|r| r.tracked && r.method == method)
    {
        if method == "goal_signal"
            && channels::origin(tx, id, r.source)? != channels::origin(tx, id, source)?
        {
            continue;
        }
        let Some((condition, value)) = difference(r, fields.as_ref()) else {
            continue;
        };
        if let Some(previous) = &r.check {
            if previous.condition == condition
                && previous.value == value
                && (value.is_none() || evidence(tx, id, previous.source)?.is_some())
            {
                continue;
            }
        }
        let label = match condition {
            "missing" => "原文已移除该字段",
            "ambiguous" => "字段重复、为空或过长",
            "unavailable" => "无法读取来源",
            "returned" => "原值再次出现，仍需确认",
            _ => "发现不同的值",
        };
        let summary = format!("{} · {} · 来源 #{}", r.subject, label, source);
        append(
            tx,
            id,
            None,
            "运行层",
            "memory_check",
            "复查记忆来源",
            &json!({"key":r.key,"source":source,"condition":condition,"at":now()?,"value":value,"summary":summary}),
        )?;
    }
    Ok(())
}

// The scheduler sometimes detects a real file change but correctly deduplicates
// the model run. Keep the observation for review, without spending another call.
pub(in crate::store) fn idle_sample(
    tx: &Transaction<'_>,
    id: &str,
    material: &str,
    changed: bool,
) -> Result<()> {
    if revision(tx, id)? == 0 {
        return Ok(());
    }
    let tracked: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_index m JOIN events e ON e.seq=m.current
        WHERE m.item=? AND m.terminal='' AND json_extract(e.detail,'$.record.tracked')=1)",
        [id],
        |r| r.get(0),
    )?;
    if !tracked {
        return Ok(());
    }
    // A cancelled or failed run was never an eligible source. A subsequent
    // successful local observation may supply a new, reviewable sample.
    let recovering: bool = tx.query_row(
        "SELECT e.kind='goal_unavailable' OR (e.kind='goal_signal' AND r.status!='done')
         FROM events e LEFT JOIN runs r ON e.run=r.id WHERE e.item=? AND e.kind IN
         ('goal_unavailable','memory_sample','goal_signal') ORDER BY e.seq DESC LIMIT 1",
        [id],
        |r| r.get(0),
    )?;
    if changed || recovering {
        append(
            tx,
            id,
            None,
            "运行层",
            "memory_sample",
            "记录文件复查原文",
            &json!({"sample":material,"source":"file"}),
        )?;
        observe(
            tx,
            id,
            "goal_signal",
            tx.last_insert_rowid(),
            Some(material),
        )?;
    }
    Ok(())
}
