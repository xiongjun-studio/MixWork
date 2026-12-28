//! Offline fixture for trying the real state machine without model charges.
use super::{analysis, json, Value};

fn ordinary(data: &Value) -> Value {
    let input = data["input"].as_str().unwrap_or_default();
    let has = |words: &[&str]| words.iter().any(|w| input.contains(w));
    match data["stage"].as_str() {
        Some("plan") => {
            let mut tasks = Vec::new();
            if has(&["重复", "通知", "催办", "打扰", "太吵", "提醒", "静音"]) {
                let (primary, alternative) = if has(&["核对", "核实", "检查", "次"]) {
                    ("verify", "clarify")
                } else {
                    ("clarify", "verify")
                };
                tasks.push(json!({"key":"打扰来源","focus":"哪些提醒属于重复触达","skill":primary,"tool":"input",
                    "alternatives":[{"skill":alternative,"tool":"input"}]}));
            }
            if has(&["遗漏", "漏", "交接", "重要", "静音", "太吵"]) {
                tasks.push(json!({"key":"遗漏风险","focus":"哪些必要消息可能被误删","skill":"challenge","tool":"input"}));
            }
            if has(&["失败", "测试", "中断", "恢复", "可靠", "验收", "重试"]) {
                tasks.push(json!({"key":"恢复验证","focus":"中断后如何验证原请求的结果","skill":"verify","tool":"input"}));
            }
            if tasks.len() < 3 && has(&["比较", "对比", "取舍", "方案"]) {
                tasks.push(json!({"key":"方案取舍","focus":"按同一标准对照两种选择","skill":"compare","tool":"input"}));
            }
            let reason = if tasks.is_empty() {
                "当前输入未匹配独立核对项，直接整理想法。"
            } else {
                "按本轮输入中的独立问题分配核对任务，各自先看原文。"
            };
            let reserve = (has(&["签收记录"]) && (1..=2).contains(&tasks.len())).then(|| {
                json!({"key":"反例复查","focus":"核对改派前后的签收人是否相同","skill":"challenge","tool":"input"})
            });
            json!({"members":tasks,"reserve":reserve,"reason":reason,"answer":analysis::local_preview(input,&[])})
        }
        Some("member") => {
            let (finding, dissent, next) = match data["task"]["key"].as_str() {
                Some("反例复查") => (
                    "改派前的签收只能说明原接收人已读，不能替代新接收人的确认。",
                    "应先核对改派时间和新接收人的签收记录。",
                    "下一批核对改派后的首次签收。"
                ),
                Some("打扰来源") if data["task"]["skill"]=="verify" => (
                    "逐条对照通知和签收时间，核实同一任务在签收后是否仍有重复触达。",
                    "没有签收时间的记录需要单独核对。",
                    "下次补充签收后再次提醒的条数。",
                ),
                Some("打扰来源") if data["experience"].is_object() && has(&["改派","转交","接手"]) => (
                    "这次出现了交接变化。按任务编号和接收人拆分，先排除转交给新负责人的首次通知，再统计原接收人收到的重复提醒。",
                    "不能仅凭任务编号相同就合并通知。",
                    "下一批记录中，排除改派后还有几次重复提醒？",
                ),
                Some("打扰来源") => (
                    "先用同一任务编号和接收人核对发送记录，区分重复触达与必要更新。",
                    "同一任务的改派不能合并掉。",
                    "下一批样本中，同一事件重复触达了几次？",
                ),
                Some("遗漏风险") => (
                    "把需本人确认的交接单列，对照接手记录逐条检查。",
                    "直接静音可能使关键提醒漏接。",
                    "观察下一轮交接是否出现未签收事项。",
                ),
                Some("方案取舍") => (
                    "保留现状作基线，在同一批样本上回放最小改动，再比较收益。",
                    "仅比较平均值可能掩盖个别损失。",
                    "收集两种方案在相同样本上的差异。",
                ),
                _ => (
                    "模拟回执已写入而对话尚未保存时发生中断，重启后核对结果和命令次数。",
                    "找不到回执无法证明请求没有送达。",
                    "观察下一次中断后能否仅恢复一次。",
                ),
            };
            let check = has(&["签收记录"])
                && has(&["矛盾", "不一致", "冲突"])
                && data["task"]["key"] != "反例复查";
            let dissent = if check {
                "签收记录不一致，可能把改派前的签收当成新接收人已确认。"
            } else {
                dissent
            };
            json!({"finding":finding,"dissent":dissent,"needsCheck":check,"next":next,"quote":input.chars().take(80).collect::<String>(),
                "nominate":data["candidates"][0]["key"]})
        }
        Some("deliver") => {
            let mut answer = analysis::local_preview(input, &[]);
            let reports = data["reports"].as_array().unwrap();
            let findings = reports
                .iter()
                .map(|r| {
                    format!(
                        "{}\n{}\n注意　{}",
                        r["task"]["key"].as_str().unwrap(),
                        r["opinion"]["finding"].as_str().unwrap(),
                        r["opinion"]["dissent"].as_str().unwrap()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            answer["body"]=json!(format!("本地规则演示，未调用模型。\n\n{findings}\n\n建议先用一条脱敏样本验证，不改变现有流程。"));
            answer
        }
        _ => {
            let reports = data["reports"].as_array().unwrap();
            let useful: Vec<_> = reports.iter().map(|r| &r["task"]["key"]).collect();
            let body = data["candidate"]["body"].as_str().unwrap_or_default();
            let ok = reports
                .iter()
                .all(|r| body.contains(r["opinion"]["finding"].as_str().unwrap()));
            json!({"accept":ok,"reason":"本地演示只核对引文和答复是否覆盖各项发现，不评判实际成效。",
                "useful":useful,"next":reports.first().map(|r|r["opinion"]["next"].as_str().unwrap_or_default()).unwrap_or_default()})
        }
    }
}

fn builtin(data: &Value) -> Value {
    let mut answer = ordinary(data);
    let a = &data["assignment"];
    if !a.is_object() {
        return answer;
    }
    let next = a["task"].as_str().unwrap_or_default();
    let sample = a["sample"].as_str().unwrap_or_default();
    if data["stage"] == "member" {
        if let Some(part) = [sample, a["note"].as_str().unwrap_or_default()]
            .into_iter()
            .find(|s| !s.trim().is_empty())
        {
            answer["quote"] = json!(part.trim().chars().take(80).collect::<String>());
        }
    }
    let lines: Vec<_> = sample
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let unique: std::collections::HashSet<_> = lines.iter().collect();
    let pending = lines
        .iter()
        .filter(|s| s.contains("[ ]") || s.contains("待办"))
        .count();
    let choice = choose(a, data["goal"].as_str().unwrap_or_default());
    let first = choice
        .as_ref()
        .and_then(|c| a["discovery"].get(c["hint"].as_u64()?.checked_sub(1)? as usize));
    // The generic chat demo knows a few unrelated scenarios. Never splice
    // those canned opinions into a goal's evidence-based recommendation.
    let direct = a["source"] != "file" && (choice.is_some() || sample.trim().is_empty());
    if data["stage"] == "plan" {
        answer["priority"] = json!(choice);
        if direct {
            answer["members"] = json!([]);
            answer["reserve"] = Value::Null;
            answer["reason"] = if choice.is_some() {
                json!("当前材料可以直接定位疑点，先查原文。")
            } else {
                json!("收到原始记录后再确定核对范围。")
            };
            answer["answer"] =
                json!({"title":"核对观察材料","summary":"等待核实","question":"","options":[]});
        }
    }
    if data["stage"] == "review" && data["priority"].is_object() {
        answer["priorityOk"] = json!(true);
        if let Some(hits) = data["gapMatches"].as_array() {
            answer["related"] = json!(hits.iter().map(|x| &x["id"]).collect::<Vec<_>>());
        }
    }
    let clue = first.map(|item| {
        let focus = match item["kind"].as_str() {
            Some("conflict") => "核对同一字段的不同取值",
            Some("pending") => "核对未勾选的待办",
            _ => "确认重复行是否指向同一件事",
        };
        let positions = item["lines"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("、");
        let source = if a["source"] == "multi" {
            format!("第 {} 份材料", item["source"])
        } else {
            "原文".into()
        };
        format!("{source}第 {positions} 行，建议{focus}。")
    });
    let issue = if !next.is_empty() {
        next
    } else if let Some(focus) = clue.as_deref() {
        focus
    } else {
        match a["source"].as_str() {
            Some("file") => "整理新增材料，检查重复记录",
            Some("workspace") => "核对本机分析的完成与中断情况",
            _ => "为当前目标提出一个最小验证办法",
        }
    };
    let observation=match a["source"].as_str(){
        Some("file") if !next.is_empty()=>format!("交叉检查发现 {pending} 行包含待办标记（[ ] 或「待办」）。相同文本仅表示内容相同，不能直接判断是否已处理。"),
        Some("file")=>format!("观察到 {} 行非空文本，其中有 {} 行与前文完全重复。",lines.len(),lines.len()-unique.len()),
        Some("workspace")=>sample.to_owned(),
        _ if !next.is_empty()=>"反例检查清单\n用一条不符合预期的样本，核对现有方法是否能发现遗漏。保留样本、预期与实际差异，缺少样本时保持待验证。".to_owned(),
        _ if !sample.is_empty()=>"已收到观察材料，需要结合业务记录核实结果。".to_owned(),
        _=>"已整理目标，仍需要实际样本才能判断是否达成。".to_owned()
    };
    let observation = match clue.as_deref() {
        Some(focus) if direct => format!(
            "{focus}\n{}",
            choice
                .as_ref()
                .and_then(|c| c["why"].as_str())
                .unwrap_or_default()
        ),
        Some(focus) => format!("{observation}\n{focus}"),
        None if direct && a["note"] == "" => {
            "已建立目标。请在下方补充一份实际记录，或在目标详情中添加信息渠道。".to_owned()
        }
        None if direct => {
            "已收到补充说明。需要核对具体原文时，可在目标详情中添加文件或本机接收渠道。".to_owned()
        }
        None => observation,
    };
    if a["source"] == "file" && !lines.is_empty() {
        let mut seen = std::collections::HashSet::new();
        let mut duplicates = Vec::new();
        let mut todo = Vec::new();
        for (index, line) in sample.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if !seen.insert(line) {
                duplicates.push((index + 1).to_string());
            }
            if line.contains("[ ]") || line.contains("待办") {
                todo.push((index + 1).to_string());
            }
        }
        let positions = |rows: &Vec<String>| {
            if rows.is_empty() {
                "未找到匹配行".to_string()
            } else {
                format!(
                    "第 {} 行{}",
                    rows.iter().take(12).cloned().collect::<Vec<_>>().join("、"),
                    if rows.len() > 12 { "等" } else { "" }
                )
            }
        };
        match data["stage"].as_str() {
            Some("plan") => {
                let (primary, alternative) = if next.is_empty() {
                    ("verify", "compare")
                } else {
                    ("compare", "verify")
                };
                answer["members"] = json!([{"key":"文本比对","focus":"找出与先前内容相同的行","skill":primary,"tool":"input",
                        "alternatives":[{"skill":alternative,"tool":"input"}]},
                    {"key":"待办核对","focus":"检查尚未完成的标记","skill":"challenge","tool":"input"}]);
                answer["reason"] = json!("分别核对重复文本与待办标记，避免误删未完成事项。");
            }
            Some("member") => {
                let compare = data["task"]["key"] == "文本比对";
                let relevant = if compare { &duplicates } else { &todo };
                let line = relevant
                    .first()
                    .and_then(|n| n.parse::<usize>().ok())
                    .and_then(|n| sample.lines().nth(n - 1))
                    .unwrap_or(lines[0]);
                let finding = if compare {
                    format!("重复文本　{}", positions(&duplicates))
                } else {
                    format!("待办标记　{}", positions(&todo))
                };
                return json!({"finding":finding,"quote":line.trim().chars().take(80).collect::<String>(),
                    "nominate":if next.is_empty(){"文本比对"}else{"待办核对"},
                    "dissent":if compare{"文本相同不代表同一任务。"}else{"只识别 [ ] 和「待办」标记。"},
                    "next":"等待文件更新后再次核对。"});
            }
            Some("deliver") => {
                let findings = data["reports"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["opinion"]["finding"].as_str().unwrap())
                    .collect::<Vec<_>>()
                    .join("\n");
                answer["body"] = json!(format!(
                    "{findings}\n\n同一内容可能对应不同任务。建议逐项核实，保留未完成事项。"
                ));
            }
            _ => {}
        }
    }
    match data["stage"].as_str() {
        Some("plan") | Some("deliver") => {
            let key = if data["stage"] == "plan" {
                answer["issue"] = json!(issue);
                answer["criterion"] = json!("列出能在本机核对的观察或验证步骤，明确未证实的部分");
                &mut answer["answer"]
            } else {
                &mut answer
            };
            let old = key["body"].as_str().unwrap_or_default();
            let text = if data["stage"] == "plan" && a["source"] == "file" {
                ""
            } else {
                old
            };
            key["body"] = if direct && data["stage"] == "plan" {
                json!(observation)
            } else {
                json!(format!(
                    "{observation}\n\n{text}\n本地规则演示，不对目标完成情况作外部判断。"
                ))
            };
        }
        Some("review") => {
            let follow = next.is_empty()
                && a["source"] != "workspace"
                && !direct
                && a["remaining"].as_i64().unwrap_or(0) > 0;
            answer["outcome"] = json!(if follow { "advance" } else { "wait" });
            answer["next"] = json!(if follow && a["source"] == "file" {
                "交叉检查待办标记与重复内容"
            } else if follow {
                "列出可以推翻当前建议的反例检查清单"
            } else {
                "等待新证据或补充材料"
            });
            answer["proof"] = json!(observation.chars().take(100).collect::<String>());
            answer["accept"] = json!(
                answer["accept"] == true
                    && data["candidate"]["body"]
                        .as_str()
                        .is_some_and(|s| s.contains(&observation))
            );
        }
        _ => {}
    }
    answer
}

// Offline author and checker. The checker knows more possible exceptions than
// a rule distilled from one example, so a later counterexample can retire it.
const EXCEPTIONS: [&str; 7] = [
    "已撤销",
    "已作废",
    "已取消",
    "已转交",
    "已结清",
    "无需跟进",
    "测试数据",
];

fn marker(text: &str) -> Option<&'static str> {
    ["未签收", "待确认", "待跟进", "未处理", "待复核"]
        .into_iter()
        .find(|m| text.contains(m))
}

pub(super) fn reply(data: &Value) -> Value {
    let mut answer = builtin(data);
    let stage = data["stage"].as_str().unwrap_or_default();
    if stage == "plan" {
        let a = &data["assignment"];
        let text = if a.is_object() {
            a["sample"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| a["note"].as_str())
                .unwrap_or_default()
        } else {
            data["input"].as_str().unwrap_or_default()
        };
        if let Some(word) = marker(text).filter(|_| {
            text.lines().filter(|s| !s.trim().is_empty()).count() >= 2
                && text.lines().count() <= 128
                && text.lines().all(|l| l.chars().count() <= 160)
        }) {
            answer.as_object_mut().unwrap().remove("reserve");
            let task = json!({"key":"状态核对","focus":format!("找出仍需跟进的「{word}」记录"),"skill":"verify","tool":"input"});
            if a["source"] == "file" {
                answer["members"].as_array_mut().unwrap().push(task);
            } else {
                answer["members"] = json!([task]);
            }
            answer["reason"] = json!("逐行核对状态，检查是否有应排除的记录。");
        }
        return answer;
    }
    if stage == "deliver" {
        if let Some(result) = data["reports"]
            .as_array()
            .and_then(|v| v.iter().find_map(|r| r.get("skillResult")))
        {
            let lines = result["lines"]
                .as_array()
                .unwrap()
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("、");
            let label = if lines.is_empty() {
                "未发现匹配行".to_owned()
            } else {
                format!("第 {lines} 行")
            };
            answer["body"] = json!(format!(
                "自建技能与独立核对结果一致，{label}。\n\n{}",
                answer["body"].as_str().unwrap_or_default()
            ));
        }
        return answer;
    }
    let Some(rows) = data["lineSource"]["rows"].as_array() else {
        return answer;
    };
    let lines: Vec<_> = rows.iter().filter_map(Value::as_str).collect();
    let Some(word) = marker(&lines.join("\n")) else {
        return answer;
    };
    if stage == "member" && data["task"]["key"] == "状态核对" {
        let selected: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, s)| s.contains(word) && !EXCEPTIONS.iter().any(|x| s.contains(x)))
            .map(|(i, _)| i + 1)
            .collect();
        let example = selected
            .first()
            .map(|n| lines[n - 1])
            .or_else(|| lines.iter().copied().find(|s| !s.trim().is_empty()))
            .unwrap_or_default();
        let finding = if selected.is_empty() {
            format!("没有发现仍需跟进的「{word}」记录。")
        } else {
            let positions = selected
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join("、");
            format!("第 {positions} 行标有「{word}」，需要跟进。")
        };
        return json!({"finding":finding,"quote":example.trim(),"selectedLines":selected,
            "nominate":"状态核对","dissent":"新增的例外状态可能改变筛选结果。","next":"用下一批记录检查是否漏掉例外状态。"});
    }
    if stage == "review" {
        let Some(r) = data["reports"]
            .as_array()
            .and_then(|v| v.iter().find(|r| r["task"]["key"] == "状态核对"))
        else {
            return answer;
        };
        let exceptions: Vec<_> = EXCEPTIONS
            .into_iter()
            .filter(|x| lines.iter().any(|s| s.contains(word) && s.contains(x)))
            .collect();
        let miss = lines
            .iter()
            .position(|s| s.contains(word) && exceptions.iter().any(|x| s.contains(x)));
        if let (Some(hit), Some(miss)) = (r["selectedLines"][0].as_u64(), miss) {
            answer["skillProposal"] = json!({"member":"状态核对","name":format!("{word}记录筛选"),
                "reason":format!("只看「{word}」会把已有例外状态的记录也算进去。"),
                "all":[word],"except":exceptions,"hit":hit,"miss":miss+1});
        }
    }
    answer
}

