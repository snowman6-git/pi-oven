//! Idle compaction ("rest compaction"), near-limit actions, and ordered prompt queuing during compaction.

use std::{sync::{atomic::Ordering, Arc}, time::Duration};

use super::{resolve_path, Runtime};
use crate::util::{lock, now_ms};

/// A message a page sent this recently counts as work under way, though pi's `agent_start` is not in yet.
pub(crate) const SENT_QUIET_MS: u64 = 30_000;
/// The action for a nearly used plan waits for this much quiet after a run, so it does not cut into a conversation.
const LIMIT_QUIET_MS: u64 = 120_000;
/// When a limit-near action is skipped (too small / busy / no size), wait this long before checking again.
const LIMIT_SKIP_COOLDOWN_MS: u64 = 5 * 60_000;

#[derive(Default)]
pub(crate) struct Rest {
    pub(crate) clock: crate::auto_compact::Clock,
    pub(crate) ran: bool,
    /// When the last run settled (ms).
    pub(crate) settled_at: u64,
    /// Skip near-limit checks until this timestamp after a transient skip (`too_small`, `busy`, `no_size`).
    pub(crate) limit_skip_until: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CompactOutcome {
    Compacted,
    StillRunning,
    SkippedOrFailed,
}

impl Runtime {
    /// Our own compaction (or any pi compaction) is under way: pi refuses a prompt meanwhile.
    pub fn is_compacting(&self) -> bool {
        *self.compacting.borrow()
    }

    /// Queue a page's prompt in FIFO order to be delivered as soon as compaction finishes.
    pub fn queue_after_compaction(self: &Arc<Self>, line: String) {
        let should_flush = {
            let mut q = lock(&self.compaction_queue);
            q.push_back(line);
            !self.is_compacting()
        };
        if should_flush {
            self.flush_after_compaction();
        }
    }

    /// Deliver all prompts queued while compaction was running, preserving order.
    pub(crate) fn flush_after_compaction(self: &Arc<Self>) {
        let items: Vec<String> = {
            let mut q = lock(&self.compaction_queue);
            if q.is_empty() {
                return;
            }
            q.drain(..).collect()
        };
        let rt = self.clone();
        tokio::spawn(async move {
            for line in items {
                if !rt.send(line).await {
                    break;
                }
            }
        });
    }

    /// Keep what the server did on its own in the session, as a line in the conversation (`/oven-note`, never sent to the model).
    async fn note_rest(&self, mut v: serde_json::Value) {
        v["note"] = "rest".into();
        if self.notes {
            let cmd = serde_json::json!({ "type": "prompt", "message": format!("/oven-note {v}") });
            let _ = self.stdin_tx.send(cmd.to_string()).await;
        }
    }

    /// Compact the session if its context is at least the smallest size. `why`: "idle" or "limit".
    /// If `ask(compact)` times out or lags, probes `get_state` so `compacting` can never permanently deadlock `true`.
    async fn compact_now(self: &Arc<Self>, why: &str, cfg: &crate::auto_compact::Settings, left: Option<f64>) -> CompactOutcome {
        let log = |action: &str, extra: serde_json::Value| {
            let mut v = serde_json::json!({ "rt": self.info.id, "why": why, "action": action });
            if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            crate::logs::event("rest", v);
        };
        let stats = self.ask(serde_json::json!({ "type": "get_session_stats" }), Duration::from_secs(30)).await;
        let Some(tokens) = stats.as_ref().and_then(|s| s["data"]["contextUsage"]["tokens"].as_u64()) else {
            log("no_size", serde_json::json!({}));
            return CompactOutcome::SkippedOrFailed;
        };
        if tokens < cfg.min_tokens {
            log("too_small", serde_json::json!({ "tokens": tokens, "min": cfg.min_tokens }));
            return CompactOutcome::SkippedOrFailed;
        }
        // the answer took a moment: somebody may have sent something
        if !self.session_idle() {
            log("busy", serde_json::json!({}));
            return CompactOutcome::SkippedOrFailed;
        }
        // set at once: pi says so with `compaction_start` only a moment later
        self.compacting.send_replace(true);
        log("compact", serde_json::json!({ "tokens": tokens }));
        let done = self
            .ask(
                serde_json::json!({ "type": "compact", "customInstructions": crate::auto_compact::COMPACT_INSTRUCTIONS }),
                Duration::from_secs(900),
            )
            .await;
        match done {
            Some(d) => {
                self.compacting.send_replace(false);
                self.flush_after_compaction();
                if d["success"] == true {
                    let (before, after) = (
                        d["data"]["tokensBefore"].as_u64().unwrap_or(tokens),
                        d["data"]["estimatedTokensAfter"].as_u64(),
                    );
                    log("compacted", serde_json::json!({ "before": before, "after": after, "usage": d["data"]["usage"] }));
                    self.note_rest(serde_json::json!({
                        "reason": why, "action": "compact", "before": before, "after": after, "left": left.map(|l| l.round())
                    }))
                    .await;
                    CompactOutcome::Compacted
                } else {
                    log("failed", serde_json::json!({}));
                    CompactOutcome::SkippedOrFailed
                }
            }
            None => {
                // Probe `get_state` so a lagged/failed `ask` never strands `compacting = true` forever.
                let still_running = self
                    .ask(serde_json::json!({ "type": "get_state" }), Duration::from_secs(5))
                    .await
                    .and_then(|s| s["data"]["isCompacting"].as_bool())
                    .unwrap_or(false);
                if !still_running {
                    self.compacting.send_replace(false);
                    self.flush_after_compaction();
                    log("failed", serde_json::json!({ "timeout": true }));
                    CompactOutcome::SkippedOrFailed
                } else {
                    log("still_compacting", serde_json::json!({}));
                    CompactOutcome::StillRunning
                }
            }
        }
    }

