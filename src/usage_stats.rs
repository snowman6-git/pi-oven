//! Tokens used so far, per day, provider and model, from every pi session file under the sessions folder
//! (`GET /api/usage/stats`). The same response is copied into several files (sub-agent runs keep their own copy of the
//! session), so each is counted once, by its `responseId`. A file is read on from where it stopped, like `sessions.rs`.

use axum::{
    extract::{Query, State},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead, BufReader, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::UNIX_EPOCH,
};

use crate::util::{day_ymd, lock, millis};

const MAX_DAYS: usize = 400;
const DAY_MS: i64 = 86_400_000;

#[derive(Clone)]
struct Entry {
    key: String,
    ts: i64,
    provider: String,
    model: String,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    cost: f64,
}

#[derive(Default)]
struct Sum {
    requests: u64,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    cost: f64,
}

#[derive(Clone, Default)]
struct FileUsage {
    mtime: u64,
    size: u64,
    /// bytes read, up to the last whole line
    at: u64,
    cwd: Option<String>,
    entries: Vec<Entry>,
}

#[derive(Default)]
pub struct UsageIndex {
    cache: Mutex<HashMap<PathBuf, FileUsage>>,
}

/// Zero-allocation deserializer matching `serde_json::Value::as_f64` (returns `None` on null or non-numeric types).
fn opt_f64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = Option<f64>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("optional number")
        }
        fn visit_f64<E>(self, v: f64) -> Result<Self::Value, E> { Ok(Some(v)) }
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> { Ok(Some(v as f64)) }
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> { Ok(Some(v as f64)) }
        fn visit_unit<E>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_none<E>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> { d.deserialize_any(self) }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> { Ok(None) }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> { Ok(None) }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    d.deserialize_any(V)
}

