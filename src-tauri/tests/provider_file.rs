//! Run the installed command interface without opening a window or starting a model.
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn call(p: &Path, args: &[&str], input: &str, ok: bool) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mixwork"))
        .arg("--mixwork-providers")
        .args(args)
        .env("MIXWORK_PROVIDERS_FILE", p)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.success(), ok, "{out:?}");
    let result: Value = serde_json::from_slice(if ok { &out.stdout } else { &out.stderr }).unwrap();
    assert_eq!(result["ok"], ok);
    result
}

#[test]
fn configuration_is_additive_and_rejects_invalid_batches_without_disclosing_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("模型 配置").join("providers.json");
    let exe = std::env::current_exe().unwrap();
    let row = json!({"id":"office","label":"办公室","command":exe,"structured":false});
    let payload = json!([row]).to_string();
    assert_eq!(call(&file, &["path"], "", true)["path"], json!(file));
    assert_eq!(
        call(&file, &["check", "-"], &payload, true)["ids"],
        json!(["office"])
    );
    assert!(!file.exists());
    assert_eq!(
        call(&file, &["add"], &payload, true)["added"],
        json!(["office"])
    );
    let before = fs::read(&file).unwrap();
    assert_eq!(call(&file, &["add"], &payload, true)["added"], json!([]));
    let another = json!({"id":"next","command":exe,"label":"服务二","protocol":"mixwork.provider/v1","timeoutSeconds":30});
    for invalid in [
        json!([another,{"id":"office","command":exe,"label":"替换"}]),
        json!([another, another]),
        json!([{"id":"codex","label":"内置","command":exe}]),
        json!([{"id":"bad","label":"未知","command":exe,"env":"PRIVATE"}]),
        json!([{"id":"bad","label":"密钥","command":exe,"args":["--api-key","PRIVATE"]}]),
        json!([{"id":"bad","label":"格式","command":exe,"timeoutSeconds":0}]),
        json!([{"id":"bad","label":"类型","command":exe,"structured":"false"}]),
        json!([{"id":"bad","label":"名称","command":"relative.exe"}]),
        json!([{"id":"bad","label":"不可用","command":dir.path().join("missing.exe")}]),
    ] {
        let result = call(&file, &["add"], &invalid.to_string(), false);
        assert!(!result.to_string().contains("PRIVATE"));
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    let node = dir.path().join("node.exe");
    fs::copy(&exe, &node).unwrap();
    for args in [
        json!([]),
        json!(["-"]),
        json!(["cli.mjs"]),
        json!([dir.path().join("missing.mjs")]),
    ] {
        let candidate = json!([{"id":"node-cli","label":"Node CLI","command":node,"args":args}]);
        let result = call(&file, &["add"], &candidate.to_string(), false);
        assert!(result["error"].as_str().unwrap().contains("Node.js"));
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    let second = json!([another]).to_string();
    call(&file, &["add"], &second, true);
    assert_eq!(
        call(&file, &["check"], "", true)["ids"],
        json!(["office", "next"])
    );
    fs::write(&file, b"[broken").unwrap();
    call(&file, &["add"], &payload, false);
    assert_eq!(fs::read(&file).unwrap(), b"[broken");
}
