//! One `pi --mode rpc` child process per runtime. Stdout records are fanned out to every
//! attached WebSocket; commands from any client are serialized onto stdin.

mod baton;
mod recovery;
mod replay;
mod rest;
mod spawn;
mod stdout;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{broadcast, mpsc, watch, RwLock};

use crate::{
    config::Config,
    protocol::response_id,
    retry::Wait,
    services::Services,
    util::{lock, now_ms},
};
use baton::LaterCmd;
use replay::Replay;
use rest::{Rest, SENT_QUIET_MS};

pub use replay::Attached;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpawnRequest {
    pub cwd: PathBuf,
    pub session_path: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub id: String,
    pub cwd: String,
    pub session_path: Option<String>,
    pub pid: Option<u32>,
    pub started_at: u64,
}

struct WantModel {
    provider: String,
    model: String,
    remember: bool,
    level: Option<String>,
}

pub struct Runtime {
    pub info: RuntimeInfo,
    pub(crate) services: Arc<Services>,
    pub(crate) replay: Mutex<Replay>,
    pub events: broadcast::Sender<Arc<str>>,
    pub(crate) stdin_tx: mpsc::Sender<String>,
    pub(crate) shutdown: watch::Sender<bool>,
    /// Set to `true` by the reaper once pi has exited, so `close_and_wait`/`restart`/`close_all` never miss `oven_exit`.
    pub(crate) exited: watch::Sender<bool>,
    pub(crate) stderr_tail: Mutex<VecDeque<String>>,
    /// Where this session is in the 100h mode's schedule.
    pub(crate) long: Mutex<Option<Wait>>,
    /// Waiting for a usage limit to reset ("Zero-Waste").
    pub(crate) resume: Mutex<Option<crate::resume::Pending>>,
    /// Monotonic generation + command channel for `take_over_at` (`Baton::Later`), avoiding stale `Notify` permits.
    pub(crate) later_cmd: watch::Sender<(u64, LaterCmd)>,
    pub(crate) later_seq: AtomicU64,
    /// How many times in a row the continue message ran into the limit again.
    pub(crate) resume_tries: AtomicU32,
    /// When our continue message was last sent (0: never).
    pub(crate) resume_fired_at: AtomicU64,
    /// Plan-limit checks under way (kept alive until Baton Touch + Zero-Waste decision finishes).
    pub(crate) limit_checks: AtomicU32,
    /// When a check last found that a 429 was the plan's limit (0: never).
    pub(crate) limit_found_at: AtomicU64,
    /// Incremented on every `agent_start` and successful model switch to invalidate stale limit checks (starts at 1).
    pub(crate) run_gen: AtomicU64,
    /// The `run_gen` for which `handle_limit_error` was already spawned, preventing duplicate `message_end` + `auto_retry_end` checks.
    pub(crate) limit_handled_gen: AtomicU64,
    /// The reply that just failed met the plan's limit: stop pi's automatic retry as it starts.
    pub(crate) abort_next_retry: AtomicBool,
    /// The provider and model of the last confirmed reply or model switch.
    pub(crate) last_model: Mutex<Option<(String, String)>>,
    /// No run under way.
    pub(crate) idle: AtomicBool,
    /// The bundled extension is loaded: notes can be kept in the session (`/oven-note`).
    pub(crate) notes: bool,
    /// The last assistant reply ended in an error.
    pub(crate) last_failed: AtomicBool,
    /// Zero-Waste / `Baton::Later` is waiting for this provider's plan to reset.
    pub(crate) wait_for: Mutex<Option<String>>,
    pub(crate) pi_bin: String,
    /// The session file pi reported last.
    pub(crate) session_file: Mutex<Option<String>>,
    /// The replies so far, for the log (`logs::Replies`).
    pub(crate) replies: Mutex<crate::logs::Replies>,
    /// pi holds messages to send later (`queue_update`).
    pub(crate) queued: AtomicBool,
    /// When recent failed replies arrived (ms), for runaway loop detection.
    pub(crate) fails: Mutex<VecDeque<u64>>,
    /// The provider of the last reply, failed or not.
    pub(crate) reply_provider: Mutex<Option<String>>,
    /// Pending `set_model` commands keyed by RPC `id` (`None` for id-less commands).
    want_model: Mutex<HashMap<Option<String>, WantModel>>,
    pub(crate) rest: Mutex<Rest>,
    /// pi is compacting: page prompts are queued in `compaction_queue` until compaction ends.
    pub(crate) compacting: watch::Sender<bool>,
    pub(crate) compaction_queue: Mutex<VecDeque<String>>,
    /// Sequence counter for internal RPC ids (`oven-auto-*`, `oven-model-*`).
    asks: AtomicU64,
    /// When a page last handed pi a message (ms).
    pub(crate) page_sent_at: AtomicU64,
}

