//! A single bounded team experiment in a goal's current authorization.
//! Only the planner sees the suggestion. Members, voter selection and the
//! independent reviewer continue to use their normal, scoped inputs.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Trial {
    baseline: [i64; 2],
    members: Vec<Task>,
    index: usize,
    can_reserve: bool,
    // None after a trial starts means conditional participation.
    method: Option<String>,
    passed: Vec<i64>,
}

pub(crate) struct Advice {
    trial: Trial,
    restore: bool,
}

fn baseline(row: &Value) -> Option<(Vec<Task>, usize, bool)> {
    if row["reviewed"] != 1
        || row["state"] != "active"
        || row["repeated"] != 0
        || !row["repair"].is_null()
        || !row["trial"].is_null()
        || row["risk"] != 0
        || !row["reserve"].is_null()
    {
        return None;
    }
    let reports: Vec<Value> = serde_json::from_str(row["reports"].as_str()?).ok()?;
    if reports.is_empty() || reports.len() > MAX_MEMBERS || row["calls"] != 3 + reports.len() {
        return None;
    }
    let mut members = vec![];
    let mut weak = None;
    for (i, report) in reports.iter().enumerate() {
        // Old quotes, remembered results, skill comparisons and dissent are
        // never evidence that a role is expendable.
        let task: Task = serde_json::from_value(report["task"].clone()).ok()?;
        if task.tool != "input"
            || report["evidence"] != row["inputSeq"]
            || !report["inspection"].is_null()
            || report["selectedLines"].is_array()
            || report["needsCheck"] == true
            || !report["opinion"]["dissent"].as_str()?.trim().is_empty()
        {
            return None;
        }
        match report["learning"].as_str()? {
            "useful" => (),
            "miss" if weak.is_none() => weak = Some(i),
            _ => return None,
        }
        members.push(task);
    }
    let index = weak?;
    let candidate = &members[index];
    if candidate.skill == "challenge" {
        return None;
    }
    let optional = members.len() > 1
        && row["owner"] != candidate.key
        && reports
            .iter()
            .all(|r| r["opinion"]["nominate"] != candidate.key);
    Some((members, index, optional))
}

pub(crate) fn suggest(history: &[Value], goal: &Value) -> Option<Advice> {
    let fresh = history.iter().all(|r| r["signal"] != goal["signature"]);
    if let Some(last) = history.iter().find(|r| !r["teamTrial"].is_null()) {
        let mut trial: Trial = serde_json::from_str(last["teamTrial"].as_str()?).ok()?;
        trial.members.get(trial.index)?;
        let restore = match (last["action"].as_str(), trial.passed.len()) {
            (Some("observe"), 0) | (Some("retain"), 1) => {
                trial.passed.push(last["seq"].as_i64()?);
                false
            }
            (Some("keep"), 2) => false,
            // Includes cancellations, missing outcomes and interrupted trials.
            _ => true,
        };
        return Some(Advice {
            trial,
            restore: restore || !fresh,
        });
    }
    let [newer, older, ..] = history else {
        return None;
    };
    if !fresh || goal["budget"] == goal["used"] || newer["signal"] == older["signal"] {
        return None;
    }
    let (members, index, can_reserve) = baseline(newer)?;
    let (prior, weak, optional) = baseline(older)?;
    if index != weak || members != prior {
        return None;
    }
    Some(Advice {
        trial: Trial {
            baseline: [older["seq"].as_i64()?, newer["seq"].as_i64()?],
            members,
            index,
            can_reserve: can_reserve && optional,
            method: None,
            passed: vec![],
        },
        restore: false,
    })
}

impl Advice {
    pub(super) fn prompt(&self, data: &mut Value, instruction: &mut String) {
        if self.restore {
            return;
        }
        let t = &self.trial;
        let member = &t.members[t.index];
        data["teamSuggestion"] = json!({"key":member.key,"focus":member.focus,"original":member.skill,
            "alternative":t.method,"allowStandby":t.can_reserve,"verified":t.passed.len()});
        instruction.push_str("\nteamSuggestion 是本地建议。该分工此前两次没有新增贡献。按本批需要独立决定是否还要此分工，不要为试验增加成员。如仍需相同分工，可在 alternatives 中给出同一来源下合适的不同方法。仅当 allowStandby 为真、本轮该成员确实可选且其他成员足以覆盖验收时，才可额外返回顶层 standby，值为 members 中该成员的 key，表示同意改为有分歧时补位。用户指定、必要的独立核对、反证和技能标注不可改为补位。不合适则省略。");
    }