pub(super) fn choose(a: &Value, goal: &str) -> Option<Value> {
    if !a["task"].as_str().unwrap_or("").is_empty() {
        return None;
    }
    let hints = a["discovery"].as_array()?;
    let target = format!("{} {}", goal, a["criterion"].as_str().unwrap_or(""));
    let matches = |kind: &Value| {
        let words: &[&str] = match kind.as_str() {
            Some("pending") => &["待办", "勾选", "未完成", "积压"],
            Some("duplicate") => &["重复", "去重", "重发", "多次"],
            _ => &["接收人", "冲突", "矛盾", "不一致", "异值"],
        };
        words.iter().any(|s| target.contains(s))
    };
    let index = hints.iter().position(|h| matches(&h["kind"])).unwrap_or(0);
    let item = hints.get(index)?;
    let (why, need, verify, method) = match item["kind"].as_str()? {
        "conflict" => (
            "两条记录可能对应不同对象或不同时间。先核实各自的适用范围，再判断采用哪一条。",
            "记录对应的业务编号、生效时间和原始凭证。",
            "核对原始凭证与最新记录，确认该对象的有效值一致。",
            "clarify",
        ),
        "duplicate" => (
            "相同文字可能对应不同事件，直接合并可能遗漏真实记录。",
            "每条记录对应的业务编号和发生时间。",
            "对照业务编号和时间，确认同一事件只被处理一次。",
            "compare",
        ),
        "pending" => (
            "未勾选的事项可能遗漏，也可能只是还没更新记录。",
            "对应事项的完成凭证或验收回执。",
            "对照原任务与验收回执，确认事项实际完成。",
            "verify",
        ),
        _ => return None,
    };
    Some(
        json!({"hint":index+1,"why":why,"gap":"evidence","need":need,"verify":verify,"method":method}),
    )
}
