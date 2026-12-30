//! Strict, bounded equality on a plain list. A malformed row makes the
//! entire batch ineligible, never an empty match or a partial answer.
use super::{HashSet, Sheet};

pub(super) fn phrase(word: &str) -> bool {
    (2..=12).contains(&word.chars().count())
        && word.chars().all(|c| matches!(c, '\u{4e00}'..='\u{9fff}'))
}

pub(super) fn pairs(line: &str) -> Option<Vec<(&str, &str)>> {
    let mut seen = HashSet::new();
    line.split_whitespace()
        .map(|word| {
            let (key, value) = word.split_once(['=', ':', '：'])?;
            (!key.is_empty()
                && key.chars().all(|c| c.is_alphanumeric() || c == '_')
                && seen.insert(key)
                && !value.is_empty()
                && value
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')))
            .then_some((key, value))
        })
        .collect()
}

pub(super) fn value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    pairs(line)?
        .into_iter()
        .find_map(|(name, v)| (name == key).then_some(v))
}

// Learn only when a full-row substring search would actually be wrong.
// Do not guess between multiple equally plausible fields.
pub(super) fn infer<'a>(
    sheet: &'a Sheet,
    hit: usize,
    labels: &[usize],
    focus: &str,
    need: &str,
) -> Option<(&'a str, &'a str, usize)> {
    let mut candidate = None;
    for (key, term) in pairs(sheet.line(hit)?)? {
        if !phrase(key) || !phrase(term) || !focus.contains(term) || !need.contains(term) {
            continue;
        }
        let mut miss = None;
        let matches = sheet
            .rows
            .iter()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .all(|(i, line)| {
                let Some(actual) = value(line, key) else {
                    return false;
                };
                if actual != term && line.contains(term) {
                    miss = Some(i + 1)
                }
                (actual == term) == labels.contains(&(i + 1))
            });
        if matches {
            if let Some(n) = miss {
                if candidate.is_some() {
                    return None;
                }
                candidate = Some((key, term, n));
            }
        }
    }
    candidate
}

#[cfg(test)]
mod tests {
    use crate::team::skills::{learning, Library, Rule, Sheet, Source};
    use serde_json::{json, Value};
    use std::collections::HashMap;

    fn propose(text: &str, change: Value) -> Library {
        let records = [Source {
            seq: 7,
            kind: "input".into(),
            text: text.into(),
        }];
        let fragments = HashMap::new();
        let sheet = Sheet::current(text, &records, &fragments).unwrap();
        let r = json!({"task":{"key":"核查","focus":"状态为未签收","skill":"verify","tool":"input"},
            "learning":"useful","material":learning::fingerprint(text),"evidence":7,
            "opinion":{"quote":sheet.rows[0]},"selectedLines":[1]});
        let mut proposal = json!({"name":"未签收","member":"核查","reason":"仅看状态",
            "field":"状态","all":["未签收"],"except":[],"hit":1,"miss":2});
        proposal
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        let mut book = Library::default();
        book.finish(1, Some(&sheet), &[r], &proposal);
        book
    }

    // Use the original GLM proposal, then test both rules on separate batches.
    #[test]
    fn field_status_benchmark() {
        let book = propose(
            "单号=WA1 状态=未签收 备注=催办\n单号=WA2 状态=已签收 备注=曾未签收",
            json!({"field":null,"except":["已签收"]}),
        );
        let event = &book.events[0];
        let literal: Rule = serde_json::from_value(event["refinedFrom"].clone()).unwrap();
        let exact = &book.entries[0].rule;
        let batches: Vec<Value> =
            serde_json::from_str(include_str!("../../../tests/fixtures/field-status.json"))
                .unwrap();
        let mut totals = [[0; 3]; 2];
        let mut abstained = 0;
        for batch in batches {
            let lines: Vec<String> = serde_json::from_value(batch["rows"].clone()).unwrap();
            let text = lines.join("\n");
            let records = [Source {
                seq: 1,
                kind: "input".into(),
                text: text.clone(),
            }];
            let fragments = HashMap::new();
            let sheet = Sheet::current(&text, &records, &fragments).unwrap();
            if batch["hits"].is_null() {
                assert!(!exact.readable(&sheet));
                abstained += 1;
                continue;
            }
            let want: Vec<usize> = serde_json::from_value(batch["hits"].clone()).unwrap();
            for (i, rule) in [&literal, exact].into_iter().enumerate() {
                assert!(rule.readable(&sheet));
                let found = rule.select(&sheet);
                let correct = found.iter().filter(|n| want.contains(n)).count();
                totals[i][0] += correct;
                totals[i][1] += want.len() - correct;
                totals[i][2] += found.len() - correct;
                if i == 1 {
                    assert_eq!(found, want);
                }
            }
        }
        println!(
            "(correct, missed, wrong) literal {:?}, field {:?}, withheld {}",
            totals[0], totals[1], abstained
        );
        assert_eq!(totals, [[2, 2, 4], [4, 0, 0]]);
        assert_eq!(abstained, 2);
    }

    #[test]
    fn require_clear_field_and_real_distractor() {
        let text = "状态=未签收 备注=已签收\n状态=已签收 备注=未签收";
        let book = propose(text, json!({}));
        assert_eq!(book.entries.len(), 1);
        let entry = &book.entries[0];
        assert_eq!(entry.witnesses.len(), 2);
        assert_eq!(book.events[0]["cases"].as_array().unwrap().len(), 5);
        assert_eq!(
            Library::load(&json!(book), 0, 2).unwrap().entries[0].id(),
            entry.id()
        );
        for invalid in [
            json!({"field":"备注"}),
            json!({"all":["签收"]}),
            json!({"field":"状态="}),
            json!({"except":["已签收"]}),
            json!({"all":["未签收","已签收"]}),
            json!({"miss":1}),
            json!({"script":"return true"}),
            json!({"all":[]}),
        ] {
            assert!(propose(text, invalid).entries.is_empty());
        }
        for bad in [
            "状态=已签收",
            "状态=未签收 状态=已签收",
            "备注=未签收",
            "原状态=未签收",
            "状态=未签收,备注=待核",
            "状态=已签收 备注=未签收 备注=异常",
            "状态= 备注=未签收",
        ] {
            assert!(
                propose(&format!("状态=未签收\n{bad}"), json!({}))
                    .entries
                    .is_empty(),
                "{bad}"
            );
        }
        let original: Rule =
            serde_json::from_value(json!({"all":["未签收"],"except":["已签收"]})).unwrap();
        assert_eq!(
            json!(original),
            json!({"all":["未签收"],"except":["已签收"]})
        );
    }

    #[test]
    fn ambiguous_keys_and_cross_field_exclusions_do_not_trigger_refinement() {
        let text = "状态=未签收 标签=未签收\n状态=已签收 标签=已签收 备注=曾未签收";
        let old = json!({"field":null,"except":["已签收"]});
        assert!(propose(text, old).entries[0].rule.field.is_none());
        let text = "状态=未签收 标签=保留\n状态=异常 标签=已撤销 备注=曾未签收";
        let old = json!({"field":null,"except":["已撤销"]});
        assert!(propose(text, old).entries[0].rule.field.is_none());
    }
}
