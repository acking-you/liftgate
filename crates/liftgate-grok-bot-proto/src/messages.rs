//! The `aiserver.v1` messages liftgate sends or reads, with the field tags of `Grok Bot.app`'s
//! `proto.cjs`. Only fields liftgate sets or reads are declared: decoding skips the rest, and an
//! unset field encodes to nothing, so the wire bytes match a full definition.

use std::collections::BTreeMap;

use bytes::Bytes;
use prost::{Enumeration, Message, Oneof};

/// RPC paths (`/aiserver.v1.<Service>/<Method>`).
pub mod rpc {
    macro_rules! paths {
        ($($name:ident = $service:literal / $method:literal;)*) => {
            $(pub const $name: &str = concat!("/aiserver.v1.", $service, "/", $method);)*
        };
    }

    paths! {
        GET_SAND_ACCESS_STATUS = "DashboardService" / "GetSandAccessStatus";
        GET_SAND_USAGE_STATUS = "DashboardService" / "GetSandUsageStatus";
        GET_RUNTIME_CAPABILITIES = "GrokBotService" / "GetGrokBotRuntimeCapabilities";
        CREATE_TEMPORAL_AGENT = "GrokBotService" / "CreateGrokBotTemporalAgent";
        CREATE_AGENT = "GrokBotService" / "CreateGrokBotAgent";
        ENSURE_DEFAULT_MAIN_AGENT = "GrokBotService" / "EnsureGrokBotDefaultMainAgent";
        DELETE_AGENT = "GrokBotService" / "DeleteGrokBotAgent";
        SET_AGENT_CLIENT_STATE = "GrokBotService" / "SetGrokBotAgentClientState";
        ADD_AGENT_SKILL = "GrokBotService" / "AddGrokBotAgentSkill";
        SET_AGENT_PLUGINS = "GrokBotService" / "SetGrokBotAgentPlugins";
        SEND_USER_MESSAGE = "GrokBotService" / "SendGrokBotUserMessage";
        INTERRUPT_AGENT_RUN = "GrokBotService" / "InterruptGrokBotAgentRun";
        WATCH_TRANSCRIPTS = "GrokBotService" / "WatchGrokBotTranscripts";
        LIST_TRANSCRIPT_ENTRIES = "GrokBotService" / "ListGrokBotTranscriptEntries";
        PRESIGN_BOX_STORE_READS = "GrokBotService" / "PresignSandBoxStoreReads";
        BEGIN_ATTACHMENT_UPLOAD = "GrokBotService" / "BeginGrokBotAttachmentUpload";
        PRESIGN_ATTACHMENT_UPLOAD_PARTS = "GrokBotService" / "PresignGrokBotAttachmentUploadParts";
        COMPLETE_ATTACHMENT_UPLOAD = "GrokBotService" / "CompleteGrokBotAttachmentUpload";
        UPLOAD_ATTACHMENT_CHUNK = "GrokBotService" / "UploadGrokBotAgentAttachmentChunk";
        ISSUE_USER_COMPUTER_CREDENTIAL = "GrokBotService" / "IssueGrokBotUserComputerCredential";
        WATCH_USER_COMPUTER_REQUESTS = "GrokBotService" / "WatchGrokBotUserComputerRequests";
        POLL_USER_COMPUTER_REQUESTS = "GrokBotService" / "PollGrokBotUserComputerRequests";
        SUBMIT_USER_COMPUTER_RESPONSES = "GrokBotService" / "SubmitGrokBotUserComputerResponses";
        WITHDRAW_USER_COMPUTER_PRESENCE = "GrokBotService" / "WithdrawGrokBotUserComputerPresence";
    }
}

/// A request or response with no field liftgate uses.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct Empty {}

// ---------------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------------

/// `aiserver.v1.ErrorDetails`, attached to Connect errors and `turn_failed` frames.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct ErrorDetails {
    #[prost(enumeration = "ErrorDetailsCode", tag = "1")]
    pub error: i32,
    #[prost(message, optional, tag = "2")]
    pub details: Option<CustomErrorDetails>,
}

/// `aiserver.v1.CustomErrorDetails`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct CustomErrorDetails {
    #[prost(string, tag = "1")]
    pub title: String,
    #[prost(string, tag = "2")]
    pub detail: String,
}

