//! Exercise real scheduler transitions against the append-only journal.
use super::tests::{config, get, tick};
use super::*;

const WEEK: i64 = 7 * 24 * 60 * MINUTE;

fn start(s: &mut Store) -> Result<String> {
    let mut spec = config();
    spec.provider = "fixture".into();
    spec.source = "manual".into();
    spec.budget = 10;
    let id = s.create_goal(&spec, now()?)?;
    Ok(id)
}
fn run(s: &mut Store) -> Result<Run> {
    let at = s.goal_deadline()?.unwrap();
    tick(s, at)?;
    s.claim()?.context("expected a run")
}
fn finish(s: &mut Store, r: &Run, route: &str, next: &str) -> Result<()> {
    let body = format!("核对凭证 {}", r.id);
    let value = json!({"title":"核对","summary":"记录","body":body,"question":"","options":[],
        "team":{"issue":"检查","check":{"accept":true,"proof":body,"outcome":route,"next":next}}});
    s.finish(r, "done", "", Some(&value), None)
}
fn control(s: &mut Store, id: &str, action: &str) -> Result<()> {
    let version = get(s, id)["version"].as_i64().unwrap();
    s.goal_control(id, version, action, now()?)?;
    Ok(())
}

#[test]
fn pending_needs_matching_execution_and_retry_keeps_failed_attempt_visible() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = dir.path().join("watch.db");
    let mut s = Store::open(&db, false)?;
    let id = start(&mut s)?;
    let r = run(&mut s)?;
    finish(&mut s, &r, "advance", "核对凭证")?;
    let report = s.goal_metrics(30, now()?)?;
    assert_eq!(report["current"]["advanced"], 0);
    assert_eq!(report["current"]["pending"], 1);
    let r = run(&mut s)?;
    s.log(&r, "team_step", "测试服务", &json!({"prompt":"private"}))?;
    s.log(&r, "repair_start", "开始修正", &json!({}))?;
    s.log(&r, "repair_done", "尚未提交", &json!({}))?;
    assert_eq!(s.goal_metrics(30, now()?)?["current"], report["current"]);
    s.finish(&r, "failed", "写入前中断", None, None)?;
    control(&mut s, &id, "retry")?;
    let r = run(&mut s)?;
    finish(&mut s, &r, "complete", "")?;
    let at = now()?;
    let checkpoint = s.verify()?;
    let report = s.goal_metrics(30, at)?;
    let c = &report["current"];
    assert_eq!(c["rounds"], 3);
    assert_eq!(c["advanced"], 2);
    assert_eq!(c["completed"], 1);
    assert_eq!(c["pending"], 0);
    assert_eq!(c["interruptedCalls"], 1);
    assert_eq!(c["assisted"], 1);
    assert_eq!(report["autonomy"]["current"]["independent"], 0);
    assert_eq!(report["autonomy"]["current"]["retries"], 1);
    assert_eq!(c["repairs"], 1);
    assert_eq!(c["repaired"], 0);
    assert!(!report.to_string().contains("private"));
    assert_eq!(s.verify()?, checkpoint);
    drop(s);
    let mut reopened = Store::open(&db, false)?;
    assert_eq!(reopened.goal_metrics(30, at)?, report);
    assert_eq!(reopened.verify()?, checkpoint);
    Ok(())
}

#[test]
fn windows_expire_without_new_events_and_do_not_mix_control_and_results() -> Result<()> {
    let mut s = Store::open(Path::new(":memory:"), false)?;
    let id = start(&mut s)?;
    let r = run(&mut s)?;
    finish(&mut s, &r, "wait", "")?;
    let ended: i64 =
        s.db.query_row("SELECT ended FROM runs WHERE id=?", [&r.id], |row| {
            row.get(0)
        })?;
    let before = s.goal_metrics(7, ended + WEEK - 1)?;
    assert_eq!(before["current"]["waiting"], 1);
    let boundary = s.goal_metrics(7, ended + WEEK)?;
    assert_eq!(boundary["previous"]["waiting"], 1);
    assert_eq!(boundary["current"]["goals"], 0);
    assert_eq!(boundary["examples"], json!({}));
    assert_eq!(
        s.goal_metrics(7, ended + 2 * WEEK)?["previous"]["rounds"],
        0
    );
    assert_eq!(
        s.goal_metrics(90, ended + 2 * WEEK)?["current"]["rounds"],
        1
    );
    control(&mut s, &id, "stop")?;
    let now = s.goal_metrics(7, now()?)?;
    assert_eq!(now["current"]["completed"], 0);
    assert_eq!(now["current"]["assisted"], 0);
    assert!(s.goal_metrics(8, ended).is_err());
    Ok(())
}

