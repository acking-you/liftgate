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
