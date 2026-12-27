//! A planner can set aside one independent question. Only locally observed
//! signals can activate it or switch the final review to an authorized service.
use super::*;

pub(super) fn signals(reports: &[Value]) -> Vec<&'static str> {
    let mut reasons = Vec::new();
    if reports.iter().any(|r| {
        r["needsCheck"] == true
            && r["opinion"]["dissent"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
    }) {
        reasons.push("成员提出了需要核实的异议");
    }
    if reports.iter().any(|r| {
        let check = &r["inspection"];
        check["expected"].is_array() && check["actual"] != check["expected"]
    }) {
        reasons.push("技能结果与独立标注冲突");
    }
    if reports
        .windows(2)
        .any(|pair| pair[0]["opinion"]["nominate"] != pair[1]["opinion"]["nominate"])
    {
        reasons.push("成员对负责人提名不一致");
    }
    reasons
}

pub(super) fn transitions(old: &[Memory], roster: &[Memory]) -> Vec<Value> {
    roster
        .iter()
        .filter_map(|m| {
            let prev = old.iter().find(|p| p.key == m.key);
            let before = prev.map_or("new", |p| p.status.as_str());
            let changed = prev.is_some_and(|p| p.focus.trim() != m.focus.trim());
            (changed || before != m.status)
                .then(|| json!({"key":m.key,"from":before,"to":m.status,"reassigned":changed}))
        })
        .collect()
}

// Keep evidence for this review, not the entire historical window. Both
// providers see the same current candidate and explicit human decisions.
pub(super) fn restrict_review(data: &mut Value, reports: &[Value]) {
    let sources = &mut data["sources"];
    if let Some(rows) = sources.as_array_mut() {
        let latest = rows
            .iter()
            .find(|s| s["kind"] == "input")
            .map(|s| s["seq"].clone());
        rows.retain(|s| {
            s["kind"] == "decisions"
                || latest.as_ref() == Some(&s["seq"])
                || reports.iter().any(|r| r["evidence"] == s["seq"])
        });
    }
    if let Some(obj) = data.as_object_mut() {
        obj.remove("verifiedMemory");
        obj.remove("handoff");
        obj.remove("previousNext");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn risk_requires_a_real_signal_and_reviewer_sees_only_scoped_records() {
        let mut a = json!({"evidence":6,"opinion":{"nominate":"A","dissent":"信息待补充"}});
        assert!(signals(&[a.clone(), a.clone()]).is_empty());
        a["needsCheck"] = json!(true);
        assert_eq!(signals(&[a.clone()]).len(), 1);
        a["opinion"]["dissent"] = json!(" ");
        a["inspection"] = json!({"actual":[1],"expected":null});
        assert!(signals(&[a.clone()]).is_empty());
        a["inspection"]["expected"] = json!([]);
        let other = json!({"opinion":{"nominate":"B"}});
        assert_eq!(signals(&[a.clone(), other]).len(), 2);
        let mut data = json!({"verifiedMemory":["private"],"handoff":["private"],"previousNext":"private","sources":[
            {"seq":7,"kind":"input"},{"seq":6,"kind":"results"},{"seq":5,"kind":"input","text":"private"},{"seq":4,"kind":"decisions"}]});
        restrict_review(&mut data, &[a]);
        assert_eq!(data["sources"].as_array().unwrap().len(), 3);
        assert!(!data.to_string().contains("private"));
    }
}
