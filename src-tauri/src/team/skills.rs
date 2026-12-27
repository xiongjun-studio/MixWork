//! Per-conversation, per-provider procedures. A recipe is a bounded literal
//! predicate, never an executable or a model instruction. Only committed
//! team_round snapshots are opened, including a recovered final receipt.
use super::*;

const MAX_ENTRIES: usize = 8;
const MAX_LINES: usize = 128;
const NEEDED: u8 = 2;

pub(super) const LABEL: &str = "请完整返回 selectedLines 和 quote。逐行筛选时，selectedLines 为全部命中行号的升序整数数组，最多 32 项，没有命中填 []。quote 只摘录第一条命中行的原文，限一行，不能跨行、拼接或加行号。无命中时摘录一条可定位的原文。任务不适合逐行筛选、无法确定或超过上限时，selectedLines 填 null。";
pub(super) const AUTHOR: &str = r#"在同一复核 JSON 中填写 skillProposal。若有 lineSource 和成员的 selectedLines，检查是否可提炼一条可复用的字面筛选规则。当存在真实正反例、可准确重现该成员的全部标注且其贡献获认可时，给出对象 {"member":"成员 key","name":"简明名称","reason":"解决的遗漏","all":["必须同时出现的原文短语"],"except":["任一出现就排除的原文短语"],"hit":1,"miss":2}。hit 是命中行号，miss 是包含所有必需短语且因例外被排除的行号。每组 1 至 3 个短语，每个 1 至 24 字。只提炼本批已证实的部分，每个排除词必须出现在本批含所有必需短语的反例中。目标或历史提及但本批未见的例外留待后续验证。行号按实际位置填写。无可靠规则时填 null。不得申请执行代码、读写文件或自行接入新工具。确实需要额外访问时，可改为返回 accessRequest 对象 {"need":"需要评估的数据来源","purpose":"现有材料缺少什么"} 提交人工裁决，已裁决的请求不要重复提出。"#;

#[derive(Serialize)]
pub(super) struct Sheet<'a> {
    seq: i64,
    part: &'static str,
    rows: Vec<&'a str>,
    #[serde(skip)]
    digest: String,
}
impl<'a> Sheet<'a> {
    pub fn current(
        input: &str,
        sources: &'a [Source],
        fragments: &'a HashMap<i64, Vec<String>>,
    ) -> Option<Self> {
        // Never fall back to older, truncated history or a generated task.
        let source = sources
            .first()
            .filter(|s| s.kind == "input" && s.text == input)?;
        let (part, text) = match fragments.get(&source.seq) {
            None => ("input", source.text.as_str()),
            Some(parts) => {
                if let Some(text) = parts.first().filter(|s| !s.trim().is_empty()) {
                    ("sample", text.as_str())
                } else {
                    ("note", parts.get(1)?.as_str())
                }
            }
        };
        let rows: Vec<_> = text.lines().take(MAX_LINES + 1).collect();
        if rows.len() > MAX_LINES
            || rows.iter().filter(|l| !l.trim().is_empty()).count() < 2
            || rows.iter().any(|l| l.chars().count() > 160)
            || !source.text.contains(text)
        {
            return None;
        }
        Some(Self {
            seq: source.seq,
            part,
            rows,
            digest: learning::fingerprint(text),
        })
    }

    pub fn is_sample(&self) -> bool {
        self.part == "sample"
    }

    fn line(&self, n: usize) -> Option<&str> {
        self.rows
            .get(n.checked_sub(1)?)
            .copied()
            .filter(|s| !s.trim().is_empty())
    }
    fn label(&self, r: &Value) -> Option<Vec<usize>> {
        if r["task"]["tool"] != "input" || r["evidence"] != self.seq || r["material"] != self.digest
        {
            return None;
        }
        let expected: Vec<usize> = serde_json::from_value(r["selectedLines"].clone()).ok()?;
        if expected.len() > 32
            || expected.windows(2).any(|w| w[0] >= w[1])
            || expected.iter().any(|&n| self.line(n).is_none())
        {
            return None;
        }
        let quote = r["opinion"]["quote"].as_str()?;
        let mut matching = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains(quote));
        let i = matching.next()?.0 + 1;
        if matching.next().is_some() || (!expected.is_empty() && !expected.contains(&i)) {
            return None;
        }
        Some(expected)
    }
}

