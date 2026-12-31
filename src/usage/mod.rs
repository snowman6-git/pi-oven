//! Plan limits asked for directly, without sending a message: when to ask, and how often at most.
//!
//! Each provider has its own file (`chatgpt.rs`, `claude.rs`). The answers go into the same store as the numbers
//! replies bring (`limits.rs`); the newer one wins. If asking fails, the replies' numbers are what is left.
//!
//! Claude (`anthropic`) is passive-first: pi's `after_provider_response` delivers `anthropic-ratelimit-unified-*`
//! headers on every live response and 429 error, so `/api/oauth/usage` is only asked when no numbers are held yet, a
//! known window has passed its reset time, or an explicit forced check is needed — and always under strict shared 429
//! backoff across active and inactive accounts. ChatGPT (`openai-codex`) continues direct polling every minute at most.

pub mod chatgpt;
pub mod claude;

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use std::sync::{
    atomic::{AtomicU32, AtomicU64, Ordering},
    Arc,
};
use tokio::process::Command;

use crate::{
    api::fail,
    limits::{Entry, Provider, RecordResult},
    persist::BoolSetting,
    util::{lock, now_ms},
    AppState,
};

/// A fresh sign-in token for `provider` from pi (it refreshes an expired one). `None`: not signed in there.
pub(crate) async fn token(pi_bin: &str, provider: &str) -> Result<Option<String>, String> {
    crate::proc::pi_bearer_token_result(pi_bin, provider, None).await
}

/// Parse a numeric `Retry-After` header (seconds) into milliseconds.
pub fn parse_retry_after(s: &str) -> Option<u64> {
    s.trim().parse::<u64>().ok().filter(|&secs| secs > 0).map(|secs| secs.saturating_mul(1000))
}

const MAX_GET_BYTES: usize = 1024 * 1024;

/// GET `url` with `headers` ("Name: value" lines) given on curl's standard input, never on its command line (where
/// `ps` would show a token). Returns the status, the body, and an optional `Retry-After` delay in milliseconds.
pub(crate) async fn get(url: &str, headers: &str) -> Result<(u16, String, Option<u64>), String> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "--proto",
        "=https",
        "--max-time",
        "20",
        "-H",
        "@-",
        "-H",
        "Accept: application/json",
        "-H",
        "User-Agent: pi-oven",
        "-w",
        "\n%{http_code}\n%header{retry-after}",
        url,
    ]);
    let res = crate::proc::run_capped(
        &mut cmd,
        Some(headers.as_bytes()),
        MAX_GET_BYTES,
        crate::proc::Capture::Head,
        std::time::Duration::from_secs(25),
    )
    .await
    .map_err(|e| format!("curl: {e}"))?;
    if res.stdout_truncated {
        return Err("usage: response too large".into());
    }
    let text = String::from_utf8_lossy(&res.stdout).into_owned();
    let (rest, retry_raw) = text.rsplit_once('\n').unwrap_or((text.as_str(), ""));
    let (body, code) = rest.rsplit_once('\n').unwrap_or(("", rest));
    match code.trim().parse::<u16>().unwrap_or(0) {
        0 => Err(format!("usage: {}", String::from_utf8_lossy(&res.stderr).trim())),
        c => Ok((c, body.to_owned(), parse_retry_after(retry_raw))),
    }
}

/// The least time between two questions when nothing is wrong (ChatGPT).
const MIN_GAP_MS: u64 = 60_000;
/// Claude's `/api/oauth/usage` is strictly rate-limited; passive headers cover live turns and 429s, so fallback direct
/// polls wait at least 30 minutes unless forced.
const MIN_GAP_CLAUDE_MS: u64 = 30 * 60_000;
/// Right after a usage-limit error the numbers matter at once, but not more often than this (ChatGPT).
const MIN_GAP_FORCED_MS: u64 = 15_000;
/// Forced Claude polls still wait at least a minute to prevent bursts on consecutive errors.
const MIN_GAP_CLAUDE_FORCED_MS: u64 = 60_000;
const BACKOFF_MAX_MS: u64 = 30 * 60_000;
const TOO_MANY_BASE_MS: u64 = 15 * 60_000;
const TOO_MANY_MAX_MS: u64 = 60 * 60_000;

