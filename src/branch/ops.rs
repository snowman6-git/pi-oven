//! Session file mutations: branching to a leaf, moving to another working folder, and offline renaming.

use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    resolve,
    tree::{first_text, typed, Raw},
    Light,
};
use crate::{api::fail, config::random_hex, util, AppState};

static RENAME_LOCK: Mutex<()> = Mutex::new(());

/// Raw lines of a session file, tolerating a half-written last line (pi may be appending right now).
fn read_lines(file: &Path) -> std::io::Result<Vec<Vec<u8>>> {
    let mut rd = BufReader::new(std::fs::File::open(file)?);
    let mut lines = Vec::new();
    loop {
        let mut buf = Vec::new();
        if rd.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
            lines.push(buf);
        } // a line without its newline is still being written
    }
    Ok(lines)
}

/// "2026-10-05T08:04:19.415Z" (inside the file) and "2026-10-05T08-04-19-415Z" (in its name).
fn stamps(ms: u64) -> (String, String) {
    let (y, mo, d, h, mi, s, milli) = util::civil(ms);
    (format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{milli:03}Z"), format!("{y:04}-{mo:02}-{d:02}T{h:02}-{mi:02}-{s:02}-{milli:03}Z"))
}

/// Write a new session file (`create_new`) with a rewritten header and raw entry lines; removes the partial file on error.
fn write_new_session<'a>(dest: &Path, header: &Value, body: impl IntoIterator<Item = &'a [u8]>) -> Result<(), (StatusCode, String)> {
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(dest).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let write = |out: &mut std::fs::File| -> std::io::Result<()> {
        out.write_all(header.to_string().as_bytes())?;
        out.write_all(b"\n")?;
        for line in body {
            out.write_all(line)?;
            out.write_all(b"\n")?;
        }
        out.flush()
    };
    if let Err(e) = write(&mut out) {
        let _ = std::fs::remove_file(dest);
        return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
    }
    Ok(())
}

/// A time-ordered UUID (version 7 layout), like the ones pi writes.
fn uuid7(ms: u64) -> String {
    let r = random_hex(10); // 20 hex digits: 3 + 1 + 3 + 12 are used, plus spare
    let variant = ["8", "9", "a", "b"][(r.as_bytes()[3] % 4) as usize];
    format!("{:08x}-{:04x}-7{}-{}{}-{}", (ms >> 16) & 0xffff_ffff, ms & 0xffff, &r[0..3], variant, &r[4..7], &r[8..20])
}

