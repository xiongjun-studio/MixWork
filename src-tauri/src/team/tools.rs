//! A private, in-process MCP tools peer. The host supplies a read-only snapshot
//! for one conversation. There is no path, SQL or conversation ID parameter.
use super::{ensure, json, Result, Source, Value};
use anyhow::bail;

pub(crate) const TOOLS: [(&str, &str); 3] = [
    ("input", "本轮及已完成的用户输入"),
    ("decisions", "当前对话中的人工裁决"),
    ("results", "已完成的历史答复节选"),
];

// Ordinals belong to this goal_signal only. Never resolve a live channel
// here: the owner can edit or withdraw it while the CLI is running.
const VIEWS: [(&str, &str); 8] = [
    ("source1", "仅读取本批第 1 个来源"),
    ("source2", "仅读取本批第 2 个来源"),
    ("source3", "仅读取本批第 3 个来源"),
    ("source4", "仅读取本批第 4 个来源"),
    ("source5", "仅读取本批第 5 个来源"),
    ("source6", "仅读取本批第 6 个来源"),
    ("source7", "仅读取本批第 7 个来源"),
    ("source8", "仅读取本批第 8 个来源"),
];

pub(super) fn descriptors() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    TOOLS.iter().chain(&VIEWS)
}

pub(super) fn views(snapshots: &[super::Snapshot]) -> Vec<Source> {
    snapshots
        .iter()
        .zip(VIEWS)
        .map(|(s, (id, _))| Source {
            kind: id.into(),
            seq: s.head,
            text: s.text.clone(),
        })
        .collect()
}

pub(super) fn available(sources: &[Source]) -> Vec<&'static str> {
    descriptors()
        .filter(|(key, _)| sources.iter().any(|s| s.kind == *key))
        .map(|(key, _)| *key)
        .collect()
}

struct Peer<'a> {
    sources: &'a [Source],
    grant: &'a str,
    initialized: bool,
}

impl Peer<'_> {
    fn dispatch(&mut self, frame: Value) -> Result<Value> {
        ensure!(frame["jsonrpc"] == "2.0", "工具协议无效");
        let params = &frame["params"];
        let result = match frame["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"mixwork-journal","version":env!("CARGO_PKG_VERSION")}})
            }
            Some("notifications/initialized") => {
                self.initialized = true;
                return Ok(Value::Null);
            }
            Some("tools/list") if self.initialized => {
                json!({"tools":descriptors().filter(|(k,_)|*k==self.grant)
                .map(|(k,label)|json!({"name":k,"description":label,"inputSchema":{"type":"object","properties":{},"additionalProperties":false}})).collect::<Vec<_>>()})
            }
            Some("tools/call") if self.initialized => {
                ensure!(
                    params["name"] == self.grant
                        && params["arguments"] == json!({})
                        && available(self.sources).contains(&self.grant),
                    "不允许读取此工具或修改查询范围"
                );
                let records: Vec<_> = self
                    .sources
                    .iter()
                    .filter(|s| s.kind == self.grant)
                    .collect();
                json!({"content":[{"type":"text","text":serde_json::to_string(&records)?}]})
            }
            _ => bail!("只允许读取已分配的会话材料"),
        };
        Ok(json!({"jsonrpc":"2.0","id":frame["id"],"result":result}))
    }
}

pub(super) fn read(sources: &[Source], grant: &str) -> Result<Vec<Source>> {
    let mut peer = Peer {
        sources,
        grant,
        initialized: false,
    };
    peer.dispatch(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"mixwork","version":env!("CARGO_PKG_VERSION")}}}))?;
    peer.dispatch(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))?;
    let list = peer.dispatch(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))?;
    ensure!(list["result"]["tools"][0]["name"] == grant, "未知工具");
    let response=peer.dispatch(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":grant,"arguments":{}}}))?;
    Ok(serde_json::from_str(
        response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default(),
    )?)
}

#[test]
fn grants_are_narrow() {
    let sources = vec![
        Source {
            seq: 1,
            kind: "input".into(),
            text: "原始想法".into(),
        },
        Source {
            seq: 2,
            kind: "decisions".into(),
            text: "允许".into(),
        },
    ];
    let mut p = Peer {
        sources: &sources,
        grant: "input",
        initialized: true,
    };
    for params in [
        json!({"name":"decisions","arguments":{}}),
        json!({"name":"input","arguments":{"item":"another"}}),
    ] {
        assert!(p
            .dispatch(json!({"jsonrpc":"2.0","method":"tools/call","params":params}))
            .is_err());
    }
    assert_eq!(read(&sources, "input").unwrap().len(), 1);
    assert!(read(&sources, "network").is_err());
}

#[test]
fn snapshot_grants_are_per_batch() {
    let snapshots = [11, 22].map(|head| super::Snapshot {
        head,
        label: "private".into(),
        text: format!("sample {head}"),
    });
    let batch = views(&snapshots);
    assert_eq!(available(&batch), ["source1", "source2"]);
    let second = read(&batch, "source2").unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].seq, 22);
    assert_eq!(second[0].text, "sample 22");
    assert!(read(&views(&snapshots[1..]), "source2").is_err());
    assert!(read(&batch, "source9").is_err());
    assert!(read(&batch, "input").is_err());
}
