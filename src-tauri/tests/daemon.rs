//! Real desktop wire protocol and isolated data directory, no external model.
use serde_json::{json, Value};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::{
    fs,
    io::{Read, Write},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
#[cfg(windows)]
use uds_windows::UnixStream;

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn within(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "background state did not converge"
        );
        thread::sleep(Duration::from_millis(20));
    }
}
// Exercise the same stdin/stdout transport as a user-supplied Node CLI.
fn test_cli(dir: &std::path::Path) {
    fs::create_dir_all(dir).unwrap();
    let script = dir.join("test-provider.cjs");
    fs::write(
        &script,
        r#"const fs=require('node:fs')
const d=JSON.parse(fs.readFileSync(0,'utf8').trim().split('\n').at(-1))
const answer={title:'测试',body:'已核对交接记录。',summary:'完成',question:'',options:[]}
const next=d.assignment?.task?'':'交叉检查待办标记与重复内容'
console.log(JSON.stringify(!d.stage?answer:d.stage==='plan'?
 {issue:'核对交接',criterion:'可核对',members:[],reason:'直接答复',answer}:
 {accept:true,useful:[],reason:'已核对',proofId:'P1',outcome:next?'advance':'wait',next}))"#,
    )
    .unwrap();
    let node = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    let path = String::from_utf8(node.stdout).unwrap();
    fs::write(
        dir.join("fixture.json"),
        json!([{"id":"offline","label":"测试服务","command":path.trim(),"args":[script]}])
            .to_string(),
    )
    .unwrap();
}
fn start(dir: &std::path::Path) -> (ChildGuard, Value) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_mixwork"));
    cmd.arg("--mixwork-service")
        .env("MIXWORK_DATA", dir)
        .env("MIXWORK_SEED", "0")
        .env_remove("MIXWORK_IMPORT_DIR")
        .env_remove("MIXWORK_PROVIDERS_FILE");
    let providers = dir.join("fixture.json");
    if providers.exists() {
        cmd.env("MIXWORK_PROVIDERS_FILE", providers);
    }
    let path = dir.join("desktop-ipc-v20.json");
    let stale = fs::read(&path).ok();
    let child = ChildGuard(cmd.spawn().unwrap());
    within(|| fs::read(&path).is_ok_and(|bytes| Some(bytes) != stale));
    (
        child,
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap(),
    )
}
fn send(ep: &Value, request: Value) -> UnixStream {
    let mut stream = UnixStream::connect(ep["path"].as_str().unwrap()).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    writeln!(stream, "{}", json!({"key":ep["key"],"request":request})).unwrap();
    stream
}
fn subscribe(ep: &Value) -> UnixStream {
    let mut s = send(ep, Value::Null);
    let mut ack = [0];
    s.read_exact(&mut ack).unwrap();
    assert_eq!(ack, [1]);
    s
}
fn call(ep: &Value, request: Value) -> Value {
    let response: Result<Value, String> = serde_json::from_reader(send(ep, request)).unwrap();
    response.unwrap()
}
fn enable(ep: &Value) {
    call(
        ep,
        json!({"op":"watch_set","enabled":true,"period":1,"hours":1,"version":0}),
    );
    within(|| call(ep, json!({"op":"watch"}))["goal"]["checks"] == 1);
}

#[test]
fn separate_data_folders_with_spaces_and_unicode_survive_restart() {
    let base = tempfile::tempdir().unwrap();
    let a = base.path().join("项目 甲").join("MixWork-Data");
    let b = base.path().join("项目 乙").join("MixWork-Data");
    test_cli(&a);
    let (mut first, ep) = start(&a);
    let client = subscribe(&ep);
    let (_second, other) = start(&b);
    let _second_client = subscribe(&other);
    let id = call(
        &ep,
        json!({"op":"submit","provider":"offline","input":"项目甲的记录","nonce":"check-folder"}),
    )["id"]
        .clone();
    within(|| call(&ep, json!({"op":"detail","id":id}))["item"]["state"] == "done");
    let audit = call(&ep, json!({"op":"verify"}));
    assert_eq!(audit["ok"], true);
    assert_eq!(call(&other, json!({"op":"overview"}))["items"], json!([]));
    for dir in [&a, &b] {
        assert!(dir.join("mixwork.sqlite").is_file());
        assert!(dir.join("model-services.sqlite").is_file());
    }
    drop(client);
    within(|| first.0.try_wait().unwrap().is_some());
    let (_reopened, ep) = start(&a);
    let _client = subscribe(&ep);
    assert_eq!(call(&ep, json!({"op":"overview"}))["items"][0]["id"], id);
    assert_eq!(call(&ep, json!({"op":"verify"})), audit);
    assert_eq!(call(&other, json!({"op":"overview"}))["items"], json!([]));
}

