//! Plan numbers and background polling for saved accounts not currently active in `auth.json`.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

use super::{
    baton::busy_until,
    oauth::{match_local_account, token_in},
    store::{
        agent_dir, numbers_file, read_auth, read_store, read_store_async, save_store, try_read_store,
        try_read_store_async, write_private, Account, PROVIDERS,
    },
    Accounts,
};
use crate::util::{lock, now_ms};

impl Accounts {
    /// Read the numbers kept from before a restart, and match `auth.json` locally so `self.current` is populated
    /// immediately without waiting for any network call.
    pub fn load_numbers(&self) {
        let store = read_store();
        let auth = read_auth(&agent_dir());
        let active_ids: BTreeSet<String> = {
            let mut cur = lock(&self.current);
            for p in PROVIDERS {
                if cur.contains_key(p) {
                    continue;
                }
                if let Some(id) = match_local_account(&store, p, &auth[p]) {
                    cur.insert(p.to_owned(), id);
                }
            }
            cur.values().cloned().collect()
        };
        let Some(map) = std::fs::read(numbers_file())
            .ok()
            .and_then(|b| serde_json::from_slice::<BTreeMap<String, (crate::limits::Entry, u64)>>(&b).ok())
        else {
            return;
        };
        let mut others = lock(&self.others);
        for (id, v) in map {
            if !active_ids.contains(&id) {
                others.entry(id).or_insert(v);
            }
        }
    }

    pub(crate) fn save_numbers(&self) {
        if cfg!(test) {
            return; // tests leave the real cache folder alone
        }
        let (others, io) = (self.others.clone(), self.numbers_io.clone());
        let flush = move || {
            let _io = lock(&io);
            let Ok(body) = serde_json::to_string(&*lock(&others)) else { return };
            if let Err(e) = write_private(&numbers_file(), &body) {
                tracing::warn!("could not keep the accounts' plan numbers: {e}");
            }
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn_blocking(flush);
        } else {
            flush();
        }
    }

    /// Put an account's fresh numbers in: kept unless that account went into use since they were asked for (then the
    /// numbers held for its provider are newer).
    fn keep_numbers(&self, id: &str, e: crate::limits::Entry, asked: u64) {
        let Some(e) = e.clean() else { return };
        if lock(&self.current).get(&e.provider).is_some_and(|c| c == id) {
            return;
        }
        let changed = {
            let mut others = lock(&self.others);
            let same = others.get(id).is_some_and(|(o, _)| {
                o.plan == e.plan && o.limit_reached == e.limit_reached && o.windows == e.windows && o.resets == e.resets && o.reset_kinds == e.reset_kinds
            });
            others.insert(id.to_owned(), (e, asked));
            !same
        };
        if changed {
            self.save_numbers();
            crate::events::changed("limits");
        }
    }

    /// Could Baton Touch hand `provider` over to another saved account now (it is on, and an account not in use is
    /// not busy according to `busy_until`)? Then a message is not held back for the plan in use.
    pub fn other_free(&self, provider: &str, now: u64) -> bool {
        let store = read_store();
        if !store.baton_touch.unwrap_or(true) {
            return false;
        }
        if store.accounts.iter().filter(|a| a.provider == provider).count() < 2 {
            return false;
        }
        let Some(current) = lock(&self.current).get(provider).cloned() else {
            return false;
        };
        let others = lock(&self.others);
        store
            .accounts
            .iter()
            .filter(|a| a.provider == provider && a.id != current)
            .any(|a| busy_until(a.limited_until, a.limited_at, others.get(&a.id).map(|(e, at)| (e, *at)), now).is_none_or(|t| t <= now))
    }

    /// All providers whose soonest active window reset after `after` among inactive accounts equals the minimum timestamp.
    pub fn next_reset_providers(&self, after: u64) -> Option<(u64, Vec<String>)> {
        let others = lock(&self.others);
        let soonest = others
            .values()
            .flat_map(|(e, _)| e.windows.iter().filter_map(|w| w.reset_at.filter(|t| *t > after)))
            .min()?;
        let mut providers: Vec<String> = others
            .values()
            .filter(|(e, _)| e.windows.iter().any(|w| w.reset_at == Some(soonest)))
            .map(|(e, _)| e.provider.clone())
            .collect();
        providers.sort();
        providers.dedup();
        Some((soonest, providers))
    }

