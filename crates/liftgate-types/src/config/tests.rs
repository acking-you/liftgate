use super::*;

#[test]
fn proxy_url_normalizes_ports_hosts_schemes_and_redacts_secrets() {
    assert_eq!(
        ProxyUrl::try_new("7890").unwrap().as_str(),
        "http://127.0.0.1:7890"
    );
    assert_eq!(
        ProxyUrl::try_new("127.0.0.1:7890").unwrap().as_str(),
        "http://127.0.0.1:7890"
    );
    assert_eq!(
        ProxyUrl::try_new("[::1]:1080").unwrap().as_str(),
        "http://[::1]:1080"
    );
    assert_eq!(
        ProxyUrl::try_new("SOCKS5H://127.0.0.1:1080/")
            .unwrap()
            .as_str(),
        "socks5h://127.0.0.1:1080"
    );
    let authed = ProxyUrl::try_new("socks5://alice:s3cr3t@proxy.internal:1080").unwrap();
    assert_eq!(
        authed.redacted_display(),
        "socks5://alice:***@proxy.internal:1080"
    );
    assert!(is_proxy_disable_keyword("off"));
    assert!(is_proxy_disable_keyword("DIRECT"));
    assert!(!is_proxy_disable_keyword("7890"));

    assert!(ProxyUrl::try_new("").is_err());
    assert!(ProxyUrl::try_new("0").is_err());
    assert!(ProxyUrl::try_new("70000").is_err());
    assert!(ProxyUrl::try_new("ftp://127.0.0.1:21").is_err());
    assert!(ProxyUrl::try_new("http://").is_err());
    assert!(ProxyUrl::try_new("http://127.0.0.1:7890/bad/path").is_err());
    assert!(ProxyUrl::try_new("http://127.0.0.1:7890 bad").is_err());
}

#[test]
fn auto_update_target_and_interval_invariants_hold() {
    assert!(AutoUpdateTarget::Liftgate.default_enabled());
    assert!(AutoUpdateTarget::Agy.default_enabled());
    assert!(!AutoUpdateTarget::Codex.default_enabled());
    assert!(!AutoUpdateTarget::Claude.default_enabled());
    assert!(!AutoUpdateTarget::Opencode.default_enabled());
    assert!(!AutoUpdateTarget::Omp.default_enabled());
    assert_eq!(
        AutoUpdateTarget::from_slug("LG"),
        Some(AutoUpdateTarget::Liftgate)
    );
    assert_eq!(
        AutoUpdateTarget::from_slug("cx"),
        Some(AutoUpdateTarget::Codex)
    );
    assert_eq!(
        AutoUpdateTarget::from_slug("cc"),
        Some(AutoUpdateTarget::Claude)
    );
    assert_eq!(
        AutoUpdateTarget::from_slug("oc"),
        Some(AutoUpdateTarget::Opencode)
    );
    assert_eq!(
        AutoUpdateTarget::from_slug("oh-my-pi"),
        Some(AutoUpdateTarget::Omp)
    );
    assert_eq!(AutoUpdateTarget::from_slug("unknown"), None);

    let def = AutoUpdateIntervalMins::default();
    assert_eq!(def.get(), 30);
    assert_eq!(def.step_prev().get(), 15);
    assert_eq!(def.step_next().get(), 60);
    assert!(AutoUpdateIntervalMins::try_new(0).is_err());
    assert!(AutoUpdateIntervalMins::try_new(4).is_err());
    assert!(AutoUpdateIntervalMins::try_new(1_441).is_err());
    assert_eq!(AutoUpdateIntervalMins::try_new(5).unwrap().get(), 5);
    assert_eq!(AutoUpdateIntervalMins::try_new(1_440).unwrap().get(), 1_440);
}

