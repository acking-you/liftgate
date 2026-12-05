use std::collections::BTreeMap;

use liftgate_types::config::ModelId;
use liftgate_types::provider::{OptimizationPolicy, ProviderId};
use liftgate_types::route::{
    DEFAULT_ROUTE_COOLDOWN_SECS, FallbackCondition, RouteConfig, RouteId, RouteMemberConfig,
    RouteMemberRole, RouteStrategy,
};

use super::*;

fn model(slug: &str) -> ModelId {
    ModelId::try_new(slug).unwrap()
}

fn member(
    provider: ProviderId,
    model_slug: Option<&str>,
    weight: u32,
    role: RouteMemberRole,
) -> RouteMemberConfig {
    RouteMemberConfig {
        weight,
        ..RouteMemberConfig::new(provider, model_slug.map(model), role)
    }
}

fn coding_route(strategy: RouteStrategy, members: Vec<RouteMemberConfig>) -> RouteConfig {
    RouteConfig {
        id: RouteId::try_new("coding").unwrap(),
        strategy,
        members,
        fallback_on: RouteConfig::default_fallback_on(),
        optimization: Some(OptimizationPolicy::passthrough()),
        cooldown_secs: DEFAULT_ROUTE_COOLDOWN_SECS,
        enabled: true,
        extra: BTreeMap::new(),
    }
}

fn failure<'a>(
    provider: &'a ProviderId,
    model: Option<&'a ModelId>,
    reason: FallbackCondition,
) -> RouteFailure<'a> {
    RouteFailure {
        provider,
        model,
        reason,
        session_key: "sess:id:s1",
    }
}

/// Puts `provider` (and `model`) on cooldown for `secs` from `now`, as a failure would.
fn cool(
    orch: &RouteOrchestrator,
    provider: &ProviderId,
    model: Option<&ModelId>,
    now: u64,
    secs: u64,
) {
    orch.lock().cool_down(
        &failure(provider, model, FallbackCondition::QuotaExhausted),
        now,
        secs,
    );
}

#[test]
fn orchestrator_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RouteOrchestrator>();
}

#[test]
fn weighted_selection_follows_weights_and_skips_zero_weight() {
    let orch = RouteOrchestrator::new();
    let route = coding_route(
        RouteStrategy::Weighted,
        vec![
            member(
                ProviderId::openai(),
                Some("gpt-5.4"),
                70,
                RouteMemberRole::Primary,
            ),
            member(
                ProviderId::anthropic(),
                Some("claude-sonnet-4"),
                30,
                RouteMemberRole::Primary,
            ),
            member(
                ProviderId::gemini(),
                Some("gemini-2.5-pro"),
                0,
                RouteMemberRole::Primary,
            ),
            member(ProviderId::agy(), None, 1, RouteMemberRole::Fallback),
        ],
    );
    let mut hits = BTreeMap::new();
    for roll in 0..100u64 {
        let picked = orch
            .lock()
            .pick(&route, route.members.iter(), 1_000, Some(roll))
            .unwrap();
        *hits.entry(picked.provider.as_str().to_owned()).or_insert(0) += 1;
    }
    assert_eq!(
        hits,
        BTreeMap::from([("anthropic".to_owned(), 30), ("openai".to_owned(), 70)])
    );
    // The random draw also lands on a primary member with weight.
    let live = orch.select_initial(&route, 1_000, |_| true).unwrap();
    assert!([ProviderId::openai(), ProviderId::anthropic()].contains(&live.provider));
}

