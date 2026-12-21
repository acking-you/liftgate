use super::{Error, Invalid, Result, cli::Storage, emit};
use liftgate_bench_api as api;
use liftgate_bench_settings::{MAX_SETTINGS_BYTES, Manager, Revision, View};
use liftgate_http_transport::{DefaultHttpTransport, HttpRequestSpec};
use serde_json::json;
use std::{
    io::{self, IsTerminal, Read},
    num::NonZeroU16,
    time::Duration,
};

fn input(command: Storage) -> Result<Vec<u8>> {
    match command {
        Storage::Show | Storage::Reload | Storage::Reset => Ok(b"{}".to_vec()),
        Storage::Test | Storage::Set => {
            let mut bytes = Vec::new();
            if !io::stdin().is_terminal() {
                io::stdin()
                    .take(MAX_SETTINGS_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)?;
            }
            if bytes.is_empty() && matches!(command, Storage::Test) {
                return Ok(b"null".to_vec());
            }
            if bytes.is_empty() || bytes.len() > MAX_SETTINGS_BYTES {
                return Err(
                    Invalid("Supply a storage JSON request of at most 32 KiB on stdin").into(),
                );
            }
            Ok(bytes)
        }
    }
}

pub(super) async fn local(command: Storage, mut manager: Manager, pretty: bool) -> Result<bool> {
    let bytes = input(command)?;
    let invalid =
        |_| Invalid("Expected storage JSON on stdin. See the StorageChange schema in lg-bench api");
    match command {
        Storage::Show => {}
        Storage::Test => {
            manager
                .test(serde_json::from_slice(&bytes).map_err(invalid)?)
                .await?;
            return emit(pretty, &json!({"ok":true}));
        }
        Storage::Set => {
            manager
                .set(serde_json::from_slice(&bytes).map_err(invalid)?)
                .await?;
        }
        Storage::Reset => {
            manager.reset(Revision::default()).await?;
        }
        Storage::Reload => {
            return Err(Invalid("Specify --port for the running Bench server").into());
        }
    }
    emit(pretty, &manager.view())
}

pub(super) async fn remote(command: Storage, port: NonZeroU16, pretty: bool) -> Result<bool> {
    let path = match command {
        Storage::Show | Storage::Set => "",
        Storage::Test => "/test",
        Storage::Reset => "/reset",
        Storage::Reload => "/reload",
    };
    let read = matches!(command, Storage::Show);
    let body = if read { None } else { Some(input(command)?) };
    let response = exchange(port, &format!("storage{path}"), body, 200).await?;
    if matches!(command, Storage::Test) {
        if serde_json::from_slice::<serde_json::Value>(&response.body)? != json!({"ok":true}) {
            return Err(Invalid("Unexpected storage test response").into());
        }
        return emit(pretty, &json!({"ok":true}));
    }
    let view: View = serde_json::from_slice(&response.body)?;
    view.storage.validate()?;
    emit(pretty, &view)
}

async fn exchange(
    port: NonZeroU16,
    path: &str,
    body: Option<Vec<u8>>,
    expected: u16,
) -> Result<liftgate_http_transport::HttpBytesResponse> {
    let response = DefaultHttpTransport
        .send_bytes(HttpRequestSpec {
            method: if body.is_none() { "GET" } else { "POST" },
            url: format!("http://127.0.0.1:{port}/api/v1/{path}"),
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.map(Into::into),
            proxy: None,
            force_direct_proxy: true,
            connect_timeout: Duration::from_secs(3),
            total_timeout: Duration::from_secs(120),
        })
        .await?;
    if response.status == expected {
        return Ok(response);
    }
    // A local port can point at another service. Only translate known error
    // codes, never echo an untrusted response to a credential-bearing request.
    let error = serde_json::from_slice::<serde_json::Value>(&response.body).ok();
    let kind = error
        .as_ref()
        .and_then(|v| v.pointer("/error/kind"))
        .and_then(|v| v.as_str());
    Err(match (response.status, kind) {
        (409, Some("stale_settings")) => liftgate_bench_settings::Error::Conflict.into(),
        (409, Some("busy")) => api::Error::Busy.into(),
        (404, Some("not_found")) => api::Error::Missing.into(),
        (422, Some("invalid_request")) => Invalid("Check the request against lg-bench api").into(),
        _ => Error::Remote(response.status),
    })
}

pub(super) async fn cancel(port: NonZeroU16, id: uuid::Uuid, pretty: bool) -> Result<bool> {
    exchange(
        port,
        &format!("runs/{id}/cancel"),
        Some(b"{}".to_vec()),
        202,
    )
    .await?;
    emit(pretty, &json!({"id":id,"cancelling":true}))
}
