//! Read-only measures over the journal. The scheduler shares per-round facts
//! with the retrospective report, never its window, cache or aggregate rates.
use super::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};

const DAY: i64 = 86_400_000;
const EXAMPLES: usize = 4;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Counts {
    goals: usize,
    completed: usize,
    rounds: usize,
    advanced: usize,
    pending: usize,
    waiting: usize,
    decisions: usize,
    interrupted: usize,
    repeated: usize,
    calls: usize,
    interrupted_calls: usize,
    repeated_calls: usize,
    assisted: usize,
    repairs: usize,
    repaired: usize,
}

#[derive(Default, Serialize)]
struct Adjustments {
    trials: usize,
    retained: usize,
    discarded: usize,
    rolled_back: usize,
}

#[derive(Default, Serialize)]
struct Autonomy {
    independent: usize,
    answers: usize,
    notes: usize,
    retries: usize,
    reused: usize,
}

#[derive(Default)]
struct Period {
    autonomy: Autonomy,
    adjustments: Adjustments,
    team_adjustments: Adjustments,
    counts: Counts,
    goals: HashSet<String>,
    completed: HashSet<String>,
    assisted: HashSet<String>,
    // Descending order lets us match a released task to the next committed
    // review. A failed attempt followed by a successful retry counts once.
    following: HashMap<String, (String, String)>,
    examples: HashMap<&'static str, Vec<Value>>,
}

struct Evidence<'a> {
    item: &'a str,
    title: &'a str,
    at: i64,
    seq: i64,
}

impl Period {
    fn example(&mut self, metric: &'static str, e: &Evidence<'_>, label: &str) {
        let list = self.examples.entry(metric).or_default();
        if list.len() < EXAMPLES {
            list.push(json!({"item":e.item,"title":e.title,"at":e.at,"seq":e.seq,"label":label}));
        }
    }

    fn observe(&mut self, row: &Row<'_>) -> Result<()> {
        let item: String = row.get("item")?;
        let title: String = row.get("title")?;
        let e = Evidence {
            item: &item,
            title: &title,
            at: row.get("ended")?,
            seq: row.get("seq")?,
        };
        let signal: String = row.get("signal")?;
        let issue: String = row.get("issue")?;
        let calls = usize::try_from(row.get::<_, i64>("calls")?)?;
        let reviewed: bool = row.get("reviewed")?;
        let state: String = row.get("state")?;
        let outcome: String = row.get("outcome")?;
        let task: String = row.get("task")?;
        let repeat: bool = row.get("repeated")?;
        let repair: Option<i64> = row.get("repair")?;
        let stats = if row.get::<_, bool>("team_adjustment")? {
            &mut self.team_adjustments
        } else {
            &mut self.adjustments
        };
        match row.get::<_, Option<String>>("adjustment")?.as_deref() {
            Some("observe") => stats.trials += 1,
            Some("retain") => {
                stats.trials += 1;
                stats.retained += 1;
            }
            Some("discard") => {
                stats.trials += 1;
                stats.discarded += 1;
            }
            Some("rollback") => stats.rolled_back += 1,
            _ => {}
        }
        self.counts.rounds += 1;
        self.counts.calls += calls;
        let latest = self.goals.insert(item.clone());
        if let Some(seq) = repair {
            self.counts.repairs += 1;
            let success = reviewed && row.get::<_, bool>("repaired")?;
            self.counts.repaired += usize::from(success);
            self.example(
                "repairs",
                &Evidence { seq, ..e },
                if success {
                    "修正后通过"
                } else {
                    "修正未通过"
                },
            );
        }
        let complete = reviewed && state == "done" && outcome == "complete";
        if reviewed
            && matches!(state.as_str(), "active" | "spent")
            && outcome == "wait"
            && row.get::<_, bool>("reused")?
        {
            self.autonomy.reused += 1;
            self.example("autonomy", &e, "沿用接入裁决");
        }
        let released = reviewed
            && matches!(state.as_str(), "active" | "spent")
            && outcome == "advance"
            && !task.is_empty();
        let followed = released
            && self
                .following
                .get(&item)
                .is_some_and(|(s, i)| *s == signal && *i == goals::task_id(&task));
        let label = if !reviewed {
            self.counts.interrupted += 1;
            self.counts.interrupted_calls += calls;
            if calls > 0 {
                self.example("calls", &e, &format!("中断 · {calls} 次尝试"));
            }
            "分析中断"
        } else if repeat {
            self.counts.repeated += 1;
            self.counts.repeated_calls += calls;
            if calls > 0 {
                self.example("calls", &e, &format!("重复核对 · {calls} 次尝试"));
            }
            "重复核对"
        } else if state == "decision" {
            self.counts.decisions += 1;
            "需裁决"
        } else if complete {
            self.counts.advanced += 1;
            if self.completed.insert(item.clone()) {
                let helped = row.get::<_, bool>("helped")?;
                self.autonomy.independent += usize::from(!helped);
                self.example(
                    "autonomy",
                    &e,
                    if helped {
                        "人工参与后达成"
                    } else {
                        "自主达成"
                    },
                );
            }
            "复核完成目标"
        } else if followed {
            self.counts.advanced += 1;
            "下一步已核对"
        } else if released {
            self.counts.pending += 1;
            "下一步待验证"
        } else {
            self.counts.waiting += 1;
            "等待新材料"
        };
        if latest {
            self.example("goals", &e, label);
        }
        self.example("progress", &e, label);
        if reviewed {
            if repeat || state == "decision" {
                self.following.remove(&item);
            } else {
                // Explicit retry IDs wrap exactly the same task digest.
                let key = issue.rsplit(':').next().unwrap_or_default().to_owned();
                self.following.insert(item, (signal, key));
            }
        }
        Ok(())
    }

