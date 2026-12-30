//! One bounded two-list comparison per goal and service. The coordinator can
//! see a proven method, but no model sees the local answer before committing.
use super::*;
use std::collections::BTreeMap;

const LIMIT: usize = 32;
pub(in crate::team) const REVIEW: &str = r#"
若本轮需对照两份清单，请独立按用户指定的完整编号和字段核对，另在复核对象中返回 rowCheck。格式 {"key":"编号字段名","field":"要比对的字段名","same":[],"different":[],"left":[],"right":[]}。按本次观察中两份材料的先后顺序，各自从第1行独立计数，空行占位，不含【来源标题】及来源间的分隔空行。same 和 different 是同编号下字段原文相同或不同的行号对数组，每对形如 [第一份行号,第二份行号]，行号须为整数。left、right 分别是仅出现在第一份、第二份的行号。四个数组按首列行号升序完整覆盖两份材料，空组用 []。不得按相似编号合并，不换算单位。不能独立确认、存在重复编号、任务不相关或不适合严格字面比较时填 null。差异只供查证，不能裁定哪方正确。rowCheck 只在复核对象内使用，勿把表中相同项写入只允许报告差异的答复。仅报告差异的限制只针对给用户看的文字，内部 rowCheck.same 必须保留所有相同项的行号对。提交前分别清点左右两边，每个非空原始行号应出现且仅出现一次。"#;

#[derive(Serialize, Deserialize, PartialEq, Debug, Default)]
#[serde(deny_unknown_fields)]
struct Check {
    key: String,
    field: String,
    same: Vec<[usize; 2]>,
    different: Vec<[usize; 2]>,
    left: Vec<usize>,
    right: Vec<usize>,
}

type Row<'a> = (usize, Vec<(&'a str, &'a str)>);
fn rows(text: &str) -> Option<Vec<Row<'_>>> {
    let mut rows = vec![];
    for (i, line) in text.lines().enumerate() {
        if i >= MAX_LINES || line.chars().count() > 160 {
            return None;
        }
        if line.trim().is_empty() {
            continue;
        }
        if rows.len() == LIMIT {
            return None;
        }
        rows.push((i + 1, fields::pairs(line)?));
    }
    (!rows.is_empty()).then_some(rows)
}

fn id_key(s: &str) -> bool {
    ["号", "编码", "代码", "标识"]
        .iter()
        .any(|end| s.ends_with(end))
        || matches!(s.to_ascii_lowercase().as_str(), "id" | "code")
        || s.to_ascii_lowercase().ends_with("_id")
}

fn table<'a>(
    rows: &[Row<'a>],
    key: &str,
    field: &str,
) -> Option<BTreeMap<&'a str, (usize, &'a str)>> {
    let mut out = BTreeMap::new();
    for (n, cells) in rows {
        let get = |k: &str| {
            cells
                .iter()
                .find_map(|(name, value)| (*name == k).then_some(*value))
        };
        let id = get(key)?;
        if !(3..=48).contains(&id.len())
            || !id.bytes().any(|b| b.is_ascii_digit())
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || !id.as_bytes().first()?.is_ascii_alphanumeric()
            || !id.as_bytes().last()?.is_ascii_alphanumeric()
            || out.insert(id, (*n, get(field)?)).is_some()
        {
            return None;
        }
    }
    Some(out)
}

// Only a finite, host-defined method can leave its original goal. There
// are no free strings, source handles, examples or statistics in the type.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Recipe {
    DigitsNumberV1,
    MixedNumberV1,
    DigitsTextV1,
    MixedTextV1,
}