/// `aiserver.v1.ErrorDetails.Error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum ErrorDetailsCode {
    Unspecified = 0,
    BadApiKey = 1,
    NotLoggedIn = 2,
    InvalidAuthId = 3,
    NotHighEnoughPermissions = 4,
    BadModelName = 5,
    UserNotFound = 6,
    FreeUserRateLimitExceeded = 7,
    ProUserRateLimitExceeded = 8,
    FreeUserUsageLimit = 9,
    ProUserUsageLimit = 10,
    AuthTokenNotFound = 11,
    AuthTokenExpired = 12,
    OpenAi = 13,
    OpenAiRateLimitExceeded = 14,
    AgentRequiresLogin = 18,
    MaxTokens = 20,
    UserAbortedRequest = 21,
    GenericRateLimitExceeded = 22,
    ProUserOnly = 23,
    Timeout = 25,
    Gpt4VisionPreviewRateLimit = 28,
    CustomMessage = 29,
    OutdatedClient = 30,
    ClaudeImageTooLarge = 31,
    FileNotFound = 33,
    ApiKeyRateLimit = 34,
    Debounced = 35,
    BadRequest = 36,
    RepositoryIsNotInitialized = 37,
    Unauthorized = 38,
    NotFound = 39,
    Deprecated = 40,
    ResourceExhausted = 41,
    BadUserApiKey = 42,
    ConversationTooLong = 43,
    UsagePricingRequired = 44,
    UsagePricingRequiredChangeable = 45,
    GithubNoUserCredentials = 46,
    GithubUserNoAccess = 47,
    GithubAppNoAccess = 48,
    GithubMultipleOwners = 49,
    RateLimited = 50,
    RateLimitedChangeable = 51,
    Custom = 52,
    HooksBlocked = 53,
    SuspiciousUsageBlocked = 54,
    ExtensionHostTimeout = 55,
    NetworkError = 56,
    ProviderError = 57,
    ModelBlocked = 58,
    Internal = 59,
    MaxModeRequired = 60,
    ModelNoLongerSupported = 61,
    PricingWarning = 62,
    SlowPool = 63,
    UnsupportedRegion = 64,
    AccountClosed = 65,
    TenantRestrictionViolation = 66,
    FreeTierUpgradeRequired = 67,
    RunLimitReached = 68,
}

// ---------------------------------------------------------------------------------------------
// DashboardService
// ---------------------------------------------------------------------------------------------

/// `GetSandAccessStatusResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct GetSandAccessStatusResponse {
    #[prost(enumeration = "SandAccessState", tag = "1")]
    pub state: i32,
    #[prost(enumeration = "SandAccessBlockReason", tag = "3")]
    pub block_reason: i32,
    #[prost(message, optional, tag = "15")]
    pub unified_access_paywall: Option<SandUnifiedAccessPaywall>,
}

/// `SandUnifiedAccessPaywall`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct SandUnifiedAccessPaywall {
    #[prost(string, tag = "1")]
    pub title: String,
    #[prost(string, tag = "2")]
    pub body: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum SandAccessState {
    Unspecified = 0,
    Granted = 1,
    Unavailable = 2,
    PaymentRequired = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum SandAccessBlockReason {
    Unspecified = 0,
    None = 1,
    TeamPrivacyMode = 2,
    TeamSetupRequired = 3,
    TeamAccessRequired = 4,
    NotOffered = 5,
    FreeTrialAvailable = 6,
    PaywallIndividual = 7,
    PaywallTeamMember = 8,
    PaywallTeamAdmin = 9,
    UnderMinimumAge = 10,
    FreeTierTrainingRequired = 11,
}

/// `GetSandUsageStatusResponse`.
#[derive(Clone, PartialEq, Message)]
pub struct GetSandUsageStatusResponse {
    #[prost(message, optional, tag = "1")]
    pub current_period_start: Option<Timestamp>,
    #[prost(message, optional, tag = "2")]
    pub next_reset_timestamp_utc: Option<Timestamp>,
    #[prost(double, optional, tag = "3")]
    pub usage_percent: Option<f64>,
    #[prost(int64, tag = "5")]
    pub available_banked_reset_count: i64,
    #[prost(bool, tag = "7")]
    pub has_available_usage: bool,
    #[prost(bool, tag = "8")]
    pub has_non_zero_included_limit: bool,
    #[prost(string, optional, tag = "14")]
    pub included_usage_super_grok_plan: Option<String>,
    #[prost(string, optional, tag = "15")]
    pub grok_plan_label: Option<String>,
    #[prost(string, tag = "17")]
    pub cursor_plan_name: String,
    #[prost(bool, tag = "24")]
    pub account_merge_pausing_bots: bool,
    #[prost(int64, optional, tag = "28")]
    pub prepaid_available_cents: Option<i64>,
    #[prost(bool, tag = "29")]
    pub prepaid_balance_unknown: bool,
    #[prost(bool, optional, tag = "32")]
    pub would_refuse_send: Option<bool>,
    #[prost(message, optional, tag = "33")]
    pub sand_trial_credits: Option<SandTrialCredits>,
    #[prost(message, optional, tag = "40")]
    pub additional_usage_limit: Option<SandAdditionalUsageLimit>,
}

/// `google.protobuf.Timestamp`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct Timestamp {
    #[prost(int64, tag = "1")]
    pub seconds: i64,
    #[prost(int32, tag = "2")]
    pub nanos: i32,
}