#[test]
fn background_owns_queue_reconnects_and_exits_when_paused() {
    let dir = tempfile::tempdir().unwrap();
    test_cli(dir.path());
    let (mut server, ep) = start(dir.path());
    let client = subscribe(&ep);
    enable(&ep);
    call(
        &ep,
        json!({"op":"submit","provider":"offline","input":"检查可靠性","nonce":"test"}),
    );
    drop(client);
    thread::sleep(Duration::from_millis(2300));
    let other = subscribe(&ep);
    within(|| call(&ep, json!({"op":"watch"}))["counts"]["verified"] == 1);
    let overview = call(&ep, json!({"op":"overview"}));
    assert_eq!(overview["items"].as_array().unwrap().len(), 1);
    assert_eq!(overview["items"][0]["state"], "done");
    call(
        &ep,
        json!({"op":"watch_set","enabled":false,"period":1,"hours":null,"version":1}),
    );
    assert_eq!(call(&ep, json!({"op":"verify"}))["ok"], true);
    drop(other);
    within(|| server.0.try_wait().unwrap().is_some());
    assert!(!dir.path().join("desktop-ipc-v20.json").exists());
}
#[test]
#[ignore = "uses a real one-minute deadline"]
fn scheduled_review_runs_without_a_connected_window() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, ep) = start(dir.path());
    let client = subscribe(&ep);
    enable(&ep);
    drop(client);
    thread::sleep(Duration::from_secs(63));
    let db = rusqlite::Connection::open_with_flags(
        dir.path().join("mixwork.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let checks: i64 = db
        .query_row("SELECT checks FROM reliability_goal", [], |r| r.get(0))
        .unwrap();
    assert_eq!(checks, 2);
    drop(db);
    let other = subscribe(&ep);
    call(
        &ep,
        json!({"op":"watch_set","enabled":false,"period":1,"hours":null,"version":1}),
    );
    drop(other);
    within(|| server.0.try_wait().unwrap().is_some());
}

#[cfg(unix)]
#[test]
fn crash_between_receipt_and_completion_restores_answer_without_resending() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let calls = dir.join("calls");
    let fixture = dir.join("agent.sh");
    fs::write(
        &fixture,
        r#"cat >/dev/null
echo call >> "$1"
echo '{"title":"原答复","body":"从完整回执恢复","summary":"完成"}'
"#,
    )
    .unwrap();
    fs::write(
        dir.join("fixture.json"),
        json!([{"id":"fixture","label":"测试命令","command":"/bin/sh","args":[fixture,calls]}])
            .to_string(),
    )
    .unwrap();
    let (mut server, ep) = start(dir);
    let client = subscribe(&ep);
    enable(&ep);
    let db = rusqlite::Connection::open(dir.join("mixwork.sqlite")).unwrap();
    // Block the completion transaction, leaving the receipt on disk. No test
    // hook or fault injection is compiled into the production service.
    db.execute_batch(
        "CREATE TRIGGER interrupt_completion BEFORE UPDATE OF status ON runs
        WHEN NEW.status='done' BEGIN SELECT RAISE(ABORT,'simulated interruption'); END;",
    )
    .unwrap();
    let item = call(
        &ep,
        json!({"op":"submit","provider":"fixture","nonce":"only-once","input":"测试服务恢复"}),
    )["id"]
        .clone();
    within(|| {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE kind='output')",
            [],
            |row| row.get(0),
        )
        .unwrap()
    });
    server.0.kill().unwrap();
    server.0.wait().unwrap();
    drop(client);
    assert_eq!(
        db.query_row("SELECT status FROM runs", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "running"
    );
    db.execute_batch("DROP TRIGGER interrupt_completion")
        .unwrap();
    let (_restarted, new_ep) = start(dir);
    let _window = subscribe(&new_ep);
    within(|| call(&new_ep, json!({"op":"watch"}))["counts"]["verified"] == 1);
    let detail = call(&new_ep, json!({"op":"detail","id":item}));
    assert_eq!(detail["item"]["state"], "done");
    let replies: Vec<_> = detail["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "result")
        .collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["detail"]["body"], "从完整回执恢复");
    assert_eq!(fs::read_to_string(calls).unwrap(), "call\n");
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE kind='watch_recovered'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(call(&new_ep, json!({"op":"verify"}))["ok"], true);
}