/// What one question came back with.
pub enum Asked {
    Got(Entry),
    NoSignIn,
    /// HTTP 429, with the server's `Retry-After` in ms if present.
    TooMany(Option<u64>),
    Failed(String),
}

/// One provider's pacing: when it was last asked, and how long to keep quiet after failures or 429s.
pub struct Gate {
    min_gap_ms: u64,
    forced_gap_ms: u64,
    last: AtomicU64,
    /// No question before this time (after failures, or a 429).
    quiet_until: AtomicU64,
    failures: AtomicU32,
}

impl Default for Gate {
    fn default() -> Self {
        Self::new(MIN_GAP_MS, MIN_GAP_FORCED_MS)
    }
}

impl Gate {
    pub fn new(min_gap_ms: u64, forced_gap_ms: u64) -> Self {
        Self {
            min_gap_ms,
            forced_gap_ms,
            last: AtomicU64::new(0),
            quiet_until: AtomicU64::new(0),
            failures: AtomicU32::new(0),
        }
    }

    pub fn is_quiet(&self, now: u64) -> bool {
        now < self.quiet_until.load(Ordering::Relaxed)
    }

    /// May a question go out now? `forced`: right after a usage-limit error, reset, or account switch.
    pub fn may_ask(&self, now: u64, forced: bool) -> bool {
        let gap = if forced { self.forced_gap_ms } else { self.min_gap_ms };
        now >= self.quiet_until.load(Ordering::Relaxed) && now.saturating_sub(self.last.load(Ordering::Relaxed)) >= gap
    }

    /// Allow polling a newly switched account immediately while preserving any active 429/failure backoff.
    pub fn reset_gap(&self) {
        self.last.store(0, Ordering::Relaxed);
    }

    /// Record a 429 from either active or inactive polling; returns the `quiet_until` timestamp.
    pub fn note_too_many(&self, retry_ms: Option<u64>, now: u64) -> u64 {
        let n = self.failures.fetch_add(1, Ordering::Relaxed) + 1;
        let wait = match retry_ms {
            Some(ms) => ms.clamp(MIN_GAP_MS, TOO_MANY_MAX_MS),
            None => (TOO_MANY_BASE_MS << n.saturating_sub(1).min(2)).min(TOO_MANY_MAX_MS),
        };
        let until = now.saturating_add(wait);
        // Never shorten an existing longer quiet window.
        let prev = self.quiet_until.load(Ordering::Relaxed);
        let next = prev.max(until);
        self.quiet_until.store(next, Ordering::Relaxed);
        next
    }

    /// Record a successful response, clearing failure/429 backoff.
    pub fn note_ok(&self) {
        self.failures.store(0, Ordering::Relaxed);
        self.quiet_until.store(0, Ordering::Relaxed);
    }

    fn note(&self, asked: &Asked, now: u64) {
        match asked {
            Asked::Got(_) | Asked::NoSignIn => self.note_ok(),
            Asked::TooMany(retry_ms) => {
                self.note_too_many(*retry_ms, now);
            }
            Asked::Failed(_) => {
                let n = self.failures.fetch_add(1, Ordering::Relaxed) + 1;
                self.quiet_until.store(now.saturating_add(backoff(n)), Ordering::Relaxed);
            }
        }
    }
}

