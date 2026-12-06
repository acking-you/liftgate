use std::net::SocketAddr;
use std::path::PathBuf;

use liftgate_harness::HarnessError;
use liftgate_server::provider_runtime::{ProviderProbeError, ProviderRegistryError};
use liftgate_server::{error::AcpError, platform::SessionCwdError};
use liftgate_types::config::AutoUpdateTarget;
use liftgate_types::error::{ValidationError, format_error_chain};
use liftgate_types::provider::ProviderIdError;
use liftgate_types::route::RouteIdError;
use thiserror::Error;

/// Why a `lg route add` member is not `<instance>[:<model>][=<weight>]`.
#[derive(Debug, Error)]
pub enum RouteMemberSpecError {
    #[error("invalid instance id")]
    Provider(#[source] ProviderIdError),
    #[error("invalid model id")]
    Model(#[source] ValidationError),
    #[error("the weight is not a whole number from 1 up")]
    Weight,
}

/// A refusal from the gateway's routing API: its status and error envelope.
#[derive(Debug)]
pub struct RoutingRefusal {
    pub status: u16,
    pub code: String,
    pub message: String,
    /// The envelope's other fields (`report`, `conflict`, `index`, ...).
    pub detail: serde_json::Map<String, serde_json::Value>,
}

/// Structured validation failure for self-upgrade CLI arguments.
#[derive(Debug, Error)]
pub enum UpgradeInputError {
    #[error("refusing non-HTTPS download URL `{url}`")]
    NonHttpsUrl { url: String },

    #[error("repository `{repo}` must be in `owner/name` format")]
    InvalidRepoFormat { repo: String },

    #[error("invalid GitHub repository slug `{repo}`")]
    InvalidRepoSlug { repo: String },

    #[error("invalid release version or tag `{tag}`")]
    InvalidReleaseTag { tag: String },

    #[error("invalid target triple `{target}`")]
    InvalidTargetTriple { target: String },
}

/// Structured network or external download-tool failure.
#[derive(Debug, Error)]
pub enum TransferError {
    #[error("upstream returned HTTP {status}")]
    HttpStatus { status: u16 },

    #[error("transfer timed out")]
    TimedOut,

    #[error("failed to spawn `{tool}`")]
    SpawnTool {
        tool: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("`{tool}` stdout pipe was unavailable")]
    MissingStdoutPipe { tool: &'static str },

    #[error("I/O error communicating with `{tool}`")]
    ToolIo {
        tool: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("`{tool}` exited with {status}")]
    ToolExitStatus {
        tool: &'static str,
        status: std::process::ExitStatus,
    },

    #[error("`{tool}` failed: {stderr}")]
    ToolStderr { tool: &'static str, stderr: String },

    #[error("no HTTPS download utility (`curl`, `wget`, or `fetch`) was found on PATH")]
    NoHttpsDownloadTool,

    #[error("payload exceeded {limit_mib} MiB safety limit")]
    PayloadTooLarge { limit_mib: u64 },

    #[error("invalid JSON response payload")]
    InvalidJson {
        #[from]
        source: serde_json::Error,
    },

    #[error("could not resolve latest release tag from GitHub redirect")]
    MissingReleaseRedirectTag,

    #[error("loopback HTTP {op} failed")]
    LoopbackIo {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },

    #[error("malformed HTTP response header")]
    MalformedHttpHeader,

    #[error("HTTP response header exceeded safety limit")]
    HttpHeaderTooLarge,
}

/// Structured archive, manifest, extraction, or smoke-check failure.
#[derive(Debug, Error)]
pub enum ArchiveError {
    #[error("`SHA256SUMS` for `{tag}` did not contain an entry for `{asset}`")]
    MissingChecksumEntry { tag: String, asset: String },

    #[error("malformed release manifest JSON")]
    MalformedManifestJson {
        #[from]
        source: serde_json::Error,
    },

    #[error("manifest is missing valid version, URL, or 128-character SHA-512 hex digest")]
    InvalidManifestFields,

    #[error("corrupt ZIP archive")]
    CorruptZip {
        #[source]
        source: zip::result::ZipError,
    },

    #[error("failed reading ZIP entry #{index}")]
    ZipEntry {
        index: usize,
        #[source]
        source: zip::result::ZipError,
    },

    #[error("corrupt tar.gz archive")]
    CorruptTarGz {
        #[source]
        source: std::io::Error,
    },

    #[error("corrupt tar entry")]
    CorruptTarEntry {
        #[source]
        source: std::io::Error,
    },

    #[error("invalid tar entry path")]
    InvalidTarEntryPath {
        #[source]
        source: std::io::Error,
    },

    #[error("decompression failed")]
    Decompress {
        #[source]
        source: std::io::Error,
    },

    #[error("extracted binary exceeded {limit_mib} MiB safety limit")]
    ExtractedBinaryTooLarge { limit_mib: u64 },

    #[error("archive did not contain expected executable `{expected}`")]
    MissingExecutable { expected: String },

    #[error("staged binary `--version` smoke check timed out")]
    SmokeCheckTimeout,

    #[error("staged binary failed to execute on this host")]
    SmokeCheckExec {
        #[source]
        source: std::io::Error,
    },

    #[error("staged binary `--version` exited with {status}: {stderr}")]
    SmokeCheckFailed {
        status: std::process::ExitStatus,
        stderr: String,
    },

    #[error("downloaded `agy` binary failed `--version` smoke check")]
    AgySmokeCheckFailed,
}

/// Structured local HTTP/SSE transport failure when talking to a Liftgate daemon.
#[derive(Debug, Error)]
pub enum GatewayTransportError {
    #[error("TCP socket I/O error")]
    Io(#[from] std::io::Error),

    #[error("gateway is not running")]
    NotRunning,

    #[error("request timed out")]
    TimedOut,

    #[error("incomplete HTTP response headers")]
    IncompleteHeaders,

    #[error("HTTP response headers are not valid UTF-8")]
    NonUtf8Headers,

    #[error("missing HTTP status line")]
    MissingStatusLine,

    #[error("invalid HTTP status code")]
    InvalidStatusCode,

    #[error("invalid HTTP chunk header")]
    InvalidChunkHeader,

    #[error("invalid HTTP chunk length")]
    InvalidChunkLength,

    #[error("truncated HTTP chunked response body")]
    TruncatedChunk,

    #[error("SSE stream buffer exceeded {max_bytes} bytes")]
    SseBufferExceeded { max_bytes: usize },
}

/// Structured failure when terminating a managed background daemon.
#[derive(Debug, Error)]
pub enum DaemonStopError {
    #[error("OS process termination failed")]
    Os(#[from] std::io::Error),

    #[error("process remained alive after termination signal")]
    StillAliveAfterSignal,

    #[error("PID {pid} exceeds platform `pid_t` range")]
    PidOutOfRange { pid: u32 },
}

/// Structured failure when launching a desktop GUI harness or helper process.
#[derive(Debug, Error)]
pub enum DesktopLaunchError {
    #[error("failed to locate current `liftgate` executable")]
    LocateCurrentExe(#[source] std::io::Error),

    #[error("failed to spawn `{}`", executable.display())]
    Spawn {
        executable: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to invoke `{}` for package `{package_family_name}`", executable.display())]
    MsixInvoke {
        executable: PathBuf,
        package_family_name: String,
        #[source]
        source: std::io::Error,
    },

    #[error(
        "`Invoke-CommandInDesktopPackage` (`{package_family_name}!{app_id}`) exited with {status}"
    )]
    MsixExitStatus {
        package_family_name: String,
        app_id: String,
        status: std::process::ExitStatus,
    },

    #[error("{detail}")]
    MsixReported { detail: String },
}

#[derive(Debug, Error)]
pub enum CliError {
    #[error("failed to write shell completions")]
    CompletionOutput(#[source] std::io::Error),

    #[error("invalid gateway configuration")]
    Validation {
        #[from]
        source: ValidationError,
    },

    #[error("Antigravity CLI (`agy`) is not installed or not found in PATH")]
    AgyBinaryNotFound,

    #[error(
        "official Antigravity CLI does not currently publish prebuilt binaries for `{os}/{arch}` (supported: 64-bit Windows, macOS, Linux, and Android)"
    )]
    AgyPlatformUnsupported { os: String, arch: String },

    #[error(
        "SHA-512 verification failed for Antigravity CLI payload `{asset}` (expected `{expected}`, got `{actual}`)"
    )]
    AgyChecksumMismatch {
        asset: String,
        expected: String,
        actual: String,
    },

    #[error("failed to query or download Antigravity CLI (`agy`) from `{url}`")]
    AgyNetwork {
        url: String,
        #[source]
        source: TransferError,
    },

    #[error("failed to verify or unpack Antigravity CLI payload `{asset}`")]
    AgyArchive {
        asset: String,
        #[source]
        source: ArchiveError,
    },

    #[error("Antigravity upstream connectivity test failed: {detail}")]
    AgyProxyProbeFailed { detail: String },

    #[error(
        "no system or environment proxy was detected; pass an explicit address such as `lg proxy 7890` or `lg proxy http://127.0.0.1:7890`"
    )]
    NoSystemProxyDetected,

    #[error("failed to prepare isolated ACP session directory")]
    PrepareCwd {
        #[from]
        source: SessionCwdError,
    },

    #[error("failed to initialize `agy acp` subprocess")]
    AcpInit {
        #[from]
        source: AcpError,
    },

    #[error("failed to bind HTTP listener on `{addr}`")]
    BindListener {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },

    #[error("HTTP server runtime error")]
    Serve {
        #[source]
        source: std::io::Error,
    },

    #[error(
        "could not determine user home directory; set `LIFTGATE_HOME` or `HOME` / `USERPROFILE`"
    )]
    NoHomeDirectory,

    #[error("invalid provider id `{raw}`")]
    InvalidProviderId {
        raw: String,
        #[source]
        source: ProviderIdError,
    },

    #[error("invalid route id `{raw}`")]
    InvalidRouteId {
        raw: String,
        #[source]
        source: RouteIdError,
    },

    #[error("invalid route member `{raw}`")]
    InvalidRouteMember {
        raw: String,
        #[source]
        source: RouteMemberSpecError,
    },

    #[error("unknown pool selection `{raw}`")]
    UnknownSelect { raw: String },

    #[error("unknown stick mode `{raw}`")]
    UnknownStick { raw: String },

    #[error("unknown error class `{raw}`")]
    UnknownErrorClass { raw: String },

    #[error("invalid cooldown `{raw}`")]
    InvalidCooldown { raw: String },

    #[error("`--agent-commits` is `direct` or `review`, not `{raw}`")]
    UnknownAgentCommits { raw: String },

    #[error("route `{id}` not found")]
    UnknownRoute { id: String },

    #[error("revision {revision} of route `{id}` not found")]
    UnknownRouteRevision { id: String, revision: u64 },

    #[error("invalid session id `{raw}`")]
    InvalidSessionId { raw: String },

    #[error("session `{id}` not found")]
    UnknownSession { id: String },

    #[error("`self` names the session of this launch, but `LIFTGATE_LAUNCH_ID` is not set")]
    NoLaunchScope,

    #[error("no session of launch `{launch}` has made a request yet")]
    NoSessionForLaunch { launch: String },

    #[error("trace `{id}` not found")]
    UnknownTrace { id: String },

    #[error("there is no open changeset")]
    NoOpenChangeset,

    #[error("{what} lives in the running gateway's memory")]
    RoutingNeedsGateway { what: &'static str },

    #[error("the routing change was refused")]
    RoutingChange {
        #[source]
        source: Box<liftgate_routing::ManageError>,
    },

    #[error("the gateway refused the routing call ({}): {}", .0.code, .0.message)]
    RoutingRefused(Box<RoutingRefusal>),

    #[error("failed to read or write MCP messages on standard input/output")]
    McpStdio(#[source] std::io::Error),

    #[error("failed to start the editor `{editor}`")]
    EditorFailed {
        editor: String,
        #[source]
        source: std::io::Error,
    },

    #[error("the editor `{editor}` exited with status {status}")]
    EditorExited { editor: String, status: i32 },

    #[error("failed to prepare the document to edit at `{}`", path.display())]
    EditDocument {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("`{}` is not a valid route graph document", path.display())]
    GraphDocument {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("invalid model id `{raw}`")]
    InvalidModelId {
        raw: String,
        #[source]
        source: ValidationError,
    },

    #[error("unknown provider driver `{raw}`")]
    UnknownProviderDriver { raw: String },

    #[error("custom provider `{id}` needs a wire driver")]
    CustomProviderNeedsDriver { id: String },

    #[error(
        "new provider requires either `<id>` with `--driver`, `--driver <driver>`, or `--from <provider_id>`"
    )]
    ProviderAddNeedsIdOrDriver,

    #[error("provider `{id}` uses driver `{actual}`, expected `{expected}`")]
    ProviderDriverMismatch {
        id: String,
        expected: &'static str,
        actual: &'static str,
    },

    #[error("CLI sign-in for provider `{id}` exited with status {exit_code}")]
    ProviderCliLoginFailed { id: String, exit_code: i32 },

    #[error("provider `{id}` (`{driver}`) does not support `--cli` sign-in")]
    ProviderCliLoginUnsupported { id: String, driver: &'static str },

    #[error("`{id}` is not signed in: its CLI reports no signed-in account after the sign-in")]
    ProviderNotSignedIn { id: String },

    #[error("the sign-in of `{id}` was cancelled from the dashboard")]
    LoginCancelled { id: String },

    #[error("`{id}` signs in to Antigravity on its own, in its own home")]
    AgySignsInOnItsOwn { id: String },

    #[error(
        "`{id}` cannot keep an Antigravity sign-in of its own here, and signing it in would replace the sign-in `agy` uses"
    )]
    AgySignInUnavailable { id: String },

    #[error(
        "agy found a sign-in in a new, empty home, so on this computer `{id}` cannot keep one of its own; nothing was signed in"
    )]
    AgySignInShared { id: String },

    #[error(
        "agy saved the sign-in of `{id}` where every agy on this computer finds it, so it may now be the sign-in `agy` uses"
    )]
    AgySignInLeaked { id: String },

    #[error("`agy usage` answered neither signed in nor signed out")]
    AgyUsageNoAnswer,

    #[error("failed to prepare the agy home `{}`", path.display())]
    AgyHome {
        path: PathBuf,
        #[source]
        source: liftgate_provider_instances::HomeError,
    },

    #[error("invalid optimization mode `{raw}`")]
    InvalidOptimizationMode { raw: String },

    #[error("invalid provider route `{spec}`")]
    InvalidProviderRoute { spec: String },

    #[error("no API key was provided")]
    EmptyApiKey,

    #[error("failed to read the API key from the terminal or standard input")]
    ReadApiKey {
        #[source]
        source: std::io::Error,
    },

    #[error("provider registry error")]
    ProviderRegistry {
        #[source]
        source: ProviderRegistryError,
    },

    #[error("providers are configured on the remote gateway at {url}")]
    RemoteProviderConfig { url: String },

    #[error("provider `{id}` signs in through its own CLI, not an API key")]
    ProviderUsesCliLogin { id: String, command: &'static str },

    #[error("provider `{id}` was created elsewhere while this command ran; run it again")]
    ProviderIdTaken { id: String },

    #[error("provider ID `{id}` is already in use or has a removed instance's retained sign-in")]
    ProviderExists { id: String },

    #[error("provider connectivity test failed")]
    ProviderProbe {
        #[source]
        source: ProviderProbeError,
    },

    #[error("filesystem operation failed at `{}`", path.display())]
    StateIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid JSON file at `{}`", path.display())]
    StateJson {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("configuration file `{}` must contain a top-level JSON object (`{{ ... }}`)", path.display())]
    ConfigRootNotObject { path: PathBuf },

    #[error("invalid JSON/JSONC in environment variable `{var}`")]
    InvalidEnvConfigJson {
        var: &'static str,
        #[source]
        source: serde_json::Error,
    },

    #[error("environment variable `{var}` must evaluate to a top-level JSON object (`{{ ... }}`)")]
    EnvConfigNotObject { var: &'static str },

    #[error(
        "unsupported or malformed YAML layout in `{}`: {detail}",
        path.display()
    )]
    UnsupportedYamlLayout { path: PathBuf, detail: String },

    #[error("configuration file `{}` exceeds {limit} byte safety limit", path.display())]
    ConfigFileTooLarge { path: PathBuf, limit: u64 },

    #[error("file `{}` is not valid UTF-8", path.display())]
    StateUtf8 {
        path: PathBuf,
        #[source]
        source: std::string::FromUtf8Error,
    },

    #[error(
        "another process is already listening on `{addr}` (not managed by this state directory); pass `--listen <addr>` or stop that process first"
    )]
    PortOccupiedUnmanaged { addr: SocketAddr },

    #[error("failed to spawn background `liftgate` daemon")]
    DaemonSpawn {
        #[source]
        source: std::io::Error,
    },

    #[error("background gateway exited unexpectedly (exit code: {code:?})\n{log_tail}")]
    DaemonExitedEarly { code: Option<i32>, log_tail: String },

    #[error("timed out waiting for gateway PID {pid} at `{url}` (inspect logs at `{}`)", log_path.display())]
    DaemonHealthTimeout {
        pid: u32,
        url: String,
        log_path: PathBuf,
    },

    #[error("the background gateway launch was cancelled or replaced")]
    DaemonLaunchCancelled,

    #[error("another daemon operation holds `{}`", path.display())]
    DaemonLockBusy { path: PathBuf },

    #[error("background gateway initialization exceeded its deadline")]
    DaemonInitTimeout,

    #[error("failed to stop background gateway (PID {pid})")]
    DaemonStopFailed {
        pid: u32,
        #[source]
        source: DaemonStopError,
    },

    #[error("gateway is not running or unreachable at `{url}`")]
    GatewayUnreachable {
        url: String,
        #[source]
        source: GatewayTransportError,
    },

    #[error(
        "`{operation}` manages a local daemon and cannot run while targeting remote gateway `{endpoint}`"
    )]
    UnsupportedInRemoteMode {
        operation: &'static str,
        endpoint: String,
    },

    #[error("gateway request `{url}` failed with HTTP {status}: {body}")]
    GatewayHttpStatus {
        url: String,
        status: u16,
        body: String,
    },

    #[error("failed to decode JSON response from `{url}`")]
    GatewayBadJson {
        url: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("`{tool}` CLI executable was not found ({hint})")]
    HarnessNotFound {
        tool: &'static str,
        hint: &'static str,
    },

    #[error("failed to run `{tool}` at `{}`", path.display())]
    HarnessSpawn {
        tool: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("`{app}` desktop application was not found ({hint})")]
    DesktopAppNotFound {
        app: &'static str,
        hint: &'static str,
    },

    #[error(
        "`{app}` is already running (PID {pids}); close it first or pass `--restart-app` so Liftgate can inject session config cleanly"
    )]
    DesktopAppAlreadyRunning { app: &'static str, pids: String },

    #[error(
        "Codex App profile is in use at `{path}`. Close its window before reopening it, or use `--ephemeral` for a disposable window."
    )]
    CodexProfileInUse { path: PathBuf },

    #[error("Claude Desktop profile is in use (`{path}`). Close its window before reopening it.")]
    ClaudeProfileInUse { path: PathBuf },

    #[error("failed to launch `{app}`")]
    DesktopAppLaunchFailed {
        app: &'static str,
        #[source]
        source: DesktopLaunchError,
    },

    #[error("failed to open browser for `{url}`")]
    BrowserOpen {
        url: String,
        #[source]
        source: std::io::Error,
    },

    #[error("`{feature}` requires an interactive terminal (TTY)")]
    NotInteractiveTerminal { feature: &'static str },

    #[error("interactive terminal UI error")]
    TuiIo {
        #[source]
        source: std::io::Error,
    },

    #[error("invalid alias name `{name}` (must be a plain executable stem such as `lg`)")]
    InvalidAliasName { name: String },

    #[error(
        "alias target `{}` already exists; pass `--force` to replace it or `--uninstall` to remove it",
        path.display()
    )]
    AliasTargetExists { path: PathBuf },

    #[error("invalid upgrade parameter")]
    UpgradeInvalidInput {
        #[from]
        source: UpgradeInputError,
    },

    #[error("failed to query or download release from `{url}`")]
    UpgradeNetwork {
        url: String,
        #[source]
        source: TransferError,
    },

    #[error("release `{tag}` has no prebuilt archive for target `{target}`")]
    UpgradeUnsupportedTarget { tag: String, target: String },

    #[error("SHA-256 verification failed for `{asset}` (expected `{expected}`, got `{actual}`)")]
    UpgradeChecksumMismatch {
        asset: String,
        expected: String,
        actual: String,
    },

    #[error("failed to verify or unpack release archive `{asset}`")]
    UpgradeArchive {
        asset: String,
        #[source]
        source: ArchiveError,
    },

    #[error("permission denied replacing `{}`", path.display())]
    UpgradePermissionDenied {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error(
        "in-place binary self-upgrade is not supported when running inside {bundle_kind} (`{}`); download the latest desktop package from `{release_url}` instead",
        exe_path.display()
    )]
    UpgradePackagedBundle {
        bundle_kind: &'static str,
        exe_path: PathBuf,
        release_url: String,
    },

    #[error(
        "unknown auto-update target `{value}` (expected one of: `lg`, `agy`, `codex`, `claude`, `opencode`, `omp`, or `all`)"
    )]
    UnknownAutoUpdateTarget { value: String },

    #[error("`{target}` update command failed: {detail}")]
    HarnessAutoUpdateFailed {
        target: AutoUpdateTarget,
        detail: String,
    },

    #[error(transparent)]
    HarnessConfig(HarnessError),
}

