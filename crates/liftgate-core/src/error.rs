use std::net::SocketAddr;
use std::path::PathBuf;

use liftgate_harness::HarnessError;
use liftgate_proxy_registry::ProxyRegistryError;
use liftgate_server::provider_runtime::{ProviderProbeError, ProviderRegistryError};
use liftgate_server::{error::AcpError, platform::SessionCwdError};
use liftgate_types::config::AutoUpdateTarget;
use liftgate_types::error::{ValidationError, format_error_chain};
use liftgate_types::provider::ProviderIdError;
use thiserror::Error;

/// The error of a command whose engine lives in a crate of its own (`liftgate-routing-cli` runs
/// `lg route`, `lg session`, `lg trace`, `lg cooldown` and `lg mcp`), which depends on this
/// one: that crate's own typed error, with the recovery hint it gives.
pub trait CommandFailure: std::error::Error + Send + Sync + 'static {
    /// What to do about it, for a CLI invoked as `bin`.
    fn recovery_hint(&self, bin: &str) -> Option<String>;
}

/// A [`CommandFailure`] carried by [`CliError::Command`]; [`Self::downcast_ref`] gives back the
/// concrete error.
pub struct CommandError(Box<dyn CommandFailure>);

impl CommandError {
    #[must_use]
    pub fn new(failure: impl CommandFailure) -> Self {
        Self(Box::new(failure))
    }

    /// The concrete error, when it is a `T`.
    #[must_use]
    pub fn downcast_ref<T: CommandFailure>(&self) -> Option<&T> {
        let failure: &(dyn std::error::Error + 'static) = &*self.0;
        failure.downcast_ref()
    }

    /// What to do about it, for a CLI invoked as `bin`.
    #[must_use]
    pub fn recovery_hint(&self, bin: &str) -> Option<String> {
        self.0.recovery_hint(bin)
    }
}

impl std::fmt::Debug for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&*self.0, f)
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&*self.0, f)
    }
}

