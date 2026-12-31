//! Unified persistence primitives: persist-first JSON stores, boolean toggle files,
//! RAII temporary directories, and symlink-/lock-safe access to pi-owned config files.

use serde::{de::DeserializeOwned, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
};

use crate::util::lock;

/// RAII temporary directory removed automatically on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    /// Create a private (`0o700`) temporary directory at `path`.
    pub fn create_private(path: PathBuf) -> std::io::Result<Self> {
        crate::config::create_private_dir(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A boolean setting persisted as `"on"`/`"off"` in `<cache>/<file>`, written atomically
/// to disk before mutating memory so disk failure never leaves memory out of sync.
pub struct BoolSetting {
    on: AtomicBool,
    file: PathBuf,
    io: Mutex<()>,
}

impl BoolSetting {
    pub fn load(file: PathBuf, default_on: bool) -> Self {
        let on = match std::fs::read_to_string(&file).ok().as_deref().map(str::trim) {
            Some("on") => true,
            Some("off") => false,
            _ => default_on,
        };
        Self { on: AtomicBool::new(on), file, io: Mutex::new(()) }
    }

    pub fn load_cache(name: &str, default_on: bool) -> Self {
        Self::load(crate::config::cache_dir().join(name), default_on)
    }

    pub fn get(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// Persist first, then update in-memory state.
    pub fn set(&self, enabled: bool) -> std::io::Result<()> {
        let _g = lock(&self.io);
        crate::config::atomic_write(&self.file, if enabled { b"on" } else { b"off" }, false)?;
        self.on.store(enabled, Ordering::Relaxed);
        Ok(())
    }
}

/// Persist-first JSON store backed by an atomic file write and serialized disk I/O.
///
/// Unlike fire-and-forget snapshot writers, disk writes always serialize under `io` and
/// write either the validated candidate before mutating memory (`try_update`) or the
/// latest in-memory state (`flush_latest`), so concurrent updates can never overwrite newer
/// state with stale snapshots.
pub struct JsonStore<T> {
    inner: Mutex<T>,
    io: Mutex<()>,
    file: PathBuf,
    private: bool,
    pretty: bool,
}

impl<T: Clone + Default + Serialize + DeserializeOwned> JsonStore<T> {
    pub fn load(file: PathBuf, private: bool, pretty: bool) -> Self {
        Self::load_checked(file, private, pretty, |_| true)
    }

    pub fn load_checked(file: PathBuf, private: bool, pretty: bool, valid: impl FnOnce(&T) -> bool) -> Self {
        let value = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<T>(&b).ok())
            .filter(valid)
            .unwrap_or_default();
        Self { inner: Mutex::new(value), io: Mutex::new(()), file, private, pretty }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    pub fn get(&self) -> T {
        lock(&self.inner).clone()
    }

    /// Persist `next` to disk first; only mutates in-memory state if the write succeeds.
    pub fn set(&self, next: T) -> std::io::Result<()> {
        let _io = lock(&self.io);
        self.write_value(&next)?;
        *lock(&self.inner) = next;
        Ok(())
    }

    /// Compute a new value from the current state, persist it first, and commit on success.
    pub fn try_update<E>(&self, f: impl FnOnce(&mut T) -> Result<bool, E>) -> Result<T, UpdateError<E>> {
        let _io = lock(&self.io);
        let mut candidate = lock(&self.inner).clone();
        let changed = f(&mut candidate).map_err(UpdateError::Reject)?;
        if changed {
            self.write_value(&candidate).map_err(UpdateError::Io)?;
            *lock(&self.inner) = candidate.clone();
        }
        Ok(candidate)
    }

    /// Mutate in-memory state immediately and return whether it changed; callers can then
    /// invoke `flush_latest()` on a blocking worker without any out-of-order snapshot race.
    pub fn mutate(&self, f: impl FnOnce(&mut T) -> bool) -> bool {
        let mut g = lock(&self.inner);
        f(&mut g)
    }

    /// Persist the latest in-memory value under the serialized I/O lock.
    pub fn flush_latest(&self) -> std::io::Result<()> {
        let _io = lock(&self.io);
        let snap = lock(&self.inner).clone();
        self.write_value(&snap)
    }

    fn write_value(&self, v: &T) -> std::io::Result<()> {
        let bytes = if self.pretty {
            serde_json::to_vec_pretty(v)
        } else {
            serde_json::to_vec(v)
        }
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::config::atomic_write(&self.file, &bytes, self.private)
    }
}

#[derive(Debug)]
pub enum UpdateError<E> {
    Reject(E),
    Io(std::io::Error),
}

/// Resolve a symlink to its real target path, preserving even dangling symlinks (so dotfiles
/// links are never overwritten with a regular file).
pub fn resolve_symlink_target(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }
    // Dangling symlink: resolve one level (or chain up to 16 hops) relative to link's parent.
    let mut cur = path.to_path_buf();
    for _ in 0..16 {
        let Ok(meta) = std::fs::symlink_metadata(&cur) else { break };
        if !meta.file_type().is_symlink() {
            break;
        }
        let Ok(target) = std::fs::read_link(&cur) else { break };
        cur = if target.is_absolute() {
            target
        } else {
            cur.parent().map(|p| p.join(&target)).unwrap_or(target)
        };
        if let Ok(real) = cur.canonicalize() {
            return real;
        }
    }
    cur
}

/// Read a UTF-8 config file (stripping a leading UTF-8 BOM if present). Missing file → empty string.
pub fn read_text_strip_bom(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(t.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// Run an edit against a pi-owned config file (`auth.json`, `settings.json`, `models.json`)
/// holding pi's `.lock` directory and following symlinks so dotfiles links stay intact.
pub fn with_pi_config<T>(
    path: &Path,
    label: &str,
    f: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    with_pi_config_err(path, label, |e| e, f)
}

/// Like `with_pi_config`, preserving a caller-defined error type `E`.
pub fn with_pi_config_err<T, E>(
    path: &Path,
    label: &str,
    map_lock: impl Fn(String) -> E,
    f: impl FnOnce(&Path) -> Result<T, E>,
) -> Result<T, E> {
    let real = resolve_symlink_target(path);
    crate::config::with_lockfile(&real, label, map_lock, || f(&real))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Sample {
        n: u32,
    }

    #[test]
    fn json_store_persists_before_mutating_and_flushes_latest() {
        let dir = TempDir::create_private(
            std::env::temp_dir().join(format!("oven-jstore-{}-{}", std::process::id(), crate::config::random_hex(4))),
        )
        .unwrap();
        let file = dir.path().join("s.json");
        let store = JsonStore::<Sample>::load(file.clone(), true, true);
        assert_eq!(store.get(), Sample { n: 0 });
        store.set(Sample { n: 7 }).unwrap();
        assert_eq!(JsonStore::<Sample>::load(file.clone(), true, true).get(), Sample { n: 7 });

        // Rejecting update leaves memory and disk untouched.
        let err = store.try_update(|s| {
            s.n = 99;
            Err::<bool, _>("nope")
        });
        assert!(matches!(err, Err(UpdateError::Reject("nope"))));
        assert_eq!(store.get(), Sample { n: 7 });

        // Mutate + flush_latest always writes the latest value.
        assert!(store.mutate(|s| {
            s.n = 42;
            true
        }));
        store.flush_latest().unwrap();
        assert_eq!(JsonStore::<Sample>::load(file, true, true).get(), Sample { n: 42 });
    }

    #[test]
    fn bool_setting_persists_before_mutating() {
        let dir = TempDir::create_private(
            std::env::temp_dir().join(format!("oven-bool2-{}-{}", std::process::id(), crate::config::random_hex(4))),
        )
        .unwrap();
        let f = dir.path().join("flag");
        let s = BoolSetting::load(f.clone(), true);
        assert!(s.get());
        s.set(false).unwrap();
        assert!(!s.get());
        assert!(!BoolSetting::load(f.clone(), true).get());
        let bad = BoolSetting::load(f.join("child"), false);
        assert!(bad.set(true).is_err());
        assert!(!bad.get());
    }

    #[cfg(unix)]
    #[test]
    fn resolve_symlink_target_preserves_dangling_symlinks() {
        let dir = TempDir::create_private(
            std::env::temp_dir().join(format!("oven-sym-{}-{}", std::process::id(), crate::config::random_hex(4))),
        )
        .unwrap();
        let target = dir.path().join("real-target.json");
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let resolved = resolve_symlink_target(&link);
        assert_eq!(resolved, target);
        crate::config::atomic_write(&resolved, b"{}", false).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "{}");
    }

    #[test]
    fn read_text_strips_utf8_bom() {
        let dir = TempDir::create_private(
            std::env::temp_dir().join(format!("oven-bom-{}-{}", std::process::id(), crate::config::random_hex(4))),
        )
        .unwrap();
        let f = dir.path().join("a.json");
        std::fs::write(&f, "\u{feff}{\"ok\":true}").unwrap();
        assert_eq!(read_text_strip_bom(&f).unwrap(), "{\"ok\":true}");
    }
}