impl CliError {
    /// Formats this error together with its full [`std::error::Error::source`] chain.
    #[must_use]
    pub fn display_chain(&self) -> String {
        format_error_chain(self)
    }
}

impl From<HarnessError> for CliError {
    fn from(err: HarnessError) -> Self {
        match err {
            HarnessError::NoHomeDirectory => Self::NoHomeDirectory,
            HarnessError::Io { path, source } => Self::StateIo { path, source },
            HarnessError::Json { path, source } => Self::StateJson { path, source },
            HarnessError::Utf8 { path, source } => Self::StateUtf8 { path, source },
            HarnessError::ConfigRootNotObject { path } => Self::ConfigRootNotObject { path },
            HarnessError::PiProvidersNotObject { .. }
            | HarnessError::PiExtensionOccupied { .. } => Self::HarnessConfig(err),
            HarnessError::InvalidEnvConfigJson { var, source } => {
                Self::InvalidEnvConfigJson { var, source }
            }
            HarnessError::EnvConfigNotObject { var } => Self::EnvConfigNotObject { var },
            HarnessError::UnsupportedYamlLayout { path, detail } => {
                Self::UnsupportedYamlLayout { path, detail }
            }
            HarnessError::HarnessNotFound { tool, hint } => Self::HarnessNotFound { tool, hint },
        }
    }
}

