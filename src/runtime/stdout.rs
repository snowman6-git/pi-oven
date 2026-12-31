//! Reading `pi --mode rpc` stdout JSONL records, updating runtime state & replay buffer,
//! and dispatching recovery / retry flows.

use std::sync::{atomic::Ordering, Arc};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::ChildStdout,
};

use super::Runtime;
use crate::{
    protocol::{parse_event, slim_update, PiEvent},
    retry::Event,
    util::{lock, now_ms},
};

struct LimitHit {
    error: String,
    provider: Option<String>,
    sure: crate::resume::Limit,
    failed_model: Option<(String, String)>,
}

pub(crate) async fn run(rt: Arc<Runtime>, stdout: ChildStdout) {
    let mut rd = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        if buf.capacity() > 1 << 20 {
            buf = Vec::new();
        }
        buf.clear();
        match rd.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                while matches!(buf.last(), Some(b'\n' | b'\r')) {
                    buf.pop();
                }
                if buf.is_empty() {
                    continue;
                }
                let text = String::from_utf8_lossy(&buf);
                handle_line(&rt, &text);
            }
        }
    }
    lock(&rt.long).take();
}

fn handle_line(rt: &Arc<Runtime>, text: &str) {
    let line: Arc<str> = match slim_update(text) {
        Some(slim) => Arc::from(slim),
        None => Arc::from(text),
    };
    let ev = parse_event(&line);
    let mut retry_event: Option<Event> = None;
    let mut held_error: Option<String> = None;
    let mut limit_hit: Option<LimitHit> = None;

    match ev {
        PiEvent::ExtUi => {
            if line.contains(r#""method":"notify""#) {
                if let Some(offer) = crate::update::from_notify(&line) {
                    rt.services.updates.offered(offer, now_ms());
                    let _ = rt.events.send(Arc::from(r#"{"type":"oven_update"}"#));
                    return;
                }
            }
            if line.contains(r#""method":"select""#) {
                if let Some((ask, offer)) = crate::update::from_prompt(&line) {
                    rt.services.updates.offered(offer, now_ms());
                    let answer = serde_json::json!({ "type": "extension_ui_response", "id": ask, "cancelled": true });
                    let _ = rt.stdin_tx.try_send(answer.to_string());
                    let _ = rt.events.send(Arc::from(r#"{"type":"oven_update"}"#));
                    return;
                }
            }
            if let Some(t) = crate::logs::trace_of(&line) {
                lock(&rt.replies).request = Some(t);
                return;
            }
            if let Some(e) = crate::limits::read(&line) {
                rt.services.limits.record_reply(e);
            }
        }
        PiEvent::MessageStart => {
            rt.abort_next_retry.store(false, Ordering::Relaxed);
        }
        PiEvent::AutoRetryStart => {
            if rt.abort_next_retry.swap(false, Ordering::Relaxed) {
                rt.cancel_retry("limit");
                return;
            }
        }
        PiEvent::StateResponse(resp) => {
            if let Some(f) = resp.session_file {
                *lock(&rt.session_file) = Some(f);
            }
            if resp.command == "set_model" {
                rt.model_answered(resp.id.as_deref(), resp.success);
            } else if let Some((p, m)) = resp.model {
                *lock(&rt.reply_provider) = Some(p.clone());
                *lock(&rt.last_model) = Some((p.clone(), m.clone()));
                if resp.command == "cycle_model" {
                    rt.limit_found_at.store(0, Ordering::SeqCst);
                    rt.bump_run_gen();
                    rt.services.prefs.chosen(&p, &m);
                }
                rt.clear_mismatched_wait(&p);
            }
        }
        PiEvent::CompactionStart => {
            rt.compacting.send_replace(true);
        }
        PiEvent::CompactionEnd => {
            rt.compacting.send_replace(false);
            rt.flush_after_compaction();
        }
        PiEvent::QueueUpdate { waiting } => {
            rt.queued.store(waiting, Ordering::Relaxed);
        }
        PiEvent::AgentStart => {
            rt.idle.store(false, Ordering::Relaxed);
            rt.limit_found_at.store(0, Ordering::SeqCst);
            rt.bump_run_gen();
            lock(&rt.rest).clock.started();
            rt.resume_on_start();
            retry_event = Some(Event::Started);
        }
        PiEvent::AgentSettled => {
            rt.idle.store(true, Ordering::Relaxed);
            {
                let mut rest = lock(&rt.rest);
                let now = now_ms();
                rest.clock.settled(now);
                rest.ran = true;
                rest.settled_at = now;
            }
            rt.resume_on_settled();
            retry_event = Some(Event::Settled);
        }
        PiEvent::AutoRetryEnd { success, final_error } => {
            if !success {
                let err = final_error.unwrap_or_default();
                if err != crate::retry::CANCELLED {
                    let prov = rt.current_provider();
                    // Plan/usage limit errors NEVER enter 100h mode, even when Zero-Waste is OFF.
                    if crate::resume::is_usage_limit(&err)
                        || (crate::resume::always_plan(prov.as_deref()) && crate::resume::maybe_plan_limit(&err))
                    {
                        // Handled by Baton Touch / Zero-Waste below.
                    } else if crate::resume::maybe_plan_limit(&err) {
                        // Could be a plan limit or a short rate limit: wait for limit check before deciding 100h.
                        held_error = Some(err.clone());
                    } else {
                        retry_event = Some(Event::Failed(err.clone()));
                    }
                    if let Some(kind) = crate::resume::classify_error(&err, prov.as_deref()) {
                        let last_m = lock(&rt.last_model).clone();
                        limit_hit = Some(LimitHit { error: err, provider: prov, sure: kind, failed_model: last_m });
                    }
                }
            }
        }
        PiEvent::AssistantEnd(end) => {
            let now = now_ms();
            if let Some(p) = &end.reply.provider {
                *lock(&rt.reply_provider) = Some(p.clone());
            }
            if lock(&rt.replies).record(&rt.info.id, &end.reply, now) {
                tracing::warn!(
                    runtime = %rt.info.id,
                    "prompt cache broke: {} read from the cache, {} written again",
                    end.reply.read,
                    end.reply.write
                );
            }
            let is_err = end.reply.stop.as_deref() == Some("error");
            rt.last_failed.store(is_err, Ordering::Relaxed);
            match end.reply.stop.as_deref() {
                Some("error") => rt.reply_failed(now, end.reply.error.as_deref()),
                Some("aborted") => {}
                _ => lock(&rt.fails).clear(),
            }
            if is_err {
                if let Some(err) = &end.reply.error {
                    let prov = end.reply.provider.clone().or_else(|| rt.current_provider());
                    if let Some(kind) = crate::resume::classify_error(err, prov.as_deref()) {
                        limit_hit = Some(LimitHit {
                            error: err.clone(),
                            provider: prov,
                            sure: kind,
                            failed_model: end.model_pair.clone(),
                        });
                    }
                }
            }
            if let Some(m) = end.model_pair.filter(|_| limit_hit.is_none() && !is_err) {
                *lock(&rt.last_model) = Some(m);
                rt.limit_found_at.store(0, Ordering::SeqCst);
            }
        }
        PiEvent::Other => {}
    }

    let is_failed_event = matches!(retry_event, Some(Event::Failed(_)));
    let deferred_failed = match retry_event {
        Some(e) if !is_failed_event => {
            rt.long_event(e);
            None
        }
        e => e,
    };

    {
        let mut replay = lock(&rt.replay);
        replay.record(&line);
        let _ = rt.events.send(line);
    }

    if let Some(e) = deferred_failed {
        rt.long_event(e);
    }

    // Increment `limit_checks` and spawn `handle_limit_error` BEFORE spawning `settle_held_failure`
    // so `settle_held_failure` can never observe `limit_checks == 0` prematurely.
    let gen = rt.run_gen();
    if let Some(hit) = limit_hit {
        if hit.sure == crate::resume::Limit::Sure || crate::resume::always_plan(hit.provider.as_deref()) {
            rt.abort_next_retry.store(true, Ordering::Relaxed);
        }
        // Deduplicate `message_end` + `auto_retry_end` for the same turn (`gen`).
        if rt.limit_handled_gen.swap(gen, Ordering::SeqCst) != gen {
            rt.limit_checks.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(rt.clone().handle_limit_error(
                hit.error,
                hit.provider,
                hit.sure,
                hit.failed_model,
                gen,
            ));
        }
    }

    if let Some(e) = held_error {
        let rt = rt.clone();
        let since = now_ms();
        tokio::spawn(async move { rt.settle_held_failure(e, since, gen).await });
    }
}
