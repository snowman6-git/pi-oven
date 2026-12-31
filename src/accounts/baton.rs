//! Baton Touch selection logic: headroom-aware account picking, earliest-reset fallback, and cross-provider targets.

use std::collections::BTreeMap;

use super::store::{Account, Target};
use crate::limits::Entry;

/// What Baton Touch did about a limit.
pub enum Baton {
    /// Switched to `next`; `was`: who the account in use was (its email), for the note.
    Swapped { next: Account, was: Option<String> },
    /// Every account of the provider is limited, and `next` resets first (`at`, ms), before the one in use: switch
    /// to it then.
    Later { next: Account, at: u64, was: Option<String> },
    /// Already switched for this provider a moment ago: the same failure, reported again (pi's every retry, then its
    /// giving up). Nothing more to do.
    Handled,
    /// Off, or no account left: Zero-Waste waits as usual.
    No,
}

/// Limit reports for a provider this soon after an account swap belong to the failure that caused it.
pub(crate) const BATON_SETTLE_MS: u64 = 60_000;
/// A limit whose reset is not known at all: taken as an hour, so the account is not chosen again straight away.
pub(crate) const UNKNOWN_RESET_MS: u64 = 3_600_000;
/// Numbers fresher than this override a stale `limited_until` guess.
pub(crate) const FRESH_NUMBERS_MS: u64 = 10 * 60_000;

/// Minimum remaining % on the short (5h) window to count as healthy headroom.
const HEALTHY_SHORT_LEFT: f64 = 20.0;
/// Minimum remaining % on the long (7d) window to count as healthy headroom; below this an account is deprioritized.
const HEALTHY_LONG_LEFT: f64 = 15.0;

/// Baton Touch switched `provider` a moment ago.
pub(crate) fn just_switched(swaps: &BTreeMap<String, u64>, provider: &str, now: u64) -> bool {
    swaps.get(provider).is_some_and(|t| now.saturating_sub(*t) < BATON_SETTLE_MS)
}

/// Until when an account cannot take over as a Baton Touch target:
/// - Fresh numbers (<10 min) with `!limit_reached` fetched **strictly after** `marked_at` override a 429 mark.
/// - Numbers fetched before `marked_at` (or with `limit_reached: true`) NEVER clear an active 429 mark.
/// - Otherwise the later of the active 429 mark and the account's `<5%` headroom / exhausted reset applies.
pub(crate) fn busy_until(
    mark: Option<u64>,
    marked_at: Option<u64>,
    numbers: Option<(&Entry, u64)>,
    now: u64,
) -> Option<u64> {
    let mark_active = mark.filter(|t| *t > now);
    let num_until = |e: &Entry| e.used_up_until(now, 95.0).or_else(|| e.exhausted_until(now));
    match numbers {
        Some((e, at)) if now.saturating_sub(at) < FRESH_NUMBERS_MS => {
            let nb = num_until(e);
            if e.limit_reached || marked_at.is_some_and(|m| at <= m) {
                nb.max(mark_active)
            } else {
                nb
            }
        }
        numbers => mark_active.max(numbers.and_then(|(e, _)| num_until(e))),
    }
}

/// Which account of `provider` takes over from `cur`.
#[derive(Debug, PartialEq)]
pub(crate) enum Pick {
    /// This one (index), free now.
    Now(usize),
    /// None is free: this one resets first (then), sooner than `cur`.
    Later(usize, u64),
    None,
}

/// Headroom rank of a free account (higher is better):
/// - Tier 3 (Healthy known): active windows present, `short_left >= 20%` AND `long_left >= 15%`.
///   Sorted by `short_left` desc (5h primary), then `long_left` desc (7d secondary).
/// - Tier 2 (Unknown): no active windows known yet (could be completely fresh).
/// - Tier 1 (Low-headroom known): not exhausted (<95%), but `short_left < 20%` or `long_left < 15%`.
///   Sorted by `min(short_left, long_left)` desc, then `long_left` desc, then `short_left` desc.
///
/// Stored as integer tenths of a percent so ordering is exact and total.
fn headroom_score(entry: Option<&Entry>, now: u64) -> (u8, i32, i32, i32) {
    let Some(e) = entry else {
        return (2, 0, 0, 0);
    };
    let active: Vec<(u32, f64)> = e
        .windows
        .iter()
        .filter(|w| w.reset_at.is_none_or(|t| t > now))
        .map(|w| (w.minutes, (100.0 - w.used).clamp(0.0, 100.0)))
        .collect();
    if active.is_empty() {
        return (2, 0, 0, 0);
    }
    // Windows in Entry are sorted by minutes asc: first is shortest (e.g. 5h), last is longest (e.g. 7d).
    let short_left = active.iter().min_by_key(|(m, _)| *m).map_or(100.0, |(_, l)| *l);
    let long_left = active.iter().max_by_key(|(m, _)| *m).map_or(short_left, |(_, l)| *l);
    let min_left = active.iter().map(|(_, l)| *l).fold(100.0_f64, f64::min);
    let s = (short_left * 10.0).round() as i32;
    let l = (long_left * 10.0).round() as i32;
    let m = (min_left * 10.0).round() as i32;
    if short_left >= HEALTHY_SHORT_LEFT && long_left >= HEALTHY_LONG_LEFT {
        (3, s, l, m)
    } else {
        (1, m, l, s)
    }
}

