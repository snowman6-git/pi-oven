//! Identifying OAuth accounts (ChatGPT JWT offline, Claude profile endpoint) and refreshing inactive tokens safely.

use serde_json::Value;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};

use super::store::{agent_dir, read_auth_async, same_sign_in, Store, Who};
use crate::util::{b64url, lock};

const PROFILE: &str = "https://api.anthropic.com/api/oauth/profile";

/// Per-account async lock so concurrent callers never double-refresh a single-use OAuth refresh token.
#[derive(Default)]
pub(crate) struct RefreshLocks(Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>);

impl RefreshLocks {
    pub(crate) fn for_account(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = lock(&self.0);
        if map.len() > 128 {
            map.retain(|_, v| Arc::strong_count(v) > 1);
        }
        map.entry(id.to_owned()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
    }
}

/// ChatGPT: the access token is a JWT that says who and which plan.
pub(crate) fn who_openai(cred: &Value) -> Option<Who> {
    let payload = cred["access"].as_str()?.split('.').nth(1)?;
    let c: Value = serde_json::from_slice(&b64url(payload)?).ok()?;
    let auth = &c["https://api.openai.com/auth"];
    let key = auth["chatgpt_account_user_id"].as_str().or(auth["user_id"].as_str()).or(c["sub"].as_str())?.to_owned();
    let profile = &c["https://api.openai.com/profile"];
    Some(Who {
        key,
        email: profile["email"].as_str().map(str::to_owned),
        name: profile["name"].as_str().map(str::to_owned),
        plan: auth["chatgpt_plan_type"].as_str().map(str::to_owned),
    })
}

/// Claude: ask its profile (the token is fresh: pi just printed it).
async fn who_anthropic(token: &str) -> Option<Who> {
    let (code, body, _) = crate::usage::get(PROFILE, &format!("Authorization: Bearer {token}\nanthropic-beta: oauth-2025-04-20\n")).await.ok()?;
    if code == 429 {
        tracing::info!("accounts: anthropic profile returned HTTP 429");
        return None;
    }
    if code != 200 {
        return None;
    }
    let v: Value = serde_json::from_str(&body).ok()?;
    let a = &v["account"];
    let plan = if a["has_claude_max"].as_bool() == Some(true) {
        Some("max".to_owned())
    } else if a["has_claude_pro"].as_bool() == Some(true) {
        Some("pro".to_owned())
    } else {
        v["organization"]["organization_type"].as_str().map(str::to_owned)
    };
    Some(Who {
        key: a["uuid"].as_str()?.to_owned(),
        email: a["email"].as_str().map(str::to_owned),
        name: a["display_name"].as_str().map(str::to_owned),
        plan,
    })
}

/// A fresh token for `provider` from pi, in `dir` (another agent folder) or pi's own.
pub(crate) async fn token_in(pi_bin: &str, provider: &str, dir: Option<&Path>) -> Option<String> {
    crate::proc::pi_bearer_token(pi_bin, provider, dir).await
}

/// Who signed in to `provider` in `dir`, and that sign-in as it stands after pi refreshed it.
pub(crate) async fn who_in(pi_bin: &str, provider: &str, dir: Option<&Path>) -> Option<(Who, Value)> {
    let folder = dir.map(Path::to_path_buf).unwrap_or_else(agent_dir);
    if provider == "openai-codex" {
        let cred = read_auth_async(folder).await[provider].clone();
        return who_openai(&cred).map(|w| (w, cred));
    }
    let token = token_in(pi_bin, provider, dir).await?;
    let who = who_anthropic(&token).await?;
    Some((who, read_auth_async(folder).await[provider].clone()))
}

/// Match `auth.json`'s sign-in for `provider` against `store` without any network call (by refresh token or OpenAI JWT).
pub(crate) fn match_local_account(store: &Store, provider: &str, cred: &Value) -> Option<String> {
    if !cred.is_object() || cred["type"] != "oauth" {
        return None;
    }
    if let Some(a) = store.accounts.iter().find(|a| a.provider == provider && same_sign_in(&a.cred, cred)) {
        return Some(a.id.clone());
    }
    if provider == "openai-codex" {
        let id = format!("{provider}:{}", who_openai(cred)?.key);
        if store.accounts.iter().any(|a| a.id == id) {
            return Some(id);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_a_chatgpt_token_without_the_network() {
        let payload = r#"{"sub":"s","https://api.openai.com/auth":{"chatgpt_account_user_id":"u1","chatgpt_plan_type":"plus"},"https://api.openai.com/profile":{"email":"a@b.c"}}"#;
        let enc = |b: &[u8]| {
            const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
            let mut s = String::new();
            for ch in b.chunks(3) {
                let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
                for i in 0..=ch.len() {
                    s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
                }
            }
            s
        };
        let cred = json!({ "access": format!("h.{}.s", enc(payload.as_bytes())) });
        let w = who_openai(&cred).unwrap();
        assert_eq!((w.key.as_str(), w.email.as_deref(), w.plan.as_deref()), ("u1", Some("a@b.c"), Some("plus")));
    }
}