/// Passive-first guard: skip direct polling when stored numbers are already sufficient.
///
/// - For Claude (`anthropic`), live responses and 429 errors already deliver rate-limit headers via pi's
///   `after_provider_response`. Skip `/api/oauth/usage` whenever we have non-empty windows and none has passed its
///   `reset_at`.
/// - For other providers (ChatGPT), skip only if numbers arrived within `min_gap_ms` and no window has reset since.
fn skip_unforced(provider: &str, entry: Option<&Entry>, min_gap_ms: u64, now: u64) -> bool {
    let Some(e) = entry else { return false };
    if e.windows.is_empty() {
        return false;
    }
    let any_expired = e.windows.iter().any(|w| w.reset_at.is_some_and(|t| t <= now));
    if any_expired {
        return false;
    }
    if provider == claude::PROVIDER {
        true
    } else {
        now.saturating_sub(e.at) < min_gap_ms
    }
}

/// TTL for caching a failed `recommended` lookup so unauthenticated setups don't spawn `pi auth` on every page load.
const RECOMMENDED_ERR_TTL_MS: u64 = 5 * 60_000;

pub struct Usage {
    /// The switch (Settings → Plan limits), on unless turned off.
    on: BoolSetting,
    chatgpt: Gate,
    claude: Gate,
    busy: tokio::sync::Mutex<()>,
    /// Coalesces concurrent `/api/models/recommended` fetches.
    recommended_busy: tokio::sync::Mutex<()>,
    /// `(next_allowed_fetch_ms, cached_map)` for recommended reasoning levels.
    recommended: std::sync::Mutex<(u64, std::collections::BTreeMap<String, String>)>,
}

impl Default for Usage {
    fn default() -> Self {
        Self {
            on: BoolSetting::load_cache("usage-poll", true),
            chatgpt: Gate::new(MIN_GAP_MS, MIN_GAP_FORCED_MS),
            claude: Gate::new(MIN_GAP_CLAUDE_MS, MIN_GAP_CLAUDE_FORCED_MS),
            busy: Default::default(),
            recommended_busy: Default::default(),
            recommended: Default::default(),
        }
    }
}

/// How long to stay quiet after `n` non-429 failures in a row: 1, 2, 4 … minutes, at most 30.
pub fn backoff(n: u32) -> u64 {
    (60_000u64 << n.saturating_sub(1).min(5)).min(BACKOFF_MAX_MS)
}

impl Usage {
    pub fn enabled(&self) -> bool {
        self.on.get()
    }

    fn gate(&self, provider: &str) -> Option<&Gate> {
        match Provider::parse(provider)? {
            Provider::OpenAiCodex => Some(&self.chatgpt),
            Provider::Anthropic => Some(&self.claude),
        }
    }

    /// Clear the minimum poll gap for `provider` (e.g. after switching accounts) while keeping any active 429 backoff.
    pub fn reset_gate(&self, provider: &str) {
        if let Some(g) = self.gate(provider) {
            g.reset_gap();
        }
    }

    /// Whether `provider` is currently in a failure/429 quiet window.
    pub fn is_quiet(&self, provider: &str, now: u64) -> bool {
        self.gate(provider).is_some_and(|g| g.is_quiet(now))
    }

    /// Record a 429 from inactive account polling into the shared per-provider gate.
    pub fn note_too_many(&self, provider: &str, retry_ms: Option<u64>, now: u64) -> u64 {
        self.gate(provider).map_or(now, |g| g.note_too_many(retry_ms, now))
    }

    /// Record a successful usage fetch for `provider` into the shared gate.
    pub fn note_ok(&self, provider: &str) {
        if let Some(g) = self.gate(provider) {
            g.note_ok();
        }
    }