impl Timestamp {
    /// Milliseconds since the Unix epoch, or `None` for an unset (zero or negative) time.
    #[must_use]
    pub fn unix_ms(self) -> Option<u64> {
        let ms = self
            .seconds
            .saturating_mul(1_000)
            .saturating_add(i64::from(self.nanos / 1_000_000));
        u64::try_from(ms).ok().filter(|&ms| ms > 0)
    }
}

/// `SandTrialCredits`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct SandTrialCredits {
    #[prost(int64, tag = "1")]
    pub remaining_cents: i64,
}

/// `SandAdditionalUsageLimit`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct SandAdditionalUsageLimit {
    #[prost(enumeration = "SandAdditionalUsageLimitState", tag = "1")]
    pub state: i32,
    #[prost(int64, optional, tag = "2")]
    pub limit_cents: Option<i64>,
    #[prost(int64, optional, tag = "3")]
    pub spent_cents: Option<i64>,
    #[prost(message, optional, tag = "4")]
    pub resets_at: Option<Timestamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum SandAdditionalUsageLimitState {
    Unspecified = 0,
    None = 1,
    Off = 2,
    Limited = 3,
}

// ---------------------------------------------------------------------------------------------
// GrokBotService: agents
// ---------------------------------------------------------------------------------------------

/// `GetGrokBotRuntimeCapabilitiesResponse`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct GetRuntimeCapabilitiesResponse {
    #[prost(message, optional, tag = "1")]
    pub capabilities: Option<RuntimeCapabilities>,
}

/// `GrokBotRuntimeCapabilities`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct RuntimeCapabilities {
    #[prost(bool, tag = "3")]
    pub temporal_creation_enabled: bool,
}

/// `CreateGrokBotAgentRequest` (also the `CreateGrokBotTemporalAgent` request).
#[derive(Clone, PartialEq, Eq, Message)]
pub struct CreateAgentRequest {
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(string, tag = "3")]
    pub description: String,
    #[prost(string, tag = "5")]
    pub avatar_shape: String,
    #[prost(string, tag = "6")]
    pub avatar_color: String,
    #[prost(string, tag = "8")]
    pub agent_id: String,
    #[prost(enumeration = "AgentHarnessKind", tag = "9")]
    pub harness: i32,
    #[prost(bool, optional, tag = "10")]
    pub kickstart_requested: Option<bool>,
    #[prost(bool, optional, tag = "11")]
    pub introduction_suppressed: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum AgentHarnessKind {
    Unspecified = 0,
    Box = 1,
    Temporal = 2,
}

/// `CreateGrokBotAgentResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct CreateAgentResponse {
    #[prost(message, optional, tag = "1")]
    pub agent: Option<Agent>,
}

/// `GrokBotAgent`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct Agent {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "12")]
    pub agent_id: String,
}

/// `EnsureGrokBotDefaultMainAgentResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct EnsureDefaultMainAgentResponse {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(enumeration = "EnsureDefaultMainAgentOutcome", tag = "2")]
    pub outcome: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum EnsureDefaultMainAgentOutcome {
    Unspecified = 0,
    Created = 1,
    Present = 2,
    HasMainAgent = 3,
    Tombstoned = 4,
    PinnedFull = 5,
    Busy = 6,
    Unavailable = 7,
}

/// `DeleteGrokBotAgentRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct DeleteAgentRequest {
    #[prost(string, tag = "1")]
    pub id: String,
}

/// `SetGrokBotAgentClientStateRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct SetAgentClientStateRequest {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(bool, optional, tag = "4")]
    pub notifications_enabled: Option<bool>,
    #[prost(bool, optional, tag = "5")]
    pub notify_on_updates_enabled: Option<bool>,
    #[prost(bool, optional, tag = "6")]
    pub hidden_from_sidebar: Option<bool>,
}

/// `AddGrokBotAgentSkillRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct AddAgentSkillRequest {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(string, optional, tag = "2")]
    pub name: Option<String>,
    #[prost(string, optional, tag = "3")]
    pub description: Option<String>,
    #[prost(string, tag = "4")]
    pub content: String,
}

/// `SetGrokBotAgentPluginsRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct SetAgentPluginsRequest {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(message, repeated, tag = "2")]
    pub plugins: Vec<AgentPluginEntry>,
}

/// `GrokBotAgentPluginEntry` (liftgate only sends the `inline` case of its `source` oneof).
#[derive(Clone, PartialEq, Eq, Message)]
pub struct AgentPluginEntry {
    #[prost(message, optional, tag = "2")]
    pub inline: Option<AgentInlinePlugin>,
}

/// `GrokBotAgentInlinePlugin`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct AgentInlinePlugin {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub display_name: String,
    #[prost(string, tag = "3")]
    pub description: String,
    #[prost(string, tag = "4")]
    pub mcp_config_json: String,
}

/// `InterruptGrokBotAgentRunRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct InterruptAgentRunRequest {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(string, tag = "2")]
    pub reason: String,
}

// ---------------------------------------------------------------------------------------------
// GrokBotService: messages and attachments
// ---------------------------------------------------------------------------------------------

/// `SendGrokBotUserMessageRequest`. Owner conversations keep the wire `session_id` (15) empty.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct SendUserMessageRequest {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(string, tag = "2")]
    pub message_id: String,
    #[prost(string, tag = "3")]
    pub text: String,
    #[prost(int64, tag = "4")]
    pub sent_at_ms: i64,
    #[prost(string, repeated, tag = "8")]
    pub attachment_paths: Vec<String>,
    #[prost(string, repeated, tag = "9")]
    pub attachment_names: Vec<String>,
    #[prost(enumeration = "ClientSurface", tag = "13")]
    pub source: i32,
    #[prost(string, optional, tag = "14")]
    pub mcp_config_json: Option<String>,
    #[prost(string, optional, tag = "16")]
    pub machine_id: Option<String>,
    #[prost(enumeration = "UserMessageInitiator", tag = "18")]
    pub initiator: i32,
    #[prost(enumeration = "SendSource", tag = "21")]
    pub send_source: i32,
    #[prost(bool, optional, tag = "29")]
    pub developer_mode: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum ClientSurface {
    Unspecified = 0,
    Desktop = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum UserMessageInitiator {
    Unspecified = 0,
    User = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum SendSource {
    Unspecified = 0,
    Chat = 1,
}

/// `SendGrokBotUserMessageResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct SendUserMessageResponse {
    #[prost(enumeration = "UserMessageDelivery", tag = "4")]
    pub delivery: i32,
    #[prost(message, optional, tag = "5")]
    pub refusal: Option<HarnessRefusal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum UserMessageDelivery {
    Unspecified = 0,
    AcceptedBox = 1,
    AcceptedTemporal = 2,
    Duplicate = 3,
    Refused = 4,
}

/// `GrokBotHarnessRefusal`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct HarnessRefusal {
    #[prost(string, tag = "1")]
    pub failure_code: String,
    #[prost(string, tag = "2")]
    pub message: String,
}

/// `BeginGrokBotAttachmentUploadRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct BeginAttachmentUploadRequest {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(string, tag = "3")]
    pub file_name: String,
    #[prost(int64, tag = "4")]
    pub size_bytes: i64,
    #[prost(bool, tag = "5")]
    pub supports_store_attachment_refs: bool,
    #[prost(bool, tag = "6")]
    pub supports_multipart: bool,
    #[prost(string, optional, tag = "7")]
    pub sha256_hex: Option<String>,
    #[prost(bool, tag = "8")]
    pub supports_server_write: bool,
}

/// `BeginGrokBotAttachmentUploadResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct BeginAttachmentUploadResponse {
    #[prost(enumeration = "AttachmentUploadMode", tag = "1")]
    pub mode: i32,
    #[prost(enumeration = "AttachmentUploadRefusal", tag = "3")]
    pub refusal: i32,
    #[prost(int64, tag = "4")]
    pub limit_bytes: i64,
    #[prost(string, tag = "5")]
    pub upload_token: String,
    #[prost(message, optional, tag = "7")]
    pub put: Option<UploadTarget>,
    #[prost(int64, tag = "8")]
    pub part_size_bytes: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum AttachmentUploadMode {
    Unspecified = 0,
    UseBox = 1,
    SinglePut = 2,
    Multipart = 3,
    Refused = 4,
    ServerWrite = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum AttachmentUploadRefusal {
    Unspecified = 0,
    TooLarge = 1,
    AgentFull = 2,
    Expired = 3,
    Incomplete = 4,
    SizeMismatch = 5,
    NotAnImage = 6,
    TargetChanged = 7,
    UnsupportedType = 8,
}

/// `GrokBotAttachmentUploadRequestTarget`: a presigned `PUT`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct UploadTarget {
    #[prost(string, tag = "1")]
    pub url: String,
    #[prost(btree_map = "string, string", tag = "2")]
    pub headers: BTreeMap<String, String>,
}

/// `PresignGrokBotAttachmentUploadPartsRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct PresignUploadPartsRequest {
    #[prost(string, tag = "1")]
    pub upload_token: String,
    #[prost(message, repeated, tag = "2")]
    pub parts: Vec<UploadPartChecksum>,
}

/// `GrokBotAttachmentUploadPartChecksum`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct UploadPartChecksum {
    #[prost(uint32, tag = "1")]
    pub part_number: u32,
    #[prost(bytes = "bytes", tag = "2")]
    pub checksum_sha256: Bytes,
}

/// `PresignGrokBotAttachmentUploadPartsResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct PresignUploadPartsResponse {
    #[prost(enumeration = "AttachmentUploadRefusal", tag = "1")]
    pub refusal: i32,
    #[prost(message, repeated, tag = "2")]
    pub parts: Vec<UploadPart>,
}

/// `GrokBotAttachmentUploadPart`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct UploadPart {
    #[prost(uint32, tag = "1")]
    pub part_number: u32,
    #[prost(message, optional, tag = "4")]
    pub target: Option<UploadTarget>,
}

/// `CompleteGrokBotAttachmentUploadRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct CompleteAttachmentUploadRequest {
    #[prost(string, tag = "1")]
    pub upload_token: String,
}

/// `CompleteGrokBotAttachmentUploadResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct CompleteAttachmentUploadResponse {
    #[prost(enumeration = "AttachmentUploadRefusal", tag = "1")]
    pub refusal: i32,
    #[prost(int64, tag = "2")]
    pub limit_bytes: i64,
    #[prost(string, tag = "3")]
    pub alias: String,
}

/// `UploadGrokBotAgentAttachmentChunkRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct UploadAttachmentChunkRequest {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(string, tag = "2")]
    pub upload_id: String,
    #[prost(string, tag = "3")]
    pub file_name: String,
    #[prost(int64, tag = "4")]
    pub offset: i64,
    #[prost(int64, tag = "5")]
    pub total_size: i64,
    #[prost(bytes = "bytes", tag = "6")]
    pub data: Bytes,
    #[prost(string, optional, tag = "7")]
    pub sha256_hex: Option<String>,
    #[prost(string, optional, tag = "8")]
    pub session_id: Option<String>,
}

/// `UploadGrokBotAgentAttachmentChunkResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct UploadAttachmentChunkResponse {
    #[prost(string, optional, tag = "2")]
    pub path: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// GrokBotService: transcripts
// ---------------------------------------------------------------------------------------------

/// `WatchGrokBotTranscriptsRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct WatchTranscriptsRequest {
    #[prost(message, repeated, tag = "1")]
    pub cursors: Vec<TranscriptCursor>,
    #[prost(bool, optional, tag = "2")]
    pub include_unlisted_agents: Option<bool>,
    #[prost(uint32, tag = "3")]
    pub inline_body_max_bytes: u32,
    #[prost(bool, optional, tag = "4")]
    pub accept_reply_previews: Option<bool>,
}

/// `GrokBotTranscriptCursor`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct TranscriptCursor {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(uint32, tag = "2")]
    pub generation: u32,
    #[prost(uint64, tag = "3")]
    pub after_updated_seq: u64,
    #[prost(string, tag = "4")]
    pub session_id: String,
}