impl Recipe {
    fn classify(id: &str, value: &str) -> Option<Self> {
        let digits = id.bytes().all(|c| c.is_ascii_digit());
        let decimal = value.strip_prefix('-').unwrap_or(value);
        let number = decimal.split('.').count() <= 2
            && decimal
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()));
        if !number && !value.chars().all(char::is_alphabetic) {
            return None;
        }
        Some(match (digits, number) {
            (true, true) => Self::DigitsNumberV1,
            (false, true) => Self::MixedNumberV1,
            (true, false) => Self::DigitsTextV1,
            (false, false) => Self::MixedTextV1,
        })
    }

    // Only the missing join key can be inferred. A comparison field is
    // still required. Never silently replace a requested or forbidden key.
    pub(crate) fn applicable(target: &str, criterion: &str) -> bool {
        let intent = format!("{target}\n{criterion}");
        let has = |terms: &[&str]| terms.iter().any(|term| intent.contains(term));
        has(&["两份", "两张", "两表", "两个清单", "两个文件"])
            && has(&["核对", "比对", "对比", "比较", "对账"])
            && !has(&[
                "按",
                "依照",
                "根据",
                "指定",
                "不要用",
                "不用",
                "禁止",
                "号",
                "编码",
                "代码",
                "标识",
                "逐行对应",
                "行序",
                "顺序",
                "忽略",
                "不比较",
                "不核对",
                "不比对",
            ])
            && !intent.to_ascii_lowercase().contains("id")
            && !intent.to_ascii_lowercase().contains("code")
    }
}

pub(in crate::team) struct Comparison {
    recipe: Option<Recipe>,
    borrowed: bool,
    check: Check,
    stamp: String,
    sources: Value,
}
impl Comparison {
    #[cfg(test)]
    fn compute(sources: &[Snapshot], target: &str, criterion: &str) -> Option<Self> {
        Self::prepare(sources, target, criterion, &[])
    }
    // A blank line cannot be a one-sided item. Only use this test to
    // decide whether to request a new blind review. Never fill a missing
    // position or accept a corrected copy of the model's annotation.
    pub(in crate::team) fn needs_coverage_review(&self, raw: &Value, lists: &Value) -> bool {
        let Ok(mut got) = serde_json::from_value::<Check>(raw.clone()) else {
            return false;
        };
        for (side, positions) in [("left", &mut got.left), ("right", &mut got.right)] {
            if let Some(lines) = lists[side].as_array() {
                let last = lines.last().and_then(|row| row[0].as_u64()).unwrap_or(0);
                positions.retain(|&n| {
                    n == 0 || n as u64 > last || lines.iter().any(|line| line[0] == n)
                });
            }
        }
        self.incomplete(&got)
    }

    fn incomplete(&self, got: &Check) -> bool {
        fn subset<T: Ord>(rows: &[T], expected: &[T]) -> bool {
            rows.windows(2).all(|w| w[0] < w[1]) && rows.iter().all(|r| expected.contains(r))
        }
        got != &self.check
            && got.key == self.check.key
            && got.field == self.check.field
            && subset(&got.same, &self.check.same)
            && subset(&got.different, &self.check.different)
            && subset(&got.left, &self.check.left)
            && subset(&got.right, &self.check.right)
    }

    pub(in crate::team) fn review_instruction(&self) -> String {
        if self.borrowed {
            format!("{REVIEW}\n若用户只指定了比较字段，独立检查两份原文是否有且仅有一个同名、逐条完整且各自唯一的标识字段可用于比对。仅在其与用户意图明确一致时，以该字段作为 key 填写 rowCheck，无法确认填 null。")
        } else {
            REVIEW.to_string()
        }
    }

