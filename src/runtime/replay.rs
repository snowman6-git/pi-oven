//! Replay buffer so late-joining or reconnecting WebSocket clients catch up cleanly with an in-flight run,
//! active compaction, extension status/widgets, and unanswered dialogs.

use std::{collections::HashMap, sync::Arc};
use tokio::sync::broadcast;

use crate::{
    protocol::{is_response, top_level_str},
    util::now_ms,
};

const P_COMPACTION_START: &str = r#"{"type":"compaction_start""#;
const P_COMPACTION_END: &str = r#"{"type":"compaction_end""#;
const P_AGENT_START: &str = r#"{"type":"agent_start""#;
const P_AGENT_SETTLED: &str = r#"{"type":"agent_settled""#;
const P_TOOL_START: &str = r#"{"type":"tool_execution_start""#;
const P_TOOL_UPDATE: &str = r#"{"type":"tool_execution_update""#;
const P_TOOL_END: &str = r#"{"type":"tool_execution_end""#;
const P_QUEUE_UPDATE: &str = r#"{"type":"queue_update""#;
const P_RETRY_START: &str = r#"{"type":"auto_retry_start""#;
const P_RETRY_END: &str = r#"{"type":"auto_retry_end""#;
const P_MESSAGE_END: &str = r#"{"type":"message_end""#;
const P_EXT_UI: &str = r#"{"type":"extension_ui_request""#;

fn tool_call_id(line: &str) -> Option<String> {
    top_level_str(line, "toolCallId").map(std::borrow::Cow::into_owned)
}

/// What a late joiner needs to catch up with a run or idle compaction that is already in flight.
#[derive(Default)]
pub(crate) struct Replay {
    active: bool,
    /// When the active run started (ms since epoch), so reconnecting or opening in another tab keeps the real elapsed time.
    pub(crate) run_started_at: Option<u64>,
    /// Start timestamp (ms since epoch) per currently running tool call id.
    pub(crate) tool_started_at: HashMap<String, u64>,
    /// In-flight compaction frame (`compaction_start`), tracked even while idle (manual or rest compaction).
    pub(crate) compacting: Option<Arc<str>>,
    pub(crate) run: Vec<Arc<str>>,
    /// Where in `run` each running tool's latest output update sits: an update carries the whole output so
    /// far, so only the newest one is worth keeping.
    pub(crate) tool_updates: HashMap<String, usize>,
    /// Latest setStatus / setWidget per key, so a reload keeps extension state.
    pub(crate) ui: HashMap<String, Arc<str>>,
    /// Dialogs nobody has answered yet: `(id, raw_frame, opened_during_active_run)`.
    pub(crate) dialogs: Vec<(String, Arc<str>, bool)>,
}

pub struct Attached {
    pub events: broadcast::Receiver<Arc<str>>,
    pub replay: Option<String>,
    pub run_started_at: Option<u64>,
    pub tool_started_at: HashMap<String, u64>,
}

