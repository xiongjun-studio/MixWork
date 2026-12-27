//! Recover two transport formatting mistakes in answer text. Never change
//! review, authorization, membership, evidence or proof fields.
use super::*;

// Accept only the five public answer fields. A malformed reply must never
// create a decision, supply a tool request, or hide duplicate answer keys.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Direct {
    title: String,
    summary: String,
    body: String,
    question: String,
    options: Vec<String>,
}

impl Direct {
    fn ordinary(&self) -> bool {
        !self.body.trim().is_empty() && self.question.is_empty() && self.options.is_empty()
    }
}

pub(super) fn ordinary_answer(value: &Value) -> Result<()> {
    let answer: Direct = decode(value.clone(), "修正答复")?;
    ensure!(answer.ordinary(), "自动修正不能新增裁决或提交空答复");
    Ok(())
}

pub(super) fn recover(stage: &str, raw: &str) -> Option<(Value, &'static str)> {
    match stage {
        "plan" => {
            // Some providers wrap a complete answer object in two redundant
            // quotes. Parse the object to find its end, never guess boundaries.
            let (left, tail) = raw.split_once("\"answer\":\"{")?;

            let start = raw.len() - tail.len() - 1;
            let mut input = serde_json::Deserializer::from_str(&raw[start..]).into_iter::<Direct>();
            let direct = input.next()?.ok()?;
            if !direct.ordinary() {
                return None;
            }
            let answer = serde_json::to_value(direct).ok()?;
            let rest = raw[start + input.byte_offset()..].strip_prefix('"')?;
            let restored = format!("{left}\"answer\":{answer}{rest}");
            let plan: Plan = serde_json::from_str(&restored).ok()?;
            if !plan.members.is_empty()
                || plan.reserve.is_some()
                || plan.answer.as_ref() != Some(&answer)
            {
                return None;
            }
            Some((
                serde_json::from_str(&restored).ok()?,
                "移除直接答复对象外层的多余引号",
            ))
        }
        "deliver" => {
            // Escape literal line breaks only inside a JSON string. A
            // dangling escape, trailing prose or malformed quote still fails.
            let mut result = String::with_capacity(raw.len());
            let (mut quoted, mut escaped, mut changed) = (false, false, false);
            for c in raw.chars() {
                if escaped {
                    escaped = false;
                } else if c == '"' {
                    quoted = !quoted;
                } else if quoted && c == '\\' {
                    escaped = true;
                } else if quoted && matches!(c, '\n' | '\r') {
                    result.push_str(if c == '\n' { "\\n" } else { "\\r" });
                    changed = true;
                    continue;
                }
                result.push(c);
            }
            let v: Direct = serde_json::from_str(&result).ok()?;
            if !changed || !v.ordinary() || !v.body.contains(['\r', '\n']) {
                return None;
            }
            Some((serde_json::to_value(v).ok()?, "保留答复正文中的原始换行"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovers_only_complete_direct_answers_without_decisions() {
        let input = r#"{"reason":"ok","members":[],"answer":"{"title":"检查","summary":"核对","body":"原文中包含 } 和 \"引用\"","question":"","options":[]}","issue":"原文"}"#;
        let (v, _) = recover("plan", input).unwrap();
        assert_eq!(v["answer"]["body"], "原文中包含 } 和 \"引用\"");
        for bad in [
            input.replace("原文\"}", "原文"),
            input.replace("\"question\":\"\"", "\"question\":\"授权吗\""),
            format!("{input} trailing"),
            input.replace("\"issue\"", "\"other\""),
        ] {
            assert!(recover("plan", &bad).is_none());
        }
        assert!(recover("review", input).is_none());
    }
    #[test]
    fn literal_newlines_are_preserved_without_guessing_a_broken_string() {
        let input = "{\"title\":\"标题\",\"summary\":\"摘要\",\"body\":\"第一行\n第二行\",\"question\":\"\",\"options\":[]}";
        let (v, _) = recover("deliver", input).unwrap();
        assert_eq!(v["body"], "第一行\n第二行");
        assert!(recover("member", input).is_none());
        assert!(recover("deliver", &input.replace("第二行\"", "第二行")).is_none());
        assert!(recover("deliver", &input.replace("第一行", "第一行\\")).is_none());
    }
}
