use super::*;
use flate2::{Compression, write::GzEncoder};
use sha2::{Digest as _, Sha256};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpListener,
};

const ARCHIVE: &str = "liftgate-sidebar-aarch64-apple-darwin.tar.gz";

fn bundle(extra: Option<&str>, complete: bool) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for name in [
        "MacOS/liftgate_sidebar",
        "Frameworks/App.framework/App",
        "Frameworks/FlutterMacOS.framework/FlutterMacOS",
        "Frameworks/cnativeapi.framework/cnativeapi",
        "Frameworks/libliftgate_sidebar_ffi.dylib",
    ] {
        if !complete && name.ends_with(".dylib") {
            continue;
        }
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o755);
        tar.append_data(
            &mut header,
            format!("Liftgate Sidebar.app/Contents/{name}"),
            &b"x"[..],
        )
        .unwrap();
    }
    if let Some(entry) = extra {
        let mut header = tar::Header::new_gnu();
        header.set_size(0);
        header.set_mode(0o644);
        header.as_gnu_mut().unwrap().name[..entry.len()].copy_from_slice(entry.as_bytes());
        header.set_cksum();
        tar.append(&header, std::io::empty()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

/// The real asset is on page two, behind a full page of CLI tags. Each
/// installation must independently verify the archive, including forced ones.
async fn install(
    paths: &StatePaths,
    bytes: Vec<u8>,
    digest: Option<&str>,
) -> Result<SidebarInstallOutcome, Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let sums = format!(
        "{}  {ARCHIVE}\n",
        digest.map_or_else(
            || liftgate_upgrade::hex_lower(&Sha256::digest(&bytes)),
            String::from
        )
    );
    let release = serde_json::json!({
        "tag_name":"sidebar-v0.1.0","assets":[
            {"name":ARCHIVE,"browser_download_url":format!("{url}/{ARCHIVE}")},
            {"name":"SHA256SUMS","browser_download_url":format!("{url}/SHA256SUMS")}
        ]
    });
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buffer = [0; 4096];
            let n = stream.read(&mut buffer).await.unwrap();
            let req = String::from_utf8_lossy(&buffer[..n]);
            let path = req.split_ascii_whitespace().nth(1).unwrap();
            let body = if path.ends_with("&page=1") {
                let mut cli = release.clone();
                cli["tag_name"] = "v0.3.65".into();
                serde_json::to_vec(&vec![cli; 30]).unwrap()
            } else if path.ends_with("&page=2") {
                let mut preview = release.clone();
                preview["tag_name"] = "sidebar-v0.2.0-rc.1".into();
                serde_json::to_vec(&[&preview, &release]).unwrap()
            } else if path.ends_with(ARCHIVE) {
                bytes.clone()
            } else {
                assert!(path.ends_with("/SHA256SUMS"));
                sums.as_bytes().to_vec()
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
        }
    });
    let args = SidebarInstallArgs {
        repo: "acking-you/liftgate".into(),
        target: Some("aarch64-apple-darwin".into()),
        base_url: Some(url),
        force: true,
        ..Default::default()
    };
    let result = install_sidebar_with_progress(paths, &args, None).await;
    server.abort();
    result
}

#[tokio::test]
async fn verified_install_preserves_the_last_good_bundle_and_user_files() {
    let temp = tempfile::tempdir().unwrap();
    let paths = StatePaths::resolve(Some(temp.path().into())).unwrap();
    let root = paths.ensure_sidebar_dir().unwrap();
    let prefs = root.join(PREFS_FILE);
    fs::write(&prefs, b"user settings").unwrap();
    fs::write(root.join("notes"), b"keep").unwrap();

    let ok = bundle(None, true);
    let receipt = install(&paths, ok.clone(), None).await.unwrap();
    assert_eq!(receipt.tag, "sidebar-v0.1.0");
    assert_eq!(receipt.status, "installed");
    assert_eq!(
        receipt.sha256,
        Some(liftgate_upgrade::hex_lower(&Sha256::digest(&ok)))
    );

    assert!(matches!(
        install(&paths, ok.clone(), Some(&"0".repeat(64))).await,
        Err(Error::ChecksumMismatch { .. })
    ));
    assert!(matches!(
        install(&paths, ok.clone(), Some("missing")).await,
        Err(Error::MissingChecksum { .. })
    ));
    assert!(matches!(
        install(&paths, bundle(Some("../escape"), true), None).await,
        Err(Error::ExtractFailed { .. })
    ));
    assert!(matches!(
        install(&paths, bundle(None, false), None).await,
        Err(Error::MissingExecutable { .. })
    ));

    // Simulate interruption after moving the old app and before committing the next one.
    fs::rename(root.join(APP_DIR), root.join(PREVIOUS)).unwrap();
    // An idle update check cannot move user files or recover a transaction.
    assert!(release::installed(&root).unwrap().is_none());
    assert!(root.join(PREVIOUS).is_dir());
    assert!(!root.join(APP_DIR).exists());
    let restored = inspect_sidebar_status(&paths).unwrap();
    assert!(restored.installed);
    assert_eq!(
        restored.manifest.as_ref().unwrap().sha256,
        receipt.sha256.unwrap()
    );
    let running = paths.open_sidebar_lock().unwrap();
    running.try_lock_shared().unwrap();
    let live = release::installed(&root).unwrap().unwrap();
    assert_eq!(live.tag, receipt.tag);
    assert_eq!(
        live.installed_at_unix_ms,
        restored.manifest.as_ref().unwrap().installed_at_unix_ms
    );
    assert!(matches!(uninstall_sidebar(&paths, true), Err(Error::InUse)));
    drop(running);
    assert_eq!(
        install(&paths, ok, None).await.unwrap().status,
        "reinstalled"
    );
    assert!(uninstall_sidebar(&paths, false).unwrap().removed_bundle);
    assert_eq!(fs::read(&prefs).unwrap(), b"user settings");
    assert!(uninstall_sidebar(&paths, true).unwrap().removed_prefs);
    assert_eq!(fs::read(root.join("notes")).unwrap(), b"keep");
    assert!(!inspect_sidebar_status(&paths).unwrap().installed);
}
