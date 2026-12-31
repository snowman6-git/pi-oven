use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::json;
use std::{path::PathBuf, sync::Arc};

use crate::{config::home_dir, fs, runtime::SpawnRequest, util::task_dirs, AppState};

pub fn fail(code: StatusCode, msg: impl ToString) -> Response {
    (code, Json(json!({ "error": msg.to_string() }))).into_response()
}

pub async fn info(State(app): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "build": crate::selfupdate::build_id(),
        "home": home_dir(),
        "sessionsDir": app.sessions_dir,
        "piBin": app.pi_bin,
        "authRequired": !app.secrets.is_empty(),
    }))
}

pub async fn sessions(State(app): State<Arc<AppState>>) -> Response {
    let app2 = app.clone();
    let root = app.root.clone();
    let list = move || {
        let mut v = app2.sessions.list(&app2.sessions_dir);
        v.retain(|s| crate::scope::allows(root.as_deref(), std::path::Path::new(&s.cwd)));
        v
    };
    match tokio::task::spawn_blocking(list).await {
        Ok(list) => Json(list).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct PathQuery {
    path: Option<String>,
    hidden: Option<bool>,
    /// On delete: close the session first if it is open (anywhere), instead of refusing.
    close: Option<bool>,
}

/// Only files inside the sessions directory may be deleted.
pub async fn delete_session(State(app): State<Arc<AppState>>, Query(q): Query<PathQuery>) -> Response {
    let Some(path) = q.path else { return fail(StatusCode::BAD_REQUEST, "path is required") };
    let sessions_dir = app.sessions_dir.clone();
    let resolved = tokio::task::spawn_blocking(move || {
        let file = crate::runtime::resolve_path(std::path::Path::new(&path))?;
        let root = sessions_dir.canonicalize().ok()?;
        Some((file, root))
    })
    .await
    .ok()
    .flatten();
    let Some((file, root)) = resolved else {
        return fail(StatusCode::NOT_FOUND, "session not found");
    };
    if !file.starts_with(&root) || file.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return fail(StatusCode::FORBIDDEN, "not a session file");
    }
    // Hold `spawning` so a concurrent `POST /api/runtimes` cannot reopen the session while it is being closed/deleted.
    let _spawn_guard = app.runtimes.lock_spawning().await;
    let using = app.runtimes.using_file(&file).await;
    let scope_root = app.root.clone();
    let f2 = file.clone();
    let has_using = !using.is_empty();
    let allowed = tokio::task::spawn_blocking(move || {
        let unwritten = !f2.exists() && has_using;
        unwritten || crate::scope::allows_session(scope_root.as_deref(), &f2)
    })
    .await
    .unwrap_or(false);
    if !allowed {
        return fail(StatusCode::FORBIDDEN, "outside the allowed folder");
    }
    if !using.is_empty() {
        if q.close != Some(true) {
            return fail(StatusCode::CONFLICT, "session is open — close it first");
        }
        // pi must be gone before the file is: a running pi would write it back
        for id in &using {
            app.runtimes.close_and_wait(id).await;
        }
    }
    match tokio::task::spawn_blocking(move || std::fs::remove_file(&file)).await {
        Ok(Ok(())) => Json(serde_json::json!({ "closed": using })).into_response(),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound && !using.is_empty() => {
            Json(serde_json::json!({ "closed": using })).into_response()
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => fail(StatusCode::NOT_FOUND, "session not found"),
        Ok(Err(e)) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn list_runtimes(State(app): State<Arc<AppState>>) -> impl IntoResponse {
    Json(app.runtimes.list().await)
}

fn spawn_error_status(msg: &str) -> StatusCode {
    if msg.contains("no such runtime") {
        StatusCode::NOT_FOUND
    } else if msg.contains("outside the allowed folder") {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::BAD_REQUEST
    }
}

fn runtime_with_ticket(
    app: &AppState,
    info: &crate::runtime::RuntimeInfo,
    current: Option<axum::Extension<crate::auth::Current>>,
) -> Response {
    let mut v = serde_json::to_value(info).unwrap_or_else(|_| json!({}));
    if !app.secrets.is_empty() {
        if let Some(obj) = v.as_object_mut() {
            let of = current.map(|c| c.0 .0).unwrap_or_default();
            obj.insert("wsTicket".into(), json!(app.auth.new_ticket(&of)));
        }
    }
    Json(v).into_response()
}

pub async fn create_runtime(
    State(app): State<Arc<AppState>>,
    current: Option<axum::Extension<crate::auth::Current>>,
    Json(req): Json<SpawnRequest>,
) -> Response {
    match app.runtimes.spawn(req).await {
        Ok(rt) => runtime_with_ticket(&app, &rt.info, current),
        Err(e) => {
            let msg = format!("{e:#}");
            fail(spawn_error_status(&msg), msg)
        }
    }
}

pub async fn delete_runtime(State(app): State<Arc<AppState>>, Path(id): Path<String>) -> StatusCode {
    if app.runtimes.close(&id).await {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RestartBody {
    session_path: Option<String>,
}

pub async fn restart_runtime(
    State(app): State<Arc<AppState>>,
    Path(id): Path<String>,
    current: Option<axum::Extension<crate::auth::Current>>,
    body: Option<Json<RestartBody>>,
) -> Response {
    let session_path = body.and_then(|b| b.0.session_path);
    match app.runtimes.restart(&id, session_path).await {
        Ok(rt) => runtime_with_ticket(&app, &rt.info, current),
        Err(e) => {
            let msg = format!("{e:#}");
            fail(spawn_error_status(&msg), msg)
        }
    }
}

const TASK_FIELDS: [&str; 12] = [
    "id", "name", "command", "description", "status", "startTime", "endTime", "exitCode", "bytesWritten", "isAgent", "error", "model",
];

pub async fn tasks(State(app): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(rt) = app.runtimes.get(&id).await else { return fail(StatusCode::NOT_FOUND, "no such runtime") };
    let Some(pid) = rt.info.pid else { return Json(Vec::<serde_json::Value>::new()).into_response() };
    let cwd = rt.info.cwd.clone();
    let list = tokio::task::spawn_blocking(move || {
        let mut out: Vec<serde_json::Value> = Vec::new();
        for dir in task_dirs(&cwd, pid) {
            for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = f.file_name().to_string_lossy().into_owned();
                if !name.ends_with(".json") || name.ends_with(".attestation.json") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(f.path()) else { continue };
                let Ok(serde_json::Value::Object(full)) = serde_json::from_str(&text) else { continue };
                // Only what the UI shows; paths and internals stay on the server.
                let slim: serde_json::Map<_, _> =
                    TASK_FIELDS.iter().filter_map(|k| full.get(*k).map(|v| ((*k).to_owned(), v.clone()))).collect();
                out.push(slim.into());
            }
        }
        out.sort_by_key(|t| std::cmp::Reverse(t["startTime"].as_u64().unwrap_or(0)));
        out
    })
    .await
    .unwrap_or_default();
    Json(list).into_response()
}

#[derive(Deserialize)]
pub struct TailQuery {
    tail: Option<u64>,
}

pub async fn task_output(
    State(app): State<Arc<AppState>>,
    Path((id, task)): Path<(String, String)>,
    Query(q): Query<TailQuery>,
) -> Response {
    // A task id becomes part of a file name: letters, digits, '-', '_' only.
    if task.is_empty() || !task.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return fail(StatusCode::BAD_REQUEST, "bad task id");
    }
    let Some(rt) = app.runtimes.get(&id).await else { return fail(StatusCode::NOT_FOUND, "no such runtime") };
    let Some(pid) = rt.info.pid else { return fail(StatusCode::NOT_FOUND, "no tasks") };
    let want = q.tail.unwrap_or(32 * 1024).min(512 * 1024);
    let cwd = rt.info.cwd.clone();
    let res = tokio::task::spawn_blocking(move || {
        use std::io::{Read, Seek, SeekFrom};
        let path = task_dirs(&cwd, pid).into_iter().map(|d| d.join(format!("{task}.output"))).find(|p| p.is_file())?;
        let mut f = std::fs::File::open(path).ok()?;
        let len = f.metadata().ok()?.len();
        let seek_pos = len.saturating_sub(want);
        f.seek(SeekFrom::Start(seek_pos)).ok()?;
        let mut buf = Vec::new();
        f.take(want).read_to_end(&mut buf).ok()?;
        // If we seeked into the middle of the file, skip leading UTF-8 continuation bytes so multi-byte chars aren't split.
        let slice = if seek_pos > 0 {
            let skip = buf.iter().take(3).take_while(|&&b| (b & 0xC0) == 0x80).count();
            &buf[skip..]
        } else {
            &buf[..]
        };
        Some((len, String::from_utf8_lossy(slice).into_owned()))
    })
    .await
    .ok()
    .flatten();
    match res {
        Some((total, text)) => (
            [("x-total-bytes", total.to_string()), ("content-type", "text/plain; charset=utf-8".to_owned())],
            text,
        )
            .into_response(),
        None => fail(StatusCode::NOT_FOUND, "no output yet"),
    }
}

pub async fn browse(State(app): State<Arc<AppState>>, Query(q): Query<PathQuery>) -> Response {
    let root = app.root.clone();
    let path = q.path.map(PathBuf::from).unwrap_or_else(|| root.clone().unwrap_or_else(home_dir));
    let hidden = q.hidden.unwrap_or(false);
    let p2 = path.clone();
    // Run both scope check and directory listing off the async workers.
    match tokio::task::spawn_blocking(move || {
        if !crate::scope::allows(root.as_deref(), &p2) {
            return Err((StatusCode::FORBIDDEN, format!("{}: outside the allowed folder", p2.display())));
        }
        fs::list_dirs(&p2, hidden, root.as_deref()).map_err(|e| (StatusCode::BAD_REQUEST, format!("{}: {e}", p2.display())))
    })
    .await
    {
        Ok(Ok(l)) => Json(l).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct MkdirBody {
    parent: String,
    name: String,
}

/// A new folder inside `parent` (the folder picker's "new folder"). Answers with the new folder's listing.
pub async fn mkdir(State(app): State<Arc<AppState>>, Json(b): Json<MkdirBody>) -> Response {
    if !crate::scope::folder_name_ok(&b.name) {
        return fail(StatusCode::BAD_REQUEST, "invalid folder name");
    }
    let root = app.root.clone();
    match tokio::task::spawn_blocking(move || {
        let Ok(parent) = PathBuf::from(&b.parent).canonicalize() else {
            return Err((StatusCode::NOT_FOUND, "folder not found".to_owned()));
        };
        if !parent.is_dir() || !crate::scope::allows(root.as_deref(), &parent) {
            return Err((StatusCode::FORBIDDEN, "outside the allowed folder".to_owned()));
        }
        let dir = parent.join(&b.name);
        std::fs::create_dir(&dir)
            .and_then(|_| fs::list_dirs(&dir, false, root.as_deref()))
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    (StatusCode::CONFLICT, "a folder or file with that name already exists".to_owned())
                } else {
                    (StatusCode::BAD_REQUEST, e.to_string())
                }
            })
    })
    .await
    {
        Ok(Ok(l)) => Json(l).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