    /// Ask the providers that may be asked now (only `provider`, when given) and store the answers. True when fresh
    /// numbers came in. A provider without a sign-in is a quiet no.
    pub async fn poll(&self, pi_bin: &str, limits: &crate::limits::Limits, forced: bool, provider: Option<&str>) -> bool {
        if !self.enabled() {
            return false;
        }
        // one question round at a time; a later caller waits its turn (the gates then keep it from asking twice)
        // instead of giving up, which used to drop the question for a model just switched to
        let _one = self.busy.lock().await;
        let mut fresh = false;
        for prov in Provider::ALL {
            let id = prov.as_str();
            let gate = match prov {
                Provider::OpenAiCodex => &self.chatgpt,
                Provider::Anthropic => &self.claude,
            };
            if provider.is_some_and(|p| p != id) {
                continue;
            }
            let now = now_ms();
            if !gate.may_ask(now, forced) {
                continue;
            }
            let existing = limits.entry(id);
            if !forced && skip_unforced(id, existing.as_ref(), gate.min_gap_ms, now) {
                continue;
            }
            gate.last.store(now, Ordering::Relaxed);
            let asked = match prov {
                Provider::OpenAiCodex => chatgpt::ask(pi_bin, now).await,
                Provider::Anthropic => claude::ask(pi_bin).await,
            };
            let after = now_ms();
            gate.note(&asked, after);
            let next = gate.quiet_until.load(Ordering::Relaxed);
            let changed = match asked {
                Asked::Got(e) => {
                    let rec = limits.record_since(now, e);
                    if rec != RecordResult::Discarded {
                        let prob = limits.note_problem(id, None);
                        fresh = true;
                        rec == RecordResult::Updated || prob
                    } else {
                        false
                    }
                }
                Asked::NoSignIn => limits.note_problem(id, None),
                Asked::TooMany(_) => {
                    let mins = next.saturating_sub(after).div_ceil(60_000);
                    tracing::info!("usage: {id} said too many requests; asking again in {mins} minutes");
                    limits.note_problem(id, Some(("HTTP 429".into(), next)))
                }
                Asked::Failed(e) => {
                    tracing::info!("usage {id}: {e}");
                    limits.note_problem(id, Some((e.chars().take(120).collect(), next)))
                }
            };
            // Notify clients AFTER state is updated so fetches never read stale data.
            if changed {
                crate::events::changed("limits");
            }
        }
        fresh
    }

    /// The recommended levels last fetched, `provider` → model → level (what a new session starts with when its model
    /// has no level of its own: `model_prefs.rs`).
    pub fn recommended_now(&self) -> std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> {
        let c = lock(&self.recommended);
        std::collections::BTreeMap::from([(chatgpt::PROVIDER.to_owned(), c.1.clone())])
    }
}

/// How often the server asks by itself, whether or not a page is open (on the clock: :00, :05, …).
pub const EVERY_MS: u64 = 5 * 60_000;
/// After a known reset, the numbers are asked this much later (the provider has moved on by then).
const AFTER_RESET_MS: u64 = 20_000;

enum WatchTarget {
    Reset {
        active: Option<(u64, Vec<String>)>,
        inactive: Option<(u64, Vec<String>)>,
    },
    Clock,
}