    pub(in crate::team) fn prepare(
        sources: &[Snapshot],
        target: &str,
        criterion: &str,
        recipes: &[Recipe],
    ) -> Option<Self> {
        let [a, b] = sources else { return None };
        if a.head == b.head || a.head <= 0 || b.head <= 0 {
            return None;
        }
        let first = rows(&a.text)?;
        let second = rows(&b.text)?;
        // Prefer keys explicitly named by the user. Never infer from notes,
        // generated text, uploaded values, a repeated amount or row position.
        let named = |name: &str| {
            (2..=24).contains(&name.chars().count())
                && (target.contains(name) || criterion.contains(name))
        };
        let mut keys = HashSet::new();
        let mut fields = HashSet::new();
        for (_, cells) in first.iter().chain(&second) {
            for &(name, _) in cells {
                if named(name) {
                    if id_key(name) {
                        keys.insert(name);
                    } else {
                        fields.insert(name);
                    }
                }
            }
        }
        let borrowed = keys.is_empty();
        if borrowed {
            if recipes.is_empty() || !Recipe::applicable(target, criterion) {
                return None;
            }
            // Count even partially populated keys on either side. table()
            // below checks that the sole candidate occurs exactly once per row.
            for (_, cells) in first.iter().chain(&second) {
                for &(name, _) in cells {
                    if id_key(name) {
                        keys.insert(name);
                    }
                }
            }
        }
        if keys.len() != 1 || fields.len() != 1 {
            return None;
        }
        let key = *keys.iter().next()?;
        let field = *fields.iter().next()?;
        if !(2..=24).contains(&key.chars().count()) {
            return None;
        }
        let left = table(&first, key, field)?;
        let right = table(&second, key, field)?;
        let mut signatures = left
            .iter()
            .chain(&right)
            .map(|(id, (_, v))| Recipe::classify(id, v));
        let recipe = signatures
            .next()
            .flatten()
            .filter(|r| signatures.all(|other| other == Some(*r)));
        if borrowed && !recipe.is_some_and(|r| recipes.contains(&r)) {
            return None;
        }
        let mut check = Check {
            key: key.into(),
            field: field.into(),
            ..Default::default()
        };
        let mut matched = vec![];
        for (&id, &(i, x)) in &left {
            if let Some(&(j, y)) = right.get(id) {
                matched.push((id, x, y));
                if x == y {
                    check.same.push([i, j])
                } else {
                    check.different.push([i, j])
                }
            } else {
                check.left.push(i)
            }
        }
        if matched.is_empty() {
            return None;
        }
        for (id, (j, _)) in &right {
            if !left.contains_key(id) {
                check.right.push(*j)
            }
        }
        check.same.sort_unstable();
        check.different.sort_unstable();
        check.left.sort_unstable();
        check.right.sort_unstable();
        // Exclude line numbers, unrelated fields and unmatched distractors.
        let stamp = format!("{:x}", Sha256::digest(json!(matched).to_string()));
        let sources = json!([{"head":a.head,"label":a.label},{"head":b.head,"label":b.label}]);
        Some(Self {
            recipe,
            borrowed,
            check,
            stamp,
            sources,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Pairing {
    #[serde(default)]
    borrowed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recipe: Option<Recipe>,
    key: String,
    field: String,
    origin: i64,
    created: u64,
    updated: u64,
    training: Vec<String>,
    stopped: bool,
}
impl Pairing {
    pub(super) fn info(&self) -> Value {
        json!({"name":format!("按{}核对{}",self.key,self.field),"focus":"两份清单逐行比对",
            "borrowed":self.borrowed,"key":self.key,"field":self.field,"origin":self.origin,"created":self.created,
            "passed":self.training.len().saturating_sub(1),"required":NEEDED,"part":"pair","skill":"compare"})
    }
    pub(super) fn visible(&self) -> bool {
        !self.stopped
    }
    pub(super) fn stop(&mut self, origin: i64) -> bool {
        if self.stopped || self.origin != origin {
            return false;
        }
        self.stopped = true;
        self.training.clear();
        true
    }
    fn applies(&self, batch: &Comparison) -> bool {
        self.key == batch.check.key
            && self.field == batch.check.field
            && self.borrowed == batch.borrowed
            && (!self.borrowed || self.recipe == batch.recipe)
    }
    fn active(&self) -> bool {
        self.training.len() == usize::from(NEEDED) + 1
    }
    fn event(&self, action: &str, reason: &str) -> Value {
        let mut event = self.info();
        event["action"] = json!(action);
        event["reason"] = json!(reason);
        event
    }
}

impl Library {
    pub(in crate::team) fn begin_pair(
        &mut self,
        state: Value,
        batch: Option<&Comparison>,
        round: u64,
    ) -> bool {
        self.pairing = serde_json::from_value(state).ok();
        let Some(skill) = self.pairing.as_mut().filter(|p| !p.stopped) else {
            return self.pairing.is_none() && batch.is_some();
        };
        let reason = if round.saturating_sub(skill.updated) > WINDOW as u64 {
            "超过 12 轮未验证，已停用两表核对"
        } else if batch.is_none_or(|c| !skill.applies(c)) {
            if skill.borrowed {
                "清单不再匹配或借用的方法已不可用，已停用两表核对"
            } else {
                "字段或来源变化、编号重复或没有共同编号，已停用两表核对"
            }
        } else {
            return true;
        };
        self.events.push(skill.event("withdrawn", reason));
        skill.stop(skill.origin);
        false
    }

    pub(in crate::team) fn suggest_pair(&self, plan: &mut Value) -> bool {
        let Some(s) = self.pairing.as_ref().filter(|p| !p.stopped && p.active()) else {
            return false;
        };
        plan["pairMethod"] = json!({"key":s.key,"field":s.field});
        true
    }

    pub(in crate::team) fn verify_pair(
        &mut self,
        batch: Comparison,
        raw: &Value,
        round: u64,
        origin: i64,
    ) -> Option<Value> {
        let proposed = serde_json::from_value::<Check>(raw.clone()).ok();
        let agrees = proposed.as_ref() == Some(&batch.check);
        if let Some(s) = self.pairing.as_mut() {
            if s.stopped || !s.applies(&batch) {
                return None;
            }
            if proposed
                .as_ref()
                .is_none_or(|check| batch.incomplete(check))
            {
                self.events
                    .push(s.event("held", "本轮没有完整的独立标注，未采用核对结果"));
                return None;
            }
            if !agrees {
                self.events
                    .push(s.event("withdrawn", "行号或字段与独立核对不一致，已停用"));
                s.stop(s.origin);
                return None;
            }
            // Changed shapes may still be valid literal comparisons, but
            // their validation history no longer proves a reusable method.
            if s.recipe != batch.recipe {
                s.recipe = None
            }
            if s.active() {
                s.updated = round;
                self.events
                    .push(s.event("used", "已与独立核对逐行确认，可打开两份原文"));
                let mut result =
                    json!({"sources":batch.sources,"rows":batch.check,"origin":s.origin});
                if !s.borrowed {
                    if let Some(recipe) = s.recipe {
                        result["recipe"] = json!(recipe);
                    }
                }
                return Some(result);
            }
            if s.training.contains(&batch.stamp) {
                self.events
                    .push(s.event("held", "同编号的核对内容未变，不增加验证次数"));
                return None;
            }
            s.training.push(batch.stamp);
            s.updated = round;
            self.events.push(if s.active() {
                s.event("activated", "两批新材料均通过盲测，下次核对时启用")
            } else {
                s.event("tested", "两份清单与独立标注一致，等待另一批新材料")
            });
        } else if agrees
            && self.entries.len() < MAX_ENTRIES
            && !self.entries.iter().any(|e| e.origin == origin)
            && (!batch.check.different.is_empty()
                || !batch.check.left.is_empty()
                || !batch.check.right.is_empty())
        {
            let s = Pairing {
                recipe: batch.recipe,
                borrowed: batch.borrowed,
                key: batch.check.key,
                field: batch.check.field,
                origin,
                created: round,
                updated: round,
                training: vec![batch.stamp],
                stopped: false,
            };
            self.events.push(s.event(
                "created",
                if s.borrowed {
                    "借用了其他目标的核对方法。已用本目标的清单重新核对，等待两批新材料独立验证"
                } else {
                    "已核对两份清单的编号、差异与缺项，等待两批新材料验证"
                },
            ));
            self.pairing = Some(s);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lists(a: &str, b: &str) -> [Snapshot; 2] {
        [(14, "左", a), (27, "右", b)].map(|(head, label, text)| Snapshot {
            head,
            label: label.into(),
            text: text.into(),
        })
    }
    fn sample(a: &str, b: &str) -> Option<Comparison> {
        Comparison::compute(&lists(a, b), "按订单号核对金额", "")
    }
    const LEFT: &str = "订单号=AA3 金额=19\r\n\r\n订单号=AA2 金额=01\n订单号=AA1 金额=2";
    const RIGHT: &str = "金额=1 订单号:AA2\n订单号：AA30 金额=19\n订单号=AA1 金额=2";
    fn labels() -> Value {
        json!({"key":"订单号","field":"金额","same":[[4,3]],"different":[[3,1]],"left":[1],"right":[2]})
    }

    #[test]
    fn borrowed_match_needs_one_unambiguous_key_and_a_typed_method() {
        let a = "货品编码=KB1 数量=25\n货品编码=KB2 数量=3";
        let b = "货品编码=KB1 数量=26\n货品编码=KB3 数量=3";
        let target = "比对两份库存清单的数量差异";
        let methods = [Recipe::MixedNumberV1];
        let check = |t, other: &str, recipes: &[Recipe]| {
            Comparison::prepare(&lists(a, other), t, "", recipes)
        };
        assert!(check(target, b, &methods).unwrap().borrowed);
        assert!(check(target, b, &[]).is_none());
        assert!(check(target, b, &[Recipe::DigitsNumberV1, Recipe::MixedTextV1]).is_none());
        assert!(
            !check("按货品编码比对两份清单数量", b, &methods)
                .unwrap()
                .borrowed
        );
        for t in [
            "比对两份清单",
            "统计两份清单数量",
            "比对数量",
            "按名称比对两份清单数量",
            "比对两份清单数量，忽略编号",
        ] {
            assert!(check(t, b, &methods).is_none());
        }
        for other in [
            b.replace("KB3", "33"),
            b.replace("KB3", "KB1"),
            b.replace("=26", "=少量"),
            b.replace("KB3", "KB3 批次号=3"),
            b.replace("货品编码=KB3", ""),
            b.replace("货品编码", "料号"),
        ] {
            assert!(check(target, &other, &methods).is_none());
        }
        assert_eq!(Recipe::classify("002", "在库"), Some(Recipe::DigitsTextV1));
        assert_eq!(
            Recipe::classify("002", "-0.25"),
            Some(Recipe::DigitsNumberV1)
        );
        assert_eq!(Recipe::classify("KB2", "3件"), None);
    }

    #[test]
    fn uses_original_lines_full_ids_and_literal_values() {
        let result = sample(LEFT, RIGHT).unwrap();
        assert_eq!(json!(result.check), labels());
        let text = "订单号=aa1 金额=2\n订单号=AA2 金额=01";
        assert_eq!(sample(LEFT, text).unwrap().check.left, [1, 4]);
        let renamed = lists(
            "工号=0001 班次=夜班\n工号=0020 班次=白班",
            "工号=0020 班次=白班\n工号=0001 班次=夜班候补",
        );
        let c = Comparison::compute(&renamed, "按工号核对", "对照班次").unwrap();
        assert_eq!(c.check.different, [[1, 2]]);
        assert_eq!(c.check.same, [[2, 1]]);
        assert!(Comparison::compute(&renamed, "按工号核对", "").is_none());
    }

    #[test]
    fn abstains_on_ambiguous_or_incomplete_tables() {
        for bad in [
            "订单号=AA3 金额=19\n订单号=AA3 金额=19",
            "订单号=AA3 金额=19\n订单号=AA3 金额=20",
            "订单号=AA1 金额=2\n订单号=AA2",
            "订单号=AA1 金额=2\n金额=19",
            "订单号=AA1 订单号=AA2 金额=2",
            "订单号=AA1 金额=2 金额=3",
            "订单号=AA1 金额=2\n#忽略下一行",
            "订单号=AA10 金额=2",
            "货架号=AA3 金额=19",
            "订单号=AA3 金额=19\n订单号=--1 金额=20",
            "订单号=AA3 金额=19\n订单号=缺失 金额=20",
            "订单号=AA3 金额=19\n订单号=222.0 金额=20",
        ] {
            assert!(sample(LEFT, bad).is_none(), "{bad}");
            assert!(sample(bad, LEFT).is_none(), "{bad}");
        }
        let many = (0..33)
            .map(|i| format!("订单号=AA{i} 金额=2"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(sample(LEFT, &many).is_none());
        assert!(sample(LEFT, &format!("{}{}", "\n".repeat(128), RIGHT)).is_none());
        let ambiguous = lists(
            "订单号=AA3 批次号=TT9 金额=19 状态=正常",
            "订单号=AA3 批次号=TT9 金额=20 状态=正常",
        );
        assert!(Comparison::compute(&ambiguous, "按订单号和批次号核对金额", "").is_none());
        assert!(Comparison::compute(&ambiguous, "按订单号核对金额和状态", "").is_none());
        assert!(Comparison::compute(&ambiguous[..1], "按订单号核对金额", "").is_none());
    }

    #[test]
    fn partial_rows_are_not_contradictions_or_successes() {
        let data = sample(LEFT, RIGHT).unwrap();
        let mut pending = labels();
        pending["same"] = json!([]);
        assert!(data.needs_coverage_review(&pending, &Value::Null));
        for (key, value) in [
            ("key", json!("货品编码")),
            ("different", json!([[3, 1], [3, 1]])),
            ("left", json!([4])),
            ("same", json!([[4, 3]])),
            ("right", Value::Null),
        ] {
            let mut other = pending.clone();
            other[key] = value;
            assert!(!data.needs_coverage_review(&other, &Value::Null));
        }
        let mut book = Library::default();
        book.verify_pair(sample(LEFT, RIGHT).unwrap(), &labels(), 2, 80);
        assert!(book.verify_pair(data, &pending, 3, 81).is_none());
        assert_eq!(book.events[1]["action"], "held");
        let skill = book.pairing.unwrap();
        assert!(!skill.stopped);
        assert_eq!(skill.training.len(), 1);
        assert_eq!(skill.updated, 2);
    }

    #[test]
    fn legacy_pair_stays_local_without_type_evidence() {
        let old = json!({"key":"订单号","field":"金额","training":["a","b","c"],
            "origin":1,"created":2,"updated":4,"stopped":false});
        let data = sample(LEFT, RIGHT).unwrap();
        let mut book = Library::default();
        assert!(book.begin_pair(old, Some(&data), 5));
        assert!(book.suggest_pair(&mut json!({})));
        let result = book.verify_pair(data, &labels(), 5, 88).unwrap();
        assert!(result.get("recipe").is_none());
    }

    #[test]
    fn repeated_evidence_never_promotes_and_disagreement_withdraws() {
        let mut book = Library::default();
        let data = sample(LEFT, RIGHT).unwrap();
        assert!(book.begin_pair(Value::Null, Some(&data), 1));
        let mut wrong = labels();
        wrong["same"] = json!([[3, 3]]);
        assert!(book.verify_pair(data, &wrong, 1, 75).is_none());
        assert!(book.pairing.is_none());
        book.verify_pair(sample(LEFT, RIGHT).unwrap(), &labels(), 2, 80);
        assert_eq!(book.events[0]["action"], "created");
        let mut state = json!(book)["pairing"].clone();
        assert!(!state.to_string().contains("AA1"));
        assert!(!state.to_string().contains("金额=19"));
        for n in 3..=7 {
            let (a, b) = match n {
                3 => (LEFT.replace("AA3", "AA9"), RIGHT.replace("AA30", "AA90")),
                4 => (LEFT.replace("AA1", "BB4"), RIGHT.replace("AA1", "BB4")),
                5 => (LEFT.replace("AA1", "CC5"), RIGHT.replace("AA1", "CC5")),
                _ => (LEFT.into(), RIGHT.into()),
            };
            let data = sample(&a, &b).unwrap();
            let mut next = Library::default();
            assert!(next.begin_pair(state, Some(&data), n));
            let mut plan = json!({});
            assert_eq!(next.suggest_pair(&mut plan), n >= 6);
            let check = match n {
                6 => Value::Null,
                7 => wrong.clone(),
                _ => labels(),
            };
            assert!(next.verify_pair(data, &check, n, 99).is_none());
            assert_eq!(
                next.events[0]["action"],
                ["held", "tested", "activated", "held", "withdrawn"][n as usize - 3]
            );
            state = json!(next)["pairing"].clone();
        }
        assert!(state["stopped"] == true);
        assert!(!book.begin_pair(state, Some(&sample(LEFT, RIGHT).unwrap()), 8));
        assert!(!book.suggest_pair(&mut json!({})));
    }
}