    /// Ask for the plan numbers of the saved accounts not in use (only `only_provider` when given), sharing the same
    /// per-provider 429 backoff gate as active polling.
    pub async fn poll_others(&self, pi_bin: &str, usage: &crate::usage::Usage, only_provider: Option<&str>) {
        const GAP_CHATGPT: u64 = 5 * 60_000;
        const GAP_CLAUDE: u64 = 30 * 60_000;
        let _one_poll = self.poll_busy.lock().await;
        // Ensure every multi-account provider has its active account resolved (not just when `current` is empty:
        // ChatGPT resolves locally from JWT on boot while Claude may still need one sync).
        let store_snapshot = read_store_async().await;
        let needs_sync = {
            let cur = lock(&self.current);
            PROVIDERS.iter().any(|p| {
                only_provider.is_none_or(|o| o == *p)
                    && !cur.contains_key(*p)
                    && store_snapshot.accounts.iter().filter(|a| a.provider == *p).count() > 1
            })
        };
        let store_accounts = if needs_sync {
            let _one = self.busy.lock().await;
            if let Ok(mut store) = try_read_store_async().await {
                self.sync(pi_bin, &mut store).await;
                let accounts = store.accounts.clone();
                let _ = super::store::save_store_async(store).await;
                accounts
            } else {
                store_snapshot.accounts
            }
        } else {
            store_snapshot.accounts
        };
        let now = now_ms();
        let current = lock(&self.current).clone();
        let due: Vec<Account> = store_accounts
            .into_iter()
            .filter(|a| only_provider.is_none_or(|p| p == a.provider))
            .filter(|a| current.get(&a.provider).is_some_and(|c| *c != a.id))
            .filter(|a| !usage.is_quiet(&a.provider, now))
            .filter(|a| {
                let gap = if a.provider == "anthropic" { GAP_CLAUDE } else { GAP_CHATGPT };
                let last = lock(&self.asked).get(&a.id).copied();
                // a window it had has reset since: what it says now matters, gap or not
                let reset = lock(&self.others).get(&a.id).is_some_and(|(e, _)| {
                    e.windows.iter().any(|w| w.reset_at.is_some_and(|t| t <= now && last.is_none_or(|l| l < t)))
                });
                reset || last.is_none_or(|t| now.saturating_sub(t) >= gap)
            })
            .collect();
        let mut throttled: BTreeSet<String> = Default::default();
        for a in due {
            if throttled.contains(&a.provider) || usage.is_quiet(&a.provider, now_ms()) {
                continue;
            }
            let asked_at = now_ms();
            lock(&self.asked).insert(a.id.clone(), asked_at);
            let Some(token) = self.token_of(pi_bin, &a).await else { continue };
            let asked = if a.provider == "openai-codex" {
                crate::usage::chatgpt::ask_with(&token, asked_at).await
            } else {
                crate::usage::claude::ask_with(&token).await
            };
            match asked {
                crate::usage::Asked::Got(e) => {
                    usage.note_ok(&a.provider);
                    self.keep_numbers(&a.id, e, asked_at);
                }
                crate::usage::Asked::TooMany(retry_ms) => {
                    let after = now_ms();
                    let next = usage.note_too_many(&a.provider, retry_ms, after);
                    throttled.insert(a.provider.clone());
                    let mins = next.saturating_sub(after).div_ceil(60_000);
                    tracing::info!("usage: {} (inactive account) said too many requests; pausing for {mins} minutes", a.provider);
                }
                _ => {}
            }
        }
    }

    /// Ask now, whatever the background pacing, for the numbers of `provider`'s accounts not in use (only `only`, when
    /// given) — still honoring the shared per-provider 429 quiet window so Baton Touch never storms a 429ing endpoint.
    pub(crate) async fn refresh_others(&self, pi_bin: &str, provider: &str, only: Option<&str>, usage: &crate::usage::Usage) {
        const RECENT_SKIP_MS: u64 = 30_000;
        let _one_poll = self.poll_busy.lock().await;
        let now = now_ms();
        if usage.is_quiet(provider, now) {
            return;
        }
        let current = lock(&self.current).get(provider).cloned();
        let list: Vec<Account> = read_store_async()
            .await
            .accounts
            .into_iter()
            .filter(|a| a.provider == provider && current.as_deref() != Some(a.id.as_str()) && only.is_none_or(|o| o == a.id))
            .collect();
        for a in list {
            let now = now_ms();
            if usage.is_quiet(provider, now) {
                break;
            }
            if lock(&self.asked).get(&a.id).is_some_and(|t| now.saturating_sub(*t) < RECENT_SKIP_MS) {
                continue;
            }
            lock(&self.asked).insert(a.id.clone(), now);
            let Some(token) = self.token_of(pi_bin, &a).await else { continue };
            let asked = if a.provider == "openai-codex" {
                crate::usage::chatgpt::ask_with(&token, now).await
            } else {
                crate::usage::claude::ask_with(&token).await
            };
            match asked {
                crate::usage::Asked::Got(e) => {
                    usage.note_ok(provider);
                    self.keep_numbers(&a.id, e, now);
                }
                crate::usage::Asked::TooMany(retry_ms) => {
                    let after = now_ms();
                    let next = usage.note_too_many(provider, retry_ms, after);
                    let mins = next.saturating_sub(after).div_ceil(60_000);
                    tracing::info!("usage: {provider} (baton check) said too many requests; pausing for {mins} minutes");
                    break;
                }
                _ => {}
            }
        }
    }

