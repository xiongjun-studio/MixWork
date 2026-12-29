//! One read-only inventory per goal round. Names, channel states and skill
//! bindings are host-owned. A selection cannot introduce a program or path.
use super::*;

pub(super) const CHANNEL_STATES: &str = "\n渠道状态由本机提供。not_connected 表示尚未接入，可由用户添加；waiting 表示已接入但尚未就绪；ready 表示已接入并提供了快照，不代表凭证齐全；paused 表示已暂停；full 表示无新增名额。对用户只使用渠道中文名称和自然说法，如「还没有接收渠道」，不列举无关渠道，不在正文、原因或建议里写内部字段名、状态码和步骤编号。";
pub(super) const PLAN: &str = r#"
capabilities 是本轮能力清单。先检查已授权材料、方法和适用技能。tool 和 method 沿用成员原字段。需要已启用的 learned 技能时，可用 {"key":"成员名","useSkill":"L1"} 替代该成员的完整分工，只能引用本轮提供的编号。CLI 由系统按原授权调用，不能自行指定或切换。渠道只提供已收到的快照，不能主动访问外部系统。
只有缺少明确材料且需要人提供来源时，才可额外返回 sourceRequest，例如 {"kind":"inbox","need":"承运人签收回执","purpose":"核对签收时间"}。kind 必须是清单中的 channel 编号。优先复用已有渠道，file 用于本机文本文件，inbox 用于外部工具或人投递快照，workspace 仅含本机运行统计。不要提供路径、命令、令牌或假定已获授权。可自行推进时不申请。缺少材料时直接用一两句话说明还缺什么和下一步，不要反复解释。"#;

pub(super) const REVIEW: &str = r#"
根据本机提供的 sourceStatus 核对答复中的渠道状态及 sourceRequest 是否确有需要、现有材料无法满足且对应来源适用。仅在需要等待新材料时返回 "sourceOk":true 和 "outcome":"wait"，其他情况 sourceOk 为 false。不要再发 accessRequest 或要求裁决。建议不会自动授权，也不是已取得的证据。"#;

pub(super) const METHODS: &[(&str, &str)] = &[
    (
        "clarify",
        "区分原话、事实和假设。指出能缩小歧义的一条具体证据。",
    ),
    (
        "challenge",
        "寻找使首选解释失效的反例，给出可能受损的一方与停止条件。",
    ),
    (
        "compare",
        "用相同的验收标准比较两种可行安排，说明代价和可逆性。",
    ),
    (
        "verify",
        "从输入追到可观察的结果，给出可以判定通过或失败的最小检查。",
    ),
];

#[derive(Serialize)]
pub(crate) struct Channel {
    pub id: &'static str,
    pub label: &'static str,
    pub state: &'static str,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    kind: String,
    need: String,
    purpose: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Selection {
    key: String,
    use_skill: String,
}

#[derive(Serialize)]
pub(super) struct Catalog {
    tool: Vec<Descriptor>,
    method: Vec<Descriptor>,
    learned: Vec<Descriptor>,
    channel: Vec<Channel>,
    cli: Vec<Descriptor>,
    #[serde(skip)]
    bindings: Vec<Value>,
}

#[derive(Serialize)]
struct Descriptor {
    id: String,
    label: String,
}

impl Descriptor {
    fn new(id: &str, label: &str) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

impl Catalog {
    pub fn new(
        tools: &[&str],
        bindings: Vec<Value>,
        channel: Vec<Channel>,
        reviewer: bool,
    ) -> Self {
        let tool = tools::TOOLS
            .iter()
            .filter(|(id, _)| tools.contains(id))
            .map(|(id, label)| Descriptor::new(id, label))
            .collect();
        let method = METHODS
            .iter()
            .map(|(id, label)| Descriptor::new(id, label))
            .collect();
        let learned = bindings
            .iter()
            .enumerate()
            .map(|(i, s)| {
                Descriptor::new(
                    &format!("L{}", i + 1),
                    s["focus"].as_str().unwrap_or_default(),
                )
            })
            .collect();
        let mut cli = vec![Descriptor::new("primary", "规划、只读分析及复核")];
        if reviewer {
            cli.push(Descriptor::new("review", "遇到分歧等情况时按授权交叉复核"));
        }
        Self {
            tool,
            method,
            learned,
            channel,
            cli,
            bindings,
        }
    }

