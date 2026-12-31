//! Shared low-level utilities: time/date formatting, base64url, poison-safe locking,
//! persisted boolean toggles, and path helpers shared across backend modules.

use std::{
    ffi::OsStr,
    path::{Component, Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

/// Current UTC timestamp in milliseconds since UNIX_EPOCH.
pub fn now_ms() -> u64 {
    millis(SystemTime::now())
}

/// Convert a `SystemTime` to milliseconds since UNIX_EPOCH.
pub fn millis(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Howard Hinnant's civil date from UTC day count since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// UTC milliseconds since epoch → `(year, month, day, hour, minute, second, millisecond)`.
pub fn civil(ms: u64) -> (i64, u32, u32, u32, u32, u32, u32) {
    let (secs, milli) = ((ms / 1000) as i64, (ms % 1000) as u32);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    (y, m, d, (rem / 3600) as u32, (rem % 3600 / 60) as u32, (rem % 60) as u32, milli)
}

/// `"YYYY-MM-DD"` for a day count since 1970-01-01.
pub fn day_ymd(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Lock a `std::sync::Mutex`, recovering from poisoning instead of panicking.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Decode URL-safe (or standard) base64 with optional padding.
pub fn b64url(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in s.as_bytes() {
        if c == b'=' {
            break;
        }
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Strip leading `<skill ...>...</skill>` injection pi puts before the user's message.
pub fn strip_skill(s: &str) -> &str {
    match (s.trim_start().starts_with("<skill"), s.find("</skill>")) {
        (true, Some(end)) => s[end + "</skill>".len()..].trim_start(),
        _ => s,
    }
}

/// True if a single path segment names `.git` (case-insensitively, for macOS/Windows filesystems).
pub fn is_git_name(name: &OsStr) -> bool {
    name.to_string_lossy().eq_ignore_ascii_case(".git")
}

/// True if any path component is `.git` (case-insensitively).
pub fn has_git_component(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::Normal(n) if is_git_name(n)))
}

/// `pi-background-tasks` keeps one folder per pi process: `<cwd>/.pi/tasks/<session-id>-<pid>/`.
pub fn task_dirs(cwd: &str, pid: u32) -> Vec<PathBuf> {
    let suffix = format!("-{pid}");
    std::fs::read_dir(PathBuf::from(cwd).join(".pi/tasks"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir() && e.file_name().to_string_lossy().ends_with(&suffix))
        .map(|e| e.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_git_case_insensitively() {
        assert!(has_git_component(Path::new(".git")));
        assert!(has_git_component(Path::new(".GIT/config")));
        assert!(has_git_component(Path::new("sub/.Git/hooks/pre-commit")));
        assert!(!has_git_component(Path::new(".gitignore")));
        assert!(!has_git_component(Path::new("src/git.rs")));
    }

    #[test]
    fn strip_skill_keeps_user_prompt() {
        assert_eq!(strip_skill("<skill name=\"a\">body</skill>\n\nhello"), "hello");
        assert_eq!(strip_skill("plain"), "plain");
        assert_eq!(strip_skill("<skill unclosed"), "<skill unclosed");
    }
}
