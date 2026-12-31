//! "Zero-Waste": when a subscription's usage limit stops a run, send a chosen message (default "계속해")
//! once the limit has reset, so the work carries on without anyone at the keyboard.
//!
//! pi does not retry a usage limit (it resets in hours), so the run just ends with that error. The server sees it,
//! works out when the limit resets (the time in the error, else the limits the provider last sent), and keeps the
//! schedule here, so it goes on with every browser closed. Anything the user sends before then replaces it.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};

use crate::{api::fail, persist::JsonStore, util::lock, AppState};

pub const DEFAULT_TEXT: &str = "계속해";
/// After the reset: just enough for the provider's clock to agree. The point is not to lose a minute.
const MARGIN_MS: u64 = 10_000;
/// Sent a little too early (the limit still holds right after the reset): try again soon, not after a whole window.
pub const EARLY_RETRY_MS: u64 = 60_000;
/// A limit hit this soon after our own message counts as "a little too early".
pub const EARLY_WINDOW_MS: u64 = 10 * 60_000;
/// When nothing says when the limit resets: look again in an hour.
const FALLBACK_MS: u64 = 60 * 60_000;
/// A message that runs into the limit again waits again, but not forever.
pub const MAX_TRIES: u32 = 10;
const MAX_TEXT: usize = 2000;

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    pub enabled: bool,
    pub text: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: true, text: DEFAULT_TEXT.into() }
    }
}

/// The switch and the message, shared by every session and device.
pub struct Resume {
    store: Option<JsonStore<Settings>>,
    mem: Mutex<Settings>,
}

impl Resume {
    pub fn load(dir: Option<&std::path::Path>) -> Self {
        let store = dir.map(|d| {
            JsonStore::load_checked(d.join("resume.json"), false, false, |s: &Settings| !s.text.trim().is_empty())
        });
        Self { store, mem: Mutex::new(Settings::default()) }
    }

    pub fn get(&self) -> Settings {
        match &self.store {
            Some(s) => s.get(),
            None => lock(&self.mem).clone(),
        }
    }

    /// Persist first so a disk error never leaves memory out of sync.
    fn set(&self, s: Settings) -> std::io::Result<()> {
        match &self.store {
            Some(store) => store.set(s),
            None => {
                *lock(&self.mem) = s;
                Ok(())
            }
        }
    }
}

/// After Baton Touch switched accounts, the continue message waits this long (the switch has reached pi's file).
pub const BATON_DELAY_MS: u64 = 4_000;
/// A Claude 429 the numbers do not show as the plan: a short rate limit, waited out this long before asking again.
pub const RATE_LIMIT_WAIT_MS: u64 = 5 * 60_000;

/// A session waiting for its limit to reset.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub at: u64,
    pub tries: u32,
    /// Which window ran out (minutes), when the limits say so.
    pub window: Option<u32>,
    /// Whether the reset time is known (from the error or the limits) or only a guess.
    pub known: bool,
    /// Messages the person sent while the plan was used up, held back to go in its place (pi's `prompt` records,
    /// without their ids). Empty: the chosen continue message goes, and only if the run failed.
    pub held: Vec<serde_json::Value>,
    /// True while a `Baton::Later` task owns the countdown (switching accounts before `resume_clock` fires).
    pub later_pending: bool,
}

impl Pending {
    /// For the page: the time left, since a phone's clock need not agree with the server's.
    pub fn view(&self, now: u64, text: &str) -> serde_json::Value {
        let held: Vec<&str> = self.held.iter().filter_map(|h| h["message"].as_str()).collect();
        let text = if held.is_empty() { text.to_owned() } else { held.join(" / ") };
        serde_json::json!({ "inMs": self.at.saturating_sub(now), "text": text, "tries": self.tries, "window": self.window, "known": self.known, "held": held.len() })
    }
}

/// How sure an error is to be the subscription's limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// It says so (ChatGPT: "usage limit", "Try again in ~N min").
    Sure,
    /// It may be (Claude's subscription answers a used-up plan with a plain 429 `rate_limit_error`, the same as a
    /// short rate limit): only fresh numbers showing a used-up window make it one.
    Maybe,
}

