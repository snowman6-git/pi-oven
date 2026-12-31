//! Zero-Waste (wait for limit reset + held prompt queue) and 100h retry mode scheduling clocks.

use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

use super::{baton::LaterCmd, Runtime};
use crate::{
    retry::{self, Event, Step},
    util::{lock, now_ms},
};

impl Runtime {
    /// A message the page is about to send would go to a plan that is exhausted (`used >= 100%` or `limit_reached`),
    /// and nothing would take over (Baton Touch to another account with >=5% headroom, or to another provider's model):
    /// what to tell the page instead, or `None` to send it.
    pub async fn limit_hold(&self) -> Option<serde_json::Value> {
        if !self.services.resume.get().enabled {
            return None;
        }
        let provider = self.current_provider()?;
        let now = now_ms();
        let (reset, window) = self.services.limits.blocked(&provider, now)?;
        let svc = self.services.clone();
        let prov = provider.clone();
        let has_takeover = tokio::task::spawn_blocking(move || {
            svc.accounts.other_free(&prov, now) || svc.accounts.cross_target(&prov, &svc.limits).is_some()
        })
        .await
        .unwrap_or(false);
        if has_takeover {
            return None;
        }
        Some(serde_json::json!({ "provider": provider, "inMs": reset.map(|t| t.saturating_sub(now)), "window": window }))
    }

    pub fn resume_view(&self) -> Option<serde_json::Value> {
        let text = self.services.resume.get().text;
        lock(&self.resume).as_ref().map(|p| p.view(now_ms(), &text))
    }

    pub(crate) fn resume_publish(&self, gave_up: bool) {
        let frame = serde_json::json!({ "type": "oven_resume", "state": self.resume_view(), "gaveUp": gave_up });
        let _ = self.events.send(Arc::from(frame.to_string()));
    }

    /// Baton Touch handed over (to another account, or another provider's model): the continue message goes in a few
    /// seconds, not at the reset; `at`: the account taking over is free only then.
    pub(crate) async fn resume_baton(
        self: &Arc<Self>,
        at: Option<u64>,
        wait_provider: Option<&str>,
        later_pending: bool,
        to: serde_json::Value,
    ) {
        let tries = self.resume_tries.load(Ordering::Relaxed) + 1;
        if tries > crate::resume::MAX_TRIES {
            self.resume_tries.store(0, Ordering::Relaxed);
            self.resume_publish(true);
            return;
        }
        *lock(&self.wait_for) = wait_provider.map(str::to_owned);
        let at = at.unwrap_or_else(now_ms) + crate::resume::BATON_DELAY_MS;
        let pending = crate::resume::Pending { at, tries, window: None, known: true, held: vec![], later_pending };
        let begun = self.set_pending(pending);
        self.note(to).await;
        self.resume_publish(false);
        if begun {
            tokio::spawn(self.clone().resume_clock());
        }
    }

    /// A failure Baton Touch already handled: make sure a continue is waiting, so the session does not stop there.
    pub(crate) fn resume_soon(self: &Arc<Self>) {
        if now_ms().saturating_sub(self.resume_fired_at.load(Ordering::Relaxed)) < 30_000 {
            return;
        }
        self.resume_after(crate::resume::BATON_DELAY_MS, true);
    }

    /// Continue in `ms` (once pi has settled, and only if the run failed), unless a wait is already set up.
    pub(crate) fn resume_after(self: &Arc<Self>, ms: u64, known: bool) {
        if lock(&self.resume).is_some() {
            return;
        }
        let tries = self.resume_tries.load(Ordering::Relaxed) + 1;
        if tries > crate::resume::MAX_TRIES {
            self.resume_tries.store(0, Ordering::Relaxed);
            self.resume_publish(true);
            return;
        }
        let at = now_ms() + ms;
        crate::logs::event("resume", serde_json::json!({ "rt": self.info.id, "action": "wait", "at": at, "known": known, "tries": tries }));
        let pending = crate::resume::Pending { at, tries, window: None, known, held: vec![], later_pending: false };
        let begun = self.set_pending(pending);
        self.resume_publish(false);
        if begun {
            tokio::spawn(self.clone().resume_clock());
        }
    }

