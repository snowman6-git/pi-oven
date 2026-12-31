//! Add-on for the pi package `pi-lens`: whether it may add its findings to each request (Settings → Auto → pi-lens).
//!
//! Off by default. pi reads the variable when it starts, so a change applies to sessions started after it. A value
//! already in the server's environment wins and the switch only shows it.

use axum::{extract::State, http::StatusCode, response::{IntoResponse, Response}, Json};
use std::sync::Arc;

use crate::{api::fail, persist::BoolSetting, AppState};

pub const VAR: &str = "PI_LENS_NO_CONTEXT_INJECTION";
const FILE: &str = "lens-context";

pub struct Lens {
    inject: BoolSetting,
}

impl Default for Lens {
    fn default() -> Self {
        Self { inject: BoolSetting::load_cache(FILE, false) }
    }
}

impl Lens {
    /// What the server was started with, if anything (then the switch does nothing).
    fn from_env() -> Option<String> {
        std::env::var(VAR).ok().filter(|v| !v.is_empty())
    }

    /// The value to give a new pi, or `None` to leave its environment as it is.
    pub fn for_pi(&self) -> Option<&'static str> {
        (Self::from_env().is_none() && !self.inject.get()).then_some("1")
    }

    fn view(&self) -> serde_json::Value {
        match Self::from_env() {
            Some(v) => serde_json::json!({ "inject": !matches!(v.as_str(), "1" | "true"), "fromEnv": true }),
            None => serde_json::json!({ "inject": self.inject.get(), "fromEnv": false }),
        }
    }
}

#[derive(serde::Deserialize)]
pub struct Set {
    inject: bool,
}

pub async fn get(State(app): State<Arc<AppState>>) -> Json<serde_json::Value> {
    Json(app.services.lens.view())
}

pub async fn set(State(app): State<Arc<AppState>>, Json(req): Json<Set>) -> Response {
    let app2 = app.clone();
    match tokio::task::spawn_blocking(move || app2.services.lens.inject.set(req.inject)).await {
        Ok(Ok(())) => Json(app.services.lens.view()).into_response(),
        _ => fail(StatusCode::INTERNAL_SERVER_ERROR, "could not save the setting"),
    }
}