    // Work only with the current validated plan. Never restore an old
    // member, tool or method that this plan didn't authorize.
    pub(super) fn apply(
        mut self,
        plan: &Plan,
        standby: Option<&str>,
        old: &[Memory],
        history: &History,
        bound: &mut Vec<Task>,
        choices: &mut Vec<Value>,
    ) -> Option<Value> {
        let t = &mut self.trial;
        let i = t.index;
        if plan.reserve.is_some()
            || t.members.len() != bound.len()
            || !bound.iter().enumerate().all(|(n, task)| {
                let prev = &t.members[n];
                let current = &plan.members[n];
                current.key == prev.key
                    && current.focus == prev.focus
                    && current.tool == prev.tool
                    && current.skill == prev.skill
                    && (n == i || task == prev)
            })
        {
            return None;
        }
        let original = &plan.members[i];
        if self.restore {
            if t.method.as_deref() == Some(bound[i].skill.as_str()) {
                (bound[i], choices[i]) = history.exact(
                    original,
                    &original.skill,
                    "试用未通过或材料已核对，恢复本轮原方案",
                );
            }
            return None;
        }
        let optional = t.can_reserve
            && standby == Some(original.key.as_str())
            && original.prior(old).is_none_or(|m| m.status != "retained");
        if t.passed.is_empty() && !optional {
            let alt = original
                .alternatives
                .iter()
                .filter(|a| a.tool == original.tool && history.eligible(&original.focus, a))
                .max_by_key(|a| a.skill == bound[i].skill)?;
            t.method = Some(alt.skill.clone());
        }
        if let Some(skill) = &t.method {
            if !original
                .alternatives
                .iter()
                .any(|a| a.tool == original.tool && a.skill == *skill)
            {
                return None;
            }
            (bound[i], choices[i]) = history.exact(
                original,
                skill,
                if t.passed.len() == 2 {
                    "沿用两批新材料验证过的方法"
                } else {
                    "原方法连续两轮未获认可，试用同一来源下的备选方法"
                },
            );
        } else {
            if !optional || bound[i] != t.members[i] {
                return None;
            }
            // Reserve stays available to the ordinary risk checks, and does
            // not vote. Never remove the last independent worker.
            let member = bound.remove(i);
            let choice = choices.remove(i);
            bound.push(member);
            choices.push(choice);
        }
        Some(json!(t))
    }
}

fn method_name(skill: &str) -> &'static str {
    match skill {
        "verify" => "验收",
        "challenge" => "反证",
        "compare" => "比较",
        "clarify" => "澄清",
        _ => "核对",
    }
}

pub(crate) fn outcome(
    raw: &str,
    seq: i64,
    team: &Value,
    input_seq: i64,
    calls: i64,
    problem: Option<&str>,
    active: bool,
) -> Option<Value> {
    let trial: Trial = serde_json::from_str(raw).ok()?;
    let target = trial.members.get(trial.index)?;
    let before = trial.members.len() as i64 + 3;
    let (label, expected) = if let Some(method) = &trial.method {
        (
            format!(
                "「{}」从{}改用{}",
                target.key,
                method_name(&target.skill),
                method_name(method)
            ),
            before,
        )
    } else {
        (format!("「{}」改为按需补位", target.key), before - 1)
    };
    let reports = team["reports"].as_array();
    let problem = problem.or_else(|| {
        if team["organization"]["activated"] == true {
            Some("本轮仍需补位")
        } else if calls != expected {
            Some("调用次数未达到预期")
        } else if !reports.is_some_and(|rs| {
            rs.len() as i64 == expected - 3
                && rs
                    .iter()
                    .all(|r| r["learning"] == "useful" && r["evidence"] == input_seq)
        }) {
            Some("有成员未提供本批获认可的新证据")
        } else {
            None
        }
    });
    let (action, detail) = match (trial.passed.len(), problem) {
        (2, Some(why)) => ("rollback", format!("{why}，撤回调整")),
        (_, Some(why)) => ("discard", format!("{why}，停止试用")),
        (0, None) if !active => ("observe", "首批通过，样本不足，未保留".into()),
        (0, None) => ("observe", "首批通过，待新材料验证".into()),
        (1, None) => ("retain", "两批新材料均通过复核，保留调整".into()),
        _ => ("keep", "本轮再次通过复核".into()),
    };
    Some(
        json!({"kind":"team","trial":seq,"action":action,"message":format!("{label}。{detail}"),
        "calls":calls,"baselineCalls":[before,before],"baseline":trial.baseline,"passed":trial.passed}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dissent_duplicate_credit_and_required_roles_are_not_standby_candidates() {
        let mut reports = json!([
            {"task":{"key":"A","focus":"查收","skill":"verify","tool":"input"},
            "evidence":10,"learning":"useful","opinion":{"nominate":"A","dissent":""}},
            {"task":{"key":"B","focus":"数量","skill":"compare","tool":"input"},
            "evidence":10,"learning":"miss","opinion":{"nominate":"A","dissent":""}}
        ]);
        let sample = |rs: &Value| {
            json!({"inputSeq":10,"state":"active","reviewed":1,"repeated":0,"risk":0,"calls":5,
            "owner":"A","reports":rs.to_string()})
        };
        assert!(baseline(&sample(&reports)).unwrap().2);
        let mut owner = sample(&reports);
        owner["owner"] = json!("B");
        assert!(!baseline(&owner).unwrap().2);
        for (field, value) in [
            ("learning", json!("duplicate")),
            ("evidence", json!(8)),
            ("inspection", json!({})),
            ("selectedLines", json!([1])),
            ("needsCheck", json!(true)),
        ] {
            let mut changed = reports.clone();
            changed[1][field] = value;
            assert!(baseline(&sample(&changed)).is_none());
        }
        reports[1]["opinion"]["dissent"] = json!("仍有遗漏风险");
        assert!(baseline(&sample(&reports)).is_none());
        reports[1]["opinion"]["dissent"] = json!("");
        reports[1]["task"]["skill"] = json!("challenge");
        assert!(baseline(&sample(&reports)).is_none());
    }
}
