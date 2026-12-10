use super::*;
use serde_json::json;
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpListener;

#[tokio::test]
async fn mock_manifest_install_verifies_sha512_and_rejects_tampered_payload() {
    let temp = std::env::temp_dir().join(format!("lg-agy-inst-test-{}", Uuid::new_v4()));
    let state_paths = StatePaths::resolve(Some(temp.join("state"))).unwrap();
    let install_dir = temp.join("bin");
    fs::create_dir_all(&install_dir).unwrap();

    // Reuse our own compiled test binary or a valid system executable (`curl` / `cmd`)?
    // Even simpler: copy `std::env::current_exe()`? No, test binary exits 0 on `--version`? No, clap/libtest accepts `--help`, wait:
    // Let's check what executable exits 0 on `--version` on every OS: `curl` (`curl.exe --version` on Windows & `curl --version` on Unix)!
    // Or build a tiny payload to test SHA-512 mismatch deterministically first!
    let fake_bytes = b"corrupted-or-fake-payload".to_vec();
    let wrong_sha512 = "a".repeat(128);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let slug = detect_agy_platform_slug().unwrap();
    let manifest_body = serde_json::to_vec(&json!({
        "version": "9.9.9",
        "url": format!("http://{addr}/payload.bin"),
        "sha512": wrong_sha512,
    }))
    .unwrap();
    let expected_manifest_path = format!("/manifests/{slug}.json");

    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut req_buf = vec![0u8; 2048];
            let n = stream.read(&mut req_buf).await.unwrap_or(0);
            let req_str = String::from_utf8_lossy(&req_buf[..n]);
            let body = if req_str.contains(&expected_manifest_path) {
                manifest_body.clone()
            } else {
                fake_bytes.clone()
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.write_all(&body).await;
        }
    });

    let err = execute_agy_install(
        &state_paths,
        &AgyInstallArgs {
            check: false,
            force: true,
            dir: Some(install_dir.clone()),
            proxy: None,
            skip_path: true,
            manifest_base_url: Some(format!("http://{addr}")),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, CliError::AgyChecksumMismatch { .. }));
    assert!(!install_dir.join(agy_binary_filename()).exists());

    srv.abort();
    let _ = fs::remove_dir_all(&temp);
}
