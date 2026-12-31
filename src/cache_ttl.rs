//! Claude's prompt cache for one hour instead of five minutes (Settings → Auto → Claude cache).
//!
//! pi keeps Claude's cache for 5 minutes unless it starts with `PI_CACHE_RETENTION=long`; then every cache entry
//! lives an hour, as in Claude Code. On by default.
//!
//! pi reads the variable when it starts, so a change applies to the sessions opened after it. A value already in
//! the server's environment wins and the switch only shows it.

use axum::{extract::State, http::StatusCode, response::{IntoResponse, Response}, Json};
use std::sync::Arc;

use crate::{api::fail, persist::BoolSetting, AppState};

pub const VAR: &str = "PI_CACHE_RETENTION";
const FILE: &str = "claude-cache-1h";

pub struct CacheTtl {
    on: BoolSetting,
}

impl Default for CacheTtl {
    fn default() -> Self {
        Self { on: BoolSetting::load_cache(FILE, true) }
    }
}

impl CacheTtl {
    /// What the server was started with, if anything (then the switch does nothing).
    fn from_env() -> Option<String> {
        std::env::var(VAR).ok().filter(|v| !v.is_empty())
    }

    /// The value to give a new pi, or `None` to leave its environment as it is.
    pub fn for_pi(&self) -> Option<&'static str> {
        (Self::from_env().is_none() && self.on.get()).then_some("long")
    }

    fn view(&self) -> serde_json::Value {
        match Self::from_env() {
            Some(v) => serde_json::json!({ "enabled": v == "long", "fromEnv": true }),
            None => serde_json::json!({ "enabled": self.on.get(), "fromEnv": false }),
        }
    }
}

#[derive(serde::Deserialize)]
pub struct Set {
    enabled: bool,
}

pub async fn get(State(app): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(app.services.cache_ttl.view())
}

pub async fn set(State(app): State<Arc<AppState>>, Json(req): Json<Set>) -> Response {
    let app2 = app.clone();
    match tokio::task::spawn_blocking(move || app2.services.cache_ttl.on.set(req.enabled)).await {
        Ok(Ok(())) => Json(app.services.cache_ttl.view()).into_response(),
        _ => fail(StatusCode::INTERNAL_SERVER_ERROR, "could not save the setting"),
    }
}