/// Choose the best replacement account of `provider` other than `cur`.
/// Free accounts are ranked by headroom (5h remaining primary, penalizing low weekly remaining <15%);
/// if none is free, the one resetting earliest (and sooner than `cur`) is returned as `Pick::Later`.
pub(crate) fn pick_next<'a>(
    accounts: &'a [Account],
    provider: &str,
    cur: &str,
    now: u64,
    busy: impl Fn(&Account) -> Option<u64>,
    numbers: impl Fn(&Account) -> Option<&'a Entry>,
) -> Pick {
    let cur_until = accounts.iter().find(|a| a.id == cur).and_then(&busy).unwrap_or(u64::MAX);
    let mut best_free: Option<(usize, (u8, i32, i32, i32))> = None;
    let mut best_later: Option<(usize, u64)> = None;
    for (i, a) in accounts.iter().enumerate().filter(|(_, a)| a.provider == provider && a.id != cur) {
        match busy(a).filter(|t| *t > now) {
            None => {
                let score = headroom_score(numbers(a), now);
                if best_free.is_none_or(|(_, best)| score > best) {
                    best_free = Some((i, score));
                }
            }
            Some(t) if best_later.is_none_or(|b| t < b.1) => best_later = Some((i, t)),
            _ => {}
        }
    }
    if let Some((i, _)) = best_free {
        return Pick::Now(i);
    }
    match best_later {
        Some((i, t)) if t < cur_until => Pick::Later(i, t),
        _ => Pick::None,
    }
}

