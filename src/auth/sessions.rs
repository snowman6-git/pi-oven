//! Persistent login sessions (`<cache>/auth-sessions.json`, stored as SHA-256 hashes only)
//! and in-memory 30-second single-use WebSocket tickets.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use super::constant_time_eq;
use crate::util::now_ms;

/// The id of the session that made the request (empty on a server without secrets).
#[derive(Clone)]
pub struct Current(pub String);

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    id: String,
    /// SHA-256 hex of the token; the token itself is never kept.
    hash: String,
    device: String,
    created_at: u64,
    last_used_at: u64,
    /// When `last_used_at` last reached the file.
    #[serde(skip)]
    saved_at: u64,
}

const IDLE_LIMIT_MS: u64 = 30 * 24 * 3600 * 1000;
const SAVE_EVERY_MS: u64 = 10 * 60 * 1000;
const MAX_SESSIONS: usize = 200;
const TICKET_TTL: Duration = Duration::from_secs(30);
const MAX_TICKETS: usize = 500;
const FILE: &str = "auth-sessions.json";
const FINGERPRINT_ROUNDS: u32 = 200_000;

fn hash_of(token: &str) -> String {
    Sha256::digest(token.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Default)]
struct Inner {
    list: Vec<Session>,
    /// ticket -> (made at, the session it was made for)
    tickets: HashMap<String, (Instant, String)>,
}

/// What the file holds: the sessions, and which secrets they were signed in with (a salted, slow hash of them). Started
/// with other secrets (a password changed because it leaked, or `--lan`'s new token), the server forgets every session.
#[derive(Serialize, Deserialize, Default)]
struct Stored {
    #[serde(default)]
    salt: String,
    secrets: String,
    sessions: Vec<Session>,
}

/// The configured secrets, hashed with `salt` many times over (whatever their order): the file must not make a weak
/// password cheap to guess offline.
fn fingerprint(salt: &str, secrets: &[String]) -> String {
    let mut v: Vec<&str> = secrets.iter().map(String::as_str).collect();
    v.sort_unstable();
    let mut h = Sha256::digest(format!("{salt}\0{}", v.join("\0")).as_bytes());
    for _ in 0..FINGERPRINT_ROUNDS {
        h = Sha256::digest(h);
    }
    h.iter().map(|b| format!("{b:02x}")).collect()
}

/// Login sessions (kept in `<cache>/auth-sessions.json`, as hashes) and one-time WebSocket tickets (memory only).
pub struct Auth {
    inner: Arc<Mutex<Inner>>,
    /// Serializes disk writes so `flush_latest` always writes the newest in-memory state.
    io: Arc<Mutex<()>>,
    file: Arc<std::path::PathBuf>,
    salt: Arc<str>,
    secrets: Arc<str>,
    /// ids of sessions just ended: the sockets and event streams they opened close on it
    revoked: tokio::sync::broadcast::Sender<String>,
}

fn flush_latest_inner(
    inner: &Mutex<Inner>,
    io: &Mutex<()>,
    file: &std::path::Path,
    salt: &str,
    secrets: &str,
) -> std::io::Result<()> {
    let _io = crate::util::lock(io);
    let bytes = {
        let g = crate::util::lock(inner);
        serde_json::to_vec(&serde_json::json!({ "salt": salt, "secrets": secrets, "sessions": &g.list }))
    }
    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    crate::config::atomic_write(file, &bytes, true)
}

impl Auth {
    /// A file that is missing or broken means no sessions: everyone signs in again.
    pub fn load(file: std::path::PathBuf, secrets: &[String]) -> Self {
        let stored: Stored = std::fs::read_to_string(&file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let salt = if stored.salt.is_empty() { crate::config::random_hex(16) } else { stored.salt };
        let fp = if secrets.is_empty() { String::new() } else { fingerprint(&salt, secrets) };
        // other secrets: the sessions go, from the file too (or setting the old password again would bring them back)
        let forget = stored.secrets != fp;
        let mut list = if forget { Vec::new() } else { stored.sessions };
        let now = now_ms();
        list.retain(|s| now.saturating_sub(s.last_used_at) < IDLE_LIMIT_MS);
        for s in &mut list {
            s.saved_at = s.last_used_at;
        }
        let me = Auth {
            inner: Arc::new(Mutex::new(Inner { list, tickets: HashMap::new() })),
            io: Arc::new(Mutex::new(())),
            file: Arc::new(file),
            salt: Arc::from(salt),
            secrets: Arc::from(fp),
            revoked: tokio::sync::broadcast::channel(64).0,
        };
        if forget {
            if let Err(e) = me.flush_latest() {
                tracing::warn!("could not save {}: {e}", me.file.display());
            }
        }
        me
    }

    pub fn open(secrets: &[String]) -> Self {
        Self::load(crate::config::cache_dir().join(FILE), secrets)
    }

    /// Whether the session `id` is still there.
    pub fn alive(&self, id: &str) -> bool {
        self.inner().list.iter().any(|s| s.id == id)
    }

    /// Ids of sessions as they end.
    pub fn revoked(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.revoked.subscribe()
    }

    fn inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        crate::util::lock(&self.inner)
    }