/// `GrokBotTranscriptWatchFrame`. Frames of kinds liftgate does not use decode to `None`.
#[derive(Clone, PartialEq, Message)]
pub struct TranscriptWatchFrame {
    #[prost(oneof = "TranscriptWatchPayload", tags = "1, 2, 3, 4, 6, 9, 14")]
    pub frame: Option<TranscriptWatchPayload>,
}

/// The `frame` oneof of [`TranscriptWatchFrame`].
#[derive(Clone, PartialEq, Oneof)]
pub enum TranscriptWatchPayload {
    #[prost(message, tag = "1")]
    Connected(Empty),
    #[prost(message, tag = "2")]
    Rows(TranscriptRows),
    #[prost(message, tag = "3")]
    Cleared(TranscriptCleared),
    #[prost(message, tag = "4")]
    CursorTooOld(TranscriptCursorTooOld),
    #[prost(message, tag = "6")]
    AgentState(AgentStateFrame),
    #[prost(message, tag = "9")]
    TurnFailed(TurnFailed),
    #[prost(message, tag = "14")]
    ReplyPreview(ReplyPreview),
}

/// `GrokBotTranscriptWatchRows`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct TranscriptRows {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(uint32, tag = "2")]
    pub generation: u32,
    #[prost(message, repeated, tag = "3")]
    pub entries: Vec<TranscriptEntry>,
    #[prost(bool, tag = "5")]
    pub replay: bool,
    #[prost(string, tag = "6")]
    pub session_id: String,
}

/// `GrokBotTranscriptEntry`: the JSON body inline, as a blob, or omitted.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct TranscriptEntry {
    #[prost(uint64, tag = "1")]
    pub seq: u64,
    #[prost(bytes = "bytes", optional, tag = "3")]
    pub body: Option<Bytes>,
    #[prost(string, optional, tag = "4")]
    pub blob_hash: Option<String>,
    #[prost(uint64, tag = "5")]
    pub updated_seq: u64,
    #[prost(string, optional, tag = "6")]
    pub entry_id: Option<String>,
    #[prost(bool, tag = "7")]
    pub body_omitted: bool,
}

/// `GrokBotTranscriptWatchCleared`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct TranscriptCleared {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(uint32, tag = "2")]
    pub new_generation: u32,
    #[prost(string, tag = "3")]
    pub session_id: String,
}

/// `GrokBotTranscriptWatchCursorTooOld`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct TranscriptCursorTooOld {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(uint32, tag = "2")]
    pub generation: u32,
    #[prost(string, tag = "3")]
    pub session_id: String,
}

/// `GrokBotTranscriptWatchAgentState`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct AgentStateFrame {
    #[prost(message, repeated, tag = "1")]
    pub live: Vec<AgentLiveState>,
}

/// `GrokBotAgentLiveState`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct AgentLiveState {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(bool, tag = "2")]
    pub is_running: bool,
    #[prost(bool, tag = "3")]
    pub is_composing_message: bool,
    #[prost(bool, tag = "4")]
    pub is_retrying: bool,
    #[prost(message, optional, tag = "5")]
    pub activity: Option<AgentLiveActivity>,
    #[prost(string, tag = "11")]
    pub session_id: String,
    #[prost(message, optional, tag = "16")]
    pub last_turn_settlement: Option<TurnSettlement>,
}

/// `GrokBotAgentLiveActivity`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct AgentLiveActivity {
    #[prost(string, tag = "1")]
    pub kind: String,
    #[prost(string, tag = "2")]
    pub tool: String,
    #[prost(string, tag = "3")]
    pub detail: String,
    #[prost(string, tag = "4")]
    pub target: String,
    #[prost(string, tag = "5")]
    pub call_id: String,
}

/// `GrokBotTurnSettlement`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct TurnSettlement {
    #[prost(string, tag = "4")]
    pub client_nonce: String,
}

/// `GrokBotTranscriptWatchTurnFailed`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct TurnFailed {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(string, tag = "2")]
    pub session_id: String,
    #[prost(enumeration = "TurnFailureCode", tag = "4")]
    pub code: i32,
    #[prost(string, tag = "5")]
    pub summary: String,
    #[prost(message, optional, tag = "7")]
    pub error_details: Option<ErrorDetails>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum TurnFailureCode {
    Unspecified = 0,
    Internal = 1,
    Timeout = 2,
    UsageLimit = 3,
    RateLimit = 4,
    TeamPolicyUnavailable = 5,
    UnpaidInvoice = 6,
    ProviderContentBlocked = 7,
    BoxUpdating = 8,
    TailnetBoxRefused = 9,
    TailnetViewerBoxRefused = 10,
    FreeTierBusy = 13,
    FreeTierModelRefused = 14,
    FreeTierUpgradeRequired = 15,
}

