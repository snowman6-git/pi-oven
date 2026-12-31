//! Session trees, branching, moving, offline renaming, extension state, and tailing.
//! A pi session file is a tree of entries (`id` / `parentId`), and the "current position" is simply
//! the last entry in the file. pi's RPC can only walk the active branch, so this module reads and
//! writes the JSONL session files directly.

mod ops;
mod tree;

use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::Value;

use crate::{api::fail, AppState};

pub use ops::{branch, move_session, rename};
pub use tree::tree;

/// The session file behind `path`, only if it really is one of pi's session files.
pub(super) fn resolve(app: &AppState, path: &str) -> Result<PathBuf, (StatusCode, &'static str)> {
    crate::scope::resolve_existing_session(&app.sessions_dir, app.root.as_deref(), path)
}

#[derive(Deserialize)]
pub(super) struct Light {
    pub(super) id: Option<String>,
    #[serde(rename = "parentId")]
    pub(super) parent_id: Option<String>,
    #[serde(rename = "type")]
    pub(super) kind: Option<String>,
    #[serde(rename = "customType")]
    pub(super) custom_type: Option<String>,
}

/// The newest `custom` entry of this type on the way from the start to where the session stands now (the last
/// entry of the file): extensions keep their state this way (`appendEntry`), and it survives compaction, which
/// the conversation's own messages do not. Entries on other branches do not count.
fn latest_state(file: &Path, custom_type: &str) -> std::io::Result<Option<Value>> {
    let mut rd = BufReader::new(std::fs::File::open(file)?);
    let mut buf = Vec::new();
    // skip session header
    let n = rd.read_until(b'\n', &mut buf)?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Ok(None);
    }
    let mut parent: HashMap<String, Option<String>> = HashMap::new();
    let mut found: HashMap<String, Value> = HashMap::new();
    let mut leaf: Option<String> = None;
    loop {
        buf.clear();
        let n = rd.read_until(b'\n', &mut buf)?;
        if n == 0 || buf.last() != Some(&b'\n') {
            break;
        }
        buf.pop();
        let Ok(e) = serde_json::from_slice::<Light>(&buf) else { continue };
        let Some(id) = e.id else { continue };
        if e.kind.as_deref() == Some("custom") && e.custom_type.as_deref() == Some(custom_type) {
            if let Ok(v) = serde_json::from_slice::<Value>(&buf) {
                found.insert(id.clone(), v["data"].clone());
            }
        }
        parent.insert(id.clone(), e.parent_id);
        leaf = Some(id);
    }
    let mut cursor = leaf;
    for _ in 0..=parent.len() {
        let Some(id) = cursor else { break };
        if let Some(data) = found.remove(&id) {
            return Ok(Some(data));
        }
        cursor = parent.get(&id).cloned().flatten();
    }
    Ok(None)
}

#[derive(Deserialize)]
pub struct StateQuery {
    path: String,
    #[serde(rename = "type")]
    kind: String,
}

pub async fn state(State(app): State<Arc<AppState>>, Query(q): Query<StateQuery>) -> Response {
    if q.kind.is_empty() || q.kind.len() > 64 || !q.kind.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return fail(StatusCode::BAD_REQUEST, "bad type");
    }
    match tokio::task::spawn_blocking(move || {
        let file = resolve(&app, &q.path).map_err(|(c, m)| (c, m.to_owned()))?;
        latest_state(&file, &q.kind).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    })
    .await
    {
        Ok(Ok(data)) => Json(serde_json::json!({ "data": data })).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct TailQuery {
    path: String,
    #[serde(default = "default_tail_n")]
    n: u32,
    /// Only `custom_message` lines of this `customType` (the others can be megabytes of images).
    custom: Option<String>,
}

fn default_tail_n() -> u32 {
    20
}

/// The last `n` lines of a session file. Background-task notices only ever land in the file — the RPC
/// stream never emits them — so the client reads them out of the tail while a task awaits its notice.
pub async fn tail(State(app): State<Arc<AppState>>, Query(q): Query<TailQuery>) -> Response {
    let n = q.n.clamp(1, 100);
    if q.custom.as_ref().is_some_and(|c| c.is_empty() || c.len() > 64 || !c.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))) {
        return fail(StatusCode::BAD_REQUEST, "bad type");
    }
    match tokio::task::spawn_blocking(move || {
        let file = resolve(&app, &q.path).map_err(|(c, m)| (c, m.to_owned()))?;
        tail_lines(&file, n, q.custom.as_deref()).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
    })
    .await
    {
        Ok(Ok(lines)) => Json(serde_json::json!({ "lines": lines })).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// How far back from the end the tail looks initially, expanding up to `MAX_TAIL_WINDOW` if a single huge line
/// (e.g. embedded base64 images) spans the initial window.
const TAIL_WINDOW: u64 = 4 << 20;
const MAX_TAIL_WINDOW: u64 = 32 << 20;

/// The last `n` complete lines (a line still being written is left out), read from the end of the file only.
fn tail_lines(file: &Path, n: u32, custom: Option<&str>) -> Result<Vec<String>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(file).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut window = TAIL_WINDOW;
    loop {
        let start = len.saturating_sub(window);
        f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        (&mut f).take(window + 1024 * 1024).read_to_end(&mut buf).map_err(|e| e.to_string())?;
        let mut lines: Vec<&[u8]> = buf.split(|b| *b == b'\n').collect();
        lines.pop(); // after the last newline: empty, or a line not finished yet
        if start > 0 && !lines.is_empty() {
            lines.remove(0); // began before the window
        }
        // If a single trailing line exceeded the window, expand and retry before giving up.
        if lines.is_empty() && start > 0 && window < MAX_TAIL_WINDOW {
            window = (window * 4).min(MAX_TAIL_WINDOW);
            continue;
        }
        let keep = |l: &&&[u8]| match custom {
            None => true,
            Some(want) => {
                // Fast pre-check before JSON parse so megabyte non-matching lines are skipped cheaply.
                let s = String::from_utf8_lossy(l);
                if !s.contains("custom_message") || !s.contains(want) {
                    return false;
                }
                serde_json::from_slice::<Light>(l)
                    .is_ok_and(|e| e.kind.as_deref() == Some("custom_message") && e.custom_type.as_deref() == Some(want))
            }
        };
        let mut out: Vec<String> = lines
            .iter()
            .rev()
            .filter(keep)
            .take(n as usize)
            .map(|l| String::from_utf8_lossy(l).into_owned())
            .collect();
        if out.is_empty() && custom.is_some() && start > 0 && window < MAX_TAIL_WINDOW {
            window = (window * 4).min(MAX_TAIL_WINDOW);
            continue;
        }
        out.reverse();
        return Ok(out);
    }
}

#[cfg(test)]
mod tail_tests {
    use super::*;

    #[test]
    fn tail_reads_complete_lines_and_filters_by_custom_type() {
        let dir = std::env::temp_dir().join(format!("oven-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("s.jsonl");
        let note = r#"{"type":"custom_message","customType":"background-task-notification","details":{"id":"a"}}"#;
        std::fs::write(&f, format!("{{\"type\":\"session\"}}\n{}\n{note}\n{{\"type\":\"message\",\"x\":\"한글\"}}\n{{\"type\":\"mess", "x".repeat(100))).unwrap();
        let all = tail_lines(&f, 2, None).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0], note);
        assert!(all[1].contains("한글"), "a half-written last line is left out");
        assert_eq!(tail_lines(&f, 10, Some("background-task-notification")).unwrap(), vec![note.to_string()]);
        std::fs::remove_file(&f).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