#[derive(Deserialize)]
struct RawMsgLine {
    message: Option<RawAssistantMsg>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAssistantMsg {
    role: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    #[serde(default, deserialize_with = "opt_f64")]
    timestamp: Option<f64>,
    response_id: Option<String>,
    usage: Option<RawUsage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUsage {
    #[serde(default, deserialize_with = "opt_f64")]
    input: Option<f64>,
    #[serde(default, deserialize_with = "opt_f64")]
    output: Option<f64>,
    #[serde(default, deserialize_with = "opt_f64")]
    cache_read: Option<f64>,
    #[serde(default, deserialize_with = "opt_f64")]
    cache_write: Option<f64>,
    cost: Option<RawCostField>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawCostField {
    Obj {
        #[serde(default, deserialize_with = "opt_f64")]
        total: Option<f64>,
    },
    Other(serde::de::IgnoredAny),
}

fn non_neg(v: Option<f64>) -> u64 {
    v.map_or(0, |n| n.max(0.0) as u64)
}

fn entry_of(line: &str) -> Option<Entry> {
    // Typed deserialize skips `message.content` (thinking, tool arguments, base64 images) without DOM allocation.
    let m = serde_json::from_str::<RawMsgLine>(line).ok()?.message?;
    if m.role.as_deref()? != "assistant" {
        return None;
    }
    let u = m.usage?;
    let provider = m.provider?;
    let model = m.model.unwrap_or_default();
    let ts = m.timestamp? as i64;
    let (input, output, cache_read, cache_write) = (non_neg(u.input), non_neg(u.output), non_neg(u.cache_read), non_neg(u.cache_write));
    let key = match m.response_id.as_deref() {
        Some(id) if !id.is_empty() => format!("id:{id}"),
        _ => format!("{provider}|{model}|{ts}|{output}|{cache_read}"),
    };
    // a failed request (a limit, an overload) comes back with no tokens: not a request that used anything
    if input.saturating_add(output).saturating_add(cache_read).saturating_add(cache_write) == 0 {
        return None;
    }
    let cost = match u.cost {
        Some(RawCostField::Obj { total: Some(c) }) if c.is_finite() => c,
        _ => 0.0,
    };
    Some(Entry { key, ts, provider, model, input, output, cache_read, cache_write, cost })
}

/// The file's usage; `prev` is read on from where it stopped, otherwise from the start.
fn parse(path: &Path, mtime: u64, size: u64, prev: Option<FileUsage>) -> Option<FileUsage> {
    let mut rd = BufReader::new(std::fs::File::open(path).ok()?);
    let mut buf = Vec::new();
    let mut out = match prev {
        Some(p) => {
            rd.seek(SeekFrom::Start(p.at)).ok()?;
            p
        }
        None => {
            let n = rd.read_until(b'\n', &mut buf).ok()?;
            let header: Value = serde_json::from_slice(&buf).ok()?;
            if header.get("type")?.as_str()? != "session" {
                return None;
            }
            FileUsage { at: n as u64, cwd: header.get("cwd").and_then(Value::as_str).map(str::to_owned), ..Default::default() }
        }
    };
    loop {
        buf.clear();
        let n = rd.read_until(b'\n', &mut buf).ok()?;
        // a line pi is still writing is read next time, whole
        if n == 0 || buf.last() != Some(&b'\n') {
            break;
        }
        out.at += n as u64;
        let line = String::from_utf8_lossy(&buf);
        // cheap checks first: message lines can be megabytes
        if crate::protocol::top_level_str(&line, "type").as_deref() == Some("message")
            && line.contains(r#""usage""#)
            && line.contains(r#""role":"assistant""#)
        {
            out.entries.extend(entry_of(&line));
        }
    }
    out.mtime = mtime;
    out.size = size;
    Some(out)
}

fn jsonl_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        let p = e.path();
        if t.is_dir() {
            jsonl_files(&p, out);
        } else if t.is_file() && p.extension().and_then(|x| x.to_str()) == Some("jsonl") {
            out.push(p);
        }
    }
}

impl UsageIndex {
    /// `tz` is JS `getTimezoneOffset()`: minutes UTC is ahead of local time.
    pub fn stats(&self, dir: &Path, root: Option<&Path>, tz: i64) -> Value {
        let mut files = Vec::new();
        jsonl_files(dir, &mut files);
        files.sort();
        let mut seen_keys = HashSet::new();
        let mut counted = 0;
        // day -> (provider, model) -> sums
        let mut days: BTreeMap<i64, BTreeMap<(String, String), Sum>> = BTreeMap::new();
        let mut alive = HashSet::new();
        for p in files {
            let Ok(meta) = std::fs::metadata(&p) else { continue };
            let (mtime, size) = (millis(meta.modified().unwrap_or(UNIX_EPOCH)), meta.len());
            let hit = lock(&self.cache).get(&p).cloned();
            let usage = match hit {
                Some(h) if h.size == size && h.mtime == mtime => h,
                // grown: read on; shrunk or overwritten in place: from the start
                prev => {
                    let prev = prev.filter(|h| size > h.size && size >= h.at);
                    let Some(fresh) = parse(&p, mtime, size, prev) else { continue };
                    lock(&self.cache).insert(p.clone(), fresh.clone());
                    fresh
                }
            };
            alive.insert(p);
            if root.is_some() && !usage.cwd.as_deref().is_some_and(|c| crate::scope::allows(root, Path::new(c))) {
                continue;
            }
            counted += 1;
            for e in &usage.entries {
                if !seen_keys.insert(e.key.clone()) {
                    continue;
                }
                let day = e.ts.saturating_sub(tz.saturating_mul(60_000)).div_euclid(DAY_MS);
                let r = days.entry(day).or_default().entry((e.provider.clone(), e.model.clone())).or_default();
                r.requests = r.requests.saturating_add(1);
                r.input = r.input.saturating_add(e.input);
                r.output = r.output.saturating_add(e.output);
                r.cache_read = r.cache_read.saturating_add(e.cache_read);
                r.cache_write = r.cache_write.saturating_add(e.cache_write);
                if e.cost.is_finite() {
                    r.cost += e.cost;
                }
            }
        }
        lock(&self.cache).retain(|k, _| alive.contains(k));
        let skip = days.len().saturating_sub(MAX_DAYS);
        let days: Vec<_> = days
            .into_iter()
            .skip(skip)
            .map(|(d, rows)| {
                let rows: Vec<_> = rows
                    .into_iter()
                    .map(|((provider, model), r)| json!({ "provider": provider, "model": model, "requests": r.requests, "input": r.input, "output": r.output, "cacheRead": r.cache_read, "cacheWrite": r.cache_write, "cost": r.cost }))
                    .collect();
                json!({ "day": day_ymd(d), "rows": rows })
            })
            .collect();
        json!({ "since": days.first().map(|d| d["day"].clone()), "days": days, "files": counted })
    }
}

#[derive(Deserialize)]
pub struct StatsQuery {
    tz: Option<i64>,
}

pub async fn get(State(app): State<Arc<crate::AppState>>, Query(q): Query<StatsQuery>) -> Response {
    // a bogus offset only shifts the days; keep it within what a clock can be
    let tz = q.tz.unwrap_or(0).clamp(-14 * 60, 14 * 60);
    match tokio::task::spawn_blocking(move || app.usage_stats.stats(&app.sessions_dir, app.root.as_deref(), tz)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => crate::api::fail(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn msg(id: &str, ts: i64, out: u64) -> String {
        format!(r#"{{"type":"message","message":{{"role":"assistant","provider":"anthropic","model":"m","responseId":"{id}","timestamp":{ts},"usage":{{"input":1,"output":{out},"cacheRead":2,"cacheWrite":3,"cost":{{"total":0.5}}}}}}}}"#)
    }

    #[test]
    fn counts_once_reads_on_and_cuts_days_by_zone() {
        let dir = std::env::temp_dir().join(format!("oven-usage-{}", std::process::id()));
        let deep = dir.join("cwd/sid/run/run-0");
        std::fs::create_dir_all(&deep).unwrap();
        let head = "{\"type\":\"session\",\"id\":\"x\",\"cwd\":\"/\"}\n";
        // 2026-01-01 23:30 UTC
        let t = 1_767_310_200_000;
        let main = dir.join("cwd/a.jsonl");
        std::fs::write(&main, format!("{head}{}\n{}\n{{\"type\":\"mess", msg("a", t, 10), "{\"type\":\"message\",\"message\":{\"role\":\"user\"}}")).unwrap();
        // the sub-agent copy of response "a", and its own response "b"
        std::fs::write(deep.join("session.jsonl"), format!("{head}{}\n{}\n", msg("a", t, 10), msg("b", t + DAY_MS, 20))).unwrap();
        let idx = UsageIndex::default();
        let s = idx.stats(&dir, None, 0);
        assert_eq!(s["files"], 2);
        assert_eq!(s["days"][0]["day"], "2026-01-01");
        assert_eq!(s["days"][0]["rows"][0]["requests"], 1);
        assert_eq!(s["days"][1]["rows"][0]["output"], 20);
        // the half line is finished and one more comes
        let mut f = std::fs::OpenOptions::new().append(true).open(&main).unwrap();
        write!(f, "age\",\"message\":{{}}}}\n{}\n", msg("c", t, 5)).unwrap();
        let s = idx.stats(&dir, None, 0);
        assert_eq!(s["days"][0]["rows"][0]["requests"], 2);
        // KST (-540): 23:30 UTC is already the next day
        let s = idx.stats(&dir, None, -540);
        assert_eq!(s["days"][0]["day"], "2026-01-02");
        // a file that shrinks is read again from the start
        std::fs::write(&main, format!("{head}{}\n", msg("a", t, 10))).unwrap();
        assert_eq!(idx.stats(&dir, None, 0)["days"][0]["rows"][0]["requests"], 1);
        // outside --root
        assert_eq!(idx.stats(&dir, Some(Path::new("/nowhere")), 0)["files"], 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn entry_of_tolerates_non_object_cost_and_skips_large_content() {
        let big = "x".repeat(50_000);
        let line = format!(
            r#"{{"type":"message","message":{{"role":"assistant","provider":"anthropic","model":"m","timestamp":1767310200000.0,"content":[{{"type":"text","text":"{big}"}}],"usage":{{"input":10,"output":25.0,"cacheRead":null,"cacheWrite":"bad","cost":0.12}}}}}}"#
        );
        let e = entry_of(&line).unwrap();
        assert_eq!((e.input, e.output, e.cache_read, e.cache_write, e.cost), (10, 25, 0, 0, 0.0));
        // non-assistant role mentioning usage is ignored
        let user_line = r#"{"type":"message","message":{"role":"user","provider":"anthropic","timestamp":1,"usage":{"input":10}}}"#;
        assert!(entry_of(user_line).is_none());
    }
}
