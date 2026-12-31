//! Several subscription accounts for one provider (two Claude plans, say), and switching between them.
//!
//! pi keeps one sign-in per provider in `auth.json`. pi-oven keeps the others next to it, in
//! `pi-oven-accounts.json` (same folder, owner-only), and switches by writing the chosen account's sign-in into
//! `auth.json` under pi's own lock. pi reads the file again whenever it changes, so every session uses the new
//! account from its next request.
//!
//! pi refreshes tokens and writes them back, which changes the refresh token: before anything is switched the sign-in
//! in `auth.json` is first copied back to its own account here (found by its refresh token, or else by asking who it
//! is), so a stored account never holds a token that no longer works.
//!
//! When Zero-Waste meets a limit it can switch to an account of the same provider that has the most headroom, and go on
//! at once instead of waiting ("Baton Touch", `baton_touch`). Tokens never leave the server: the page sees who, which
//! plan, and when.

mod baton;
mod login;
mod numbers;
mod oauth;
mod routes;
mod store;

use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{atomic::AtomicU64, Arc, Mutex, OnceLock},
};

use baton::{busy_until, just_switched, pick_next, pick_target, Pick, BATON_SETTLE_MS, FRESH_NUMBERS_MS, UNKNOWN_RESET_MS};
use login::Login;
use oauth::{who_in, who_openai, RefreshLocks};
use store::{
    agent_dir, read_auth_async, read_store, same_sign_in, save_store, save_store_async, try_read_store,
    try_read_store_async, upsert, write_auth, Store,
};
use crate::util::{lock, now_ms};

pub use baton::Baton;
pub use routes::{get, login_cancel, login_input, login_start, remove, set_baton, switch};
pub use store::{Account, Target, PROVIDERS};

#[derive(Default)]
pub struct Accounts {
    /// One account-store change at a time (sync, switch, remove, a login landing).
    pub(crate) busy: tokio::sync::Mutex<()>,
    /// Serializes background polling of inactive accounts so two loops never race.
    pub(crate) poll_busy: tokio::sync::Mutex<()>,
    /// Per-account lock for OAuth refresh so single-use refresh tokens are never double-refreshed.
    pub(crate) refresh_locks: RefreshLocks,
    /// When an actual account swap last happened per provider (`Baton::Swapped`, `switch`, `take_over`).
    last_swap: Mutex<BTreeMap<String, u64>>,
    /// Scheduled `Baton::Later` per provider: `(target_account_id, reset_at, decided_at)` — prevents duplicate retries
    /// within the settle window without tricking other sessions into thinking an immediate swap happened.
    pending_later: Mutex<BTreeMap<String, (String, u64, u64)>>,
    /// The account in use per provider, as last found (for the limits view, without asking anyone).
    pub(crate) current: Mutex<BTreeMap<String, String>>,
    /// The plan numbers of the accounts not in use: account id → (numbers, when they were asked). Kept in a file
    /// (`account-limits.json`), so a restart does not leave Baton Touch with guesses.
    pub(crate) others: Arc<Mutex<BTreeMap<String, (crate::limits::Entry, u64)>>>,
    /// Serializes writes to `account-limits.json`.
    pub(crate) numbers_io: Arc<Mutex<()>>,
    /// Accounts not in use whose numbers were last asked for (account id → when).
    pub(crate) asked: Mutex<BTreeMap<String, u64>>,
    pub(crate) login: Arc<tokio::sync::Mutex<Option<Login>>>,
    pub(crate) login_seq: AtomicU64,
    /// Account changes, for every session's page: the account in use is one for all of them (`auth.json`).
    changes: OnceLock<tokio::sync::broadcast::Sender<Arc<str>>>,
}