/// Classify an already-parsed error message + optional provider as a subscription limit.
pub fn classify_error(error: &str, provider: Option<&str>) -> Option<Limit> {
    if is_usage_limit(error) {
        Some(Limit::Sure)
    } else if provider.is_some() && maybe_plan_limit(error) {
        Some(Limit::Maybe)
    } else {
        None
    }
}

/// A 429 that may be a used-up plan (Claude says "would exceed your account's rate limit").
pub fn maybe_plan_limit(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("rate_limit_error") || e.contains("exceed your account's rate limit") || (e.contains("429") && e.contains("rate limit"))
}

/// A provider whose 429 is handled as its plan's limit: Zero-Waste takes it at once, and pi does not retry it (Claude
/// answers a used-up plan with the same 429 as a short rate limit, and pi's quick retries only meet it again).
pub fn always_plan(provider: Option<&str>) -> bool {
    provider == Some("anthropic")
}

/// The subscription's own limit, not a short rate limit (pi retries those itself).
pub fn is_usage_limit(error: &str) -> bool {
    let e = error.to_ascii_lowercase();
    e.contains("usage limit") || e.contains("usage_limit") || e.contains("hit your limit") || e.contains("limit reached")
}

/// Parse a duration starting right after `"again in"`.
fn parse_duration_minutes(slice: &str) -> Option<u64> {
    let rest: Vec<char> = slice.chars().take(64).collect();
    let (mut total_ms, mut any, mut k) = (0.0_f64, false, 0usize);
    loop {
        while k < rest.len() && matches!(rest[k], ' ' | ',' | '~') {
            k += 1;
        }
        let word = |w: &str| rest[k..].iter().take(w.len()).collect::<String>() == w;
        if let Some(w) = ["and ", "about "].into_iter().find(|w| word(w)) {
            k += w.len();
            continue;
        }
        let start = k;
        let mut dots = 0usize;
        while k < rest.len() && (rest[k].is_ascii_digit() || (rest[k] == '.' && dots == 0 && k > start && rest.get(k + 1).is_some_and(char::is_ascii_digit))) && k - start < 9 {
            if rest[k] == '.' {
                dots += 1;
            }
            k += 1;
        }
        if k == start {
            break;
        }
        let n: f64 = rest[start..k].iter().collect::<String>().parse().ok()?;
        if !n.is_finite() || n < 0.0 {
            break;
        }
        while k < rest.len() && rest[k] == ' ' {
            k += 1;
        }
        let unit_start = k;
        while k < rest.len() && rest[k].is_ascii_alphabetic() {
            k += 1;
        }
        let unit: String = rest[unit_start..k].iter().collect();
        let ms = match unit.as_str() {
            "d" | "day" | "days" => n * 1440.0 * 60_000.0,
            "h" | "hr" | "hrs" | "hour" | "hours" => n * 60.0 * 60_000.0,
            "m" | "min" | "mins" | "minute" | "minutes" | "" => n * 60_000.0,
            "s" | "sec" | "secs" | "second" | "seconds" => n * 1_000.0,
            "ms" | "msec" | "millisecond" | "milliseconds" => n,
            // some other word ("again in 5 tries"): not a time
            _ => break,
        };
        total_ms += ms;
        any = true;
    }
    if !any {
        return None;
    }
    Some((total_ms / 60_000.0).ceil() as u64)
}

/// "… Try again in ~42 min." → 42 minutes. Scans every `"again in"` occurrence in case an earlier one had no time.
pub fn minutes_in(error: &str) -> Option<u64> {
    let lower = error.to_ascii_lowercase();
    let mut off = 0;
    while let Some(rel) = lower[off..].find("again in") {
        let start = off + rel + 8;
        if let Some(m) = parse_duration_minutes(&lower[start..]) {
            return Some(m);
        }
        off = start;
    }
    None
}

/// When to send: the reset the error names, else when the window that ran out resets, else in an hour.
/// Returns the time, the window (minutes) and whether the time is known.
pub fn due(error: &str, culprit: Option<(u64, u32)>, now: u64) -> (u64, Option<u32>, bool) {
    if let Some(m) = minutes_in(error) {
        return (now + m * 60_000 + MARGIN_MS, culprit.map(|c| c.1), true);
    }
    match culprit {
        Some((t, w)) if t > now => (t + MARGIN_MS, Some(w), true),
        _ => (now + FALLBACK_MS, None, false),
    }
}

