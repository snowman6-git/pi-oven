//! Limit error handling, Baton Touch (same-provider & cross-provider handover), cross-session wake
//! on account switch, return-home, retry cancellation, and runaway failure halt.

use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use super::Runtime;
use crate::{
    accounts::{Baton, Target},
    retry::Event,
    util::{lock, now_ms},
};

/// This many failed replies in a row, each within `HALT_GAP_MS` of the one before, stop the run.
/// pi waits at least 2 s before its own retries, so they never count.
const HALT_FAILS: usize = 6;
const HALT_GAP_MS: u64 = 1_500;
/// Short grace window after a page sends a prompt so automatic clocks never race a human pressing Enter.
const PAGE_QUIET_MS: u64 = 3_000;

/// Control signal sent to `take_over_at` (`Baton::Later`), paired with a monotonic generation token so stale
/// signals or cancelled tasks can never wake or trigger an unexpected global account switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaterCmd {
    Wait,
    ForceNow,
    Cancel,
}

impl Runtime {
    /// Current provider of this session (from last confirmed model, or last reply).
    pub(crate) fn current_provider(&self) -> Option<String> {
        lock(&self.last_model)
            .as_ref()
            .map(|(p, _)| p.clone())
            .or_else(|| lock(&self.reply_provider).clone())
    }

    pub(crate) fn run_gen(&self) -> u64 {
        self.run_gen.load(Ordering::SeqCst)
    }