impl Accounts {
    /// Copy what `auth.json` holds back to its account (adding the account if it is new). Returns, per provider, the
    /// account in use, plus the set of providers whose live `auth.json` OAuth sign-in could not be matched or verified
    /// (e.g. cold startup + `/api/oauth/profile` 429). Preserves rotated refresh tokens for a known current account.
    pub(crate) async fn sync(&self, pi_bin: &str, store: &mut Store) -> (BTreeMap<String, String>, BTreeSet<String>) {
        let prev_current = lock(&self.current).clone();
        let auth_doc = read_auth_async(agent_dir()).await;
        let mut current = BTreeMap::new();
        let mut unverified = BTreeSet::new();
        for p in PROVIDERS {
            let cred = auth_doc[p].clone();
            if !cred.is_object() || cred["type"] != "oauth" {
                continue;
            }
            if let Some(a) = store.accounts.iter_mut().find(|a| a.provider == p && same_sign_in(&a.cred, &cred)) {
                a.cred = cred;
                current.insert(p.to_owned(), a.id.clone());
                continue;
            }
            // OpenAI JWT can always be matched locally without hitting the network.
            if p == "openai-codex" {
                if let Some(who) = who_openai(&cred) {
                    current.insert(p.to_owned(), upsert(store, p, who, cred));
                    continue;
                }
            }
            // a sign-in this list has not seen (refreshed, or logged in with pi directly): find out whose it is
            if let Some((who, cred)) = who_in(pi_bin, p, None).await {
                current.insert(p.to_owned(), upsert(store, p, who, cred));
            } else if let Some(prev_id) = prev_current.get(p).filter(|id| store.accounts.iter().any(|a| &a.id == *id && a.provider == p)) {
                // Transient 429/network failure on /api/oauth/profile after pi rotated this account's refresh token:
                // keep the rotated credential on `prev_id` so switching away never destroys its refresh token.
                if let Some(a) = store.accounts.iter_mut().find(|a| a.id == *prev_id) {
                    a.cred = cred;
                }
                tracing::warn!("accounts: {p} profile lookup failed; keeping rotated token on {prev_id}");
                current.insert(p.to_owned(), prev_id.clone());
            } else {
                // Cold start / unknown current account while profile lookup failed: if only one account is saved,
                // keep it matched for display, otherwise mark unverified so `switch` never overwrites an unknown sign-in.
                let mut same_p = store.accounts.iter().filter(|a| a.provider == p);
                if let (Some(only), None) = (same_p.next(), same_p.next()) {
                    current.insert(p.to_owned(), only.id.clone());
                } else {
                    unverified.insert(p.to_owned());
                }
            }
        }
        *lock(&self.current) = current.clone();
        // Ensure active accounts never linger in `others` (their live numbers belong in `Limits`).
        let mut pruned = false;
        {
            let mut others = lock(&self.others);
            for id in current.values() {
                if others.remove(id).is_some() {
                    pruned = true;
                }
            }
        }
        if pruned {
            self.save_numbers();
        }
        (current, unverified)
    }

    pub(crate) async fn view(&self, pi_bin: &str) -> Value {
        let _one = self.busy.lock().await;
        let (mut store, writable) = match try_read_store_async().await {
            Ok(s) => (s, true),
            Err(e) => {
                tracing::warn!("{e}");
                (Store::default(), false)
            }
        };
        let (current, _) = self.sync(pi_bin, &mut store).await;
        let now = now_ms();
        let providers: Vec<Value> = PROVIDERS
            .iter()
            .map(|p| {
                let list: Vec<Value> = store
                    .accounts
                    .iter()
                    .filter(|a| a.provider == *p)
                    .map(|a| {
                        json!({
                            "id": a.id, "email": a.email, "name": a.name, "plan": a.plan, "savedAt": a.saved_at,
                            "limitedUntil": a.limited_until.filter(|t| *t > now),
                            "current": current.get(*p) == Some(&a.id),
                        })
                    })
                    .collect();
                json!({ "provider": p, "accounts": list })
            })
            .collect();
        let out = json!({
            "batonTouch": store.baton_touch.unwrap_or(true),
            "crossProvider": store.cross_provider.unwrap_or(false),
            "targets": &store.targets,
            "returnHome": store.return_home.unwrap_or(true),
            "providers": providers,
            "login": self.login.lock().await.as_ref().map(|l| {
                json!({
                    "provider": l.provider, "state": l.state, "lines": l.lines, "error": l.error, "account": l.account
                })
            }),
        });
        if writable {
            let _ = save_store_async(store).await;
        }
        out
    }

