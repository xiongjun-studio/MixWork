//! One mixwork.provider/v1 request per process. The process runner bounds the
//! total output and checks exit status. Never publish arbitrary event text.
use super::{model_id, DeliveryIssue, Notify};
use anyhow::{anyhow, bail, ensure, Result};
use serde::Deserialize;
use serde_json::{json, Value};

pub(super) fn request(stage: &str, prompt: &str) -> String {
    let data = json!({
        "schema": "mixwork.provider/v1",
        "type": "request",
        "stage": stage,
        "prompt": prompt,
    });
    format!("{data}\n")
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Event {
    Progress {
        percent: u8,
    },
    Result {
        output: Value,
        #[serde(default)]
        model: String,
    },
    Error {
        code: String,
    },
}

#[derive(Default)]
pub(super) struct Decoder {
    pending: Vec<u8>,
    result: Option<(String, Option<String>)>,
    next_percent: u8,
}

impl Decoder {
    pub(super) fn push(&mut self, bytes: &[u8], notify: &mut Notify<'_>) -> Result<()> {
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            self.pending.extend_from_slice(part);
            if part.last() == Some(&b'\n') {
                self.line(notify)?;
            }
        }
        Ok(())
    }

    fn line(&mut self, notify: &mut Notify<'_>) -> Result<()> {
        if self
            .pending
            .iter()
            .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        {
            self.pending.clear();
            return Ok(());
        }
        ensure!(
            self.result.is_none(),
            "CLI 在最终答复后仍发送事件，请只返回一次结果。"
        );
        let event: Event = serde_json::from_slice(&self.pending)
            .map_err(|_| anyhow!("CLI 事件不符合 mixwork.provider/v1，请检查输出格式。"))?;
        self.pending.clear();
        match event {
            Event::Progress { percent } => {
                ensure!(percent <= 100, "CLI 进度必须是 0 到 100 的整数。");
                // At most eleven audit records per request, even if the CLI floods stdout.
                if percent >= self.next_percent {
                    self.next_percent = (percent / 10 + 1) * 10;
                    notify("模型处理进度", &format!("已处理 {percent}%"));
                }
            }
            Event::Result { output, model } => {
                let text = match output {
                    Value::String(text) => text,
                    Value::Object(_) => output.to_string(),
                    _ => bail!("CLI 结果应为文本或 JSON 对象。"),
                };
                let text = crate::analysis::safe_text(&text);
                ensure!(!text.is_empty(), "CLI 没有返回可显示的答复。");
                self.result = Some((text, model_id(&Value::String(model)).map(str::to_owned)));
            }
            Event::Error { code } => match code.as_str() {
                "auth" => {
                    return Err(
                        DeliveryIssue("login", "CLI 认证失败，请检查登录状态。".into()).into(),
                    )
                }
                "busy" => bail!("CLI 服务繁忙，请稍后重试。"),
                "invalid" => bail!("CLI 无法处理本次请求，请检查输入与协议设置。"),
                "unavailable" => bail!("CLI 服务暂时不可用，请检查服务状态。"),
                _ => bail!("CLI 报告调用失败，请在本地检查服务。"),
            },
        }
        Ok(())
    }

    pub(super) fn finish(mut self, notify: &mut Notify<'_>) -> Result<(String, Option<String>)> {
        self.line(notify)?;
        self.result
            .ok_or_else(|| anyhow!("CLI 未返回 mixwork.provider/v1 最终结果。"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8], events: &mut Vec<String>) -> Result<(String, Option<String>)> {
        let mut decoder = Decoder::default();
        let mut notify = |title: &str, detail: &str| events.push(format!("{title} {detail}"));
        for chunk in bytes.chunks(1) {
            decoder.push(chunk, &mut notify)?;
        }
        decoder.finish(&mut notify)
    }

    #[test]
    fn request_preserves_multiline_input_on_one_line() {
        let prompt = "中🌙\r\n{\"type\":\"result\"}\n";
        let line = request("member", prompt);
        assert!(line.ends_with('\n') && line.lines().count() == 1);
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({
                "schema":"mixwork.provider/v1", "type":"request", "stage":"member", "prompt":prompt
            })
        );
    }

    #[test]
    fn split_utf8_crlf_and_final_unterminated_object() {
        let mut log = vec![];
        let stream = concat!(
            "\r\n{\"type\":\"progress\",\"percent\":42}\r\n",
            r#"{"type":"result","model":"glm-5.4","output":{"body":"好🌙","reasoning":"secret"}}"#
        );
        let (text, model) = parse(stream.as_bytes(), &mut log).unwrap();
        assert_eq!(text, r#"{"body":"好🌙"}"#);
        assert_eq!(model.as_deref(), Some("glm-5.4"));
        assert!(log.len() == 1 && log[0].ends_with("42%"));
    }

    #[test]
    fn progress_is_bounded_and_untrusted_metadata_stays_private() {
        let mut log = vec![];
        let mut stream = String::new();
        for n in (0..=100).chain((0..=100).rev()) {
            stream.push_str(&format!("{{\"type\":\"progress\",\"percent\":{n}}}\n"));
        }
        stream.push_str(
            r#"{"type":"result","model":"sk-secret","output":"<think>secret</think>ok"}"#,
        );
        stream.push_str("\n\n");
        assert_eq!(
            parse(stream.as_bytes(), &mut log).unwrap(),
            ("ok".into(), None)
        );
        assert_eq!(log.len(), 11);
        assert!(!log.concat().contains("secret"));
    }

    #[test]
    fn invalid_streams_cannot_return_partial_results_or_raw_diagnostics() {
        let result = r#"{"type":"result","output":"secret"}"#;
        for stream in [
            "".into(),
            "secret".into(),
            r#"{"type":"progress","percent":10}"#.into(),
            r#"{"type":"progress","percent":101}"#.into(),
            r#"{"type":"progress","percent":3.5}"#.into(),
            r#"{"type":"progress","percent":50,"message":"secret"}"#.into(),
            r#"{"type":"tool","command":"secret"}"#.into(),
            r#"{"type":"result","output":"   "}"#.into(),
            r#"{"type":"result","output":"<think>secret</think>"}"#.into(),
            r#"{"type":"result","output":[]}"#.into(),
            r#"{"type":"result","output":null}"#.into(),
            r#"{"type":"result","output":"secret","output":"ok"}"#.into(),
            r#"{"type":"error","code":"secret"}"#.into(),
            format!("{result}\n{result}"),
            format!("{result}\n{{\"type\":\"progress\",\"percent\":99}}"),
            format!("{result}\n{{\"type\":\"error\",\"code\":\"auth\"}}"),
        ] {
            let mut log = vec![];
            let err = parse(stream.as_bytes(), &mut log).unwrap_err();
            assert!(!format!("{err:?}{log:?}").contains("secret"));
        }
        assert!(parse(b"{\"type\":\"result\",\"output\":\"\xff\"}", &mut vec![]).is_err());
        let auth = parse(br#"{"type":"error","code":"auth"}"#, &mut vec![]).unwrap_err();
        assert_eq!(auth.downcast_ref::<DeliveryIssue>().unwrap().0, "login");
    }
}