#[test]
fn fresh_material_and_cancelled_work_are_not_progress_on_the_old_task() -> Result<()> {
    let mut s = Store::open(Path::new(":memory:"), false)?;
    let id = start(&mut s)?;
    let r = run(&mut s)?;
    finish(&mut s, &r, "advance", "核对凭证")?;
    for n in 1..=6 {
        let version = get(&s, &id)["version"].as_i64().unwrap();
        s.goal_note(&id, version, &format!("新记录 {n}"), now()?)?;
        let r = run(&mut s)?;
        if n == 6 {
            s.log(&r, "team_step", "测试服务", &json!({}))?;
            control(&mut s, &id, "pause")?;
        } else {
            finish(&mut s, &r, "wait", "")?;
        }
    }
    let report = s.goal_metrics(7, now()?)?;
    let c = &report["current"];
    assert_eq!(c["goals"], 1);
    assert_eq!(c["pending"], 1);
    assert_eq!(c["rounds"], 6);
    assert_eq!(c["advanced"], 0);
    assert_eq!(c["assisted"], 1);
    assert_eq!(c["calls"], 0);
    assert_eq!(report["autonomy"]["current"]["notes"], 6);
    assert_eq!(report["examples"]["progress"].as_array().unwrap().len(), 4);
    assert_eq!(report["examples"]["people"].as_array().unwrap().len(), 1);
    Ok(())
}

fn new_input(s: &mut Store, id: &str, note: &str) -> Result<Run> {
    let version = get(s, id)["version"].as_i64().unwrap();
    s.goal_note(id, version, note, now()?)?;
    run(s)
}

fn corrected_twice(s: &mut Store, id: &str) -> Result<()> {
    for note in ["第一份", "第二份"] {
        let r = new_input(s, id, note)?;
        assert!(s.team_context(&r)?.unwrap().review_trial.is_none());
        for stage in ["plan", "review", "review"] {
            s.log(&r, "team_step", "调用", &json!({"stage":stage}))?;
        }
        s.log(&r, "repair_start", "修正", &json!({"kind":"review_format"}))?;
        s.log(&r, "repair_done", "修正成功", &json!({}))?;
        finish(s, &r, "wait", "")?;
    }
    Ok(())
}

#[test]
fn review_trial_survives_restart_skips_reused_inputs_and_rejects_unreduced_calls() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("trial.db");
    let mut s = Store::open(&path, false)?;
    let id = start(&mut s)?;
    corrected_twice(&mut s, &id)?;
    let r = new_input(&mut s, &id, "第三份")?;
    let trial = s.team_context(&r)?.unwrap().review_trial.unwrap();
    assert_eq!(trial.baseline_calls, [3, 3]);
    assert!(trial.baseline[0] < trial.baseline[1]);
    let mut changed = get(&s, &id);
    changed["epoch"] = json!(2);
    assert!(strategy::choose(&s.db, &r, &changed, 0, 0)?.0.is_none());
    let mut limited = get(&s, &id);
    limited["budget"] = limited["used"].clone();
    assert!(strategy::choose(&s.db, &r, &limited, 0, 0)?.0.is_none());
    assert!(
        strategy::choose(&s.db, &r, &get(&s, &id), trial.baseline[0], 0)?
            .0
            .is_none()
    );
    s.log(&r, "team_step", "规划", &json!({}))?;
    s.log(&r, "review_trial", "试用", &json!(trial))?;
    s.log(&r, "team_step", "复核", &json!({}))?;
    finish(&mut s, &r, "advance", "核对清单")?;
    drop(s);
    let mut s = Store::open(&path, false)?;
    let r = run(&mut s)?;
    assert!(s.team_context(&r)?.unwrap().review_trial.is_none());
    finish(&mut s, &r, "wait", "")?;
    let r = new_input(&mut s, &id, "第四份")?;
    let second = s.team_context(&r)?.unwrap().review_trial.unwrap();
    assert_eq!(second.passed.len(), 1);
    assert_eq!(second.baseline, trial.baseline);
    for label in ["规划", "分析"] {
        s.log(&r, "team_step", label, &json!({}))?;
    }
    s.log(&r, "review_trial", "试用", &json!(second))?;
    s.log(&r, "team_step", "复核", &json!({}))?;
    finish(&mut s, &r, "wait", "")?;
    let report = s.goal_metrics(30, now()?)?;
    assert_eq!(
        report["adjustments"],
        json!({"trials":2,"retained":0,"discarded":1,"rolled_back":0})
    );
    let r = new_input(&mut s, &id, "第五份")?;
    assert!(s.team_context(&r)?.unwrap().review_trial.is_none());
    Ok(())
}

