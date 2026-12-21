//! Map the sandbox's text and local functions to native Anthropic Messages.
//! We rebuild each content block instead of accepting provider-specific
//! capabilities (remote tools, images or references) from the sandbox.
use super::{reasoning, Dialect};
use serde_json::{json, Value};

fn push(messages: &mut Vec<Value>, role: &str, block: Value) -> Option<()> {
    if messages.last().is_none_or(|m| m["role"] != role) {
        messages.push(json!({"role":role,"content":[]}));
    }
    messages.last_mut()?["content"].as_array_mut()?.push(block);
    Some(())
}

pub(super) fn request(chat: &Value, effort: Option<&str>) -> Option<Value> {
    let mut messages = Vec::new();
    let mut system = vec![];
    for msg in chat["messages"].as_array()? {
        let role = msg["role"].as_str()?;
        match role {
            "system" | "developer" if messages.is_empty() => system.push(msg["content"].as_str()?),
            "user" | "assistant" => {
                if let Some(text) = msg["content"].as_str().filter(|t| !t.is_empty()) {
                    push(&mut messages, role, json!({"type":"text","text":text}))?;
                }
                if role == "assistant" && !msg["tool_calls"].is_null() {
                    for call in msg["tool_calls"].as_array()? {
                        let function = &call["function"];
                        let input: Value =
                            serde_json::from_str(function["arguments"].as_str()?).ok()?;
                        push(
                            &mut messages,
                            role,
                            json!({
                                "type":"tool_use","id":call["id"].as_str()?,
                                "name":function["name"].as_str()?,"input":input.as_object()?
                            }),
                        )?;
                    }
                }
            }
            "tool" => push(
                &mut messages,
                "user",
                json!({
                    "type":"tool_result","tool_use_id":msg["tool_call_id"].as_str()?,
                    "content":msg["content"].as_str()?
                }),
            )?,
            _ => return None,
        }
    }
    let mut tools = vec![];
    for tool in chat["tools"].as_array().into_iter().flatten() {
        let f = &tool["function"];
        tools.push(json!({"name":f["name"].as_str()?,
            "description":f["description"].as_str().unwrap_or_default(),
            "input_schema":f["parameters"].as_object()?}));
    }
    let mut body = json!({"model":chat["model"],"max_tokens":chat["max_completion_tokens"],
        "messages":messages,"tools":tools,"stream":false});
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if let Some(level) = effort {
        reasoning::pin_effort(Dialect::Anthropic, "v1/messages", &mut body, level);
    }
    Some(body)
}

pub(super) fn events(res: &Value) -> Option<String> {
    let stop = res["stop_reason"].as_str()?;
    if !matches!(stop, "end_turn" | "stop_sequence" | "tool_use" | "refusal") {
        return None;
    }
    let mut text = String::new();
    let mut calls = vec![];
    for block in res["content"].as_array()? {
        match block["type"].as_str()? {
            "text" => text.push_str(block["text"].as_str()?),
            "thinking" | "redacted_thinking" => continue,
            "tool_use" => calls.push(json!({
                "index":calls.len(),"id":block["id"].as_str()?,"type":"function",
                "function":{"name":block["name"].as_str()?,
                  "arguments":serde_json::to_string(block["input"].as_object()?).ok()?}
            })),
            _ => return None,
        }
    }
    if (stop == "tool_use") == calls.is_empty() {
        return None;
    }
    let u = super::anthropic_usage_from_value(&res["usage"]);
    let input = u.input_tokens + u.cache_read_tokens + u.cache_write_tokens;
    let meta = json!({"id":res["id"],"model":res["model"],"created_at":chrono::Utc::now().timestamp(),
        "usage":{"input_tokens":input,"output_tokens":u.output_tokens,"total_tokens":input+u.output_tokens}});
    Some(reasoning::emit_chat(&meta, text, calls))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouped_tool_results_preserve_ids_and_exclude_provider_tools() {
        let chat = json!({"model":"claude-sonnet-4-6","max_completion_tokens":8192,
          "tools":[{"type":"function","function":{"type":"web_search","name":"Read","parameters":{"type":"object"}}}],
          "messages":[{"role":"system","content":"review"},{"role":"user","content":"read"},
            {"role":"assistant","tool_calls":[
              {"id":"one","function":{"name":"Read","arguments":"{\"path\":\"a\"}"}},
              {"id":"two","function":{"name":"Read","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"one","content":"a"},
            {"role":"tool","tool_call_id":"two","content":"b"}]});
        let body = request(&chat, Some("high")).unwrap();
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        assert_eq!(body["messages"][1]["content"][0]["input"]["path"], "a");
        assert_eq!(body["messages"][2]["content"][1]["tool_use_id"], "two");
        assert_eq!(body["system"], "review");
        assert_eq!(body["max_tokens"], 8192);
        assert!(body["tools"][0].get("type").is_none());
        assert_eq!(body["output_config"]["effort"], "high");
        assert!(request(&chat, None).unwrap().get("output_config").is_none());
    }

    #[test]
    fn completed_tool_calls_only_and_no_thinking_blocks() {
        let mut res = json!({"stop_reason":"tool_use","content":[{"type":"thinking","thinking":"private"},
            {"type":"tool_use","id":"toolu_1","name":"Read","input":{"path":"test"}}]});
        let s = events(&res).unwrap();
        assert!(s.contains("toolu_1") && s.contains("tool_calls") && !s.contains("private"));
        res["stop_reason"] = json!("max_tokens");
        assert!(events(&res).is_none());
    }
}
