use super::*;
use liftgate_types::config::GatewayEndpoint;
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    net::TcpStream,
};

async fn issue(port: u16, path: &str, token: &str) -> BufReader<TcpStream> {
    let mut stream = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let (method, body) = if path == "/v1/images/models" {
        ("GET", "")
    } else {
        ("POST", "{}")
    };
    let wire = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
         X-Api-Key: client-secret\r\nCookie: session=private\r\nX-Liftgate-Provider: forged\r\n\
         Session_id: thread-42\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(wire.as_bytes()).await.unwrap();
    BufReader::new(stream)
}

async fn headers(stream: &mut BufReader<TcpStream>) -> String {
    let mut text = String::new();
    while !text.ends_with("\r\n\r\n") {
        assert_ne!(stream.read_line(&mut text).await.unwrap(), 0);
    }
    text.to_ascii_lowercase()
}

async fn upstream(
    listener: &TcpListener,
    auth: Option<&str>,
    scope: &str,
    operation: &str,
) -> TcpStream {
    let (socket, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(socket);
    let request = headers(&mut reader).await;
    let method = if operation == "images/models" {
        "get"
    } else {
        "post"
    };
    assert!(request.starts_with(&format!(
        "{method} /l/codex/launch/p/{scope}/v1/{operation} http/1.1\r\n"
    )));
    assert!(request.contains("session_id: thread-42"));
    assert!(!request.contains("private") && !request.contains("client-secret"));
    assert!(!request.contains("forged") && !request.contains("app-token"));
    assert_eq!(request.contains("authorization:"), auth.is_some());
    if let Some(token) = auth {
        assert!(request.contains(&format!("authorization: bearer {token}")));
    }
    if method == "post" {
        let mut body = [0; 2];
        reader.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, b"{}");
    }
    reader.into_inner()
}

#[tokio::test]
async fn scoped_stream_stays_on_its_gateway_and_a_switch_replaces_credentials() {
    let bind = || TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0));
    let local = bind().await.unwrap();
    let port = local.local_addr().unwrap().port();
    let first = bind().await.unwrap();
    let second = bind().await.unwrap();
    let path = std::env::temp_dir().join(format!("lg-bridge-{}", app_token().unwrap()));
    let mut route = Route {
        session_id: "owner".to_owned(),
        port,
        app_token: "app-token".to_owned(),
        upstream: Profile {
            endpoint: GatewayEndpoint::from_socket_addr(first.local_addr().unwrap()),
            credential: Some("upstream-only".to_owned()),
        },
        ssh: None,
        launch: "codex/launch".to_owned(),
        provider: Some("agy".to_owned()),
        image_provider: Some("art".to_owned()),
        model: "demo".to_owned(),
        model_alias: None,
        cli_bin: None,
        tool_mode: "direct".to_owned(),
        no_bypass: true,
        approve_for_me: false,
    };
    route.save(&path).unwrap();
    let _server = AbortOnDropHandle::new(tokio::spawn(serve(
        local,
        path.clone(),
        route.session_id.clone(),
    )));
    let mut wrong = issue(port, "/v1/responses", "bad").await;
    assert!(headers(&mut wrong).await.starts_with("http/1.1 401"));
    let mut control = issue(port, "/api/shutdown", &route.app_token).await;
    assert!(headers(&mut control).await.starts_with("http/1.1 404"));

    let pinned = Route::load(&path)
        .unwrap()
        .unwrap()
        .pin("agy")
        .await
        .unwrap();
    let mut wrong = issue(pinned.port, "/v1/responses", &route.app_token).await;
    assert!(headers(&mut wrong).await.starts_with("http/1.1 401"));

    // The App's separate image route must not override a pinned turn's owner,
    // including during tool discovery.
    for (port, token, scope) in [
        (port, &route.app_token, "art"),
        (pinned.port, &pinned.token, "agy/delegate/agy"),
    ] {
        for operation in ["images/models", "images/generations"] {
            let mut image = issue(port, &format!("/v1/{operation}"), token).await;
            let mut peer = timeout(
                Duration::from_secs(5),
                upstream(&first, Some("upstream-only"), scope, operation),
            )
            .await
            .unwrap();
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await
                .unwrap();
            assert!(headers(&mut image).await.starts_with("http/1.1 200"));
        }
    }

    let mut original = issue(port, "/v1/responses", &route.app_token).await;
    let mut old = upstream(&first, Some("upstream-only"), "agy", "responses").await;
    old.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nContent-Type: text/event-stream\r\n\r\ndata: ",
    )
    .await
    .unwrap();
    assert!(headers(&mut original).await.contains("text/event-stream"));
    let mut prefix = [0; 6];
    original.read_exact(&mut prefix).await.unwrap();
    assert_eq!(&prefix, b"data: ");

    route.upstream = Profile {
        endpoint: GatewayEndpoint::from_socket_addr(second.local_addr().unwrap()),
        credential: None,
    };
    route.save(&path).unwrap();
    let mut current = issue(port, "/v1/responses", &route.app_token).await;
    let mut new = upstream(&second, None, "agy", "responses").await;
    new.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nnew")
        .await
        .unwrap();
    assert!(headers(&mut current).await.starts_with("http/1.1 200"));
    old.write_all(b"old").await.unwrap();
    for (mut stream, expected) in [(original, "old"), (current, "new")] {
        let mut body = String::new();
        stream.read_to_string(&mut body).await.unwrap();
        assert_eq!(body, expected);
    }

    route.session_id = "replacement".to_owned();
    route.save(&path).unwrap();
    let mut stale = issue(port, "/v1/responses", &route.app_token).await;
    assert!(headers(&mut stale).await.starts_with("http/1.1 503"));
    std::fs::remove_file(path.with_extension("route")).unwrap();

    // A later tool result still goes to the same endpoint, even after the
    // desktop switched and then closed.
    let mut followup = issue(pinned.port, "/v1/responses", &pinned.token).await;
    let mut peer = timeout(
        Duration::from_secs(5),
        upstream(
            &first,
            Some("upstream-only"),
            "agy/delegate/agy",
            "responses",
        ),
    )
    .await
    .unwrap();
    peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
        .await
        .unwrap();
    assert!(headers(&mut followup).await.starts_with("http/1.1 200"));
}
