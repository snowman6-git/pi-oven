//! `--root`: the one folder (and what is under it) this server will work in.
//!
//! It bounds what pi-oven itself does: browsing, making folders, starting pi, and which sessions are listed, opened,
//! renamed, branched or deleted. pi is a separate program and its tools can still reach outside; see `docs/USAGE.md`.

use axum::http::StatusCode;
use std::path::{Component, Path, PathBuf};

/// True when there is no root, or `path` is the root or inside it.
///
/// For paths that do not exist yet (or contain a dangling symlink), walks down component by component so a symlink
/// leading outside `root` is never accepted as being inside it.
pub fn allows(root: Option<&Path>, path: &Path) -> bool {
    let Some(root) = root else { return true };
    if let Ok(p) = path.canonicalize() {
        return p.starts_with(root);
    }
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    // Walk down from root/prefix; allow symlink ancestors above `root` (e.g. `/tmp -> /private/tmp`),
    // while rejecting any dangling symlink or symlink inside `root` that escapes outside `root`.
    let mut built = PathBuf::new();
    let mut inside_root = false;
    let mut reached_missing = false;
    for comp in path.components() {
        built.push(comp);
        if reached_missing {
            continue;
        }
        match std::fs::symlink_metadata(&built) {
            Ok(m) if m.file_type().is_symlink() => match built.canonicalize() {
                Ok(real) if real.starts_with(root) => {
                    built = real;
                    inside_root = true;
                }
                Ok(real) if !inside_root && root.starts_with(&real) => {
                    built = real;
                }
                _ => return false, // dangling symlink or symlink pointing outside root
            },
            Ok(_) => {
                if built.starts_with(root) {
                    inside_root = true;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Verify the deepest existing ancestor resolves inside root before accepting missing children.
                let Some(parent) = built.parent().and_then(|p| p.canonicalize().ok()) else { return false };
                if !parent.starts_with(root) {
                    return false;
                }
                reached_missing = true;
            }
            Err(_) => return false,
        }
    }
    if !reached_missing {
        return built.canonicalize().is_ok_and(|p| p.starts_with(root));
    }
    true
}

/// The folder a session was started in, from its first line.
pub(crate) fn session_cwd(file: &Path) -> Option<PathBuf> {
    use std::io::BufRead;
    let mut line = String::new();
    std::io::BufReader::new(std::fs::File::open(file).ok()?).read_line(&mut line).ok()?;
    let v: serde_json::Value = serde_json::from_str(&line).ok()?;
    v["cwd"].as_str().map(PathBuf::from)
}

/// Whether a session file belongs to the allowed folder.
pub fn allows_session(root: Option<&Path>, file: &Path) -> bool {
    root.is_none() || session_cwd(file).is_some_and(|cwd| allows(root, &cwd))
}

/// Resolve and validate that `raw` points to an existing `.jsonl` session file inside `sessions_dir` and within `root`.
pub fn resolve_existing_session(sessions_dir: &Path, root: Option<&Path>, raw: &str) -> Result<PathBuf, (StatusCode, &'static str)> {
    let (Ok(file), Ok(sessions_root)) = (Path::new(raw).canonicalize(), sessions_dir.canonicalize()) else {
        return Err((StatusCode::NOT_FOUND, "session not found"));
    };
    if !file.starts_with(&sessions_root) || file.extension().and_then(|e| e.to_str()) != Some("jsonl") {
        return Err((StatusCode::FORBIDDEN, "not a session file"));
    }
    if !allows_session(root, &file) {
        return Err((StatusCode::FORBIDDEN, "outside the allowed folder"));
    }
    Ok(file)
}

/// A relative path safe to pass to workspace file APIs or git after `--`: non-empty, no NUL, not rooted, no `..`.
pub fn safe_rel_path(p: &str) -> bool {
    !p.is_empty() && !p.contains('\0') && !p.starts_with('/') && !p.starts_with('\\') && !p.split(['/', '\\']).any(|c| c == "..")
}

/// A new folder's name: one plain path segment.
pub fn folder_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && name.trim() == name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_and_outside() {
        let dir = std::env::temp_dir().join(format!("pi-oven-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        let root = dir.join("a").canonicalize().unwrap();
        let r = Some(root.as_path());
        assert!(allows(None, Path::new("/etc")));
        assert!(allows(r, &root));
        assert!(allows(r, &root.join("b")));
        assert!(!allows(r, &dir));
        assert!(!allows(r, &root.join("b/../..")));
        // gone, but written inside
        assert!(allows(r, &root.join("old")));
        assert!(allows(r, &root.join("old/deep")));
        assert!(!allows(r, &root.join("../x")));
        // a link that leads out does not count as inside
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&dir, root.join("out")).unwrap();
            assert!(!allows(r, &root.join("out")));
            assert!(!allows(r, &root.join("out/nonexistent")));
            // a dangling symlink targeting outside root must also be rejected
            std::os::unix::fs::symlink(dir.join("outside-missing"), root.join("dangling")).unwrap();
            assert!(!allows(r, &root.join("dangling")));
            assert!(!allows(r, &root.join("dangling/sub")));
            // a symlink ancestor ABOVE root (like /tmp -> /private/tmp) must still be accepted for missing descendants
            let parent_alias = std::env::temp_dir().join(format!("pi-oven-scope-alias-{}", std::process::id()));
            let _ = std::fs::remove_file(&parent_alias);
            std::os::unix::fs::symlink(&dir, &parent_alias).unwrap();
            assert!(allows(r, &parent_alias.join("a/new/sub")));
            assert!(!allows(r, &parent_alias.join("outside/new")));
            let _ = std::fs::remove_file(&parent_alias);
            std::fs::remove_file(root.join("out")).unwrap();
            std::fs::remove_file(root.join("dangling")).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn folder_names() {
        for ok in ["new", "새 폴더", ".config", "a.b"] {
            assert!(folder_name_ok(ok), "{ok}");
        }
        for bad in ["", ".", "..", "a/b", "a\\b", " x", "x ", "a\0b"] {
            assert!(!folder_name_ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn safe_rel_paths_reject_traversal() {
        for bad in ["", "/etc/passwd", "../x", "a/../../b", "a\\..\\b", "x\0y", "\\server\\share"] {
            assert!(!safe_rel_path(bad), "{bad:?}");
        }
        for ok in ["src/main.rs", "한글/파일.txt", "a/..b/c", ".hidden", "a b/c"] {
            assert!(safe_rel_path(ok), "{ok:?}");
        }
    }
}
