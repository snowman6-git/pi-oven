//! Sessions pinned to the list's Open tab: they stay there, closed or not, on every device (one file for the server).
//!
//! Only the session files' paths are kept; nothing is read from them here. A pin whose file is gone is not shown
//! (the page matches pins against the session list) and goes the next time pins change.

use axum::{extract::State, http::StatusCode, response::{IntoResponse, Response}, Json};
use std::{path::Path, sync::{Arc, Mutex}};

use crate::{api::fail, util, AppState};

const FILE: &str = "pinned-sessions.json";
const MAX: usize = 200;

static LOCK: Mutex<()> = Mutex::new(());

fn read() -> Vec<String> {
    std::fs::read_to_string(crate::config::cache_dir().join(FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write(pins: &[String]) -> Result<(), String> {
    let path = crate::config::cache_dir().join(FILE);
    let bytes = serde_json::to_vec(pins).map_err(|e| e.to_string())?;
    crate::config::atomic_write(&path, &bytes, false).map_err(|e| e.to_string())
}

fn filter_visible(app: &AppState, mut pins: Vec<String>) -> Vec<String> {
    let Ok(sessions_root) = app.sessions_dir.canonicalize() else {
        return Vec::new();
    };
    pins.retain(|p| {
        let Some(path) = crate::runtime::resolve_path(Path::new(p)) else {
            return false;
        };
        if !path.starts_with(&sessions_root) || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            return false;
        }
        // When `--root` is active, never leak deleted pins whose original folder can no longer be verified inside root.
        match app.root.as_deref() {
            Some(root) => path.exists() && crate::scope::allows_session(Some(root), &path),
            None => true,
        }
    });
    pins
}

fn allowed_session(app: &AppState, raw: &str, pinning: bool) -> Result<String, (StatusCode, &'static str)> {
    if pinning {
        let file = crate::scope::resolve_existing_session(&app.sessions_dir, app.root.as_deref(), raw)?;
        return Ok(file.to_string_lossy().into_owned());
    }
    let (Some(file), Ok(sessions_root)) = (crate::runtime::resolve_path(Path::new(raw)), app.sessions_dir.canonicalize()) else {
        return Err((StatusCode::BAD_REQUEST, "bad path"));
    };
    if !file.starts_with(&sessions_root) || file.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return Err((StatusCode::FORBIDDEN, "not a session file"));
    }
    if file.exists() && !crate::scope::allows_session(app.root.as_deref(), &file) {
        return Err((StatusCode::FORBIDDEN, "outside the allowed folder"));
    }
    Ok(file.to_string_lossy().into_owned())
}

pub async fn get(State(app): State<Arc<AppState>>) -> Response {
    match tokio::task::spawn_blocking(move || {
        let _g = util::lock(&LOCK);
        filter_visible(&app, read())
    })
    .await
    {
        Ok(pins) => Json(pins).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(serde::Deserialize)]
pub struct Set {
    path: String,
    pinned: bool,
}

/// Pin or unpin one session; answers with visible pins, newest pin last.
pub async fn set(State(app): State<Arc<AppState>>, Json(req): Json<Set>) -> Response {
    if req.path.is_empty() || req.path.len() > 4096 || !req.path.ends_with(".jsonl") {
        return fail(StatusCode::BAD_REQUEST, "bad path");
    }
    match tokio::task::spawn_blocking(move || -> Result<Vec<String>, (StatusCode, String)> {
        let target = allowed_session(&app, &req.path, req.pinned).map_err(|(c, m)| (c, m.to_owned()))?;
        let _g = util::lock(&LOCK);
        let mut pins = read();
        pins.retain(|p| p != &req.path && p != &target && Path::new(p).exists());
        if req.pinned {
            if pins.len() >= MAX {
                return Err((StatusCode::UNPROCESSABLE_ENTITY, "too many pinned sessions".to_owned()));
            }
            pins.push(target);
        }
        write(&pins).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok(filter_visible(&app, pins))
    })
    .await
    {
        Ok(Ok(pins)) => Json(pins).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