// Models sometimes cite several witnesses for a single predicate. Every
// citation must hold, even when the first one would suffice for replay.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Citations {
    One(usize),
    Many(Vec<usize>),
}

impl Citations {
    fn numbers(&self) -> Result<&[usize]> {
        let rows = match self {
            Self::One(n) => std::slice::from_ref(n),
            Self::Many(ns) => ns.as_slice(),
        };
        ensure!(
            (1..=MAX_LINES).contains(&rows.len()) && rows.windows(2).all(|p| p[0] < p[1]),
            "示例行号应为单个整数或不重复的升序行号列表"
        );
        Ok(rows)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    member: String,
    name: String,
    reason: String,
    all: Vec<String>,
    except: Vec<String>,
    hit: Citations,
    miss: Citations,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    all: Vec<String>,
    except: Vec<String>,
}
impl Rule {
    fn valid(&self) -> bool {
        let mut words = HashSet::new();
        (1..=3).contains(&self.all.len())
            && (1..=3).contains(&self.except.len())
            && self.all.iter().chain(&self.except).all(|s| {
                short(s, 24) && s.trim() == s && !s.chars().any(char::is_control) && words.insert(s)
            })
    }
    fn includes(&self, line: &str) -> bool {
        self.all.iter().all(|x| line.contains(x))
    }
    fn matches(&self, line: &str) -> bool {
        self.includes(line) && !self.except.iter().any(|x| line.contains(x))
    }
    fn select(&self, sheet: &Sheet) -> Vec<usize> {
        sheet
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, line)| self.matches(line).then_some(i + 1))
            .collect()
    }
    fn cases(&self) -> Result<Vec<Value>> {
        // Perturb a minimal positive case, remove every required term and
        // introduce each exception separately. No generated case earns credit.
        let base = self.all.join(" ");
        let mut cases = vec![];
        let mut add = |line: String, want: bool| -> Result<()> {
            ensure!(
                self.matches(&line) == want,
                "合成反例未通过，条件有冲突或冗余"
            );
            cases.push(json!({"text":line,"expected":want}));
            Ok(())
        };
        add(base.clone(), true)?;
        for term in &self.all {
            add(
                self.all
                    .iter()
                    .filter(|x| *x != term)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" "),
                false,
            )?;
        }
        for term in &self.except {
            add(format!("{base} {term}"), false)?;
        }
        Ok(cases)
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    name: String,
    focus: String,
    skill: String,
    part: String,
    rule: Rule,
    origin: i64,
    created: u64,
    updated: u64,
    passed: u8,
    training: Vec<String>,
    witnesses: Vec<(String, bool)>,
}
impl Entry {
    fn applies(&self, r: &Value, sheet: &Sheet) -> bool {
        self.part == sheet.part
            && r["task"]["tool"] == "input"
            && r["task"]["skill"] == self.skill
            && r["task"]["focus"]
                .as_str()
                .is_some_and(|s| s.trim() == self.focus)
    }
    fn id(&self) -> String {
        format!(
            "{:x}",
            Sha256::digest(json!([self.focus, self.skill, self.part, self.rule]).to_string())
        )
    }
    fn event(&self, kind: &str, reason: &str) -> Value {
        json!({"action":kind,"reason":reason,"name":self.name,"focus":self.focus,"skill":self.skill,"part":self.part,
            "rule":self.rule,"origin":self.origin,"created":self.created,"passed":self.passed,"required":NEEDED})
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Library {
    decision: i64,
    entries: Vec<Entry>,
    withdrawn: Vec<String>,
    #[serde(skip)]
    pub events: Vec<Value>,
}
impl Library {
    pub fn load(snapshot: &Value, decision: i64, round: u64) -> Result<Self> {
        let mut book: Self = if snapshot.is_null() {
            Self::default()
        } else {
            decode(snapshot.clone(), "本地技能库")?
        };
        ensure!(
            book.entries.len() <= MAX_ENTRIES && book.withdrawn.len() <= 32,
            "技能库超出约定范围"
        );
        let revised = book.decision != decision;
        if revised {
            book.withdrawn.clear();
            book.decision = decision;
        }
        book.entries.retain(|e| {
            let reason = if revised {
                "人工裁决已更新，停止沿用旧方法"
            } else if !e.rule.valid() || e.updated >= round || e.passed > NEEDED {
                "保存的规则无效，恢复内置方法"
            } else if round - e.updated > WINDOW as u64 {
                "超过 12 轮没有新验证，恢复内置方法"
            } else {
                return true;
            };
            book.events.push(e.event("expired", reason));
            false
        });
        Ok(book)
    }

    // Expose only the scope of already activated skills. The coordinator can
    // request independent labels without learning a predicate or its output.
    pub fn available(&self, sheet: &Sheet) -> Vec<Value> {
        self.entries
            .iter()
            .filter(|e| e.part == sheet.part && e.passed == NEEDED)
            .map(|e| json!({"focus":e.focus,"skill":e.skill,"tool":"input"}))
            .collect()
    }

    // Member labels are collected BEFORE computing the suggestion. No rule,
    // training examples, or trial output is placed in the member prompt.
    pub fn compare(&self, r: &mut Value, sheet: &Sheet) {
        let Some(e) = self.entries.iter().find(|e| e.applies(r, sheet)) else {
            return;
        };
        let actual = e.rule.select(sheet);
        let expected = sheet.label(r);
        let used = e.passed == NEEDED && expected.as_ref() == Some(&actual);
        r["inspection"] =
            json!({"actual":actual,"expected":expected,"used":used,"created":e.created});
        if used {
            r["skillResult"] = json!({"source":sheet.seq,"part":sheet.part,"lines":actual});
        }
    }

    pub fn finish(
        &mut self,
        round: u64,
        sheet: Option<&Sheet>,
        reports: &[Value],
        proposal: &Value,
    ) {
        let Some(sheet) = sheet else {
            if !proposal.is_null() {
                self.reject("没有可用于验证的当轮原始材料");
            }
            return;
        };
        let mut blocked = HashSet::new();
        let mut repair = None;
        self.entries.retain_mut(|entry| {
            let Some(r) = reports.iter().find(|r| entry.applies(r, sheet)) else {
                return true;
            };
            blocked.insert(r["task"]["key"].clone());
            let test = &r["inspection"];
            let conflict = test["expected"].is_array() && test["actual"] != test["expected"];
            let failed = conflict || r["learning"] == "miss";
            let quote = learning::fingerprint(r["opinion"]["quote"].as_str().unwrap_or_default());
            let fresh = r["learning"] == "useful"
                && !entry.training.contains(&sheet.digest)
                && !entry.training.contains(&quote)
                && test["expected"].as_array().is_some_and(|v| !v.is_empty());
            let (action, reason) = if failed {
                if conflict && fresh && r["task"]["key"] == proposal["member"] {
                    repair = Some(entry.clone());
                }
                if self.withdrawn.len() == 32 {
                    self.withdrawn.remove(0);
                }
                self.withdrawn.push(entry.id());
                (
                    "withdrawn",
                    if conflict {
                        "行号与独立核对不符，停用并恢复内置方法"
                    } else {
                        "本次贡献未获认可，停用并恢复内置方法"
                    },
                )
            } else if !fresh && test["used"] == true {
                ("used", "行号已交给本轮负责人，本次未增加验证次数")
            } else if !fresh {
                ("held", "没有可独立验证的新命中，不增加通过次数")
            } else {
                entry.updated = round;
                if entry.passed == NEEDED {
                    ("used", "已核对行号，结果交给本轮负责人")
                } else {
                    entry.training.extend([sheet.digest.clone(), quote]);
                    entry.passed += 1;
                    if entry.passed == NEEDED {
                        ("activated", "两份新材料均通过盲测，下次核对时启用")
                    } else {
                        ("tested", "与独立核对一致，继续等待另一份新材料")
                    }
                }
            };
            let mut event = entry.event(action, reason);
            event["test"] = test.clone();
            event["evidence"] = json!(sheet.seq);
            self.events.push(event);
            !failed
        });
        if proposal.is_null() || (repair.is_none() && blocked.contains(&proposal["member"])) {
            return;
        }
        if let Err(e) = self.propose(round, sheet, reports, proposal, repair.as_ref()) {
            self.reject(&e.to_string());
        }
    }

    pub fn reject(&mut self, reason: &str) {
        self.events
            .push(json!({"action":"rejected","reason":reason}));
    }

    fn propose(
        &mut self,
        round: u64,
        sheet: &Sheet,
        reports: &[Value],
        proposal: &Value,
        repair: Option<&Entry>,
    ) -> Result<()> {
        let p: Proposal = serde_json::from_value(proposal.clone()).context("技能提议格式无效")?;
        ensure!(
            short(&p.name, 32) && short(&p.reason, 240) && !p.name.chars().any(char::is_control),
            "技能名称或用途无效"
        );
        let r = reports
            .iter()
            .find(|r| r["task"]["key"] == p.member)
            .context("未知的提议成员")?;
        ensure!(r["learning"] == "useful", "提议缺少经复核认可的新证据");
        let labels = sheet.label(r).context("缺少能定位到原始材料的独立行号")?;
        let mut rule = Rule {
            all: p.all,
            except: p.except,
        };
        ensure!(rule.valid(), "规则只能使用两组有限的原文短语");
        rule.all.sort();
        rule.except.sort();
        let hits = p.hit.numbers()?;
        let misses = p.miss.numbers()?;
        let mut witnesses = vec![];
        let mut training = vec![];
        if let Some(old) = repair {
            ensure!(
                rule.all == old.rule.all
                    && rule
                        .except
                        .iter()
                        .any(|term| !old.rule.except.contains(term)),
                "修订需要保留原命中条件并补充新的例外"
            );
            rule.except.extend(old.rule.except.iter().cloned());
            rule.except.sort();
            rule.except.dedup();
            ensure!(
                rule.valid()
                    && old
                        .witnesses
                        .iter()
                        .all(|(text, want)| rule.matches(text) == *want),
                "修订超出规则范围或未通过旧样本回放"
            );
            witnesses.clone_from(&old.witnesses);
            training.clone_from(&old.training);
        }
        ensure!(
            hits.iter()
                .all(|&n| sheet.line(n).is_some_and(|line| rule.matches(line)))
                && misses.iter().all(|&n| sheet
                    .line(n)
                    .is_some_and(|line| rule.includes(line) && !rule.matches(line)))
                && rule.select(sheet) == labels,
            "提议未能重现原文的正反例或完整行号"
        );
        // Store a bounded regression set: one positive and one example per
        // exclusion. The event below retains all verified row numbers.
        witnesses.push((
            sheet.line(hits[0]).context("正例行号无效")?.to_owned(),
            true,
        ));
        for word in &rule.except {
            if witnesses.iter().any(|(s, yes)| !*yes && s.contains(word)) {
                continue;
            }
            let line = sheet
                .rows
                .iter()
                .find(|s| rule.includes(s) && s.contains(word))
                .context("排除条件没有原文依据")?;
            witnesses.push((line.to_string(), false));
        }
        let tests = rule.cases()?;
        ensure!(self.entries.len() < MAX_ENTRIES, "本事项可用的技能名额已满");
        training.extend([
            sheet.digest.clone(),
            learning::fingerprint(r["opinion"]["quote"].as_str().unwrap_or_default()),
        ]);
        let entry = Entry {
            name: p.name,
            focus: r["task"]["focus"]
                .as_str()
                .unwrap_or_default()
                .trim()
                .into(),
            skill: r["task"]["skill"].as_str().unwrap_or_default().into(),
            part: sheet.part.into(),
            rule,
            origin: sheet.seq,
            created: round,
            updated: round,
            passed: 0,
            training,
            witnesses,
        };
        ensure!(
            !self.withdrawn.contains(&entry.id()),
            "同一规则已撤回，需要不同的核对方法"
        );
        let mut event = entry.event("created", &p.reason);
        if let Some(old) = repair {
            event["action"] = json!("revised");
            event["replaces"] = json!(old.created);
            event["replayed"] = json!(old.witnesses.len());
        }
        event["cases"] = json!(tests);
        event["hit"] = json!(p.hit);
        event["miss"] = json!(p.miss);
        self.entries.push(entry);
        self.events.push(event);
        Ok(())
    }
}

pub(crate) fn disable_skill(snapshot: &Value, origin: i64, decision: i64) -> Result<Value> {
    let mut book: Library = decode(snapshot.clone(), "本地技能库")?;
    ensure!(book.decision == decision, "裁决已变化，请刷新后再试");
    let pos = book
        .entries
        .iter()
        .position(|e| e.origin == origin)
        .context("技能已停用或版本已更新")?;
    let entry = book.entries.remove(pos);
    if book.withdrawn.len() == 32 {
        book.withdrawn.remove(0);
    }
    book.withdrawn.push(entry.id());
    Ok(json!({"name":entry.name,"origin":origin,"library":book}))
}

// Requests can enter the existing decision queue, never the MCP catalog.
// Confirmation documents intent only. It does not grant an OS capability.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccessRequest {
    need: String,
    purpose: String,
}

impl Library {
    pub fn request_access(&mut self, raw: &Value, answer: &mut Value, decisions: &[&Source]) {
        if raw.is_null() {
            return;
        }
        let Ok(request) = serde_json::from_value::<AccessRequest>(raw.clone()) else {
            self.reject("外部能力提议格式无效，权限未改变");
            return;
        };
        let need = request.need.trim();
        let purpose = request.purpose.trim();
        if !short(need, 80)
            || !short(purpose, 160)
            || need.chars().chain(purpose.chars()).any(char::is_control)
        {
            self.reject("外部能力提议缺少明确的来源或用途，权限未改变");
            return;
        }
        let prefix = format!("是否另行评估接入「{need}」？");
        if answer["question"] != "" || decisions.iter().any(|s| s.text.starts_with(&prefix)) {
            self.reject("已有待处理的问题或相关裁决，未新增权限");
            return;
        }
        answer["question"] = json!(format!(
            "{prefix}{purpose}。本次只登记意见，不授予访问权限。"
        ));
        answer["options"] = json!(["维持当前范围", "登记需求，另行评估"]);
        self.events.push(json!({"action":"requested","reason":format!("申请评估「{need}」，等待人工裁决。当前权限不变。")}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source() -> Source {
        Source {
            seq: 8,
            kind: "input".into(),
            text: "A 未签收\nB 未签收 已作废\nC 已签收".into(),
        }
    }
    fn report() -> Value {
        json!({"task":{"key":"验收","focus":"核对签收","skill":"verify","tool":"input"},
            "learning":"useful","evidence":8,"material":learning::fingerprint(&source().text),
            "opinion":{"quote":"A 未签收"},"selectedLines":[1]})
    }
    fn proposal() -> Value {
        json!({"member":"验收","name":"未签收核对","reason":"排除已作废的记录","all":["未签收"],
            "except":["已作废"],"hit":1,"miss":2})
    }
    fn make(r: Value, p: Value) -> Library {
        let input = source();
        let records = [input.clone()];
        let parts = HashMap::new();
        let sheet = Sheet::current(&input.text, &records, &parts).unwrap();
        let mut book = Library::default();
        book.finish(1, Some(&sheet), &[r], &p);
        book
    }
    #[test]
    fn skill_discovery_respects_training_and_material_boundaries() {
        let mut book = make(report(), proposal());
        let records = [source()];
        let parts = HashMap::new();
        let mut sheet = Sheet::current(&records[0].text, &records, &parts).unwrap();
        assert!(book.available(&sheet).is_empty());
        book.entries[0].passed = NEEDED;
        assert_eq!(
            book.available(&sheet),
            vec![json!({"focus":"核对签收","skill":"verify","tool":"input"})]
        );
        sheet.part = "note";
        assert!(book.available(&sheet).is_empty());
    }
    #[test]
    fn proposals_are_bounded_and_require_real_examples() {
        let book = make(report(), proposal());
        assert_eq!(book.entries.len(), 1);
        assert_eq!(book.events[0]["cases"].as_array().unwrap().len(), 3);
        for (key, val) in [
            ("all", json!([])),
            ("except", json!(["已作废", "想象的例外"])),
            ("command", json!("shell")),
            ("tool", json!("network")),
            ("hit", json!(0)),
            ("miss", json!(3)),
            ("name", json!("x".repeat(33))),
            ("all", json!(["未签收", "签收"])),
        ] {
            let mut p = proposal();
            p[key] = val;
            let bad = make(report(), p);
            assert!(bad.entries.is_empty(), "{key}");
            assert_eq!(bad.events[0]["action"], "rejected");
        }
        for (key, val) in [
            ("evidence", json!(1)),
            ("learning", json!("duplicate")),
            ("learning", json!("miss")),
            ("selectedLines", json!([1, 1])),
            ("selectedLines", json!([1, 2])),
            ("selectedLines", json!([0])),
            ("opinion", json!({"quote":"未签收"})),
            ("material", json!("older")),
        ] {
            let mut r = report();
            r[key] = val;
            assert!(make(r, proposal()).entries.is_empty(), "{key}");
        }
    }
    #[test]
    fn sheet_uses_one_current_fragment_and_no_task_text() {
        let current = Source {
            seq: 9,
            kind: "input".into(),
            text: "任务\n第一行\n第二行\n补充\n第三行\n第四行".into(),
        };
        let items = [current.clone(), source()];
        let mut parts =
            HashMap::from([(9, vec!["第一行\n第二行".into(), "第三行\n第四行".into()])]);
        let sheet = Sheet::current(&current.text, &items, &parts).unwrap();
        assert_eq!(sheet.rows, ["第一行", "第二行"]);
        assert!(Sheet::current("不同输入", &items, &parts).is_none());
        parts.get_mut(&9).unwrap()[0].clear();
        let manual = Sheet::current(&current.text, &items, &parts).unwrap();
        assert_eq!(manual.rows, ["第三行", "第四行"]);
        assert_eq!(manual.part, "note");
        let long = Source {
            seq: 10,
            kind: "input".into(),
            text: "一行\n".repeat(129),
        };
        assert!(Sheet::current(&long.text, std::slice::from_ref(&long), &parts).is_none());
    }
    #[test]
    fn incompatible_scopes_and_stale_trials_are_not_reused() -> Result<()> {
        let book = make(report(), proposal());
        let saved = json!(book);
        assert!(Library::load(&Value::Null, 0, 1)?.entries.is_empty());
        assert!(Library::load(&saved, 1, 2)?.entries.is_empty());
        assert_eq!(Library::load(&saved, 0, 13)?.entries.len(), 1);
        assert!(Library::load(&saved, 0, 14)?.entries.is_empty());
        let input = source();
        let parts = HashMap::new();
        let sheet = Sheet::current(&input.text, std::slice::from_ref(&input), &parts).unwrap();
        for key in ["tool", "skill", "focus"] {
            let mut r = report();
            r["task"][key] = json!("changed");
            book.compare(&mut r, &sheet);
            assert!(r["inspection"].is_null());
        }
        let mut r = report();
        r["task"]["key"] = json!("换人");
        book.compare(&mut r, &sheet);
        assert_eq!(r["inspection"]["expected"], json!([1]));
        assert!(r["skillResult"].is_null());
        let disabled = disable_skill(&saved, 8, 0)?;
        let mut after = Library::load(&disabled["library"], 0, 25)?;
        after.finish(25, Some(&sheet), &[report()], &proposal());
        assert_eq!(after.events[0]["action"], "rejected");
        assert!(after.entries.is_empty());
        Ok(())
    }
    #[test]
    fn every_proposed_hit_and_miss_must_match_the_current_sheet() {
        let input = Source {
            seq: 8,
            kind: "input".into(),
            text: "C57 已签收\nB57 未签收 已作废\nD57 未签收\nA57 未签收".into(),
        };
        let parts = HashMap::new();
        let sheet = Sheet::current(&input.text, std::slice::from_ref(&input), &parts).unwrap();
        let mut r = report();
        r["material"] = json!(sheet.digest);
        r["opinion"]["quote"] = json!("D57 未签收");
        r["selectedLines"] = json!([3, 4]);
        let propose = |hit, miss| {
            let mut book = Library::default();
            let mut p = proposal();
            p["hit"] = hit;
            p["miss"] = miss;
            book.finish(1, Some(&sheet), std::slice::from_ref(&r), &p);
            book
        };
        let good = propose(json!([3, 4]), json!([2]));
        assert_eq!(good.events[0]["hit"], json!([3, 4]));
        assert_eq!(good.events[0]["miss"], json!([2]));
        assert_eq!(good.entries[0].passed, 0);
        for bad in [
            json!([]),
            json!([3, 3]),
            json!([3, 5]),
            json!([2, 3]),
            json!([3, "4"]),
        ] {
            assert!(propose(bad, json!(2)).entries.is_empty());
        }
        for bad in [
            json!([]),
            json!([1, 2]),
            json!([2, 3]),
            json!([2, 5]),
            json!([2, 2]),
        ] {
            assert!(propose(json!(3), bad).entries.is_empty());
        }
    }
    #[test]
    fn adjacent_hits_still_require_one_locatable_quote() {
        let current = Source {
            seq: 9,
            kind: "input".into(),
            text: "C27 已签收\nA27 未签收\nD27 未签收\nB27 未签收 已撤销".into(),
        };
        let parts = HashMap::new();
        let sheet = Sheet::current(&current.text, std::slice::from_ref(&current), &parts).unwrap();
        let mut r = report();
        r["evidence"] = json!(current.seq);
        r["material"] = json!(sheet.digest);
        r["opinion"]["quote"] = json!("A27 未签收\nD27 未签收");
        r["selectedLines"] = json!([2, 3]);
        assert_eq!(sheet.label(&r), None);
        r["opinion"]["quote"] = json!("A27 未签收");
        assert_eq!(sheet.label(&r), Some(vec![2, 3]));
        r["selectedLines"] = json!([3, 4]);
        assert_eq!(sheet.label(&r), None);
    }
    #[test]
    fn training_source_and_missing_labels_cannot_pass_a_trial() {
        let mut book = make(report(), proposal());
        let input = source();
        let parts = HashMap::new();
        let sheet = Sheet::current(&input.text, std::slice::from_ref(&input), &parts).unwrap();
        let mut replay = report();
        book.compare(&mut replay, &sheet);
        book.finish(2, Some(&sheet), &[replay], &Value::Null);
        assert_eq!(book.entries[0].passed, 0);
        let mut missing = report();
        missing["selectedLines"] = Value::Null;
        book.compare(&mut missing, &sheet);
        book.finish(3, Some(&sheet), &[missing], &Value::Null);
        assert_eq!(book.entries[0].passed, 0);
        let mut miss = report();
        miss["learning"] = json!("miss");
        book.compare(&mut miss, &sheet);
        book.finish(4, Some(&sheet), &[miss], &Value::Null);
        assert_eq!(book.events.last().unwrap()["action"], "withdrawn");
        assert!(book.entries.is_empty());
    }
}