    /// Pure lookup of a cross-provider fallback target. Cross-provider hand-over is strictly per-session and never
    /// mutates the global account-swap timestamp.
    pub fn cross_target(&self, from: &str, limits: &crate::limits::Limits) -> Option<Target> {
        let store = read_store();
        if !store.baton_touch.unwrap_or(true) || !store.cross_provider.unwrap_or(false) {
            return None;
        }
        let now = now_ms();
        pick_target(&store.targets, from, |p| limits.used_up(p, now, 95.0))
    }

    /// Go back to the model a hand-over to another provider came from, once its plan has reset.
    pub fn return_home(&self) -> bool {
        read_store().return_home.unwrap_or(true)
    }

    /// Account changes as frames for a page (`oven_account`), with the session they came from (`None`: Settings).
    pub fn changes(&self) -> tokio::sync::broadcast::Receiver<Arc<str>> {
        self.changes.get_or_init(|| tokio::sync::broadcast::channel(16).0).subscribe()
    }

    /// Tell every session that `provider` now uses `a` (`origin`: the session whose limit caused it, which says so itself).
    pub fn announce(&self, origin: Option<&str>, a: &Account) {
        let frame = json!({ "type": "oven_account", "origin": origin, "provider": a.provider, "email": a.email, "plan": a.plan });
        let _ = self.changes.get_or_init(|| tokio::sync::broadcast::channel(16).0).send(Arc::from(frame.to_string()));
        crate::events::changed("accounts");
    }

    /// Baton Touch actually swapped `provider` (or any provider when `None`) to another account a moment ago.
    pub fn swapped_just_now(&self, provider: Option<&str>) -> bool {
        let now = now_ms();
        let swaps = lock(&self.last_swap);
        match provider {
            Some(p) => just_switched(&swaps, p, now),
            None => swaps.values().any(|t| now.saturating_sub(*t) < BATON_SETTLE_MS),
        }
    }

    /// Manual account switch (Settings / Info tab): switches `auth.json` and clears any scheduled `Baton::Later`
    /// without starting the automatic Baton cooldown (`last_swap`), so a quick follow-up Baton Touch isn't suppressed.
    pub async fn switch(&self, pi_bin: &str, id: &str, limits: &crate::limits::Limits) -> Result<Account, String> {
        self.switch_inner(pi_bin, id, limits, false).await
    }

    async fn switch_inner(&self, pi_bin: &str, id: &str, limits: &crate::limits::Limits, record_swap: bool) -> Result<Account, String> {
        let _one = self.busy.lock().await;
        let mut store = try_read_store_async().await?;
        let (current, unverified) = self.sync(pi_bin, &mut store).await;
        let a = store.accounts.iter().find(|a| a.id == id).cloned();
        save_store_async(store).await?;
        let a = a.ok_or("no such account")?;
        if unverified.contains(&a.provider) {
            return Err("could not verify the active account in auth.json before switching; try again".into());
        }
        if current.get(&a.provider) != Some(&a.id) {
            write_auth(&a.provider, &a.cred).await?;
            self.handed_over(&a.provider, current.get(&a.provider).map(String::as_str), &a.id, limits);
            if record_swap {
                lock(&self.last_swap).insert(a.provider.clone(), now_ms());
            }
            lock(&self.pending_later).remove(&a.provider);
        }
        Ok(a)
    }