#[derive(Deserialize)]
pub struct SetSettings {
    enabled: bool,
    text: String,
}

pub async fn get_settings(State(app): State<Arc<AppState>>) -> Json<Settings> {
    Json(app.services.resume.get())
}

pub async fn set_settings(State(app): State<Arc<AppState>>, Json(req): Json<SetSettings>) -> Response {
    let text = req.text.trim();
    if text.is_empty() || text.chars().count() > MAX_TEXT {
        return fail(StatusCode::BAD_REQUEST, "the message must be 1 to 2000 characters");
    }
    let s = Settings { enabled: req.enabled, text: text.to_owned() };
    let svc = app.services.clone();
    let save = s.clone();
    match tokio::task::spawn_blocking(move || svc.resume.set(save)).await {
        Ok(Ok(())) => Json(s).into_response(),
        Ok(Err(e)) => {
            tracing::warn!("could not save the continue setting: {e}");
            fail(StatusCode::INTERNAL_SERVER_ERROR, format!("could not save: {e}"))
        }
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct Act {
    /// "now" or "stop"
    action: String,
}

pub async fn act(State(app): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<Act>) -> Response {
    let Some(rt) = app.runtimes.get(&id).await else { return fail(StatusCode::NOT_FOUND, "no such session") };
    match req.action.as_str() {
        "now" => rt.resume_now(),
        "stop" => rt.resume_stop(),
        _ => return fail(StatusCode::BAD_REQUEST, "action must be now or stop"),
    }
    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_wait_with_its_units() {
        assert_eq!(minutes_in("Try again in 37 minutes."), Some(37));
        assert_eq!(minutes_in("You've hit your usage limit. Try again in 2h 10m."), Some(130));
        assert_eq!(minutes_in("try again in 1 hour 5 minutes"), Some(65));
        assert_eq!(minutes_in("try again in 1 hour and 5 minutes"), Some(65));
        assert_eq!(minutes_in("Try again in 1.5 hours"), Some(90));
        assert_eq!(minutes_in("Try again in 500ms"), Some(1));
        assert_eq!(minutes_in("Try again in a moment, or try again in 30 minutes"), Some(30));
        assert_eq!(minutes_in("Try again in 3 days"), Some(4320));
        assert_eq!(minutes_in("again in 45s"), Some(1));
        assert_eq!(minutes_in("again in 12"), Some(12));
        assert_eq!(minutes_in("try again in a while"), None);
        assert_eq!(minutes_in("try again later"), None);
        assert_eq!(minutes_in("Try again in ~42 min."), Some(42));
        assert_eq!(minutes_in("try again in about 3 hours"), Some(180));
    }

    #[test]
    fn knows_a_usage_limit_from_other_errors() {
        assert_eq!(classify_error("You have hit your ChatGPT usage limit (plus plan). Try again in ~42 min.", Some("openai-codex")), Some(Limit::Sure));
        assert_eq!(classify_error("503 overloaded", Some("anthropic")), None);
        assert_eq!(classify_error("usage_limit_reached", None), Some(Limit::Sure));
        assert_eq!(
            classify_error(
                "Anthropic beta messages request failed: HTTP 429 Too Many Requests: {\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"This request would exceed your account's rate limit.\"}}",
                Some("anthropic"),
            ),
            Some(Limit::Maybe)
        );
        assert_eq!(classify_error("rate_limit_error", None), None);
    }

    #[test]
    fn waits_for_the_named_time_then_the_known_reset_then_an_hour() {
        assert_eq!(due("… Try again in ~42 min.", Some((9_999_999, 300)), 1000), (1000 + 42 * 60_000 + MARGIN_MS, Some(300), true));
        // what Codex really says: no time in it
        assert_eq!(due("Codex error: The usage limit has been reached", Some((5000, 300)), 1000), (5000 + MARGIN_MS, Some(300), true));
        assert_eq!(due("usage limit", Some((500, 300)), 1000), (1000 + FALLBACK_MS, None, false));
        assert_eq!(due("usage limit", None, 1000), (1000 + FALLBACK_MS, None, false));
    }
}
