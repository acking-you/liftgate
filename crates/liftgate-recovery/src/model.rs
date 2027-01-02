use liftgate_types::canonical::{HistoryScope, RecoveryLink};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

pub fn valid_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn safe_label(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:- +@".contains(&b))
}

pub fn valid_usage_id(value: &str) -> bool {
    let Some(value) = value.strip_prefix("llm-usage-") else {
        return false;
    };
    let Some(uuid) = value.get(..36) else {
        return false;
    };
    let suffix = &value[uuid.len()..];
    uuid::Uuid::try_parse(uuid).is_ok_and(|id| id.to_string() == uuid)
        && (suffix.is_empty()
            || suffix.strip_prefix('-').is_some_and(|n| {
                (1..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit())
            }))
}

/// Only the authenticated, fixed-instance service path consumes this header.
/// Reject ambiguous or unsupported versions of the contract before routing.
pub fn service_link(raw: &str) -> Option<RecoveryLink> {
    if raw.len() > 1024 || !raw.is_ascii() {
        return None;
    }
    let link: RecoveryLink = serde_json::from_str(raw).ok()?;
    let fingerprint = |s: &str| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    };
    (valid_id(&link.id)
        && valid_usage_id(&link.usage_id)
        && fingerprint(&link.scope)
        && link.image_history.as_ref().is_none_or(|h| {
            fingerprint(&h.full)
                && h.parent.as_deref().is_none_or(fingerprint)
                && h.messages > 0
                && h.retained > 0
                && h.retained <= h.input
        })
        && matches!(
            link.source.as_str(),
            "kiro" | "grok" | "liftgate" | "client" | "other" | "unknown"
        )
        && matches!(
            link.ownership.as_str(),
            "verified" | "self_contained" | "conflict" | "mixed"
        )
        && safe_label(&link.requested_model)
        && link.source_model.as_deref().is_none_or(safe_label)
        && link.source_usage_id.as_deref().is_none_or(valid_usage_id))
    .then_some(link)
}

/// Partition the response store in addition to the live CLI pool. A reference
/// from another API key must fail even when both requests use one subscription.
pub fn scope_account(mut account: HistoryScope, link: Option<&RecoveryLink>) -> HistoryScope {
    if let (HistoryScope::Account { owner, .. }, Some(link)) = (&mut account, link) {
        let mut h = Sha256::new();
        h.update(b"liftgate/service-history/v1\0");
        h.update(*owner);
        h.update(link.scope.as_bytes());
        *owner = h.finalize().into();
    }
    account
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub scan_seconds: u64,
    pub idle_seconds: u64,
    pub failed_seconds: u64,
    #[serde(default = "default_paste")]
    pub paste_bytes: usize,
    pub history_bytes: u64,
    pub capacity_bytes: u64,
    pub high_percent: u64,
    pub low_percent: u64,
    pub metadata_days: u64,
}

const MIB: u64 = 1024 * 1024;
const fn default_paste() -> usize {
    128 * 1024
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            scan_seconds: 300,
            idle_seconds: 1800,
            failed_seconds: 300,
            paste_bytes: default_paste(),
            history_bytes: 32 * MIB,
            capacity_bytes: 2048 * MIB,
            high_percent: 80,
            low_percent: 60,
            metadata_days: 7,
        }
    }
}