impl Runtime {
    pub async fn send(&self, line: String) -> bool {
        self.stdin_tx.send(line).await.is_ok()
    }

    pub fn stderr_tail(&self) -> Vec<String> {
        lock(&self.stderr_tail).iter().cloned().collect()
    }

    pub(crate) fn session_file(&self) -> Option<String> {
        lock(&self.session_file).clone()
    }

    /// Subscribe and snapshot under one lock, so no event is missed or seen twice.
    pub fn attach(&self) -> Attached {
        let r = lock(&self.replay);
        let events = self.events.subscribe();
        let replay = r.snapshot_frame();
        Attached {
            events,
            replay,
            run_started_at: r.run_started_at,
            tool_started_at: r.tool_started_at.clone(),
        }
    }

    /// Build an internal `set_model` command with a tracked RPC `id` so responses match unambiguously and are hidden from pages.
    pub(crate) fn make_set_model(&self, provider: &str, model: &str, remember: bool, level: Option<String>) -> String {
        let id = format!("oven-model-{}", self.asks.fetch_add(1, Ordering::Relaxed));
        self.record_want_model(Some(id.clone()), provider, model, remember, level);
        serde_json::json!({ "id": id, "type": "set_model", "provider": provider, "modelId": model }).to_string()
    }

    /// Ask pi to switch to `provider`/`model` and wait for confirmation (`success: true`) before mutating state.
    pub(crate) async fn switch_model(&self, provider: &str, model: &str) -> bool {
        let Some(resp) = self
            .ask(
                serde_json::json!({ "type": "set_model", "provider": provider, "modelId": model }),
                Duration::from_secs(10),
            )
            .await
        else {
            return false;
        };
        if resp["success"] != true {
            return false;
        }
        *lock(&self.last_model) = Some((provider.to_owned(), model.to_owned()));
        *lock(&self.reply_provider) = Some(provider.to_owned());
        self.limit_found_at.store(0, Ordering::SeqCst);
        self.bump_run_gen();
        self.clear_mismatched_wait(provider);
        true
    }

    fn record_want_model(&self, id: Option<String>, provider: &str, model: &str, remember: bool, level: Option<String>) {
        let mut map = lock(&self.want_model);
        if map.len() > 32 {
            map.clear();
        }
        map.insert(id, WantModel { provider: provider.to_owned(), model: model.to_owned(), remember, level });
    }

    /// A page sent `set_model`: wait for pi's `success: true` response before mutating `last_model` or cancelling `wait_for`.
    pub fn model_chosen(&self, id: Option<&str>, provider: &str, model: &str) {
        self.record_want_model(id.map(str::to_owned), provider, model, true, None);
    }