/// Returns an actionable recovery hint for `err` using `bin` as the CLI command name.
#[must_use]
pub fn recovery_hint_for_error(err: &CliError, bin: &str) -> Option<String> {
    match err {
        CliError::AgyBinaryNotFound => Some(format!(
            "Run `{bin} agy install` to download & install Antigravity CLI automatically, then `{bin} agy login` to sign in."
        )),
        CliError::NoSystemProxyDetected => Some(format!(
            "Set an explicit proxy with `{bin} proxy 7890` (or `{bin} proxy socks5://127.0.0.1:1080`), or clear with `{bin} proxy off`."
        )),
        CliError::AgyArchive { .. } => Some(format!(
            "Verify the downloaded archive or update Liftgate with `{bin} upgrade`, then re-run `{bin} agy update --force`."
        )),
        CliError::AgyNetwork { .. } | CliError::AgyProxyProbeFailed { .. } => Some(format!(
            "If your network requires a proxy to reach Google Cloud Storage, configure `{bin} proxy <port_or_url>` first and re-run `{bin} agy install`."
        )),
        CliError::GatewayUnreachable { url, .. } => {
            let is_loopback = url.contains("://127.0.0.1")
                || url.contains("://[::1]")
                || url.contains("://localhost");
            if is_loopback {
                Some(format!(
                    "Start the background gateway with `{bin} up` (or `{bin} start`), or check `{bin} status`."
                ))
            } else {
                Some(format!(
                    "Verify the remote Liftgate server is running (`liftgate serve --listen 0.0.0.0:8787`) and reachable, pass `--no-verify` when pre-configuring offline, or switch back to local mode with `{bin} remote local`."
                ))
            }
        }
        CliError::UnsupportedInRemoteMode { .. } => Some(format!(
            "Switch back to local daemon mode with `{bin} remote local` (or pass `--listen 127.0.0.1:8787`), or run daemon lifecycle commands directly on the remote host."
        )),
        CliError::PortOccupiedUnmanaged { .. } => Some(format!(
            "Run `{bin} status` to inspect the active listener, or bind another port with `--listen 127.0.0.1:8788`."
        )),
        CliError::DaemonExitedEarly { .. } | CliError::DaemonHealthTimeout { .. } => Some(format!(
            "Inspect `{bin} logs -n 80` and `{bin} doctor` for startup diagnostics."
        )),
        CliError::GatewayHttpStatus { status: 401, .. } => Some(format!(
            "Pass `--api-key <key>` or export `AGY_GATEWAY_API_KEY` matching the running gateway (`{bin} status`)."
        )),
        CliError::UpgradeNetwork { .. } => Some(format!(
            "Check network connectivity, pass `--proxy <url>` (or set `HTTPS_PROXY`), or set `GITHUB_TOKEN` if rate-limited (`{bin} upgrade --check`)."
        )),
        CliError::UpgradePermissionDenied { .. } => Some(
            "Re-run with elevated permissions (e.g. `sudo lg upgrade`) or install into a user-writable directory such as `~/.cargo/bin`."
                .to_owned(),
        ),
        CliError::UpgradePackagedBundle { release_url, .. } => Some(format!(
            "Open `{release_url}` to download the updated desktop package (`.AppImage`, `.dmg`, or `-setup.exe`); `--check` remains supported."
        )),
        CliError::UpgradeUnsupportedTarget { .. } => Some(
            "Install from source with `cargo install --git https://github.com/acking-you/liftgate liftgate` or specify `--target <triple>`."
                .to_owned(),
        ),
        CliError::DesktopAppAlreadyRunning { .. } => Some(
            "Close the running desktop app window first, or re-run with `--restart-app` to restart it automatically with Liftgate configuration."
                .to_owned(),
        ),
        CliError::DesktopAppNotFound { .. } => Some(format!(
            "Run `{bin} doctor` to inspect detected desktop installations, or specify an explicit path via `--codex-app-bin` / `--claude-desktop-bin`."
        )),
        CliError::InvalidEnvConfigJson { var, .. } | CliError::EnvConfigNotObject { var } => {
            Some(format!(
                "Fix `{var}` so it contains a valid JSON/JSONC object (`{{ ... }}`), or unset `{var}` before launching."
            ))
        }
        CliError::UnsupportedYamlLayout { path, .. } => Some(format!(
            "Convert `{}` to standard space-indented YAML mappings/lists before re-running `lg config omp`.",
            path.display()
        )),
        CliError::UnknownAutoUpdateTarget { .. } => Some(format!(
            "Open `{bin} auto-update` for the interactive manager, or pass `lg`, `agy`, `codex`, `claude`, `opencode`, `omp`, or `--all`."
        )),
        CliError::InvalidProviderId { .. } => Some(format!(
            "Run `{bin} provider` to list providers; ids are lowercase letters, digits, `-` and `_`."
        )),
        CliError::InvalidRouteId { .. } => Some(format!(
            "Run `{bin} route` to list routes; route ids are lowercase letters, digits, `-` and `_` (optional `route:` prefix)."
        )),
        CliError::InvalidRouteMember { .. } => Some(format!(
            "Write a member as `<instance>[:<model>][=<weight>]`, e.g. `openai:gpt-5.4=30`; `{bin} provider` lists instance ids."
        )),
        CliError::UnknownSelect { .. } => Some(
            "Use `weighted` (the default), `priority`, `least_busy` or `quota`.".to_owned(),
        ),
        CliError::UnknownStick { .. } => {
            Some("Use `session` (the default) or `request`.".to_owned())
        }
        CliError::UnknownErrorClass { .. } => Some(
            "Use `quota_exhausted`, `rate_limited`, `auth_failed`, `model_unavailable`, `context_overflow`, `upstream_unavailable`, `timeout`, `connection`, `protocol`, `invalid_request`, `slow_start` or `any`."
                .to_owned(),
        ),
        CliError::InvalidCooldown { .. } => {
            Some("Use `auto` (by error), `none`, or a number of seconds.".to_owned())
        }
        CliError::UnknownAgentCommits { .. } => Some(format!(
            "`{bin} route settings --agent-commits review` makes an agent's commit wait for you."
        )),
        CliError::UnknownRoute { .. } | CliError::UnknownRouteRevision { .. } => Some(format!(
            "Run `{bin} route` to list route graphs, or `{bin} route revisions <id>` for a graph's revisions."
        )),
        CliError::InvalidSessionId { .. }
        | CliError::UnknownSession { .. }
        | CliError::NoSessionForLaunch { .. } => Some(format!(
            "Run `{bin} session` to list sessions; ids look like `ses_0123456789ab`."
        )),
        CliError::NoLaunchScope => Some(format!(
            "Run it from a harness a launcher started (`{bin} cx`, `{bin} cc`, ...), or name the session: `{bin} session` lists them."
        )),
        CliError::UnknownTrace { .. } => Some(format!("Run `{bin} trace` to list recent traces.")),
        CliError::NoOpenChangeset => Some(format!(
            "Stage an edit with `--draft` first, e.g. `{bin} route bind codex coding --draft`."
        )),
        CliError::RoutingNeedsGateway { .. } => Some(format!(
            "Start the gateway first with `{bin} start`, or select a remote gateway with `{bin} remote`."
        )),
        CliError::RoutingChange { source } => routing_change_hint(source, bin),
        CliError::RoutingRefused(refusal) => match refusal.code.as_str() {
            "conflict" | "rebase_failed" => Some(format!(
                "The configuration changed since the changeset was opened: `{bin} route diff` shows both sides; `{bin} route commit --rebase` replays the edits on top."
            )),
            "invalid_draft" => Some(format!(
                "Fix the problems listed, then commit again; `{bin} route discard` drops the changeset."
            )),
            _ => None,
        },
        CliError::EditorFailed { .. } | CliError::EditorExited { .. } => Some(
            "Set `VISUAL` or `EDITOR` to your editor (one that waits, e.g. `code --wait`), or pass the document with `--file`."
                .to_owned(),
        ),
        CliError::EditDocument { .. } => Some(
            "Check permissions and free space of the Liftgate state directory (`~/.liftgate`)."
                .to_owned(),
        ),
        CliError::GraphDocument { path, .. } => Some(format!(
            "Your edits are kept at `{}`: fix the JSON and pass it back with `--file`.",
            path.display()
        )),
        CliError::ProviderRegistry { source } => Some(match source {
            ProviderRegistryError::UnknownProvider { .. }
            | ProviderRegistryError::InvalidRouteSpec { .. } => format!(
                "Run `{bin} provider` to list providers, or `{bin} provider add <id> --driver ...` to register one."
            ),
            ProviderRegistryError::ProviderDisabled { provider_id } => {
                format!("Enable it first: `{bin} provider enable {provider_id}`.")
            }
            ProviderRegistryError::ActiveProviderCannotBeDisabled { .. } => {
                format!("Switch the default first: `{bin} provider use <other-id>`.")
            }
            ProviderRegistryError::PreviousResponseNotFound { .. } => {
                "Start a new conversation; the stored history has expired.".to_owned()
            }
            ProviderRegistryError::InstanceLimit => "Choose a custom instance ID.".to_owned(),
            ProviderRegistryError::CorruptStateFile { .. }
            | ProviderRegistryError::ReadStateFile { .. } => {
                "Fix the JSON by hand, or move the file away to start from defaults.".to_owned()
            }
            ProviderRegistryError::Persist(_) | ProviderRegistryError::DeleteStateDir { .. } => {
                "Check permissions and free space of the Liftgate state directory (`~/.liftgate`)."
                    .to_owned()
            }
        }),
        CliError::UnknownProviderDriver { .. }
        | CliError::CustomProviderNeedsDriver { .. }
        | CliError::ProviderAddNeedsIdOrDriver => {
            Some(format!(
                "Pass `--driver openai|anthropic|gemini|codex-app-server|grok-acp|agy-acp`, e.g. `{bin} provider add my-vllm --driver openai --endpoint http://127.0.0.1:8000/v1`."
            ))
        }
        CliError::InvalidOptimizationMode { .. } => {
            Some("Use `optimized` (default) or `passthrough` (forward harness context verbatim).".to_owned())
        }
        CliError::InvalidProviderRoute { .. } => Some(format!(
            "Use `--provider <id>` or `--provider <id>@optimized|passthrough`; `{bin} provider` lists ids."
        )),
        CliError::EmptyApiKey | CliError::ReadApiKey { .. } => Some(format!(
            "Paste the key at the hidden prompt, pipe it (`printf %s \"$KEY\" | {bin} provider login <id>`), or bind an env var with `--env VAR`."
        )),
        CliError::RemoteProviderConfig { .. } => Some(format!(
            "Provider profiles and keys live on the gateway host: run `{bin} provider ...` there, or `{bin} remote local` to manage this machine. `use` and `opt` work remotely."
        )),
        CliError::ProviderUsesCliLogin { command, .. } => {
            Some(format!("Sign in with `{command}` instead."))
        }
        CliError::ProviderNotSignedIn { id } => Some(format!(
            "Run `{bin} provider login {id}` again and finish the sign-in in the browser it opens."
        )),
        CliError::AgySignsInOnItsOwn { id } => Some(format!(
            "Run `{bin} provider login {id}`: it signs `{id}` in there, then tests it."
        )),
        CliError::AgySignInUnavailable { .. } | CliError::AgySignInShared { .. } => Some(format!(
            "Sign in `agy` itself with `{bin} agy login`; `{bin} provider fork agy` adds an instance that shares that sign-in."
        )),
        CliError::AgyUsageNoAnswer => Some(
            "Check the network and the proxy `agy` uses, then try again.".to_owned(),
        ),
        CliError::AgySignInLeaked { .. } => Some(format!(
            "Run `agy` to see which account it uses now, and `{bin} agy login` to sign it in again if needed."
        )),
        CliError::ProviderExists { .. } => Some(format!(
            "Pick another ID (`{bin} provider` lists the IDs in use). To reuse a removed instance's sign-in on purpose, pass its directory with `--data-dir`."
        )),
        CliError::ProviderProbe { .. } => Some(format!(
            "Check the key with `{bin} provider login <id>`, the endpoint with `{bin} provider show <id>`, or a proxy with `{bin} provider add <id> --proxy ...`."
        )),
        _ => None,
    }
}

/// What to do about a refused routing change.
fn routing_change_hint(source: &liftgate_routing::ManageError, bin: &str) -> Option<String> {
    use liftgate_routing::ManageError;
    match source {
        ManageError::Conflict(_) | ManageError::Rebase { .. } => Some(format!(
            "The configuration changed since the changeset was opened: `{bin} route diff` shows both sides; `{bin} route commit --rebase` replays the edits on top."
        )),
        ManageError::Invalid(_) => Some(format!(
            "Fix the problems listed, then commit again; `{bin} route discard` drops the changeset."
        )),
        ManageError::UnknownChangeset(_) => Some(format!(
            "Run `{bin} route changesets` to list open changesets."
        )),
        ManageError::UnknownRoute(_) => Some(format!("Run `{bin} route` to list route graphs.")),
        ManageError::Store(_) | ManageError::StoreUnavailable(_) => Some(
            "Check permissions and free space of the Liftgate state directory (`~/.liftgate/routing`)."
                .to_owned(),
        ),
        _ => None,
    }
}