impl Policy {
    pub fn valid(self) -> bool {
        (10..=86_400).contains(&self.scan_seconds)
            && (60..=604_800).contains(&self.idle_seconds)
            && self.failed_seconds <= 86_400
            && (16 * 1024..=1024 * 1024).contains(&self.paste_bytes)
            && (MIB..=64 * MIB).contains(&self.history_bytes)
            && (self.history_bytes..=16_384 * MIB).contains(&self.capacity_bytes)
            && (1..=30).contains(&self.metadata_days)
            && self.high_percent <= 100
            && self.low_percent >= 1
            && self.low_percent < self.high_percent
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Stage {
    #[serde(rename = "fresh")]
    Fresh,
    P0,
    P1,
    P2,
    P3,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Loading,
    Running,
    Waiting,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Files {
    None,
    Staging,
    Present,
    Reclaimed,
    CleanupFailed,
}

/// These codes cross the dashboard and Usage boundary. Never attach a
/// provider's free-form error or a client-supplied tool argument to them.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    InvalidBatch,
    AttachmentLimit,
    InputLimit,
    IncompleteRead,
    ReaderUnavailable,
    ScopeConflict,
    MixedSource,
    UnverifiedLogin,
    HistoryTooLarge,
    ContextLimit,
    StorageUnavailable,
    Capacity,
    Integrity,
    NotAcknowledged,
    InstanceBusy,
    FiveHourLimit,
    SevenDayLimit,
    UnverifiedFork,
    Rejected,
    Interrupted,
    Cancelled,
    Upstream,
    Expired,
    InvalidReference,
    Replay,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Content-free observations for one physical attempt. A native delta may
/// contain fewer images than the original transcript without any trimming.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    #[default]
    Ordinary,
    Live,
    Resume,
    ExternalTools,
    InputLimit,
    Both,
    LargeHistory,
    LargeToolHistory,
}

/// No prompt, path, attachment label or callback payload may reach this receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryIssue {
    PrepareTimeout,
    PasteTimeout,
    SuffixTimeout,
    AckTimeout,
    ImagePrefix,
    TextMismatch,
    MissingExpectation,
    SessionMismatch,
    PromptMismatch,
    InvalidCallback,
    UnexpectedCallback,
    HookSize,
    HookQueue,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Terminal {
    pub prepare_ms: u64,
    pub paste_ms: u64,
    pub pasted_bytes: usize,
    /// Size of the text acknowledged by the hook, excluding recognized
    /// image labels. Only a mismatch needs this diagnostic.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook_text_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_difference_byte: Option<usize>,
    pub suffix_visible: bool,
    pub enter_sent: bool,
    pub hook_received: bool,
    pub ack_ms: Option<u64>,
    pub issue: Option<DeliveryIssue>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodySource {
    #[default]
    Display,
    Stop,
    Transcript,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummarySource {
    #[default]
    Transcript,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    #[default]
    Unrecorded,
    Direct,
    LiveTool,
    LivePrefix,
    NativeResume,
    TranscriptFork,
    InlineHistory,
    Reader,
}
impl Method {
    fn unrecorded(&self) -> bool {
        *self == Self::Unrecorded
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reuse {
    #[default]
    FirstTurn,
    AwaitingTool,
    CompactedTool,
    ExactPrefix,
    VerifiedCheckpoint,
    NoCheckpoint,
    Ambiguous,
    ForeignResults,
    ExpiredToolResults,
    AuxiliaryHistory,
    NoTextBoundary,
    LargeDelta,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transfer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_match_failure: Option<liftgate_types::canonical::ToolMatchFailure>,
    /// Verified subscription deadline at the time this attempt was refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota_reset_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_summary_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_text_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_tool_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_source: Option<SummarySource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_source: Option<BodySource>,
    #[serde(skip_serializing_if = "Method::unrecorded")]
    pub method: Method,
    pub reuse: Reuse,
    pub matched_messages: usize,
    pub delta_messages: usize,
    pub archived_images: usize,
    /// Old images removed by the gateway since this live tool batch began.
    /// The original prefix was verified and the CLI already has those images.
    #[serde(default)]
    pub pruned_prefix_images: usize,
    /// The native message counts. Values marked shared have already been
    /// accounted for on the first HTTP leg of a multi-tool response.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_usage: Option<liftgate_types::acp::AcpUsage>,
    pub usage_shared: bool,
    pub reader_calls: usize,
    pub trigger: Trigger,
    pub paste_limit: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<Terminal>,
    pub normalized_bytes: usize,
    pub input_limit: usize,
    pub prompt_bytes: usize,
    pub image_count: usize,
    pub image_bytes: usize,
    pub image_count_limit: usize,
    pub image_bytes_limit: usize,
    pub prepared_count: usize,
    pub prepared_bytes: usize,
    pub removed: usize,
    pub removed_bytes: usize,
    pub optimized: usize,
    pub count_exceeded: bool,
    pub bytes_exceeded: bool,
    pub submitted_ms: Option<u64>,
    pub reader_bytes: usize,
    pub reader_parts: usize,
    pub confirmed_parts: usize,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_ref: Option<String>,
    pub id: String,
    pub usage_id: Option<String>,
    pub source_usage_id: Option<String>,
    pub source: String,
    pub source_model: Option<String>,
    pub requested_model: String,
    pub instance: String,
    pub model: String,
    /// Exact incoming wire model when a recap uses the instance's fast model.
    /// Keep it separate from the caller's original model and the resolved one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recap_for_model: Option<String>,
    pub protocol: String,
    pub stage: Stage,
    pub failed_stage: Option<Stage>,
    pub status: Status,
    pub failure: Option<Failure>,
    pub messages: usize,
    pub calls: usize,
    pub results: usize,
    pub tools: usize,
    pub images: usize,
    pub estimated_tokens: u64,
    #[serde(default)]
    pub transfer: Transfer,
    pub file_bytes: u64,
    pub files: Files,
    pub created_ms: u64,
    pub accessed_ms: u64,
    pub acknowledged_ms: Option<u64>,
    pub elapsed_ms: Option<u64>,
    pub deleted_ms: Option<u64>,
    pub retired_ms: Option<u64>,
    pub reclaim_ms: Option<u64>,
}

impl Record {
    pub fn protected(&self) -> bool {
        matches!(
            self.status,
            Status::Loading | Status::Running | Status::Waiting
        )
    }
    pub(crate) fn disk_bytes(&self) -> u64 {
        if matches!(
            self.files,
            Files::Staging | Files::Present | Files::CleanupFailed
        ) {
            self.file_bytes
        } else {
            0
        }
    }
    pub(crate) fn failed(&mut self, why: Failure, at: u64) {
        if self.stage != Stage::P3 {
            self.failed_stage = Some(self.stage);
            self.stage = Stage::P3;
        }
        self.failure = Some(why);
        self.status = if why == Failure::Cancelled {
            Status::Cancelled
        } else {
            Status::Failed
        };
        self.accessed_ms = at;
        self.elapsed_ms
            .get_or_insert(at.saturating_sub(self.created_ms));
    }
    pub(crate) fn schedule(&mut self, policy: Policy) {
        self.reclaim_ms = if let Some(at) = self.retired_ms {
            Some(at.saturating_add(86_400_000 * policy.metadata_days))
        } else if self.protected() {
            None
        } else {
            let ttl = if self.failure.is_some() {
                policy.failed_seconds
            } else {
                policy.idle_seconds
            };
            Some(self.accessed_ms.saturating_add(1_000 * ttl))
        };
    }
}

pub struct Turn<'a> {
    pub link: Option<&'a RecoveryLink>,
    pub instance: &'a str,
    pub model: &'a str,
    pub protocol: &'static str,
    pub request: &'a liftgate_types::canonical::NormalizedTurnRequest,
}

impl Turn<'_> {
    pub(crate) fn record(&self) -> Record {
        use liftgate_types::canonical::CanonicalPart;
        let at = now();
        let link = self.link;
        let mut row = Record {
            session_ref: None,
            id: link.map_or_else(
                || uuid::Uuid::new_v4().simple().to_string(),
                |l| l.id.clone(),
            ),
            usage_id: link.map(|l| l.usage_id.clone()),
            source_usage_id: link.and_then(|l| l.source_usage_id.clone()),
            source: link.map_or("client", |l| l.source.as_str()).to_owned(),
            source_model: link.and_then(|l| l.source_model.clone()),
            requested_model: link.map_or(self.model, |l| &l.requested_model).to_owned(),
            instance: self.instance.to_owned(),
            model: self.model.to_owned(),
            recap_for_model: None,
            protocol: self.protocol.to_owned(),
            stage: Stage::Fresh,
            failed_stage: None,
            status: Status::Loading,
            failure: None,
            messages: self.request.messages.len(),
            calls: 0,
            results: 0,
            tools: self.request.client_tools.len(),
            images: 0,
            estimated_tokens: 0,
            transfer: Transfer::default(),
            file_bytes: 0,
            files: Files::None,
            created_ms: at,
            accessed_ms: at,
            acknowledged_ms: None,
            elapsed_ms: None,
            deleted_ms: None,
            retired_ms: None,
            reclaim_ms: None,
        };
        let mut size: usize = self
            .request
            .system_instructions
            .as_deref()
            .map_or(0, str::len);
        for part in self.request.messages.iter().flat_map(|m| &m.parts) {
            let bytes = match part {
                CanonicalPart::Text(value) => value.len(),
                CanonicalPart::ToolCall { arguments, .. } => {
                    row.calls += 1;
                    arguments.len()
                }
                CanonicalPart::ToolResult { output, .. } => {
                    row.results += 1;
                    output.len()
                }
                CanonicalPart::ImageBase64 { .. } => {
                    row.images += 1;
                    4800
                }
                _ => 0,
            };
            size = size.saturating_add(bytes);
        }
        row.estimated_tokens = size.div_ceil(3) as u64;
        row
    }
}

#[derive(Default, Serialize)]
pub struct Stats {
    pub active: usize,
    pub total: usize,
    pub imports: usize,
    pub successful: usize,
    pub failed: usize,
    pub waiting: usize,
    pub disk_bytes: u64,
    pub reclaimed: u64,
    pub sources: BTreeMap<String, usize>,
    pub stages: BTreeMap<String, usize>,
}

#[derive(Serialize)]
pub struct Page {
    pub policy: Policy,
    pub stats: Stats,
    pub records: Vec<Record>,
    pub matched: usize,
    pub last_scan_ms: u64,
    pub orphaned: usize,
    pub storage_errors: usize,
    pub storage_ready: bool,
}

#[derive(Default, Clone, Copy, Serialize, Debug)]
pub struct Collection {
    pub reclaimed: usize,
    pub freed_bytes: u64,
    pub protected: usize,
    pub errors: usize,
}