    pub(crate) fn bump_run_gen(&self) {
        self.run_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn page_is_quiet(&self) -> bool {
        now_ms().saturating_sub(self.page_sent_at.load(Ordering::Relaxed)) >= PAGE_QUIET_MS
    }

    fn next_later_gen(&self) -> u64 {
        let g = self.later_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.later_cmd.send((g, LaterCmd::Wait));
        g
    }

    pub(crate) fn cancel_later(&self) {
        let g = self.later_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.later_cmd.send((g, LaterCmd::Cancel));
    }

    pub(crate) fn clear_mismatched_wait(&self, new_provider: &str) {
        let mismatch = lock(&self.wait_for).as_deref().is_some_and(|w| w != new_provider);
        if mismatch {
            *lock(&self.wait_for) = None;
            self.resume_stop();
        }
    }

    /// Another session or Settings switched `provider`'s account: if this session is sitting in Zero-Waste or
    /// `Baton::Later` waiting on that provider (and the newly active account is not exhausted), cancel any scheduled
    /// `Baton::Later` and wake this session to continue in 4s.
    pub(crate) fn wake_on_account_switch(&self, provider: &str) {
        let now = now_ms();
        // Check exhaustion (100% / limit_reached), NOT 95% headroom.
        if self.services.limits.blocked(provider, now).is_some() {
            return;
        }
        let matches = lock(&self.wait_for).as_deref() == Some(provider);
        if !matches {
            return;
        }
        let (woke, was_later) = {
            let mut g = lock(&self.resume);
            match g.as_mut() {
                Some(p) => {
                    let was_later = p.later_pending;
                    p.later_pending = false;
                    p.at = now + crate::resume::BATON_DELAY_MS;
                    p.known = true;
                    (true, was_later)
                }
                None => (false, false),
            }
        };
        if woke {
            if was_later {
                self.cancel_later();
            }
            *lock(&self.wait_for) = None;
            crate::logs::event(
                "resume",
                serde_json::json!({ "rt": self.info.id, "action": "wake_account_switch", "provider": provider, "cancelledLater": was_later }),
            );
            self.resume_publish(false);
        }
    }

    /// pi gave up on a reply with a 429 that may be the plan's limit. Wait for the checks of that reply (including
    /// Baton Touch + resume decision) to finish (at most 45 s): if one found the plan used up, Zero-Waste has it and
    /// 100h mode stays out (even if Zero-Waste is OFF); otherwise it was a short rate limit after all,
    /// and 100h mode takes it as it takes any failure.
    pub(crate) async fn settle_held_failure(self: Arc<Self>, error: String, since: u64, gen: u64) {
        let give_up = since + 45_000;
        while self.limit_checks.load(Ordering::SeqCst) > 0 && now_ms() < give_up {
            if *self.shutdown.borrow() || self.run_gen() != gen {
                return;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if *self.shutdown.borrow() || self.run_gen() != gen {
            return;
        }
        // A check of this failure's replies found the plan's limit (0 means never).
        let found = self.limit_found_at.load(Ordering::SeqCst);
        if found > 0 && found.saturating_add(10 * 60_000) >= since {
            if self.services.resume.get().enabled {
                self.resume_soon();
            }
            return;
        }
        self.long_event(Event::Failed(error));
    }

    /// Handle a detected plan/rate limit from `message_end` or `auto_retry_end`.
    /// Holds `limit_checks` across the ENTIRE decision (usage poll + Baton Touch + cross-provider + Zero-Waste) so
    /// `settle_held_failure` can never race ahead and overwrite a scheduled wait.
    pub(crate) async fn handle_limit_error(
        self: Arc<Self>,
        error: String,
        provider: Option<String>,
        sure: crate::resume::Limit,
        failed_model: Option<(String, String)>,
        gen: u64,
    ) {
        struct CheckGuard(Arc<Runtime>);
        impl Drop for CheckGuard {
            fn drop(&mut self) {
                self.0.limit_checks.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let _guard = CheckGuard(self.clone());

        let limits = &self.services.limits;
        let usage = &self.services.usage;
        let accounts = &self.services.accounts;

        let fresh = provider.is_some() && usage.poll(&self.pi_bin, limits, true, provider.as_deref()).await;
        if *self.shutdown.borrow() || self.run_gen() != gen {
            return;
        }
        let now = now_ms();
        let confirmed = sure == crate::resume::Limit::Sure
            || provider.as_deref().is_some_and(|p| limits.blocked(p, now).is_some() || limits.used_up(p, now, 95.0));
        let plan = confirmed || crate::resume::always_plan(provider.as_deref());
        if plan {
            self.limit_found_at.store(now, Ordering::SeqCst);
        }
        let hint = crate::resume::minutes_in(&error).map(|m| now + m * 60_000);
        let found = limits.culprit(provider.as_deref(), now, hint);
        crate::logs::event(
            "limit",
            serde_json::json!({
                "rt": self.info.id, "provider": provider, "sure": sure == crate::resume::Limit::Sure, "fresh": fresh,
                "confirmed": confirmed, "plan": plan, "reset": found.map(|f| serde_json::json!({ "at": f.0, "minutes": f.1, "known": f.2 })),
                "limits": provider.as_deref().and_then(|p| limits.entry(p)).map(|e| e.windows), "error": crate::logs::clip(&error),
            }),
        );
        if !plan {
            return;
        }
        if let (Some(p), true) = (provider.as_deref(), confirmed || !fresh) {
            limits.mark_reached(p, now);
        }
        if let (false, Some(p), Some((_, minutes, true))) = (fresh, provider.as_deref(), found) {
            limits.mark_used_up(p, minutes);
        }

        let zero_waste = self.services.resume.get().enabled;

        // Baton Touch still attempts an immediate swap even when Zero-Waste is OFF.
        if let Some(p) = provider.as_deref() {
            match accounts.baton_touch(&self.pi_bin, p, found.map(|(t, _, _)| t), limits, usage).await {
                Baton::Swapped { next, was } => {
                    if *self.shutdown.borrow() || self.run_gen() != gen {
                        return;
                    }
                    crate::logs::event("baton", serde_json::json!({ "rt": self.info.id, "result": "swapped", "provider": p }));
                    accounts.announce(Some(&self.info.id), &next);
                    usage.reset_gate(p);
                    let now = now_ms();
                    let needs_poll = match limits.entry(p) {
                        None => true,
                        Some(e) if e.windows.is_empty() => true,
                        Some(e) if e.windows.iter().any(|w| w.reset_at.is_some_and(|t| t <= now)) => true,
                        Some(e) => now.saturating_sub(e.at) > 5 * 60_000,
                    };
                    if needs_poll {
                        let _ = usage.poll(&self.pi_bin, limits, true, Some(p)).await;
                    }
                    self.resume_baton(
                        None,
                        None,
                        false,
                        serde_json::json!({ "provider": next.provider, "email": next.email, "plan": next.plan, "was": was }),
                    )
                    .await;
                    return;
                }
                Baton::Later { next, at, was } => {
                    if *self.shutdown.borrow() || self.run_gen() != gen {
                        return;
                    }
                    if !zero_waste {
                        self.stop_retrying();
                        return;
                    }
                    crate::logs::event("baton", serde_json::json!({ "rt": self.info.id, "result": "later", "provider": p, "at": at }));
                    let to = serde_json::json!({ "provider": next.provider, "email": next.email, "plan": next.plan, "at": at, "was": was });
                    self.stop_retrying();
                    let later_gen = self.next_later_gen();
                    // Track `wait_for = Some(p)` during Baton::Later so a manual switch immediately cancels & wakes!
                    self.resume_baton(Some(at), Some(p), true, to).await;
                    tokio::spawn(self.clone().take_over_at(at, later_gen, next.id, was));
                    return;
                }
                Baton::Handled => {
                    if *self.shutdown.borrow() || self.run_gen() != gen {
                        return;
                    }
                    crate::logs::event("baton", serde_json::json!({ "rt": self.info.id, "result": "handled", "provider": p }));
                    if accounts.swapped_just_now(Some(p)) {
                        self.resume_soon();
                    } else {
                        self.stop_retrying();
                        if zero_waste {
                            *lock(&self.wait_for) = Some(p.to_owned());
                            self.resume_begin(&error, found.map(|(t, m, _)| (t, m)));
                        }
                    }
                    return;
                }
                Baton::No => {
                    if *self.shutdown.borrow() || self.run_gen() != gen {
                        return;
                    }
                    crate::logs::event("baton", serde_json::json!({ "rt": self.info.id, "result": "none", "provider": p }));
                    // Per-session cross-provider fallback: wait for pi to confirm `set_model` before noting or returning home.
                    let svc = self.services.clone();
                    let p_owned = p.to_owned();
                    let (target, go_back) = tokio::task::spawn_blocking(move || {
                        (svc.accounts.cross_target(&p_owned, &svc.limits), svc.accounts.return_home())
                    })
                    .await
                    .unwrap_or((None, false));
                    if let Some(t) = target {
                        if self.switch_model(&t.provider, &t.model).await {
                            let home = failed_model.filter(|(fp, _)| fp == p);
                            let from = home.as_ref().map(|(_, m)| m.clone());
                            self.resume_baton(
                                None,
                                None,
                                false,
                                serde_json::json!({ "provider": t.provider, "model": t.model, "from": p, "was": from }),
                            )
                            .await;
                            if let Some((fp, fm)) = home.filter(|_| go_back) {
                                let reset = found.map(|(t, _, _)| t);
                                tokio::spawn(self.clone().go_home(fp, fm, t, reset));
                            }
                            return;
                        }
                    }
                }
            }
        } else if accounts.swapped_just_now(None) {
            if *self.shutdown.borrow() || self.run_gen() != gen {
                return;
            }
            self.resume_soon();
            return;
        }

        if *self.shutdown.borrow() || self.run_gen() != gen {
            return;
        }
        // Waiting for the reset (or stopping without 100h mode if Zero-Waste is OFF): pi's retries would only hit the limit again.
        self.stop_retrying();
        if !zero_waste {
            return;
        }
        *lock(&self.wait_for) = provider.clone();
        if confirmed || crate::resume::minutes_in(&error).is_some() {
            self.resume_begin(&error, found.map(|(t, m, _)| (t, m)));
        } else {
            // Claude's numbers do not show the plan used up (yet): ask them again in a few minutes
            self.resume_after(crate::resume::RATE_LIMIT_WAIT_MS, false);
        }
    }

    fn stop_retrying(&self) {
        self.cancel_retry("waiting for the limit");
    }

    /// Stop pi's automatic retry. With messages in pi's queue, abort the run too so pi doesn't loop on the queue.
    pub(crate) fn cancel_retry(&self, why: &str) {
        let _ = self.stdin_tx.try_send(r#"{"type":"abort_retry"}"#.to_owned());
        let queued = self.queued.load(Ordering::Relaxed);
        if queued {
            let _ = self.stdin_tx.try_send(r#"{"type":"abort"}"#.to_owned());
        }
        crate::logs::event("retry", serde_json::json!({ "rt": self.info.id, "action": if queued { "abort_run" } else { "abort_retry" }, "why": why }));
    }

    /// Many failed replies back to back faster than pi's own retry backoff: stop the run.
    pub(crate) fn reply_failed(&self, now: u64, error: Option<&str>) {
        let n = {
            let mut f = lock(&self.fails);
            if f.back().is_some_and(|t| now.saturating_sub(*t) > HALT_GAP_MS) {
                f.clear();
            }
            f.push_back(now);
            if f.len() < HALT_FAILS {
                return;
            }
            let n = f.len();
            f.clear();
            n
        };
        let _ = self.stdin_tx.try_send(r#"{"type":"abort_retry"}"#.to_owned());
        let _ = self.stdin_tx.try_send(r#"{"type":"abort"}"#.to_owned());
        tracing::warn!(runtime = %self.info.id, "{n} failed replies back to back: run stopped");
        crate::logs::event("halt", serde_json::json!({ "rt": self.info.id, "fails": n, "error": error.map(crate::logs::clip) }));
        let frame = serde_json::json!({ "type": "oven_halt", "fails": n });
        let _ = self.events.send(Arc::from(frame.to_string()));
    }

    /// Tell the page what Baton Touch did (`oven_baton`), and keep it in the session when the extension is there.
    pub(crate) async fn note(&self, to: serde_json::Value) {
        let mut frame = to.clone();
        frame["type"] = "oven_baton".into();
        frame["noted"] = self.notes.into();
        let _ = self.events.send(Arc::from(frame.to_string()));
        if self.notes {
            let cmd = serde_json::json!({ "type": "prompt", "message": format!("/oven-note {to}") });
            let _ = self.stdin_tx.send(cmd.to_string()).await;
        }
    }

    /// A `Later` hand-over: sole driver for the scheduled switch, strictly gated by `my_gen` so a cancelled or
    /// superseded wait (manual account switch, stop, new turn) can NEVER touch global `auth.json`.
    async fn take_over_at(self: Arc<Self>, mut at: u64, my_gen: u64, id: String, was: Option<String>) {
        let mut stop = self.shutdown.subscribe();
        let mut cmd_rx = self.later_cmd.subscribe();
        let mut forced_now = false;
        let still_active = |this: &Runtime| -> bool {
            !*this.shutdown.borrow()
                && this.later_seq.load(Ordering::SeqCst) == my_gen
                && lock(&this.resume).as_ref().is_some_and(|p| p.later_pending)
        };
        loop {
            if !still_active(&self) {
                return;
            }
            let wait = at.saturating_sub(now_ms());
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(wait)) => {}
                res = cmd_rx.changed() => {
                    if res.is_err() {
                        return;
                    }
                    let (g, cmd) = *cmd_rx.borrow();
                    if g != my_gen || cmd == LaterCmd::Cancel {
                        return;
                    }
                    if cmd == LaterCmd::ForceNow {
                        forced_now = true;
                    }
                }
                _ = stop.changed() => return,
            }
            if !still_active(&self) {
                return;
            }
            if !forced_now {
                // Verify whether the target account actually reset; if not, extend the wait.
                match self.services.accounts.free_at(&self.pi_bin, &id, &self.services.usage).await {
                    Some(t) if t > now_ms() => {
                        if !still_active(&self) {
                            return;
                        }
                        at = t + 5_000;
                        if let Some(p) = lock(&self.resume).as_mut() {
                            p.at = at + crate::resume::BATON_DELAY_MS;
                        }
                        tracing::info!("Baton Touch: the account taking over is not free yet; waiting for its reset");
                        self.resume_publish(false);
                        continue;
                    }
                    _ => {}
                }
            }
            break;
        }
        if !still_active(&self) {
            return;
        }
        if let Some(a) = self.services.accounts.take_over(&self.pi_bin, &id, &self.services.limits).await {
            self.services.accounts.announce(Some(&self.info.id), &a);
            self.services.usage.reset_gate(&a.provider);
            let _ = self.services.usage.poll(&self.pi_bin, &self.services.limits, true, Some(&a.provider)).await;
            self.note(serde_json::json!({ "provider": a.provider, "email": a.email, "plan": a.plan, "was": was })).await;
        }
        if !still_active(&self) {
            return;
        }
        *lock(&self.wait_for) = None;
        let delay = if forced_now { 0 } else { crate::resume::BATON_DELAY_MS };
        if let Some(p) = lock(&self.resume).as_mut() {
            p.later_pending = false;
            p.at = now_ms() + delay;
        }
        self.resume_publish(false);
    }

    /// After a hand-over to another provider's model (`to`): once the plan it came from has reset (not exhausted),
    /// and while the session is still on `to`, go back to `model` of `provider`.
    async fn go_home(self: Arc<Self>, provider: String, model: String, to: Target, reset: Option<u64>) {
        let give_up = now_ms() + 24 * 3_600_000;
        let mut wake = reset
            .or_else(|| self.services.limits.exhausted_until(&provider, now_ms()))
            .unwrap_or(now_ms() + 3_600_000)
            .max(now_ms() + 60_000);
        let mut stop = self.shutdown.subscribe();
        loop {
            if *stop.borrow() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(wake.saturating_sub(now_ms()))) => {}
                _ = stop.changed() => return,
            }
            if *self.shutdown.borrow() || now_ms() > give_up {
                return;
            }
            let svc = self.services.clone();
            let enabled = tokio::task::spawn_blocking(move || svc.accounts.return_home())
                .await
                .unwrap_or(false);
            if !enabled {
                return;
            }
            // the person (or something else) changed the model since: theirs to keep
            let on = lock(&self.last_model).clone();
            if on.as_ref().is_some_and(|(p, m)| *p != to.provider || *m != to.model) {
                return;
            }
            let _ = self.services.usage.poll(&self.pi_bin, &self.services.limits, true, Some(&provider)).await;
            let now = now_ms();
            // Return home once the original provider is no longer exhausted (`>= 100%` / `limit_reached`).
            if let Some(t) = self.services.limits.exhausted_until(&provider, now) {
                wake = t + 30_000;
                continue;
            }
            if self.services.limits.blocked(&provider, now).is_some() {
                wake = now + 5 * 60_000;
                continue;
            }
            if !self.idle.load(Ordering::Relaxed)
                || !self.page_is_quiet()
                || self.is_compacting()
                || lock(&self.resume).is_some()
            {
                wake = now + 60_000;
                continue;
            }
            if self.switch_model(&provider, &model).await {
                self.note(serde_json::json!({ "provider": provider, "model": model, "back": true, "was": to.model })).await;
            }
            return;
        }
    }
}
