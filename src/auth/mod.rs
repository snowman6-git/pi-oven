//! Request guard, per-IP brute-force throttling, and Host/Origin CSRF/DNS-rebinding protection.
//! pi can run shell commands, so the API must not be reachable from other web pages and, off loopback,
//! must require a session token (or a single-use 30s WebSocket `?ticket=`).

mod sessions;

use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use crate::AppState;

pub use sessions::{Auth, Current};

fn host_only(authority: &str) -> Option<&str> {
    if let Some(rest) = authority.strip_prefix('[') {
        let (ip, after) = rest.split_once(']')?;
        if after.is_empty() || after.strip_prefix(':').is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
            return Some(ip);
        }
        return None;
    }
    match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => Some(h),
        Some(_) => None,
        None => Some(authority),
    }
}

fn origin_parts(origin: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = origin.split_once("://")?;
    if !matches!(scheme, "http" | "https") || rest.is_empty() || rest.contains('/') {
        return None;
    }
    Some((scheme, rest))
}

fn strip_default_port<'a>(scheme: &str, authority: &'a str) -> &'a str {
    match scheme {
        "http" => authority.strip_suffix(":80").unwrap_or(authority),
        "https" => authority.strip_suffix(":443").unwrap_or(authority),
        _ => authority,
    }
}

fn same_origin_host(origin: &str, host: &str) -> bool {
    let Some((scheme, auth)) = origin_parts(origin) else { return false };
    strip_default_port(scheme, auth).eq_ignore_ascii_case(strip_default_port(scheme, host))
}

/// Constant-time comparison that avoids leaking secret length by comparing SHA-256 digests alongside byte comparison.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ha = Sha256::digest(a.as_bytes());
    let hb = Sha256::digest(b.as_bytes());
    let mut diff = 0u8;
    for (&x, &y) in ha.iter().zip(hb.iter()) {
        diff |= x ^ y;
    }
    diff == 0 && a.len() == b.len()
}

/// Wrong credentials are counted per client; too many in a minute and that client is locked out for a while
/// (longer each time), even with the right password, so a password cannot be guessed at speed.
const WINDOW: Duration = Duration::from_secs(60);
const MAX_FAILS: u32 = 8;
const FIRST_LOCK: Duration = Duration::from_secs(30);
const MAX_LOCK: Duration = Duration::from_secs(15 * 60);

struct Entry {
    fails: u32,
    since: Instant,
    locked_until: Option<Instant>,
    lockouts: u32,
}

#[derive(Default)]
pub struct Throttle(Mutex<HashMap<IpAddr, Entry>>);

impl Throttle {
    /// How much longer this client is locked out, if it is.
    pub fn locked(&self, ip: IpAddr) -> Option<Duration> {
        let map = self.0.lock().ok()?;
        let until = map.get(&ip)?.locked_until?;
        until.checked_duration_since(Instant::now())
    }

    pub fn failed(&self, ip: IpAddr) {
        let Ok(mut map) = self.0.lock() else { return };
        let now = Instant::now();
        if map.len() > 2000 {
            map.retain(|_, e| e.locked_until.is_some_and(|u| u > now) || now.duration_since(e.since) < WINDOW);
        }
        const MAX_ENTRIES: usize = 4096;
        if map.len() >= MAX_ENTRIES && !map.contains_key(&ip) {
            if let Some(victim) = map
                .iter()
                .filter(|(_, e)| !e.locked_until.is_some_and(|u| u > now))
                .min_by_key(|(_, e)| e.since)
                .or_else(|| map.iter().min_by_key(|(_, e)| e.since))
                .map(|(k, _)| *k)
            {
                map.remove(&victim);
            }
        }
        let e = map.entry(ip).or_insert(Entry { fails: 0, since: now, locked_until: None, lockouts: 0 });
        if now.duration_since(e.since) > WINDOW {
            // Decay lockout escalation after an hour of quiet so occasional typos hours apart don't stay at 15 min.
            if e.locked_until.is_none_or(|u| now.saturating_duration_since(u) > Duration::from_secs(3600)) {
                e.lockouts = 0;
            }
            e.fails = 0;
            e.since = now;
        }
        e.fails += 1;
        if e.fails >= MAX_FAILS {
            let lock = FIRST_LOCK.saturating_mul(1 << e.lockouts.min(5)).min(MAX_LOCK);
            e.locked_until = Some(now + lock);
            e.lockouts += 1;
            e.fails = 0;
            e.since = now;
        }
    }

    pub fn succeeded(&self, ip: IpAddr) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(&ip);
        }
    }
}