impl std::error::Error for CommandError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.0.source()
    }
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

    #[error("invalid or mismatched HTTP content length")]
    ContentLength,

    #[error("HTTP response exceeded {max_bytes} bytes")]
    ResponseTooLarge { max_bytes: u64 },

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
    #[error("could not start the local Codex App bridge")]
    Bridge(#[source] std::io::Error),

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
    #[error(transparent)]
    LocalAccount(#[from] liftgate_local_accounts::Error),

    #[error("{0}")]
    NativeLaunch(&'static str),

    #[error("Could not save the {client} login '{name}'. {reason}")]
    LocalSignIn {
        client: &'static str,
        name: String,
        reason: &'static str,
    },

    #[error("could not start the async runtime")]
    RuntimeInit(#[source] std::io::Error),

    #[error(transparent)]
    WebAccess(#[from] liftgate_web_access::AccessError),

    #[error(transparent)]
    TerminalAccess(#[from] liftgate_host_terminal::TerminalError),

    #[error(transparent)]
    Resources(#[from] liftgate_resource_budget::BudgetError),

    #[error("edit resources on the gateway host, or in its signed-in dashboard")]
    RemoteResources,

    #[error("use --live on its own, without a resource edit")]
    LiveResourceEdit,

    #[error(transparent)]
    HostSample(#[from] liftgate_host_metrics::SampleError),

    #[error("cannot encode the resource report")]
    ResourceJson(#[source] serde_json::Error),

    #[error(transparent)]
    SettingsFile(#[from] liftgate_state_file::StateFileError),

    #[error("this gateway changed in another terminal. Check `lg remote list` and retry")]
    RemoteChanged,

    #[error(
        "a paired gateway needs a private device credential. Launch with `lg cx`, `lg cc` or another lg launcher to keep it out of shared config files"
    )]
    PrivateRemoteConfig,

    #[error(transparent)]
    RemoteProfile(#[from] liftgate_remotes::ProfileError),

    #[error(
        "pair this computer first with `lg remote {endpoint}` in an interactive terminal, or use `--key-stdin`"
    )]
    PairingRequired { endpoint: String },

    #[error("remote gateway returned HTTP {status} during {operation}")]
    RemoteRegistration {
        status: u16,
        operation: &'static str,
    },

    #[error("this endpoint does not advertise Liftgate remote sign-in over HTTPS")]
    RemoteSignInUnavailable,

    #[error(
        "use the hidden prompt or --key-stdin to pair over HTTPS. --api-key is for legacy HTTP gateways"
    )]
    RemoteKeyOption,

    #[error("select one remote with `lg remote add NAME ADDRESS` or `lg remote use NAME`")]
    RemoteSelection,

    #[error("cannot encode device registration")]
    PairingJson(#[source] serde_json::Error),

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

    #[error(
        "Codex provider, endpoint and login overrides conflict with this gateway launch; use `lg cx -P <instance>` to select a Liftgate provider"
    )]
    CodexGatewayOverride,

    #[error("invalid provider id `{raw}`")]
    InvalidProviderId {
        raw: String,
        #[source]
        source: ProviderIdError,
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

    #[error("the sign-in of `{id}` failed in its CLI's RPC")]
    ProviderRpcSignIn {
        id: String,
        #[source]
        source: liftgate_provider_stateful::stdio_rpc::StatefulRpcError,
    },

    #[error("the sign-in of `{id}` was cancelled")]
    LoginCancelled { id: String },

    #[error("the sign-in of `{id}` did not finish")]
    HeadlessLogin {
        id: String,
        #[source]
        source: liftgate_login_runner::HeadlessLoginError,
    },

    #[error("`{tool}` did not say in time whether `{id}` is signed in")]
    SignInCheckTimedOut { id: String, tool: &'static str },

    #[error("`{provider}` is not a provider Pi signs in to")]
    InvalidPiProvider { provider: String },

    #[error("`{provider}` is not a provider Oh My Pi (`omp`) signs in to")]
    InvalidOmpProvider { provider: String },

    /// `pi` or `omp` cannot run on this host; `setup` says what the host has, for the hint.
    #[error("cannot sign `{id}` in: {}", .setup.problem(*.cli))]
    ProviderCliUnusable {
        id: String,
        cli: liftgate_pi_setup::PiCli,
        setup: Box<liftgate_pi_setup::PiSetup>,
    },

    #[error("`{id}` is signed in and saved, but was stopped before its test finished")]
    LoginNotVerified { id: String },

    #[error("the Grok Bot sign-in of `{id}` failed")]
    GrokBotAuth {
        id: String,
        #[source]
        source: liftgate_grok_bot_auth::GrokBotAuthError,
    },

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

    #[error(
        "insufficient memory to start another Antigravity process. Wait for the active turn to finish or use the dashboard to sign in"
    )]
    AgyMemoryBusy,

    #[error(
        "Antigravity's multi-process command is disabled by the resource settings. Use `lg agy models` for the live catalog or `lg quota` for plan allowances"
    )]
    AgyMultiProcess,

    #[error("failed to serialize the plan quota report")]
    QuotaJson(#[source] serde_json::Error),

    #[error("Antigravity did not confirm whether it is signed in")]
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

    #[error("gateway request `{url}` failed with HTTP {status}")]
    GatewayHttpStatus {
        url: String,
        status: u16,
        /// Kept for source compatibility. Unstructured HTTP bodies are never included.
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
        "`{app}` is already running (PID {pids}), so Liftgate left it alone; one that `lg wb` started already runs on Liftgate's config home"
    )]
    WorkBuddyAlreadyRunning {
        app: &'static str,
        /// `wb` or `wba`, for the recovery hint.
        launcher: &'static str,
        pids: String,
    },

    #[error(
        "`{app}` is running (PID {pids}); it rewrites its own `models.json`, so Liftgate left the file alone"
    )]
    WorkBuddyRunningForConfig {
        app: &'static str,
        /// `workbuddy` or `workbuddy-ai`, for the recovery hint.
        target: &'static str,
        pids: String,
    },

    #[error("`{app}`'s home `{}` does not exist yet", path.display())]
    WorkBuddyHomeMissing { app: &'static str, path: PathBuf },

    #[error(
        "`lg config workbuddy` lists the live gateway's models and cannot run with `--offline`"
    )]
    WorkBuddyConfigOffline,

    #[error(
        "Codex App profile is in use at `{path}`. Close its window before reopening it, or use `--ephemeral` for a disposable window."
    )]
    CodexProfileInUse { path: PathBuf },

    #[error("Codex App: {0}")]
    CodexAppConfig(&'static str),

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

    #[error(transparent)]
    CodexHome(#[from] liftgate_codex_home::CodexHomeError),

    #[error(transparent)]
    CodexSessions(#[from] liftgate_codex_sessions::Error),

    #[error(transparent)]
    WorkBuddyHome(#[from] liftgate_workbuddy_home::WorkBuddyHomeError),

    /// The error of a command whose engine lives in a crate of its own, with the hint it gives.
    #[error(transparent)]
    Command(#[from] CommandError),
}

impl CliError {
    /// Proxies and remote peers can echo credentials in their responses. Use
    /// typed failures where available and keep all other bodies off the CLI.
    #[must_use]
    pub fn gateway_http_status(url: String, status: u16) -> Self {
        Self::GatewayHttpStatus {
            url,
            status,
            body: String::new(),
        }
    }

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
        CliError::LocalSignIn { client, name, .. } => Some(format!(
            "Retry with `{bin} account add {client} {name}` and your sign-in options."
        )),
        CliError::AgyBinaryNotFound => Some(format!(
            "Run `{bin} agy install`, then open `{bin} up --open` and sign in under Providers."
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
                    "Check the remote address, certificate and gateway with `{bin} remote list` and `{bin} web`. Use `{bin} remote local` to switch back."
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
        CliError::RemoteRegistration { status: 401, .. } => Some(format!(
            "Check `{bin} web key` on the server. Enter the machine key in the hidden prompt."
        )),
        CliError::RemoteRegistration { status: 429, .. } => Some(
            "Too many attempts. Wait one minute before trying again.".to_owned()
        ),
        CliError::GatewayHttpStatus { status: 401, url, .. } if url.starts_with("https://") => Some(format!(
            "Pair this device again with `{bin} remote use NAME`."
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
        CliError::WorkBuddyAlreadyRunning { app, launcher, .. } => Some(format!(
            "Quit {app} and run `{bin} {launcher}` again, or re-run with `--restart` to quit it gracefully and start it on Liftgate's config home."
        )),
        CliError::WorkBuddyRunningForConfig { app, target, .. } => Some(format!(
            "Quit {app} and run `{bin} config {target}` again; it reads the file afresh when it starts."
        )),
        CliError::WorkBuddyHomeMissing { .. } => Some(
            "Start WorkBuddy once so it creates its home, or set `WORKBUDDY_CONFIG_DIR`.".to_owned(),
        ),
        CliError::WorkBuddyConfigOffline => Some(format!(
            "Run `{bin} config workbuddy` without `--offline`; add `--print` to see the file without writing it."
        )),
        CliError::DesktopAppNotFound { .. } => Some(format!(
            "Run `{bin} doctor` to inspect detected desktop installations, or specify an explicit path via `--codex-app-bin` / `--claude-desktop-bin` / `--workbuddy-bin`."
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
        CliError::Command(err) => err.recovery_hint(bin),
        CliError::ProviderRegistry { source } => Some(match source {
            ProviderRegistryError::UnknownProvider { .. }
            | ProviderRegistryError::InvalidRouteSpec { .. } => format!(
                "Run `{bin} provider` to list providers, or `{bin} provider add <id> --driver ...` to register one."
            ),
            ProviderRegistryError::Proxy(ProxyRegistryError::StateFile(_)) => {
                "Fix `~/.liftgate/proxies.json` by hand, or move it away to start over.".to_owned()
            }
            ProviderRegistryError::Proxy(ProxyRegistryError::MaskedPassword(_)) => {
                "Type the proxy's password again: a masked one is kept only for the same address."
                    .to_owned()
            }
            ProviderRegistryError::Proxy(
                ProxyRegistryError::Unknown { .. }
                | ProxyRegistryError::Exists { .. }
                | ProxyRegistryError::InUse { .. }
                | ProxyRegistryError::Full,
            ) => format!(
                "Run `{bin} proxy` for the default proxy; the dashboard's Proxies page manages saved ones."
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
            ProviderRegistryError::LocalAccountBinding | ProviderRegistryError::LocalAccountUnavailable => format!("Check the saved logins with `{bin} account list`."),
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
                "Pass `--driver openai|anthropic|gemini|codex-app-server|grok-acp|grok-bot|codebuddy-acp|pi-rpc|omp-rpc|agy-acp`, e.g. `{bin} provider add my-vllm --driver openai --endpoint http://127.0.0.1:8000/v1`."
            ))
        }
        CliError::GrokBotAuth { id, source } => Some(grok_bot_hint(source, id, bin)),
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
        CliError::LoginNotVerified { id } => Some(format!("Test it with `{bin} provider test {id}`.")),
        CliError::ProviderNotSignedIn { id } => Some(format!(
            "Run `{bin} provider login {id}` again and finish the sign-in in the browser it opens."
        )),
        CliError::InvalidPiProvider { .. } => Some(
            "Name one of the providers `pi auth login` lists, e.g. `--pi-provider anthropic`."
                .to_owned(),
        ),
        CliError::InvalidOmpProvider { .. } => Some(
            "Name one of the providers `omp login` lists, e.g. `--omp-provider anthropic`."
                .to_owned(),
        ),
        CliError::ProviderCliUnusable { id, cli, setup } => Some(setup.hint(*cli, bin, id)),
        CliError::ProviderProbe {
            source:
                liftgate_server::provider_runtime::ProviderProbeError::CliUnusable {
                    provider_id,
                    cli,
                    setup,
                },
        } => Some(setup.hint(*cli, bin, provider_id)),
        CliError::HeadlessLogin { id, .. } | CliError::SignInCheckTimedOut { id, .. } => {
            Some(format!(
                "Try again from the dashboard, or sign in from a terminal with `{bin} provider login {id}`."
            ))
        }
        CliError::AgySignsInOnItsOwn { id } => Some(format!(
            "Run `{bin} provider login {id}`: it signs `{id}` in there, then tests it."
        )),
        CliError::AgySignInUnavailable { .. } | CliError::AgySignInShared { .. } => Some(format!(
            "Sign in to Antigravity under Providers in `{bin} web`, or run `{bin} agy login` in a terminal."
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

fn grok_bot_hint(err: &liftgate_grok_bot_auth::GrokBotAuthError, id: &str, bin: &str) -> String {
    use liftgate_grok_bot_auth::GrokBotAuthError as E;
    match err {
        E::VaultMalformed { .. } => format!(
            "Give a Cursor access token or the JSON a browser sign-in stored, or sign in in the browser with `{bin} provider login {id}`."
        ),
        E::PolicyRefused { .. } => format!(
            "Check that your Cursor account or team may use Grok Bot, or sign in with another account: `{bin} provider login {id}`."
        ),
        E::MissingCredentials { .. }
        | E::DesktopSignedOut { .. }
        | E::DesktopSessionExpired
        | E::DesktopFile { .. }
        | E::DesktopSecretsMalformed { .. }
        | E::SafeStorage { .. } => format!(
            "Sign in to Grok Bot.app on this machine, or sign `{id}` in in the browser with `{bin} provider login {id}`."
        ),
        E::TokenExpired | E::SessionRevoked { .. } | E::PkceTimedOut { .. } => {
            format!("Run `{bin} provider login {id}` and finish signing in in the browser.")
        }
        E::InvalidEndpoint => format!(
            "Set an http(s) endpoint, such as `{bin} provider add {id} --endpoint https://api2.cursor.sh`, or remove it to use Cursor's."
        ),
        E::UpstreamHttp { .. } | E::OAuthMalformed { .. } | E::Transport { .. } | E::Stopped => {
            format!(
                "Check the network and the proxy (`{bin} proxy`), then run `{bin} provider login {id}` again."
            )
        }
    }
}
