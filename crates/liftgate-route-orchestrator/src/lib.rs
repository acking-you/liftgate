//! Member selection for model orchestration routes: weighted or priority picks among ready
//! members, passive cooldowns on members that failed, and a bounded history of the moves those
//! failures caused. Pure and synchronous: no async runtime, HTTP or I/O.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Mutex, MutexGuard, PoisonError};

use liftgate_types::config::ModelId;
use liftgate_types::provider::ProviderId;
use liftgate_types::route::{
    FallbackCondition, RouteConfig, RouteCooldownSnapshot, RouteFallbackEvent, RouteId,
    RouteMemberConfig, RouteMemberRole, RouteStrategy,
};

/// Fallback events kept, the newest ones.
pub const MAX_FALLBACK_HISTORY: usize = 256;

/// A member's failure that may move its session to another member of the route.
#[derive(Clone, Copy, Debug)]
pub struct RouteFailure<'a> {
    pub provider: &'a ProviderId,
    pub model: Option<&'a ModelId>,
    pub reason: FallbackCondition,
    /// The session that moves, as the fallback history names it.
    pub session_key: &'a str,
}

#[derive(Debug)]
struct State {
    /// Unexpired after each prune; one entry per provider and model.
    cooldowns: Vec<RouteCooldownSnapshot>,
    history: VecDeque<RouteFallbackEvent>,
    rng: u64,
}

impl State {
    fn prune(&mut self, now_secs: u64) {
        self.cooldowns.retain(|c| c.expires_at_secs > now_secs);
    }

    /// When the cooldowns that hold `member` back end, the latest of them.
    fn cooled_until(&self, member: &RouteMemberConfig) -> Option<u64> {
        self.cooldowns
            .iter()
            .filter(|c| c.applies_to(member))
            .map(|c| c.expires_at_secs)
            .max()
    }

    fn cool_down(&mut self, failure: &RouteFailure<'_>, now_secs: u64, cooldown_secs: u64) {
        self.prune(now_secs);
        self.cooldowns
            .retain(|c| !(&c.provider == failure.provider && c.model.as_ref() == failure.model));
        if cooldown_secs > 0 {
            self.cooldowns.push(RouteCooldownSnapshot {
                provider: failure.provider.clone(),
                model: failure.model.cloned(),
                reason: failure.reason,
                expires_at_secs: now_secs.saturating_add(cooldown_secs),
            });
        }
    }

    fn record(&mut self, event: RouteFallbackEvent) {
        if self.history.len() >= MAX_FALLBACK_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(event);
    }

    /// Among `members` (already ready): a primary member without a cooldown, by weight or the
    /// first by priority; else the first such fallback member; else the one whose cooldown ends
    /// first, primaries before fallbacks. `roll` replaces the random draw.
    fn pick<'r>(
        &mut self,
        route: &RouteConfig,
        members: impl Iterator<Item = &'r RouteMemberConfig>,
        now_secs: u64,
        roll: Option<u64>,
    ) -> Option<&'r RouteMemberConfig> {
        self.prune(now_secs);
        let candidates: Vec<(&RouteMemberConfig, Option<u64>)> = members
            .filter(|m| match m.role {
                RouteMemberRole::Primary => {
                    route.strategy != RouteStrategy::Weighted || m.weight > 0
                }
                RouteMemberRole::Fallback => true,
                RouteMemberRole::Unknown => false,
            })
            .map(|m| (m, self.cooled_until(m)))
            .collect();
        let uncooled = |role: RouteMemberRole| {
            candidates
                .iter()
                .filter(move |(m, until)| m.role == role && until.is_none())
                .map(|(m, _)| *m)
        };
        let primary = match route.strategy {
            RouteStrategy::Weighted => {
                let total = uncooled(RouteMemberRole::Primary)
                    .fold(0u64, |sum, m| sum.saturating_add(u64::from(m.weight)));
                if total == 0 {
                    None
                } else {
                    let target = roll.unwrap_or_else(|| self.next_roll()) % total;
                    pick_weighted(uncooled(RouteMemberRole::Primary), target)
                }
            }
            RouteStrategy::Priority | RouteStrategy::Unknown => {
                uncooled(RouteMemberRole::Primary).next()
            }
        };
        primary
            .or_else(|| uncooled(RouteMemberRole::Fallback).next())
            .or_else(|| {
                candidates
                    .iter()
                    .min_by_key(|(m, until)| {
                        (
                            until.unwrap_or(u64::MAX),
                            m.role != RouteMemberRole::Primary,
                        )
                    })
                    .map(|(m, _)| *m)
            })
    }

    fn next_roll(&mut self) -> u64 {
        // SplitMix64.
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// The member `target` (below the members' total weight) falls on.
fn pick_weighted<'r>(
    members: impl Iterator<Item = &'r RouteMemberConfig>,
    mut target: u64,
) -> Option<&'r RouteMemberConfig> {
    for member in members {
        let weight = u64::from(member.weight);
        if target < weight {
            return Some(member);
        }
        target -= weight;
    }
    None
}