fn fixture_goal(file: &std::path::Path) -> Value {
    json!({"op":"goal_create","spec":{"target":"检查交接记录是否重复或遗漏","criterion":"能核对行数与待办","provider":"offline",
        "source":"file","file":file,"period":1,"hours":1,"budget":5,"nonce":"automatic"}})
}

#[test]
#[ignore = "uses a real one-minute deadline"]
fn advances_next_task_with_no_window_and_no_reliability_watch() {
    let dir = tempfile::tempdir().unwrap();
    test_cli(dir.path());
    let file = dir.path().join("samples.md");
    fs::write(&file, "夜班交接\n夜班交接\n- [ ] 待办").unwrap();
    let (mut server, ep) = start(dir.path());
    let sub = subscribe(&ep);
    let id = call(&ep, fixture_goal(&file))["id"].clone();
    let detail = || call(&ep, json!({"op":"detail","id":id}));
    within(|| {
        let snapshot = detail();
        snapshot["goal"]["state"] == "active" && snapshot["goal"]["used"] == 1
    });
    assert_eq!(detail()["goal"]["task"], "交叉检查待办标记与重复内容");
    drop(sub);
    thread::sleep(Duration::from_secs(63));
    let db = rusqlite::Connection::open_with_flags(
        dir.path().join("mixwork.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM runs WHERE status='done'", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        2
    );
    drop(db);
    let sub = subscribe(&ep);
    let d = detail();
    assert_eq!(d["goal"]["state"], "active");
    assert_eq!(d["goal"]["task"], "");
    assert_eq!(d["goal"]["used"], 2);
    assert_eq!(call(&ep, json!({"op":"watch"}))["goal"]["enabled"], false);
    call(
        &ep,
        json!({"op":"goal_control","id":id,"action":"pause","version":d["goal"]["version"]}),
    );
    assert_eq!(call(&ep, json!({"op":"verify"}))["ok"], true);
    drop(sub);
    within(|| server.0.try_wait().unwrap().is_some());
}

#[test]
#[cfg(unix)]
fn probe_outlives_idle_grace_and_releases_service_after_reply() {
    let dir = tempfile::tempdir().unwrap();
    let (mut server, ep) = start(dir.path());
    let data = call(
        &ep,
        json!({"op":"provider_save","revision":0,"spec":{
            "label":"慢速本机检查","command":"/bin/sh","args":["-c","/bin/sleep 2.5 && echo OK"],
            "timeoutSeconds":4,"maxConcurrency":1,"enabled":true,"structured":false,"deployment":"local","protocol":"text"
        }}),
    );
    let id = &data["entries"][0]["id"];
    let result = call(&ep, json!({"op":"provider_test","id":id,"revision":1}));
    assert_eq!(result["entries"][0]["health"]["ok"], true);
    within(|| server.0.try_wait().unwrap().is_some());
    let (_server, new_ep) = start(dir.path());
    let saved = call(&new_ep, json!({"op":"provider_catalog"}));
    assert_eq!(saved["entries"][0]["id"], *id);
    assert_eq!(saved["entries"][0]["health"]["ok"], true);
}

#[test]
fn storage_lease_releases_on_disconnect_and_rejects_live_watch() {
    use std::io::BufRead;
    let dir = tempfile::tempdir().unwrap();
    let (_server, ep) = start(dir.path());
    let _sub = subscribe(&ep);
    let mut line = String::new();
    let mut hold = std::io::BufReader::new(send(&ep, json!({"op":"storage_hold"})));
    hold.read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!({"Ok":null})
    );
    drop(hold);
    enable(&ep);
    let result: Result<(), String> =
        serde_json::from_reader(send(&ep, json!({"op":"storage_hold"}))).unwrap();
    assert!(result.unwrap_err().contains("暂停"));
    assert_eq!(call(&ep, json!({"op":"watch"}))["goal"]["enabled"], true);
}
