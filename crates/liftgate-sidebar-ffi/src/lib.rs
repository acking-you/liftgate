//! C-ABI dynamic library bridge for the Flutter desktop sidebar (`dart:ffi`).
//!
//! Every exported function catches unwinds, validates pointers and UTF-8 inputs, and returns
//! heap-allocated JSON strings that the Dart side frees via [`liftgate_sidebar_free_string`].

use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};

use liftgate_sidebar_core::{
    SidebarConfig, SnapshotOptions, fetch_snapshot, open_web_route, set_active_provider,
    start_local_gateway,
};
use serde::{Deserialize, Serialize};
use tokio::runtime::{Builder, Runtime};

/// Opaque handle owning the sidebar configuration and a reusable Tokio runtime.
pub struct SidebarHandle {
    runtime: Runtime,
    config: SidebarConfig,
}

#[derive(Serialize)]
struct ActionReply {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Deserialize)]
struct SetProviderRequest {
    provider_id: String,
    #[serde(default)]
    target_override: Option<String>,
}

#[derive(Deserialize)]
struct OpenWebRequest {
    #[serde(default)]
    route: Option<String>,
    #[serde(default)]
    target_override: Option<String>,
    #[serde(default = "default_true")]
    launch_browser: bool,
}

const fn default_true() -> bool {
    true
}

const VERSION_CSTR: &CStr = c"0.3.64";

/// Returns a static NUL-terminated version string for the FFI library.
#[unsafe(no_mangle)]
pub extern "C" fn liftgate_sidebar_version() -> *const c_char {
    VERSION_CSTR.as_ptr()
}

/// Allocates a [`SidebarHandle`] configured from an optional UTF-8 JSON [`SidebarConfig`].
/// Returns null only if runtime initialization fails or a panic occurs.
#[unsafe(no_mangle)]
pub extern "C" fn liftgate_sidebar_create(config_json: *const c_char) -> *mut SidebarHandle {
    catch_unwind(AssertUnwindSafe(|| {
        let config = read_optional_cstr(config_json)
            .and_then(|raw| serde_json::from_str::<SidebarConfig>(raw).ok())
            .unwrap_or_default();
        let Ok(runtime) = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("lg-sidebar-ffi")
            .build()
        else {
            return std::ptr::null_mut();
        };
        Box::into_raw(Box::new(SidebarHandle { runtime, config }))
    }))
    .unwrap_or(std::ptr::null_mut())
}

/// Destroys a [`SidebarHandle`] previously created by [`liftgate_sidebar_create`].
///
/// # Safety
/// `handle` must be null or a valid pointer returned by [`liftgate_sidebar_create`] that has not
/// already been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_destroy(handle: *mut SidebarHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller upholds ownership transfer of a live handle allocated via Box::into_raw.
        let _ = unsafe { Box::from_raw(handle) };
    }));
}