/// Cooldowns and fallback history shared by every route; thread-safe.
#[derive(Debug)]
pub struct RouteOrchestrator {
    state: Mutex<State>,
}

impl Default for RouteOrchestrator {
    fn default() -> Self {
        Self::new()
    }
}

impl RouteOrchestrator {
    #[must_use]
    pub fn new() -> Self {
        let mut seed = RandomState::new().build_hasher();
        seed.write_u64(0x9e37_79b9_7f4a_7c15);
        Self {
            state: Mutex::new(State {
                cooldowns: Vec::new(),
                history: VecDeque::new(),
                rng: seed.finish(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The member a new session of `route` starts on, among those `is_ready` accepts: a primary
    /// member without a cooldown (by weight, or the first by priority), else the first such
    /// fallback member, else the one whose cooldown ends first. `None` when no member is ready.
    pub fn select_initial<'r>(
        &self,
        route: &'r RouteConfig,
        now_secs: u64,
        is_ready: impl Fn(&ProviderId) -> bool,
    ) -> Option<&'r RouteMemberConfig> {
        // Readiness is the caller's to decide, outside this lock.
        let ready: Vec<&RouteMemberConfig> = route
            .members
            .iter()
            .filter(|m| is_ready(&m.provider))
            .collect();
        self.lock().pick(route, ready.into_iter(), now_secs, None)
    }

    /// After `failure`, passes its member over for the route's cooldown and picks, as
    /// [`Self::select_initial`] does, the member its session moves to: never the failed provider
    /// or one in `excluded`. The move is recorded. `None` when the route does not fall back on
    /// that failure (no cooldown is recorded then) or no member is left.
    pub fn select_fallback<'r>(
        &self,
        route: &'r RouteConfig,
        failure: &RouteFailure<'_>,
        excluded: &[ProviderId],
        now_secs: u64,
        is_ready: impl Fn(&ProviderId) -> bool,
    ) -> Option<&'r RouteMemberConfig> {
        if !route.enabled || !route.allows_fallback(failure.reason) {
            return None;
        }
        let ready: Vec<&RouteMemberConfig> = route
            .members
            .iter()
            .filter(|m| {
                &m.provider != failure.provider
                    && !excluded.contains(&m.provider)
                    && is_ready(&m.provider)
            })
            .collect();
        let mut state = self.lock();
        state.cool_down(failure, now_secs, route.cooldown_secs);
        let next = state.pick(route, ready.into_iter(), now_secs, None)?;
        state.record(RouteFallbackEvent {
            timestamp_secs: now_secs,
            session_key: failure.session_key.to_owned(),
            route_id: route.id.clone(),
            from_provider: failure.provider.clone(),
            from_model: failure.model.cloned(),
            to_provider: next.provider.clone(),
            to_model: next.model.clone(),
            reason: failure.reason,
        });
        Some(next)
    }

    /// Active cooldowns, soonest expiry first: all of them, or those that hold back a member of
    /// `route`.
    #[must_use]
    pub fn cooldowns(
        &self,
        now_secs: u64,
        route: Option<&RouteConfig>,
    ) -> Vec<RouteCooldownSnapshot> {
        let mut state = self.lock();
        state.prune(now_secs);
        let mut out: Vec<RouteCooldownSnapshot> = state
            .cooldowns
            .iter()
            .filter(|c| route.is_none_or(|r| r.members.iter().any(|m| c.applies_to(m))))
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            (
                a.expires_at_secs,
                &a.provider,
                a.model.as_ref().map(ModelId::as_str),
            )
                .cmp(&(
                    b.expires_at_secs,
                    &b.provider,
                    b.model.as_ref().map(ModelId::as_str),
                ))
        });
        out
    }

    /// Recorded fallbacks, newest first: all of them, or those of `route`.
    #[must_use]
    pub fn fallbacks(&self, route: Option<&RouteId>) -> Vec<RouteFallbackEvent> {
        self.lock()
            .history
            .iter()
            .rev()
            .filter(|e| route.is_none_or(|id| &e.route_id == id))
            .cloned()
            .collect()
    }

    /// Ends the cooldowns of `provider`: every one of them, or only `model`'s. Whether any was
    /// active.
    pub fn clear_cooldowns(
        &self,
        provider: &ProviderId,
        model: Option<&ModelId>,
        now_secs: u64,
    ) -> bool {
        let mut state = self.lock();
        state.prune(now_secs);
        let before = state.cooldowns.len();
        state.cooldowns.retain(|c| {
            !(&c.provider == provider && model.is_none_or(|m| c.model.as_ref() == Some(m)))
        });
        state.cooldowns.len() != before
    }
}

#[cfg(test)]
mod tests;
