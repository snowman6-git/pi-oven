//! Summarizing a pi session JSONL file into a displayable entry tree (`GET /api/sessions/tree`).

use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::Path,
    sync::Arc,
};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::resolve;
use crate::{api::fail, util, AppState};

const USER_TEXT: usize = 220;
const OTHER_TEXT: usize = 140;

#[derive(Deserialize)]
pub(super) struct Raw {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
    #[serde(rename = "parentId")]
    parent_id: Option<String>,
    timestamp: Option<String>,
    pub(super) message: Option<RawMessage>,
    #[serde(rename = "targetId")]
    target_id: Option<String>,
    label: Option<String>,
    summary: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct RawMessage {
    role: Option<String>,
    pub(super) content: Option<Content>,
    #[serde(rename = "toolName")]
    tool_name: Option<String>,
    #[serde(rename = "isError")]
    is_error: Option<bool>,
    command: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Content {
    Text(String),
    Parts(Vec<Part>),
}

#[derive(Deserialize)]
pub(super) struct Part {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    name: Option<String>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    #[serde(rename = "parentId")]
    pub parent_id: Option<String>,
    /// user | assistant | tool | bash | compaction | branch | other
    pub kind: &'static str,
    pub text: String,
    pub tools: Vec<String>,
    pub ts: Option<String>,
    pub error: bool,
}

#[derive(Serialize, Debug)]
pub struct Tree {
    pub path: String,
    pub cwd: String,
    #[serde(rename = "leafId")]
    pub leaf_id: Option<String>,
    pub entries: Vec<Entry>,
    /// `label` entries, attached to the entry they name.
    pub labels: HashMap<String, String>,
}

fn clip(s: &str, max: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max { flat } else { format!("{}…", flat.chars().take(max).collect::<String>()) }
}

/// What the person typed: skill text pi injects in front of the message is not theirs.
pub(super) fn typed(s: &str) -> &str {
    util::strip_skill(s)
}

pub(super) fn first_text(c: &Content) -> String {
    match c {
        Content::Text(t) => t.clone(),
        Content::Parts(parts) => parts.iter().find(|p| p.kind.as_deref() == Some("text")).and_then(|p| p.text.clone()).unwrap_or_default(),
    }
}

fn summarize(raw: Raw) -> Option<Entry> {
    let id = raw.id?;
    let mut e = Entry { id, parent_id: raw.parent_id, kind: "other", text: String::new(), tools: Vec::new(), ts: raw.timestamp, error: false };
    match raw.kind.as_str() {
        "message" => {
            let m = raw.message?;
            match m.role.as_deref() {
                Some("user") => {
                    e.kind = "user";
                    e.text = clip(typed(&m.content.as_ref().map(first_text).unwrap_or_default()), USER_TEXT);
                }
                Some("assistant") => {
                    e.kind = "assistant";
                    if let Some(c) = &m.content {
                        e.text = clip(&first_text(c), OTHER_TEXT);
                        if let Content::Parts(parts) = c {
                            e.tools = parts.iter().filter(|p| p.kind.as_deref() == Some("toolCall")).filter_map(|p| p.name.clone()).collect();
                        }
                    }
                }
                Some("toolResult") => {
                    e.kind = "tool";
                    e.tools = m.tool_name.into_iter().collect();
                    e.error = m.is_error.unwrap_or(false);
                }
                Some("bashExecution") => {
                    e.kind = "bash";
                    e.text = clip(&m.command.unwrap_or_default(), OTHER_TEXT);
                }
                _ => {}
            }
        }
        "compaction" => {
            e.kind = "compaction";
            e.text = clip(&raw.summary.unwrap_or_default(), OTHER_TEXT);
        }
        "branch_summary" => {
            e.kind = "branch";
            e.text = clip(&raw.summary.unwrap_or_default(), OTHER_TEXT);
        }
        _ => {}
    }
    Some(e)
}

fn read_tree(file: &Path) -> Result<Tree, String> {
    let mut rd = BufReader::new(std::fs::File::open(file).map_err(|e| e.to_string())?);
    let mut buf = Vec::new();
    let n = rd.read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Err("empty or unreadable session file".into());
    }
    buf.pop();
    let header: Value = serde_json::from_slice(&buf).map_err(|_| "empty or unreadable session file".to_owned())?;
    if header["type"] != "session" {
        return Err("not a pi session (no header)".into());
    }
    let mut entries = Vec::new();
    let mut labels = HashMap::new();
    loop {
        buf.clear();
        let n = rd.read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
        if n == 0 || buf.last() != Some(&b'\n') {
            break; // a line without its newline is still being written
        }
        buf.pop();
        let Ok(raw) = serde_json::from_slice::<Raw>(&buf) else { continue };
        if raw.kind == "label" {
            if let (Some(t), l) = (raw.target_id.clone(), raw.label.clone()) {
                match l {
                    Some(l) if !l.is_empty() => labels.insert(t, l),
                    _ => labels.remove(&t),
                };
            }
        }
        if let Some(e) = summarize(raw) {
            entries.push(e);
        }
    }
    Ok(Tree {
        path: file.to_string_lossy().into_owned(),
        cwd: header["cwd"].as_str().unwrap_or("").to_owned(),
        leaf_id: entries.last().map(|e| e.id.clone()),
        entries,
        labels,
    })
}

#[derive(Deserialize)]
pub struct TreeQuery {
    path: String,
}

pub async fn tree(State(app): State<Arc<AppState>>, Query(q): Query<TreeQuery>) -> Response {
    match tokio::task::spawn_blocking(move || {
        let file = resolve(&app, &q.path).map_err(|(c, m)| (c, m.to_owned()))?;
        read_tree(&file).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))
    })
    .await
    {
        Ok(Ok(t)) => Json(t).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_text_pi_injects_is_not_what_was_typed() {
        assert_eq!(typed("<skill name=\"x\">long text</skill>\n\n진짜 질문"), "진짜 질문");
        assert_eq!(typed("그냥 질문"), "그냥 질문");
        assert_eq!(typed("<skill never closed"), "<skill never closed");
    }

    #[test]
    fn text_is_flattened_and_clipped_by_characters() {
        assert_eq!(clip("a\n\n  b   c", 20), "a b c");
        assert_eq!(clip(&"가".repeat(10), 4), "가가가가…");
    }
}
