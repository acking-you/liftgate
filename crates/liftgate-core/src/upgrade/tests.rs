use std::io::Write as _;
use std::sync::Arc;

use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::json;
use tokio::net::TcpListener;
use zip::write::SimpleFileOptions;

use super::*;
use sha2::{Digest as _, Sha256};
use std::{fs, io};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;

fn archive(target: &str, binaries: &[(&str, &[u8])]) -> Vec<u8> {
    if target.contains("windows") {
        let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, bytes) in binaries {
            zip.start_file(
                format!("release/{name}.exe"),
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            zip.write_all(bytes).unwrap();
        }
        return zip.finish().unwrap().into_inner();
    }
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, data) in binaries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, format!("release/{name}"), *data)
            .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

async fn spawn_mock_release_server(
    tag: &str,
    asset_name: &str,
    archive_bytes: Vec<u8>,
    reported_sha256: &str,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let release_json = json!({
        "tag_name": tag,
        "name": format!("Liftgate {tag}"),
        "html_url": format!("{base_url}/acking-you/liftgate/releases/tag/{tag}"),
        "published_at": "2026-11-15T00:39:51Z",
        "prerelease": false,
        "body": "### Added\n- Fast self-upgrade command",
        "assets": [
            {
                "name": asset_name,
                "browser_download_url": format!("{base_url}/download/{asset_name}"),
                "size": archive_bytes.len(),
                "digest": format!("sha256:{reported_sha256}")
            },
            {
                "name": "SHA256SUMS",
                "browser_download_url": format!("{base_url}/download/SHA256SUMS"),
                "size": 96
            }
        ]
    })
    .to_string()
    .into_bytes();

    let sums_body = format!("{reported_sha256}  {asset_name}\n").into_bytes();
    let asset_route = format!("/download/{asset_name}");
    let archive_arc = Arc::new(archive_bytes);
    let release_arc = Arc::new(release_json);
    let sums_arc = Arc::new(sums_body);

    tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let archive_arc = Arc::clone(&archive_arc);
            let release_arc = Arc::clone(&release_arc);
            let sums_arc = Arc::clone(&sums_arc);
            let asset_route = asset_route.clone();
            tokio::spawn(async move {
                let mut req_buf = [0u8; 2048];
                let n = sock.read(&mut req_buf).await.unwrap_or(0);
                let req_line = String::from_utf8_lossy(&req_buf[..n]);
                let path = req_line
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, body): (&str, &[u8]) = if path.starts_with("/repos/") {
                    ("200 OK", release_arc.as_slice())
                } else if path == "/download/SHA256SUMS" {
                    ("200 OK", sums_arc.as_slice())
                } else if path == asset_route {
                    ("200 OK", archive_arc.as_slice())
                } else {
                    ("404 Not Found", b"not found")
                };
                let hdr = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(body).await;
            });
        }
    });

    base_url
}

