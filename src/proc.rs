//! Unified subprocess execution, pipe draining without SIGPIPE, pi token lookup, and ANSI stripping.

use std::{
    collections::VecDeque,
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
};

/// How `run_capped` retains bytes when a child writes more than `max_bytes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    /// Keep the first `max_bytes` bytes while draining the rest to EOF (no SIGPIPE).
    Head,
    /// Keep the last `max_bytes` bytes in a rolling buffer while draining to EOF (no SIGPIPE).
    Tail,
}

pub struct RunResult {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
}

async fn drain_stream<R: AsyncRead + Unpin>(mut reader: R, cap: usize, mode: Capture) -> (Vec<u8>, bool) {
    let mut chunk = [0u8; 8192];
    let mut truncated = false;
    match mode {
        Capture::Head => {
            let mut buf = Vec::new();
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let room = cap.saturating_sub(buf.len());
                        if room > 0 {
                            let take = room.min(n);
                            buf.extend_from_slice(&chunk[..take]);
                            if take < n {
                                truncated = true;
                            }
                        } else {
                            truncated = true;
                        }
                    }
                }
            }
            (buf, truncated)
        }
        Capture::Tail => {
            let mut ring: VecDeque<u8> = VecDeque::with_capacity(cap.min(65536));
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if cap == 0 {
                            truncated = true;
                            continue;
                        }
                        if n >= cap {
                            ring.clear();
                            ring.extend(&chunk[n - cap..n]);
                            truncated = true;
                        } else {
                            let overflow = (ring.len() + n).saturating_sub(cap);
                            if overflow > 0 {
                                ring.drain(..overflow);
                                truncated = true;
                            }
                            ring.extend(&chunk[..n]);
                        }
                    }
                }
            }
            (ring.into_iter().collect(), truncated)
        }
    }
}

/// Spawn `cmd`, optionally write `stdin`, and **drain both stdout and stderr completely to EOF**
/// so verbose children never fail with `SIGPIPE`, retaining at most `max_bytes` per stream.
pub async fn run_capped(
    cmd: &mut Command,
    stdin: Option<&[u8]>,
    max_bytes: usize,
    mode: Capture,
    timeout: Duration,
) -> Result<RunResult, String> {
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("could not spawn command: {e}"))?;
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let work = async {
        let write_in = async {
            if let (Some(bytes), Some(mut pipe)) = (stdin, stdin_pipe) {
                let _ = pipe.write_all(bytes).await;
                let _ = pipe.shutdown().await;
            }
        };
        let read_out = async {
            match stdout_pipe {
                Some(p) => drain_stream(p, max_bytes, mode).await,
                None => (Vec::new(), false),
            }
        };
        let read_err = async {
            match stderr_pipe {
                Some(p) => drain_stream(p, max_bytes, mode).await,
                None => (Vec::new(), false),
            }
        };
        let ((), (stdout, stdout_truncated), (stderr, _)) = tokio::join!(write_in, read_out, read_err);
        let status = child.wait().await.map_err(|e| e.to_string())?;
        Ok::<_, String>(RunResult { status, stdout, stderr, stdout_truncated })
    };

    match tokio::time::timeout(timeout, work).await {
        Ok(res) => res,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err("command timed out".into())
        }
    }
}

/// Ask `pi` for a fresh OAuth bearer token for `provider` (in `agent_dir` if provided, else pi's default).
/// Returns `Ok(None)` when not signed in, and rejects empty or CR/LF tokens so headers stay safe.
pub async fn pi_bearer_token_result(
    pi_bin: &str,
    provider: &str,
    agent_dir: Option<&Path>,
) -> Result<Option<String>, String> {
    let mut cmd = Command::new(pi_bin);
    cmd.args(["auth", "print-bearer-token", "--provider", provider]);
    if let Some(d) = agent_dir {
        cmd.env("PI_CODING_AGENT_DIR", d);
    }
    let res = run_capped(&mut cmd, None, 64 * 1024, Capture::Head, Duration::from_secs(30))
        .await
        .map_err(|e| if e == "command timed out" { "pi auth: timed out".to_owned() } else { format!("pi auth: {e}") })?;
    if !res.status.success() {
        return Ok(None);
    }
    let token = String::from_utf8_lossy(&res.stdout).trim().to_owned();
    if token.is_empty() || token.contains(['\r', '\n']) {
        return Err("unexpected token".into());
    }
    Ok(Some(token))
}

/// Convenience wrapper over `pi_bearer_token_result` when callers only need `Option<String>`.
pub async fn pi_bearer_token(pi_bin: &str, provider: &str, agent_dir: Option<&Path>) -> Option<String> {
    pi_bearer_token_result(pi_bin, provider, agent_dir).await.ok().flatten()
}

/// Strip ECMA-48 CSI (`ESC [ ...`) and OSC (`ESC ] ... BEL/ST`) escape sequences.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            match it.peek() {
                Some('[') => {
                    it.next();
                    for d in it.by_ref() {
                        if ('@'..='~').contains(&d) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    it.next();
                    while let Some(d) = it.next() {
                        if d == '\u{7}' {
                            break;
                        }
                        if d == '\u{1b}' && it.peek() == Some(&'\\') {
                            it.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Turn terminal output into clean visible lines: strip ANSI escapes, resolve bare `\r`
/// line rewrites, drop control chars and blank lines, and keep the last `max_lines`.
pub fn screen_lines(raw: &str, max_lines: usize) -> Vec<String> {
    let stripped = strip_ansi(raw);
    let mut clean = String::with_capacity(stripped.len());
    let mut it = stripped.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                if it.peek() != Some(&'\n') {
                    if let Some(i) = clean.rfind('\n') {
                        clean.truncate(i + 1);
                    } else {
                        clean.clear();
                    }
                }
            }
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => clean.push(c),
        }
    }
    let lines: Vec<String> = clean.lines().map(|l| l.trim_end().to_owned()).filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(max_lines)..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_capped_tail_drains_large_output_without_sigpipe() {
        let mut cmd = Command::new("sh");
        // Write > 100 KB then a known marker at the end; a premature pipe close would SIGPIPE and fail.
        cmd.args(["-c", "i=0; while [ $i -lt 2000 ]; do printf '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\\n'; i=$((i+1)); done; printf 'END_MARKER\\n'"]);
        let res = run_capped(&mut cmd, None, 1024, Capture::Tail, Duration::from_secs(10)).await.unwrap();
        assert!(res.status.success(), "child must exit 0 even when output exceeds cap");
        assert!(res.stdout_truncated);
        assert!(res.stdout.len() <= 1024);
        assert!(String::from_utf8_lossy(&res.stdout).contains("END_MARKER"));
    }

    #[tokio::test]
    async fn run_capped_head_keeps_prefix_without_sigpipe() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf 'START_MARKER\\n'; i=0; while [ $i -lt 500 ]; do printf '0123456789abcdef\\n'; i=$((i+1)); done"]);
        let res = run_capped(&mut cmd, None, 64, Capture::Head, Duration::from_secs(10)).await.unwrap();
        assert!(res.status.success());
        assert!(res.stdout_truncated);
        assert_eq!(res.stdout.len(), 64);
        assert!(String::from_utf8_lossy(&res.stdout).starts_with("START_MARKER"));
    }

    #[test]
    fn strip_ansi_and_screen_lines_handle_csi_osc_and_cr() {
        assert_eq!(strip_ansi("\u{1b}[32mok\u{1b}[0m \u{1b}]0;title\u{7}done"), "ok done");
        assert_eq!(screen_lines("old\rnew\n\nline2\r\n", 10), vec!["new", "line2"]);
    }
}
