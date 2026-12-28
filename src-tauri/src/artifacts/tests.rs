use super::*;

fn store() -> Result<Store> {
    Store::open(Path::new(":memory:"), false)
}
fn output() -> Value {
    json!({"title":"夜班交接","body":"先核对负责人。","summary":"交接复查"})
}
fn begin(s: &mut Store, id: Option<&str>) -> Result<Run> {
    s.submit(id, "测试", "test-local", &Uuid::new_v4().to_string())?;
    Ok(s.claim()?.unwrap())
}
fn answer(s: &mut Store, id: Option<&str>) -> Result<String> {
    let r = begin(s, id)?;
    s.finish(&r, "done", "", Some(&output()), None)?;
    Ok(r.item)
}
fn revision(s: &Store, id: &str) -> Result<i64> {
    Ok(Project::load(&s.db, id)?.revision)
}
fn change(s: &mut Store, id: &str, c: Change) -> Result<Value> {
    s.artifact_change(id, revision(s, id)?, c)
}
fn save_rules(s: &mut Store, id: &str, rules: Rules, existing: bool) -> Result<Value> {
    let preview = s.artifact_preview(id, revision(s, id)?, &rules, existing)?;
    change(
        s,
        id,
        Change::Rules {
            rules,
            existing,
            token: preview["token"].as_str().unwrap().into(),
        },
    )
}

