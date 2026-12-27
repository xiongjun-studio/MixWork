//! Small, isolated policy exercises. A key here represents one authoritative
//! replacement chain. Conflicting independent sources must keep different keys.
use rusqlite::{params, Connection, OptionalExtension, Result};

fn fixture() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE versions(seq INTEGER PRIMARY KEY, scope INTEGER, name TEXT,
            effective INTEGER, expires INTEGER, body TEXT);
        CREATE INDEX timeline ON versions(scope,name,effective DESC,seq DESC);",
    )?;
    Ok(db)
}

// effective is event time, seq is when this system learned about it. Check
// expiry *after* picking the latest applicable replacement, to avoid revival.
fn at(db: &Connection, name: &str, minute: i64, known_seq: i64) -> Result<Option<String>> {
    db.query_row(
        "SELECT body FROM (
            SELECT body,expires FROM versions
            WHERE scope=1 AND name=?1 AND effective<=?2 AND seq<=?3
            ORDER BY effective DESC,seq DESC LIMIT 1
         ) WHERE body IS NOT NULL AND (expires IS NULL OR expires>?2)",
        params![name, minute, known_seq],
        |r| r.get(0),
    )
    .optional()
}

#[test]
fn late_receipt_changes_the_reconstruction_but_not_the_original_decision() -> Result<()> {
    let db = fixture()?;
    db.execute_batch(
        "INSERT INTO versions VALUES
        (1,1,'A17.assignment',0,NULL,'甲.g1'),
        (2,1,'A17.receipt.甲.g1',1,NULL,'已签收'),
        (3,1,'A17.assignment',3,NULL,'乙.g2'),
        (4,1,'A17.receipt.甲.g1',2,NULL,'已签收'),
        (5,1,'A17.receipt.乙.g2',4,NULL,'已签收');",
    )?;
    let seen = |minute, known| -> Result<_> {
        let key = at(&db, "A17.assignment", minute, known)?.unwrap();
        let receipt = at(&db, &format!("A17.receipt.{key}"), minute, known)?;
        Ok((key, receipt.is_some()))
    };
    assert_eq!(seen(2, 2)?, ("甲.g1".to_owned(), true));
    assert_eq!(seen(5, 4)?, ("乙.g2".to_owned(), false));
    assert_eq!(seen(5, 5)?, ("乙.g2".to_owned(), true));
    assert_eq!(seen(3, 5)?, ("乙.g2".to_owned(), false));
    Ok(())
}

#[test]
fn unrelated_decisions_cannot_evict_a_rule_and_expiry_cannot_revive_one() -> Result<()> {
    let db = fixture()?;
    db.execute_batch(
        "INSERT INTO versions VALUES(1,1,'夜班',0,NULL,'保留一条提醒');
         WITH RECURSIVE n(i) AS (VALUES(2) UNION ALL SELECT i+1 FROM n WHERE i<101)
         INSERT INTO versions SELECT i,1,'其他议题'||i,i,NULL,'记录' FROM n;
         INSERT INTO versions VALUES(102,2,'夜班',1,NULL,'其他项目'),
            (103,1,'夜班',120,130,'暂停提醒');",
    )?;
    assert_eq!(at(&db, "夜班", 119, 103)?.as_deref(), Some("保留一条提醒"));
    assert_eq!(at(&db, "夜班", 120, 103)?.as_deref(), Some("暂停提醒"));
    assert_eq!(at(&db, "夜班", 130, 103)?, None);
    Ok(())
}

#[test]
fn old_search_hits_are_rechecked_when_a_source_changes_or_permission_is_revoked() -> Result<()> {
    let db = fixture()?;
    db.execute_batch(
        "INSERT INTO versions VALUES(1,1,'交班手册',0,NULL,'旧版');
         CREATE TABLE grants(scope INTEGER, name TEXT, provider TEXT);
         INSERT INTO grants VALUES(1,'交班手册','primary');",
    )?;
    let allowed = |seq, provider: &str| -> Result<bool> {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM versions v JOIN grants g USING(scope,name)
             WHERE v.scope=1 AND v.seq=?1 AND v.body IS NOT NULL AND g.provider=?2
             AND v.seq=(SELECT max(seq) FROM versions WHERE scope=v.scope AND name=v.name))",
            params![seq, provider],
            |r| r.get(0),
        )
    };
    assert!(allowed(1, "primary")?);
    assert!(!allowed(1, "review")?);
    db.execute_batch("INSERT INTO versions VALUES(2,1,'交班手册',1,NULL,'新版');")?;
    assert!(!allowed(1, "primary")?);
    assert!(allowed(2, "primary")?);
    db.execute_batch("DELETE FROM grants")?;
    assert!(!allowed(2, "primary")?);
    db.execute_batch(
        "INSERT INTO grants VALUES(1,'交班手册','primary');
         INSERT INTO versions VALUES(3,1,'交班手册',2,NULL,NULL);",
    )?;
    assert!(!allowed(2, "primary")?);
    assert!(!allowed(3, "primary")?);
    Ok(())
}
