use super::*;

#[test]
fn provider_id_validates_and_normalizes_aliases() {
    assert_eq!(
        ProviderId::try_new("antigravity").unwrap(),
        ProviderId::agy()
    );
    assert_eq!(
        ProviderId::try_new("OpenAI-Platform").unwrap(),
        ProviderId::openai()
    );
    assert_eq!(
        ProviderId::try_new("claude-api").unwrap(),
        ProviderId::anthropic()
    );
    assert_eq!(ProviderId::try_new("google").unwrap(), ProviderId::gemini());
    assert_eq!(
        ProviderId::try_new("my-openrouter_1").unwrap().as_str(),
        "my-openrouter_1"
    );
    assert!(ProviderId::try_new("").is_err());
    assert!(ProviderId::try_new("-bad").is_err());
    assert!(ProviderId::try_new("summarize repo").is_err());
}

#[test]
fn route_spec_parses_provider_and_optional_optimization_mode() {
    let (id, opt) = parse_route_provider_spec("openai@passthrough").unwrap();
    assert_eq!(id, ProviderId::openai());
    assert_eq!(opt.unwrap().mode(), OptimizationMode::Passthrough);

    let (id2, opt2) = parse_route_provider_spec("anthropic").unwrap();
    assert_eq!(id2, ProviderId::anthropic());
    assert!(opt2.is_none());

    let opt_only = ProviderRouteSpec::parse("@passthrough").unwrap();
    assert_eq!(opt_only.target, None);
    assert_eq!(
        opt_only.optimization.as_ref().map(OptimizationPolicy::mode),
        Some(OptimizationMode::Passthrough)
    );
    assert_eq!(opt_only.to_route_segment(), "@passthrough");
    assert!(parse_route_provider_spec("@passthrough").is_none());
    assert_eq!(
        ProviderRouteSpec::parse("Claude@raw")
            .unwrap()
            .to_route_segment(),
        "anthropic@passthrough"
    );
}

#[test]
fn driver_and_wire_protocol_serialize_with_canonical_slugs() {
    for driver in ProviderDriverKind::ALL {
        let json = serde_json::to_value(driver).unwrap();
        assert_eq!(json.as_str(), Some(driver.as_str()));
        assert_eq!(
            serde_json::to_value(driver.wire_protocol())
                .unwrap()
                .as_str(),
            Some(driver.wire_protocol().as_str())
        );
    }
    let legacy: ProviderDriverKind =
        serde_json::from_value(serde_json::json!("open_ai_responses")).unwrap();
    assert_eq!(legacy, ProviderDriverKind::OpenAiResponses);
}
