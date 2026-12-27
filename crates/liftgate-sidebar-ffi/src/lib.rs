//! The only C ABI here is an owned JSON reply to one typed request.
//! Workers share a runtime, never opaque pointers to mutable account state.
use std::{
    ffi::{CStr, CString, c_char},
    panic::catch_unwind,
    sync::OnceLock,
};

use liftgate_sidebar_core::{
    SidebarConfig, SidebarError, SnapshotOptions, fetch_snapshot, open_web_route,
    set_active_provider, start_local_gateway,
};
use serde::Deserialize;
mod maintenance;
mod translation;
use tokio::runtime::{Builder, Runtime};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    config: SidebarConfig,
    action: Action,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Snapshot(SnapshotOptions),
    Translation(translation::Command),
    Maintenance(maintenance::Operation),
    Gateway {
        target_override: Option<String>,
        expected_base_url: String,
        command: Command,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Command {
    SetActiveProvider(String),
    OpenWeb(Option<String>),
    StartGateway,
}

async fn dispatch(request: Request) -> Result<String, SidebarError> {
    static LEASE: OnceLock<std::fs::File> = OnceLock::new();
    let config = &request.config;
    if LEASE.get().is_none() {
        let _ = LEASE.set(liftgate_sidebar_core::hold_bundle(config)?);
    }
    match request.action {
        Action::Maintenance(op) => {
            return Ok(maintenance::run(config, op)
                .await
                .unwrap_or_else(|| serde_json::json!({"failure":"unsupported"}))
                .to_string());
        }
        Action::Translation(command) => {
            return Ok(translation::dispatch(request.config, command)
                .await
                .to_string());
        }
        Action::Snapshot(options) => {
            let snapshot = fetch_snapshot(config, &options).await?;
            return Ok(serde_json::to_string(&snapshot).unwrap_or_else(|_| {
                r#"{"error":"Could not encode the sidebar snapshot"}"#.into()
            }));
        }
        Action::Gateway {
            target_override,
            expected_base_url,
            command,
        } => {
            let selected = target_override.as_deref();
            let expected = &expected_base_url;
            match command {
                Command::SetActiveProvider(id) => {
                    set_active_provider(config, selected, expected, &id).await?
                }
                Command::OpenWeb(route) => {
                    open_web_route(config, selected, expected, route.as_deref())?
                }
                Command::StartGateway => start_local_gateway(config, selected, expected).await?,
            }
        }
    }
    Ok(r#"{"ok":true}"#.into())
}

fn request_json(bytes: &[u8]) -> String {
    static RUNTIME: OnceLock<std::io::Result<Runtime>> = OnceLock::new();
    let Ok(request) = serde_json::from_slice(bytes) else {
        return r#"{"error":"Invalid sidebar request"}"#.into();
    };
    let Ok(runtime) = RUNTIME.get_or_init(|| {
        Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .thread_name("lg-sidebar")
            .build()
    }) else {
        return r#"{"error":"Could not initialize the sidebar runtime"}"#.into();
    };
    runtime
        .block_on(dispatch(request))
        .unwrap_or_else(|err| serde_json::json!({"error": err.to_string()}).to_string())
}

/// Runs on a background Dart isolate. The caller owns the returned UTF-8 buffer.
///
/// # Safety
/// Input must point to a NUL-terminated string that remains valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_request_v1(input: *const c_char) -> *mut c_char {
    request_owned(input, request_json)
}

/// Local-only desktop commands. Never deserialize a gateway config or enter
/// the gateway runtime here. Link owns a separate synchronous runtime.
///
/// # Safety
/// Supply a live, NUL-terminated request and release the result via v1 free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_desktop_v1(input: *const c_char) -> *mut c_char {
    request_owned(input, liftgate_sidebar_desktop::request)
}

#[unsafe(no_mangle)]
pub extern "C" fn liftgate_sidebar_shutdown_v1() {
    liftgate_sidebar_desktop::shutdown();
}

fn request_owned(input: *const c_char, request: fn(&[u8]) -> String) -> *mut c_char {
    if input.is_null() {
        return std::ptr::null_mut();
    }
    catch_unwind(|| {
        // SAFETY: the caller keeps the input buffer live through this synchronous call.
        let bytes = unsafe { CStr::from_ptr(input) }.to_bytes();
        CString::new(request(bytes))
            .map(CString::into_raw)
            .unwrap_or_default()
    })
    .unwrap_or_default()
}

/// # Safety
/// Pass a result of liftgate_sidebar_request_v1 at most once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        // SAFETY: the caller transfers ownership of the allocation created above.
        unsafe { drop(CString::from_raw(ptr)) };
    }
}