impl Replay {
    /// A late joiner loads the history (every finished message, tool results included) and then this: only what the
    /// history cannot show yet. A run can go on for hours: keeping all of it made a 12-hour run's replay 16 MB, which a
    /// phone could not take in before the socket gave up, so it reconnected and was sent it again, for ever.
    pub(crate) fn record(&mut self, line: &Arc<str>) {
        if line.starts_with(P_COMPACTION_START) {
            self.compacting = Some(line.clone());
        } else if line.starts_with(P_COMPACTION_END) {
            self.compacting = None;
        }
        if line.starts_with(P_AGENT_START) {
            self.active = true;
            self.clear_run();
            self.run_started_at = Some(now_ms());
        }
        if self.active {
            if line.starts_with(P_TOOL_START) {
                if let Some(id) = tool_call_id(line) {
                    self.tool_started_at.insert(id, now_ms());
                }
                self.run.push(line.clone());
            } else if line.starts_with(P_TOOL_UPDATE) {
                match tool_call_id(line) {
                    Some(id) => match self.tool_updates.get(&id) {
                        Some(&i) => self.run[i] = line.clone(),
                        None => {
                            self.tool_updates.insert(id, self.run.len());
                            self.run.push(line.clone());
                        }
                    },
                    None => self.run.push(line.clone()),
                }
            } else if line.starts_with(P_TOOL_END) {
                // over: its result comes into the history with its message
                if let Some(id) = tool_call_id(line) {
                    self.tool_started_at.remove(&id);
                    let mine = |l: &Arc<str>| {
                        (l.starts_with(P_TOOL_UPDATE) || l.starts_with(P_TOOL_START))
                            && top_level_str(l, "toolCallId").as_deref() == Some(id.as_str())
                    };
                    self.run.retain(|l| !mine(l));
                    self.reindex();
                }
            } else if line.starts_with(P_QUEUE_UPDATE) {
                // only the newest says what is waiting
                self.run.retain(|l| !l.starts_with(P_QUEUE_UPDATE));
                self.run.push(line.clone());
                self.reindex();
            } else if line.starts_with(P_RETRY_END) {
                self.run.retain(|l| !l.starts_with(P_RETRY_START));
                self.reindex();
            } else if line.starts_with(P_COMPACTION_START) || line.starts_with(P_COMPACTION_END) {
                // tracked separately in `self.compacting` so idle & active compactions behave identically
            } else if line.starts_with(P_MESSAGE_END) {
                // the message is in the history now: of everything so far, keep only what still goes on
                self.run.retain(|l| {
                    l.starts_with(P_AGENT_START)
                        || l.starts_with(P_QUEUE_UPDATE)
                        || l.starts_with(P_RETRY_START)
                        || l.starts_with(P_TOOL_START)
                        || l.starts_with(P_TOOL_UPDATE)
                });
                self.reindex();
            } else if !line.starts_with(P_EXT_UI) && !is_response(line) {
                // (answers belong to the page that asked: a history answer is megabytes, and no late joiner needs it)
                self.run.push(line.clone());
            }
            if line.starts_with(P_AGENT_SETTLED) {
                self.active = false;
                self.clear_run();
                // Any dialog opened during an aborted/settled run is stale; idle command dialogs remain.
                self.dialogs.retain(|(_, _, from_run)| !*from_run);
            }
        }
        if line.starts_with(P_EXT_UI) {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return };
            let id = v["id"].as_str().unwrap_or_default().to_owned();
            match v["method"].as_str() {
                Some("setStatus") => self.keep(format!("s:{}", v["statusKey"].as_str().unwrap_or_default()), v["statusText"].is_null(), line),
                Some("setWidget") => self.keep(format!("w:{}", v["widgetKey"].as_str().unwrap_or_default()), v["widgetLines"].is_null(), line),
                Some("select" | "confirm" | "input" | "editor") => self.dialogs.push((id, line.clone(), self.active)),
                _ => {}
            }
        }
    }

    pub(crate) fn snapshot_frame(&self) -> Option<String> {
        let parts: Vec<&str> = self
            .ui
            .values()
            .map(|l| &**l)
            .chain(self.dialogs.iter().map(|(_, l, _)| &**l))
            .chain(self.compacting.iter().map(|l| &**l))
            .chain(self.run.iter().map(|l| &**l))
            .collect();
        (!parts.is_empty()).then(|| format!(r#"{{"type":"oven_replay","events":[{}]}}"#, parts.join(",")))
    }

    fn clear_run(&mut self) {
        self.run.clear();
        self.tool_updates.clear();
        self.run_started_at = None;
        self.tool_started_at.clear();
    }

    fn reindex(&mut self) {
        self.tool_updates.clear();
        for (i, l) in self.run.iter().enumerate() {
            if l.starts_with(P_TOOL_UPDATE) {
                if let Some(id) = tool_call_id(l) {
                    self.tool_updates.insert(id, i);
                }
            }
        }
    }

    fn keep(&mut self, key: String, cleared: bool, line: &Arc<str>) {
        if cleared {
            self.ui.remove(&key);
        } else {
            self.ui.insert(key, line.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(r: &mut Replay, lines: &[&str]) {
        for l in lines {
            r.record(&Arc::from(*l));
        }
    }

    #[test]
    fn a_long_run_keeps_only_what_a_late_joiner_needs() {
        let mut r = Replay::default();
        feed(
            &mut r,
            &[
                r#"{"type":"agent_start"}"#,
                r#"{"type":"message_start","message":{"role":"assistant"}}"#,
                r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"a"}}"#,
                r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"b"}}"#,
                r#"{"type":"message_end","message":{"role":"assistant"}}"#,
                r#"{"type":"tool_execution_start","toolCallId":"t1"}"#,
                r#"{"type":"tool_execution_update","toolCallId":"t1","partialResult":"1"}"#,
                r#"{"type":"tool_execution_start","toolCallId":"t2"}"#,
                r#"{"type":"tool_execution_update","toolCallId":"t1","partialResult":"12"}"#,
                r#"{"type":"tool_execution_update","toolCallId":"t2","partialResult":"x"}"#,
                r#"{"type":"tool_execution_update","toolCallId":"t1","partialResult":"123"}"#,
            ],
        );
        let kinds: Vec<String> = r.run.iter().map(|l| l.chars().take(60).collect()).collect();
        assert!(!kinds.iter().any(|l| l.contains("message_update")), "finished message's pieces dropped: {kinds:?}");
        let t1: Vec<_> = r.run.iter().filter(|l| l.contains(r#""toolCallId":"t1","partialResult""#)).collect();
        assert_eq!(t1.len(), 1);
        assert!(t1[0].contains(r#""123""#), "the newest output stays");
        assert_eq!(r.run.iter().filter(|l| l.contains(r#""t2","partialResult""#)).count(), 1);

        feed(&mut r, &[r#"{"type":"tool_execution_end","toolCallId":"t1"}"#, r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"c"}}"#]);
        assert!(!r.run.iter().any(|l| l.contains(r#""t1""#)), "an ended tool goes entirely (its result is in the history)");
        assert!(r.run.iter().any(|l| l.contains(r#""t2","partialResult""#)), "a running one's stays");
        assert!(r.run.iter().any(|l| l.contains(r#""delta":"c""#)), "the message still streaming is kept");
        assert_eq!(r.tool_updates.get("t2").map(|&i| r.run[i].contains("t2")), Some(true), "index follows the removals");

        feed(&mut r, &[r#"{"type":"agent_settled"}"#]);
        assert!(r.run.is_empty() && r.tool_updates.is_empty());
    }

    #[test]
    fn tracks_idle_compaction_and_prunes_stale_run_dialogs() {
        let mut r = Replay::default();
        feed(&mut r, &[r#"{"type":"compaction_start","reason":"manual"}"#]);
        assert!(r.snapshot_frame().unwrap().contains("compaction_start"));
        feed(&mut r, &[r#"{"type":"compaction_end"}"#]);
        assert!(r.snapshot_frame().is_none());

        feed(
            &mut r,
            &[
                r#"{"type":"extension_ui_request","id":"idle-1","method":"confirm","title":"idle"}"#,
                r#"{"type":"agent_start"}"#,
                r#"{"type":"extension_ui_request","id":"run-1","method":"confirm","title":"perm"}"#,
                r#"{"type":"agent_settled"}"#,
            ],
        );
        assert_eq!(r.dialogs.len(), 1);
        assert_eq!(r.dialogs[0].0, "idle-1");
    }

    #[test]
    fn hours_of_a_run_do_not_pile_up() {
        let mut r = Replay::default();
        feed(&mut r, &[r#"{"type":"agent_start"}"#]);
        for i in 0..500 {
            let big = "x".repeat(4000);
            feed(
                &mut r,
                &[
                    r#"{"type":"turn_start"}"#,
                    r#"{"type":"message_start","message":{"role":"assistant"}}"#,
                    &format!(r#"{{"type":"message_end","message":{{"role":"assistant","content":"{big}"}}}}"#),
                    &format!(r#"{{"type":"tool_execution_start","toolCallId":"c{i}"}}"#),
                    &format!(r#"{{"type":"tool_execution_end","toolCallId":"c{i}","result":"{big}"}}"#),
                    &format!(r#"{{"type":"message_end","message":{{"role":"toolResult","content":"{big}"}}}}"#),
                    r#"{"type":"queue_update","steering":[],"followUp":[]}"#,
                ],
            );
        }
        feed(&mut r, &[r#"{"type":"auto_retry_start","attempt":1}"#, r#"{"type":"message_start","message":{"role":"assistant"}}"#, r#"{"type":"message_update","x":1}"#]);
        let kinds: Vec<&str> = r.run.iter().map(|l| l.split('"').nth(3).unwrap_or("")).collect();
        assert_eq!(kinds, ["agent_start", "queue_update", "auto_retry_start", "message_start", "message_update"], "{kinds:?}");
        let bytes: usize = r.run.iter().map(|l| l.len()).sum();
        assert!(bytes < 1000, "{bytes} bytes kept");
        feed(&mut r, &[r#"{"id":"ab-3","type":"response","command":"get_messages","data":{"messages":[]}}"#, r#"{"type":"response","command":"set_model"}"#]);
        assert!(!r.run.iter().any(|l| l.contains("response")), "answers are the asking page's");
        feed(&mut r, &[r#"{"type":"auto_retry_end","success":true}"#]);
        assert!(!r.run.iter().any(|l| l.contains("auto_retry")));
    }
}