    /// pi answered a `set_model`: only an exact matching switch that succeeded updates state, preferences, and thinking level.
    pub(crate) fn model_answered(&self, id: Option<&str>, ok: bool) {
        let key = id.map(str::to_owned);
        let w = lock(&self.want_model).remove(&key);
        let Some(w) = w else { return };
        if !ok {
            return;
        }
        *lock(&self.last_model) = Some((w.provider.clone(), w.model.clone()));
        *lock(&self.reply_provider) = Some(w.provider.clone());
        self.limit_found_at.store(0, Ordering::SeqCst);
        self.bump_run_gen();
        self.clear_mismatched_wait(&w.provider);
        if w.remember {
            self.services.prefs.chosen(&w.provider, &w.model);
        }
        if let Some(level) = w.level {
            let _ = self.stdin_tx.try_send(serde_json::json!({ "type": "set_thinking_level", "level": level }).to_string());
        }
    }

    /// Nothing is going on in the session itself: no run, nothing queued, no open dialog, no compaction, and nothing
    /// waiting for a limit to send (Zero-Waste, 100h mode, a plan check under way).
    pub(crate) fn session_idle(&self) -> bool {
        self.idle.load(Ordering::Relaxed)
            && now_ms().saturating_sub(self.page_sent_at.load(Ordering::Relaxed)) >= SENT_QUIET_MS
            && !self.queued.load(Ordering::Relaxed)
            && !self.is_compacting()
            && lock(&self.replay).dialogs.is_empty()
            && lock(&self.resume).is_none()
            && lock(&self.long).is_none()
            && self.limit_checks.load(Ordering::SeqCst) == 0
    }

    /// A page is handing pi a message (prompt, steer, follow-up).
    pub fn page_sent(&self) {
        self.page_sent_at.store(now_ms(), Ordering::Relaxed);
    }

