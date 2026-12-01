use std::io::Write as _;
use std::sync::Arc;

use flate2::Compression;
use flate2::write::GzEncoder;
use serde_json::json;
use tokio::net::TcpListener;
use zip::write::SimpleFileOptions;

use super::*;

#[test]
fn semver_orders_releases_and_prereleases_accurately() {
    let v010 = SemVer::parse("v0.1.0").unwrap();
    let v010_plain = SemVer::parse("0.1.0").unwrap();
    let v020_rc1 = SemVer::parse("v0.2.0-rc.1").unwrap();
    let v020_rc2 = SemVer::parse("v0.2.0-rc.2").unwrap();
    let v020_rc10 = SemVer::parse("v0.2.0-rc.10").unwrap();
    let v020 = SemVer::parse("v0.2.0").unwrap();
    let v100 = SemVer::parse("v1.0.0+20261115").unwrap();

    assert_eq!(v010, v010_plain);
    assert!(v010 < v020_rc1);
    assert!(v020_rc1 < v020_rc2);
    assert!(v020_rc2 < v020_rc10);
    assert!(v020_rc10 < v020);
    assert!(v020 < v100);
}

#[test]
fn sha256sums_parser_handles_gnu_and_bsd_star_prefixes() {
    let digest = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789ABCDEF";
    let sums = format!(
        "# comment\n{digest}  ./liftgate-x86_64-unknown-linux-musl.tar.gz\n\
         fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210 *liftgate-x86_64-pc-windows-msvc.zip\n"
    );
    assert_eq!(
        lookup_sha256_in_sums(&sums, "liftgate-x86_64-unknown-linux-musl.tar.gz").as_deref(),
        Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
    );
    assert_eq!(
        lookup_sha256_in_sums(&sums, "liftgate-x86_64-pc-windows-msvc.zip").as_deref(),
        Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
    );
    assert!(lookup_sha256_in_sums(&sums, "missing.tar.gz").is_none());
}

fn build_mock_zip(liftgate_bytes: &[u8], lg_bytes: &[u8]) -> Vec<u8> {
    let mut cursor = io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("liftgate-x86_64-pc-windows-msvc/liftgate.exe", opts)
            .unwrap();
        zip.write_all(liftgate_bytes).unwrap();
        zip.start_file("liftgate-x86_64-pc-windows-msvc/lg.exe", opts)
            .unwrap();
        zip.write_all(lg_bytes).unwrap();
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

fn build_mock_targz(liftgate_bytes: &[u8], lg_bytes: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    {
        let mut tar = tar::Builder::new(&mut enc);
        for (path, data) in [
            (
                "liftgate-x86_64-unknown-linux-musl/liftgate",
                liftgate_bytes,
            ),
            ("liftgate-x86_64-unknown-linux-musl/lg", lg_bytes),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, path, data).unwrap();
        }
        tar.finish().unwrap();
    }
    enc.finish().unwrap()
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
    let archive_name = archive_filename_for_target(mock_target);
    let new_liftgate_payload = b"UPGRADED-LIFTGATE-BINARY-V99";
    let new_lg_payload = b"UPGRADED-LG-ALIAS-BINARY-V99";
    let archive_bytes = if mock_target.contains("windows") {
        build_mock_zip(new_liftgate_payload, new_lg_payload)
    } else {
        build_mock_targz(new_liftgate_payload, new_lg_payload)
    };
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
    assert!(matches!(err, CliError::UpgradeChecksumMismatch { .. }));
    assert_eq!(fs::read(&installed_lg).unwrap(), new_lg_payload);

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn unpack_and_plan_install_targets_stages_cli_binaries_and_alias() {
    let temp_root = std::env::temp_dir().join(format!("lg-upgrade-cli-{}", Uuid::new_v4()));
    let stage_dir = temp_root.join("stage");
    let bin_dir = temp_root.join("bin");
    fs::create_dir_all(&stage_dir).unwrap();
    fs::create_dir_all(&bin_dir).unwrap();

    let archive_path = stage_dir.join("liftgate-x86_64-pc-windows-msvc.zip");
    let mut cursor = io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("liftgate-x86_64-pc-windows-msvc/liftgate.exe", opts)
            .unwrap();
        zip.write_all(b"LIFTGATE-EXE").unwrap();
        zip.start_file("liftgate-x86_64-pc-windows-msvc/lg.exe", opts)
            .unwrap();
        zip.write_all(b"LG-EXE").unwrap();
        zip.finish().unwrap();
    }
    fs::write(&archive_path, cursor.into_inner()).unwrap();

    let staged = unpack_release_binaries(
        &archive_path,
        "liftgate-x86_64-pc-windows-msvc.zip",
        &stage_dir,
    )
    .unwrap();

    let current_cli = bin_dir.join("liftgate.exe");
    fs::write(&current_cli, b"OLD-CLI").unwrap();
    let targets = plan_install_targets(&current_cli, &staged, "x86_64-pc-windows-msvc");
    assert_eq!(targets.len(), 2);
    assert!(same_file_path(&targets[0].1, &current_cli));

    let _ = fs::remove_dir_all(&temp_root);
}