    // Expand only the shorthand. The full plan still passes the standard
    // checks for tool permissions, number of members and conflicting roles.
    pub fn resolve(&self, plan: &mut Value) -> Result<()> {
        if let Some(members) = plan.get_mut("members").and_then(Value::as_array_mut) {
            for row in members {
                self.expand(row)?;
            }
        }
        if let Some(row) = plan.get_mut("reserve") {
            self.expand(row)?;
        }
        Ok(())
    }

    fn expand(&self, row: &mut Value) -> Result<()> {
        if row.get("useSkill").is_none() {
            return Ok(());
        }
        let selected: Selection = decode(row.clone(), "技能选择")?;
        let index = self
            .learned
            .iter()
            .position(|s| s.id == selected.use_skill)
            .context("所选技能在本轮不可用，未执行该分工")?;
        *row = self.bindings[index].clone();
        row["key"] = json!(selected.key);
        Ok(())
    }

    pub fn request(&self, raw: &Value) -> Option<(&Channel, Request)> {
        let r: Request = serde_json::from_value(raw.clone()).ok()?;
        if !short(&r.need, 80)
            || !short(&r.purpose, 160)
            || r.need
                .chars()
                .chain(r.purpose.chars())
                .any(char::is_control)
        {
            return None;
        }
        let channel = self
            .channel
            .iter()
            .find(|channel| channel.id == r.kind && channel.state != "full")?;
        Some((channel, r))
    }

    pub fn snapshot(&self, reports: &[Value], cross: bool, events: &[Value]) -> Value {
        let mut used = vec!["cli.primary".to_string()];
        if cross {
            used.push("cli.review".into());
        }
        for r in reports {
            for (group, field) in [("tool", "tool"), ("method", "skill")] {
                if let Some(id) = r["task"][field].as_str() {
                    let key = format!("{group}.{id}");
                    if !used.contains(&key) {
                        used.push(key);
                    }
                }
            }
        }
        // Eligibility does not imply use. A skill must have matched the
        // member's independent check on this batch.
        for (binding, d) in self.bindings.iter().zip(&self.learned) {
            if events.iter().any(|e| {
                e["action"] == "used"
                    && e["focus"] == binding["focus"]
                    && e["skill"] == binding["skill"]
            }) {
                used.push(format!("learned.{}", d.id));
            }
        }
        json!({"available":self,"used":used})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_cannot_supply_tool_overrides_or_grant_missing_skills() -> Result<()> {
        let binding = json!({"focus":"核查交接","tool":"input","skill":"verify"});
        let catalog = Catalog::new(&["input"], vec![binding.clone()], vec![], true);
        let mut plan = json!({"reserve":{"key":"核对","useSkill":"L1"}});
        catalog.resolve(&mut plan)?;
        assert_eq!(plan["reserve"]["tool"], "input");
        assert_eq!(plan["reserve"]["focus"], binding["focus"]);
        assert!(catalog
            .resolve(&mut json!({"members":[{"key":"A","useSkill":"L1","tool":"results"}]}))
            .is_err());
        assert!(catalog
            .resolve(&mut json!({"members":[{"key":"A","useSkill":"L2"}]}))
            .is_err());
        let mut malformed = json!([]);
        catalog.resolve(&mut malformed)?;
        assert_eq!(malformed, json!([]));
        assert_eq!(
            catalog.snapshot(&[], false, &[])["used"],
            json!(["cli.primary"])
        );
        Ok(())
    }

    #[test]
    fn only_supported_sources_with_room_are_suggested() {
        let catalog = Catalog::new(
            &[],
            vec![],
            vec![
                Channel {
                    id: "file",
                    label: "文件",
                    state: "full",
                },
                Channel {
                    id: "inbox",
                    label: "本机接收",
                    state: "paused",
                },
            ],
            false,
        );
        let request = json!({"kind":"inbox","need":"回执","purpose":"查看时间"});
        assert!(catalog.request(&request).is_some());
        for bad in [
            json!({"kind":"file"}),
            json!({"kind":"unknown"}),
            json!({"command":"x"}),
            json!({"purpose":"  "}),
            json!({"need":"x".repeat(81)}),
        ] {
            let mut r = request.clone();
            r.as_object_mut()
                .unwrap()
                .extend(bad.as_object().unwrap().clone());
            assert!(catalog.request(&r).is_none());
        }
    }
}
