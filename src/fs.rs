use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub struct DirEntry {
    pub name: String,
    pub path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<DirEntry>,
    pub is_git: bool,
}

const MAX_DIRS: usize = 2000;
const MAX_SCAN: usize = 20_000;

/// `root`: no way up from there, and symlinks leaving `root` are omitted.
pub fn list_dirs(path: &Path, hidden: bool, root: Option<&Path>) -> std::io::Result<Listing> {
    let path: PathBuf = path.canonicalize()?;
    let mut entries: Vec<DirEntry> = std::fs::read_dir(&path)?
        .flatten()
        .take(MAX_SCAN)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if !hidden && name.starts_with('.') {
                return None;
            }
            let p = e.path();
            // Avoid extra stat() syscalls on non-symlink regular files; follow symlinks only when needed.
            let is_dir = match e.file_type() {
                Ok(ft) if ft.is_dir() => true,
                Ok(ft) if ft.is_symlink() => p.is_dir(),
                Ok(_) => false,
                Err(_) => p.is_dir(),
            };
            if !is_dir || (root.is_some() && !crate::scope::allows(root, &p)) {
                return None;
            }
            Some(DirEntry { path: p.to_string_lossy().into_owned(), name })
        })
        .collect();
    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.name.cmp(&b.name)));
    entries.truncate(MAX_DIRS);
    Ok(Listing {
        parent: path.parent().filter(|_| root != Some(path.as_path())).map(|p| p.to_string_lossy().into_owned()),
        is_git: path.join(".git").exists(),
        path: path.to_string_lossy().into_owned(),
        entries,
    })
}