/// Fetches a complete [`liftgate_sidebar_core::SidebarSnapshot`] serialized as a UTF-8 JSON C string.
///
/// # Safety
/// `handle` must be a valid live [`SidebarHandle`]; `options_json` may be null or a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_fetch_snapshot(
    handle: *const SidebarHandle,
    options_json: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(ctx) = (unsafe { handle.as_ref() }) else {
            return into_c_string(
                &serde_json::json!({ "error": "null sidebar handle" }).to_string(),
            );
        };
        let options = read_optional_cstr(options_json)
            .and_then(|raw| serde_json::from_str::<SnapshotOptions>(raw).ok())
            .unwrap_or_default();
        let snap = ctx.runtime.block_on(fetch_snapshot(&ctx.config, &options));
        let json = serde_json::to_string(&snap)
            .unwrap_or_else(|err| serde_json::json!({ "error": err.to_string() }).to_string());
        into_c_string(&json)
    }))
    .unwrap_or_else(|_| into_c_string(r#"{"error":"panic while fetching snapshot"}"#))
}

/// Switches the active default provider on the selected gateway.
///
/// # Safety
/// `handle` must be a valid live [`SidebarHandle`]; `request_json` must be a valid NUL-terminated UTF-8 JSON string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_set_active_provider(
    handle: *const SidebarHandle,
    request_json: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(ctx) = (unsafe { handle.as_ref() }) else {
            return action_error("null sidebar handle");
        };
        let Some(raw) = read_optional_cstr(request_json) else {
            return action_error("missing provider request payload");
        };
        let req: SetProviderRequest = match serde_json::from_str(raw) {
            Ok(parsed) => parsed,
            Err(err) => return action_error(&format!("invalid request json: {err}")),
        };
        match ctx.runtime.block_on(set_active_provider(
            &ctx.config,
            req.target_override.as_deref(),
            &req.provider_id,
        )) {
            Ok(()) => action_ok(Some(req.provider_id)),
            Err(err) => action_error(&err.to_string()),
        }
    }))
    .unwrap_or_else(|_| action_error("panic while switching provider"))
}

/// Resolves an authenticated Liftgate Web Dashboard route and optionally opens it in the browser.
///
/// # Safety
/// `handle` must be a valid live [`SidebarHandle`]; `request_json` may be null or a valid NUL-terminated UTF-8 JSON string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_open_web(
    handle: *const SidebarHandle,
    request_json: *const c_char,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(ctx) = (unsafe { handle.as_ref() }) else {
            return action_error("null sidebar handle");
        };
        let req: OpenWebRequest = read_optional_cstr(request_json)
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or(OpenWebRequest {
                route: None,
                target_override: None,
                launch_browser: true,
            });
        match open_web_route(
            &ctx.config,
            req.target_override.as_deref(),
            req.route.as_deref(),
            req.launch_browser,
        ) {
            Ok(url) => action_ok(Some(url)),
            Err(err) => action_error(&err.to_string()),
        }
    }))
    .unwrap_or_else(|_| action_error("panic while opening web route"))
}

/// Starts the local managed Liftgate daemon if it is currently offline.
///
/// # Safety
/// `handle` must be a valid live [`SidebarHandle`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_start_gateway(
    handle: *const SidebarHandle,
) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(ctx) = (unsafe { handle.as_ref() }) else {
            return action_error("null sidebar handle");
        };
        match ctx.runtime.block_on(start_local_gateway(&ctx.config)) {
            Ok(()) => action_ok(None),
            Err(err) => action_error(&err.to_string()),
        }
    }))
    .unwrap_or_else(|_| action_error("panic while starting gateway"))
}

/// Frees a string previously returned by any `liftgate_sidebar_*` call.
///
/// # Safety
/// `ptr` must be null or a pointer returned by a `liftgate_sidebar_*` function that returns `*mut c_char`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn liftgate_sidebar_free_string(ptr: *mut c_char) {
    if ptr.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: Caller passes back a pointer allocated by `CString::into_raw`.
        let _ = unsafe { CString::from_raw(ptr) };
    }));
}

fn read_optional_cstr<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller provides a valid NUL-terminated C string for the duration of the FFI call.
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

fn into_c_string(s: &str) -> *mut c_char {
    let clean = s.replace('\0', "");
    CString::new(clean)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

fn action_ok(value: Option<String>) -> *mut c_char {
    let payload = ActionReply {
        ok: true,
        value,
        error: None,
    };
    into_c_string(&serde_json::to_string(&payload).unwrap_or_else(|_| r#"{"ok":true}"#.to_owned()))
}

fn action_error(message: &str) -> *mut c_char {
    let payload = ActionReply {
        ok: false,
        value: None,
        error: Some(message.to_owned()),
    };
    into_c_string(
        &serde_json::to_string(&payload)
            .unwrap_or_else(|_| r#"{"ok":false,"error":"serialization error"}"#.to_owned()),
    )
}