    /// A command of ours and pi's answer to it (its `id` is ours, so no page sees it). `None`: no answer in time or lagged.
    pub(crate) async fn ask(&self, mut cmd: serde_json::Value, limit: Duration) -> Option<serde_json::Value> {
        let id = format!("oven-auto-{}", self.asks.fetch_add(1, Ordering::Relaxed));
        cmd["id"] = id.clone().into();
        let mut rx = self.events.subscribe();
        self.stdin_tx.send(cmd.to_string()).await.ok()?;
        tokio::time::timeout(limit, async {
            loop {
                match rx.recv().await {
                    Ok(line) if response_id(&line).as_ref().and_then(|o| o.as_deref()) == Some(id.as_str()) => {
                        return serde_json::from_str(&line).ok();
                    }
                    Ok(_) => {}
                    // If lagged, our response may have been dropped — fail fast instead of hanging until timeout.
                    Err(broadcast::error::RecvError::Lagged(_) | broadcast::error::RecvError::Closed) => return None,
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    pub fn dialog_answered(&self, id: &str) {
        lock(&self.replay).dialogs.retain(|(d, _, _)| d != id);
    }

    pub fn close(&self) {
        let _ = self.shutdown.send(true);
    }

    async fn wait_exited(&self, timeout: Duration) {
        let mut rx = self.exited.subscribe();
        if *rx.borrow() {
            return;
        }
        let _ = tokio::time::timeout(timeout, rx.wait_for(|&done| done)).await;
    }
}

pub struct Manager {
    pub(crate) cfg: Arc<Config>,
    pub(crate) services: Arc<Services>,
    pub(crate) map: RwLock<HashMap<String, Arc<Runtime>>>,
    /// Held for a whole spawn, session delete, or offline rename so two operations never race on the same session file.
    pub(crate) spawning: tokio::sync::Mutex<()>,
}

impl Manager {
    pub fn new(cfg: Arc<Config>, services: Arc<Services>) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            services,
            map: RwLock::new(HashMap::new()),
            spawning: Default::default(),
        })
    }

    pub async fn lock_spawning(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.spawning.lock().await
    }

    pub async fn get(&self, id: &str) -> Option<Arc<Runtime>> {
        self.map.read().await.get(id).cloned()
    }

    /// models.json was changed here: every pi reads it again via `/oven-models`.
    pub async fn models_changed(&self) {
        if !self.services.long.available() {
            return;
        }
        let all: Vec<Arc<Runtime>> = self.map.read().await.values().cloned().collect();
        for rt in all {
            rt.send(crate::retry::MODELS_COMMAND.to_owned()).await;
        }
    }

    pub async fn list(&self) -> Vec<RuntimeInfo> {
        let mut v: Vec<_> = self.map.read().await.values().map(|r| r.info.clone()).collect();
        v.sort_by_key(|i| i.started_at);
        v
    }

    pub async fn close(&self, id: &str) -> bool {
        match self.map.write().await.remove(id) {
            Some(rt) => {
                rt.close();
                true
            }
            None => false,
        }
    }

    /// The runtimes whose session file is `file` (resolved by `resolve_path` off the async workers).
    pub async fn using_file(&self, file: &std::path::Path) -> Vec<String> {
        let entries: Vec<(String, Option<String>, Option<String>)> = self
            .map
            .read()
            .await
            .values()
            .map(|r| (r.info.id.clone(), r.session_file(), r.info.session_path.clone()))
            .collect();
        if entries.is_empty() {
            return Vec::new();
        }
        let target = file.to_path_buf();
        tokio::task::spawn_blocking(move || {
            let same = |p: &str| resolve_path(std::path::Path::new(p)).is_some_and(|p| p == target);
            entries
                .into_iter()
                .filter(|(_, known, initial)| known.as_deref().is_some_and(same) || initial.as_deref().is_some_and(same))
                .map(|(id, _, _)| id)
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    /// Stop a runtime and wait for pi to exit (returns immediately if already exited).
    pub async fn close_and_wait(&self, id: &str) {
        let Some(rt) = self.get(id).await else { return };
        self.close(id).await;
        rt.wait_exited(Duration::from_secs(8)).await;
    }

    pub(crate) fn validate_session_path(&self, raw: &str) -> Result<PathBuf> {
        let file = resolve_path(std::path::Path::new(raw)).context("invalid session path")?;
        let sessions_root = self.cfg.resolved_sessions_dir().canonicalize().context("sessions folder not found")?;
        if !file.starts_with(&sessions_root) || file.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            anyhow::bail!("not a session file");
        }
        if file.exists() && !crate::scope::allows_session(self.cfg.root.as_deref(), &file) {
            anyhow::bail!("session outside the allowed folder");
        }
        Ok(file)
    }

    /// Stop a runtime, wait for pi to exit, and start it again preserving its session file even for newly created sessions.
    /// Validates `session_path` BEFORE stopping the existing runtime so a bad path never kills a running session.
    pub async fn restart(self: &Arc<Self>, id: &str, session_path: Option<String>) -> Result<Arc<Runtime>> {
        let old = self.get(id).await.context("no such runtime")?;
        if let Some(p) = session_path.clone() {
            let mgr = self.clone();
            tokio::task::spawn_blocking(move || mgr.validate_session_path(&p))
                .await
                .context("restart validation worker failed")??;
        }
        let cwd = PathBuf::from(&old.info.cwd);
        self.close(id).await;
        old.wait_exited(Duration::from_secs(8)).await;
        let session_path = session_path.or_else(|| old.session_file()).or_else(|| old.info.session_path.clone());
        self.spawn(SpawnRequest { cwd, session_path, provider: None, model: None, thinking: None }).await
    }

    pub async fn close_all(&self) {
        let all: Vec<_> = self.map.write().await.drain().map(|(_, r)| r).collect();
        let waiters: Vec<_> = all
            .into_iter()
            .map(|rt| async move {
                rt.close();
                rt.wait_exited(Duration::from_secs(4)).await;
            })
            .collect();
        futures_util::future::join_all(waiters).await;
    }
}

/// A path with its links and `..` resolved, also for a file not written yet: a new session's pi names its file at once
/// but writes it only with the first reply, and such a session must still be found (to delete it, for one).
pub fn resolve_path(p: &std::path::Path) -> Option<PathBuf> {
    p.canonicalize().ok().or_else(|| Some(p.parent()?.canonicalize().ok()?.join(p.file_name()?)))
}