    /// A run ended on the usage limit: wait for the reset, then send the chosen message.
    pub(crate) fn resume_begin(self: &Arc<Self>, error: &str, culprit: Option<(u64, u32)>) {
        if !self.services.resume.get().enabled {
            return;
        }
        let tries = self.resume_tries.load(Ordering::Relaxed) + 1;
        if tries > crate::resume::MAX_TRIES {
            self.resume_tries.store(0, Ordering::Relaxed);
            self.resume_publish(true);
            return;
        }
        let now = now_ms();
        let fired = self.resume_fired_at.load(Ordering::Relaxed);
        let (at, window, known) = if tries > 1 && fired > 0 && now.saturating_sub(fired) < crate::resume::EARLY_WINDOW_MS {
            (now + crate::resume::EARLY_RETRY_MS, culprit.map(|c| c.1), true)
        } else {
            crate::resume::due(error, culprit, now)
        };
        crate::logs::event("resume", serde_json::json!({ "rt": self.info.id, "action": "wait", "at": at, "window": window, "known": known, "tries": tries }));
        let pending = crate::resume::Pending { at, tries, window, known, held: vec![], later_pending: false };
        let begun = self.set_pending(pending);
        self.resume_publish(false);
        if begun {
            tokio::spawn(self.clone().resume_clock());
        }
    }

    /// Put a wait in place; messages held back by the one before stay with it. Enforces mutual exclusion with 100h mode.
    fn set_pending(&self, mut p: crate::resume::Pending) -> bool {
        self.long_stop();
        let mut g = lock(&self.resume);
        if let Some(old) = g.take() {
            let mut held = old.held;
            held.append(&mut p.held);
            p.held = held;
            *g = Some(p);
            return false;
        }
        *g = Some(p);
        true
    }

    /// A message from the page while the plan it would go to is exhausted (`limit_hold`): Zero-Waste keeps it and sends
    /// it when the limit resets (checking the numbers first), in place of the continue message.
    pub fn hold(self: &Arc<Self>, mut prompt: serde_json::Value, held: &serde_json::Value) -> bool {
        if !self.services.resume.get().enabled {
            return false;
        }
        if let Some(o) = prompt.as_object_mut() {
            o.remove("id");
            o.remove("streamingBehavior");
        }
        let now = now_ms();
        let reset = held["inMs"].as_u64().map(|ms| now + ms);
        let window = held["window"].as_u64().map(|w| w as u32);
        let (at, known) = match reset {
            Some(t) => (t + 10_000, true),
            None => (now + crate::resume::RATE_LIMIT_WAIT_MS, false),
        };
        let provider = held["provider"].as_str().map(str::to_owned);
        *lock(&self.wait_for) = provider.clone();
        let tries = self.resume_tries.load(Ordering::Relaxed).max(1);
        crate::logs::event("hold", serde_json::json!({ "rt": self.info.id, "provider": provider, "resetAt": reset, "window": window }));
        crate::logs::event("resume", serde_json::json!({ "rt": self.info.id, "action": "hold", "at": at, "window": window, "known": known }));
        self.long_stop();
        let begun = {
            let mut g = lock(&self.resume);
            match g.as_mut() {
                Some(p) => {
                    p.held.push(prompt);
                    false
                }
                None => {
                    *g = Some(crate::resume::Pending { at, tries, window, known, held: vec![prompt], later_pending: false });
                    true
                }
            }
        };
        self.resume_publish(false);
        if begun {
            tokio::spawn(self.clone().resume_clock());
        }
        true
    }

    /// pi started a run. Ours takes the wait away before it sends, so a wait still here means the user sent something.
    pub(crate) fn resume_on_start(&self) {
        let taken = {
            let mut g = lock(&self.resume);
            if g.as_ref().is_some_and(|p| p.held.is_empty()) { g.take() } else { None }
        };
        if let Some(p) = taken {
            if p.later_pending {
                self.cancel_later();
            }
            *lock(&self.wait_for) = None;
            self.resume_tries.store(0, Ordering::Relaxed);
            self.resume_publish(false);
        }
    }

