//! Adding models to pi: the providers in pi's own `models.json` (an endpoint address, an API style, a key, and the
//! models behind it). The file is pi's; this only edits what it is asked to and leaves everything else in it as it was.
//! The key is written the way pi reads it (a literal, `$ENV_NAME`, or `!command`) and is never sent back: the page
//! gets a hint of it, enough to recognise which key is there.

mod probe;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{api::fail, AppState};

pub use probe::probe;

static LOCK: Mutex<()> = Mutex::new(());

/// What pi can talk to. (pi has more; these are the ones worth typing an address for.)
const APIS: &[&str] = &[
    "openai-completions",
    "openai-responses",
    "anthropic-messages",
    "google-generative-ai",
];

fn models_path() -> PathBuf {
    crate::config::agent_dir().join("models.json")
}

pub(super) type Bad = (StatusCode, String);

pub(super) fn bad(m: impl Into<String>) -> Bad {
    (StatusCode::BAD_REQUEST, m.into())
}

fn read_at(path: &Path) -> Result<Value, Bad> {
    let text = crate::persist::read_text_strip_bom(path)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&text).map_err(|e| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            tr!(
                format!("models.json을 읽을 수 없습니다: {e}"),
                format!("cannot read models.json: {e}")
            ),
        )
    })
}

pub(super) fn read() -> Result<Value, Bad> {
    let real = crate::persist::resolve_symlink_target(&models_path());
    read_at(&real)
}

/// `thinkingLevelMap`: pi only lists xhigh and max when the model maps them, so the form writes exactly
/// those two keys (checked → a value, unchecked → gone) and leaves hand-written values for other levels.
fn set_levels(o: &mut Map<String, Value>, xhigh: bool, max: bool) {
    if !o.get("thinkingLevelMap").is_some_and(|v| v.is_object()) {
        o.insert("thinkingLevelMap".into(), Value::Object(Map::new()));
    }
    let map = o
        .get_mut("thinkingLevelMap")
        .and_then(|v| v.as_object_mut())
        .unwrap();
    if xhigh {
        map.insert("xhigh".into(), json!("xhigh"));
    } else {
        map.remove("xhigh");
    }
    if max {
        map.insert("max".into(), json!("max"));
    } else {
        map.remove("max");
    }
    if map.is_empty() {
        let _ = o.remove("thinkingLevelMap");
    }
}

/// One backup of the previous file, then the new one by rename so pi never reads half of it.
fn write_at(path: &Path, doc: &Value) -> Result<(), Bad> {
    let io = |e: std::io::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    let mut text = serde_json::to_string_pretty(doc)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    text.push('\n');
    crate::config::atomic_write_with_backup(path, text.as_bytes(), None, true).map_err(io)
}

fn key_hint(key: &Value) -> Value {
    let Some(k) = key.as_str().filter(|k| !k.is_empty()) else {
        return json!({ "kind": "none" });
    };
    if let Some(var) = k.strip_prefix('$') {
        return json!({ "kind": "env", "hint": format!("${var}") }); // a variable's name is not a secret
    }
    if k.starts_with('!') {
        return json!({ "kind": "command", "hint": tr!("명령의 출력", "command output") });
    }
    let chars: Vec<char> = k.chars().collect();
    let hint = if chars.len() <= 8 {
        "•".repeat(chars.len())
    } else {
        format!(
            "{}••••{}",
            chars[..3].iter().collect::<String>(),
            chars[chars.len() - 2..].iter().collect::<String>()
        )
    };
    json!({ "kind": "literal", "hint": hint })
}