    fn intervention(&mut self, row: &Row<'_>) -> Result<()> {
        let item: String = row.get("item")?;
        if !self.goals.contains(&item) {
            return Ok(());
        }
        let kind: String = row.get("kind")?;
        match kind.as_str() {
            "decision" => self.autonomy.answers += 1,
            "goal_note" => self.autonomy.notes += 1,
            _ => self.autonomy.retries += 1,
        }
        if self.assisted.insert(item.clone()) {
            let title: String = row.get("title")?;
            let e = Evidence {
                item: &item,
                title: &title,
                at: row.get("at")?,
                seq: row.get("seq")?,
            };
            self.example(
                "people",
                &e,
                match kind.as_str() {
                    "decision" => "人工裁决",
                    "goal_note" => "补充材料",
                    _ => "确认重试",
                },
            );
        }
        Ok(())
    }
    fn finish(mut self) -> Counts {
        self.counts.goals = self.goals.len();
        self.counts.completed = self.completed.len();
        self.counts.assisted = self.assisted.len();
        self.counts
    }
}

// Range scans use ended_runs and goal_actions. The indexed step count does
// not fetch prompts. No file contents, replies or decision text leave SQLite.
pub(super) const OBSERVATIONS: &str = "
    coalesce(json_extract(o.detail,'$.progress.action') IN ('refocus','wait'),0) AS repeated,
    (SELECT count(*) FROM events WHERE run=r.id AND kind='team_step') AS calls,
    (r.status='done' AND coalesce(json_extract(o.detail,'$.review.accept'),0)=1
        AND EXISTS(SELECT 1 FROM events WHERE run=r.id AND kind='team_round' AND actor=r.provider)) AS reviewed,
    (SELECT seq FROM events WHERE run=r.id AND kind='repair_start' LIMIT 1) AS repair,
    EXISTS(SELECT 1 FROM events WHERE run=r.id AND kind='repair_done') AS repaired
";

