//! On-disk storage for pi-oven's multi-account store (`pi-oven-accounts.json`) and pi's `auth.json`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::{limits::Provider, util::now_ms};

pub const PROVIDERS: [&str; 2] = [Provider::Anthropic.as_str(), Provider::OpenAiCodex.as_str()];

pub(crate) fn agent_dir() -> PathBuf {
    crate::config::agent_dir()
}

pub(crate) fn store_path() -> PathBuf {
    agent_dir().join("pi-oven-accounts.json")
}

pub(crate) fn numbers_file() -> PathBuf {
    crate::config::cache_dir().join("account-limits.json")
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    /// `<provider>:<the provider's own id of the person>`
    pub id: String,
    pub provider: String,
    pub email: Option<String>,
    pub name: Option<String>,
    pub plan: Option<String>,
    pub saved_at: u64,
    /// Ran into a limit that resets then (ms); a swap passes it over until then.
    #[serde(default)]
    pub limited_until: Option<u64>,
    /// When the 429 / limit mark above was recorded (ms): only numbers fetched strictly after this time (and with
    /// `!limit_reached`) may clear `limited_until`.
    #[serde(default)]
    pub limited_at: Option<u64>,
    /// The sign-in as pi stores it. Never sent to the page.
    pub(crate) cred: Value,
}

/// Another provider Baton Touch may hand over to, and the model to use there.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Target {
    pub provider: String,
    pub model: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Store {
    #[serde(default)]
    pub(crate) baton_touch: Option<bool>,
    /// When no account of the same provider is left: hand over to another provider (off unless turned on).
    #[serde(default)]
    pub(crate) cross_provider: Option<bool>,
    /// Which other providers, in order of preference.
    #[serde(default)]
    pub(crate) targets: Vec<Target>,
    /// After handing over to another provider: go back to the model it came from once that plan has reset (on unless
    /// turned off).
    #[serde(default)]
    pub(crate) return_home: Option<bool>,
    #[serde(default)]
    pub(crate) accounts: Vec<Account>,
}

/// Who a sign-in belongs to.
pub(crate) struct Who {
    pub(crate) key: String,
    pub(crate) email: Option<String>,
    pub(crate) name: Option<String>,
    pub(crate) plan: Option<String>,
}

pub(crate) fn write_private(path: &Path, text: &str) -> Result<(), String> {
    crate::config::atomic_write(path, text.as_bytes(), true).map_err(|e| e.to_string())
}

pub(crate) fn try_read_store() -> Result<Store, String> {
    let real = crate::persist::resolve_symlink_target(&store_path());
    let t = crate::persist::read_text_strip_bom(&real)
        .map_err(|e| format!("could not read pi-oven-accounts.json: {e}"))?;
    if t.trim().is_empty() {
        return Ok(Store::default());
    }
    serde_json::from_str(&t).map_err(|e| format!("pi-oven-accounts.json is not valid JSON: {e}"))
}

pub(crate) fn read_store() -> Store {
    try_read_store().unwrap_or_default()
}

pub(crate) fn save_store(s: &Store) -> Result<(), String> {
    write_private(&store_path(), &serde_json::to_string_pretty(s).map_err(|e| e.to_string())?)
}

pub(crate) async fn try_read_store_async() -> Result<Store, String> {
    tokio::task::spawn_blocking(try_read_store)
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) async fn read_store_async() -> Store {
    tokio::task::spawn_blocking(read_store).await.unwrap_or_default()
}

pub(crate) async fn save_store_async(s: Store) -> Result<(), String> {
    tokio::task::spawn_blocking(move || save_store(&s))
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn read_auth(dir: &Path) -> Value {
    let real = crate::persist::resolve_symlink_target(&dir.join("auth.json"));
    crate::persist::read_text_strip_bom(&real)
        .ok()
        .filter(|t| !t.trim().is_empty())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}))
}

pub(crate) async fn read_auth_async(dir: PathBuf) -> Value {
    tokio::task::spawn_blocking(move || read_auth(&dir))
        .await
        .unwrap_or_else(|_| json!({}))
}

/// Put `cred` in `auth.json` under `provider`, keeping everything else in it.
fn write_auth_blocking(provider: &str, cred: &Value) -> Result<(), String> {
    let path = agent_dir().join("auth.json");
    crate::persist::with_pi_config(&path, "auth.json", |real| {
        // a file that cannot be read or parsed is left alone: writing over it would lose every other provider's sign-in
        let text = crate::persist::read_text_strip_bom(real)
            .map_err(|e| format!("could not read auth.json: {e}"))?;
        let mut auth = if text.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&text).map_err(|e| format!("auth.json is not valid JSON: {e}"))?
        };
        let obj = auth.as_object_mut().ok_or("auth.json is not an object")?;
        obj.insert(provider.to_owned(), cred.clone());
        write_private(real, &serde_json::to_string_pretty(&auth).map_err(|e| e.to_string())?)
    })
}

pub(crate) async fn write_auth(provider: &str, cred: &Value) -> Result<(), String> {
    let (provider, cred) = (provider.to_owned(), cred.clone());
    tokio::task::spawn_blocking(move || write_auth_blocking(&provider, &cred))
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) fn same_sign_in(a: &Value, b: &Value) -> bool {
    let r = |v: &Value| v["refresh"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    r(a).is_some() && r(a) == r(b)
}

pub(crate) fn upsert(store: &mut Store, provider: &str, who: Who, cred: Value) -> String {
    let id = format!("{provider}:{}", who.key);
    match store.accounts.iter_mut().find(|a| a.id == id) {
        Some(a) => {
            a.cred = cred;
            a.email = who.email.or(a.email.take());
            a.name = who.name.or(a.name.take());
            a.plan = who.plan.or(a.plan.take());
        }
        None => store.accounts.push(Account {
            id: id.clone(),
            provider: provider.to_owned(),
            email: who.email,
            name: who.name,
            plan: who.plan,
            saved_at: now_ms(),
            limited_until: None,
            limited_at: None,
            cred,
        }),
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_is_the_same_by_its_refresh_token() {
        assert!(same_sign_in(&json!({"refresh":"r1"}), &json!({"refresh":"r1","access":"x"})));
        assert!(!same_sign_in(&json!({"refresh":""}), &json!({"refresh":""})));
        assert!(!same_sign_in(&json!({}), &json!({})));
    }
}