/// `GrokBotTranscriptWatchReplyPreview`: the cumulative text of a reply still being written.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct ReplyPreview {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(string, tag = "2")]
    pub session_id: String,
    #[prost(string, tag = "3")]
    pub entry_id: String,
    #[prost(uint32, tag = "4")]
    pub seq: u32,
    #[prost(string, tag = "5")]
    pub text: String,
    #[prost(bool, tag = "6")]
    pub withdrawn: bool,
}

/// `ListGrokBotTranscriptEntriesRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct ListTranscriptEntriesRequest {
    #[prost(string, tag = "1")]
    pub agent_id: String,
    #[prost(uint32, optional, tag = "2")]
    pub generation: Option<u32>,
    #[prost(uint64, optional, tag = "3")]
    pub before_seq: Option<u64>,
    #[prost(uint32, tag = "4")]
    pub limit: u32,
    #[prost(string, tag = "5")]
    pub session_id: String,
}

/// `ListGrokBotTranscriptEntriesResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct ListTranscriptEntriesResponse {
    #[prost(message, repeated, tag = "1")]
    pub entries: Vec<TranscriptEntry>,
    #[prost(uint32, tag = "2")]
    pub generation: u32,
}

/// `PresignSandBoxStoreReadsRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct PresignBoxStoreReadsRequest {
    #[prost(string, repeated, tag = "1")]
    pub rel_paths: Vec<String>,
}

/// `PresignSandBoxStoreReadsResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct PresignBoxStoreReadsResponse {
    #[prost(message, repeated, tag = "1")]
    pub instructions: Vec<BoxStoreRead>,
}

/// `SandBoxStoreReadInstruction`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct BoxStoreRead {
    #[prost(string, tag = "1")]
    pub rel_path: String,
    #[prost(string, tag = "2")]
    pub url: String,
}

// ---------------------------------------------------------------------------------------------
// GrokBotService: the user computer (reverse MCP)
// ---------------------------------------------------------------------------------------------

/// `IssueGrokBotUserComputerCredentialRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct IssueCredentialRequest {
    #[prost(string, tag = "1")]
    pub machine_id: String,
}

/// `IssueGrokBotUserComputerCredentialResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct IssueCredentialResponse {
    #[prost(string, tag = "1")]
    pub credential: String,
}

/// `WatchGrokBotUserComputerRequestsRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct WatchUserComputerRequest {
    #[prost(string, tag = "1")]
    pub machine_id: String,
    #[prost(string, tag = "2")]
    pub credential: String,
    #[prost(message, optional, tag = "3")]
    pub hello: Option<UserComputerHello>,
    #[prost(string, tag = "4")]
    pub presence_token: String,
}

/// `GrokBotUserComputerHello`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct UserComputerHello {
    #[prost(string, tag = "1")]
    pub label: String,
    #[prost(bool, tag = "5")]
    pub supervised: bool,
    #[prost(bool, tag = "7")]
    pub server_authoritative: bool,
    #[prost(message, optional, tag = "8")]
    pub capabilities: Option<UserComputerCapabilities>,
}

/// `GrokBotUserComputerCapabilities`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct UserComputerCapabilities {
    #[prost(bool, optional, tag = "1")]
    pub messages_op: Option<bool>,
    #[prost(bool, optional, tag = "3")]
    pub local_standing_grants: Option<bool>,
    #[prost(bool, optional, tag = "4")]
    pub ai_tool_setup: Option<bool>,
    #[prost(bool, optional, tag = "6")]
    pub shell: Option<bool>,
    #[prost(bool, optional, tag = "8")]
    pub local_tool_app_consent: Option<bool>,
    #[prost(bool, optional, tag = "9")]
    pub local_tool_grant_seen: Option<bool>,
    #[prost(bool, optional, tag = "11")]
    pub url_file_transfer: Option<bool>,
    #[prost(bool, optional, tag = "12")]
    pub local_tool_image_uploads: Option<bool>,
    #[prost(bool, optional, tag = "13")]
    pub desktop_mcp: Option<bool>,
}