#[test]
fn cancelled_or_crashed_trial_never_grants_another_attempt() -> Result<()> {
    for crash in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("trial.db");
        let mut s = Store::open(&path, false)?;
        let id = start(&mut s)?;
        corrected_twice(&mut s, &id)?;
        let r = new_input(&mut s, &id, "第三份")?;
        let trial = s.team_context(&r)?.unwrap().review_trial.unwrap();
        s.log(&r, "review_trial", "试用", &json!(trial))?;
        if !crash {
            control(&mut s, &id, "pause")?;
        }
        drop(s);
        let mut s = Store::open(&path, false)?;
        let report = s.goal_metrics(30, now()?)?;
        assert_eq!(report["adjustments"]["discarded"], usize::from(crash));
        assert_eq!(report["adjustments"]["retained"], 0);
        control(&mut s, &id, "resume")?;
        let r = new_input(&mut s, &id, "第四份")?;
        assert!(s.team_context(&r)?.unwrap().review_trial.is_none());
    }
    Ok(())
}

// Persist through the same goal and event transactions as a desktop worker.
#[test]
fn team_trial_respects_scope_and_restart_and_rejects_old_quotes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("teams.db");
    let mut s = Store::open(&path, false)?;
    let id = start(&mut s)?;
    let members = json!([
        {"key":"核对","focus":"检查签收","tool":"input","skill":"verify"},
        {"key":"比较","focus":"对照批次","tool":"input","skill":"compare"}
    ]);
    let mut baseline = vec![];
    let mut passed = vec![];
    for n in 1..=4 {
        let r = new_input(&mut s, &id, &format!("签收单 {n}"))?;
        let input_seq: i64 = s.db.query_row(
            "SELECT seq FROM events WHERE run=? AND kind='goal_signal'",
            [&r.id],
            |row| row.get(0),
        )?;
        let mut reports = json!([{"task":members[0],"learning":"useful","opinion":{"nominate":"核对","dissent":""},
            "evidence":if n==4 {1} else {input_seq}}]);
        if n <= 2 {
            reports.as_array_mut().unwrap().push(json!({"task":members[1],"learning":"miss","opinion":{"nominate":"核对","dissent":""},"evidence":input_seq}));
        } else {
            let mut g = get(&s, &id);
            assert!(strategy::choose(&s.db, &r, &g, 0, 0)?.1.is_some());
            assert!(strategy::choose(&s.db, &r, &g, 0, input_seq)?.1.is_none());
            g["epoch"] = json!(2);
            assert!(strategy::choose(&s.db, &r, &g, 0, 0)?.1.is_none());
            s.log(&r,"team_trial","按需补位",&json!({"members":members,"baseline":baseline,"index":1,"canReserve":true,"method":null,"passed":passed}))?;
        }
        for _ in 0..(3 + reports.as_array().unwrap().len()) {
            s.log(&r, "team_step", "核对", &json!({}))?;
        }
        let value = json!({"title":"核对","summary":"记录","body":"等待签收","question":"","options":[],
            "team":{"organization":{"signals":[],"activated":false},"owner":"核对","reports":reports,
            "check":{"accept":true,"proof":"签收","outcome":"wait","next":""}}});
        s.finish(&r, "done", "", Some(&value), None)?;
        let seq: i64 = s.db.query_row(
            "SELECT seq FROM events WHERE run=? AND kind='goal_outcome'",
            [&r.id],
            |row| row.get(0),
        )?;
        if n <= 2 {
            baseline.push(seq)
        }
        if n == 3 {
            passed.push(seq);
            drop(s);
            s = Store::open(&path, false)?;
        }
    }
    let report = s.goal_metrics(30, now()?)?;
    assert_eq!(
        report["teamAdjustments"],
        json!({"trials":2,"retained":0,"discarded":1,"rolled_back":0})
    );
    assert_eq!(report["adjustments"]["trials"], 0);
    assert_eq!(s.verify()?["ok"], true);
    Ok(())
}

