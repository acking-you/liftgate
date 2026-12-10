use super::*;

#[test]
fn upstream_failures_are_classified_for_routing() {
    use liftgate_route_graph::ErrorClass;

    let acp = |source| GatewayError::Acp { source };
    let quota = AcpError::UpstreamQuotaExhausted {
        model: "m".to_owned(),
        detail: "d".to_owned(),
        model_only: false,
        retry_after_ms: None,
    };
    assert_eq!(acp(quota).error_class(), Some(ErrorClass::QuotaExhausted));
    // A CodeBuddy refusal of only the served model keeps that scope and its reset on the way to
    // routing, whether its meter is used up or not; a used-up plan cycle cools the instance.
    {
        use liftgate_provider_stateful::codebuddy::{QuotaExceeded, QuotaRefusal, RefusedQuota};
        let now = 1_800_000_000_000;
        let named = |used_percent| QuotaRefusal {
            resets_at_unix_ms: Some(now + 60_000),
            quota: Some(RefusedQuota {
                model: Some("glm-5".to_owned()),
                used_percent: Some(used_percent),
                resets_at_unix_ms: Some(now + 60_000),
                ..RefusedQuota::default()
            }),
            ..QuotaRefusal::default()
        };
        let refused = |refusal: QuotaRefusal| {
            acp(stateful_turn::upstream_failure(
                refusal.kind(),
                "glm-5",
                "d".to_owned(),
                Some(&refusal),
                now,
            ))
        };
        for (used, class) in [
            (40.0, ErrorClass::RateLimited),
            (100.0, ErrorClass::QuotaExhausted),
        ] {
            let err = refused(named(used));
            assert_eq!(err.error_class(), Some(class));
            assert!(err.model_only(), "{used}% used");
            assert_eq!(err.retry_after_ms(), Some(60_000));
        }
        let cycle = refused(QuotaRefusal {
            exceeded: Some(QuotaExceeded::default()),
            ..named(100.0)
        });
        assert_eq!(cycle.error_class(), Some(ErrorClass::QuotaExhausted));
        assert!(!cycle.model_only());
    }
    let limited = AcpError::UpstreamRateLimited {
        model: "m".to_owned(),
        detail: "d".to_owned(),
        retry_after_ms: None,
        model_only: false,
    };
    assert_eq!(
        GatewayError::SharedAcp {
            source: Arc::new(limited)
        }
        .error_class(),
        Some(ErrorClass::RateLimited)
    );
    // An HTTP provider's quota and rate limit arrive as the same typed errors.
    let http_quota = PlatformApiError::QuotaExhausted {
        status: 402,
        message: "billing".to_owned(),
    };
    assert_eq!(
        map_platform_error_to_gateway(http_quota, "m").error_class(),
        Some(ErrorClass::QuotaExhausted)
    );
    let http_limited = PlatformApiError::RateLimited {
        status: 429,
        retry_after_ms: Some(600_000),
        message: "slow down".to_owned(),
    };
    let limited = map_platform_error_to_gateway(http_limited, "m");
    assert_eq!(limited.error_class(), Some(ErrorClass::RateLimited));
    // Its Retry-After reaches routing, which cools the instance that long.
    assert_eq!(limited.retry_after_ms(), Some(600_000));
    assert_eq!(
        acp(AcpError::ContextLengthExceeded {
            model: "m".to_owned(),
            detail: "too long".to_owned(),
        })
        .error_class(),
        Some(ErrorClass::ContextOverflow)
    );
    assert_eq!(
        map_platform_error_to_gateway(
            PlatformApiError::UpstreamServer {
                status: 503,
                message: "overloaded".to_owned(),
            },
            "m",
        )
        .error_class(),
        Some(ErrorClass::UpstreamUnavailable)
    );
    // What the gateway itself refused is never an upstream failure to route around.
    for err in [
        acp(AcpError::Cancelled),
        GatewayError::Unauthorized,
        GatewayError::NotFound {
            resource: "route:missing".to_owned(),
        },
    ] {
        assert_eq!(err.error_class(), None, "{err:?}");
    }
}
