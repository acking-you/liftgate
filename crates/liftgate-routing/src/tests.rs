use liftgate_route_graph::{ErrorClass, RouteSource, StaticDirectory, TraceStatus};
use liftgate_types::provider::ProviderId;

use super::*;

const NOW: u64 = 1_800_000_000_000;

fn pid(s: &str) -> ProviderId {
    ProviderId::try_new(s).unwrap()
}

fn rid(s: &str) -> RouteId {
    RouteId::try_new(s).unwrap()
}

fn dir() -> StaticDirectory {
    let mut dir = StaticDirectory::default()
        .with(pid("agy"), &["gemini-4-carbon-high"])
        .with(pid("agy-2"), &["gemini-4-carbon-high"])
        .with(pid("openai"), &["gpt-5.4"])
        .with(pid("anthropic"), &["claude-sonnet-4-6"]);
    dir.preferred = Some(pid("agy"));
    dir
}

fn keys(k: &str) -> Vec<String> {
    vec![k.to_owned()]
}

fn request(model: &str, key: &str, new_user_turn: bool) -> RouteRequest {
    RouteRequest {
        keys: keys(key),
        model: Some(model.to_owned()),
        new_user_turn,
        ..RouteRequest::default()
    }
}

/// Routes and succeeds at once; the instance it went to.
fn run(
    routing: &Routing,
    req: RouteRequest,
    now: u64,
) -> (ProviderId, Option<SessionId>, RouteSource) {
    let (routed, pick) = routing.route(req, &dir(), now).unwrap();
    let source = routed.graph.source;
    let outcome = routing.succeeded(routed, Some(10), now, None);
    (pick.instance, outcome.session, source)
}

#[test]
fn the_default_graph_routes_by_model_and_sessions_stick() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (instance, session, source) = run(&routing, request("gpt-5.4", "sess:id:a", true), NOW);
    assert_eq!(instance, pid("openai"));
    assert_eq!(source, RouteSource::Default);
    let session = session.unwrap();

    let (first, _, _) = run(
        &routing,
        request("gemini-4-carbon-high", "sess:id:b", true),
        NOW,
    );
    for _ in 0..10 {
        let (again, _, _) = run(
            &routing,
            request("gemini-4-carbon-high", "sess:id:b", false),
            NOW + 1,
        );
        assert_eq!(again, first);
    }
    let view = routing.session_view(&session, NOW).unwrap();
    assert_eq!(view.last.unwrap().instance, pid("openai"));
    assert_eq!(view.turns, 1);
    let traces = routing.traces(&TraceFilter::default());
    assert!(traces.iter().all(|t| t.result.status == TraceStatus::Ok));
    assert_eq!(traces.len(), 12);
}

#[test]
fn explicit_targets_win_and_unknown_routes_are_errors() {
    let routing = Routing::in_memory(&dir(), NOW);
    let (routed, pick) = routing
        .route(
            RouteRequest {
                target: Some((Target::Instance(pid("anthropic")), RouteSource::Path)),
                model: Some("gpt-5.4".into()),
                ..RouteRequest::default()
            },
            &dir(),
            NOW,
        )
        .unwrap();
    assert_eq!(pick.instance, pid("anthropic"));
    assert_eq!(routed.graph.id, "instance:anthropic");
    routing.gave_up(routed, Some(ErrorClass::Protocol), NOW);
    let missing = routing.route(
        RouteRequest {
            target: Some((Target::Route(rid("nope")), RouteSource::Header)),
            ..RouteRequest::default()
        },
        &dir(),
        NOW,
    );
    assert!(matches!(missing, Err(RouteError::UnknownRoute(_))));
}