/// The first allowed provider other than `from` whose plan is not used up.
pub(crate) fn pick_target(targets: &[Target], from: &str, used_up: impl Fn(&str) -> bool) -> Option<Target> {
    targets.iter().find(|t| t.provider != from && !t.model.is_empty() && !used_up(&t.provider)).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::limits::Window;
    use serde_json::json;

    fn acct(id: &str, provider: &str, limited_until: Option<u64>) -> Account {
        Account {
            id: id.into(),
            provider: provider.into(),
            email: None,
            name: None,
            plan: None,
            saved_at: 0,
            limited_until,
            limited_at: None,
            cred: json!({}),
        }
    }

    fn entry(short_used: f64, long_used: f64, now: u64) -> Entry {
        Entry {
            provider: "anthropic".into(),
            plan: None,
            at: now,
            limit_reached: false,
            windows: vec![
                Window { minutes: 300, used: short_used, reset_at: Some(now + 3_600_000) },
                Window { minutes: 10080, used: long_used, reset_at: Some(now + 86_400_000) },
            ],
            resets: None,
            reset_kinds: vec![],
        }
    }

    #[test]
    fn baton_touch_picks_a_free_account_of_the_same_provider() {
        let now = 1_000_000;
        let list = [
            acct("a:1", "anthropic", Some(now + 500)),
            acct("o:1", "openai-codex", None),
            acct("a:2", "anthropic", Some(now - 1)),
            acct("a:3", "anthropic", None),
        ];
        // a:2's mark has passed and neither has numbers -> tie goes to earlier index (a:2)
        assert_eq!(pick_next(&list, "anthropic", "a:1", now, |a| a.limited_until, |_| None), Pick::Now(2));
        // its numbers can still say it is used up
        let busy = |a: &Account| if a.id == "a:2" { Some(now + 100) } else { a.limited_until };
        assert_eq!(pick_next(&list, "anthropic", "a:1", now, busy, |_| None), Pick::Now(3));
    }

    #[test]
    fn baton_touch_prefers_highest_5h_headroom_and_penalizes_low_weekly() {
        let now = 1_000_000;
        let list = [
            acct("a:cur", "anthropic", Some(now + 5000)),
            acct("a:low-week", "anthropic", None), // 5h 10% used (90% left), 7d 92% used (8% left) -> penalized
            acct("a:mid", "anthropic", None),      // 5h 50% used (50% left), 7d 10% used (90% left) -> healthy
            acct("a:best", "anthropic", None),     // 5h 15% used (85% left), 7d 40% used (60% left) -> healthy + best 5h
            acct("a:unknown", "anthropic", None),  // no numbers -> tier 2
        ];
        let e_low_week = entry(10.0, 92.0, now);
        let e_mid = entry(50.0, 10.0, now);
        let e_best = entry(15.0, 40.0, now);
        let nums = |a: &Account| match a.id.as_str() {
            "a:low-week" => Some(&e_low_week),
            "a:mid" => Some(&e_mid),
            "a:best" => Some(&e_best),
            _ => None,
        };
        // Healthy account with best 5h remaining wins over mid, unknown, and low-weekly.
        assert_eq!(pick_next(&list, "anthropic", "a:cur", now, |a| a.limited_until, nums), Pick::Now(3));

        // Without healthy accounts, unknown beats low-weekly (<15% weekly remaining).
        let list2 = [acct("a:cur", "anthropic", Some(now + 5000)), acct("a:low-week", "anthropic", None), acct("a:unknown", "anthropic", None)];
        assert_eq!(pick_next(&list2, "anthropic", "a:cur", now, |a| a.limited_until, nums), Pick::Now(2));

        // When only low-headroom accounts remain, higher min_left wins.
        let e_low2 = entry(88.0, 86.0, now); // min_left = 12% vs e_low_week min_left = 8%
        let list3 = [acct("a:cur", "anthropic", Some(now + 5000)), acct("a:low-week", "anthropic", None), acct("a:low2", "anthropic", None)];
        let nums3 = |a: &Account| match a.id.as_str() {
            "a:low-week" => Some(&e_low_week),
            "a:low2" => Some(&e_low2),
            _ => None,
        };
        assert_eq!(pick_next(&list3, "anthropic", "a:cur", now, |a| a.limited_until, nums3), Pick::Now(2));
    }

    #[test]
    fn baton_touch_waits_for_the_account_that_resets_first() {
        let now = 1_000_000;
        let list = [
            acct("a:1", "anthropic", Some(now + 5_000)),
            acct("a:2", "anthropic", Some(now + 3_000)),
            acct("a:3", "anthropic", Some(now + 2_000)),
        ];
        assert_eq!(pick_next(&list, "anthropic", "a:1", now, |a| a.limited_until, |_| None), Pick::Later(2, now + 2_000));
        // the one in use resets first: nothing to win by switching
        let list = [acct("a:1", "anthropic", Some(now + 1_000)), acct("a:2", "anthropic", Some(now + 3_000))];
        assert_eq!(pick_next(&list, "anthropic", "a:1", now, |a| a.limited_until, |_| None), Pick::None);
        // the only account
        assert_eq!(pick_next(&list[..1], "anthropic", "a:1", now, |a| a.limited_until, |_| None), Pick::None);
    }

    #[test]
    fn another_provider_is_the_first_allowed_one_with_plan_left() {
        let t = |p: &str, m: &str| Target { provider: p.into(), model: m.into() };
        let targets = [t("anthropic", "x"), t("openai-codex", ""), t("openai-codex", "gpt"), t("zai", "glm")];
        assert_eq!(pick_target(&targets, "anthropic", |_| false), Some(t("openai-codex", "gpt")));
        assert_eq!(pick_target(&targets, "anthropic", |p| p == "openai-codex"), Some(t("zai", "glm")));
        assert_eq!(pick_target(&targets, "anthropic", |_| true), None);
    }

    #[test]
    fn fresh_numbers_beat_a_guessed_mark_only_when_strictly_after_429() {
        let now = 10_000_000;
        let e = |used: f64, reset: u64, reached: bool| Entry {
            provider: "anthropic".into(),
            plan: None,
            at: 1,
            limit_reached: reached,
            windows: vec![Window { minutes: 300, used, reset_at: Some(reset) }],
            resets: None,
            reset_kinds: vec![],
        };
        let used = e(100.0, now + 7_200_000, false);
        assert_eq!(busy_until(Some(now + 3_600_000), Some(now - 5_000), Some((&used, now - 1_000)), now), Some(now + 7_200_000));
        assert_eq!(busy_until(Some(now - 60_000), Some(now - 70_000), Some((&used, now - 1_000)), now), Some(now + 7_200_000));
        let free = e(10.0, now + 7_200_000, false);
        // Numbers fetched strictly AFTER the 429 clear the mark
        assert_eq!(busy_until(Some(now + 3_600_000), Some(now - 5_000), Some((&free, now - 1_000)), now), None);
        // Numbers fetched AT OR BEFORE the 429 must NOT clear the mark!
        assert_eq!(busy_until(Some(now + 3_600_000), Some(now - 1_000), Some((&free, now - 1_000)), now), Some(now + 3_600_000));
        assert_eq!(busy_until(Some(now + 3_600_000), Some(now - 500), Some((&free, now - 1_000)), now), Some(now + 3_600_000));
        // Numbers with `limit_reached: true` must NOT clear the mark even if fetched after!
        let flagged = e(10.0, now + 7_200_000, true);
        assert_eq!(busy_until(Some(now + 3_600_000), Some(now - 5_000), Some((&flagged, now - 1_000)), now), Some(now + 7_200_000));
        assert_eq!(busy_until(Some(now + 3_600_000), None, None, now), Some(now + 3_600_000));
        assert_eq!(busy_until(Some(now + 3_600_000), None, Some((&used, now - 3_600_000)), now), Some(now + 7_200_000));
    }

    #[test]
    fn one_failure_is_handed_over_once() {
        let mut b = BTreeMap::new();
        b.insert("anthropic".to_owned(), 1_000_000u64);
        assert!(just_switched(&b, "anthropic", 1_000_000 + BATON_SETTLE_MS - 1));
        assert!(!just_switched(&b, "anthropic", 1_000_000 + BATON_SETTLE_MS));
        assert!(!just_switched(&b, "openai-codex", 1_000_000));
    }
}