    /// Update Baton Touch settings atomically under the account-store lock.
    pub(crate) async fn update_baton(
        &self,
        enabled: Option<bool>,
        cross_provider: Option<bool>,
        return_home: Option<bool>,
        targets: Option<Vec<Target>>,
    ) -> Result<(), String> {
        let _one = self.busy.lock().await;
        tokio::task::spawn_blocking(move || {
            let mut store = try_read_store()?;
            if let Some(on) = enabled {
                store.baton_touch = Some(on);
            }
            if let Some(on) = cross_provider {
                store.cross_provider = Some(on);
            }
            if let Some(on) = return_home {
                store.return_home = Some(on);
            }
            if let Some(t) = targets {
                store.targets = t;
            }
            save_store(&store)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    }

    /// `provider` went from account `from` to `to`: the numbers go with them (the card of the account left keeps its
    /// own, the one taking over shows what is known of it until it is asked).
    fn handed_over(&self, provider: &str, from: Option<&str>, to: &str, limits: &crate::limits::Limits) {
        let now = now_ms();
        let prev = from.and_then(|_| limits.entry(provider));
        let next_entry = {
            let mut others = lock(&self.others);
            if let (Some(from), Some(e)) = (from, prev) {
                others.insert(from.to_owned(), (e, now));
            }
            others.remove(to).map(|(e, _)| e)
        };
        match next_entry {
            Some(e) => limits.replace(e),
            // nothing known of it yet: no numbers rather than the other account's (the next reply or question fills them)
            None => limits.replace(crate::limits::Entry {
                provider: provider.to_owned(),
                plan: None,
                at: 0,
                limit_reached: false,
                windows: vec![],
                resets: None,
                reset_kinds: vec![],
            }),
        }
        lock(&self.current).insert(provider.to_owned(), to.to_owned());
        self.save_numbers();
    }

    pub(crate) async fn remove(&self, pi_bin: &str, id: &str) -> Result<(), String> {
        let _one = self.busy.lock().await;
        let mut store = try_read_store_async().await?;
        let (current, _) = self.sync(pi_bin, &mut store).await;
        if current.values().any(|c| c == id) {
            return Err("the account in use cannot be removed; switch to another first".into());
        }
        store.accounts.retain(|a| a.id != id);
        save_store_async(store).await?;
        let removed_nums = lock(&self.others).remove(id).is_some();
        lock(&self.asked).remove(id);
        if removed_nums {
            self.save_numbers();
        }
        Ok(())
    }

    fn already_settled(&self, provider: &str, now: u64) -> bool {
        if just_switched(&lock(&self.last_swap), provider, now) {
            return true;
        }
        lock(&self.pending_later)
            .get(provider)
            .is_some_and(|(_, _, decided)| now.saturating_sub(*decided) < BATON_SETTLE_MS)
    }

    /// Zero-Waste ran into `provider`'s limit (resetting `until`, when known): mark the account in use, and switch to
    /// the free account of the same provider with the most headroom (`Swapped`). When every one is limited, return the
    /// one that resets first if that is sooner than the one in use (`Later`: the caller switches then).
    pub async fn baton_touch(
        &self,
        pi_bin: &str,
        provider: &str,
        until: Option<u64>,
        limits: &crate::limits::Limits,
        usage: &crate::usage::Usage,
    ) -> Baton {
        let _one = self.busy.lock().await;
        let now = now_ms();
        if self.already_settled(provider, now) {
            return Baton::Handled;
        }
        let Ok(mut store) = try_read_store_async().await else {
            return Baton::No;
        };
        if !store.baton_touch.unwrap_or(true) || store.accounts.iter().filter(|a| a.provider == provider).count() < 2 {
            return Baton::No;
        }
        if lock(&self.current).get(provider).is_none() {
            self.sync(pi_bin, &mut store).await;
            let _ = save_store_async(store).await;
        }
        drop(_one);
        self.refresh_others(pi_bin, provider, None, usage).await;
        let _one = self.busy.lock().await;
        let now = now_ms();
        if self.already_settled(provider, now) {
            return Baton::Handled;
        }
        let Ok(mut store) = try_read_store_async().await else {
            return Baton::No;
        };
        if !store.baton_touch.unwrap_or(true) {
            return Baton::No;
        }
        let (current, unverified) = self.sync(pi_bin, &mut store).await;
        if unverified.contains(provider) {
            return Baton::No;
        }
        let Some(cur) = current.get(provider).cloned() else { return Baton::No };
        // when it resets: the error or the numbers; else the latest window close to used up; else an hour
        let until = until
            .filter(|t| *t > now)
            .or_else(|| limits.used_up_until(provider, now, 95.0))
            .or_else(|| limits.used_up_until(provider, now, 80.0))
            .unwrap_or(now + UNKNOWN_RESET_MS);
        if let Some(a) = store.accounts.iter_mut().find(|a| a.id == cur) {
            a.limited_until = Some(until);
            a.limited_at = Some(now);
        }
        let pick = {
            let others = lock(&self.others);
            let busy = |a: &Account| busy_until(a.limited_until, a.limited_at, others.get(&a.id).map(|(e, at)| (e, *at)), now);
            let nums = |a: &Account| others.get(&a.id).map(|(e, _)| e);
            // keep the marks true to the numbers, so Settings → Accounts shows when each one is free
            for a in store.accounts.iter_mut().filter(|a| a.provider == provider && a.id != cur) {
                if others.get(&a.id).is_some_and(|(_, at)| now.saturating_sub(*at) < FRESH_NUMBERS_MS) {
                    let next_busy = busy(a);
                    a.limited_until = next_busy;
                    if next_busy.is_none() {
                        a.limited_at = None;
                    }
                }
            }
            pick_next(&store.accounts, provider, &cur, now, busy, nums)
        };
        let was = store.accounts.iter().find(|a| a.id == cur).and_then(|a| a.email.clone().or(a.name.clone()));
        let chosen = match pick {
            Pick::Now(i) => Ok(store.accounts[i].clone()),
            Pick::Later(i, at) => Err(Some((store.accounts[i].clone(), at))),
            Pick::None => Err(None),
        };
        let _ = save_store_async(store).await;
        let next = match chosen {
            Ok(a) => a,
            Err(Some((next, at))) => {
                lock(&self.pending_later).insert(provider.to_owned(), (next.id.clone(), at, now));
                return Baton::Later { next, at, was };
            }
            Err(None) => return Baton::No,
        };
        if let Err(e) = write_auth(provider, &next.cred).await {
            tracing::warn!("Baton Touch: {e}");
            return Baton::No;
        }
        lock(&self.last_swap).insert(provider.to_owned(), now);
        lock(&self.pending_later).remove(provider);
        self.handed_over(provider, Some(&cur), &next.id, limits);
        tracing::info!("Baton Touch: {provider} limit reached, switched to another account");
        Baton::Swapped { next, was }
    }

    /// The time has come for a `Later` hand-over: switch, unless someone already did.
    pub async fn take_over(&self, pi_bin: &str, id: &str, limits: &crate::limits::Limits) -> Option<Account> {
        let a = self.switch_inner(pi_bin, id, limits, true).await.inspect_err(|e| tracing::warn!("Baton Touch: {e}")).ok()?;
        Some(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_numbers_go_with_the_account() {
        let accounts = Accounts::default();
        let limits = crate::limits::Limits::load(None);
        let w = |used: f64| crate::limits::Window { minutes: 300, used, reset_at: Some(now_ms() + 60_000) };
        let entry = |used: f64| crate::limits::Entry {
            provider: "anthropic".into(),
            plan: Some("max".into()),
            at: 1,
            limit_reached: false,
            windows: vec![w(used)],
            resets: None,
            reset_kinds: vec![],
        };
        limits.replace(entry(100.0));
        // a:2 has not been asked: no numbers rather than a:1's
        accounts.handed_over("anthropic", Some("a:1"), "a:2", &limits);
        assert!(limits.entry("anthropic").unwrap().windows.is_empty());
        // and back: a:1's numbers come back with it
        limits.replace(entry(10.0));
        accounts.handed_over("anthropic", Some("a:2"), "a:1", &limits);
        assert_eq!(limits.entry("anthropic").unwrap().windows[0].used, 100.0);
        assert_eq!(lock(&accounts.others)["a:2"].0.windows[0].used, 10.0);
        assert_eq!(lock(&accounts.current)["anthropic"], "a:1");
    }

    #[test]
    fn cross_target_does_not_mark_global_swap() {
        let accounts = Accounts::default();
        let limits = crate::limits::Limits::load(None);
        let _ = accounts.cross_target("anthropic", &limits);
        assert!(!accounts.swapped_just_now(Some("anthropic")));
        assert!(!accounts.swapped_just_now(None));
    }
}