#[test]
fn priority_selection_follows_config_order_and_skips_unready_and_unknown_roles() {
    let orch = RouteOrchestrator::new();
    let route = coding_route(
        RouteStrategy::Priority,
        vec![
            member(ProviderId::grok_acp(), None, 1, RouteMemberRole::Unknown),
            member(ProviderId::openai(), None, 1, RouteMemberRole::Primary),
            member(ProviderId::anthropic(), None, 1, RouteMemberRole::Primary),
            member(ProviderId::gemini(), None, 1, RouteMemberRole::Fallback),
        ],
    );
    let pick = |ready: &dyn Fn(&ProviderId) -> bool| {
        orch.select_initial(&route, 1_000, ready)
            .map(|m| m.provider.clone())
    };
    assert_eq!(pick(&|_| true), Some(ProviderId::openai()));
    assert_eq!(
        pick(&|p| p != &ProviderId::openai()),
        Some(ProviderId::anthropic())
    );
    assert_eq!(
        pick(&|p| p == &ProviderId::gemini()),
        Some(ProviderId::gemini())
    );
    // A role this version does not know is never picked.
    assert_eq!(pick(&|p| p == &ProviderId::grok_acp()), None);
    assert_eq!(pick(&|_| false), None);
}

#[test]
fn a_cooled_primary_yields_to_a_fallback_until_its_cooldown_ends() {
    let orch = RouteOrchestrator::new();
    let route = coding_route(
        RouteStrategy::Priority,
        vec![
            member(
                ProviderId::openai(),
                Some("gpt-5.4"),
                1,
                RouteMemberRole::Primary,
            ),
            member(
                ProviderId::anthropic(),
                Some("claude-sonnet-4"),
                1,
                RouteMemberRole::Fallback,
            ),
            member(ProviderId::gemini(), None, 1, RouteMemberRole::Fallback),
        ],
    );
    let gpt = model("gpt-5.4");
    cool(&orch, &ProviderId::openai(), Some(&gpt), 1_000, 300);
    let first = |now| {
        orch.select_initial(&route, now, |_| true)
            .map(|m| m.provider.clone())
    };
    assert_eq!(first(1_100), Some(ProviderId::anthropic()));
    assert_eq!(first(1_300), Some(ProviderId::openai()));
    assert!(orch.cooldowns(1_300, None).is_empty());
}

#[test]
fn when_every_member_cools_down_the_soonest_back_is_picked() {
    let orch = RouteOrchestrator::new();
    let route = coding_route(
        RouteStrategy::Priority,
        vec![
            member(ProviderId::openai(), None, 1, RouteMemberRole::Primary),
            member(ProviderId::anthropic(), None, 1, RouteMemberRole::Fallback),
            member(ProviderId::gemini(), None, 1, RouteMemberRole::Fallback),
        ],
    );
    cool(&orch, &ProviderId::openai(), None, 1_000, 500);
    cool(&orch, &ProviderId::anthropic(), None, 1_000, 200);
    cool(&orch, &ProviderId::gemini(), None, 1_000, 100);
    let first = || {
        orch.select_initial(&route, 1_050, |_| true)
            .map(|m| m.provider.clone())
    };
    assert_eq!(first(), Some(ProviderId::gemini()));
    assert!(orch.clear_cooldowns(&ProviderId::anthropic(), None, 1_050));
    assert_eq!(first(), Some(ProviderId::anthropic()));
    assert!(!orch.clear_cooldowns(&ProviderId::anthropic(), None, 1_050));
}

#[test]
fn a_provider_wide_cooldown_holds_back_every_model_and_clearing_it_frees_them() {
    let orch = RouteOrchestrator::new();
    let gpt = model("gpt-5.4");
    let o3 = model("o3");
    cool(&orch, &ProviderId::openai(), None, 1_000, 120);
    cool(&orch, &ProviderId::openai(), Some(&o3), 1_000, 120);
    let held = |m: Option<&ModelId>| {
        orch.lock()
            .cooled_until(&RouteMemberConfig::new(
                ProviderId::openai(),
                m.cloned(),
                RouteMemberRole::Primary,
            ))
            .is_some()
    };
    assert!(held(None) && held(Some(&gpt)) && held(Some(&o3)));
    // Clearing one model leaves the provider-wide cooldown; clearing the provider ends both.
    assert!(orch.clear_cooldowns(&ProviderId::openai(), Some(&o3), 1_000));
    assert!(held(Some(&o3)));
    assert!(orch.clear_cooldowns(&ProviderId::openai(), None, 1_000));
    assert!(!held(Some(&o3)) && !held(None));
}

