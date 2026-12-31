//! Single-pass dependency-root parser and frame helpers for pi's JSONL RPC protocol.
//!
//! Both the runtime stdout loop and the WebSocket relay consume this module so neither depends on the other and no
//! megabyte `get_messages` response or tool output is ever reparsed or misclassified.

use serde::Deserialize;
use std::borrow::Cow;

use crate::logs::Reply;

/// Validate an incoming client RPC `id` at the WebSocket boundary (short, no control chars).
pub fn is_valid_rpc_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && !id.chars().any(char::is_control)
}

/// Extract a top-level string field from a JSON object line without descending into nested objects/arrays.
/// Properly decodes JSON escape sequences when present so escaped RPC IDs are never dropped or misrouted.
pub fn top_level_str<'a>(line: &'a str, target_key: &str) -> Option<Cow<'a, str>> {
    let b = line.as_bytes();
    let mut i = 0;
    let len = b.len();
    while i < len && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if b.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let skip_str = |mut j: usize| -> Option<(usize, bool)> {
        j += 1;
        let mut escaped = false;
        while j < len {
            match b[j] {
                b'\\' => {
                    escaped = true;
                    j += 2;
                }
                b'"' => return Some((j, escaped)),
                _ => j += 1,
            }
        }
        None
    };
    let skip_ws = |mut j: usize| {
        while j < len && b[j].is_ascii_whitespace() {
            j += 1;
        }
        j
    };
    loop {
        i = skip_ws(i);
        if i >= len || b[i] == b'}' {
            return None;
        }
        if b[i] == b',' {
            i += 1;
            continue;
        }
        if b[i] != b'"' {
            return None;
        }
        let key_start = i + 1;
        let (key_end, key_esc) = skip_str(i)?;
        let key_raw = &line[key_start..key_end];
        let matched = if key_esc {
            serde_json::from_str::<String>(&line[i..=key_end]).ok().as_deref() == Some(target_key)
        } else {
            key_raw == target_key
        };
        i = skip_ws(key_end + 1);
        if b.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(i + 1);
        if i >= len {
            return None;
        }
        match b[i] {
            b'"' => {
                let val_start = i + 1;
                let (val_end, val_esc) = skip_str(i)?;
                if matched {
                    return if val_esc {
                        serde_json::from_str::<String>(&line[i..=val_end]).ok().map(Cow::Owned)
                    } else {
                        Some(Cow::Borrowed(&line[val_start..val_end]))
                    };
                }
                i = val_end + 1;
            }
            b'{' | b'[' => {
                if matched {
                    return None;
                }
                let mut depth = 1usize;
                i += 1;
                while i < len && depth > 0 {
                    match b[i] {
                        b'"' => {
                            let (end, _) = skip_str(i)?;
                            i = end + 1;
                        }
                        b'{' | b'[' => {
                            depth += 1;
                            i += 1;
                        }
                        b'}' | b']' => {
                            depth -= 1;
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
            }
            _ => {
                if matched {
                    return None;
                }
                while i < len && !matches!(b[i], b',' | b'}') {
                    i += 1;
                }
            }
        }
    }
}

/// A response line's top-level request id (`Some(Some(id))` or `Some(None)`), or `None` if not a response line.
/// Never matches nested `"id"` fields inside `data`, and handles escaped characters in `"id"`.
pub fn response_id(line: &str) -> Option<Option<Cow<'_, str>>> {
    if line.starts_with(r#"{"type":"response""#) {
        return Some(top_level_str(line, "id"));
    }
    if line.starts_with(r#"{"id":""#) && top_level_str(line, "type").as_deref() == Some("response") {
        return Some(top_level_str(line, "id"));
    }
    None
}

/// A response to a command (`{"type":"response"…` or `{"id":"…","type":"response"…`).
pub fn is_response(line: &str) -> bool {
    response_id(line).is_some()
}

/// The frame that says pi has ended. Written out by hand: the WebSocket loop finds it by its
/// `{"type":"oven_exit"` prefix, and `json!` would sort `"code"` before `"type"`.
pub fn exit_frame(code: Option<i32>) -> String {
    format!(r#"{{"type":"oven_exit","code":{}}}"#, code.map_or_else(|| "null".to_owned(), |c| c.to_string()))
}

/// pi's `message_update` comes with every piece of an answer, a few hundred a reply, each with the reply's whole
/// `usage` (tokens and cost, about 170 bytes; more than the piece). The page reads only the output token count from it.
/// Kept: the event as it is, minus a `partial` copy of the answer when one comes; `usage.output`. The event's `type`
/// stays first (the server's own checks look for it there).
pub fn slim_update(line: &str) -> Option<String> {
    if !line.starts_with(r#"{"type":"message_update""#) {
        return None;
    }
    let mut v: serde_json::Value = serde_json::from_str(line).ok()?;
    let mut ev = std::mem::take(v.get_mut("assistantMessageEvent")?.as_object_mut()?);
    let kind = ev.remove("type")?;
    let output = v
        .pointer("/usage/output")
        .or_else(|| ev.get("partial").and_then(|p| p.pointer("/usage/output")))
        .cloned();
    ev.remove("partial");
    let mut out = String::from(r#"{"type":"message_update""#);
    if let Some(n) = output {
        out.push_str(&format!(r#","usage":{{"output":{n}}}"#));
    }
    out.push_str(&format!(r#","assistantMessageEvent":{{"type":{kind}"#));
    for (k, val) in &ev {
        out.push(',');
        out.push_str(&serde_json::Value::String(k.clone()).to_string());
        out.push(':');
        out.push_str(&val.to_string());
    }
    out.push_str("}}");
    Some(out)
}

pub struct AssistantMessageEnd {
    pub reply: Reply,
    pub model_pair: Option<(String, String)>,
}

pub struct StateResponse {
    pub id: Option<String>,
    pub command: String,
    pub success: bool,
    pub session_file: Option<String>,
    pub model: Option<(String, String)>,
}

pub enum PiEvent {
    AgentStart,
    AgentSettled,
    MessageStart,
    AssistantEnd(AssistantMessageEnd),
    AutoRetryStart,
    AutoRetryEnd { success: bool, final_error: Option<String> },
    CompactionStart,
    CompactionEnd,
    QueueUpdate { waiting: bool },
    StateResponse(StateResponse),
    ExtUi,
    Other,
}

/// Parse only the small structured fields the runtime needs, skipping message bodies and megabyte `get_messages`
/// payloads completely.
pub fn parse_event(line: &str) -> PiEvent {
    if is_response(line) {
        let Some(cmd) = top_level_str(line, "command") else { return PiEvent::Other };
        if !matches!(cmd.as_ref(), "set_model" | "get_state" | "cycle_model") {
            return PiEvent::Other;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
            let id = v["id"].as_str().map(str::to_owned);
            let success = v["success"].as_bool().unwrap_or(false);
            let session_file = (cmd == "get_state" && success)
                .then(|| v["data"]["sessionFile"].as_str().map(str::to_owned))
                .flatten();
            let model = if success && matches!(cmd.as_ref(), "get_state" | "cycle_model") {
                match (v["data"]["model"]["provider"].as_str(), v["data"]["model"]["id"].as_str()) {
                    (Some(p), Some(m)) if !p.is_empty() && !m.is_empty() => Some((p.to_owned(), m.to_owned())),
                    _ => None,
                }
            } else {
                None
            };
            return PiEvent::StateResponse(StateResponse {
                id,
                command: cmd.into_owned(),
                success,
                session_file,
                model,
            });
        }
        return PiEvent::Other;
    }

    if line.starts_with(r#"{"type":"agent_start""#) {
        return PiEvent::AgentStart;
    }
    if line.starts_with(r#"{"type":"agent_settled""#) {
        return PiEvent::AgentSettled;
    }
    if line.starts_with(r#"{"type":"message_start""#) {
        return PiEvent::MessageStart;
    }
    if line.starts_with(r#"{"type":"auto_retry_start""#) {
        return PiEvent::AutoRetryStart;
    }
    if line.starts_with(r#"{"type":"compaction_start""#) {
        return PiEvent::CompactionStart;
    }
    if line.starts_with(r#"{"type":"compaction_end""#) {
        return PiEvent::CompactionEnd;
    }
    if line.starts_with(r#"{"type":"extension_ui_request""#) {
        return PiEvent::ExtUi;
    }
    if line.starts_with(r#"{"type":"auto_retry_end""#) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RetryEnd {
            success: bool,
            final_error: Option<String>,
        }
        if let Ok(e) = serde_json::from_str::<RetryEnd>(line) {
            return PiEvent::AutoRetryEnd { success: e.success, final_error: e.final_error };
        }
        return PiEvent::Other;
    }
    if line.starts_with(r#"{"type":"queue_update""#) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Queue {
            #[serde(default)]
            steering: Vec<serde_json::Value>,
            #[serde(default)]
            follow_up: Vec<serde_json::Value>,
        }
        if let Ok(q) = serde_json::from_str::<Queue>(line) {
            return PiEvent::QueueUpdate { waiting: !q.steering.is_empty() || !q.follow_up.is_empty() };
        }
        return PiEvent::Other;
    }
    if line.starts_with(r#"{"type":"message_end""#) {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Usage {
            #[serde(default)]
            input: u64,
            #[serde(default)]
            output: u64,
            #[serde(default)]
            cache_read: u64,
            #[serde(default)]
            cache_write: u64,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Msg {
            role: Option<String>,
            provider: Option<String>,
            model: Option<String>,
            stop_reason: Option<String>,
            usage: Option<Usage>,
            error_message: Option<String>,
        }
        #[derive(Deserialize)]
        struct End {
            message: Msg,
        }
        if let Ok(end) = serde_json::from_str::<End>(line) {
            let m = end.message;
            if m.role.as_deref() == Some("assistant") {
                let u = m.usage.unwrap_or(Usage { input: 0, output: 0, cache_read: 0, cache_write: 0 });
                let model_pair = match (&m.provider, &m.model) {
                    (Some(p), Some(id)) if !p.is_empty() && !id.is_empty() && p.len() <= 200 && id.len() <= 200 => {
                        Some((p.clone(), id.clone()))
                    }
                    _ => None,
                };
                let reply = Reply {
                    provider: m.provider,
                    model: m.model,
                    stop: m.stop_reason,
                    input: u.input,
                    output: u.output,
                    read: u.cache_read,
                    write: u.cache_write,
                    error: m.error_message,
                };
                return PiEvent::AssistantEnd(AssistantMessageEnd { reply, model_pair });
            }
        }
        return PiEvent::Other;
    }
    PiEvent::Other
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_response_and_its_id_including_escapes() {
        assert_eq!(response_id(r#"{"id":"ab-1","type":"response","command":"get_state"}"#).as_ref().map(|o| o.as_deref()), Some(Some("ab-1")));
        assert_eq!(response_id(r#"{"type":"response","command":"set_model"}"#).as_ref().map(|o| o.as_deref()), Some(None));
        assert_eq!(response_id(r#"{"type":"response","id":"z-9","command":"get_state"}"#).as_ref().map(|o| o.as_deref()), Some(Some("z-9")));
        // Escaped quotes / backslashes in top-level id must decode accurately instead of returning None!
        assert_eq!(
            response_id(r#"{"id":"a\"b\\c","type":"response","command":"get_state"}"#).as_ref().map(|o| o.as_deref()),
            Some(Some("a\"b\\c"))
        );
        assert_eq!(
            response_id(r#"{"type":"response","id":"x\"y","command":"get_state"}"#).as_ref().map(|o| o.as_deref()),
            Some(Some("x\"y"))
        );
        assert!(response_id(r#"{"type":"message_end","id":"x"}"#).is_none());
        assert!(response_id(r#"{"id":"x","type":"extension_ui_request"}"#).is_none());
        // Nested `data.id` must NOT be mistaken for a top-level request `id`!
        assert_eq!(
            response_id(r#"{"type":"response","command":"set_model","success":true,"data":{"id":"claude-sonnet"}}"#).as_ref().map(|o| o.as_deref()),
            Some(None)
        );
        assert_eq!(top_level_str(r#"{"type":"response","command":"set_model","data":{"command":"other"}}"#, "command").as_deref(), Some("set_model"));
        // Multibyte Korean characters must never slice inside a UTF-8 char boundary.
        for pad in 0..3 {
            let line = format!(r#"{{"type":"response","command":"set_model","data":{{"name":"{}{}"}}}}"#, "a".repeat(pad), "모델".repeat(60));
            assert_eq!(response_id(&line).as_ref().map(|o| o.as_deref()), Some(None));
        }
    }

    #[test]
    fn an_update_keeps_its_piece_and_the_output_count_only() {
        let answer = "x".repeat(5000);
        let partial = serde_json::json!({ "role": "assistant", "content": [{ "type": "text", "text": answer }], "usage": { "input": 9, "output": 1234 } });
        let line = serde_json::json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_delta", "contentIndex": 0, "delta": "a\"b", "partial": partial }, "message": partial }).to_string();
        let line = line
            .replacen(r#"{"assistantMessageEvent""#, r#"{"type":"message_update","assistantMessageEvent""#, 1)
            .replacen(r#","type":"message_update"}"#, "}", 1);
        assert!(line.starts_with(r#"{"type":"message_update""#) && line.len() > 10_000, "{}", &line[..80]);
        let slim = slim_update(&line).unwrap();
        assert!(slim.starts_with(r#"{"type":"message_update","usage":{"output":1234},"assistantMessageEvent":{"type":"text_delta""#), "{slim}");
        assert!(slim.len() < 200, "{slim}");
        let v: serde_json::Value = serde_json::from_str(&slim).unwrap();
        assert_eq!(v["assistantMessageEvent"]["delta"], "a\"b");
        assert_eq!(v["assistantMessageEvent"]["contentIndex"], 0);
        assert_eq!(v["usage"]["output"], 1234);
        assert!(v.get("message").is_none() && v["assistantMessageEvent"].get("partial").is_none());
        let rpc = r#"{"type":"message_update","usage":{"input":10,"output":77,"cacheRead":0,"cacheWrite":0,"totalTokens":87,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"조각"}}"#;
        assert_eq!(slim_update(rpc).unwrap(), r#"{"type":"message_update","usage":{"output":77},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"조각"}}"#);
        let end = r#"{"type":"message_update","assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"all of it","partial":{"content":[]}},"message":{}}"#;
        let v: serde_json::Value = serde_json::from_str(&slim_update(end).unwrap()).unwrap();
        assert_eq!(v["assistantMessageEvent"]["content"], "all of it");
        assert!(slim_update(r#"{"type":"message_end","message":{}}"#).is_none());
    }

    #[test]
    fn parses_lifecycle_retry_limit_and_state_events() {
        assert!(matches!(parse_event(r#"{"type":"agent_start"}"#), PiEvent::AgentStart));
        assert!(matches!(parse_event(r#"{"type":"agent_settled","aborted":false}"#), PiEvent::AgentSettled));
        assert!(matches!(
            parse_event(r#"{"type":"auto_retry_end","success":false,"attempt":3,"finalError":"503"}"#),
            PiEvent::AutoRetryEnd { success: false, final_error: Some(ref e) } if e == "503"
        ));
        assert!(matches!(
            parse_event(r#"{"type":"auto_retry_end","success":true,"attempt":2}"#),
            PiEvent::AutoRetryEnd { success: true, .. }
        ));
        let ok = r#"{"id":"1","type":"response","command":"get_state","success":true,"data":{"sessionFile":"/s/a.jsonl","model":{"provider":"anthropic","id":"claude-sonnet"}}}"#;
        match parse_event(ok) {
            PiEvent::StateResponse(r) => {
                assert_eq!(r.session_file.as_deref(), Some("/s/a.jsonl"));
                assert_eq!(r.model, Some(("anthropic".into(), "claude-sonnet".into())));
            }
            _ => panic!("expected StateResponse"),
        }
        // toolResult mentioning assistant/error/set_model must NEVER parse as AssistantEnd or StateResponse!
        let tr = r#"{"type":"message_end","message":{"role":"toolResult","content":[{"type":"text","text":"\"role\":\"assistant\",\"stopReason\":\"error\",\"provider\":\"anthropic\""}]}}"#;
        assert!(matches!(parse_event(tr), PiEvent::Other));
        // Assistant limit error classifies cleanly via resume::classify_error.
        let claude = r#"{"type":"message_end","message":{"role":"assistant","provider":"anthropic","model":"claude-opus-5-5","stopReason":"error","errorMessage":"Anthropic beta messages request failed: HTTP 429 Too Many Requests: {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"This request would exceed your account's rate limit. Please try again later.\"}}"}}"#;
        match parse_event(claude) {
            PiEvent::AssistantEnd(end) => {
                assert_eq!(end.model_pair, Some(("anthropic".into(), "claude-opus-5-5".into())));
                assert_eq!(
                    crate::resume::classify_error(end.reply.error.as_deref().unwrap(), end.reply.provider.as_deref()),
                    Some(crate::resume::Limit::Maybe)
                );
            }
            _ => panic!("expected AssistantEnd"),
        }
    }

    #[test]
    fn reads_a_reply_without_its_content() {
        let l = r#"{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"\"role\":\"user\""}],"provider":"anthropic","model":"claude-sonnet-5-5","usage":{"input":4,"output":1130,"cacheRead":24946,"cacheWrite":137601,"totalTokens":163681,"cost":{"total":1}},"stopReason":"toolUse"}}"#;
        match parse_event(l) {
            PiEvent::AssistantEnd(end) => {
                assert_eq!((end.reply.read, end.reply.write, end.reply.output), (24946, 137601, 1130));
                assert_eq!(end.reply.model.as_deref(), Some("claude-sonnet-5-5"));
                assert_eq!(end.model_pair, Some(("anthropic".into(), "claude-sonnet-5-5".into())));
            }
            _ => panic!("expected AssistantEnd"),
        }
        assert!(matches!(parse_event(r#"{"type":"message_end","message":{"role":"user","content":"x"}}"#), PiEvent::Other));
    }

    #[test]
    fn queue_update_parses_structured_arrays() {
        assert!(matches!(parse_event(r#"{"type":"queue_update","steering":[],"followUp":[]}"#), PiEvent::QueueUpdate { waiting: false }));
        assert!(matches!(parse_event(r#"{"type":"queue_update","steering":["a"],"followUp":[]}"#), PiEvent::QueueUpdate { waiting: true }));
        assert!(matches!(parse_event(r#"{"type":"queue_update","steering":[],"followUp":["b"]}"#), PiEvent::QueueUpdate { waiting: true }));
    }

    #[test]
    fn the_exit_frame_starts_with_its_type() {
        for code in [Some(0), Some(-1), None] {
            let f = exit_frame(code);
            assert!(f.starts_with(r#"{"type":"oven_exit""#), "{f}");
            assert_eq!(serde_json::from_str::<serde_json::Value>(&f).unwrap()["type"], "oven_exit");
        }
    }
}