fn rounds() -> String {
    format!("
SELECT r.item,i.title,r.ended,gr.signal,gr.issue,coalesce(o.seq,f.seq) AS seq,
    coalesce(json_extract(o.detail,'$.state'),'') AS state,
    coalesce(json_extract(o.detail,'$.review.outcome'),'') AS outcome,
    coalesce(json_extract(o.detail,'$.task'),'') AS task,
    json_extract(o.detail,'$.adaptation.action') AS adjustment,
    coalesce(json_extract(o.detail,'$.adaptation.kind')='team',0) AS team_adjustment,
    coalesce(json_type(o.detail,'$.reusedDecision')='integer',0) AS reused,
    CASE WHEN json_extract(o.detail,'$.state')='done' THEN EXISTS(
        SELECT 1 FROM events h WHERE h.item=r.item AND h.seq<o.seq AND h.actor='我'
        AND (h.kind IN ('decision','goal_control','channel_change','memory_change','skill_stop')
            OR (h.kind='goal_note' AND json_type(h.detail,'$.attachments') IS NULL))
    ) ELSE 0 END AS helped,
    {OBSERVATIONS}
FROM runs r INDEXED BY ended_runs JOIN goal_runs gr ON gr.run=r.id AND gr.item=r.item JOIN items i ON i.id=r.item
LEFT JOIN events o ON o.run=r.id AND o.kind='goal_outcome'
LEFT JOIN events f ON f.run=r.id AND f.kind='failed'
WHERE r.ended>?1 AND r.ended<=?2 AND r.status IN ('done','failed') AND r.provider<>'preview'
ORDER BY r.ended DESC, r.rowid DESC")
}

const ACTIONS: &str = "
SELECT a.item,i.title,a.at,a.seq,a.kind FROM events a INDEXED BY goal_actions JOIN items i ON i.id=a.item
WHERE a.at>?1 AND a.at<=?2 AND a.kind IN ('goal_note','decision','goal_control')
AND i.channel='goal' AND a.actor='我' AND (
    a.kind='decision' OR (a.kind='goal_note' AND json_type(a.detail,'$.attachments') IS NULL)
    OR (a.kind='goal_control' AND json_extract(a.detail,'$.retry')=1))
ORDER BY a.at DESC,a.seq DESC";

// Only keep the last bounded report. During live CLI updates the watch page
// refreshes on each event, even when no counted round has ended.
pub(super) struct Cache {
    days: i64,
    since: i64,
    until: i64,
    head: i64,
    report: Value,
}

impl Store {
    pub fn goal_metrics(&mut self, days: i64, at: i64) -> Result<Value> {
        ensure!(matches!(days, 7 | 30 | 90), "请选择近 7、30 或 90 天");
        let head: i64 = self
            .db
            .query_row("SELECT coalesce(max(seq),0) FROM events", [], |r| r.get(0))?;
        if let Some(c) = self
            .metrics
            .as_mut()
            .filter(|c| c.days == days && (c.since..c.until).contains(&at))
        {
            let changed: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE seq>?1 AND kind IN
                ('goal_outcome','failed','decision','goal_control','goal_note'))",
                [c.head],
                |r| r.get(0),
            )?;
            if !changed {
                c.head = head;
                return Ok(c.report.clone());
            }
        }
        let mut until = at + 60_000;
        let split = at - days * DAY;
        let start = split - days * DAY;
        let mut current = Period::default();
        let mut previous = Period::default();
        let rounds = rounds();
        for (sql, field) in [(rounds.as_str(), "ended"), (ACTIONS, "at")] {
            let mut stmt = self.db.prepare(sql)?;
            let mut cursor = stmt.query(params![start, at])?;
            while let Some(row) = cursor.next()? {
                let time = row.get::<_, i64>(field)?;
                let period = if time > split {
                    until = until.min(time + days * DAY);
                    &mut current
                } else {
                    until = until.min(time + 2 * days * DAY);
                    &mut previous
                };
                if field == "ended" {
                    period.observe(row)?;
                } else {
                    period.intervention(row)?;
                }
            }
        }
        let examples = std::mem::take(&mut current.examples);
        let adjustments = std::mem::take(&mut current.adjustments);
        let team_adjustments = std::mem::take(&mut current.team_adjustments);
        let autonomy = json!({"current":current.autonomy,"previous":previous.autonomy});
        let report = json!({"autonomy":autonomy,"teamAdjustments":team_adjustments,"adjustments":adjustments,"days":days,"asOf":at,"current":current.finish(),"previous":previous.finish(),"examples":examples});
        self.metrics = Some(Cache {
            days,
            since: at,
            until,
            head,
            report: report.clone(),
        });
        Ok(report)
    }
}
