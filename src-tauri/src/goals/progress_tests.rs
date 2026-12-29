//! Advance only the scheduler clock, not the stored tasks or the journal.
use super::tests::{config, get, tick};
use super::*;

fn start(db: &std::path::Path) -> Result<(Store, String)> {
    let mut s = Store::open(db, false)?;
    let mut spec = config();
    spec.source = "manual".into();
    spec.budget = 10;
    let id = s.create_goal(&spec, now()?)?;
    Ok((s, id))
}

fn due(s: &mut Store) -> Result<()> {
    let at = s.goal_deadline()?.unwrap();
    tick(s, at)
}

fn advance(s: &mut Store, issue: &str, body: &str, next: &str) -> Result<()> {
    due(s)?;
    let r = s.claim()?.unwrap();
    let answer = json!({"title":"核查记录","summary":"核对","body":body,"question":"","options":[],
        "team":{"issue":issue,"criterion":"核实来源","roadmap":{"pending":[]},
        "check":{"outcome":"advance","next":next,"proof":body}}});
    s.finish(&r, "done", "", Some(&answer), None)
}

fn latest(s: &mut Store, id: &str) -> Result<Value> {
    let doc = s.detail(id)?;
    Ok(doc["events"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "goal_outcome")
        .unwrap()["detail"]
        .clone())
}

#[test]
fn repeated_answer_refocuses_once_then_waits_through_restart_and_resumes_on_new_evidence(
) -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("repeat.db");
    let (mut s, id) = start(&db)?;
    advance(&mut s, "核对收货单", "回执尚未收到。", "检查发货清单")?;
    advance(&mut s, "检查发货清单", "回执尚未收到", "查验交接记录")?;
    assert_eq!(latest(&mut s, &id)?["progress"]["action"], "refocus");
    drop(s);
    let mut s = Store::open(&db, false)?;
    advance(&mut s, "查验交接记录", "回执尚未收到。", "比对出库单")?;
    let outcome = latest(&mut s, &id)?;
    assert_eq!(outcome["progress"]["action"], "wait");
    assert_eq!(outcome["review"]["outcome"], "advance");
    assert_eq!(outcome["task"], "");
    assert_eq!(
        s.detail(&id)?["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "goal_signal" && e["detail"]["strategy"] == "refocus")
            .count(),
        1
    );
    drop(s);
    let mut s = Store::open(&db, false)?;
    for _ in 0..12 {
        due(&mut s)?;
        assert!(s.claim()?.is_none());
    }
    let g = get(&s, &id);
    assert_eq!(g["used"], 3);
    assert_eq!(g["reason"], progress::STALLED);
    s.goal_note(&id, g["version"].as_i64().unwrap(), "回执 R-112", now()?)?;
    advance(&mut s, "核对新凭证", "签收凭证已到", "检查发货清单")?;
    assert_eq!(get(&s, &id)["task"], "检查发货清单");
    assert!(latest(&mut s, &id)?["progress"].is_null());
    assert_eq!(s.verify()?["ok"], true);
    Ok(())
}

#[test]
fn loop_back_to_initial_issue_stops_before_enqueue_but_distinct_numbers_survive() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut s, id) = start(&dir.path().join("cycle.db"))?;
    advance(&mut s, "核对 1.5 件", "第一批", "核对 15 件")?;
    assert_eq!(get(&s, &id)["task"], "核对 15 件");
    advance(&mut s, "核对 15 件", "第二批", "核对   1.5 件。")?;
    assert_eq!(latest(&mut s, &id)?["progress"]["reason"], progress::HOLD);
    due(&mut s)?;
    assert!(s.claim()?.is_none());
    assert_eq!(get(&s, &id)["used"], 2);
    Ok(())
}

#[test]
fn timeout_never_replays_without_confirmation_and_no_failed_content_is_reused() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("errors.db");
    let (mut s, id) = start(&db)?;
    for i in 1..=2 {
        due(&mut s)?;
        let r = s.claim()?.unwrap();
        assert_eq!(
            s.team_context(&r)?.unwrap().strategy.as_deref(),
            (i > 1).then_some("brief")
        );
        s.log(&r, "delivery", "核对命令状态", &json!({"reason":"timeout"}))?;
        s.finish(&r, "failed", "超时", None, None)?;
        assert_eq!(latest(&mut s, &id)?["failure"]["count"], i);
        drop(s);
        s = Store::open(&db, false)?;
        assert!(s.goal_deadline()?.is_none());
        assert!(s.claim()?.is_none());
        let g = get(&s, &id);
        s.goal_control(&id, g["version"].as_i64().unwrap(), "retry", now()?)?;
    }
    s.goal_note(
        &id,
        get(&s, &id)["version"].as_i64().unwrap(),
        "新材料",
        now()?,
    )?;
    due(&mut s)?;
    let r = s.claim()?.unwrap();
    assert!(s.team_context(&r)?.unwrap().strategy.is_none());
    s.log(&r, "delivery", "核对命令状态", &json!({"reason":"timeout"}))?;
    s.finish(&r, "failed", "超时", None, None)?;
    assert_eq!(latest(&mut s, &id)?["failure"]["count"], 1);
    assert!(s.verify()?["ok"] == true);
    Ok(())
}

#[test]
fn editing_channels_breaks_retry_link_even_when_the_input_text_is_identical() -> Result<()> {
    let mut s = Store::open(std::path::Path::new(":memory:"), false)?;
    let id = s.create_goal(&config(), now()?)?;
    due(&mut s)?;
    let r = s.claim()?.unwrap();
    s.log(
        &r,
        "delivery",
        "核对命令状态",
        &json!({"reason":"output_limit"}),
    )?;
    s.finish(&r, "failed", "内容过长", None, None)?;
    let version = get(&s, &id)["version"].as_i64().unwrap();
    s.channel_change(
        &id,
        version,
        channels::Change::Add {
            kind: "inbox".into(),
            label: "新渠道".into(),
            location: String::new(),
        },
    )?;
    let version = get(&s, &id)["version"].as_i64().unwrap();
    s.goal_control(&id, version, "retry", now()?)?;
    due(&mut s)?;
    let retry = s.claim()?.unwrap();
    assert_eq!(r.input, retry.input);
    assert!(s.team_context(&retry)?.unwrap().strategy.is_none());
    let d = s.detail(&id)?;
    let signal = d["events"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e["kind"] == "goal_signal")
        .unwrap();
    assert!(signal["detail"]["retryOf"].is_null());
    Ok(())
}
