//! Global `~/.pi/agent/AGENTS.md` viewing/editing and system-prompt placement (Settings → Instructions).
//!
//! `AGENTS.md` lives in pi's own agent folder (`$PI_CODING_AGENT_DIR/AGENTS.md` or `~/.pi/agent/AGENTS.md`).
//! System-prompt settings (`placement`: `default`/`start`/`end`, `reinforceCwd`) live in
//! `<cache>/agents-md.json`, read by `ext/oven-agents.ts` at `session_start`.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::{
    api::fail,
    persist::{JsonStore, UpdateError},
    util::lock,
    AppState,
};

pub const FILE_VAR: &str = "PI_OVEN_AGENTS_FILE";
pub const PATH_VAR: &str = "PI_OVEN_AGENTS_PATH";
const CONFIG_FILE: &str = "agents-md.json";
pub const MAX_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    /// "default" (pi's `<project_context>` slot), "start" (very beginning), or "end" (very end).
    pub placement: String,
    /// Emphasize `<cwd>` with an explicit label and place it near the end of the system prompt.
    pub reinforce_cwd: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { placement: "default".into(), reinforce_cwd: false }
    }
}

pub fn is_valid_placement(p: &str) -> bool {
    matches!(p, "default" | "start" | "end")
}

pub fn compute_rev(exists: bool, content: &str) -> String {
    if !exists {
        return "missing".into();
    }
    Sha256::digest(content.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn override_shadow_path(agent_dir: &Path) -> Option<String> {
    let path = agent_dir.join("AGENTS.override.md");
    path.is_file().then(|| path.to_string_lossy().into_owned())
}

fn update_config(
    store: &JsonStore<Config>,
    placement: Option<String>,
    reinforce_cwd: Option<bool>,
) -> Result<Config, String> {
    store
        .try_update(|cfg| -> Result<bool, String> {
            let mut changed = false;
            if let Some(p) = placement {
                if !is_valid_placement(&p) {
                    return Err("placement must be default, start, or end".into());
                }
                if cfg.placement != p {
                    cfg.placement = p;
                    changed = true;
                }
            }
            if let Some(r) = reinforce_cwd {
                if cfg.reinforce_cwd != r {
                    cfg.reinforce_cwd = r;
                    changed = true;
                }
            }
            Ok(changed)
        })
        .map_err(|e| match e {
            UpdateError::Reject(msg) => msg,
            UpdateError::Io(err) => format!("could not save AGENTS.md settings: {err}"),
        })
}

pub struct AgentsMd {
    store: JsonStore<Config>,
    file_io: Mutex<()>,
}

impl Default for AgentsMd {
    fn default() -> Self {
        Self {
            store: JsonStore::load_checked(
                crate::config::cache_dir().join(CONFIG_FILE),
                false,
                true,
                |c: &Config| is_valid_placement(&c.placement),
            ),
            file_io: Mutex::new(()),
        }
    }
}

impl AgentsMd {
    pub fn config_file(&self) -> &Path {
        self.store.file()
    }

    pub fn agents_path(&self) -> PathBuf {
        crate::config::agent_dir().join("AGENTS.md")
    }

    pub fn config(&self) -> Config {
        self.store.get()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsView {
    pub path: String,
    pub exists: bool,
    pub content: String,
    pub bytes: usize,
    pub rev: String,
    pub placement: String,
    pub reinforce_cwd: bool,
    pub shadowed_by: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PutRequest {
    pub content: Option<String>,
    pub rev: Option<String>,
    pub overwrite: Option<bool>,
    pub placement: Option<String>,
    pub reinforce_cwd: Option<bool>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ConflictBody {
    error: &'static str,
    rev: String,
    exists: bool,
    content: String,
    bytes: usize,
}

enum PutError {
    Conflict(ConflictBody),
    Internal(String),
}

fn read_agents_file(path: &Path) -> Result<(bool, String), String> {
    match fs::metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                return Err(format!("not a regular file: {}", path.display()));
            }
            if meta.len() as usize > MAX_BYTES {
                return Err(format!("AGENTS.md exceeds the {} KiB limit", MAX_BYTES / 1024));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((false, String::new())),
        Err(e) => return Err(format!("could not inspect AGENTS.md: {e}")),
    }
    match fs::read_to_string(path) {
        Ok(text) => Ok((true, text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((false, String::new())),
        Err(e) => Err(format!("could not read AGENTS.md: {e}")),
    }
}

fn write_agents_file(path: &Path, content: &str) -> Result<(), String> {
    if content.len() > MAX_BYTES {
        return Err(format!("AGENTS.md exceeds the {} KiB limit", MAX_BYTES / 1024));
    }
    // Preserve dotfiles symlinks by writing atomically to the resolved target.
    let real = crate::persist::resolve_symlink_target(path);
    let mode = fs::metadata(&real).ok().map(|m| m.permissions());
    crate::config::atomic_write_with_mode(&real, content.as_bytes(), mode, false)
        .map_err(|e| format!("could not save AGENTS.md: {e}"))
}

fn build_view(svc: &AgentsMd) -> Result<AgentsView, String> {
    let dir = crate::config::agent_dir();
    let path = dir.join("AGENTS.md");
    let (exists, content) = read_agents_file(&path)?;
    let bytes = content.len();
    let rev = compute_rev(exists, &content);
    let cfg = svc.config();
    Ok(AgentsView {
        path: path.to_string_lossy().into_owned(),
        exists,
        content,
        bytes,
        rev,
        placement: cfg.placement,
        reinforce_cwd: cfg.reinforce_cwd,
        shadowed_by: override_shadow_path(&dir),
    })
}

pub async fn get(State(app): State<Arc<AppState>>) -> Response {
    let app2 = app.clone();
    match tokio::task::spawn_blocking(move || build_view(&app2.services.agents_md)).await {
        Ok(Ok(view)) => Json(view).into_response(),
        Ok(Err(msg)) => fail(StatusCode::INTERNAL_SERVER_ERROR, msg),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "failed to read AGENTS.md"),
    }
}

pub async fn put(State(app): State<Arc<AppState>>, Json(req): Json<PutRequest>) -> Response {
    if let Some(ref p) = req.placement {
        if !is_valid_placement(p) {
            return fail(StatusCode::BAD_REQUEST, "placement must be default, start, or end");
        }
    }
    if let Some(ref c) = req.content {
        if c.len() > MAX_BYTES {
            return fail(StatusCode::BAD_REQUEST, "AGENTS.md exceeds the 512 KiB limit");
        }
    }
    let app2 = app.clone();
    match tokio::task::spawn_blocking(move || -> Result<AgentsView, PutError> {
        let svc = &app2.services.agents_md;
        if let Some(content) = req.content {
            let _g = lock(&svc.file_io);
            let path = svc.agents_path();
            if let Some(ref expected) = req.rev {
                if !req.overwrite.unwrap_or(false) {
                    let (exists, cur_content) = read_agents_file(&path).map_err(PutError::Internal)?;
                    let cur_rev = compute_rev(exists, &cur_content);
                    if expected != &cur_rev {
                        return Err(PutError::Conflict(ConflictBody {
                            error: "AGENTS.md changed on disk",
                            rev: cur_rev,
                            exists,
                            bytes: cur_content.len(),
                            content: cur_content,
                        }));
                    }
                }
            }
            write_agents_file(&path, &content).map_err(PutError::Internal)?;
        }
        if req.placement.is_some() || req.reinforce_cwd.is_some() {
            update_config(&svc.store, req.placement, req.reinforce_cwd)
                .map_err(PutError::Internal)?;
        }
        build_view(svc).map_err(PutError::Internal)
    })
    .await
    {
        Ok(Ok(view)) => Json(view).into_response(),
        Ok(Err(PutError::Conflict(body))) => (StatusCode::CONFLICT, Json(body)).into_response(),
        Ok(Err(PutError::Internal(msg))) => fail(StatusCode::INTERNAL_SERVER_ERROR, msg),
        Err(_) => fail(StatusCode::INTERNAL_SERVER_ERROR, "failed to save AGENTS.md"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::TempDir;

    fn temp_dir(tag: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!(
            "pi-oven-agents-md-{tag}-{}-{}",
            std::process::id(),
            crate::config::random_hex(4)
        ));
        TempDir::create_private(dir).unwrap()
    }

    #[test]
    fn placement_validation() {
        assert!(is_valid_placement("default"));
        assert!(is_valid_placement("start"));
        assert!(is_valid_placement("end"));
        assert!(!is_valid_placement(""));
        assert!(!is_valid_placement("top"));
        assert!(!is_valid_placement("START"));
    }

    #[test]
    fn compute_rev_missing_and_sha256() {
        assert_eq!(compute_rev(false, ""), "missing");
        assert_eq!(compute_rev(false, "ignored"), "missing");
        assert_eq!(
            compute_rev(true, ""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            compute_rev(true, "abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let utf8 = compute_rev(true, "# 전역 지침\n");
        assert_eq!(utf8.len(), 64);
        assert!(utf8.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        assert_eq!(utf8, compute_rev(true, "# 전역 지침\n"));
        assert_ne!(utf8, compute_rev(true, "# 전역 지침"));
    }

    #[test]
    fn override_shadow_detection() {
        let td = temp_dir("shadow");
        assert_eq!(override_shadow_path(td.path()), None);

        fs::write(td.path().join("AGENTS.md"), "# base\n").unwrap();
        assert_eq!(override_shadow_path(td.path()), None);

        // A directory named AGENTS.override.md is not a regular file.
        let override_path = td.path().join("AGENTS.override.md");
        fs::create_dir(&override_path).unwrap();
        assert_eq!(override_shadow_path(td.path()), None);
        fs::remove_dir(&override_path).unwrap();

        fs::write(&override_path, "# override\n").unwrap();
        assert_eq!(
            override_shadow_path(td.path()),
            Some(override_path.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn config_partial_updates_preserve_fields() {
        let td = temp_dir("cfg");
        let file = td.path().join("agents-md.json");
        let store = JsonStore::load_checked(file.clone(), false, true, |c: &Config| {
            is_valid_placement(&c.placement)
        });
        assert_eq!(store.get(), Config { placement: "default".into(), reinforce_cwd: false });

        // Update only reinforce_cwd -> placement stays "default".
        let cfg = update_config(&store, None, Some(true)).unwrap();
        assert_eq!(cfg, Config { placement: "default".into(), reinforce_cwd: true });
        let raw: serde_json::Value =
            serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["placement"], "default");
        assert_eq!(raw["reinforceCwd"], true);

        // Update only placement -> reinforce_cwd stays true.
        let cfg = update_config(&store, Some("end".into()), None).unwrap();
        assert_eq!(cfg, Config { placement: "end".into(), reinforce_cwd: true });

        // Update only reinforce_cwd back to false -> placement stays "end".
        let cfg = update_config(&store, None, Some(false)).unwrap();
        assert_eq!(cfg, Config { placement: "end".into(), reinforce_cwd: false });

        // Invalid placement is rejected without clobbering existing fields.
        assert!(update_config(&store, Some("middle".into()), Some(true)).is_err());
        assert_eq!(store.get(), Config { placement: "end".into(), reinforce_cwd: false });

        // Reloading from disk preserves both fields.
        let reloaded = JsonStore::load_checked(file, false, true, |c: &Config| {
            is_valid_placement(&c.placement)
        });
        assert_eq!(reloaded.get(), Config { placement: "end".into(), reinforce_cwd: false });

        // Legacy file with only `placement` defaults `reinforce_cwd` to false.
        let legacy_file = td.path().join("legacy.json");
        fs::write(&legacy_file, r#"{"placement":"start"}"#).unwrap();
        let legacy = JsonStore::load_checked(legacy_file, false, true, |c: &Config| {
            is_valid_placement(&c.placement)
        });
        assert_eq!(legacy.get(), Config { placement: "start".into(), reinforce_cwd: false });
    }

    #[test]
    fn read_write_roundtrip_and_missing() {
        let td = temp_dir("rw");
        let file = td.path().join("AGENTS.md");
        let (exists, content) = read_agents_file(&file).unwrap();
        assert!(!exists);
        assert!(content.is_empty());

        let body = "# 전역 지침\n\n- 반말로 답해.\n";
        write_agents_file(&file, body).unwrap();
        let (exists, content) = read_agents_file(&file).unwrap();
        assert!(exists);
        assert_eq!(content, body);
    }

    #[test]
    fn rejects_oversized_content() {
        let td = temp_dir("size");
        let file = td.path().join("AGENTS.md");
        let huge = "a".repeat(MAX_BYTES + 1);
        assert!(write_agents_file(&file, &huge).is_err());
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn preserves_symlink_when_writing() {
        let td = temp_dir("sym");
        let real = td.path().join("real-agents.md");
        let link = td.path().join("AGENTS.md");
        fs::write(&real, "old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        write_agents_file(&link, "updated").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "updated");
    }
}
