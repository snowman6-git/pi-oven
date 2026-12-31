//! Interactive sign-in for adding another account (`pi auth login <provider> --no-browser` inside `script`).

use std::{
    process::Stdio,
    sync::{atomic::Ordering, Arc},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{
    oauth::who_in,
    store::{read_auth, save_store, try_read_store, upsert, PROVIDERS},
    Accounts,
};
use crate::{persist::TempDir, util::now_ms};

const LOGIN_MAX_MS: u64 = 10 * 60_000;
const LOGIN_LINES: usize = 40;
/// Signing in from the page needs `script` (a pseudo terminal); without it the person signs in with pi in a terminal
/// and this list picks the new sign-in up (the account it replaces was saved when the list was shown).
const NO_TERMINAL: &str = "no-terminal";

pub(crate) struct Login {
    pub(crate) gen: u64,
    pub(crate) provider: String,
    pub(crate) lines: Vec<String>,
    /// running | done | failed
    pub(crate) state: &'static str,
    pub(crate) error: Option<String>,
    pub(crate) account: Option<String>,
    pub(crate) stdin: Option<tokio::process::ChildStdin>,
    pub(crate) kill: Option<tokio::sync::oneshot::Sender<()>>,
}

/// `script` running `line` in a pseudo terminal, output unbuffered: util-linux and BSD/macOS take different arguments.
fn script_args(line: &str) -> Result<Vec<String>, String> {
    if cfg!(target_os = "linux") {
        Ok(vec!["-qfec".into(), line.into(), "/dev/null".into()])
    } else if cfg!(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd")) {
        Ok(vec!["-q".into(), "/dev/null".into(), "sh".into(), "-c".into(), line.into()])
    } else {
        Err(NO_TERMINAL.into())
    }
}

pub(crate) fn screen_lines(raw: &str) -> Vec<String> {
    crate::proc::screen_lines(raw, LOGIN_LINES)
}

impl Accounts {
    pub(crate) async fn login_start(self: &Arc<Self>, pi_bin: &str, provider: &str) -> Result<(), String> {
        if !PROVIDERS.contains(&provider) {
            return Err("unknown provider".into());
        }
        if pi_bin.contains('\'') {
            return Err("pi's path cannot hold a quote".into());
        }
        script_args("")?;
        let mut slot = self.login.lock().await;
        if slot.as_ref().is_some_and(|l| l.state == "running") {
            return Err("a sign-in is already under way".into());
        }
        let temp_dir = TempDir::create_private(
            crate::config::cache_dir().join(format!("login-{}-{}", now_ms(), crate::config::random_hex(4))),
        )
        .map_err(|e| e.to_string())?;
        let dir = temp_dir.path().to_path_buf();
        // a wide terminal, so the sign-in address stays on one line
        let line = format!("stty cols 2000 rows 40 2>/dev/null; exec '{pi_bin}' auth login {provider} --no-browser");
        let mut child = tokio::process::Command::new("script")
            .args(script_args(&line)?)
            .env("PI_CODING_AGENT_DIR", &dir)
            .env("TERM", "xterm")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { NO_TERMINAL.to_owned() } else { format!("script: {e}") })?;
        let stdout = child.stdout.take().ok_or("no output")?;
        let (kill_tx, kill_rx) = tokio::sync::oneshot::channel();
        let gen = self.login_seq.fetch_add(1, Ordering::Relaxed) + 1;
        *slot = Some(Login {
            gen,
            provider: provider.to_owned(),
            lines: vec![],
            state: "running",
            error: None,
            account: None,
            stdin: child.stdin.take(),
            kill: Some(kill_tx),
        });
        drop(slot);

        // what it says, for the page
        let shared = self.login.clone();
        tokio::spawn(async move {
            let mut out = stdout;
            let mut buf = [0u8; 4096];
            let mut text = String::new();
            while let Ok(n) = out.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                text.push_str(&String::from_utf8_lossy(&buf[..n]));
                if text.len() > 64 * 1024 {
                    let mut cut = text.len() - 32 * 1024;
                    while cut < text.len() && !text.is_char_boundary(cut) {
                        cut += 1;
                    }
                    text.drain(..cut);
                }
                let lines = screen_lines(&text);
                if let Some(l) = shared.lock().await.as_mut().filter(|l| l.gen == gen) {
                    l.lines = lines;
                }
            }
        });

        // the end: the new sign-in joins the list
        let (me, pi_bin, provider) = (self.clone(), pi_bin.to_owned(), provider.to_owned());
        tokio::spawn(async move {
            let _temp_dir = temp_dir;
            enum Exit {
                Status(Option<std::process::ExitStatus>),
                Cancelled,
                TimedOut,
            }
            let exit = tokio::select! {
                s = child.wait() => Exit::Status(s.ok()),
                _ = kill_rx => { let _ = child.kill().await; Exit::Cancelled }
                _ = tokio::time::sleep(std::time::Duration::from_millis(LOGIN_MAX_MS)) => { let _ = child.kill().await; Exit::TimedOut }
            };
            let result = match exit {
                Exit::Status(Some(s)) if s.success() && read_auth(&dir)[&provider].is_object() => {
                    match who_in(&pi_bin, &provider, Some(&dir)).await {
                        Some((who, cred)) => {
                            let _one = me.busy.lock().await;
                            tokio::task::spawn_blocking(move || {
                                try_read_store().and_then(|mut store| {
                                    let id = upsert(&mut store, &provider, who, cred);
                                    save_store(&store).map(|_| id)
                                })
                            })
                            .await
                            .unwrap_or_else(|e| Err(e.to_string()))
                        }
                        None => Err("signed in, but could not tell whose account it is".to_owned()),
                    }
                }
                Exit::Status(_) => Err("sign-in did not finish".to_owned()),
                Exit::Cancelled => Err("cancelled".to_owned()),
                Exit::TimedOut => Err("sign-in timed out".to_owned()),
            };
            if let Some(l) = me.login.lock().await.as_mut().filter(|l| l.gen == gen) {
                l.stdin = None;
                l.kill = None;
                match result {
                    Ok(id) => {
                        l.state = "done";
                        l.account = Some(id);
                    }
                    Err(e) => {
                        l.state = "failed";
                        l.error = Some(e);
                    }
                }
            }
            crate::events::changed("accounts"); // the new account's card, on every page
        });
        Ok(())
    }

    pub(crate) async fn login_input(&self, text: &str) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() || text.len() > 4096 || text.contains(['\r', '\n']) {
            return Err("paste the code on one line".into());
        }
        let mut slot = self.login.lock().await;
        let stdin = slot.as_mut().and_then(|l| l.stdin.as_mut()).ok_or("no sign-in is waiting")?;
        let line = format!("{text}\r");
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await
        })
        .await
        .map_err(|_| "sign-in input timed out".to_owned())?
        .map_err(|e| e.to_string())
    }

    pub(crate) async fn login_cancel(&self) {
        let mut slot = self.login.lock().await;
        match slot.as_mut() {
            Some(l) if l.state == "running" => {
                if let Some(k) = l.kill.take() {
                    let _ = k.send(());
                }
            }
            _ => *slot = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_terminal_text_becomes_plain_lines() {
        let raw = "\u{1b}[?25l\u{1b}[2K\u{1b}]0;title\u{1b}\\Select method: Copy code\r\n\u{1b}[1mOpen this URL:\u{1b}[0m\r\n  https://claude.ai/oauth/authorize?a=1\r\nPaste the code: \rPaste the code (code#state): ";
        assert_eq!(
            screen_lines(raw),
            [
                "Select method: Copy code",
                "Open this URL:",
                "  https://claude.ai/oauth/authorize?a=1",
                "Paste the code (code#state):",
            ]
        );
    }
}