/// The server's own questions: every five minutes on the clock, and just after any window held (in use or not) is due
/// to reset, targeting every provider/group whose window resets at that timestamp (including simultaneous ties).
pub async fn watch(svc: Arc<crate::services::Services>, pi_bin: String, mut shutdown: tokio::sync::watch::Receiver<bool>) {
    let mut tick = (now_ms() / EVERY_MS + 1) * EVERY_MS;
    // Track active and inactive reset watermarks separately so simultaneous resets at identical timestamps are both served.
    let mut done_active = now_ms();
    let mut done_inactive = now_ms();
    loop {
        if *shutdown.borrow() {
            return;
        }
        let now = now_ms();
        let active = svc.limits.next_reset_providers(done_active);
        let inactive = svc.accounts.next_reset_providers(done_inactive);
        let soonest = match (active, inactive) {
            (Some((ta, pa)), Some((ti, pi))) if ta == ti => Some((ta, Some((ta, pa)), Some((ti, pi)))),
            (Some((ta, pa)), Some((ti, _))) if ta < ti => Some((ta, Some((ta, pa)), None)),
            (Some(_), Some((ti, pi))) => Some((ti, None, Some((ti, pi)))),
            (Some((ta, pa)), None) => Some((ta, Some((ta, pa)), None)),
            (None, Some((ti, pi))) => Some((ti, None, Some((ti, pi)))),
            (None, None) => None,
        };
        let (at, target) = match soonest {
            Some((t, a, i)) if t.saturating_add(AFTER_RESET_MS) < tick => {
                (t.saturating_add(AFTER_RESET_MS), WatchTarget::Reset { active: a, inactive: i })
            }
            _ => (tick, WatchTarget::Clock),
        };
        if at > now {
            let sleep = tokio::time::sleep(std::time::Duration::from_millis((at - now).min(60_000)));
            tokio::select! {
                _ = sleep => continue,
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        return;
                    }
                    continue;
                }
            }
        }
        match target {
            WatchTarget::Reset { active, inactive } => {
                if let Some((reset_at, providers)) = active {
                    done_active = reset_at;
                    if svc.usage.enabled() {
                        for provider in providers {
                            svc.usage.poll(&pi_bin, &svc.limits, true, Some(&provider)).await;
                        }
                    }
                }
                if let Some((reset_at, providers)) = inactive {
                    done_inactive = reset_at;
                    if svc.usage.enabled() {
                        for provider in providers {
                            svc.accounts.poll_others(&pi_bin, &svc.usage, Some(&provider)).await;
                        }
                    }
                }
            }
            WatchTarget::Clock => {
                tick = (now / EVERY_MS + 1) * EVERY_MS;
                if svc.usage.enabled() {
                    svc.usage.poll(&pi_bin, &svc.limits, false, None).await;
                    svc.accounts.poll_others(&pi_bin, &svc.usage, None).await;
                }
            }
        }
    }
}

/// POST: ask now if allowed (the page does this when it opens or when the user explicitly refreshes). Answers with
/// the store, whatever happened.
pub async fn refresh(State(app): State<Arc<AppState>>) -> Json<serde_json::Value> {
    app.services.usage.poll(&app.pi_bin, &app.services.limits, false, None).await;
    if app.services.usage.enabled() {
        app.services.accounts.poll_others(&app.pi_bin, &app.services.usage, None).await;
    }
    let svc = app.services.clone();
    let view = tokio::task::spawn_blocking(move || svc.accounts.limits_view(&svc.limits, now_ms()))
        .await
        .unwrap_or_else(|_| app.services.limits.view(now_ms()));
    Json(view)
}

/// GET: the reasoning level each model's provider recommends, where the provider says (ChatGPT does; others do not,
/// and nothing is made up for them). Asked at most once an hour, coalesced across concurrent callers, with a 5-minute
/// negative cache on errors.
pub async fn recommended(State(app): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let u = &app.services.usage;
    let now = now_ms();
    {
        let c = lock(&u.recommended);
        if now < c.0 {
            return Json(serde_json::json!({ (chatgpt::PROVIDER): c.1 }));
        }
    }
    let _one = u.recommended_busy.lock().await;
    let now = now_ms();
    {
        let c = lock(&u.recommended);
        if now < c.0 {
            return Json(serde_json::json!({ (chatgpt::PROVIDER): c.1 }));
        }
    }
    match chatgpt::recommended(&app.pi_bin).await {
        Ok(m) => {
            *lock(&u.recommended) = (now.saturating_add(3_600_000), m.clone());
            Json(serde_json::json!({ (chatgpt::PROVIDER): m }))
        }
        Err(e) => {
            tracing::debug!("recommended levels: {e}");
            let mut c = lock(&u.recommended);
            c.0 = now.saturating_add(RECOMMENDED_ERR_TTL_MS);
            Json(serde_json::json!({ (chatgpt::PROVIDER): c.1 }))
        }
    }
}

#[derive(serde::Deserialize)]
pub struct SetPoll {
    enabled: bool,
}

pub async fn get_poll(State(app): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "enabled": app.services.usage.enabled() }))
}