    /// A run that ends with nothing waiting got through: the count starts again.
    pub(crate) fn resume_on_settled(&self) {
        if lock(&self.resume).is_none() && !self.last_failed.load(Ordering::Relaxed) {
            self.resume_tries.store(0, Ordering::Relaxed);
        }
    }

    async fn resume_clock(self: Arc<Self>) {
        let mut stop = self.shutdown.subscribe();
        loop {
            if *stop.borrow() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = stop.changed() => return,
            }
            if *self.shutdown.borrow() {
                return;
            }
            // If this pending wait is a short Baton Touch swap (`wait_for` is None and `!later_pending`), let it
            // finish even if Zero-Waste is OFF; only cancel long reset waits when Zero-Waste is toggled OFF.
            let is_reset_wait = lock(&self.wait_for).is_some() || lock(&self.resume).as_ref().is_some_and(|p| p.later_pending);
            if is_reset_wait && !self.services.resume.get().enabled {
                self.resume_stop();
                return;
            }
            let due = {
                let g = lock(&self.resume);
                let Some(p) = g.as_ref() else { return };
                !p.later_pending
                    && now_ms() >= p.at
                    && self.idle.load(Ordering::Relaxed)
                    && self.page_is_quiet()
                    && !self.is_compacting()
            };
            if !due {
                continue;
            }
            // The plan it waited for: ask its numbers now, and if genuinely exhausted (`>= 100%` / `limit_reached`),
            // wait for that reset instead.
            let waited = lock(&self.wait_for).clone();
            if let Some(p) = waited {
                let _ = self.services.usage.poll(&self.pi_bin, &self.services.limits, true, Some(&p)).await;
                if *self.shutdown.borrow() {
                    return;
                }
                if !self.idle.load(Ordering::Relaxed)
                    || !self.page_is_quiet()
                    || self.is_compacting()
                    || lock(&self.wait_for).as_deref() != Some(p.as_str())
                {
                    continue;
                }
                if let Some(t) = self.services.limits.exhausted_until(&p, now_ms()) {
                    if let Some(w) = lock(&self.resume).as_mut() {
                        w.at = t + 15_000;
                        w.known = true;
                    }
                    tracing::info!("Zero-Waste: {p} is still exhausted; waiting for its reset");
                    crate::logs::event("resume", serde_json::json!({ "rt": self.info.id, "action": "still_used_up", "provider": p, "at": t + 15_000 }));
                    self.resume_publish(false);
                    continue;
                }
            }
            if !self.idle.load(Ordering::Relaxed) || !self.page_is_quiet() || self.is_compacting() {
                continue;
            }
            let held = {
                let mut g = lock(&self.resume);
                match g.take() {
                    Some(p) if !p.later_pending => {
                        self.resume_tries.store(p.tries, Ordering::Relaxed);
                        self.resume_fired_at.store(now_ms(), Ordering::Relaxed);
                        p.held
                    }
                    Some(p) => {
                        *g = Some(p);
                        continue;
                    }
                    None => return,
                }
            };
            *lock(&self.wait_for) = None;
            if !held.is_empty() {
                crate::logs::event("resume", serde_json::json!({ "rt": self.info.id, "action": "send_held", "n": held.len() }));
                for (i, mut m) in held.into_iter().enumerate() {
                    if i > 0 {
                        m["streamingBehavior"] = "followUp".into();
                    }
                    let _ = self.stdin_tx.send(m.to_string()).await;
                }
                self.resume_publish(false);
                return;
            }
            let failed = self.last_failed.load(Ordering::Relaxed);
            crate::logs::event("resume", serde_json::json!({ "rt": self.info.id, "action": if failed { "send" } else { "not_needed" } }));
            if failed {
                let text = self.services.resume.get().text;
                let _ = self.stdin_tx.send(serde_json::json!({ "type": "prompt", "message": text }).to_string()).await;
            }
            self.resume_publish(false);
            return;
        }
    }

    pub fn resume_now(&self) {
        *lock(&self.wait_for) = None;
        let wake_later = {
            let mut g = lock(&self.resume);
            if let Some(p) = g.as_mut() {
                p.at = now_ms();
                p.later_pending
            } else {
                false
            }
        };
        if wake_later {
            let g = self.later_seq.load(Ordering::SeqCst);
            let _ = self.later_cmd.send((g, LaterCmd::ForceNow));
        }
    }

    pub fn resume_stop(&self) {
        let Some(p) = lock(&self.resume).take() else { return };
        *lock(&self.wait_for) = None;
        self.resume_tries.store(0, Ordering::Relaxed);
        if p.later_pending {
            self.cancel_later();
        }
        self.resume_publish(false);
        // Messages it held are not lost: the page puts them back in the message box (including images)
        let texts: Vec<&str> = p.held.iter().filter_map(|h| h["message"].as_str()).filter(|s| !s.is_empty()).collect();
        let images: Vec<serde_json::Value> = p
            .held
            .iter()
            .filter_map(|h| h["images"].as_array())
            .flat_map(|a| a.iter().cloned())
            .collect();
        if !texts.is_empty() || !images.is_empty() {
            let mut frame = serde_json::json!({ "type": "oven_unheld", "text": texts.join("\n\n") });
            if !images.is_empty() {
                frame["images"] = serde_json::Value::Array(images);
            }
            let _ = self.events.send(Arc::from(frame.to_string()));
        }
    }

    pub fn long_view(&self) -> Option<serde_json::Value> {
        lock(&self.long).as_ref().map(|w| w.view(now_ms()))
    }

    fn long_publish(&self, gave_up: bool) {
        let frame = serde_json::json!({ "type": "oven_long", "state": self.long_view(), "gaveUp": gave_up });
        let _ = self.events.send(Arc::from(frame.to_string()));
    }

    pub(crate) fn long_event(self: &Arc<Self>, event: Event) {
        // Mutual exclusion: never start 100h mode while Zero-Waste owns this session.
        if matches!(event, Event::Failed(_)) && lock(&self.resume).is_some() {
            return;
        }
        let enabled = self.services.long.enabled();
        let (step, begun) = {
            let mut g = lock(&self.long);
            let idle = g.is_none();
            let step = retry::advance(&mut g, event, enabled, now_ms());
            (step, idle && g.is_some())
        };
        if step != Step::Same {
            let state = self.long_view();
            crate::logs::event("100h", serde_json::json!({ "rt": self.info.id, "gaveUp": step == Step::GaveUp, "state": state }));
            self.long_publish(step == Step::GaveUp);
        }
        if begun {
            tokio::spawn(self.clone().long_clock());
        }
    }

    async fn long_clock(self: Arc<Self>) {
        let mut stop = self.shutdown.subscribe();
        loop {
            if *stop.borrow() {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = stop.changed() => return,
            }
            if *self.shutdown.borrow() {
                return;
            }
            let (ended, due) = {
                let mut g = lock(&self.long);
                let Some(w) = g.as_mut() else { return };
                let waiting = w.next_at.is_some();
                if waiting && !self.services.long.enabled() {
                    *g = None;
                    (true, false)
                } else if self.idle.load(Ordering::Relaxed)
                    && self.page_is_quiet()
                    && !self.is_compacting()
                    && w.next_at.is_some_and(|t| now_ms() >= t)
                {
                    w.next_at = None;
                    (false, true)
                } else {
                    (false, false)
                }
            };
            if due {
                let _ = self.stdin_tx.send(retry::TRY_COMMAND.to_owned()).await;
            }
            if ended || due {
                self.long_publish(false);
            }
            if ended {
                return;
            }
        }
    }

    pub fn long_try_now(&self, now: u64) {
        if let Some(w) = lock(&self.long).as_mut() {
            if w.next_at.is_some() {
                w.next_at = Some(now);
            }
        }
    }

    pub fn long_stop(&self) {
        let had = lock(&self.long).take().is_some();
        if had {
            self.long_publish(false);
        }
    }
}
