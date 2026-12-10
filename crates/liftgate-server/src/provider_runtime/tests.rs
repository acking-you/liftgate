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
    // A refusal of only the served model keeps that scope and its reset on the way to routing;
    // an account-wide one cools the instance until the account's reset.
    let refused = |model_only| {
        acp(stateful_turn::upstream_failure(
            liftgate_provider_stateful::stdio_rpc::UpstreamFailure::QuotaExhausted,
            "m",
            "d".to_owned(),
            Some(60_000),
            model_only,
        ))
    };
    assert!(refused(true).model_only());
    assert_eq!(refused(true).retry_after_ms(), Some(60_000));
    assert!(!refused(false).model_only());
    assert_eq!(refused(false).retry_after_ms(), None);
    let limited = AcpError::UpstreamRateLimited {
        model: "m".to_owned(),
        detail: "d".to_owned(),
        retry_after_ms: None,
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
