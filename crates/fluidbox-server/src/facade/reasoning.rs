//! fx and Pi speak Chat Completions. OpenAI rejects function tools with
//! nonzero effort on that endpoint. For these turns only, translate the
//! governed text/function subset to stateless Responses and return Chat SSE.
use super::{dialect_error, Body, Dialect, Response, RunSpec, StatusCode};
use serde_json::{json, Value};

// Apply the trusted revision after validation, including for Chat runners
// whose SDKs have no effort setting. Preserve unrelated SDK fields.
pub(super) fn pin_effort(dialect: Dialect, suffix: &str, body: &mut Value, level: &str) {
    let field = match dialect {
        Dialect::Chat => {
            body["reasoning_effort"] = json!(level);
            return;
        }
        Dialect::OpenAi => "reasoning",
        Dialect::Anthropic if suffix.ends_with("/count_tokens") => return,
        Dialect::Anthropic => "output_config",
    };
    if !body[field].is_object() {
        body[field] = json!({});
    }
    body[field]["effort"] = json!(level);
}

/// Finish a chat body for OpenAI when the run asks for no reasoning.
pub(super) fn plain_chat(body: &mut Value, spec: &RunSpec) {
    body["store"] = json!(false);
    body["stream"] = json!(true);
    body["stream_options"] = json!({"include_usage":true});
    if spec.reasoning_effort.is_some() || spec.model.starts_with("gpt-5.6-") {
        pin_effort(Dialect::Chat, "v1/chat/completions", body, "none");
    }
}

pub(super) fn request(chat: &Value, level: &str) -> Option<Value> {
    let mut input = vec![];
    for message in chat["messages"].as_array()? {
        let role = message["role"].as_str()?;
        match role {
            "tool" => input.push(json!({
                "type":"function_call_output", "call_id":message["tool_call_id"].as_str()?,
                "output":message["content"].as_str()?,
            })),
            "user" | "system" | "developer" | "assistant" => {
                if let Some(text) = message["content"].as_str().filter(|s| !s.is_empty()) {
                    input.push(json!({"role":role, "content":text}));
                }
                if role == "assistant" {
                    for call in message["tool_calls"].as_array().into_iter().flatten() {
                        input.push(json!({
                            "type":"function_call", "call_id":call["id"].as_str()?,
                            "name":call["function"]["name"].as_str()?,
                            "arguments":call["function"]["arguments"].as_str()?,
                        }));
                    }
                }
            }
            _ => return None,
        }
    }
    let mut tools = vec![];
    for tool in chat["tools"].as_array().into_iter().flatten() {
        let f = &tool["function"];
        // Construct from allowlisted fields. Never spread an untrusted
        // function object into a Responses tool or forward stored state.
        tools.push(json!({
            "type":"function", "name":f["name"].as_str()?,
            "description":f["description"].as_str().unwrap_or_default(),
            "parameters":f["parameters"], "strict":false,
        }));
    }
    Some(json!({
        "model":chat["model"],"input":input,"tools":tools,"store":false,"stream":false,
        "max_output_tokens":chat["max_completion_tokens"],"reasoning":{"effort":level}
    }))
}

fn chat_events(res: &Value) -> Option<String> {
    if res["status"] != "completed" {
        return None;
    }
    let mut text = String::new();
    let mut calls = vec![];
    for item in res["output"].as_array()? {
        match item["type"].as_str()? {
            "reasoning" => continue,
            "message" => {
                for part in item["content"].as_array()? {
                    text.push_str(part["text"].as_str().or_else(|| part["refusal"].as_str())?);
                }
            }
            "function_call" => calls.push(json!({
                "index":calls.len(),"id":item["call_id"].as_str()?,"type":"function",
                "function":{"name":item["name"].as_str()?,"arguments":item["arguments"].as_str()?},
            })),
            _ => return None,
        }
    }
    Some(emit_chat(res, text, calls))
}

pub(super) fn emit_chat(res: &Value, text: String, calls: Vec<Value>) -> String {
    let mut out = String::new();
    let mut emit = |delta: Value, finish: Value| {
        let event = json!({"id":res["id"],"object":"chat.completion.chunk","created":res["created_at"],
            "model":res["model"],"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        out.push_str(&format!("data: {event}\n\n"));
    };
    emit(json!({"role":"assistant"}), Value::Null);
    if !text.is_empty() {
        emit(json!({"content":text}), Value::Null);
    }
    if calls.is_empty() {
        emit(json!({}), json!("stop"));
    } else {
        emit(json!({"tool_calls":calls}), Value::Null);
        emit(json!({}), json!("tool_calls"));
    }
    let u = &res["usage"];
    let usage = json!({"id":res["id"],"object":"chat.completion.chunk","created":res["created_at"],
        "model":res["model"],"choices":[],"usage":{"prompt_tokens":u["input_tokens"],
        "completion_tokens":u["output_tokens"],"total_tokens":u["total_tokens"]}});
    out.push_str(&format!("data: {usage}\n\ndata: [DONE]\n\n"));
    out
}

// Called only after the facade has metered the original provider bytes.
pub(super) fn response(wire: Dialect, bytes: &[u8]) -> Response {
    match serde_json::from_slice(bytes)
        .ok()
        .as_ref()
        .and_then(match wire {
            Dialect::Anthropic => super::anthropic_chat::events,
            _ => chat_events,
        }) {
        Some(events) => Response::builder()
            .header("content-type", "text/event-stream")
            .header("cache-control", "no-cache")
            .body(Body::from(events))
            .unwrap(),
        // The provider has already billed this request. SDKs retry a 5xx, and
        // a repeat reaches the same output limit and is billed again.
        None => dialect_error(
            Dialect::Chat,
            StatusCode::UNPROCESSABLE_ENTITY,
            "incomplete or invalid model response",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconstructs_only_text_and_local_tool_calls() {
        let chat = json!({"model":"gpt-5.4","max_completion_tokens":8192,"previous_response_id":"bad",
            "tools":[{"type":"function","function":{"name":"Read","type":"web_search","parameters":{}}}],
            "messages":[{"role":"user","content":"read"},{"role":"assistant","content":null,
              "tool_calls":[{"id":"call_1","function":{"name":"Read","arguments":"{}"}}]},
              {"role":"tool","tool_call_id":"call_1","content":"ok"}]});
        let body = request(&chat, "high").unwrap();
        assert_eq!(body["input"][1]["type"], "function_call");
        assert_eq!(
            body["input"][2],
            json!({"type":"function_call_output","call_id":"call_1","output":"ok"})
        );
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["max_output_tokens"], 8192);
        assert_eq!(body["reasoning"]["effort"], "high");
        assert_eq!(body["store"], false);
        assert!(body.get("previous_response_id").is_none());
    }

    #[test]
    fn emits_tool_result_protocol_without_reasoning_or_partial_calls() {
        let mut res = json!({"status":"completed","output":[{"type":"reasoning","text":"private"},
            {"type":"function_call","name":"Read","arguments":"{}","call_id":"call_1"}]});
        let s = chat_events(&res).unwrap();
        assert!(
            s.contains("call_1") && s.contains("tool_calls") && s.ends_with("data: [DONE]\n\n")
        );
        assert!(!s.contains("private"));
        res["status"] = json!("incomplete");
        assert!(chat_events(&res).is_none());
        let refused = response(Dialect::OpenAi, res.to_string().as_bytes());
        assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