pub async fn list() -> Response {
    let res = crate::lang::spawn_blocking(move || {
        let _guard = crate::util::lock(&LOCK);
        let doc = read()?;
        let providers: Vec<Value> = doc["providers"]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(name, p)| {
                        let models: Vec<Value> = p["models"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .map(|m| json!({
                                        "id": m["id"], "name": m["name"], "reasoning": m["reasoning"].as_bool().unwrap_or(false),
                                        "image": m["input"].as_array().is_some_and(|i| i.iter().any(|x| x == "image")),
                                        "contextWindow": m["contextWindow"], "maxTokens": m["maxTokens"],
                                        "xhigh": !m["thinkingLevelMap"]["xhigh"].is_null(),
                                        "max": !m["thinkingLevelMap"]["max"].is_null(),
                                    }))
                                    .collect()
                            })
                            .unwrap_or_default();
                        json!({ "name": name, "baseUrl": p["baseUrl"], "api": p["api"], "key": key_hint(&p["apiKey"]), "models": models })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok::<_, Bad>(json!({ "path": models_path().to_string_lossy(), "providers": providers, "apis": APIS }))
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err((c, m))) => fail(c, m),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct ModelSpec {
    id: String,
    name: Option<String>,
    #[serde(default)]
    reasoning: bool,
    #[serde(default)]
    image: bool,
    /// `thinkingLevelMap` keys: without them pi's level list stops at `high`.
    #[serde(default)]
    xhigh: bool,
    #[serde(default)]
    max: bool,
    #[serde(rename = "contextWindow")]
    context_window: Option<u64>,
    #[serde(rename = "maxTokens")]
    max_tokens: Option<u64>,
}

#[derive(Deserialize)]
pub struct Upsert {
    provider: String,
    #[serde(rename = "baseUrl")]
    base_url: String,
    api: String,
    /// None keeps the key that is there; an empty string takes it away.
    #[serde(rename = "apiKey")]
    api_key: Option<String>,
    model: Option<ModelSpec>,
}

fn plain(s: &str, what: &str, max: usize) -> Result<(), Bad> {
    if s.trim().is_empty() || s.chars().count() > max || s.chars().any(char::is_control) {
        return Err(bad(tr!(
            format!("{what}이(가) 비었거나 올바르지 않습니다."),
            format!("{what} is empty or not valid.")
        )));
    }
    Ok(())
}

pub(super) fn check_url(u: &str) -> Result<(), Bad> {
    let rest = u
        .strip_prefix("http://")
        .or_else(|| u.strip_prefix("https://"))
        .ok_or_else(|| {
            bad(tr!(
                "주소는 http:// 또는 https:// 로 시작해야 합니다.",
                "The address must start with http:// or https://."
            ))
        })?;
    if rest.is_empty()
        || rest.starts_with('/')
        || u.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(bad(tr!(
            "주소가 올바르지 않습니다.",
            "The address is not valid."
        )));
    }
    Ok(())
}

pub async fn upsert(State(app): State<Arc<AppState>>, Json(req): Json<Upsert>) -> Response {
    let provider_name = req.provider.trim().to_owned();
    if let Err((c, m)) = plain(&provider_name, tr!("제공자 이름", "The provider name"), 64) {
        return fail(c, m);
    }
    if !provider_name.chars().all(|c| c.is_alphanumeric() || " ._-".contains(c)) {
        return fail(
            StatusCode::BAD_REQUEST,
            tr!(
                "제공자 이름에는 글자, 숫자, 공백, . _ - 만 쓸 수 있습니다.",
                "A provider name may only use letters, digits, spaces and . _ -"
            ),
        );
    }
    if let Err((c, m)) = check_url(req.base_url.trim()) {
        return fail(c, m);
    }
    if !APIS.contains(&req.api.as_str()) {
        return fail(StatusCode::BAD_REQUEST, tr!("지원하지 않는 API 방식입니다.", "That API type is not supported."));
    }
    if let Some(k) = &req.api_key {
        if k.chars().any(char::is_control) || k.len() > 2000 {
            return fail(StatusCode::BAD_REQUEST, tr!("API 키가 올바르지 않습니다.", "The API key is not valid."));
        }
    }
    if let Some(m) = &req.model {
        if let Err((c, msg)) = plain(&m.id, tr!("모델 ID", "The model ID"), 200) {
            return fail(c, msg);
        }
        if let Some(n) = &m.name {
            if let Err((c, msg)) = plain(n, tr!("표시 이름", "The display name"), 200) {
                return fail(c, msg);
            }
        }
        for (v, what) in [
            (m.context_window, tr!("컨텍스트 창", "The context window")),
            (m.max_tokens, tr!("최대 출력 토큰", "The max output tokens")),
        ] {
            if v.is_some_and(|v| v == 0 || v > 100_000_000) {
                return fail(
                    StatusCode::BAD_REQUEST,
                    tr!(format!("{what}이(가) 올바르지 않습니다."), format!("{what} is not valid.")),
                );
            }
        }
    }
    let p_for_bg = provider_name.clone();
    let res = crate::lang::spawn_blocking(move || -> Result<Option<String>, Bad> {
        let _guard = crate::util::lock(&LOCK);
        let path = models_path();
        crate::persist::with_pi_config_err(&path, "models.json", |e| (StatusCode::CONFLICT, e), |real| {
            let mut doc = read_at(real)?;
            let root = doc
                .as_object_mut()
                .ok_or_else(|| bad(tr!("models.json의 최상위가 객체가 아닙니다.", "The top of models.json is not an object.")))?;
            let providers = root
                .entry("providers")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| bad(tr!("models.json의 providers가 객체가 아닙니다.", "providers in models.json is not an object.")))?;
            let p = providers
                .entry(p_for_bg)
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| bad(tr!("이 제공자 항목이 객체가 아닙니다.", "This provider entry is not an object.")))?;
            p.insert("baseUrl".into(), json!(req.base_url.trim()));
            p.insert("api".into(), json!(req.api));
            match req.api_key.as_deref() {
                None => {}
                Some("") => {
                    p.remove("apiKey");
                }
                Some(k) => {
                    p.insert("apiKey".into(), json!(k));
                }
            }
            let mut new_xhigh = false;
            if let Some(m) = &req.model {
                let mut entry = Map::new();
                entry.insert("id".into(), json!(m.id.trim()));
                if let Some(n) = &m.name {
                    entry.insert("name".into(), json!(n.trim()));
                }
                entry.insert("reasoning".into(), json!(m.reasoning));
                entry.insert(
                    "input".into(),
                    if m.image { json!(["text", "image"]) } else { json!(["text"]) },
                );
                if let Some(v) = m.context_window {
                    entry.insert("contextWindow".into(), json!(v));
                }
                if let Some(v) = m.max_tokens {
                    entry.insert("maxTokens".into(), json!(v));
                }
                let models = p
                    .entry("models")
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .ok_or_else(|| bad(tr!("이 제공자의 models가 목록이 아닙니다.", "This provider's models is not a list.")))?;
                // the same id replaces: fields set by hand that this form does not know (compat, cost, …) stay
                match models.iter_mut().find(|x| x["id"] == m.id.trim()) {
                    Some(old) => {
                        if let Some(o) = old.as_object_mut() {
                            for k in ["name", "contextWindow", "maxTokens"] {
                                if !entry.contains_key(k) {
                                    o.remove(k);
                                }
                            }
                            for (k, v) in entry {
                                o.insert(k, v);
                            }
                            set_levels(o, m.xhigh, m.max);
                        }
                    }
                    None => {
                        set_levels(&mut entry, m.xhigh, m.max);
                        new_xhigh = m.xhigh;
                        models.push(Value::Object(entry));
                    }
                }
            }
            write_at(real, &doc)?;
            Ok(new_xhigh.then(|| req.model.as_ref().unwrap().id.trim().to_owned()))
        })
    })
    .await;
    match res {
        Ok(Ok(Some(id))) => {
            let prefs = app.services.prefs.clone();
            let p_name = provider_name.clone();
            let _ = tokio::task::spawn_blocking(move || prefs.apply(&p_name, &[id], Some(Some("xhigh")), None, None)).await;
            app.runtimes.models_changed().await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(Ok(None)) => {
            app.runtimes.models_changed().await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(Err((c, m))) => fail(c, m),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
pub struct Remove {
    provider: String,
    model: Option<String>,
}

/// A model, or (with no model named) a whole provider.
pub async fn remove(State(app): State<Arc<AppState>>, Query(q): Query<Remove>) -> Response {
    let res = crate::lang::spawn_blocking(move || -> Result<(), Bad> {
        let _guard = crate::util::lock(&LOCK);
        let path = models_path();
        crate::persist::with_pi_config_err(&path, "models.json", |e| (StatusCode::CONFLICT, e), |real| {
            let mut doc = read_at(real)?;
            let providers = doc["providers"]
                .as_object_mut()
                .ok_or_else(|| (StatusCode::NOT_FOUND, tr!("제공자가 없습니다.", "No such provider.").into()))?;
            match &q.model {
                None => {
                    if providers.remove(&q.provider).is_none() {
                        return Err((StatusCode::NOT_FOUND, tr!("제공자가 없습니다.", "No such provider.").into()));
                    }
                }
                Some(id) => {
                    let models = providers
                        .get_mut(&q.provider)
                        .and_then(|p| p["models"].as_array_mut())
                        .ok_or_else(|| (StatusCode::NOT_FOUND, tr!("모델이 없습니다.", "No such model.").into()))?;
                    let before = models.len();
                    models.retain(|m| m["id"] != id.as_str());
                    if models.len() == before {
                        return Err((StatusCode::NOT_FOUND, tr!("모델이 없습니다.", "No such model.").into()));
                    }
                }
            }
            write_at(real, &doc)
        })
    })
    .await;
    match res {
        Ok(Ok(())) => {
            app.runtimes.models_changed().await;
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(Err((c, m))) => fail(c, m),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}