#[test]
fn file_commit_is_atomic_and_repeat_receipts_do_not_duplicate_versions() -> Result<()> {
    let mut s = store()?;
    let run = begin(&mut s, None)?;
    let id = &run.item;
    let before = s.verify()?;
    s.db.execute_batch("CREATE TRIGGER reject_file BEFORE INSERT ON artifact_versions WHEN new.key LIKE 'process-%' BEGIN SELECT RAISE(ABORT,'simulated full disk'); END;")?;
    assert!(s.finish(&run, "done", "", Some(&output()), None).is_err());
    assert_eq!(before, s.verify()?);
    assert_eq!(s.artifacts(id)?["files"], json!([]));
    assert_eq!(
        s.db.query_row("SELECT count(*) FROM artifact_content", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    s.db.execute_batch("DROP TRIGGER reject_file")?;
    s.finish(&run, "done", "", Some(&output()), None)?;
    let first = s.artifacts(id)?;
    s.finish(&run, "done", "", Some(&output()), None)?;
    assert_eq!(first, s.artifacts(id)?);
    answer(&mut s, Some(id))?;
    assert_eq!(
        s.db.query_row(
            "SELECT count(DISTINCT digest) FROM artifact_versions WHERE key='answer'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(
        s.artifacts(id)?["files"][0]["versions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(s.verify()?["ok"], true);
    Ok(())
}

#[test]
fn failed_cancelled_and_late_results_are_never_filed() -> Result<()> {
    let mut s = store()?;
    let run = begin(&mut s, None)?;
    s.cancel(&run.item)?;
    s.finish(&run, "done", "", Some(&output()), None)?;
    let other = begin(&mut s, Some(&run.item))?;
    s.finish(&other, "failed", "拒绝复核", None, None)?;
    assert_eq!(s.artifacts(&run.item)?["missing"], 0);
    assert_eq!(s.artifacts(&run.item)?["files"], json!([]));
    assert!(s.artifact_read(&run.item, "answer", 1).is_err());
    Ok(())
}

#[test]
fn locks_conflicting_edits_and_latest_batch_undo_survive_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("mixwork.sqlite");
    let mut s = Store::open(&path, false)?;
    let id = &answer(&mut s, None)?;
    change(
        &mut s,
        id,
        Change::Lock {
            key: "answer".into(),
            value: true,
        },
    )?;
    let rev = revision(&s, id)?;
    answer(&mut s, Some(id))?;
    assert!(s.artifact_change(id, rev, Change::Undo).is_err());
    assert!(change(
        &mut s,
        id,
        Change::Archive {
            key: "answer".into(),
            value: true
        }
    )
    .is_err());
    assert!(change(
        &mut s,
        id,
        Change::Folder {
            key: "answer".into(),
            folder: "design".into()
        }
    )
    .is_err());
    assert!(change(
        &mut s,
        id,
        Change::Adopt {
            key: "answer".into(),
            version: 99
        }
    )
    .is_err());
    let view = change(
        &mut s,
        id,
        Change::Adopt {
            key: "answer".into(),
            version: 2,
        },
    )?;
    assert_eq!(view["files"][0]["current"], 2);
    drop(s);
    let mut s = Store::open(&path, false)?;
    let restored = change(&mut s, id, Change::Undo)?;
    let answer = &restored["files"][0];
    assert_eq!(answer["current"], 1);
    assert_eq!(answer["latest"], 2);
    assert_eq!(answer["pending"], true);
    assert_eq!(answer["locked"], true);
    assert!(change(&mut s, id, Change::Undo).is_err());
    assert_eq!(s.verify()?["ok"], true);
    Ok(())
}

#[test]
fn scheduled_archive_skips_locked_material_and_restores_are_protected() -> Result<()> {
    let mut s = store()?;
    let id = &answer(&mut s, None)?;
    let mut file = files(&s.db, id)?
        .into_iter()
        .find(|f| f.kind == "process")
        .unwrap();
    file.at -= 31 * DAY;
    s.write(|tx| file.save(tx, id))?;
    let key = file.key;
    change(
        &mut s,
        id,
        Change::Lock {
            key: key.clone(),
            value: true,
        },
    )?;
    assert!(!s.archive_due(now()?)?);
    change(
        &mut s,
        id,
        Change::Lock {
            key: key.clone(),
            value: false,
        },
    )?;
    assert!(s.archive_due(now()?)?);
    assert!(find(&s.db, id, &key)?.unwrap().archived);
    change(&mut s, id, Change::Undo)?;
    assert!(find(&s.db, id, &key)?.unwrap().keep);
    assert!(!s.archive_due(now()?)?);
    change(&mut s, id, Change::Resume { key: key.clone() })?;
    assert!(s.archive_due(now()?)?);
    change(
        &mut s,
        id,
        Change::Archive {
            key: key.clone(),
            value: false,
        },
    )?;
    assert!(!s.archive_due(now()?)?);
    assert!(!find(&s.db, id, &key)?.unwrap().archived);
    assert!(!find(&s.db, id, "answer")?.unwrap().archived);
    Ok(())
}

#[test]
fn rules_are_preview_bound_and_an_unresolved_decision_cannot_auto_promote() -> Result<()> {
    let mut s = store()?;
    let r = begin(&mut s, None)?;
    let id = &r.item;
    let mut pending = output();
    pending["question"] = json!("请裁决");
    s.finish(&r, "done", "", Some(&pending), None)?;
    let rules = Rules {
        days: 7,
        ..Default::default()
    };
    let preview = s.artifact_preview(id, revision(&s, id)?, &rules, true)?;
    assert_eq!(preview["changes"].as_array().unwrap().len(), 1);
    assert!(change(
        &mut s,
        id,
        Change::Rules {
            rules: rules.clone(),
            existing: false,
            token: preview["token"].as_str().unwrap().into()
        }
    )
    .is_err());
    let applied = save_rules(&mut s, id, rules, true)?;
    assert_eq!(applied["files"][0]["current"], 0);
    assert_eq!(applied["files"][0]["pending"], true);
    assert_eq!(applied["files"][1]["days"], 7);
    let restored = change(&mut s, id, Change::Undo)?;
    assert_eq!(restored["files"][1]["days"], 30);
    assert_eq!(restored["rules"]["days"], 30);
    Ok(())
}

#[test]
fn historical_batches_cannot_replace_newer_versions_or_advance_the_current_pointer() -> Result<()> {
    let mut s = store()?;
    let id = &answer(&mut s, None)?;
    for _ in 1..32 {
        answer(&mut s, Some(id))?;
    }
    // Simulate the pre-library schema while keeping recorded results intact.
    s.db.execute_batch("DELETE FROM artifact_projects; DELETE FROM artifact_versions; DELETE FROM artifact_files; DELETE FROM artifact_content; INSERT INTO artifact_terms(artifact_terms) VALUES('delete-all');")?;
    answer(&mut s, Some(id))?;
    change(
        &mut s,
        id,
        Change::Lock {
            key: "answer".into(),
            value: true,
        },
    )?;
    let page = change(&mut s, id, Change::Backfill)?;
    assert_eq!(page["missing"], 2);
    let view = change(&mut s, id, Change::Backfill)?;
    assert_eq!(view["missing"], 0);
    let answer = &view["files"][0];
    assert_eq!(answer["versions"].as_array().unwrap().len(), 33);
    assert_eq!(answer["current"], 33);
    assert_eq!(answer["locked"], true);
    assert!(s.artifact_read(id, "answer", 1).is_ok());
    assert!(change(&mut s, id, Change::Backfill).is_err());
    Ok(())
}

#[test]
fn a_file_cannot_cross_scopes_or_pass_digest_checks_after_corruption() -> Result<()> {
    let mut s = store()?;
    let a = answer(&mut s, None)?;
    let b = answer(&mut s, None)?;
    let key = s.artifacts(&a)?["files"][1]["key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(s.artifact_read(&b, &key, 1).is_err());
    assert!(change(
        &mut s,
        &a,
        Change::Folder {
            key: "answer".into(),
            folder: "../escape".into()
        }
    )
    .is_err());
    s.db.execute(
        "UPDATE artifact_content SET body='tampered' WHERE item=?",
        [&a],
    )?;
    assert!(s.artifact_read(&a, "answer", 1).is_err());
    assert!(s.artifact_read(&b, "answer", 1).is_ok());
    Ok(())
}

#[test]
fn literal_search_checks_scope_exact_phrase_history_and_reused_content() -> Result<()> {
    let mut s = store()?;
    let first = begin(&mut s, None)?;
    let id = &first.item;
    let mut out = output();
    out["body"] = json!("夜班记录，A17 改派。* OR test:1 交接后，接漏，漏催。");
    s.finish(&first, "done", "", Some(&out), None)?;
    let second = begin(&mut s, Some(id))?;
    s.finish(&second, "done", "", Some(&out), None)?;
    answer(&mut s, Some(id))?;
    let other = answer(&mut s, None)?;
    for query in ["夜班记录", "a17", "* OR test:1", "改派", "催"] {
        let hits = s.artifact_search(id, query)?;
        assert_eq!(hits["hits"].as_array().unwrap().len(), 2);
        assert_eq!(hits["hits"][0]["version"], 2);
        assert_eq!(hits["hits"][1]["version"], 1);
        assert_eq!(s.artifact_search(&other, query)?["hits"], json!([]));
    }
    assert_eq!(s.artifact_search(id, "交接漏催")?["hits"], json!([]));
    assert!(s.artifact_search(id, " ").is_err());
    assert!(s.artifact_search(id, &"中".repeat(97)).is_err());
    Ok(())
}
