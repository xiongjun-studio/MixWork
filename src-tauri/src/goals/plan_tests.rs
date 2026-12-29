//! Accelerate only the clock. Use the live coordinator, review, queue and journal.
use super::tests::{config, get, tick};
use super::*;
struct Inventory;
impl crate::team::Driver for Inventory {
    fn record(&self, _: &str, _: &str, _: &Value) -> Result<()> {
        Ok(())
    }
    fn infer(&self, _: &str, stage: &str, prompt: &str) -> Result<String> {
        let d: Value = serde_json::from_str(prompt.lines().last().unwrap())?;
        let steps = json!([{"task":"计算结余","criterion":"列明各品种结余"},{"task":"比对实盘","criterion":"列明差额"}]);
        let round = d["round"].as_u64().unwrap() as usize;
        let changed = d["input"].as_str().unwrap().contains("新盘点");
        let plan = match stage {
            "plan" => {
                let mut plan = json!({"issue":"核对入库","criterion":"核对数量","members":[],"reason":"按顺序核对",
                    "answer":{"title":"核算","summary":"已查","body":"数量已核对","question":"","options":[]}});
                if round == 1 {
                    plan["steps"] = steps;
                } else if changed {
                    assert_eq!(d["inputsChanged"], true);
                    assert_eq!(d["previousSteps"], steps);
                    assert!(d["currentStep"].is_null());
                    assert_eq!(d["assignment"]["task"], "");
                    plan["steps"] = json!([{"task":"核对新盘点","criterion":"按新单号核查"}]);
                    plan["planChange"] = json!("盘点单已更换");
                } else {
                    assert_eq!(d["recentChecks"].as_array().unwrap().len(), round - 1);
                    assert_eq!(d["currentStep"], steps[round - 2]);
                    assert_eq!(d["assignment"]["task"], d["currentStep"]["task"]);
                    plan["issue"] = d["currentStep"]["task"].clone();
                    plan["criterion"] = d["currentStep"]["criterion"].clone();
                    // No steps supplied. The unstarted tail must survive.
                }
                plan
            }
            "review" => {
                assert!(d.get("recentChecks").is_none());
                if round > 1 && !changed {
                    assert_eq!(d["currentStep"], steps[round - 2]);
                }
                let (route, next) = if round == 3 {
                    ("complete", "")
                } else if changed {
                    ("wait", "等待正式盘点表")
                } else {
                    ("advance", "S1")
                };
                json!({"accept":true,"reason":"复核数量","useful":[],"outcome":route,"next":next,"proofId":"P1"})
            }
            _ => panic!("unexpected call {stage}"),
        };
        Ok(plan.to_string())
    }
}

fn run_round(s: &mut Store) -> Result<()> {
    let r = s.claim()?.unwrap();
    let mut ctx = s.team_context(&r)?.unwrap();
    ctx.demo = false;
    let a = crate::team::run(ctx, &Inventory)?;
    assert_eq!(a["team"]["calls"], 2);
    s.finish(&r, "done", "", Some(&a), None)
}

#[test]
fn steps_survive_reopen_and_temporary_source_failure_without_extra_spending() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let db = tmp.path().join("test.sqlite");
    let mut s = Store::open(&db, false)?;
    let file = tmp.path().join("inventory.txt");
    fs::write(&file, "库存单")?;
    let mut spec = config();
    spec.source = "file".into();
    spec.file = file.to_str().unwrap().into();
    spec.prepare()?;
    let id = s.create_goal(&spec, now()?)?;
    tick(&mut s, now()?)?;
    run_round(&mut s)?;
    assert_eq!(get(&s, &id)["task"], "计算结余");
    drop(s);
    let mut s = Store::open(&db, false)?;
    fs::remove_file(&file)?;
    let at = s.goal_deadline()?.unwrap();
    tick(&mut s, at)?;
    assert!(s.claim()?.is_none());
    assert_eq!(get(&s, &id)["used"], 1);
    fs::write(file, "库存单")?;
    for next in ["比对实盘", ""] {
        let at = s.goal_deadline()?.unwrap();
        tick(&mut s, at)?;
        run_round(&mut s)?;
        assert_eq!(get(&s, &id)["task"], next);
    }
    assert_eq!(get(&s, &id)["state"], "done");
    assert_eq!(get(&s, &id)["used"], 3);
    assert!(s.goal_deadline()?.is_none());
    assert_eq!(s.verify()?["ok"], true);
    Ok(())
}

#[test]
fn revised_plan_waits_without_dispatching_proposed_steps() -> Result<()> {
    let mut s = Store::open(Path::new(":memory:"), false)?;
    let id = s.create_goal(&config(), now()?)?;
    tick(&mut s, now()?)?;
    run_round(&mut s)?;
    s.goal_note(
        &id,
        get(&s, &id)["version"].as_i64().unwrap(),
        "新盘点",
        now()?,
    )?;
    assert_eq!(s.conversation(&id)?["goal"]["planCurrent"], false);
    tick(&mut s, now()?)?;
    run_round(&mut s)?;
    let at = s.goal_deadline()?.unwrap();
    tick(&mut s, at)?;
    assert!(s.claim()?.is_none());
    let doc = s.conversation(&id)?;
    let g = &doc["goal"];
    assert_eq!(g["used"], 2);
    assert_eq!(g["task"], "");
    assert_eq!(g["state"], "active");
    assert_eq!(g["planCurrent"], true);
    let events = doc["events"].as_array().unwrap();
    let last = events
        .iter()
        .rev()
        .find(|e| e["kind"] == "team_round")
        .unwrap();
    assert_eq!(last["detail"]["roadmap"]["change"], "盘点单已更换");
    assert_eq!(
        last["detail"]["roadmap"]["pending"][0]["task"],
        "核对新盘点"
    );
    Ok(())
}

#[test]
fn changing_the_allowed_sources_retires_old_work_and_plan_context() -> Result<()> {
    let mut s = Store::open(Path::new(":memory:"), false)?;
    let id = s.create_goal(&config(), now()?)?;
    tick(&mut s, now()?)?;
    run_round(&mut s)?;
    let version = s.channels(&id)?["version"].as_i64().unwrap();
    s.channel_change(
        &id,
        version,
        channels::Change::Add {
            kind: "inbox".into(),
            label: "新来源".into(),
            location: String::new(),
        },
    )?;
    assert_eq!(s.conversation(&id)?["goal"]["planCurrent"], false);
    s.goal_note(
        &id,
        get(&s, &id)["version"].as_i64().unwrap(),
        "重新核算",
        now()?,
    )?;
    tick(&mut s, now()?)?;
    let r = s.claim()?.unwrap();
    let ctx = s.team_context(&r)?.unwrap();
    assert!(ctx.previous.is_none());
    assert_eq!(ctx.assignment.unwrap()["task"], "");
    assert!(!r.input.contains("计算结余"));
    Ok(())
}