#[tokio::test]
async fn end_to_end_check_and_upgrade_replaces_both_binaries_and_verifies_sha256() {
    let temp_root = std::env::temp_dir().join(format!("lg-upgrade-e2e-{}", Uuid::new_v4()));
    let state_dir = temp_root.join("state");
    let bin_dir = temp_root.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let state_paths = StatePaths::resolve(Some(state_dir)).unwrap();

    // Cross-target override (`x86_64-unknown-linux-musl` or `x86_64-pc-windows-msvc`) that
    // differs from host so we exercise pure-Rust archive extraction + atomic dual replacement
    // deterministically without needing to compile an actual inner executable.
    let mock_target = if COMPILE_TARGET.contains("windows") {
        "x86_64-unknown-linux-musl"
    } else {
        "x86_64-pc-windows-msvc"
    };
    let archive_name = Product::Liftgate.archive_name(mock_target);
    let new_liftgate_payload = b"UPGRADED-LIFTGATE-BINARY-V99";
    let new_lg_payload = b"UPGRADED-LG-ALIAS-BINARY-V99";
    let archive_bytes = archive(
        mock_target,
        &[("liftgate", new_liftgate_payload), ("lg", new_lg_payload)],
    );
    let real_sha = hex_lower(&Sha256::digest(&archive_bytes));

    let base_url =
        spawn_mock_release_server("v99.0.0", &archive_name, archive_bytes.clone(), &real_sha).await;

    let ext = if mock_target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    let installed_lg = bin_dir.join(format!("lg{ext}"));
    let installed_liftgate = bin_dir.join(format!("liftgate{ext}"));
    fs::write(&installed_lg, b"OLD-LG-V0").unwrap();
    fs::write(&installed_liftgate, b"OLD-LIFTGATE-V0").unwrap();

    let check_args = UpgradeArgs {
        check: true,
        version: None,
        force: false,
        target: Some(mock_target.to_owned()),
        repo: "acking-you/liftgate".to_owned(),
        proxy: None,
        no_restart: true,
        json: true,
        base_url: Some(base_url.clone()),
    };
    let check_out = execute_upgrade(&state_paths, &check_args, &installed_lg)
        .await
        .unwrap();
    assert_eq!(check_out.status, "update_available");
    assert!(check_out.update_available);
    assert!(!check_out.upgraded);
    assert_eq!(fs::read(&installed_lg).unwrap(), b"OLD-LG-V0");

    let apply_args = UpgradeArgs {
        check: false,
        ..check_args
    };
    let upg_out = execute_upgrade(&state_paths, &apply_args, &installed_lg)
        .await
        .unwrap();
    assert!(upg_out.upgraded);
    assert_eq!(upg_out.sha256.as_deref(), Some(real_sha.as_str()));
    assert_eq!(fs::read(&installed_lg).unwrap(), new_lg_payload);
    assert_eq!(fs::read(&installed_liftgate).unwrap(), new_liftgate_payload);

    // Tampered checksum MUST fail closed without touching installed binaries.
    let bad_sha = "0000000000000000000000000000000000000000000000000000000000000000";
    let bad_url = spawn_mock_release_server("v99.1.0", &archive_name, archive_bytes, bad_sha).await;
    let bad_args = UpgradeArgs {
        base_url: Some(bad_url),
        ..apply_args
    };
    let err = execute_upgrade(&state_paths, &bad_args, &installed_lg)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        CliError::Upgrade(liftgate_upgrade::Error::ChecksumMismatch { .. })
    ));
    assert_eq!(fs::read(&installed_lg).unwrap(), new_lg_payload);

    // Bench has its own digest and install target, even when installed beside both aliases.
    let bench = bin_dir.join(format!("lg-bench{ext}"));
    let asset = Product::Bench.archive_name(mock_target);
    let bytes = archive(mock_target, &[("lg-bench", b"BENCH")]);
    let digest = hex_lower(&Sha256::digest(&bytes));
    for checksum in [bad_sha, &digest] {
        let args = UpgradeArgs {
            base_url: Some(
                spawn_mock_release_server("v99.0.0", &asset, bytes.clone(), checksum).await,
            ),
            target: Some(mock_target.to_owned()),
            ..UpgradeArgs::default()
        };
        let release = Product::Bench
            .check(&args, &bench, None, None)
            .await
            .unwrap();
        let staged = release.stage(&temp_root, None).await;
        if checksum == bad_sha {
            assert!(matches!(
                staged,
                Err(liftgate_upgrade::Error::ChecksumMismatch { .. })
            ));
            assert!(!bench.exists());
        } else {
            staged.unwrap().install().unwrap();
            assert_eq!(fs::read(&bench).unwrap(), b"BENCH");
        }
    }
    assert_eq!(fs::read(&installed_lg).unwrap(), new_lg_payload);
    assert_eq!(fs::read(&installed_liftgate).unwrap(), new_liftgate_payload);
    let _ = fs::remove_dir_all(&temp_root);
}