    /// Every few seconds, while pi runs: the compaction while resting, and the action for a plan nearly used.
    pub(crate) async fn rest_watch(self: Arc<Self>) {
        let mut stop = self.shutdown.subscribe();
        let mut was_idle_enabled = self.services.auto.get().idle_enabled;
        loop {
            if *stop.borrow() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                _ = stop.changed() => return,
            }
            if *self.shutdown.borrow() {
                return;
            }
            let cfg = self.services.auto.get();
            let now = now_ms();
            // Toggling `idle_enabled` OFF → ON must start a fresh idle window rather than immediately compacting a
            // session that has been sitting idle for hours.
            if cfg.idle_enabled && !was_idle_enabled {
                let mut rest = lock(&self.rest);
                if rest.clock.counting() && self.idle.load(Ordering::Relaxed) {
                    rest.clock.settled(now);
                }
            }
            was_idle_enabled = cfg.idle_enabled;

            let (quiet, skip_limit) = {
                let rest = lock(&self.rest);
                (rest.ran && now.saturating_sub(rest.settled_at) >= LIMIT_QUIET_MS, now < rest.limit_skip_until)
            };
            if cfg.limit_enabled && quiet && !skip_limit && self.session_idle() {
                self.limit_near(&cfg, now).await;
            }
            if !cfg.idle_enabled || !lock(&self.rest).clock.counting() {
                continue;
            }
            let fire = lock(&self.rest).clock.tick(self.session_idle(), now, cfg.idle_minutes as u64 * 60_000);
            if !fire {
                continue;
            }
            let gen = self.run_gen();
            // files are read only now that the wait is up
            let (cwd, pid) = (self.info.cwd.clone(), self.info.pid.unwrap_or(0));
            let busy = tokio::task::spawn_blocking(move || crate::auto_compact::others_busy(&cwd, pid, now_ms()))
                .await
                .unwrap_or(true);
            let done = !busy && self.compact_now("idle", &cfg, None).await != CompactOutcome::SkippedOrFailed;
            if !done {
                // Only re-arm `skipped` if no new run started while we were checking (never overwrite `clock.started()`).
                let mut rest = lock(&self.rest);
                if self.run_gen() == gen && self.idle.load(Ordering::Relaxed) {
                    rest.clock.skipped(now_ms());
                }
            }
        }
    }

    /// Normalized key for `limit_done` so `session_file` and `info.session_path` never disagree on symlink/relative paths.
    fn session_key(&self) -> String {
        let raw = lock(&self.session_file)
            .clone()
            .or_else(|| self.info.session_path.clone());
        match raw {
            Some(p) => resolve_path(std::path::Path::new(&p))
                .map(|r| r.to_string_lossy().into_owned())
                .unwrap_or(p),
            None => self.info.id.clone(),
        }
    }

    /// The plan this session runs on has little left: do the chosen thing, once for the window.
    async fn limit_near(self: &Arc<Self>, cfg: &crate::auto_compact::Settings, now: u64) {
        let Some(provider) = self.current_provider() else { return };
        let Some(entry) = self.services.limits.entry(&provider) else { return };
        let key = self.session_key();
        let near = crate::auto_compact::near_limit(&entry, now, cfg.limit_percent, &self.services.auto.limit_done(&key));
        let Some(near) = near.filter(|_| self.services.limits.blocked(&provider, now).is_none()) else { return };

        // Check background tasks & async subagents for BOTH compact and prompt actions.
        let (cwd, pid) = (self.info.cwd.clone(), self.info.pid.unwrap_or(0));
        let others = tokio::task::spawn_blocking(move || crate::auto_compact::others_busy(&cwd, pid, now_ms()))
            .await
            .unwrap_or(true);
        if others || !self.session_idle() {
            lock(&self.rest).limit_skip_until = now_ms() + LIMIT_SKIP_COOLDOWN_MS;
            return;
        }

        if cfg.limit_action == "compact" {
            if self.compact_now("limit", cfg, Some(near.left)).await != CompactOutcome::SkippedOrFailed {
                self.services.auto.mark_limit_done(&key, (near.provider.clone(), near.minutes, near.reset_at));
                crate::logs::event(
                    "rest",
                    serde_json::json!({ "rt": self.info.id, "why": "limit", "action": cfg.limit_action, "provider": near.provider, "window": near.minutes, "left": near.left }),
                );
            } else {
                lock(&self.rest).limit_skip_until = now_ms() + LIMIT_SKIP_COOLDOWN_MS;
            }
            return;
        }

        self.services.auto.mark_limit_done(&key, (near.provider.clone(), near.minutes, near.reset_at));
        crate::logs::event(
            "rest",
            serde_json::json!({ "rt": self.info.id, "why": "limit", "action": cfg.limit_action, "provider": near.provider, "window": near.minutes, "left": near.left }),
        );
        self.note_rest(serde_json::json!({ "reason": "limit", "action": cfg.limit_action, "left": near.left.round() })).await;
        // straight to pi: the hold for a used-up plan is the page's path, and this plan is not used up
        let _ = self
            .stdin_tx
            .send(serde_json::json!({ "type": "prompt", "message": cfg.limit_prompt }).to_string())
            .await;
    }
}