    /// When account `id` (not in use) is free again, by its numbers asked now: `None` when it is free now (or cannot
    /// be told).
    pub async fn free_at(&self, pi_bin: &str, id: &str, usage: &crate::usage::Usage) -> Option<u64> {
        let provider = read_store_async().await.accounts.into_iter().find(|a| a.id == id)?.provider;
        self.refresh_others(pi_bin, &provider, Some(id), usage).await;
        let now = now_ms();
        lock(&self.others).get(id).and_then(|(e, _)| e.used_up_until(now, 95.0))
    }

    /// A usable access token for an account not in use. Serialized per account so single-use refresh tokens are never
    /// refreshed concurrently.
    async fn token_of(&self, pi_bin: &str, a: &Account) -> Option<String> {
        let acct_lock = self.refresh_locks.for_account(&a.id);
        let _guard = acct_lock.lock().await;
        // Re-read the latest credential in case another caller just refreshed it.
        let latest = read_store_async()
            .await
            .accounts
            .into_iter()
            .find(|s| s.id == a.id)
            .unwrap_or_else(|| a.clone());
        let fresh = latest.cred["expires"].as_u64().is_some_and(|t| t > now_ms() + 5 * 60_000);
        if fresh {
            return latest.cred["access"].as_str().map(str::to_owned);
        }
        let prov = latest.provider.clone();
        let cred_init = latest.cred.clone();
        let dir = tokio::task::spawn_blocking(move || -> Option<crate::persist::TempDir> {
            let dir = crate::persist::TempDir::create_private(
                crate::config::cache_dir().join(format!("refresh-{}-{}", now_ms(), crate::config::random_hex(4))),
            )
            .ok()?;
            write_private(&dir.path().join("auth.json"), &json!({ prov: cred_init }).to_string()).ok()?;
            Some(dir)
        })
        .await
        .ok()??;
        let token = token_in(pi_bin, &latest.provider, Some(dir.path())).await?;
        let dir_path = dir.path().to_path_buf();
        let prov = latest.provider.clone();
        let cred = tokio::task::spawn_blocking(move || read_auth(&dir_path)[&prov].clone())
            .await
            .ok()?;
        drop(dir);
        // keep the refreshed sign-in, unless the account has been put in use meanwhile (auth.json rules then)
        let _one = self.busy.lock().await;
        let in_use = lock(&self.current).get(&latest.provider) == Some(&latest.id);
        if !in_use && cred.is_object() {
            let id = latest.id.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(mut store) = try_read_store() {
                    if let Some(s) = store.accounts.iter_mut().find(|s| s.id == id) {
                        s.cred = cred;
                        let _ = save_store(&store);
                    }
                }
            })
            .await;
        }
        Some(token)
    }

    /// The limits as the page sees them, with who each provider's numbers belong to and the other accounts' cards.
    /// Reads `pi-oven-accounts.json` from disk: call from `spawn_blocking` inside async handlers.
    pub fn limits_view(&self, limits: &crate::limits::Limits, now: u64) -> Value {
        let mut v = limits.view(now);
        let store = read_store();
        let current = lock(&self.current).clone();
        let who = |id: &str| store.accounts.iter().find(|a| a.id == id).map(|a| json!({ "id": a.id, "email": a.email, "plan": a.plan }));
        if let Some(items) = v["items"].as_array_mut() {
            for it in items {
                if let Some(id) = it["provider"].as_str().and_then(|p| current.get(p)) {
                    it["account"] = who(id).unwrap_or(Value::Null);
                }
            }
        }
        let others = lock(&self.others);
        v["others"] = store
            .accounts
            .iter()
            .filter(|a| current.get(&a.provider).is_some_and(|c| *c != a.id))
            .map(|a| {
                let mut e = others
                    .get(&a.id)
                    .map(|(e, _)| e.view(now))
                    .unwrap_or_else(|| json!({ "provider": a.provider, "plan": a.plan, "windows": [] }));
                e["account"] = who(&a.id).unwrap_or(Value::Null);
                e
            })
            .collect();
        v
    }
}