#[derive(Deserialize)]
pub struct BranchReq {
    path: String,
    /// The last entry to keep, or none for a session that starts empty.
    leaf: Option<String>,
    /// A user message whose full text should come back too (for "rewrite from this message").
    #[serde(rename = "textOf")]
    text_of: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct Branched {
    pub path: String,
    pub id: String,
    pub cwd: String,
    pub entries: usize,
    /// The full text of the `textOf` message, as typed.
    pub text: Option<String>,
}

/// Copy the path from the root down to `leaf` into a new session file next to the original.
/// Uses `Light` deserialization to index `(id, parentId)` without building full `serde_json::Value` DOM trees.
fn make_branch(original: &Path, leaf: Option<&str>, text_of: Option<&str>) -> Result<Branched, (StatusCode, String)> {
    let bad = |m: &str| (StatusCode::UNPROCESSABLE_ENTITY, m.to_string());
    let lines = read_lines(original).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let header: Value = lines.first().and_then(|l| serde_json::from_slice(l).ok()).ok_or_else(|| bad("empty or unreadable session file"))?;
    if header["type"] != "session" {
        return Err(bad("not a pi session (no header)"));
    }

    // id -> (parent id, the line as written)
    let mut by_id: HashMap<String, (Option<String>, &Vec<u8>)> = HashMap::new();
    for line in &lines[1..] {
        if let Ok(e) = serde_json::from_slice::<Light>(line) {
            if let Some(id) = e.id {
                by_id.insert(id, (e.parent_id, line));
            }
        }
    }

    let mut path: Vec<&Vec<u8>> = Vec::new();
    let mut cursor = leaf.map(str::to_owned);
    while let Some(id) = cursor {
        let (parent, line) = by_id.get(&id).ok_or((StatusCode::NOT_FOUND, format!("no entry {id:?} in this session")))?;
        path.push(line);
        if path.len() > by_id.len() {
            return Err(bad("the session's entries loop back on themselves"));
        }
        cursor = parent.clone();
    }
    path.reverse();

    let now = util::now_ms();
    let (iso, stamp) = stamps(now);
    let id = uuid7(now);
    let mut new_header = header.clone();
    new_header["id"] = id.clone().into();
    new_header["timestamp"] = iso.into();
    new_header["parentSession"] = original.to_string_lossy().into_owned().into();

    let dest = original.with_file_name(format!("{stamp}_{id}.jsonl"));
    write_new_session(&dest, &new_header, path.iter().map(|l| l.as_slice()))?;
    // The message to rewrite lives on another branch or after the leaf, so it is looked up in the whole file.
    let text = text_of.and_then(|want| {
        let (_, line) = by_id.get(want)?;
        let raw: Raw = serde_json::from_slice(line).ok()?;
        let content = raw.message?.content?;
        Some(typed(&first_text(&content)).trim().to_owned())
    });
    Ok(Branched { path: dest.to_string_lossy().into_owned(), id, cwd: header["cwd"].as_str().unwrap_or("").to_owned(), entries: path.len(), text })
}

#[derive(Deserialize)]
pub struct RenameReq {
    path: String,
    name: String,
}

/// Names a session that is not open anywhere, the way pi does: one more entry at the end of the file,
/// hung off the last one (an empty name takes the name away). Streams lines without buffering the whole file in RAM.
fn rename_session(file: &Path, name: &str) -> Result<(), (StatusCode, String)> {
    let _g = util::lock(&RENAME_LOCK);
    let bad = |m: &str| (StatusCode::UNPROCESSABLE_ENTITY, m.to_owned());
    let name: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().to_owned();
    if name.chars().count() > 200 {
        return Err(bad("the name is too long"));
    }
    let mut bytes = std::fs::File::open(file).map_err(|e| (StatusCode::NOT_FOUND, e.to_string()))?;
    {
        use std::io::{Read, Seek, SeekFrom};
        let len = bytes.metadata().map(|m| m.len()).unwrap_or(0);
        if len == 0 {
            return Err(bad("empty session file"));
        }
        let mut last = [0u8; 1];
        bytes.seek(SeekFrom::Start(len - 1)).and_then(|_| bytes.read_exact(&mut last)).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if last[0] != b'\n' {
            return Err((StatusCode::CONFLICT, "the session is being written".to_owned()));
        }
        bytes.seek(SeekFrom::Start(0)).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }
    let mut rd = BufReader::new(bytes);
    let mut buf = Vec::new();
    let n = rd.read_until(b'\n', &mut buf).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Err(bad("empty session file"));
    }
    buf.pop();
    let header_ok = serde_json::from_slice::<Value>(&buf).ok().is_some_and(|v| v["type"] == "session");
    if !header_ok {
        return Err(bad("not a pi session file"));
    }
    let mut leaf: Option<String> = None;
    loop {
        buf.clear();
        let n = rd.read_until(b'\n', &mut buf).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        if n == 0 || buf.last() != Some(&b'\n') {
            break;
        }
        buf.pop();
        if let Ok(e) = serde_json::from_slice::<Light>(&buf) {
            if let Some(id) = e.id {
                leaf = Some(id);
            }
        }
    }
    let now = util::now_ms();
    let entry = serde_json::json!({ "type": "session_info", "id": random_hex(4), "parentId": leaf, "timestamp": stamps(now).0, "name": name });
    let mut f = std::fs::OpenOptions::new().append(true).open(file).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    f.write_all(format!("{entry}\n").as_bytes()).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub async fn rename(State(app): State<Arc<AppState>>, Json(req): Json<RenameReq>) -> Response {
    let app_res = app.clone();
    let path = req.path.clone();
    let file = match tokio::task::spawn_blocking(move || resolve(&app_res, &path)).await {
        Ok(Ok(f)) => f,
        Ok(Err((code, msg))) => return fail(code, msg),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    // Synchronize with `spawning` so a concurrent `POST /api/runtimes` cannot open this session while we append to it.
    let _spawn_guard = app.runtimes.lock_spawning().await;
    if !app.runtimes.using_file(&file).await.is_empty() {
        return fail(StatusCode::CONFLICT, "the session is open: rename it from its own window");
    }
    match tokio::task::spawn_blocking(move || rename_session(&file, &req.name)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// pi's folder for a working directory's sessions: `/home/me/proj` → `--home-me-proj--`.
fn folder_for(cwd: &str) -> String {
    let trimmed = cwd.strip_prefix(['/', '\\']).unwrap_or(cwd);
    format!("--{}--", trimmed.replace(['/', '\\', ':'], "-"))
}

/// The whole session (every branch) as a new file that belongs to another folder. Streams entry lines directly from
/// disk to disk without buffering the entire session in RAM. The original is left alone.
fn make_moved(original: &Path, sessions: &Path, cwd: &Path) -> Result<Branched, (StatusCode, String)> {
    let bad = |m: &str| (StatusCode::UNPROCESSABLE_ENTITY, m.to_string());
    let mut rd = BufReader::new(std::fs::File::open(original).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?);
    let mut buf = Vec::new();
    let n = rd.read_until(b'\n', &mut buf).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Err(bad("empty or unreadable session file"));
    }
    buf.pop();
    let header: Value = serde_json::from_slice(&buf).map_err(|_| bad("empty or unreadable session file"))?;
    if header["type"] != "session" {
        return Err(bad("not a pi session (no header)"));
    }
    let cwd_s = cwd.to_string_lossy().into_owned();
    let same_cwd = header["cwd"].as_str().is_some_and(|h| {
        h == cwd_s || Path::new(h).canonicalize().ok().as_deref() == Some(cwd)
    });
    if same_cwd {
        return Err(bad("the session is already in that folder"));
    }
    let now = util::now_ms();
    let (iso, stamp) = stamps(now);
    let id = uuid7(now);
    let mut new_header = header.clone();
    new_header["id"] = id.clone().into();
    new_header["timestamp"] = iso.into();
    new_header["cwd"] = cwd_s.clone().into();
    new_header["parentSession"] = original.to_string_lossy().into_owned().into();

    let dir = sessions.join(folder_for(&cwd_s));
    std::fs::create_dir_all(&dir).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let dest = dir.join(format!("{stamp}_{id}.jsonl"));
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let mut entries = 0usize;
    let copy_res = (|| -> std::io::Result<()> {
        out.write_all(new_header.to_string().as_bytes())?;
        out.write_all(b"\n")?;
        loop {
            buf.clear();
            let n = rd.read_until(b'\n', &mut buf)?;
            if n == 0 || buf.last() != Some(&b'\n') {
                break; // leave out a half-written last line
            }
            out.write_all(&buf)?;
            entries += 1;
        }
        out.flush()
    })();
    if let Err(e) = copy_res {
        let _ = std::fs::remove_file(&dest);
        return Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string()));
    }
    Ok(Branched { path: dest.to_string_lossy().into_owned(), id, cwd: cwd_s, entries, text: None })
}

#[derive(Deserialize)]
pub struct MoveReq {
    path: String,
    cwd: String,
}

/// "Move to another folder": a copy whose working folder is `cwd`. The page asks whether to delete the original.
pub async fn move_session(State(app): State<Arc<AppState>>, Json(req): Json<MoveReq>) -> Response {
    match tokio::task::spawn_blocking(move || {
        let file = resolve(&app, &req.path).map_err(|(c, m)| (c, m.to_owned()))?;
        let Ok(cwd) = PathBuf::from(&req.cwd).canonicalize() else { return Err((StatusCode::NOT_FOUND, "folder not found".to_owned())) };
        if !cwd.is_dir() {
            return Err((StatusCode::BAD_REQUEST, "not a folder".to_owned()));
        }
        if !crate::scope::allows(app.root.as_deref(), &cwd) {
            return Err((StatusCode::FORBIDDEN, "outside the allowed folder".to_owned()));
        }
        make_moved(&file, &app.sessions_dir, &cwd)
    })
    .await
    {
        Ok(Ok(b)) => Json(b).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub async fn branch(State(app): State<Arc<AppState>>, Json(req): Json<BranchReq>) -> Response {
    match tokio::task::spawn_blocking(move || {
        let file = resolve(&app, &req.path).map_err(|(c, m)| (c, m.to_owned()))?;
        make_branch(&file, req.leaf.as_deref(), req.text_of.as_deref())
    })
    .await
    {
        Ok(Ok(b)) => Json(b).into_response(),
        Ok(Err((code, msg))) => fail(code, msg),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_named_like_pi_names_them() {
        assert_eq!(folder_for("/home/me/my proj"), "--home-me-my proj--");
        assert_eq!(folder_for("/a/.b/c"), "--a-.b-c--");
        assert_eq!(folder_for("C:\\x\\y"), "--C--x-y--");
    }

    #[test]
    fn a_moved_session_keeps_every_entry_and_only_the_header_changes() {
        let dir = std::env::temp_dir().join(format!("oven-move-{}", std::process::id()));
        let (sessions, to) = (dir.join("sessions"), dir.join("proj"));
        std::fs::create_dir_all(sessions.join("--old--")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        let orig = sessions.join("--old--").join("a.jsonl");
        let body = "{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null}\n{\"type\":\"message\",\"id\":\"u2\",\"parentId\":null}\n";
        std::fs::write(&orig, format!("{{\"type\":\"session\",\"id\":\"old\",\"cwd\":\"/old\"}}\n{body}")).unwrap();
        let b = make_moved(&orig, &sessions, &to).unwrap();
        let moved = std::fs::read_to_string(&b.path).unwrap();
        let (head, rest) = moved.split_once('\n').unwrap();
        let h: serde_json::Value = serde_json::from_str(head).unwrap();
        assert_eq!(h["cwd"], to.to_string_lossy().as_ref());
        assert_ne!(h["id"], "old");
        assert_eq!(rest, body);
        assert!(b.path.contains(&folder_for(&to.to_string_lossy())));
        assert!(orig.exists());
        // moving into the folder it is already in is refused
        assert!(make_moved(std::path::Path::new(&b.path), &sessions, &to).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dates_are_formatted_in_utc_the_way_pi_names_files() {
        assert_eq!(stamps(0).0, "1970-01-01T00:00:00.000Z");
        assert_eq!(stamps(1_793_132_632_863), ("2026-10-27T20:23:52.863Z".to_string(), "2026-10-27T20-23-52-863Z".to_string()));
        assert_eq!(stamps(951_827_696_005).0, "2000-02-29T12:34:56.005Z", "a leap day");
        assert_eq!(stamps(4_102_444_799_999).0, "2099-12-31T23:59:59.999Z");
    }

    #[test]
    fn new_ids_look_like_pis_and_do_not_repeat() {
        let a = uuid7(1_793_132_632_863);
        let b = uuid7(1_793_132_632_863);
        assert_ne!(a, b);
        let parts: Vec<&str> = a.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), [8, 4, 4, 4, 12], "{a}");
        assert!(parts[2].starts_with('7') && "89ab".contains(&parts[3][..1]), "{a}");
        assert!(a.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
    }
}