pub async fn set_poll(State(app): State<Arc<AppState>>, Json(req): Json<SetPoll>) -> Response {
    let svc = app.services.clone();
    match tokio::task::spawn_blocking(move || svc.usage.on.set(req.enabled)).await {
        Ok(Ok(())) => Json(serde_json::json!({ "enabled": req.enabled })).into_response(),
        Ok(Err(_)) => fail(StatusCode::INTERNAL_SERVER_ERROR, "could not save the setting"),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::Window;

    #[test]
    fn asks_at_most_once_a_minute_and_backs_off_after_failures() {
        let u = Gate::default();
        let t = 10_000_000;
        assert!(u.may_ask(t, false));
        u.last.store(t, Ordering::Relaxed);
        // opening and closing the limits over and over: nothing goes out for a minute
        for dt in [1_000, 10_000, 30_000, 59_000] {
            assert!(!u.may_ask(t + dt, false), "{dt}");
        }
        assert!(u.may_ask(t + 60_000, false));
        // a usage-limit error may ask sooner, but not in a burst
        assert!(!u.may_ask(t + 10_000, true));
        assert!(u.may_ask(t + 15_000, true));
        // failures: 1, 2, 4 … minutes, at most 30
        assert_eq!([1, 2, 3, 4, 5, 6, 9].map(backoff), [60_000, 120_000, 240_000, 480_000, 960_000, 1_800_000, 1_800_000]);
        u.note(&Asked::Failed("x".into()), t);
        assert!(!u.may_ask(t + 59_000, true));
        // TooMany without Retry-After backs off from 15 min (n=2 here -> 30 min)
        u.note(&Asked::TooMany(None), t);
        assert!(!u.may_ask(t + 29 * 60_000, false));
        assert!(u.may_ask(t + 30 * 60_000, false));
        // reset_gap clears last without wiping quiet_until
        u.reset_gap();
        assert!(!u.may_ask(t + 29 * 60_000, true), "429 backoff must survive account switch");
        // TooMany with Retry-After respects it (clamped to [1m, 60m]), never shortening an existing longer quiet window
        let u2 = Gate::default();
        u2.note(&Asked::TooMany(Some(120_000)), t);
        assert!(!u2.may_ask(t + 119_000, false));
        assert!(u2.may_ask(t + 120_000, false));
        // a good answer clears it
        u2.note(&Asked::NoSignIn, t);
        assert!(u2.may_ask(t + 60_000, false));
        assert_eq!(parse_retry_after("90"), Some(90_000));
        assert_eq!(parse_retry_after("0"), None);
        assert_eq!(parse_retry_after("%header{retry-after}"), None);
    }

    #[test]
    fn claude_is_passive_first_until_missing_or_window_resets() {
        let now = 20_000_000;
        let entry = Entry {
            provider: claude::PROVIDER.into(),
            plan: None,
            at: now - 3 * 3_600_000, // even hours old: still valid until reset_at passes
            limit_reached: false,
            windows: vec![Window { minutes: 300, used: 20.0, reset_at: Some(now + 60_000) }],
            resets: None,
            reset_kinds: vec![],
        };
        assert!(skip_unforced(claude::PROVIDER, Some(&entry), MIN_GAP_CLAUDE_MS, now));
        // Once a window passes reset_at, direct polling is allowed again.
        assert!(!skip_unforced(claude::PROVIDER, Some(&entry), MIN_GAP_CLAUDE_MS, now + 60_000));
        // Missing or empty windows allow polling.
        assert!(!skip_unforced(claude::PROVIDER, None, MIN_GAP_CLAUDE_MS, now));
        let empty = Entry { windows: vec![], ..entry.clone() };
        assert!(!skip_unforced(claude::PROVIDER, Some(&empty), MIN_GAP_CLAUDE_MS, now));
        // ChatGPT still polls once min_gap_ms passes.
        assert!(!skip_unforced(chatgpt::PROVIDER, Some(&entry), MIN_GAP_MS, now));
        let recent = Entry { at: now - 10_000, ..entry };
        assert!(skip_unforced(chatgpt::PROVIDER, Some(&recent), MIN_GAP_MS, now));
    }
}