    fn flush_latest(&self) -> std::io::Result<()> {
        flush_latest_inner(&self.inner, &self.io, &self.file, &self.salt, &self.secrets)
    }

    async fn flush_latest_async(&self) -> std::io::Result<()> {
        let (inner, io, file, salt, secrets) = (
            self.inner.clone(),
            self.io.clone(),
            self.file.clone(),
            self.salt.clone(),
            self.secrets.clone(),
        );
        tokio::task::spawn_blocking(move || flush_latest_inner(&inner, &io, &file, &salt, &secrets))
            .await
            .map_err(std::io::Error::other)?
    }

    fn flush_latest_bg(&self) {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (inner, io, file, salt, secrets) = (
                self.inner.clone(),
                self.io.clone(),
                self.file.clone(),
                self.salt.clone(),
                self.secrets.clone(),
            );
            rt.spawn_blocking(move || {
                if let Err(e) = flush_latest_inner(&inner, &io, &file, &salt, &secrets) {
                    tracing::warn!("could not save {}: {e}", file.display());
                }
            });
        } else if let Err(e) = self.flush_latest() {
            tracing::warn!("could not save {}: {e}", self.file.display());
        }
    }

    /// Who this token is (`Some(id)`), if it belongs to a live session.
    pub fn check(&self, token: &str) -> Option<String> {
        let hash = hash_of(token);
        let now = now_ms();
        let (id, should_save) = {
            let mut g = self.inner();
            // every hash is compared, so how long it takes does not say which one matched
            let mut at = None;
            for (i, s) in g.list.iter().enumerate() {
                if constant_time_eq(&s.hash, &hash) {
                    at = Some(i);
                }
            }
            let i = at?;
            let s = &mut g.list[i];
            if now.saturating_sub(s.last_used_at) >= IDLE_LIMIT_MS {
                return None;
            }
            s.last_used_at = now;
            let id = s.id.clone();
            let should_save = if now.saturating_sub(s.saved_at) >= SAVE_EVERY_MS {
                s.saved_at = now;
                true
            } else {
                false
            };
            (id, should_save)
        };
        if should_save {
            self.flush_latest_bg();
        }
        Some(id)
    }

    fn create_mem(&self, device: &str) -> (String, String, Vec<String>) {
        let token = crate::config::random_hex(32);
        let id = crate::config::random_hex(6);
        let now = now_ms();
        let evicted = {
            let mut g = self.inner();
            g.list.retain(|s| now.saturating_sub(s.last_used_at) < IDLE_LIMIT_MS);
            let mut evicted = Vec::new();
            while g.list.len() >= MAX_SESSIONS {
                let Some(oldest) = g.list.iter().enumerate().min_by_key(|(_, s)| s.last_used_at).map(|(i, _)| i) else { break };
                let gone = g.list.remove(oldest);
                g.tickets.retain(|_, (_, of)| of != &gone.id);
                evicted.push(gone.id);
            }
            let device = device.chars().take(80).collect();
            g.list.push(Session { id: id.clone(), hash: hash_of(&token), device, created_at: now, last_used_at: now, saved_at: now });
            evicted
        };
        (token, id, evicted)
    }

    /// Makes a session and persists it synchronously (for tests / non-async callers); returns its token and id.
    #[cfg(test)]
    pub fn create(&self, device: &str) -> (String, String) {
        let (token, id, evicted) = self.create_mem(device);
        if let Err(e) = self.flush_latest() {
            tracing::warn!("could not save {}: {e}", self.file.display());
        }
        for gone_id in evicted {
            let _ = self.revoked.send(gone_id);
        }
        (token, id)
    }

    /// Makes a session and awaits durable persistence on disk before returning.
    pub async fn create_durable(&self, device: &str) -> (String, String) {
        let (token, id, evicted) = self.create_mem(device);
        if let Err(e) = self.flush_latest_async().await {
            tracing::warn!("could not save {}: {e}", self.file.display());
        }
        for gone_id in evicted {
            let _ = self.revoked.send(gone_id);
        }
        (token, id)
    }

    /// Most recently used first, without the hashes.
    pub fn list(&self) -> Vec<serde_json::Value> {
        let now = now_ms();
        let mut v: Vec<Session> = self.inner().list.iter().filter(|s| now.saturating_sub(s.last_used_at) < IDLE_LIMIT_MS).cloned().collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.last_used_at));
        v.iter().map(|s| serde_json::json!({ "id": s.id, "device": s.device, "createdAt": s.created_at, "lastUsedAt": s.last_used_at })).collect()
    }

    fn remove_mem(&self, id: &str) -> bool {
        let mut g = self.inner();
        let before = g.list.len();
        g.list.retain(|s| s.id != id);
        g.tickets.retain(|_, (_, of)| of != id);
        g.list.len() != before
    }

    #[cfg(test)]
    pub fn remove(&self, id: &str) -> bool {
        let removed = self.remove_mem(id);
        if removed {
            if let Err(e) = self.flush_latest() {
                tracing::warn!("could not save {}: {e}", self.file.display());
            }
            let _ = self.revoked.send(id.to_owned());
        }
        removed
    }

    /// Ends a session, persists the removal durably on disk, and notifies open sockets/streams.
    pub async fn remove_durable(&self, id: &str) -> bool {
        let removed = self.remove_mem(id);
        if removed {
            if let Err(e) = self.flush_latest_async().await {
                tracing::warn!("could not save {}: {e}", self.file.display());
            }
            let _ = self.revoked.send(id.to_owned());
        }
        removed
    }

    /// A one-time WebSocket ticket for the session `of` (empty: a server without secrets).
    pub fn new_ticket(&self, of: &str) -> String {
        let t = crate::config::random_hex(24);
        let now = Instant::now();
        let mut g = self.inner();
        g.tickets.retain(|_, (at, _)| now.duration_since(*at) < TICKET_TTL);
        if g.tickets.len() >= MAX_TICKETS {
            if let Some(oldest) = g.tickets.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone()) {
                g.tickets.remove(&oldest);
            }
        }
        g.tickets.insert(t.clone(), (now, of.to_owned()));
        t
    }

    /// The session a ticket was made for: once per ticket, within its 30 seconds.
    pub fn use_ticket(&self, t: &str) -> Option<String> {
        self.inner().tickets.remove(t).filter(|(at, _)| at.elapsed() < TICKET_TTL).map(|(_, of)| of)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("oven-auth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join(FILE)
    }

    #[test]
    fn sessions_outlive_a_restart_but_not_a_changed_secret() {
        let f = scratch("secret");
        let pw = vec!["first-password".to_owned()];
        let (token, id) = Auth::load(f.clone(), &pw).create("phone");
        assert_eq!(Auth::load(f.clone(), &pw).check(&token), Some(id), "same secrets: still signed in");
        let raw = std::fs::read_to_string(&f).unwrap();
        assert!(!raw.contains(&token) && !raw.contains("first-password"), "neither the token nor the secret is in the file");
        assert_eq!(Auth::load(f.clone(), &["new-password".to_owned()]).check(&token), None, "a changed secret ends every session");
        assert_eq!(Auth::load(f.clone(), &pw).check(&token), None, "and setting the old one again does not bring them back");
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }

    #[test]
    fn a_ticket_names_its_session_once_and_dies_with_it() {
        let a = Auth::load(scratch("ticket"), &["pw-pw-pw-pw".to_owned()]);
        let (_, id) = a.create("laptop");
        let t = a.new_ticket(&id);
        assert_eq!(a.use_ticket(&t), Some(id.clone()));
        assert_eq!(a.use_ticket(&t), None, "once only");
        let t2 = a.new_ticket(&id);
        let mut gone = a.revoked();
        assert!(a.remove(&id));
        assert_eq!(gone.try_recv().ok(), Some(id), "open sockets hear that their session ended");
        assert_eq!(a.use_ticket(&t2), None, "its tickets went with it");
        let _ = std::fs::remove_dir_all(a.file.parent().unwrap());
    }
}
