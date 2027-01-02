//! Spawning a `pi --mode rpc` child process and wiring its stdio, account-switch listener, and reaper tasks.

use anyhow::{Context, Result};
use std::{
    collections::VecDeque,
    path::PathBuf,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStderr, Command},
    sync::{broadcast, mpsc, watch},
};

use super::{baton::LaterCmd, replay::Replay, stdout, Manager, Runtime, RuntimeInfo, SpawnRequest};
use crate::{
    config::random_hex,
    protocol::exit_frame,
    util::{lock, now_ms},
};

const STDERR_TAIL: usize = 40;
const MAX_STDERR_LINE: usize = 4096;

impl Manager {
    pub async fn spawn(self: &Arc<Self>, req: SpawnRequest) -> Result<Arc<Runtime>> {
        // Only serialize spawns that attach to an existing session file so opening a brand-new folder never
        // queues behind `delete_session`'s `close_and_wait` or another spawn.
        let _one_at_a_time = if req.session_path.is_some() { Some(self.spawning.lock().await) } else { None };
        let resolved_session = if let Some(p) = req.session_path.clone() {
            let mgr = self.clone();
            let file = tokio::task::spawn_blocking(move || mgr.validate_session_path(&p))
                .await
                .context("spawn validation worker failed")??;
            // Opening the same session twice would give two processes writing one file.
            if let Some(id) = self.using_file(&file).await.into_iter().next() {
                if let Some(rt) = self.get(&id).await {
                    return Ok(rt);
                }
            }
            Some(file.to_string_lossy().into_owned())
        } else {
            None
        };

        let raw_cwd = req.cwd;
        let scope_root = self.cfg.root.clone();
        let cwd = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
            let cwd = raw_cwd.canonicalize().with_context(|| format!("folder not found: {}", raw_cwd.display()))?;
            if !cwd.is_dir() {
                anyhow::bail!("not a folder: {}", cwd.display());
            }
            if !crate::scope::allows(scope_root.as_deref(), &cwd) {
                anyhow::bail!("outside the allowed folder: {}", cwd.display());
            }
            Ok(cwd)
        })
        .await
        .context("folder validation worker failed")??;

        let mut cmd = Command::new(&self.cfg.pi_bin);
        cmd.arg("--mode").arg("rpc");
        if let Some(p) = &resolved_session {
            cmd.arg("--session").arg(p);
        }
        let safe_arg = |s: &str, max: usize| !s.is_empty() && s.len() <= max && !s.starts_with('-') && !s.chars().any(char::is_control);
        if let (Some(provider), Some(model)) = (&req.provider, &req.model) {
            if !safe_arg(provider, 100) || !safe_arg(model, 200) {
                anyhow::bail!("invalid provider or model");
            }
            cmd.arg("--provider").arg(provider).arg("--model").arg(model);
        }
        if let Some(t) = &req.thinking {
            if !safe_arg(t, 40) {
                anyhow::bail!("invalid thinking level");
            }
            cmd.arg("--thinking").arg(t);
        }
        for ext in [
            &self.cfg.retry_extension_path,
            &self.cfg.limits_extension_path,
            &self.cfg.compact_extension_path,
            &self.cfg.agents_extension_path,
        ]
        .into_iter()
        .flatten()
        {
            cmd.arg("--extension").arg(ext);
        }
        if let Some(ext) = &self.cfg.extension_path {
            cmd.arg("--extension").arg(ext);
            if let Some(dir) = ext.parent() {
                cmd.env("PI_OVEN_PERMISSION_FILE", dir.join("permission"));
            }
        }
        cmd.env("PI_OVEN_AUTO_COMPACT_FILE", self.services.auto.file());
        cmd.env(crate::agents_md::FILE_VAR, self.services.agents_md.config_file());
        cmd.env(crate::agents_md::PATH_VAR, self.services.agents_md.agents_path());
        if let Some(v) = self.services.lens.for_pi() {
            cmd.env(crate::lens::VAR, v);
        }
        if let Some(v) = self.services.cache_ttl.for_pi() {
            cmd.env(crate::cache_ttl::VAR, v);
        }
        cmd.args(&self.cfg.pi_args)
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("could not start `{}` — is pi installed and on PATH?", self.cfg.pi_bin))?;
        let stdin = child.stdin.take().context("no stdin")?;
        let stdout_pipe = child.stdout.take().context("no stdout")?;
        let stderr = child.stderr.take().context("no stderr")?;

        let (events, _) = broadcast::channel::<Arc<str>>(4096);
        let (stdin_tx, mut stdin_rx) = mpsc::channel::<String>(256);
        let (shutdown, mut shutdown_rx_w) = watch::channel(false);
        let mut shutdown_rx_c = shutdown.subscribe();
        let (exited, _) = watch::channel(false);

        let id = random_hex(6);
        let info = RuntimeInfo {
            id: id.clone(),
            cwd: cwd.to_string_lossy().into_owned(),
            session_path: resolved_session,
            pid: child.id(),
            started_at: now_ms(),
        };
        let rt = Arc::new(Runtime {
            info,
            services: self.services.clone(),
            replay: Mutex::new(Replay::default()),
            events,
            stdin_tx,
            shutdown,
            exited,
            stderr_tail: Mutex::new(VecDeque::new()),
            long: Mutex::new(None),
            session_file: Mutex::new(None),
            resume: Mutex::new(None),
            later_cmd: watch::channel((0, LaterCmd::Wait)).0,
            later_seq: AtomicU64::new(0),
            resume_tries: Default::default(),
            resume_fired_at: Default::default(),
            limit_checks: Default::default(),
            limit_found_at: Default::default(),
            run_gen: AtomicU64::new(1),
            limit_handled_gen: AtomicU64::new(0),
            abort_next_retry: Default::default(),
            last_model: Mutex::new(req.provider.clone().zip(req.model.clone())),
            idle: AtomicBool::new(true),
            notes: self.services.long.available(),
            last_failed: Default::default(),
            wait_for: Mutex::new(None),
            pi_bin: self.cfg.pi_bin.clone(),
            replies: Default::default(),
            queued: Default::default(),
            fails: Default::default(),
            reply_provider: Mutex::new(req.provider.clone()),
            want_model: Default::default(),
            rest: Default::default(),
            compacting: watch::channel(false).0,
            compaction_queue: Default::default(),
            asks: Default::default(),
            page_sent_at: Default::default(),
        });

        // Subscribe shutdown before map insert so a fast close before task poll never leaks background loops.
        let stop_accounts = rt.shutdown.subscribe();

        // Insert into `map` BEFORE spawning the reaper so a fast-exiting child can never remove before insert and leak.
        self.map.write().await.insert(id.clone(), rt.clone());

        // A new session starts on the model last picked here; an existing one stays on its own.
        if req.session_path.is_none() && req.provider.is_none() {
            if let Some((provider, model, level)) = self.services.prefs.for_new_session(&self.services.usage.recommended_now()) {
                let cmd = rt.make_set_model(&provider, &model, false, level);
                let _ = rt.stdin_tx.try_send(cmd);
            }
        }

        // Account changes broadcast to every session AND wake sessions sitting in Zero-Waste or Baton::Later.
        tokio::spawn(watch_account_changes(rt.clone(), self.services.accounts.changes(), stop_accounts));

        // stdout → typed event handling + replay buffer + broadcast.
        tokio::spawn(stdout::run(rt.clone(), stdout_pipe));

        // stderr → tail buffer + diagnostic frames. Bounded line length & buffer capacity, tolerant of non-UTF-8.
        tokio::spawn(read_stderr(rt.clone(), stderr));

        // stdin writer. Dropping stdin asks pi to shut down in an orderly way.
        tokio::spawn(async move {
            let mut stdin = stdin;
            loop {
                tokio::select! {
                    line = stdin_rx.recv() => {
                        let Some(line) = line else { break };
                        if stdin.write_all(line.as_bytes()).await.is_err()
                            || stdin.write_all(b"\n").await.is_err()
                            || stdin.flush().await.is_err()
                        {
                            break;
                        }
                    }
                    _ = shutdown_rx_w.changed() => break,
                }
            }
        });

        // Reaper: wait for exit, or on shutdown give pi a moment before killing it.
        {
            let mgr = self.clone();
            let rt = rt.clone();
            let id = id.clone();
            tokio::spawn(async move {
                let code = tokio::select! {
                    st = child.wait() => st.ok().and_then(|s| s.code()),
                    _ = shutdown_rx_c.changed() => {
                        match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
                            Ok(st) => st.ok().and_then(|s| s.code()),
                            Err(_) => { let _ = child.kill().await; None }
                        }
                    }
                };
                let _ = rt.events.send(Arc::from(exit_frame(code)));
                let _ = rt.exited.send(true);
                mgr.map.write().await.remove(&id);
                rt.compacting.send_replace(false);
                rt.close();
                crate::events::changed("sessions");
                tracing::info!(runtime = %id, ?code, "pi exited");
            });
        }

        tokio::spawn(rt.clone().rest_watch());
        tracing::info!(runtime = %id, pid = ?rt.info.pid, cwd = %rt.info.cwd, "pi started");
        Ok(rt)
    }
}