#[test]
fn low_cache_limits_and_cache_hit_bps_validate_bounds_and_round_accurately() {
    use crate::acp::{AcpUsage, compute_cache_hit_bps};

    assert_eq!(LowCacheRecordLimit::default().get(), 1_000);
    assert_eq!(LowCacheRecordLimit::try_new(0).unwrap().get(), 0);
    assert_eq!(LowCacheRecordLimit::try_new(50_000).unwrap().get(), 50_000);
    assert!(LowCacheRecordLimit::try_new(50_001).is_err());

    assert_eq!(CacheHitThresholdBps::default().get(), 5_000);
    assert_eq!(CacheHitThresholdBps::try_from_percent(0).unwrap().get(), 0);
    assert_eq!(
        CacheHitThresholdBps::try_from_percent(85).unwrap().get(),
        8_500
    );
    assert_eq!(
        CacheHitThresholdBps::try_from_percent(100).unwrap().get(),
        10_000
    );
    assert!(CacheHitThresholdBps::try_from_percent(101).is_err());
    assert!(CacheHitThresholdBps::try_new(10_001).is_err());

    assert_eq!(ContextCaptureRecordLimit::default().get(), 200);
    assert!(ContextCaptureRecordLimit::try_new(0).is_err());
    assert_eq!(ContextCaptureRecordLimit::try_new(1).unwrap().get(), 1);
    assert!(ContextCaptureRecordLimit::try_new(10_001).is_err());
    assert_eq!(ContextCaptureDiskMib::default().bytes(), 512 * 1024 * 1024);
    assert!(ContextCaptureDiskMib::try_new(15).is_err());
    assert_eq!(ContextCaptureDiskMib::try_new(16).unwrap().get(), 16);
    assert!(ContextCaptureDiskMib::try_new(64 * 1024 + 1).is_err());
    let decoded: ContextCaptureDiskMib = serde_json::from_str("2048").unwrap();
    assert_eq!(decoded.bytes(), 2 * 1024 * 1024 * 1024);
    assert!(serde_json::from_str::<ContextCaptureRecordLimit>("0").is_err());

    assert_eq!(compute_cache_hit_bps(0, 0), None);
    assert_eq!(compute_cache_hit_bps(0, 2_000), Some(0));
    assert_eq!(compute_cache_hit_bps(1_800, 2_000), Some(9_000));
    assert_eq!(compute_cache_hit_bps(2_500, 2_000), Some(10_000));

    let usage = AcpUsage {
        input_tokens: 300,
        cached_read_tokens: 1_500,
        cached_write_tokens: 200,
        output_tokens: 120,
        thought_tokens: 40,
        total_tokens: 2_120,
    };
    assert_eq!(usage.total_prompt_tokens(), 2_000);
    assert_eq!(usage.cache_hit_bps(), Some(7_500));
}

#[test]
fn gateway_endpoint_and_target_mode_parse_ipv4_ipv6_dns_and_forward_unknown_modes() {
    let ep_v4 = GatewayEndpoint::try_new("192.168.1.50:8787").unwrap();
    assert_eq!(ep_v4.base_url(), "http://192.168.1.50:8787");
    assert_eq!(ep_v4.host(), "192.168.1.50");
    assert_eq!(ep_v4.host_header(), "192.168.1.50:8787");
    assert_eq!(ep_v4.port(), 8787);
    assert_eq!(ep_v4.socket_addr(), "192.168.1.50:8787".parse().ok());

    let ep_default_port = GatewayEndpoint::try_new("http://192.168.1.50/v1/").unwrap();
    assert_eq!(ep_default_port.base_url(), "http://192.168.1.50:8787");

    let ep_port_only = GatewayEndpoint::try_new("9000").unwrap();
    assert_eq!(ep_port_only.base_url(), "http://127.0.0.1:9000");

    let ep_dns = GatewayEndpoint::try_new("devbox.tailnet.ts.net:8899").unwrap();
    assert_eq!(ep_dns.base_url(), "http://devbox.tailnet.ts.net:8899");
    assert_eq!(ep_dns.host(), "devbox.tailnet.ts.net");
    assert_eq!(ep_dns.socket_addr(), None);

    let ep_v6 = GatewayEndpoint::try_new("http://[fd00::42]:8787/v1").unwrap();
    assert_eq!(ep_v6.base_url(), "http://[fd00::42]:8787");
    assert_eq!(ep_v6.host(), "fd00::42");
    assert_eq!(ep_v6.host_header(), "[fd00::42]:8787");
    assert_eq!(ep_v6.socket_addr(), "[fd00::42]:8787".parse().ok());

    let wildcard_v4 = GatewayEndpoint::from_socket_addr("0.0.0.0:8787".parse().unwrap());
    assert_eq!(wildcard_v4.base_url(), "http://127.0.0.1:8787");
    let wildcard_v6 = GatewayEndpoint::from_socket_addr("[::]:8787".parse().unwrap());
    assert_eq!(wildcard_v6.base_url(), "http://[::1]:8787");

    assert!(GatewayEndpoint::try_new("").is_err());
    assert!(GatewayEndpoint::try_new("0").is_err());
    assert!(GatewayEndpoint::try_new("https://192.168.1.50:8787").is_err());
    assert!(GatewayEndpoint::try_new("http://user:pass@192.168.1.50:8787").is_err());
    assert!(GatewayEndpoint::try_new("http://192.168.1.50:8787/custom/path").is_err());
    assert!(GatewayEndpoint::try_new("fd00::42:8787").is_err());

    assert!(is_endpoint_local_keyword("local"));
    assert!(is_endpoint_local_keyword("OFF"));
    assert!(!is_endpoint_local_keyword("192.168.1.50"));

    let unknown_mode: GatewayTargetMode = serde_json::from_str("\"future_cluster\"").unwrap();
    assert_eq!(unknown_mode, GatewayTargetMode::Unknown);
    assert!(!unknown_mode.is_remote());
    assert_eq!(unknown_mode.as_str(), "local");
}
