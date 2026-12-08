//! `aiserver.v1.GrokBotService` server-streaming transcript watcher (`WatchGrokBotTranscripts`,
//! `ListGrokBotTranscriptEntries`) and user-computer reverse tool-bridge RPCs
//! (`IssueGrokBotUserComputerCredential`, `WatchGrokBotUserComputerRequests`,
//! `PollGrokBotUserComputerRequests`, `SubmitGrokBotUserComputerResponses`,
//! `WithdrawGrokBotUserComputerPresence`).

use std::collections::BTreeMap;

use bytes::Bytes;

use crate::{
    desktop_mcp::{
        DesktopMcpOp, DesktopMcpResult, DesktopMcpWireError, encode_desktop_mcp_result,
        parse_desktop_mcp_op,
    },
    transcript::{TranscriptEntryBody, TranscriptParseError, parse_transcript_entry_body},
    wire::{ProtoDecodeError, ProtoMessage, ProtoReader, ProtoWriter, WireType},
};

use super::{
    common::{ErrorDetails, impl_proto_inherent, proto_enum},
    grok_bot_agents::{GrokBotAgent, GrokBotAgentClientState},
};

pub const RPC_WATCH_GROK_BOT_TRANSCRIPTS: &str =
    "/aiserver.v1.GrokBotService/WatchGrokBotTranscripts";
pub const RPC_LIST_GROK_BOT_TRANSCRIPT_ENTRIES: &str =
    "/aiserver.v1.GrokBotService/ListGrokBotTranscriptEntries";
pub const RPC_ISSUE_GROK_BOT_USER_COMPUTER_CREDENTIAL: &str =
    "/aiserver.v1.GrokBotService/IssueGrokBotUserComputerCredential";
pub const RPC_WATCH_GROK_BOT_USER_COMPUTER_REQUESTS: &str =
    "/aiserver.v1.GrokBotService/WatchGrokBotUserComputerRequests";
pub const RPC_POLL_GROK_BOT_USER_COMPUTER_REQUESTS: &str =
    "/aiserver.v1.GrokBotService/PollGrokBotUserComputerRequests";
pub const RPC_SUBMIT_GROK_BOT_USER_COMPUTER_RESPONSES: &str =
    "/aiserver.v1.GrokBotService/SubmitGrokBotUserComputerResponses";
pub const RPC_WITHDRAW_GROK_BOT_USER_COMPUTER_PRESENCE: &str =
    "/aiserver.v1.GrokBotService/WithdrawGrokBotUserComputerPresence";

/// Recommended `inline_body_max_bytes` for `WatchGrokBotTranscriptsRequest` (`256 KiB` in `Grok Bot.app`).
pub const DEFAULT_TRANSCRIPT_INLINE_BODY_MAX_BYTES: u32 = 262_144;

