//! Offline design experiment. The desktop runtime never opens these temporary databases.
//! cargo run --manifest-path src-tauri/Cargo.toml --release --locked --example memory_probe
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::time::Instant;

#[cfg(test)]
#[path = "memory_probe/replay.rs"]
mod replay;

const RUNS: usize = 21;
const SCAN: &str =
    "SELECT seq FROM events WHERE scope=1 AND instr(body,?1)>0 ORDER BY seq DESC LIMIT 8";
const SEARCH: &str = "SELECT terms.rowid FROM terms JOIN events e ON e.seq=terms.rowid
    WHERE terms MATCH ?2 AND e.scope=1 AND instr(e.body,?1)>0 ORDER BY terms.rowid DESC LIMIT 8";

// Only the synthetic Chinese phrases in this probe are supported. Postings are
// a candidate filter, never a substitute for scope and exact text checks.
fn pairs(s: &str) -> Vec<String> {
    s.chars()
        .zip(s.chars().skip(1))
        .filter(|(a, b)| ('一'..='龥').contains(a) && ('一'..='龥').contains(b))
        .map(|(a, b)| format!("{a}{b}"))
        .collect()
}

fn measure(db: &Connection, sql: &str, args: &[&str]) -> Result<(Vec<i64>, Value)> {
    let mut stmt = db.prepare(sql)?;
    let mut run = || {
        stmt.query_map(rusqlite::params_from_iter(args), |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()
    };
    let rows = run()?;
    let mut ns = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        let start = Instant::now();
        let result = run()?;
        ns.push(start.elapsed().as_nanos() as u64);
        ensure!(rows == result);
    }
    ns.sort_unstable();
    Ok((
        rows,
        json!({"p50_us":ns[RUNS/2] as f64/1000.0, "p95_us":ns[(RUNS*95).div_ceil(100)-1] as f64/1000.0}),
    ))
}

fn bytes(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "SELECT (page_count-freelist_count)*page_size
        FROM pragma_page_count,pragma_freelist_count,pragma_page_size",
        [],
        |r| r.get(0),
    )?)
}

fn experiment(n: i64) -> Result<Value> {
    let dir = tempfile::tempdir()?;
    let mut db = Connection::open(dir.path().join("probe.sqlite"))?;
    db.execute_batch(
        "PRAGMA cache_size=-16384;
        CREATE TABLE events(seq INTEGER PRIMARY KEY,scope INTEGER,entity INTEGER,body TEXT);
        CREATE INDEX recent ON events(scope,seq);",
    )?;
    {
        let tx = db.transaction()?;
        let mut insert = tx.prepare("INSERT INTO events VALUES(?,?,?,?)")?;
        for i in 1..=n {
            let scope = if i % 10 == 0 { 2 } else { 1 };
            let entity = if i == 17 || i == 1017 {
                17
            } else {
                100 + i % (n / 10 + 1)
            };
            let text = match i {
                17 | 117 | 217 | 1017 => "夜班漏催，需复查交接记录",
                // Same words in another scope, plus a false positive for
                // unordered bigram intersection in the permitted scope.
                _ if scope == 2 && i % 130 == 0 => "夜班漏催，其他项目",
                _ if i % 1999 == 0 => "夜班交接，班漏记，漏催待查",
                _ => [
                    "交接提醒已发送",
                    "工作日收到重复通知",
                    "任务改派给新负责人",
                    "完成签收，取消提醒",
                    "交接待复核",
                    "确认收到新材料",
                    "未读提醒已合并",
                ][(i % 7) as usize],
            };
            insert.execute(params![
                i,
                scope,
                entity,
                format!("订单 A{entity}，第{i}号记录，{text}")
            ])?;
        }
        drop(insert);
        tx.commit()?;
    }
    let base = bytes(&db)?;
    let start = Instant::now();
    db.execute_batch(
        "CREATE TABLE latest(scope INTEGER,entity INTEGER,seq INTEGER,
        PRIMARY KEY(scope,entity)) WITHOUT ROWID;
        INSERT INTO latest SELECT scope,entity,max(seq) FROM events GROUP BY scope,entity;",
    )?;
    let state_ms = start.elapsed().as_millis() as u64;
    let with_state = bytes(&db)?;
    let start = Instant::now();
    {
        let tx = db.transaction()?;
        tx.execute_batch(
            "CREATE VIRTUAL TABLE terms USING fts5(tokens,content='',detail=none,columnsize=0);",
        )?;
        let mut read = tx.prepare("SELECT seq,scope,body FROM events")?;
        let mut write = tx.prepare("INSERT INTO terms(rowid,tokens) VALUES(?,?)")?;
        let mut cursor = read.query([])?;
        while let Some(row) = cursor.next()? {
            let body: String = row.get(2)?;
            let tokens = format!("s{} {}", row.get::<_, i64>(1)?, pairs(&body).join(" "));
            write.execute(params![row.get::<_, i64>(0)?, tokens])?;
        }
        drop(cursor);
        drop((read, write));
        tx.commit()?;
    }
    let fts_ms = start.elapsed().as_millis() as u64;
    let extra = bytes(&db)? - with_state;
    let mut cases = Vec::new();
    for term in ["改派", "夜班漏催", "交接超时"] {
        let query = format!("s1 AND {}", pairs(term).join(" AND "));
        let (a, scan) = measure(&db, SCAN, &[term])?;
        let (b, index) = measure(&db, SEARCH, &[term, &query])?;
        ensure!(a == b, "indexed results differ for {term}");
        match term {
            "夜班漏催" => ensure!(a == [1017, 217, 117, 17]),
            "交接超时" => ensure!(a.is_empty()),
            _ => ensure!(a.len() == 8),
        };
        cases.push(json!({"query":term,"hits":a,"scan":scan,"index":index}));
    }
    let (a, scan) = measure(
        &db,
        "SELECT seq FROM events WHERE scope=1 AND entity=17 ORDER BY seq DESC LIMIT 1",
        &[],
    )?;
    let (b, index) = measure(
        &db,
        "SELECT seq FROM latest WHERE scope=1 AND entity=17",
        &[],
    )?;
    ensure!(a == b && a == [1017]);
    cases.push(json!({"query":"A17","hits":a,"scan":scan,"index":index}));
    Ok(
        json!({"events":n,"base_bytes":base,"state_bytes":with_state-base,"fts_bytes":extra,
        "state_build_ms":state_ms,"fts_build_ms":fts_ms,"cases":cases}),
    )
}

fn main() -> Result<()> {
    let mut trials = Vec::new();
    for n in [10_000, 100_000, 1_000_000] {
        trials.push(experiment(n)?);
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "sqlite":rusqlite::version(), "os":std::env::consts::OS, "arch":std::env::consts::ARCH,
            "warm_runs":RUNS, "synthetic":true, "trials":trials
        }))?
    );
    Ok(())
}