#[test]
fn decision_survives_reopen_and_cross_period_completion_is_not_independent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("autonomy.sqlite");
    let mut s = Store::open(&path, false)?;
    let id = start(&mut s)?;
    let first = run(&mut s)?;
    let question = "是否另行评估接入「受限来源」？上期专用内容。本次只登记意见，不授予访问权限。";
    let value = json!({"title":"核对","summary":"待确认","body":"原件待补","question":question,
        "options":["维持当前范围","登记需求，另行评估"],
        "team":{"issue":"检查","check":{"accept":true,"proof":"原件待补","outcome":"wait","next":""},
            "skillEvents":[{"action":"requested"}]}});
    s.finish(&first, "done", "", Some(&value), None)?;
    s.decide(&id, "维持当前范围")?;
    let (at, seq): (i64, i64) = s.db.query_row(
        "SELECT at,seq FROM events WHERE item=? AND kind='decision'",
        [&id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    drop(s);
    let mut s = Store::open(&path, false)?;
    let second = run(&mut s)?;
    let choices = s.team_context(&second)?.unwrap().access_choices.unwrap();
    assert_eq!(
        choices,
        vec![json!({"seq":seq,"question":question,"choice":"keep"})]
    );
    assert!(access_choices(&s.db, &second, 1, seq)?.is_empty());
    assert!(access_choices(&s.db, &second, 2, 0)?.is_empty());
    std::thread::sleep(std::time::Duration::from_millis(3));
    finish(&mut s, &second, "complete", "")?;
    let before = s.verify()?;
    let report = s.goal_metrics(7, at + WEEK)?;
    assert_eq!(report["current"]["completed"], 1);
    assert_eq!(report["current"]["assisted"], 0);
    assert_eq!(report["autonomy"]["current"]["independent"], 0);
    assert_eq!(report["autonomy"]["previous"]["answers"], 1);
    assert_eq!(report["autonomy"]["current"]["answers"], 0);
    assert!(!report.to_string().contains("上期专用内容"));
    assert_eq!(s.verify()?, before);
    Ok(())
}

#[test]
fn anonymous_pair_method_expires_and_stays_with_one_provider() -> Result<()> {
    let mut s = Store::open(std::path::Path::new(":memory:"), false)?;
    let id = start(&mut s)?;
    let mut other = run(&mut s)?;
    let value = json!({"title":"比对","summary":"记录","body":"等待","question":"","options":[],
        "team":{"issue":"检查","check":{"accept":true,"proof":"记录","outcome":"wait","next":""},
            "reconciliation":{"recipe":"mixed_number_v1"},
            "library":{"pairing":{"borrowed":false,"stopped":false,"training":["a","b","c"]}}}});
    s.finish(&other, "done", "", Some(&value), None)?;
    let at: i64 = s.db.query_row(
        "SELECT at FROM events WHERE item=? AND kind='team_round'",
        [&id],
        |row| row.get(0),
    )?;
    assert!(abilities::pair_recipes(&s.db, &other, at)?.is_empty());
    other.item = "different-goal".into();
    assert_eq!(abilities::pair_recipes(&s.db, &other, at)?.len(), 1);
    assert!(abilities::pair_recipes(&s.db, &other, at - 1)?.is_empty());
    assert!(abilities::pair_recipes(&s.db, &other, at + 30 * 24 * 60 * MINUTE)?.is_empty());
    other.provider = "different-service".into();
    assert!(abilities::pair_recipes(&s.db, &other, at)?.is_empty());
    other.provider = "fixture".into();
    control(&mut s, &id, "pause")?;
    assert!(abilities::pair_recipes(&s.db, &other, now()?)?.is_empty());
    Ok(())
}