proto_enum! {
    /// `aiserver.v1.GrokBotPullRequestReviewTurnState`.
    pub enum GrokBotPullRequestReviewTurnState {
        #[default]
        Unspecified = 0,
        Running = 1,
        NotRunning = 2,
        Queued = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotTurnFailureCode` (note tags `1..=10, 13..=15` in `proto.cjs`).
    pub enum GrokBotTurnFailureCode {
        #[default]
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
}

proto_enum! {
    /// `aiserver.v1.GrokBotTurnFailureAccount`.
    pub enum GrokBotTurnFailureAccount {
        #[default]
        Unspecified = 0,
        Owner = 1,
        ActingUser = 2,
        TeamServiceAccount = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotRosterChangeKind`.
    pub enum GrokBotRosterChangeKind {
        #[default]
        Unspecified = 0,
        AgentCreated = 1,
        AgentUpdated = 2,
        AgentDeleted = 3,
        AgentVisibilityChanged = 4,
        RoomMembersChanged = 5,
        SidebarVisibilityChanged = 6,
        UserSettingsChanged = 7,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotUserSettingsField`.
    pub enum GrokBotUserSettingsField {
        #[default]
        Unspecified = 0,
        McpServers = 1,
        TimeZone = 2,
        AutoReview = 3,
        PinnedAgents = 4,
        SidebarSections = 5,
        HasSeenOnboarding = 6,
        MainAgent = 7,
        XToolAccess = 8,
        JobRole = 9,
        LibraryPins = 10,
        Cart = 11,
        XChatPinnedAgents = 12,
        MessagingTrustedGroups = 13,
    }
}

proto_enum! {
    /// `aiserver.v1.SandBoxRunState`.
    pub enum SandBoxRunState {
        #[default]
        Unspecified = 0,
        Absent = 1,
        Hibernated = 2,
        Running = 3,
        Starting = 4,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotBoxDiskPressureLevel`.
    pub enum GrokBotBoxDiskPressureLevel {
        #[default]
        Unspecified = 0,
        None = 1,
        Soft = 2,
        Hard = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotUserComputerMessagesConsentVerdict`.
    pub enum GrokBotUserComputerMessagesConsentVerdict {
        #[default]
        Unspecified = 0,
        Standing = 1,
        Ask = 2,
        Refused = 3,
    }
}

// ============================================================================
// Transcript Entries, Cursors, List & Watch Stream
// ============================================================================

/// `aiserver.v1.GrokBotTranscriptEntry` (tags `1..=8`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptEntry {
    pub seq: u64,
    pub entry_kind: String,
    pub body: Option<Bytes>,
    pub blob_hash: Option<String>,
    pub updated_seq: u64,
    pub entry_id: Option<String>,
    pub body_omitted: bool,
    pub task_numbers: Vec<u32>,
}

impl GrokBotTranscriptEntry {
    /// Parses `self.body` into a typed [`TranscriptEntryBody`] if inline bytes are present.
    pub fn decode_body(&self) -> Result<Option<TranscriptEntryBody>, TranscriptParseError> {
        if self.body_omitted && self.body.is_none() {
            return Err(TranscriptParseError::BodyOmitted {
                seq: self.seq,
                blob_hash: self.blob_hash.clone(),
            });
        }
        match self.body.as_deref() {
            Some(bytes) if !bytes.is_empty() => parse_transcript_entry_body(bytes).map(Some),
            _ => Ok(None),
        }
    }
}

impl ProtoMessage for GrokBotTranscriptEntry {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_u64(1, self.seq);
        writer.write_string(2, &self.entry_kind);
        writer.write_opt_bytes(3, self.body.as_deref());
        writer.write_opt_string(4, self.blob_hash.as_deref());
        writer.write_u64(5, self.updated_seq);
        writer.write_opt_string(6, self.entry_id.as_deref());
        writer.write_bool(7, self.body_omitted);
        writer.write_packed_u32(8, &self.task_numbers);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.seq = reader.read_u64(1, wire_type)?,
            2 => self.entry_kind = reader.read_string(2, wire_type)?,
            3 => self.body = Some(reader.read_bytes(3, wire_type)?),
            4 => self.blob_hash = Some(reader.read_string(4, wire_type)?),
            5 => self.updated_seq = reader.read_u64(5, wire_type)?,
            6 => self.entry_id = Some(reader.read_string(6, wire_type)?),
            7 => self.body_omitted = reader.read_bool(7, wire_type)?,
            8 => reader.read_repeated_u32(8, wire_type, &mut self.task_numbers)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptEntryDelete` (`1: seq`, `2: updated_seq`, `3: optional entry_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptEntryDelete {
    pub seq: u64,
    pub updated_seq: u64,
    pub entry_id: Option<String>,
}

impl ProtoMessage for GrokBotTranscriptEntryDelete {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_u64(1, self.seq);
        writer.write_u64(2, self.updated_seq);
        writer.write_opt_string(3, self.entry_id.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.seq = reader.read_u64(1, wire_type)?,
            2 => self.updated_seq = reader.read_u64(2, wire_type)?,
            3 => self.entry_id = Some(reader.read_string(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.ListGrokBotTranscriptEntriesRequest` (tags `1..=7`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListGrokBotTranscriptEntriesRequest {
    pub agent_id: String,
    pub generation: Option<u32>,
    pub before_seq: Option<u64>,
    pub limit: u32,
    pub session_id: String,
    pub unread_boundary_ms: Option<i64>,
    pub task_id: Option<String>,
}

impl ProtoMessage for ListGrokBotTranscriptEntriesRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_opt_u32(2, self.generation);
        writer.write_opt_u64(3, self.before_seq);
        writer.write_u32(4, self.limit);
        writer.write_string(5, &self.session_id);
        writer.write_opt_i64(6, self.unread_boundary_ms);
        writer.write_opt_string(7, self.task_id.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.generation = Some(reader.read_u32(2, wire_type)?),
            3 => self.before_seq = Some(reader.read_u64(3, wire_type)?),
            4 => self.limit = reader.read_u32(4, wire_type)?,
            5 => self.session_id = reader.read_string(5, wire_type)?,
            6 => self.unread_boundary_ms = Some(reader.read_i64(6, wire_type)?),
            7 => self.task_id = Some(reader.read_string(7, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptUnreadAnchor` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptUnreadAnchor {
    pub has_newer_rows: bool,
    pub entry_id: String,
    pub seq: u64,
    pub newer_rows: u32,
}

impl ProtoMessage for GrokBotTranscriptUnreadAnchor {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.has_newer_rows);
        writer.write_string(2, &self.entry_id);
        writer.write_u64(3, self.seq);
        writer.write_u32(4, self.newer_rows);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.has_newer_rows = reader.read_bool(1, wire_type)?,
            2 => self.entry_id = reader.read_string(2, wire_type)?,
            3 => self.seq = reader.read_u64(3, wire_type)?,
            4 => self.newer_rows = reader.read_u32(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotPullRequestReviewTurn` (`1: state`, `2: optional next_read_after_ms`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrokBotPullRequestReviewTurn {
    pub state: GrokBotPullRequestReviewTurnState,
    pub next_read_after_ms: Option<i64>,
}

impl ProtoMessage for GrokBotPullRequestReviewTurn {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.state);
        writer.write_opt_i64(2, self.next_read_after_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.state = reader.read_enum(1, wire_type)?,
            2 => self.next_read_after_ms = Some(reader.read_i64(2, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.ListGrokBotTranscriptEntriesResponse` (tags `1..=9`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListGrokBotTranscriptEntriesResponse {
    pub entries: Vec<GrokBotTranscriptEntry>,
    pub generation: u32,
    pub cloud_agent_peer_ids: Vec<String>,
    pub cloud_agent_peer_ids_known: bool,
    pub unread_anchor: Option<GrokBotTranscriptUnreadAnchor>,
    pub updated_seq_locked: bool,
    pub review_turn: Option<GrokBotPullRequestReviewTurn>,
    pub next_before_seq: Option<u64>,
    pub next_step_cursor: Option<String>,
}

impl ProtoMessage for ListGrokBotTranscriptEntriesResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_message(1, &self.entries);
        writer.write_u32(2, self.generation);
        writer.write_repeated_string(3, &self.cloud_agent_peer_ids);
        writer.write_bool(4, self.cloud_agent_peer_ids_known);
        writer.write_opt_message(5, self.unread_anchor.as_ref());
        writer.write_bool(6, self.updated_seq_locked);
        writer.write_opt_message(7, self.review_turn.as_ref());
        writer.write_opt_u64(8, self.next_before_seq);
        writer.write_opt_string(9, self.next_step_cursor.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.entries.push(reader.read_message(1, wire_type)?),
            2 => self.generation = reader.read_u32(2, wire_type)?,
            3 => self
                .cloud_agent_peer_ids
                .push(reader.read_string(3, wire_type)?),
            4 => self.cloud_agent_peer_ids_known = reader.read_bool(4, wire_type)?,
            5 => {
                let sub = self
                    .unread_anchor
                    .get_or_insert_with(GrokBotTranscriptUnreadAnchor::default);
                reader.merge_message(5, wire_type, sub)?;
            }
            6 => self.updated_seq_locked = reader.read_bool(6, wire_type)?,
            7 => {
                let sub = self
                    .review_turn
                    .get_or_insert_with(GrokBotPullRequestReviewTurn::default);
                reader.merge_message(7, wire_type, sub)?;
            }
            8 => self.next_before_seq = Some(reader.read_u64(8, wire_type)?),
            9 => self.next_step_cursor = Some(reader.read_string(9, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptCursor` (`1: agent_id`, `2: generation`, `3: after_updated_seq`, `4: session_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptCursor {
    pub agent_id: String,
    pub generation: u32,
    pub after_updated_seq: u64,
    pub session_id: String,
}

impl ProtoMessage for GrokBotTranscriptCursor {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_u32(2, self.generation);
        writer.write_u64(3, self.after_updated_seq);
        writer.write_string(4, &self.session_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.generation = reader.read_u32(2, wire_type)?,
            3 => self.after_updated_seq = reader.read_u64(3, wire_type)?,
            4 => self.session_id = reader.read_string(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.WatchGrokBotTranscriptsRequest` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchGrokBotTranscriptsRequest {
    pub cursors: Vec<GrokBotTranscriptCursor>,
    pub include_unlisted_agents: Option<bool>,
    pub inline_body_max_bytes: u32,
    pub accept_reply_previews: Option<bool>,
}

impl ProtoMessage for WatchGrokBotTranscriptsRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_message(1, &self.cursors);
        writer.write_opt_bool(2, self.include_unlisted_agents);
        writer.write_u32(3, self.inline_body_max_bytes);
        writer.write_opt_bool(4, self.accept_reply_previews);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.cursors.push(reader.read_message(1, wire_type)?),
            2 => self.include_unlisted_agents = Some(reader.read_bool(2, wire_type)?),
            3 => self.inline_body_max_bytes = reader.read_u32(3, wire_type)?,
            4 => self.accept_reply_previews = Some(reader.read_bool(4, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchConnected` (`1: stream_id`, `2: server_time_ms`, `3: absolute_lifetime_ms`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchConnected {
    pub stream_id: String,
    pub server_time_ms: i64,
    pub absolute_lifetime_ms: i64,
}

impl ProtoMessage for GrokBotTranscriptWatchConnected {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.stream_id);
        writer.write_i64(2, self.server_time_ms);
        writer.write_i64(3, self.absolute_lifetime_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.stream_id = reader.read_string(1, wire_type)?,
            2 => self.server_time_ms = reader.read_i64(2, wire_type)?,
            3 => self.absolute_lifetime_ms = reader.read_i64(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchRows` (tags `1..=6`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchRows {
    pub agent_id: String,
    pub generation: u32,
    pub entries: Vec<GrokBotTranscriptEntry>,
    pub deletes: Vec<GrokBotTranscriptEntryDelete>,
    pub replay: bool,
    pub session_id: String,
}

impl ProtoMessage for GrokBotTranscriptWatchRows {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_u32(2, self.generation);
        writer.write_repeated_message(3, &self.entries);
        writer.write_repeated_message(4, &self.deletes);
        writer.write_bool(5, self.replay);
        writer.write_string(6, &self.session_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.generation = reader.read_u32(2, wire_type)?,
            3 => self.entries.push(reader.read_message(3, wire_type)?),
            4 => self.deletes.push(reader.read_message(4, wire_type)?),
            5 => self.replay = reader.read_bool(5, wire_type)?,
            6 => self.session_id = reader.read_string(6, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchCleared` (`1: agent_id`, `2: new_generation`, `3: session_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchCleared {
    pub agent_id: String,
    pub new_generation: u32,
    pub session_id: String,
}

impl ProtoMessage for GrokBotTranscriptWatchCleared {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_u32(2, self.new_generation);
        writer.write_string(3, &self.session_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.new_generation = reader.read_u32(2, wire_type)?,
            3 => self.session_id = reader.read_string(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchCursorTooOld` (`1: agent_id`, `2: generation`, `3: session_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchCursorTooOld {
    pub agent_id: String,
    pub generation: u32,
    pub session_id: String,
}

impl ProtoMessage for GrokBotTranscriptWatchCursorTooOld {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_u32(2, self.generation);
        writer.write_string(3, &self.session_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.generation = reader.read_u32(2, wire_type)?,
            3 => self.session_id = reader.read_string(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchHeartbeat` (`1: server_time_ms`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchHeartbeat {
    pub server_time_ms: i64,
}

impl ProtoMessage for GrokBotTranscriptWatchHeartbeat {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.server_time_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.server_time_ms = reader.read_i64(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAgentLiveActivity` (tags `1..=5`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentLiveActivity {
    pub kind: String,
    pub tool: String,
    pub detail: String,
    pub target: String,
    pub call_id: String,
}

impl ProtoMessage for GrokBotAgentLiveActivity {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.kind);
        writer.write_string(2, &self.tool);
        writer.write_string(3, &self.detail);
        writer.write_string(4, &self.target);
        writer.write_string(5, &self.call_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.kind = reader.read_string(1, wire_type)?,
            2 => self.tool = reader.read_string(2, wire_type)?,
            3 => self.detail = reader.read_string(3, wire_type)?,
            4 => self.target = reader.read_string(4, wire_type)?,
            5 => self.call_id = reader.read_string(5, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAgentAwaitingState` (`1: tab_id`, `2: reason`, `3: since_ms`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentAwaitingState {
    pub tab_id: String,
    pub reason: String,
    pub since_ms: i64,
}

impl ProtoMessage for GrokBotAgentAwaitingState {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.tab_id);
        writer.write_string(2, &self.reason);
        writer.write_i64(3, self.since_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.tab_id = reader.read_string(1, wire_type)?,
            2 => self.reason = reader.read_string(2, wire_type)?,
            3 => self.since_ms = reader.read_i64(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTurnSettlement` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTurnSettlement {
    pub turn_id: String,
    pub outcome: String,
    pub settled_at_ms: i64,
    pub client_nonce: String,
}

impl ProtoMessage for GrokBotTurnSettlement {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.turn_id);
        writer.write_string(2, &self.outcome);
        writer.write_i64(3, self.settled_at_ms);
        writer.write_string(4, &self.client_nonce);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.turn_id = reader.read_string(1, wire_type)?,
            2 => self.outcome = reader.read_string(2, wire_type)?,
            3 => self.settled_at_ms = reader.read_i64(3, wire_type)?,
            4 => self.client_nonce = reader.read_string(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAgentLiveState` (exact tags `1..=16` from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentLiveState {
    pub agent_id: String,
    pub is_running: bool,
    pub is_composing_message: bool,
    pub is_retrying: bool,
    pub activity: Option<GrokBotAgentLiveActivity>,
    pub awaiting: Option<GrokBotAgentAwaitingState>,
    pub updated_at_ms: i64,
    pub stale_after_ms: i64,
    pub box_handoff_request_id: Option<String>,
    pub box_handoff_instruction: Option<String>,
    pub session_id: String,
    pub active_group_member_id: Option<String>,
    pub has_running_subagents: bool,
    pub surface_task_id: Option<String>,
    pub working_task_ids: Vec<String>,
    pub last_turn_settlement: Option<GrokBotTurnSettlement>,
}

impl ProtoMessage for GrokBotAgentLiveState {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_bool(2, self.is_running);
        writer.write_bool(3, self.is_composing_message);
        writer.write_bool(4, self.is_retrying);
        writer.write_opt_message(5, self.activity.as_ref());
        writer.write_opt_message(6, self.awaiting.as_ref());
        writer.write_i64(7, self.updated_at_ms);
        writer.write_i64(8, self.stale_after_ms);
        writer.write_opt_string(9, self.box_handoff_request_id.as_deref());
        writer.write_opt_string(10, self.box_handoff_instruction.as_deref());
        writer.write_string(11, &self.session_id);
        writer.write_opt_string(12, self.active_group_member_id.as_deref());
        writer.write_bool(13, self.has_running_subagents);
        writer.write_opt_string(14, self.surface_task_id.as_deref());
        writer.write_repeated_string(15, &self.working_task_ids);
        writer.write_opt_message(16, self.last_turn_settlement.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.is_running = reader.read_bool(2, wire_type)?,
            3 => self.is_composing_message = reader.read_bool(3, wire_type)?,
            4 => self.is_retrying = reader.read_bool(4, wire_type)?,
            5 => {
                let sub = self
                    .activity
                    .get_or_insert_with(GrokBotAgentLiveActivity::default);
                reader.merge_message(5, wire_type, sub)?;
            }
            6 => {
                let sub = self
                    .awaiting
                    .get_or_insert_with(GrokBotAgentAwaitingState::default);
                reader.merge_message(6, wire_type, sub)?;
            }
            7 => self.updated_at_ms = reader.read_i64(7, wire_type)?,
            8 => self.stale_after_ms = reader.read_i64(8, wire_type)?,
            9 => self.box_handoff_request_id = Some(reader.read_string(9, wire_type)?),
            10 => self.box_handoff_instruction = Some(reader.read_string(10, wire_type)?),
            11 => self.session_id = reader.read_string(11, wire_type)?,
            12 => self.active_group_member_id = Some(reader.read_string(12, wire_type)?),
            13 => self.has_running_subagents = reader.read_bool(13, wire_type)?,
            14 => self.surface_task_id = Some(reader.read_string(14, wire_type)?),
            15 => self
                .working_task_ids
                .push(reader.read_string(15, wire_type)?),
            16 => {
                let sub = self
                    .last_turn_settlement
                    .get_or_insert_with(GrokBotTurnSettlement::default);
                reader.merge_message(16, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchAgentState` (`1: repeated live`, `2: snapshot`, `3: repeated client`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchAgentState {
    pub live: Vec<GrokBotAgentLiveState>,
    pub snapshot: bool,
    pub client: Vec<GrokBotAgentClientState>,
}

impl ProtoMessage for GrokBotTranscriptWatchAgentState {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_message(1, &self.live);
        writer.write_bool(2, self.snapshot);
        writer.write_repeated_message(3, &self.client);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.live.push(reader.read_message(1, wire_type)?),
            2 => self.snapshot = reader.read_bool(2, wire_type)?,
            3 => self.client.push(reader.read_message(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotComputerAction` (tags `1..=7`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GrokBotComputerAction {
    pub agent_id: String,
    pub action_type: String,
    pub x: f64,
    pub y: f64,
    pub button: String,
    pub count: u32,
    pub at_ms: i64,
}

impl ProtoMessage for GrokBotComputerAction {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_string(2, &self.action_type);
        writer.write_f64(3, self.x);
        writer.write_f64(4, self.y);
        writer.write_string(5, &self.button);
        writer.write_u32(6, self.count);
        writer.write_i64(7, self.at_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.action_type = reader.read_string(2, wire_type)?,
            3 => self.x = reader.read_f64(3, wire_type)?,
            4 => self.y = reader.read_f64(4, wire_type)?,
            5 => self.button = reader.read_string(5, wire_type)?,
            6 => self.count = reader.read_u32(6, wire_type)?,
            7 => self.at_ms = reader.read_i64(7, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchComputerActions` (`1: repeated actions`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GrokBotTranscriptWatchComputerActions {
    pub actions: Vec<GrokBotComputerAction>,
}

impl ProtoMessage for GrokBotTranscriptWatchComputerActions {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_message(1, &self.actions);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.actions.push(reader.read_message(1, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchAgentStateChanged` (`1: agent_id`, `2: repeated families`, `3: changed_at_ms`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchAgentStateChanged {
    pub agent_id: String,
    pub families: Vec<String>,
    pub changed_at_ms: i64,
}

impl ProtoMessage for GrokBotTranscriptWatchAgentStateChanged {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_repeated_string(2, &self.families);
        writer.write_i64(3, self.changed_at_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.families.push(reader.read_string(2, wire_type)?),
            3 => self.changed_at_ms = reader.read_i64(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchTurnFailed` (tags `1..=8`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchTurnFailed {
    pub agent_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub code: GrokBotTurnFailureCode,
    pub summary: String,
    pub failed_at_ms: i64,
    pub error_details: Option<ErrorDetails>,
    pub account: GrokBotTurnFailureAccount,
}

impl ProtoMessage for GrokBotTranscriptWatchTurnFailed {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_string(2, &self.session_id);
        writer.write_string(3, &self.turn_id);
        writer.write_enum(4, self.code);
        writer.write_string(5, &self.summary);
        writer.write_i64(6, self.failed_at_ms);
        writer.write_opt_message(7, self.error_details.as_ref());
        writer.write_enum(8, self.account);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.session_id = reader.read_string(2, wire_type)?,
            3 => self.turn_id = reader.read_string(3, wire_type)?,
            4 => self.code = reader.read_enum(4, wire_type)?,
            5 => self.summary = reader.read_string(5, wire_type)?,
            6 => self.failed_at_ms = reader.read_i64(6, wire_type)?,
            7 => {
                let sub = self.error_details.get_or_insert_with(ErrorDetails::default);
                reader.merge_message(7, wire_type, sub)?;
            }
            8 => self.account = reader.read_enum(8, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchRosterChanged` (tags `1..=5`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GrokBotTranscriptWatchRosterChanged {
    pub kind: GrokBotRosterChangeKind,
    pub agent_id: String,
    pub changed_at_ms: i64,
    pub agent: Option<GrokBotAgent>,
    pub changed_fields: Vec<GrokBotUserSettingsField>,
}

impl ProtoMessage for GrokBotTranscriptWatchRosterChanged {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.kind);
        writer.write_string(2, &self.agent_id);
        writer.write_i64(3, self.changed_at_ms);
        writer.write_opt_message(4, self.agent.as_ref());
        writer.write_packed_enum(5, &self.changed_fields);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.kind = reader.read_enum(1, wire_type)?,
            2 => self.agent_id = reader.read_string(2, wire_type)?,
            3 => self.changed_at_ms = reader.read_i64(3, wire_type)?,
            4 => {
                let sub = self.agent.get_or_insert_with(GrokBotAgent::default);
                reader.merge_message(4, wire_type, sub)?;
            }
            5 => reader.read_repeated_enum(5, wire_type, &mut self.changed_fields)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotBoxState` (tags `1..=12`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotBoxState {
    pub run_state: SandBoxRunState,
    pub recreate_in_flight: bool,
    pub image_update_available: Option<bool>,
    pub host_version: Option<String>,
    pub host_update_available: Option<bool>,
    pub disk_pressure: GrokBotBoxDiskPressureLevel,
    pub updated_at_ms: i64,
    pub image_tag: Option<String>,
    pub static_snapshot_path: Option<String>,
    pub image_git_sha: Option<String>,
    pub static_snapshot_matches_pin: Option<bool>,
    pub static_snapshot_pin: Option<String>,
}

impl ProtoMessage for GrokBotBoxState {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.run_state);
        writer.write_bool(2, self.recreate_in_flight);
        writer.write_opt_bool(3, self.image_update_available);
        writer.write_opt_string(4, self.host_version.as_deref());
        writer.write_opt_bool(5, self.host_update_available);
        writer.write_enum(6, self.disk_pressure);
        writer.write_i64(7, self.updated_at_ms);
        writer.write_opt_string(8, self.image_tag.as_deref());
        writer.write_opt_string(9, self.static_snapshot_path.as_deref());
        writer.write_opt_string(10, self.image_git_sha.as_deref());
        writer.write_opt_bool(11, self.static_snapshot_matches_pin);
        writer.write_opt_string(12, self.static_snapshot_pin.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.run_state = reader.read_enum(1, wire_type)?,
            2 => self.recreate_in_flight = reader.read_bool(2, wire_type)?,
            3 => self.image_update_available = Some(reader.read_bool(3, wire_type)?),
            4 => self.host_version = Some(reader.read_string(4, wire_type)?),
            5 => self.host_update_available = Some(reader.read_bool(5, wire_type)?),
            6 => self.disk_pressure = reader.read_enum(6, wire_type)?,
            7 => self.updated_at_ms = reader.read_i64(7, wire_type)?,
            8 => self.image_tag = Some(reader.read_string(8, wire_type)?),
            9 => self.static_snapshot_path = Some(reader.read_string(9, wire_type)?),
            10 => self.image_git_sha = Some(reader.read_string(10, wire_type)?),
            11 => self.static_snapshot_matches_pin = Some(reader.read_bool(11, wire_type)?),
            12 => self.static_snapshot_pin = Some(reader.read_string(12, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchBoxState` (`1: state`, `2: snapshot`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchBoxState {
    pub state: Option<GrokBotBoxState>,
    pub snapshot: bool,
}

impl ProtoMessage for GrokBotTranscriptWatchBoxState {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_message(1, self.state.as_ref());
        writer.write_bool(2, self.snapshot);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => {
                let sub = self.state.get_or_insert_with(GrokBotBoxState::default);
                reader.merge_message(1, wire_type, sub)?;
            }
            2 => self.snapshot = reader.read_bool(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotTranscriptWatchReplyPreview` (exact tags `1..=8`, tag `14` on `GrokBotTranscriptWatchFrame`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotTranscriptWatchReplyPreview {
    pub agent_id: String,
    pub session_id: String,
    pub entry_id: String,
    pub seq: u32,
    pub text: String,
    pub withdrawn: bool,
    pub timestamp_ms: i64,
    pub expires_at_ms: i64,
}

impl ProtoMessage for GrokBotTranscriptWatchReplyPreview {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_string(2, &self.session_id);
        writer.write_string(3, &self.entry_id);
        writer.write_u32(4, self.seq);
        writer.write_string(5, &self.text);
        writer.write_bool(6, self.withdrawn);
        writer.write_i64(7, self.timestamp_ms);
        writer.write_i64(8, self.expires_at_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.session_id = reader.read_string(2, wire_type)?,
            3 => self.entry_id = reader.read_string(3, wire_type)?,
            4 => self.seq = reader.read_u32(4, wire_type)?,
            5 => self.text = reader.read_string(5, wire_type)?,
            6 => self.withdrawn = reader.read_bool(6, wire_type)?,
            7 => self.timestamp_ms = reader.read_i64(7, wire_type)?,
            8 => self.expires_at_ms = reader.read_i64(8, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `oneof frame` inside `GrokBotTranscriptWatchFrame` (exact tags `1..=14` from `proto.cjs`).
#[derive(Clone, Debug, PartialEq)]
pub enum GrokBotTranscriptWatchPayload {
    Connected(GrokBotTranscriptWatchConnected),
    Rows(GrokBotTranscriptWatchRows),
    Cleared(GrokBotTranscriptWatchCleared),
    CursorTooOld(GrokBotTranscriptWatchCursorTooOld),
    Heartbeat(GrokBotTranscriptWatchHeartbeat),
    AgentState(GrokBotTranscriptWatchAgentState),
    ComputerActions(GrokBotTranscriptWatchComputerActions),
    AgentStateChanged(GrokBotTranscriptWatchAgentStateChanged),
    TurnFailed(GrokBotTranscriptWatchTurnFailed),
    RosterChanged(Box<GrokBotTranscriptWatchRosterChanged>),
    BoxState(GrokBotTranscriptWatchBoxState),
    PageTitleChangedRaw(Bytes),
    ClientEventRaw(Bytes),
    ReplyPreview(GrokBotTranscriptWatchReplyPreview),
}

/// `aiserver.v1.GrokBotTranscriptWatchFrame` (`WatchGrokBotTranscripts` streaming response).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GrokBotTranscriptWatchFrame {
    pub frame: Option<GrokBotTranscriptWatchPayload>,
}

impl ProtoMessage for GrokBotTranscriptWatchFrame {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        match &self.frame {
            Some(GrokBotTranscriptWatchPayload::Connected(v)) => writer.write_message(1, v),
            Some(GrokBotTranscriptWatchPayload::Rows(v)) => writer.write_message(2, v),
            Some(GrokBotTranscriptWatchPayload::Cleared(v)) => writer.write_message(3, v),
            Some(GrokBotTranscriptWatchPayload::CursorTooOld(v)) => writer.write_message(4, v),
            Some(GrokBotTranscriptWatchPayload::Heartbeat(v)) => writer.write_message(5, v),
            Some(GrokBotTranscriptWatchPayload::AgentState(v)) => writer.write_message(6, v),
            Some(GrokBotTranscriptWatchPayload::ComputerActions(v)) => writer.write_message(7, v),
            Some(GrokBotTranscriptWatchPayload::AgentStateChanged(v)) => writer.write_message(8, v),
            Some(GrokBotTranscriptWatchPayload::TurnFailed(v)) => writer.write_message(9, v),
            Some(GrokBotTranscriptWatchPayload::RosterChanged(v)) => {
                writer.write_message(10, v.as_ref());
            }
            Some(GrokBotTranscriptWatchPayload::BoxState(v)) => writer.write_message(11, v),
            Some(GrokBotTranscriptWatchPayload::PageTitleChangedRaw(raw)) => {
                writer.write_raw_bytes_field(12, raw);
            }
            Some(GrokBotTranscriptWatchPayload::ClientEventRaw(raw)) => {
                writer.write_raw_bytes_field(13, raw);
            }
            Some(GrokBotTranscriptWatchPayload::ReplyPreview(v)) => writer.write_message(14, v),
            None => {}
        }
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::Connected(
                    reader.read_message(1, wire_type)?,
                ));
            }
            2 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::Rows(
                    reader.read_message(2, wire_type)?,
                ));
            }
            3 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::Cleared(
                    reader.read_message(3, wire_type)?,
                ));
            }
            4 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::CursorTooOld(
                    reader.read_message(4, wire_type)?,
                ));
            }
            5 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::Heartbeat(
                    reader.read_message(5, wire_type)?,
                ));
            }
            6 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::AgentState(
                    reader.read_message(6, wire_type)?,
                ));
            }
            7 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::ComputerActions(
                    reader.read_message(7, wire_type)?,
                ));
            }
            8 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::AgentStateChanged(
                    reader.read_message(8, wire_type)?,
                ));
            }
            9 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::TurnFailed(
                    reader.read_message(9, wire_type)?,
                ));
            }
            10 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::RosterChanged(Box::new(
                    reader.read_message(10, wire_type)?,
                )));
            }
            11 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::BoxState(
                    reader.read_message(11, wire_type)?,
                ));
            }
            12 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::PageTitleChangedRaw(
                    reader.read_bytes(12, wire_type)?,
                ));
            }
            13 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::ClientEventRaw(
                    reader.read_bytes(13, wire_type)?,
                ));
            }
            14 => {
                self.frame = Some(GrokBotTranscriptWatchPayload::ReplyPreview(
                    reader.read_message(14, wire_type)?,
                ));
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ============================================================================
// User-Computer Reverse Tool-Bridge RPCs
// ============================================================================

/// `aiserver.v1.IssueGrokBotUserComputerCredentialRequest` (`1: machine_id`, `2: credential`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IssueGrokBotUserComputerCredentialRequest {
    pub machine_id: String,
    pub credential: String,
}

impl ProtoMessage for IssueGrokBotUserComputerCredentialRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.machine_id);
        writer.write_string(2, &self.credential);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.machine_id = reader.read_string(1, wire_type)?,
            2 => self.credential = reader.read_string(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.IssueGrokBotUserComputerCredentialResponse` (`1: credential`, `2: expires_at_ms`, `3: server_authoritative`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IssueGrokBotUserComputerCredentialResponse {
    pub credential: String,
    pub expires_at_ms: i64,
    pub server_authoritative: bool,
}

impl ProtoMessage for IssueGrokBotUserComputerCredentialResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.credential);
        writer.write_i64(2, self.expires_at_ms);
        writer.write_bool(3, self.server_authoritative);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.credential = reader.read_string(1, wire_type)?,
            2 => self.expires_at_ms = reader.read_i64(2, wire_type)?,
            3 => self.server_authoritative = reader.read_bool(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerLocalTool` (tags `1..=5`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerLocalTool {
    pub tool_id: String,
    pub state: String,
    pub data_types: Vec<String>,
    pub features: Vec<String>,
    pub asked_data_types: Vec<String>,
}

impl ProtoMessage for GrokBotUserComputerLocalTool {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.tool_id);
        writer.write_string(2, &self.state);
        writer.write_repeated_string(3, &self.data_types);
        writer.write_repeated_string(4, &self.features);
        writer.write_repeated_string(5, &self.asked_data_types);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.tool_id = reader.read_string(1, wire_type)?,
            2 => self.state = reader.read_string(2, wire_type)?,
            3 => self.data_types.push(reader.read_string(3, wire_type)?),
            4 => self.features.push(reader.read_string(4, wire_type)?),
            5 => self
                .asked_data_types
                .push(reader.read_string(5, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerCapabilities` (exact tags `1..=4, 6..=13` from `proto.cjs`; tag `5` is absent).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerCapabilities {
    pub messages_op: Option<bool>,
    pub messages_op_generation: Option<i32>,
    pub local_standing_grants: Option<bool>,
    pub ai_tool_setup: Option<bool>,
    pub shell: Option<bool>,
    pub mobile_local_tools: Vec<GrokBotUserComputerLocalTool>,
    pub local_tool_app_consent: Option<bool>,
    pub local_tool_grant_seen: Option<bool>,
    pub local_tool_helper_name: Option<String>,
    pub url_file_transfer: Option<bool>,
    pub local_tool_image_uploads: Option<bool>,
    pub desktop_mcp: Option<bool>,
}

impl GrokBotUserComputerCapabilities {
    /// Security-hardened Liftgate bridge capability set: enables ONLY `desktop_mcp` (`tag 13`)
    /// and explicitly disables `shell`, `messages_op`, `ai_tool_setup`, and `url_file_transfer`.
    #[must_use]
    pub fn desktop_mcp_only() -> Self {
        Self {
            messages_op: Some(false),
            messages_op_generation: None,
            local_standing_grants: Some(false),
            ai_tool_setup: Some(false),
            shell: Some(false),
            mobile_local_tools: Vec::new(),
            local_tool_app_consent: Some(false),
            local_tool_grant_seen: Some(false),
            local_tool_helper_name: None,
            url_file_transfer: Some(false),
            local_tool_image_uploads: Some(false),
            desktop_mcp: Some(true),
        }
    }
}

impl ProtoMessage for GrokBotUserComputerCapabilities {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_bool(1, self.messages_op);
        writer.write_opt_i32(2, self.messages_op_generation);
        writer.write_opt_bool(3, self.local_standing_grants);
        writer.write_opt_bool(4, self.ai_tool_setup);
        writer.write_opt_bool(6, self.shell);
        writer.write_repeated_message(7, &self.mobile_local_tools);
        writer.write_opt_bool(8, self.local_tool_app_consent);
        writer.write_opt_bool(9, self.local_tool_grant_seen);
        writer.write_opt_string(10, self.local_tool_helper_name.as_deref());
        writer.write_opt_bool(11, self.url_file_transfer);
        writer.write_opt_bool(12, self.local_tool_image_uploads);
        writer.write_opt_bool(13, self.desktop_mcp);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.messages_op = Some(reader.read_bool(1, wire_type)?),
            2 => self.messages_op_generation = Some(reader.read_i32(2, wire_type)?),
            3 => self.local_standing_grants = Some(reader.read_bool(3, wire_type)?),
            4 => self.ai_tool_setup = Some(reader.read_bool(4, wire_type)?),
            6 => self.shell = Some(reader.read_bool(6, wire_type)?),
            7 => self
                .mobile_local_tools
                .push(reader.read_message(7, wire_type)?),
            8 => self.local_tool_app_consent = Some(reader.read_bool(8, wire_type)?),
            9 => self.local_tool_grant_seen = Some(reader.read_bool(9, wire_type)?),
            10 => self.local_tool_helper_name = Some(reader.read_string(10, wire_type)?),
            11 => self.url_file_transfer = Some(reader.read_bool(11, wire_type)?),
            12 => self.local_tool_image_uploads = Some(reader.read_bool(12, wire_type)?),
            13 => self.desktop_mcp = Some(reader.read_bool(13, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerHello` (tags `1..=9`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerHello {
    pub label: String,
    pub local_root: String,
    pub terminals_folder: String,
    pub standing: String,
    pub supervised: bool,
    pub variant: String,
    pub server_authoritative: bool,
    pub capabilities: Option<GrokBotUserComputerCapabilities>,
    pub kind: String,
}

impl ProtoMessage for GrokBotUserComputerHello {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.label);
        writer.write_string(2, &self.local_root);
        writer.write_string(3, &self.terminals_folder);
        writer.write_string(4, &self.standing);
        writer.write_bool(5, self.supervised);
        writer.write_string(6, &self.variant);
        writer.write_bool(7, self.server_authoritative);
        writer.write_opt_message(8, self.capabilities.as_ref());
        writer.write_string(9, &self.kind);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.label = reader.read_string(1, wire_type)?,
            2 => self.local_root = reader.read_string(2, wire_type)?,
            3 => self.terminals_folder = reader.read_string(3, wire_type)?,
            4 => self.standing = reader.read_string(4, wire_type)?,
            5 => self.supervised = reader.read_bool(5, wire_type)?,
            6 => self.variant = reader.read_string(6, wire_type)?,
            7 => self.server_authoritative = reader.read_bool(7, wire_type)?,
            8 => {
                let sub = self
                    .capabilities
                    .get_or_insert_with(GrokBotUserComputerCapabilities::default);
                reader.merge_message(8, wire_type, sub)?;
            }
            9 => self.kind = reader.read_string(9, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.WatchGrokBotUserComputerRequestsRequest` (`1: machine_id`, `2: credential`, `3: hello`, `4: presence_token`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WatchGrokBotUserComputerRequestsRequest {
    pub machine_id: String,
    pub credential: String,
    pub hello: Option<GrokBotUserComputerHello>,
    pub presence_token: String,
}

impl ProtoMessage for WatchGrokBotUserComputerRequestsRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.machine_id);
        writer.write_string(2, &self.credential);
        writer.write_opt_message(3, self.hello.as_ref());
        writer.write_string(4, &self.presence_token);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.machine_id = reader.read_string(1, wire_type)?,
            2 => self.credential = reader.read_string(2, wire_type)?,
            3 => {
                let sub = self
                    .hello
                    .get_or_insert_with(GrokBotUserComputerHello::default);
                reader.merge_message(3, wire_type, sub)?;
            }
            4 => self.presence_token = reader.read_string(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.WatchGrokBotUserComputerConnected` (`1: pending_request_count`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatchGrokBotUserComputerConnected {
    pub pending_request_count: u32,
}

impl ProtoMessage for WatchGrokBotUserComputerConnected {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_u32(1, self.pending_request_count);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.pending_request_count = reader.read_u32(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.WatchGrokBotUserComputerNotify` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatchGrokBotUserComputerNotify;

impl ProtoMessage for WatchGrokBotUserComputerNotify {
    fn encode_fields(&self, _writer: &mut ProtoWriter) {}

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        reader.skip_field(field_number, wire_type)
    }
}

/// `aiserver.v1.WatchGrokBotUserComputerHeartbeat` (`1: pending_request_count`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatchGrokBotUserComputerHeartbeat {
    pub pending_request_count: u32,
}

impl ProtoMessage for WatchGrokBotUserComputerHeartbeat {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_u32(1, self.pending_request_count);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.pending_request_count = reader.read_u32(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `oneof event` inside `WatchGrokBotUserComputerRequestsEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchGrokBotUserComputerEventPayload {
    Connected(WatchGrokBotUserComputerConnected),
    Notify(WatchGrokBotUserComputerNotify),
    Heartbeat(WatchGrokBotUserComputerHeartbeat),
}

/// `aiserver.v1.WatchGrokBotUserComputerRequestsEvent` (`1: connected`, `2: notify`, `3: heartbeat`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WatchGrokBotUserComputerRequestsEvent {
    pub event: Option<WatchGrokBotUserComputerEventPayload>,
}

impl ProtoMessage for WatchGrokBotUserComputerRequestsEvent {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        match &self.event {
            Some(WatchGrokBotUserComputerEventPayload::Connected(v)) => writer.write_message(1, v),
            Some(WatchGrokBotUserComputerEventPayload::Notify(v)) => writer.write_message(2, v),
            Some(WatchGrokBotUserComputerEventPayload::Heartbeat(v)) => writer.write_message(3, v),
            None => {}
        }
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => {
                self.event = Some(WatchGrokBotUserComputerEventPayload::Connected(
                    reader.read_message(1, wire_type)?,
                ));
            }
            2 => {
                self.event = Some(WatchGrokBotUserComputerEventPayload::Notify(
                    reader.read_message(2, wire_type)?,
                ));
            }
            3 => {
                self.event = Some(WatchGrokBotUserComputerEventPayload::Heartbeat(
                    reader.read_message(3, wire_type)?,
                ));
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.PollGrokBotUserComputerRequestsRequest` (`1: machine_id`, `2: credential`, `3: repeated ack_ids`, `4: limit`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PollGrokBotUserComputerRequestsRequest {
    pub machine_id: String,
    pub credential: String,
    pub ack_ids: Vec<String>,
    pub limit: u32,
}

impl ProtoMessage for PollGrokBotUserComputerRequestsRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.machine_id);
        writer.write_string(2, &self.credential);
        writer.write_repeated_string(3, &self.ack_ids);
        writer.write_u32(4, self.limit);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.machine_id = reader.read_string(1, wire_type)?,
            2 => self.credential = reader.read_string(2, wire_type)?,
            3 => self.ack_ids.push(reader.read_string(3, wire_type)?),
            4 => self.limit = reader.read_u32(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerExec` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerExec {
    pub server_message_json: String,
    pub approval_id: Option<String>,
    pub authorized_by_standing: bool,
    pub authorized_by_approval: bool,
}

impl ProtoMessage for GrokBotUserComputerExec {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.server_message_json);
        writer.write_opt_string(2, self.approval_id.as_deref());
        writer.write_bool(3, self.authorized_by_standing);
        writer.write_bool(4, self.authorized_by_approval);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.server_message_json = reader.read_string(1, wire_type)?,
            2 => self.approval_id = Some(reader.read_string(2, wire_type)?),
            3 => self.authorized_by_standing = reader.read_bool(3, wire_type)?,
            4 => self.authorized_by_approval = reader.read_bool(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerUpload` (tags `1..=5`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerUpload {
    pub path: String,
    pub approval_id: Option<String>,
    pub data: Bytes,
    pub authorized_by_standing: bool,
    pub authorized_by_approval: bool,
}

impl ProtoMessage for GrokBotUserComputerUpload {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.path);
        writer.write_opt_string(2, self.approval_id.as_deref());
        writer.write_bytes(3, &self.data);
        writer.write_bool(4, self.authorized_by_standing);
        writer.write_bool(5, self.authorized_by_approval);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.path = reader.read_string(1, wire_type)?,
            2 => self.approval_id = Some(reader.read_string(2, wire_type)?),
            3 => self.data = reader.read_bytes(3, wire_type)?,
            4 => self.authorized_by_standing = reader.read_bool(4, wire_type)?,
            5 => self.authorized_by_approval = reader.read_bool(5, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerDownload` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerDownload {
    pub path: String,
    pub approval_id: Option<String>,
    pub authorized_by_standing: bool,
    pub authorized_by_approval: bool,
}

impl ProtoMessage for GrokBotUserComputerDownload {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.path);
        writer.write_opt_string(2, self.approval_id.as_deref());
        writer.write_bool(3, self.authorized_by_standing);
        writer.write_bool(4, self.authorized_by_approval);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.path = reader.read_string(1, wire_type)?,
            2 => self.approval_id = Some(reader.read_string(2, wire_type)?),
            3 => self.authorized_by_standing = reader.read_bool(3, wire_type)?,
            4 => self.authorized_by_approval = reader.read_bool(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerRetireApproval` (`1: approval_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerRetireApproval {
    pub approval_id: String,
}

impl ProtoMessage for GrokBotUserComputerRetireApproval {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.approval_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.approval_id = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerCancel` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerCancel;

impl ProtoMessage for GrokBotUserComputerCancel {
    fn encode_fields(&self, _writer: &mut ProtoWriter) {}

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        reader.skip_field(field_number, wire_type)
    }
}

/// `aiserver.v1.GrokBotUserComputerMessagesOp` (tags `1..=5`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerMessagesOp {
    pub op_json: String,
    pub approval_id: Option<String>,
    pub send_key: Option<String>,
    pub draft_card: Option<bool>,
    pub authorized_by_approval: bool,
}

impl ProtoMessage for GrokBotUserComputerMessagesOp {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.op_json);
        writer.write_opt_string(2, self.approval_id.as_deref());
        writer.write_opt_string(3, self.send_key.as_deref());
        writer.write_opt_bool(4, self.draft_card);
        writer.write_bool(5, self.authorized_by_approval);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.op_json = reader.read_string(1, wire_type)?,
            2 => self.approval_id = Some(reader.read_string(2, wire_type)?),
            3 => self.send_key = Some(reader.read_string(3, wire_type)?),
            4 => self.draft_card = Some(reader.read_bool(4, wire_type)?),
            5 => self.authorized_by_approval = reader.read_bool(5, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerImageUpload` (`1: url`, `2: map<string, string> headers`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerImageUpload {
    pub url: String,
    pub headers: BTreeMap<String, String>,
}

impl ProtoMessage for GrokBotUserComputerImageUpload {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.url);
        writer.write_string_map(2, &self.headers);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.url = reader.read_string(1, wire_type)?,
            2 => reader.read_string_map_entry(2, wire_type, &mut self.headers)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerLocalToolCall` (tags `1..=5`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerLocalToolCall {
    pub tool_id: String,
    pub input_json: String,
    pub approval_id: Option<String>,
    pub conversation_id: String,
    pub image_uploads: Vec<GrokBotUserComputerImageUpload>,
}

impl ProtoMessage for GrokBotUserComputerLocalToolCall {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.tool_id);
        writer.write_string(2, &self.input_json);
        writer.write_opt_string(3, self.approval_id.as_deref());
        writer.write_string(4, &self.conversation_id);
        writer.write_repeated_message(5, &self.image_uploads);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.tool_id = reader.read_string(1, wire_type)?,
            2 => self.input_json = reader.read_string(2, wire_type)?,
            3 => self.approval_id = Some(reader.read_string(3, wire_type)?),
            4 => self.conversation_id = reader.read_string(4, wire_type)?,
            5 => self.image_uploads.push(reader.read_message(5, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerDiscoverAiTool` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerDiscoverAiTool {
    pub source: String,
    pub approval_id: Option<String>,
    pub authorized_by_standing: bool,
    pub authorized_by_approval: bool,
}

impl ProtoMessage for GrokBotUserComputerDiscoverAiTool {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.source);
        writer.write_opt_string(2, self.approval_id.as_deref());
        writer.write_bool(3, self.authorized_by_standing);
        writer.write_bool(4, self.authorized_by_approval);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.source = reader.read_string(1, wire_type)?,
            2 => self.approval_id = Some(reader.read_string(2, wire_type)?),
            3 => self.authorized_by_standing = reader.read_bool(3, wire_type)?,
            4 => self.authorized_by_approval = reader.read_bool(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerPutFileToUrl` (tags `1..=6`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerPutFileToUrl {
    pub path: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub approval_id: Option<String>,
    pub authorized_by_standing: bool,
    pub authorized_by_approval: bool,
}

impl ProtoMessage for GrokBotUserComputerPutFileToUrl {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.path);
        writer.write_string(2, &self.url);
        writer.write_string_map(3, &self.headers);
        writer.write_opt_string(4, self.approval_id.as_deref());
        writer.write_bool(5, self.authorized_by_standing);
        writer.write_bool(6, self.authorized_by_approval);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.path = reader.read_string(1, wire_type)?,
            2 => self.url = reader.read_string(2, wire_type)?,
            3 => reader.read_string_map_entry(3, wire_type, &mut self.headers)?,
            4 => self.approval_id = Some(reader.read_string(4, wire_type)?),
            5 => self.authorized_by_standing = reader.read_bool(5, wire_type)?,
            6 => self.authorized_by_approval = reader.read_bool(6, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerGetFileFromUrl` (tags `1..=7`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerGetFileFromUrl {
    pub path: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub approval_id: Option<String>,
    pub authorized_by_standing: bool,
    pub authorized_by_approval: bool,
}

impl ProtoMessage for GrokBotUserComputerGetFileFromUrl {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.path);
        writer.write_string(2, &self.url);
        writer.write_string(3, &self.sha256);
        writer.write_u64(4, self.size_bytes);
        writer.write_opt_string(5, self.approval_id.as_deref());
        writer.write_bool(6, self.authorized_by_standing);
        writer.write_bool(7, self.authorized_by_approval);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.path = reader.read_string(1, wire_type)?,
            2 => self.url = reader.read_string(2, wire_type)?,
            3 => self.sha256 = reader.read_string(3, wire_type)?,
            4 => self.size_bytes = reader.read_u64(4, wire_type)?,
            5 => self.approval_id = Some(reader.read_string(5, wire_type)?),
            6 => self.authorized_by_standing = reader.read_bool(6, wire_type)?,
            7 => self.authorized_by_approval = reader.read_bool(7, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerDesktopMcpOp` (`1: op_json`, `2: optional approval_id`,
/// `3: authorized_by_standing`, `4: authorized_by_approval`; tag `15` on `GrokBotUserComputerRequestFrame`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerDesktopMcpOp {
    pub op_json: String,
    pub approval_id: Option<String>,
    pub authorized_by_standing: bool,
    pub authorized_by_approval: bool,
}

impl GrokBotUserComputerDesktopMcpOp {
    pub fn decode_op(&self) -> Result<DesktopMcpOp, DesktopMcpWireError> {
        parse_desktop_mcp_op(&self.op_json)
    }
}

impl ProtoMessage for GrokBotUserComputerDesktopMcpOp {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.op_json);
        writer.write_opt_string(2, self.approval_id.as_deref());
        writer.write_bool(3, self.authorized_by_standing);
        writer.write_bool(4, self.authorized_by_approval);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.op_json = reader.read_string(1, wire_type)?,
            2 => self.approval_id = Some(reader.read_string(2, wire_type)?),
            3 => self.authorized_by_standing = reader.read_bool(3, wire_type)?,
            4 => self.authorized_by_approval = reader.read_bool(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `oneof frame` inside `GrokBotUserComputerRequestFrame` (exact tags `2,3,4,5,6,7,9,12,13,14,15` from `proto.cjs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrokBotUserComputerRequestPayload {
    Exec(GrokBotUserComputerExec),
    Upload(GrokBotUserComputerUpload),
    Download(GrokBotUserComputerDownload),
    RetireApproval(GrokBotUserComputerRetireApproval),
    Cancel(GrokBotUserComputerCancel),
    MessagesOp(GrokBotUserComputerMessagesOp),
    LocalTool(GrokBotUserComputerLocalToolCall),
    DiscoverAiTool(GrokBotUserComputerDiscoverAiTool),
    PutFileToUrl(GrokBotUserComputerPutFileToUrl),
    GetFileFromUrl(GrokBotUserComputerGetFileFromUrl),
    DesktopMcpOp(GrokBotUserComputerDesktopMcpOp),
}

/// `aiserver.v1.GrokBotUserComputerRequestFrame` (`1: request_id`, `oneof frame`: `2..=15`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerRequestFrame {
    pub request_id: String,
    pub frame: Option<GrokBotUserComputerRequestPayload>,
}

impl ProtoMessage for GrokBotUserComputerRequestFrame {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.request_id);
        match &self.frame {
            Some(GrokBotUserComputerRequestPayload::Exec(v)) => writer.write_message(2, v),
            Some(GrokBotUserComputerRequestPayload::Upload(v)) => writer.write_message(3, v),
            Some(GrokBotUserComputerRequestPayload::Download(v)) => writer.write_message(4, v),
            Some(GrokBotUserComputerRequestPayload::RetireApproval(v)) => {
                writer.write_message(5, v);
            }
            Some(GrokBotUserComputerRequestPayload::Cancel(v)) => writer.write_message(6, v),
            Some(GrokBotUserComputerRequestPayload::MessagesOp(v)) => writer.write_message(7, v),
            Some(GrokBotUserComputerRequestPayload::LocalTool(v)) => writer.write_message(9, v),
            Some(GrokBotUserComputerRequestPayload::DiscoverAiTool(v)) => {
                writer.write_message(12, v);
            }
            Some(GrokBotUserComputerRequestPayload::PutFileToUrl(v)) => {
                writer.write_message(13, v);
            }
            Some(GrokBotUserComputerRequestPayload::GetFileFromUrl(v)) => {
                writer.write_message(14, v);
            }
            Some(GrokBotUserComputerRequestPayload::DesktopMcpOp(v)) => {
                writer.write_message(15, v);
            }
            None => {}
        }
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.request_id = reader.read_string(1, wire_type)?,
            2 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::Exec(
                    reader.read_message(2, wire_type)?,
                ));
            }
            3 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::Upload(
                    reader.read_message(3, wire_type)?,
                ));
            }
            4 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::Download(
                    reader.read_message(4, wire_type)?,
                ));
            }
            5 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::RetireApproval(
                    reader.read_message(5, wire_type)?,
                ));
            }
            6 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::Cancel(
                    reader.read_message(6, wire_type)?,
                ));
            }
            7 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::MessagesOp(
                    reader.read_message(7, wire_type)?,
                ));
            }
            9 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::LocalTool(
                    reader.read_message(9, wire_type)?,
                ));
            }
            12 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::DiscoverAiTool(
                    reader.read_message(12, wire_type)?,
                ));
            }
            13 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::PutFileToUrl(
                    reader.read_message(13, wire_type)?,
                ));
            }
            14 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::GetFileFromUrl(
                    reader.read_message(14, wire_type)?,
                ));
            }
            15 => {
                self.frame = Some(GrokBotUserComputerRequestPayload::DesktopMcpOp(
                    reader.read_message(15, wire_type)?,
                ));
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerQueuedRequest` (`1: id`, `2: frame`, `3: enqueued_at_ms`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerQueuedRequest {
    pub id: String,
    pub frame: Option<GrokBotUserComputerRequestFrame>,
    pub enqueued_at_ms: i64,
}

impl ProtoMessage for GrokBotUserComputerQueuedRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.id);
        writer.write_opt_message(2, self.frame.as_ref());
        writer.write_i64(3, self.enqueued_at_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.id = reader.read_string(1, wire_type)?,
            2 => {
                let sub = self
                    .frame
                    .get_or_insert_with(GrokBotUserComputerRequestFrame::default);
                reader.merge_message(2, wire_type, sub)?;
            }
            3 => self.enqueued_at_ms = reader.read_i64(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.PollGrokBotUserComputerRequestsResponse` (`1: repeated requests`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PollGrokBotUserComputerRequestsResponse {
    pub requests: Vec<GrokBotUserComputerQueuedRequest>,
}

impl ProtoMessage for PollGrokBotUserComputerRequestsResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_message(1, &self.requests);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.requests.push(reader.read_message(1, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ---- Response frame submessages (`SubmitGrokBotUserComputerResponses`) ----

/// `aiserver.v1.GrokBotUserComputerClientMessage` (`1: message_json`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerClientMessage {
    pub message_json: String,
}

impl ProtoMessage for GrokBotUserComputerClientMessage {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.message_json);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.message_json = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerControlMessage` (`1: message_json`, `2: optional cwd_state`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerControlMessage {
    pub message_json: String,
    pub cwd_state: Option<String>,
}

impl ProtoMessage for GrokBotUserComputerControlMessage {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.message_json);
        writer.write_opt_string(2, self.cwd_state.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.message_json = reader.read_string(1, wire_type)?,
            2 => self.cwd_state = Some(reader.read_string(2, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerFile` (`1: bytes data`, `2: uint32 seq`, `3: bool last`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerFile {
    pub data: Bytes,
    pub seq: u32,
    pub last: bool,
}

impl ProtoMessage for GrokBotUserComputerFile {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bytes(1, &self.data);
        writer.write_u32(2, self.seq);
        writer.write_bool(3, self.last);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.data = reader.read_bytes(1, wire_type)?,
            2 => self.seq = reader.read_u32(2, wire_type)?,
            3 => self.last = reader.read_bool(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerFileError` (`1: error`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerFileError {
    pub error: String,
}

impl ProtoMessage for GrokBotUserComputerFileError {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.error);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.error = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerMessagesError` (`1: error`, `2: optional error_code`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerMessagesError {
    pub error: String,
    pub error_code: Option<String>,
}

impl ProtoMessage for GrokBotUserComputerMessagesError {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.error);
        writer.write_opt_string(2, self.error_code.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.error = reader.read_string(1, wire_type)?,
            2 => self.error_code = Some(reader.read_string(2, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerMessagesConsentResult` (`1: verdict`, `2: optional reason`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerMessagesConsentResult {
    pub verdict: GrokBotUserComputerMessagesConsentVerdict,
    pub reason: Option<String>,
}

impl ProtoMessage for GrokBotUserComputerMessagesConsentResult {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.verdict);
        writer.write_opt_string(2, self.reason.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.verdict = reader.read_enum(1, wire_type)?,
            2 => self.reason = Some(reader.read_string(2, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerLocalToolResult` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerLocalToolResult {
    pub status: String,
    pub output_json: String,
    pub error: String,
    pub reason_code: String,
}

impl ProtoMessage for GrokBotUserComputerLocalToolResult {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.status);
        writer.write_string(2, &self.output_json);
        writer.write_string(3, &self.error);
        writer.write_string(4, &self.reason_code);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.status = reader.read_string(1, wire_type)?,
            2 => self.output_json = reader.read_string(2, wire_type)?,
            3 => self.error = reader.read_string(3, wire_type)?,
            4 => self.reason_code = reader.read_string(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUserComputerDesktopMcpResult` (`1: result_json`; tag `14` on `GrokBotUserComputerResponseFrame`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerDesktopMcpResult {
    pub result_json: String,
}

impl GrokBotUserComputerDesktopMcpResult {
    pub fn from_result(result: &DesktopMcpResult) -> Result<Self, DesktopMcpWireError> {
        Ok(Self {
            result_json: encode_desktop_mcp_result(result)?,
        })
    }
}

impl ProtoMessage for GrokBotUserComputerDesktopMcpResult {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.result_json);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.result_json = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `oneof frame` inside `GrokBotUserComputerResponseFrame` (exact tags `2..=14` from `proto.cjs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrokBotUserComputerResponsePayload {
    Client(GrokBotUserComputerClientMessage),
    Control(GrokBotUserComputerControlMessage),
    File(GrokBotUserComputerFile),
    FileError(GrokBotUserComputerFileError),
    MessagesResultRaw(Bytes),
    MessagesError(GrokBotUserComputerMessagesError),
    MessagesConsentResult(GrokBotUserComputerMessagesConsentResult),
    MessagesAcceptedRaw(Bytes),
    LocalToolAcceptedRaw(Bytes),
    LocalToolResult(GrokBotUserComputerLocalToolResult),
    LocalToolPermissionPendingRaw(Bytes),
    UrlTransferRaw(Bytes),
    DesktopMcpResult(GrokBotUserComputerDesktopMcpResult),
}

/// `aiserver.v1.GrokBotUserComputerResponseFrame` (`1: request_id`, `oneof frame`: `2..=14`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUserComputerResponseFrame {
    pub request_id: String,
    pub frame: Option<GrokBotUserComputerResponsePayload>,
}

impl GrokBotUserComputerResponseFrame {
    /// Builds a `desktop_mcp_result` (tag `14`) response frame for `request_id`.
    pub fn desktop_mcp(
        request_id: impl Into<String>,
        result: &DesktopMcpResult,
    ) -> Result<Self, DesktopMcpWireError> {
        Ok(Self {
            request_id: request_id.into(),
            frame: Some(GrokBotUserComputerResponsePayload::DesktopMcpResult(
                GrokBotUserComputerDesktopMcpResult::from_result(result)?,
            )),
        })
    }
}

impl ProtoMessage for GrokBotUserComputerResponseFrame {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.request_id);
        match &self.frame {
            Some(GrokBotUserComputerResponsePayload::Client(v)) => writer.write_message(2, v),
            Some(GrokBotUserComputerResponsePayload::Control(v)) => writer.write_message(3, v),
            Some(GrokBotUserComputerResponsePayload::File(v)) => writer.write_message(4, v),
            Some(GrokBotUserComputerResponsePayload::FileError(v)) => writer.write_message(5, v),
            Some(GrokBotUserComputerResponsePayload::MessagesResultRaw(b)) => {
                writer.write_raw_bytes_field(6, b);
            }
            Some(GrokBotUserComputerResponsePayload::MessagesError(v)) => {
                writer.write_message(7, v);
            }
            Some(GrokBotUserComputerResponsePayload::MessagesConsentResult(v)) => {
                writer.write_message(8, v);
            }
            Some(GrokBotUserComputerResponsePayload::MessagesAcceptedRaw(b)) => {
                writer.write_raw_bytes_field(9, b);
            }
            Some(GrokBotUserComputerResponsePayload::LocalToolAcceptedRaw(b)) => {
                writer.write_raw_bytes_field(10, b);
            }
            Some(GrokBotUserComputerResponsePayload::LocalToolResult(v)) => {
                writer.write_message(11, v);
            }
            Some(GrokBotUserComputerResponsePayload::LocalToolPermissionPendingRaw(b)) => {
                writer.write_raw_bytes_field(12, b);
            }
            Some(GrokBotUserComputerResponsePayload::UrlTransferRaw(b)) => {
                writer.write_raw_bytes_field(13, b);
            }
            Some(GrokBotUserComputerResponsePayload::DesktopMcpResult(v)) => {
                writer.write_message(14, v);
            }
            None => {}
        }
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.request_id = reader.read_string(1, wire_type)?,
            2 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::Client(
                    reader.read_message(2, wire_type)?,
                ));
            }
            3 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::Control(
                    reader.read_message(3, wire_type)?,
                ));
            }
            4 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::File(
                    reader.read_message(4, wire_type)?,
                ));
            }
            5 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::FileError(
                    reader.read_message(5, wire_type)?,
                ));
            }
            6 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::MessagesResultRaw(
                    reader.read_bytes(6, wire_type)?,
                ));
            }
            7 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::MessagesError(
                    reader.read_message(7, wire_type)?,
                ));
            }
            8 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::MessagesConsentResult(
                    reader.read_message(8, wire_type)?,
                ));
            }
            9 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::MessagesAcceptedRaw(
                    reader.read_bytes(9, wire_type)?,
                ));
            }
            10 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::LocalToolAcceptedRaw(
                    reader.read_bytes(10, wire_type)?,
                ));
            }
            11 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::LocalToolResult(
                    reader.read_message(11, wire_type)?,
                ));
            }
            12 => {
                self.frame = Some(
                    GrokBotUserComputerResponsePayload::LocalToolPermissionPendingRaw(
                        reader.read_bytes(12, wire_type)?,
                    ),
                );
            }
            13 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::UrlTransferRaw(
                    reader.read_bytes(13, wire_type)?,
                ));
            }
            14 => {
                self.frame = Some(GrokBotUserComputerResponsePayload::DesktopMcpResult(
                    reader.read_message(14, wire_type)?,
                ));
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SubmitGrokBotUserComputerResponsesRequest` (`1: machine_id`, `2: credential`, `3: repeated frames`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubmitGrokBotUserComputerResponsesRequest {
    pub machine_id: String,
    pub credential: String,
    pub frames: Vec<GrokBotUserComputerResponseFrame>,
}

impl ProtoMessage for SubmitGrokBotUserComputerResponsesRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.machine_id);
        writer.write_string(2, &self.credential);
        writer.write_repeated_message(3, &self.frames);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.machine_id = reader.read_string(1, wire_type)?,
            2 => self.credential = reader.read_string(2, wire_type)?,
            3 => self.frames.push(reader.read_message(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SubmitGrokBotUserComputerResponsesResponse` (`1: accepted_count`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubmitGrokBotUserComputerResponsesResponse {
    pub accepted_count: u32,
}

impl ProtoMessage for SubmitGrokBotUserComputerResponsesResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_u32(1, self.accepted_count);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.accepted_count = reader.read_u32(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.WithdrawGrokBotUserComputerPresenceRequest` (`1: machine_id`, `2: credential`, `3: presence_token`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WithdrawGrokBotUserComputerPresenceRequest {
    pub machine_id: String,
    pub credential: String,
    pub presence_token: String,
}

impl ProtoMessage for WithdrawGrokBotUserComputerPresenceRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.machine_id);
        writer.write_string(2, &self.credential);
        writer.write_string(3, &self.presence_token);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.machine_id = reader.read_string(1, wire_type)?,
            2 => self.credential = reader.read_string(2, wire_type)?,
            3 => self.presence_token = reader.read_string(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.WithdrawGrokBotUserComputerPresenceResponse` (`1: withdrawn`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WithdrawGrokBotUserComputerPresenceResponse {
    pub withdrawn: bool,
}

impl ProtoMessage for WithdrawGrokBotUserComputerPresenceResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.withdrawn);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.withdrawn = reader.read_bool(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

impl_proto_inherent!(
    GrokBotTranscriptEntry,
    GrokBotTranscriptEntryDelete,
    ListGrokBotTranscriptEntriesRequest,
    GrokBotTranscriptUnreadAnchor,
    GrokBotPullRequestReviewTurn,
    ListGrokBotTranscriptEntriesResponse,
    GrokBotTranscriptCursor,
    WatchGrokBotTranscriptsRequest,
    GrokBotTranscriptWatchConnected,
    GrokBotTranscriptWatchRows,
    GrokBotTranscriptWatchCleared,
    GrokBotTranscriptWatchCursorTooOld,
    GrokBotTranscriptWatchHeartbeat,
    GrokBotAgentLiveActivity,
    GrokBotAgentAwaitingState,
    GrokBotTurnSettlement,
    GrokBotAgentLiveState,
    GrokBotTranscriptWatchAgentState,
    GrokBotComputerAction,
    GrokBotTranscriptWatchComputerActions,
    GrokBotTranscriptWatchAgentStateChanged,
    GrokBotTranscriptWatchTurnFailed,
    GrokBotTranscriptWatchRosterChanged,
    GrokBotBoxState,
    GrokBotTranscriptWatchBoxState,
    GrokBotTranscriptWatchReplyPreview,
    GrokBotTranscriptWatchFrame,
    IssueGrokBotUserComputerCredentialRequest,
    IssueGrokBotUserComputerCredentialResponse,
    GrokBotUserComputerLocalTool,
    GrokBotUserComputerCapabilities,
    GrokBotUserComputerHello,
    WatchGrokBotUserComputerRequestsRequest,
    WatchGrokBotUserComputerConnected,
    WatchGrokBotUserComputerNotify,
    WatchGrokBotUserComputerHeartbeat,
    WatchGrokBotUserComputerRequestsEvent,
    PollGrokBotUserComputerRequestsRequest,
    GrokBotUserComputerExec,
    GrokBotUserComputerUpload,
    GrokBotUserComputerDownload,
    GrokBotUserComputerRetireApproval,
    GrokBotUserComputerCancel,
    GrokBotUserComputerMessagesOp,
    GrokBotUserComputerImageUpload,
    GrokBotUserComputerLocalToolCall,
    GrokBotUserComputerDiscoverAiTool,
    GrokBotUserComputerPutFileToUrl,
    GrokBotUserComputerGetFileFromUrl,
    GrokBotUserComputerDesktopMcpOp,
    GrokBotUserComputerRequestFrame,
    GrokBotUserComputerQueuedRequest,
    PollGrokBotUserComputerRequestsResponse,
    GrokBotUserComputerClientMessage,
    GrokBotUserComputerControlMessage,
    GrokBotUserComputerFile,
    GrokBotUserComputerFileError,
    GrokBotUserComputerMessagesError,
    GrokBotUserComputerMessagesConsentResult,
    GrokBotUserComputerLocalToolResult,
    GrokBotUserComputerDesktopMcpResult,
    GrokBotUserComputerResponseFrame,
    SubmitGrokBotUserComputerResponsesRequest,
    SubmitGrokBotUserComputerResponsesResponse,
    WithdrawGrokBotUserComputerPresenceRequest,
    WithdrawGrokBotUserComputerPresenceResponse,
);