impl UserComputerCapabilities {
    /// Every capability explicitly off except desktop MCP: no shell, files, messages or URLs.
    #[must_use]
    pub const fn desktop_mcp_only() -> Self {
        Self {
            messages_op: Some(false),
            local_standing_grants: Some(false),
            ai_tool_setup: Some(false),
            shell: Some(false),
            local_tool_app_consent: Some(false),
            local_tool_grant_seen: Some(false),
            url_file_transfer: Some(false),
            local_tool_image_uploads: Some(false),
            desktop_mcp: Some(true),
        }
    }
}

/// `WatchGrokBotUserComputerRequestsEvent`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct UserComputerEvent {
    #[prost(oneof = "UserComputerEventPayload", tags = "1, 2, 3")]
    pub event: Option<UserComputerEventPayload>,
}

/// The `event` oneof of [`UserComputerEvent`].
#[derive(Clone, Copy, PartialEq, Eq, Oneof)]
pub enum UserComputerEventPayload {
    #[prost(message, tag = "1")]
    Connected(PendingRequests),
    #[prost(message, tag = "2")]
    Notify(Empty),
    #[prost(message, tag = "3")]
    Heartbeat(PendingRequests),
}

/// `WatchGrokBotUserComputerConnected` / `WatchGrokBotUserComputerHeartbeat`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct PendingRequests {
    #[prost(uint32, tag = "1")]
    pub pending_request_count: u32,
}

/// `PollGrokBotUserComputerRequestsRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct PollUserComputerRequest {
    #[prost(string, tag = "1")]
    pub machine_id: String,
    #[prost(string, tag = "2")]
    pub credential: String,
    #[prost(string, repeated, tag = "3")]
    pub ack_ids: Vec<String>,
    #[prost(uint32, tag = "4")]
    pub limit: u32,
}

/// `PollGrokBotUserComputerRequestsResponse`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct PollUserComputerResponse {
    #[prost(message, repeated, tag = "1")]
    pub requests: Vec<QueuedUserComputerRequest>,
}

/// `GrokBotUserComputerQueuedRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct QueuedUserComputerRequest {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(message, optional, tag = "2")]
    pub frame: Option<UserComputerRequestFrame>,
}

/// `GrokBotUserComputerRequestFrame`. Request kinds liftgate refuses decode to `None`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct UserComputerRequestFrame {
    #[prost(string, tag = "1")]
    pub request_id: String,
    #[prost(oneof = "UserComputerRequestPayload", tags = "6, 15")]
    pub frame: Option<UserComputerRequestPayload>,
}

/// The `frame` oneof of [`UserComputerRequestFrame`].
#[derive(Clone, PartialEq, Eq, Oneof)]
pub enum UserComputerRequestPayload {
    #[prost(message, tag = "6")]
    Cancel(Empty),
    #[prost(message, tag = "15")]
    DesktopMcpOp(DesktopMcpOpFrame),
}

/// `GrokBotUserComputerDesktopMcpOp`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct DesktopMcpOpFrame {
    #[prost(string, tag = "1")]
    pub op_json: String,
}

/// `SubmitGrokBotUserComputerResponsesRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct SubmitUserComputerResponsesRequest {
    #[prost(string, tag = "1")]
    pub machine_id: String,
    #[prost(string, tag = "2")]
    pub credential: String,
    #[prost(message, repeated, tag = "3")]
    pub frames: Vec<UserComputerResponseFrame>,
}

/// `GrokBotUserComputerResponseFrame` carrying a `desktop_mcp_result` (14).
#[derive(Clone, PartialEq, Eq, Message)]
pub struct UserComputerResponseFrame {
    #[prost(string, tag = "1")]
    pub request_id: String,
    #[prost(message, optional, tag = "14")]
    pub desktop_mcp_result: Option<DesktopMcpResultFrame>,
}

/// `GrokBotUserComputerDesktopMcpResult`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct DesktopMcpResultFrame {
    #[prost(string, tag = "1")]
    pub result_json: String,
}

/// `SubmitGrokBotUserComputerResponsesResponse`.
#[derive(Clone, Copy, PartialEq, Eq, Message)]
pub struct SubmitUserComputerResponsesResponse {
    #[prost(uint32, tag = "1")]
    pub accepted_count: u32,
}

/// `WithdrawGrokBotUserComputerPresenceRequest`.
#[derive(Clone, PartialEq, Eq, Message)]
pub struct WithdrawPresenceRequest {
    #[prost(string, tag = "1")]
    pub machine_id: String,
    #[prost(string, tag = "2")]
    pub credential: String,
    #[prost(string, tag = "3")]
    pub presence_token: String,
}
