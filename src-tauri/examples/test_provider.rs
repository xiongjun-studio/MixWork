//! Offline CLI used by integration tests. Never registered by the app.
use serde_json::{json, Value};
use std::io::{self, Read};

#[path = "../src/team/demo.rs"]
mod demo;
mod analysis {
    use super::*;
    pub fn local_preview(input: &str, _: &[Value]) -> Value {
        json!({"title":input.chars().take(20).collect::<String>(), "summary":"测试答复",
               "body":format!("测试答复\n{input}"),"question":"","options":[]})
    }
}

fn main() {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).unwrap();
    let mut d: Value = serde_json::from_str(text.trim().lines().last().unwrap()).unwrap();
    let input = d["input"].as_str().unwrap_or_default().to_owned();
    if d["stage"].is_null() {
        let mut answer = analysis::local_preview(&input, &[]);
        if let Some(entries) = d["verifiedMemory"]["entries"].as_array() {
            answer["body"] = json!(format!("{input}\n{}", json!(entries)));
        }
        println!("{answer}");
        return;
    }
    // Real providers see the observation in the prompt, not the internal sample.
    if d["assignment"].is_object() {
        let sample = input
            .strip_prefix("本次观察\n")
            .and_then(|s| s.split_once("\n补充材料\n"))
            .map(|(s, _)| s)
            .unwrap_or_default();
        d["assignment"]["sample"] = json!(sample);
    }
    let mut result = demo::reply(&d);
    if d["stage"] == "review" && d["assignment"].is_object() {
        result["accept"] = json!(true);
        result["proofId"] = json!("P1");
        result.as_object_mut().unwrap().remove("proof");
        if d["priority"].is_object() && d["assignment"]["source"] != "file" {
            result["outcome"] = json!("wait");
            result["next"] = json!("");
        }
    }
    println!("{result}");
}
