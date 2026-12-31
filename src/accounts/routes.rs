//! HTTP route handlers for `/api/accounts/*`.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

use super::store::Target;
use crate::{api::fail, util::now_ms, AppState};

pub async fn get(State(app): State<Arc<AppState>>) -> Json<Value> {
    Json(app.services.accounts.view(&app.pi_bin).await)
}

#[derive(Deserialize)]
pub struct IdReq {
    id: String,
}

pub async fn switch(State(app): State<Arc<AppState>>, Json(req): Json<IdReq>) -> Response {
    match app.services.accounts.switch(&app.pi_bin, &req.id, &app.services.limits).await {
        Ok(a) => {
            app.services.accounts.announce(None, &a);
            // Allow polling the switched account while preserving any active 429 backoff.
            app.services.usage.reset_gate(&a.provider);
            // For Claude, avoid burning /api/oauth/usage if the switched account already has recent valid numbers.
            let now = now_ms();
            let needs_poll = match app.services.limits.entry(&a.provider) {
                None => true,
                Some(e) if e.windows.is_empty() => true,
                Some(e) if e.windows.iter().any(|w| w.reset_at.is_some_and(|t| t <= now)) => true,
                Some(e) if a.provider == crate::usage::claude::PROVIDER => now.saturating_sub(e.at) > 10 * 60_000,
                Some(e) => now.saturating_sub(e.at) > 60_000,
            };
            if needs_poll {
                let _ = app.services.usage.poll(&app.pi_bin, &app.services.limits, true, Some(&a.provider)).await;
            }
            Json(app.services.accounts.view(&app.pi_bin).await).into_response()
        }
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

pub async fn remove(State(app): State<Arc<AppState>>, Json(req): Json<IdReq>) -> Response {
    match app.services.accounts.remove(&app.pi_bin, &req.id).await {
        Ok(()) => Json(app.services.accounts.view(&app.pi_bin).await).into_response(),
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatonReq {
    enabled: Option<bool>,
    cross_provider: Option<bool>,
    targets: Option<Vec<Target>>,
    return_home: Option<bool>,
}

pub async fn set_baton(State(app): State<Arc<AppState>>, Json(req): Json<BatonReq>) -> Response {
    if let Some(t) = &req.targets {
        let ok = |s: &str, n: usize| !s.is_empty() && s.len() <= n && !s.chars().any(char::is_control);
        if t.len() > 32 || !t.iter().all(|t| ok(&t.provider, 100) && ok(&t.model, 200)) {
            return fail(StatusCode::BAD_REQUEST, "bad provider list");
        }
    }
    let a = &app.services.accounts;
    match a.update_baton(req.enabled, req.cross_provider, req.return_home, req.targets).await {
        Ok(()) => Json(a.view(&app.pi_bin).await).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct LoginReq {
    provider: String,
}

pub async fn login_start(State(app): State<Arc<AppState>>, Json(req): Json<LoginReq>) -> Response {
    match app.services.accounts.login_start(&app.pi_bin, &req.provider).await {
        Ok(()) => {
            // the first lines (the address) come within a moment
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            Json(app.services.accounts.view(&app.pi_bin).await).into_response()
        }
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

#[derive(Deserialize)]
pub struct InputReq {
    text: String,
}

pub async fn login_input(State(app): State<Arc<AppState>>, Json(req): Json<InputReq>) -> Response {
    match app.services.accounts.login_input(&req.text).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => fail(StatusCode::CONFLICT, e),
    }
}

pub async fn login_cancel(State(app): State<Arc<AppState>>) -> Response {
    app.services.accounts.login_cancel().await;
    StatusCode::NO_CONTENT.into_response()
}