#[tokio::test]
async fn blocks_appimage_and_app_bundle_in_place_upgrade_while_allowing_check() {
    assert_eq!(
        detect_packaged_bundle_kind_with_env(
            Path::new("/tmp/.mount_liftgaAbCdEf/usr/bin/liftgate"),
            None,
            None,
        ),
        Some("an AppImage runtime mount")
    );
    assert_eq!(
        detect_packaged_bundle_kind_with_env(
            Path::new("/tmp/appimage_extracted_1234/usr/bin/liftgate"),
            None,
            None,
        ),
        Some("an AppImage runtime mount")
    );
    assert_eq!(
        detect_packaged_bundle_kind_with_env(
            Path::new("/opt/squash/usr/bin/liftgate"),
            Some(OsStr::new("/home/dev/Apps/Liftgate.AppImage")),
            Some(OsStr::new("/opt/squash")),
        ),
        Some("an AppImage runtime mount")
    );
    assert_eq!(
        detect_packaged_bundle_kind_with_env(
            Path::new("/home/dev/.cargo/bin/lg"),
            Some(OsStr::new("/home/dev/Apps/Liftgate.AppImage")),
            Some(OsStr::new("/tmp/.mount_liftgaAbCdEf")),
        ),
        None
    );
    assert_eq!(
        detect_packaged_bundle_kind_with_env(
            Path::new("/Applications/Liftgate.app/Contents/MacOS/liftgate"),
            None,
            None,
        ),
        Some("a signed macOS .app bundle")
    );
    assert_eq!(
        detect_packaged_bundle_kind_with_env(
            Path::new("/Users/dev/liftgate-aarch64-apple-darwin/liftgate"),
            None,
            None,
        ),
        None
    );

    let temp_root = std::env::temp_dir().join(format!("lg-upgrade-appimage-{}", Uuid::new_v4()));
    let state_paths = StatePaths::resolve(Some(temp_root.join("state"))).unwrap();
    let appimage_exe = Path::new("/tmp/.mount_liftgaTest/usr/bin/liftgate");
    let archive_name = if COMPILE_TARGET.contains("windows") {
        format!("liftgate-{COMPILE_TARGET}.zip")
    } else {
        format!("liftgate-{COMPILE_TARGET}.tar.gz")
    };
    let mock_url = spawn_mock_release_server(
        "v99.2.0",
        &archive_name,
        vec![1, 2, 3, 4],
        "0000000000000000000000000000000000000000000000000000000000000000",
    )
    .await;
    let check_outcome = execute_upgrade(
        &state_paths,
        &UpgradeArgs {
            check: true,
            base_url: Some(mock_url),
            ..UpgradeArgs::default()
        },
        appimage_exe,
    )
    .await
    .unwrap();
    assert_eq!(check_outcome.status, "update_available");
    assert!(!check_outcome.upgraded);

    let err = execute_upgrade(
        &state_paths,
        &UpgradeArgs {
            check: false,
            version: Some("v0.2.0".to_owned()),
            ..UpgradeArgs::default()
        },
        appimage_exe,
    )
    .await
    .unwrap_err();
    assert!(matches!(
        err,
        CliError::UpgradePackagedBundle {
            ref release_url,
            ..
        } if release_url.ends_with("/releases/tag/v0.2.0")
    ));

    let _ = fs::remove_dir_all(&temp_root);
}

#[test]
fn parses_http_headers_across_proxy_connect_and_redirects() {
    let headers = concat!(
        "HTTP/1.1 200 Connection established\r\n",
        "\r\n",
        "HTTP/1.1 302 Found\r\n",
        "Location: https://storage.googleapis.com/bucket/cli_windows_x64.exe\r\n",
        "Content-Length: 0\r\n",
        "\r\n",
        "HTTP/2 200\r\n",
        "content-type: application/octet-stream\r\n",
        "Content-Length: 234827416\r\n",
        "\r\n"
    );
    let meta = parse_http_headers_text(headers);
    assert_eq!(meta.status_code, Some(200));
    assert_eq!(meta.content_length, Some(234_827_416));

    let err_meta = parse_http_headers_text("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n");
    assert_eq!(err_meta.status_code, Some(404));
    assert_eq!(err_meta.content_length, Some(0));
}

#[tokio::test]
async fn loopback_download_streams_progress_with_total_bytes_and_rate() {
    let payload = vec![0x5Au8; 256 * 1024];
    let mock_url = spawn_mock_release_server(
        "v99.9.9",
        "liftgate-demo.bin",
        payload.clone(),
        "0000000000000000000000000000000000000000000000000000000000000000",
    )
    .await;
    let dl_url = format!("{mock_url}/download/liftgate-demo.bin");
    let temp_file = std::env::temp_dir().join(format!("lg-dl-prog-{}.bin", Uuid::new_v4()));
    let (tx, rx) = watch::channel(TransferProgress::checking("init"));
    let ctx = DownloadProgressContext {
        tx: &tx,
        asset_name: "liftgate-demo.bin".to_owned(),
        target_version: Some("v99.9.9".to_owned()),
        known_total_bytes: None,
    };

    download_url_with_policy_and_progress(
        &dl_url,
        &temp_file,
        MAX_ARCHIVE_BYTES,
        Duration::from_secs(10),
        None,
        false,
        Some(&ctx),
    )
    .await
    .unwrap();

    let final_prog = rx.borrow().clone();
    assert_eq!(final_prog.stage, TransferStage::Downloading);
    assert_eq!(final_prog.downloaded_bytes, payload.len() as u64);
    assert_eq!(final_prog.total_bytes, Some(payload.len() as u64));
    assert_eq!(final_prog.progress_fraction(), Some(1.0));
    assert_eq!(final_prog.eta_secs, Some(0));
    assert_eq!(fs::read(&temp_file).unwrap(), payload);
    let _ = fs::remove_file(&temp_file);
}