async fn watch_account_changes(
    rt: Arc<Runtime>,
    mut changes: broadcast::Receiver<Arc<str>>,
    mut stop: watch::Receiver<bool>,
) {
    loop {
        if *stop.borrow() {
            return;
        }
        tokio::select! {
            _ = stop.changed() => return,
            got = changes.recv() => match got {
                Ok(frame) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&frame) {
                        if v["origin"].as_str() != Some(rt.info.id.as_str()) {
                            let _ = rt.events.send(frame.clone());
                            if let Some(p) = v["provider"].as_str() {
                                rt.wake_on_account_switch(p);
                            }
                        }
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            },
        }
    }
}

async fn read_stderr(rt: Arc<Runtime>, stderr: ChildStderr) {
    let mut rd = BufReader::new(stderr);
    let mut buf = Vec::new();
    loop {
        if buf.capacity() > 16 * 1024 {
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
                let raw = String::from_utf8_lossy(&buf);
                let trimmed = raw.trim_end();
                if trimmed.is_empty() {
                    continue;
                }
                let text: String = if trimmed.len() > MAX_STDERR_LINE {
                    trimmed.chars().take(MAX_STDERR_LINE).collect()
                } else {
                    trimmed.to_owned()
                };
                {
                    let mut tail = lock(&rt.stderr_tail);
                    if tail.len() >= STDERR_TAIL {
                        tail.pop_front();
                    }
                    tail.push_back(text.clone());
                }
                let frame = serde_json::json!({ "type": "oven_stderr", "line": text });
                let _ = rt.events.send(Arc::from(frame.to_string()));
            }
        }
    }
}