pub fn client_ip(headers: &HeaderMap, peer: SocketAddr, trust_proxy: bool) -> IpAddr {
    if trust_proxy {
        // Rightmost entry: appended by the reverse proxy itself (leftmost entries are client-spoofable).
        if let Some(ip) = headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .and_then(|v| v.trim().parse().ok())
        {
            return ip;
        }
    }
    peer.ip()
}

fn deny(code: StatusCode, msg: &str) -> Response {
    (code, msg.to_owned()).into_response()
}

pub async fn guard(State(app): State<Arc<AppState>>, ConnectInfo(peer): ConnectInfo<SocketAddr>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host_hdr = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let authority = req.uri().authority().map(|a| a.as_str());
    if let (Some(h), Some(a)) = (host_hdr, authority) {
        if !h.eq_ignore_ascii_case(a) {
            return deny(StatusCode::BAD_REQUEST, "mismatched Host header");
        }
    }
    let host = host_hdr.or(authority).unwrap_or("");

    let loopback_host = host_only(host).is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "::1");
    if app.secrets.is_empty() && !loopback_host {
        let allowed = app.allow_origins.iter().any(|o| same_origin_host(o, host));
        if !allowed {
            return deny(StatusCode::FORBIDDEN, "unexpected Host header");
        }
    }

    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let same = same_origin_host(origin, host);
        if !same && !app.allow_origins.iter().any(|o| o == origin) {
            return deny(StatusCode::FORBIDDEN, "cross-origin request blocked");
        }
    }

    let mut req = req;
    let is_api = {
        let p = req.uri().path();
        p == "/api" || p.starts_with("/api/")
    };
    if !app.secrets.is_empty() && is_api {
        let headers = req.headers();
        let path = req.uri().path();
        let ip = client_ip(headers, peer, app.trust_proxy);
        if let Some(left) = app.throttle.locked(ip) {
            let mut res = deny(StatusCode::TOO_MANY_REQUESTS, "too many wrong attempts; try again later");
            if let Ok(v) = header::HeaderValue::from_str(&left.as_secs().max(1).to_string()) {
                res.headers_mut().insert(header::RETRY_AFTER, v);
            }
            return res;
        }
        if path != "/api/login" {
            let bearer = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
            let query = |key: &str| req.uri().query().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix(key)));
            let is_ws = path.strip_prefix("/api/runtimes/").and_then(|r| r.strip_suffix("/ws")).is_some_and(|id| !id.is_empty() && !id.contains('/'));
            // None: nothing offered (not a wrong guess: the page asks for it). Some(None): offered and wrong.
            let found: Option<Option<String>> = match bearer {
                Some(t) => Some(app.auth.check(t)),
                None => query("ticket=").filter(|_| is_ws).map(|t| app.auth.use_ticket(t)),
            };
            match found {
                None => return deny(StatusCode::UNAUTHORIZED, "missing or wrong token"),
                Some(None) => {
                    app.throttle.failed(ip);
                    return deny(StatusCode::UNAUTHORIZED, "missing or wrong token");
                }
                Some(Some(id)) => {
                    app.throttle.succeeded(ip);
                    if !id.is_empty() {
                        req.extensions_mut().insert(Current(id));
                    }
                }
            }
        }
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_origin_and_proxy_ip_reject_spoofing() {
        assert_eq!(host_only("[::1]:4141"), Some("::1"));
        assert_eq!(host_only("[::1]"), Some("::1"));
        assert_eq!(host_only("[::1]evil.com"), None);
        assert_eq!(host_only("LOCALHOST:4141"), Some("LOCALHOST"));
        assert!(same_origin_host("http://127.0.0.1:4141", "127.0.0.1:4141"));
        assert!(same_origin_host("https://example.com", "example.com:443"));
        assert!(same_origin_host("https://example.com:443", "example.com"));
        assert!(same_origin_host("http://example.com:80", "example.com"));
        assert!(!same_origin_host("https://example.com:80", "example.com"));
        assert!(!same_origin_host("javascript://127.0.0.1:4141", "127.0.0.1:4141"));
        assert!(!same_origin_host("http://127.0.0.1:4141/evil", "127.0.0.1:4141"));
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "1.2.3.4, 203.0.113.9".parse().unwrap());
        let peer: SocketAddr = "127.0.0.1:12345".parse().unwrap();
        assert_eq!(client_ip(&h, peer, true), "203.0.113.9".parse::<IpAddr>().unwrap());
        assert_eq!(client_ip(&h, peer, false), "127.0.0.1".parse::<IpAddr>().unwrap());
    }
}
