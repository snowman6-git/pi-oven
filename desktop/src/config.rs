//! Server URL parsing, CLI/environment overrides, and private on-disk persistence (`server.txt`).

use std::{fs, io::Write, path::PathBuf};
use tauri::{AppHandle, Manager, Url};

pub fn config_file(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_config_dir().ok()?.join("server.txt"))
}

pub fn saved_server(app: &AppHandle) -> Option<String> {
    let s = fs::read_to_string(config_file(app)?).ok()?;
    let s = s.lines().next()?.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// `--server URL` or `PI_OVEN_SERVER` beat the saved one.
pub fn given_server() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--server" {
            return args.next();
        }
        if let Some(v) = a.strip_prefix("--server=") {
            return Some(v.to_string());
        }
    }
    std::env::var("PI_OVEN_SERVER").ok().filter(|s| !s.trim().is_empty())
}

/// True when `raw` starts with a non-`://` URI scheme (`javascript:…`, `mailto:…`, `data:…`) rather than `host:port`.
fn has_non_host_scheme(raw: &str) -> bool {
    if raw.contains("://") {
        return false;
    }
    raw.split_once(':').is_some_and(|(scheme, rest)| {
        let mut bytes = scheme.bytes();
        let valid_scheme = bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
            && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        let port_part = rest.split(['/', '?', '#']).next().unwrap_or("");
        let looks_like_port = !port_part.is_empty() && port_part.bytes().all(|b| b.is_ascii_digit());
        valid_scheme && !looks_like_port
    })
}

/// What the person typed → a URL we are willing to open: http(s) only; a bare `host:port` means http.
/// Errors are message keys; the launcher page (`ui/index.html`) words them in its language.
pub fn parse_server(raw: &str) -> Result<Url, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("err.empty".into());
    }
    if has_non_host_scheme(raw) {
        return Err("err.scheme".into());
    }
    let full = if raw.contains("://") { raw.to_string() } else { format!("http://{raw}") };
    let url = Url::parse(&full).map_err(|_| "err.format".to_string())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("err.scheme".into());
    }
    Ok(url)
}

/// Connecting again to the same server without typing the token keeps the one saved with it.
pub fn merge_saved_fragment(app: &AppHandle, parsed: &mut Url) {
    if parsed.fragment().is_none() {
        if let Some(old) = saved_server(app).and_then(|v| parse_server(&v).ok()) {
            if crate::nav::is_same_server(parsed, &old) {
                parsed.set_fragment(old.fragment());
            }
        }
    }
}

/// Atomically save the server URL to `server.txt` (0600 on Unix, since it may hold a token fragment).
pub fn save_server(app: &AppHandle, parsed: &Url) {
    let Some(path) = config_file(app) else { return };
    let Some(dir) = path.parent() else { return };
    let _ = fs::create_dir_all(dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = dir.join(format!(".server-{}-{stamp}.tmp", std::process::id()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut f) = opts.open(&tmp) {
        let ok = f.write_all(parsed.as_str().as_bytes()).is_ok() && f.sync_all().is_ok();
        drop(f);
        if !ok || fs::rename(&tmp, &path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_server_accepts_bare_host_and_rejects_bad_schemes() {
        assert_eq!(parse_server("192.168.0.170:4141").unwrap().as_str(), "http://192.168.0.170:4141/");
        assert_eq!(parse_server("localhost:4141/app#token=abc").unwrap().as_str(), "http://localhost:4141/app#token=abc");
        assert_eq!(parse_server("[::1]:4141").unwrap().as_str(), "http://[::1]:4141/");
        assert_eq!(parse_server("https://oven.example.com/app").unwrap().as_str(), "https://oven.example.com/app");
        assert_eq!(parse_server("   ").unwrap_err(), "err.empty");
        assert_eq!(parse_server("javascript:alert(1)").unwrap_err(), "err.scheme");
        assert_eq!(parse_server("mailto:hi@example.com").unwrap_err(), "err.scheme");
        assert_eq!(parse_server("data:text/html,hi").unwrap_err(), "err.scheme");
        assert_eq!(parse_server("file:///etc/passwd").unwrap_err(), "err.scheme");
        assert_eq!(parse_server("ftp://example.com").unwrap_err(), "err.scheme");
        assert_eq!(parse_server("http://").unwrap_err(), "err.format");
    }
}