#[test]
fn fallback_only_on_the_conditions_the_route_lists() {
    let orch = RouteOrchestrator::new();
    let mut route = coding_route(
        RouteStrategy::Priority,
        vec![
            member(ProviderId::openai(), None, 1, RouteMemberRole::Primary),
            member(ProviderId::anthropic(), None, 1, RouteMemberRole::Fallback),
        ],
    );
    let openai = ProviderId::openai();
    let rate_limited = failure(&openai, None, FallbackCondition::RateLimited);
    // Quota exhaustion only by default: a rate limit moves nothing and cools nothing down.
    assert!(
        orch.select_fallback(&route, &rate_limited, &[], 1_000, |_| true)
            .is_none()
    );
    assert!(orch.cooldowns(1_000, None).is_empty());

    route.fallback_on.push(FallbackCondition::RateLimited);
    let next = orch
        .select_fallback(&route, &rate_limited, &[], 1_000, |_| true)
        .unwrap();
    assert_eq!(next.provider, ProviderId::anthropic());
    assert_eq!(orch.cooldowns(1_000, Some(&route)).len(), 1);
    let moved = orch.fallbacks(Some(&route.id));
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].to_provider, ProviderId::anthropic());
    assert_eq!(moved[0].session_key, "sess:id:s1");

    route.enabled = false;
    let quota = failure(&openai, None, FallbackCondition::QuotaExhausted);
    assert!(
        orch.select_fallback(&route, &quota, &[], 1_000, |_| true)
            .is_none()
    );
}

#[test]
fn falling_back_through_every_member_ends_with_none() {
    let orch = RouteOrchestrator::new();
    let route = coding_route(
        RouteStrategy::Priority,
        vec![
            member(ProviderId::openai(), None, 1, RouteMemberRole::Primary),
            member(ProviderId::anthropic(), None, 1, RouteMemberRole::Fallback),
            member(ProviderId::gemini(), None, 1, RouteMemberRole::Fallback),
        ],
    );
    let [openai, anthropic, gemini] = [
        ProviderId::openai(),
        ProviderId::anthropic(),
        ProviderId::gemini(),
    ];
    let quota = |p| failure(p, None, FallbackCondition::QuotaExhausted);
    let next = |p, excluded: &[ProviderId], now| {
        orch.select_fallback(&route, &quota(p), excluded, now, |_| true)
            .map(|m| m.provider.clone())
    };
    assert_eq!(next(&openai, &[], 1_000), Some(anthropic.clone()));
    assert_eq!(
        next(&anthropic, std::slice::from_ref(&openai), 1_001),
        Some(gemini.clone())
    );
    assert_eq!(
        next(&gemini, &[openai.clone(), anthropic.clone()], 1_002),
        None
    );
    assert_eq!(orch.cooldowns(1_002, None).len(), 3);
    assert_eq!(orch.fallbacks(None).len(), 2);
}

#[test]
fn fallback_history_keeps_the_newest_and_lists_them_first() {
    let orch = RouteOrchestrator::new();
    let total = MAX_FALLBACK_HISTORY + 17;
    for idx in 0..total {
        orch.lock().record(RouteFallbackEvent {
            timestamp_secs: idx as u64,
            session_key: format!("sess-{idx}"),
            route_id: RouteId::try_new("coding").unwrap(),
            from_provider: ProviderId::openai(),
            from_model: None,
            to_provider: ProviderId::anthropic(),
            to_model: None,
            reason: FallbackCondition::QuotaExhausted,
        });
    }
    let events = orch.fallbacks(None);
    assert_eq!(events.len(), MAX_FALLBACK_HISTORY);
    assert_eq!(
        events.first().map(|e| e.timestamp_secs),
        Some((total - 1) as u64)
    );
    assert_eq!(
        events.last().map(|e| e.timestamp_secs),
        Some((total - MAX_FALLBACK_HISTORY) as u64)
    );
}
