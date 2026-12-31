//! Lists pi's on-disk sessions (`<dir>/<encoded-cwd>/*.jsonl`) without starting pi.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Mutex,
    time::UNIX_EPOCH,
};

use crate::util::{lock, millis, strip_skill};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSummary {
    pub path: String,
    pub id: String,
    pub cwd: String,
    pub name: Option<String>,
    pub preview: Option<String>,
    pub modified: u64,
    pub turns: u32,
}

#[derive(Default)]
pub struct SessionIndex {
    /// (mtime, size, bytes read up to the last whole line, summary so far): a file pi appends to is read on from there
    cache: Mutex<HashMap<PathBuf, (u64, u64, u64, SessionSummary)>>,
}

#[derive(Deserialize)]
struct SessionInfoLine {
    name: Option<String>,
}

#[derive(Deserialize)]
struct RoleOnlyLine {
    message: RoleOnly,
}

#[derive(Deserialize)]
struct RoleOnly {
    role: Option<String>,
}

#[derive(Deserialize)]
struct UserPreviewLine {
    message: UserPreviewMsg,
}

#[derive(Deserialize)]
struct UserPreviewMsg {
    role: Option<String>,
    content: Option<UserContent>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum UserContent {
    Text(String),
    Parts(Vec<UserPart>),
    Other(serde::de::IgnoredAny),
}

#[derive(Deserialize)]
struct UserPart {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
}

fn first_text(content: &UserContent) -> Option<String> {
    let text = match content {
        UserContent::Text(s) => s.as_str(),
        UserContent::Parts(parts) => parts
            .iter()
            .find_map(|p| (p.kind.as_deref() == Some("text")).then_some(p.text.as_deref())?)?,
        UserContent::Other(_) => return None,
    };
    let clean = strip_skill(text);
    if clean.trim().is_empty() || clean.trim_start().starts_with("<skill") {
        return None;
    }
    let flat: String = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(flat.chars().take(160).collect())
}

/// The summary of a session file; `prev` (bytes read, summary then) goes on from there instead of from the start.
fn parse(path: &Path, modified: u64, prev: Option<(u64, SessionSummary)>) -> Option<(u64, SessionSummary)> {
    let file = std::fs::File::open(path).ok()?;
    let mut rd = BufReader::new(file);
    let mut buf = Vec::new();

    let (mut at, id, cwd, mut name, mut preview, mut turns) = match prev {
        Some((at, s)) => {
            rd.seek(SeekFrom::Start(at)).ok()?;
            (at, s.id, s.cwd, s.name, s.preview, s.turns)
        }
        None => {
            let n = rd.read_until(b'\n', &mut buf).ok()?;
            let header: Value = serde_json::from_slice(&buf).ok()?;
            if header.get("type")?.as_str()? != "session" {
                return None;
            }
            let id = header.get("id")?.as_str()?.to_owned();
            let cwd = header.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned();
            (n as u64, id, cwd, None, None, 0u32)
        }
    };
    loop {
        buf.clear();
        let n = rd.read_until(b'\n', &mut buf).ok()?;
        if n == 0 {
            break;
        }
        // a line pi is still writing is read next time, whole (pi ends every line with a newline)
        if buf.last() != Some(&b'\n') {
            break;
        }
        at += n as u64;
        // Dispatch on the top-level `"type"` key first so megabyte assistant/toolResult lines are skipped in O(1)
        // without scanning the full line or allocating a `serde_json::Value` DOM.
        let line = String::from_utf8_lossy(&buf);
        match crate::protocol::top_level_str(&line, "type").as_deref() {
            Some("session_info") => {
                if let Ok(info) = serde_json::from_str::<SessionInfoLine>(&line) {
                    name = info.name.filter(|s| !s.is_empty());
                }
            }
            Some("message") if line.contains(r#""role":"user""#) => {
                if preview.is_some() {
                    if let Ok(m) = serde_json::from_str::<RoleOnlyLine>(&line) {
                        if m.message.role.as_deref() == Some("user") {
                            turns += 1;
                        }
                    }
                } else if let Ok(m) = serde_json::from_str::<UserPreviewLine>(&line) {
                    if m.message.role.as_deref() == Some("user") {
                        turns += 1;
                        preview = m.message.content.as_ref().and_then(first_text);
                    }
                }
            }
            _ => {}
        }
    }
    Some((at, SessionSummary { path: path.to_string_lossy().into_owned(), id, cwd, name, preview, modified, turns }))
}

impl SessionIndex {
    pub fn list(&self, root: &Path) -> Vec<SessionSummary> {
        let mut out = Vec::new();
        let Ok(dirs) = std::fs::read_dir(root) else { return out };
        let mut seen = std::collections::HashSet::new();
        for dir in dirs.flatten().filter(|d| d.path().is_dir()) {
            let Ok(files) = std::fs::read_dir(dir.path()) else { continue };
            for f in files.flatten() {
                let p = f.path();
                if p.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&p) else { continue };
                if !meta.is_file() {
                    continue;
                }
                let (mtime, size) = (millis(meta.modified().unwrap_or(UNIX_EPOCH)), meta.len());
                seen.insert(p.clone());

                let hit = lock(&self.cache).get(&p).cloned();
                if let Some((_, _, _, summary)) = hit.as_ref().filter(|(m, s, _, _)| *m == mtime && *s == size) {
                    out.push(summary.clone());
                    continue;
                }
                // grown: read on from the last whole line (pi only appends); shrunk or same-size overwrite: from the start
                let prev = hit.filter(|(_, s, at, _)| size > *s && size >= *at).map(|(_, _, at, s)| (at, s));
                if let Some((at, summary)) = parse(&p, mtime, prev) {
                    lock(&self.cache).insert(p, (mtime, size, at, summary.clone()));
                    out.push(summary);
                }
            }
        }
        lock(&self.cache).retain(|k, _| seen.contains(k));
        out.sort_by_key(|s| std::cmp::Reverse(s.modified));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn reads_on_from_where_it_stopped() {
        let dir = std::env::temp_dir().join(format!("oven-sess-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.jsonl");
        let user = r#"{"type":"message","message":{"role":"user","content":"hi"}}"#;
        std::fs::write(&p, format!("{{\"type\":\"session\",\"id\":\"x\",\"cwd\":\"/\"}}\n{user}\n{{\"type\":\"mess")).unwrap();
        let (at, s) = parse(&p, 1, None).unwrap();
        assert_eq!((s.turns, s.preview.as_deref()), (1, Some("hi")));
        // the half-written line is finished and another comes
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        write!(f, "age\",\"message\":{{\"role\":\"user\",\"content\":\"again\"}}}}\n{user}\n").unwrap();
        let (_, s) = parse(&p, 2, Some((at, s))).unwrap();
        assert_eq!((s.turns, s.preview.as_deref(), s.modified), (3, Some("hi"), 2));
        // a message body mentioning `"type":"session_info"` must not wipe the session name
        writeln!(f, r#"{{"type":"session_info","name":"keep-me"}}"#).unwrap();
        writeln!(f, r#"{{"type":"message","message":{{"role":"assistant","content":"discussing \"type\":\"session_info\""}}}}"#).unwrap();
        let (_, s) = parse(&p, 3, None).unwrap();
        assert_eq!(s.name.as_deref(), Some("keep-me"));
        assert_eq!(s.turns, 3);
        std::fs::remove_file(&p).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn preview_strips_leading_skill_block_and_keeps_prompt() {
        assert_eq!(first_text(&UserContent::Text("<skill name=\"qa\">instructions</skill>\n\nfix the bug".into())).as_deref(), Some("fix the bug"));
        assert_eq!(first_text(&UserContent::Text("<skill name=\"qa\">only skill</skill>".into())), None);
    }

    #[test]
    fn handles_multipart_user_content_and_ignores_fake_user_role_in_assistant() {
        let dir = std::env::temp_dir().join(format!("oven-sess-mp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.jsonl");
        let lines = [
            r#"{"type":"session","id":"mp","cwd":"/"}"#,
            r#"{"type":"message","message":{"role":"assistant","content":"mentioning \"role\":\"user\" in code"}}"#,
            r#"{"type":"message","message":{"role":"user","content":[{"type":"image","data":"AAAA"},{"type":"text","text":"describe this"}]}}"#,
            r#"{"type":"message","message":{"role":"user","content":null}}"#,
        ];
        std::fs::write(&p, format!("{}\n", lines.join("\n"))).unwrap();
        let (_, s) = parse(&p, 1, None).unwrap();
        assert_eq!(s.turns, 2);
        assert_eq!(s.preview.as_deref(), Some("describe this"));
        std::fs::remove_file(&p).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
