//! `aiserver.v1.GrokBotService` agent lifecycle, preferences, user message dispatch,
//! attachment uploads, and sandbox store presigned read messages.

use std::collections::BTreeMap;

use bytes::Bytes;

use crate::wire::{ProtoDecodeError, ProtoMessage, ProtoReader, ProtoWriter, WireType};

use super::common::{ProtoTimestamp, impl_proto_inherent, proto_enum};

pub const RPC_GET_GROK_BOT_RUNTIME_CAPABILITIES: &str =
    "/aiserver.v1.GrokBotService/GetGrokBotRuntimeCapabilities";
pub const RPC_ENSURE_GROK_BOT_DEFAULT_MAIN_AGENT: &str =
    "/aiserver.v1.GrokBotService/EnsureGrokBotDefaultMainAgent";
pub const RPC_CREATE_GROK_BOT_AGENT: &str = "/aiserver.v1.GrokBotService/CreateGrokBotAgent";
pub const RPC_CREATE_GROK_BOT_TEMPORAL_AGENT: &str =
    "/aiserver.v1.GrokBotService/CreateGrokBotTemporalAgent";
pub const RPC_DELETE_GROK_BOT_AGENT: &str = "/aiserver.v1.GrokBotService/DeleteGrokBotAgent";
pub const RPC_SET_GROK_BOT_AGENT_PLUGINS: &str =
    "/aiserver.v1.GrokBotService/SetGrokBotAgentPlugins";
pub const RPC_ADD_GROK_BOT_AGENT_SKILL: &str = "/aiserver.v1.GrokBotService/AddGrokBotAgentSkill";
pub const RPC_LIST_GROK_BOT_AGENTS: &str = "/aiserver.v1.GrokBotService/ListGrokBotAgents";
pub const RPC_SET_GROK_BOT_AGENT_CLIENT_STATE: &str =
    "/aiserver.v1.GrokBotService/SetGrokBotAgentClientState";
pub const RPC_GET_GROK_BOT_AGENT_PREFERENCE: &str =
    "/aiserver.v1.GrokBotService/GetGrokBotAgentPreference";
pub const RPC_SET_GROK_BOT_AGENT_PREFERENCE: &str =
    "/aiserver.v1.GrokBotService/SetGrokBotAgentPreference";
pub const RPC_START_FRESH_GROK_BOT_CONVERSATION: &str =
    "/aiserver.v1.GrokBotService/StartFreshGrokBotConversation";
pub const RPC_INTERRUPT_GROK_BOT_AGENT_RUN: &str =
    "/aiserver.v1.GrokBotService/InterruptGrokBotAgentRun";
pub const RPC_SEND_GROK_BOT_USER_MESSAGE: &str =
    "/aiserver.v1.GrokBotService/SendGrokBotUserMessage";
pub const RPC_GET_GROK_BOT_SEND_STATUS: &str = "/aiserver.v1.GrokBotService/GetGrokBotSendStatus";
pub const RPC_PRESIGN_SAND_BOX_STORE_READS: &str =
    "/aiserver.v1.GrokBotService/PresignSandBoxStoreReads";
pub const RPC_BEGIN_GROK_BOT_ATTACHMENT_UPLOAD: &str =
    "/aiserver.v1.GrokBotService/BeginGrokBotAttachmentUpload";
pub const RPC_PRESIGN_GROK_BOT_ATTACHMENT_UPLOAD_PARTS: &str =
    "/aiserver.v1.GrokBotService/PresignGrokBotAttachmentUploadParts";
pub const RPC_COMPLETE_GROK_BOT_ATTACHMENT_UPLOAD: &str =
    "/aiserver.v1.GrokBotService/CompleteGrokBotAttachmentUpload";
pub const RPC_ABORT_GROK_BOT_ATTACHMENT_UPLOAD: &str =
    "/aiserver.v1.GrokBotService/AbortGrokBotAttachmentUpload";
pub const RPC_UPLOAD_GROK_BOT_AGENT_ATTACHMENT_CHUNK: &str =
    "/aiserver.v1.GrokBotService/UploadGrokBotAgentAttachmentChunk";

proto_enum! {
    /// `aiserver.v1.EnsureGrokBotDefaultMainAgentResponse.Outcome`.
    pub enum EnsureGrokBotDefaultMainAgentOutcome {
        #[default]
        Unspecified = 0,
        Created = 1,
        Present = 2,
        HasMainAgent = 3,
        Tombstoned = 4,
        PinnedFull = 5,
        Busy = 6,
        Unavailable = 7,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAgentHarnessKind` (`BOX = 1`, `TEMPORAL = 2`).
    pub enum GrokBotAgentHarnessKind {
        #[default]
        Unspecified = 0,
        Box = 1,
        Temporal = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAgentCreateIntent`.
    pub enum GrokBotAgentCreateIntent {
        #[default]
        Unspecified = 0,
        Fresh = 1,
        RegisterExistingLocal = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAgentCreateCaller`.
    pub enum GrokBotAgentCreateCaller {
        #[default]
        Unspecified = 0,
        RoomMembers = 1,
        EnsureServerBacked = 2,
        Mint = 3,
        Backfill = 4,
        ProductCreate = 5,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAgentVisibility`.
    pub enum GrokBotAgentVisibility {
        #[default]
        Unspecified = 0,
        Owner = 1,
        Team = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAgentKind`.
    pub enum GrokBotAgentKind {
        #[default]
        Unspecified = 0,
        Agent = 1,
        Room = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAgentViewerAccess`.
    pub enum GrokBotAgentViewerAccess {
        #[default]
        Unspecified = 0,
        Direct = 1,
        Group = 2,
        Team = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAgentViewerAction`.
    pub enum GrokBotAgentViewerAction {
        #[default]
        Unspecified = 0,
        ShareInPlace = 1,
        ManageCredentials = 2,
        ListXCalls = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAgentPreferenceLayer`.
    pub enum GrokBotAgentPreferenceLayer {
        #[default]
        Unspecified = 0,
        Main = 1,
        Executors = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotClientSurface`.
    pub enum GrokBotClientSurface {
        #[default]
        Unspecified = 0,
        Desktop = 1,
        Mobile = 2,
        Glass = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotUserMessageInitiator`.
    pub enum GrokBotUserMessageInitiator {
        #[default]
        Unspecified = 0,
        User = 1,
        TemplateImport = 2,
        TemplateShare = 3,
        CardAction = 4,
        PluginSetup = 5,
        TeachRecording = 6,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotSendSource`.
    pub enum GrokBotSendSource {
        #[default]
        Unspecified = 0,
        Chat = 1,
        Push = 2,
        AppIntent = 3,
        ActionButtonDictation = 4,
        XTimelineCard = 5,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotSendPage`.
    pub enum GrokBotSendPage {
        #[default]
        Unspecified = 0,
        Tasks = 1,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotShoppingAsk`.
    pub enum GrokBotShoppingAsk {
        #[default]
        Unspecified = 0,
        Restock = 1,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotShoppingOrigin`.
    pub enum GrokBotShoppingOrigin {
        #[default]
        Unspecified = 0,
        Main = 1,
        Similar = 2,
        Pairs = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotTemporalHarnessMode`.
    pub enum GrokBotTemporalHarnessMode {
        #[default]
        Unspecified = 0,
        Off = 1,
        Shadow = 2,
        Live = 3,
        Box = 4,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotUserMessageDelivery`.
    pub enum GrokBotUserMessageDelivery {
        #[default]
        Unspecified = 0,
        AcceptedBox = 1,
        AcceptedTemporal = 2,
        Duplicate = 3,
        Refused = 4,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotSendStatus`.
    pub enum GrokBotSendStatus {
        #[default]
        Unspecified = 0,
        NotFound = 1,
        Accepted = 2,
        Rejected = 3,
        Pending = 4,
        UnknownDurability = 5,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAttachmentUploadMode`.
    pub enum GrokBotAttachmentUploadMode {
        #[default]
        Unspecified = 0,
        UseBox = 1,
        SinglePut = 2,
        Multipart = 3,
        Refused = 4,
        ServerWrite = 5,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotAttachmentUploadRefusal`.
    pub enum GrokBotAttachmentUploadRefusal {
        #[default]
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
}

// ============================================================================
// Runtime capabilities & Default Main Agent
// ============================================================================

/// `aiserver.v1.GetGrokBotRuntimeCapabilitiesRequest` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetGrokBotRuntimeCapabilitiesRequest;

impl ProtoMessage for GetGrokBotRuntimeCapabilitiesRequest {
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

/// `aiserver.v1.GrokBotRuntimeCapabilities` (tags `1..=7`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrokBotRuntimeCapabilities {
    pub durable_identity_enabled: bool,
    pub durable_identity_writes_enabled: bool,
    pub temporal_creation_enabled: bool,
    pub agent_messaging_enabled: bool,
    pub server_rooms_enabled: bool,
    pub helper_and_dev_creation_enabled: bool,
    pub room_member_registration_enabled: bool,
}

impl ProtoMessage for GrokBotRuntimeCapabilities {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.durable_identity_enabled);
        writer.write_bool(2, self.durable_identity_writes_enabled);
        writer.write_bool(3, self.temporal_creation_enabled);
        writer.write_bool(4, self.agent_messaging_enabled);
        writer.write_bool(5, self.server_rooms_enabled);
        writer.write_bool(6, self.helper_and_dev_creation_enabled);
        writer.write_bool(7, self.room_member_registration_enabled);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.durable_identity_enabled = reader.read_bool(1, wire_type)?,
            2 => self.durable_identity_writes_enabled = reader.read_bool(2, wire_type)?,
            3 => self.temporal_creation_enabled = reader.read_bool(3, wire_type)?,
            4 => self.agent_messaging_enabled = reader.read_bool(4, wire_type)?,
            5 => self.server_rooms_enabled = reader.read_bool(5, wire_type)?,
            6 => self.helper_and_dev_creation_enabled = reader.read_bool(6, wire_type)?,
            7 => self.room_member_registration_enabled = reader.read_bool(7, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetGrokBotRuntimeCapabilitiesResponse` (`1: capabilities`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetGrokBotRuntimeCapabilitiesResponse {
    pub capabilities: Option<GrokBotRuntimeCapabilities>,
}

impl ProtoMessage for GetGrokBotRuntimeCapabilitiesResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_message(1, self.capabilities.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => {
                let sub = self
                    .capabilities
                    .get_or_insert_with(GrokBotRuntimeCapabilities::default);
                reader.merge_message(1, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.EnsureGrokBotDefaultMainAgentRequest` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EnsureGrokBotDefaultMainAgentRequest;

impl ProtoMessage for EnsureGrokBotDefaultMainAgentRequest {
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

/// `aiserver.v1.EnsureGrokBotDefaultMainAgentResponse` (`1: agent_id`, `2: outcome`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EnsureGrokBotDefaultMainAgentResponse {
    pub agent_id: String,
    pub outcome: EnsureGrokBotDefaultMainAgentOutcome,
}

impl ProtoMessage for EnsureGrokBotDefaultMainAgentResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_enum(2, self.outcome);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.outcome = reader.read_enum(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ============================================================================
// CreateGrokBotAgent / CreateGrokBotTemporalAgent & ListGrokBotAgents
// ============================================================================

/// `aiserver.v1.CreateGrokBotAgentRequest` (used by both `CreateGrokBotAgent` and
/// `CreateGrokBotTemporalAgent`; exact tags `1..=21` from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreateGrokBotAgentRequest {
    pub legacy_agent_id: String,
    pub name: String,
    pub description: String,
    pub title: String,
    pub avatar_shape: String,
    pub avatar_color: String,
    pub avatar_data_url: Option<String>,
    pub agent_id: String,
    pub harness: GrokBotAgentHarnessKind,
    pub kickstart_requested: Option<bool>,
    pub introduction_suppressed: Option<bool>,
    pub purpose: Option<String>,
    pub origin: Option<String>,
    pub language: Option<String>,
    pub create_intent: GrokBotAgentCreateIntent,
    pub create_caller: GrokBotAgentCreateCaller,
    pub created_automatically: Option<bool>,
    pub visibility: Option<GrokBotAgentVisibility>,
    pub team_id: Option<i32>,
    pub bot_builder_requested: Option<bool>,
    pub teammate_builder_requested: Option<bool>,
}

impl ProtoMessage for CreateGrokBotAgentRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.legacy_agent_id);
        writer.write_string(2, &self.name);
        writer.write_string(3, &self.description);
        writer.write_string(4, &self.title);
        writer.write_string(5, &self.avatar_shape);
        writer.write_string(6, &self.avatar_color);
        writer.write_opt_string(7, self.avatar_data_url.as_deref());
        writer.write_string(8, &self.agent_id);
        writer.write_enum(9, self.harness);
        writer.write_opt_bool(10, self.kickstart_requested);
        writer.write_opt_bool(11, self.introduction_suppressed);
        writer.write_opt_string(12, self.purpose.as_deref());
        writer.write_opt_string(13, self.origin.as_deref());
        writer.write_opt_string(14, self.language.as_deref());
        writer.write_enum(15, self.create_intent);
        writer.write_enum(16, self.create_caller);
        writer.write_opt_bool(17, self.created_automatically);
        writer.write_opt_enum(18, self.visibility);
        writer.write_opt_i32(19, self.team_id);
        writer.write_opt_bool(20, self.bot_builder_requested);
        writer.write_opt_bool(21, self.teammate_builder_requested);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.legacy_agent_id = reader.read_string(1, wire_type)?,
            2 => self.name = reader.read_string(2, wire_type)?,
            3 => self.description = reader.read_string(3, wire_type)?,
            4 => self.title = reader.read_string(4, wire_type)?,
            5 => self.avatar_shape = reader.read_string(5, wire_type)?,
            6 => self.avatar_color = reader.read_string(6, wire_type)?,
            7 => self.avatar_data_url = Some(reader.read_string(7, wire_type)?),
            8 => self.agent_id = reader.read_string(8, wire_type)?,
            9 => self.harness = reader.read_enum(9, wire_type)?,
            10 => self.kickstart_requested = Some(reader.read_bool(10, wire_type)?),
            11 => self.introduction_suppressed = Some(reader.read_bool(11, wire_type)?),
            12 => self.purpose = Some(reader.read_string(12, wire_type)?),
            13 => self.origin = Some(reader.read_string(13, wire_type)?),
            14 => self.language = Some(reader.read_string(14, wire_type)?),
            15 => self.create_intent = reader.read_enum(15, wire_type)?,
            16 => self.create_caller = reader.read_enum(16, wire_type)?,
            17 => self.created_automatically = Some(reader.read_bool(17, wire_type)?),
            18 => self.visibility = Some(reader.read_enum(18, wire_type)?),
            19 => self.team_id = Some(reader.read_i32(19, wire_type)?),
            20 => self.bot_builder_requested = Some(reader.read_bool(20, wire_type)?),
            21 => self.teammate_builder_requested = Some(reader.read_bool(21, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAgent` (exact tags from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GrokBotAgent {
    pub id: String,
    pub legacy_agent_id: String,
    pub name: String,
    pub description: String,
    pub title: String,
    pub avatar_shape: String,
    pub avatar_color: String,
    pub avatar_version: Option<String>,
    pub avatar_url: Option<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub agent_id: String,
    pub harness: String,
    pub role: String,
    pub visibility: Option<GrokBotAgentVisibility>,
    pub team_id: Option<i32>,
    pub viewer_is_owner: Option<bool>,
    pub viewer_session_id: String,
    pub kind: GrokBotAgentKind,
    pub member_agent_ids: Vec<String>,
    pub owner_display_name: Option<String>,
    pub published_at: Option<ProtoTimestamp>,
    pub team_default_for_viewer: bool,
    pub voice_id: Option<String>,
    pub voice_speed: Option<f32>,
    pub voice_language: Option<String>,
    pub viewer_can_manage: Option<bool>,
    pub drafting_disabled: Option<bool>,
    pub viewer_access: Option<GrokBotAgentViewerAccess>,
    pub access_grants_only: Option<bool>,
    pub viewer_allowed_actions: Vec<GrokBotAgentViewerAction>,
    pub access_owner_only: Option<bool>,
    pub shared_with_others: Option<bool>,
    pub public_description: Option<String>,
    pub purpose: Option<String>,
    pub origin: Option<String>,
    pub subtitle: Option<String>,
    pub caller_connectors_withheld: Option<bool>,
    pub name_managed_by_scim: Option<bool>,
    pub run_reads_on: Option<bool>,
    pub team_billed: Option<bool>,
}

impl ProtoMessage for GrokBotAgent {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.id);
        writer.write_string(2, &self.legacy_agent_id);
        writer.write_string(3, &self.name);
        writer.write_string(4, &self.description);
        writer.write_string(5, &self.title);
        writer.write_string(6, &self.avatar_shape);
        writer.write_string(7, &self.avatar_color);
        writer.write_opt_string(8, self.avatar_version.as_deref());
        writer.write_opt_string(9, self.avatar_url.as_deref());
        writer.write_i64(10, self.created_at_ms);
        writer.write_i64(11, self.updated_at_ms);
        writer.write_string(12, &self.agent_id);
        writer.write_string(13, &self.harness);
        writer.write_string(14, &self.role);
        writer.write_opt_enum(15, self.visibility);
        writer.write_opt_i32(16, self.team_id);
        writer.write_opt_bool(17, self.viewer_is_owner);
        writer.write_string(18, &self.viewer_session_id);
        writer.write_enum(19, self.kind);
        writer.write_repeated_string(20, &self.member_agent_ids);
        writer.write_opt_string(21, self.owner_display_name.as_deref());
        writer.write_opt_message(23, self.published_at.as_ref());
        writer.write_bool(24, self.team_default_for_viewer);
        writer.write_opt_string(25, self.voice_id.as_deref());
        writer.write_opt_f32(26, self.voice_speed);
        writer.write_opt_string(27, self.voice_language.as_deref());
        writer.write_opt_bool(28, self.viewer_can_manage);
        writer.write_opt_bool(29, self.drafting_disabled);
        writer.write_opt_enum(31, self.viewer_access);
        writer.write_opt_bool(32, self.access_grants_only);
        writer.write_packed_enum(33, &self.viewer_allowed_actions);
        writer.write_opt_bool(35, self.access_owner_only);
        writer.write_opt_bool(36, self.shared_with_others);
        writer.write_opt_string(38, self.public_description.as_deref());
        writer.write_opt_string(39, self.purpose.as_deref());
        writer.write_opt_string(40, self.origin.as_deref());
        writer.write_opt_string(43, self.subtitle.as_deref());
        writer.write_opt_bool(44, self.caller_connectors_withheld);
        writer.write_opt_bool(45, self.name_managed_by_scim);
        writer.write_opt_bool(46, self.run_reads_on);
        writer.write_opt_bool(47, self.team_billed);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.id = reader.read_string(1, wire_type)?,
            2 => self.legacy_agent_id = reader.read_string(2, wire_type)?,
            3 => self.name = reader.read_string(3, wire_type)?,
            4 => self.description = reader.read_string(4, wire_type)?,
            5 => self.title = reader.read_string(5, wire_type)?,
            6 => self.avatar_shape = reader.read_string(6, wire_type)?,
            7 => self.avatar_color = reader.read_string(7, wire_type)?,
            8 => self.avatar_version = Some(reader.read_string(8, wire_type)?),
            9 => self.avatar_url = Some(reader.read_string(9, wire_type)?),
            10 => self.created_at_ms = reader.read_i64(10, wire_type)?,
            11 => self.updated_at_ms = reader.read_i64(11, wire_type)?,
            12 => self.agent_id = reader.read_string(12, wire_type)?,
            13 => self.harness = reader.read_string(13, wire_type)?,
            14 => self.role = reader.read_string(14, wire_type)?,
            15 => self.visibility = Some(reader.read_enum(15, wire_type)?),
            16 => self.team_id = Some(reader.read_i32(16, wire_type)?),
            17 => self.viewer_is_owner = Some(reader.read_bool(17, wire_type)?),
            18 => self.viewer_session_id = reader.read_string(18, wire_type)?,
            19 => self.kind = reader.read_enum(19, wire_type)?,
            20 => self
                .member_agent_ids
                .push(reader.read_string(20, wire_type)?),
            21 => self.owner_display_name = Some(reader.read_string(21, wire_type)?),
            23 => {
                let sub = self
                    .published_at
                    .get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(23, wire_type, sub)?;
            }
            24 => self.team_default_for_viewer = reader.read_bool(24, wire_type)?,
            25 => self.voice_id = Some(reader.read_string(25, wire_type)?),
            26 => self.voice_speed = Some(reader.read_f32(26, wire_type)?),
            27 => self.voice_language = Some(reader.read_string(27, wire_type)?),
            28 => self.viewer_can_manage = Some(reader.read_bool(28, wire_type)?),
            29 => self.drafting_disabled = Some(reader.read_bool(29, wire_type)?),
            31 => self.viewer_access = Some(reader.read_enum(31, wire_type)?),
            32 => self.access_grants_only = Some(reader.read_bool(32, wire_type)?),
            33 => reader.read_repeated_enum(33, wire_type, &mut self.viewer_allowed_actions)?,
            35 => self.access_owner_only = Some(reader.read_bool(35, wire_type)?),
            36 => self.shared_with_others = Some(reader.read_bool(36, wire_type)?),
            38 => self.public_description = Some(reader.read_string(38, wire_type)?),
            39 => self.purpose = Some(reader.read_string(39, wire_type)?),
            40 => self.origin = Some(reader.read_string(40, wire_type)?),
            43 => self.subtitle = Some(reader.read_string(43, wire_type)?),
            44 => self.caller_connectors_withheld = Some(reader.read_bool(44, wire_type)?),
            45 => self.name_managed_by_scim = Some(reader.read_bool(45, wire_type)?),
            46 => self.run_reads_on = Some(reader.read_bool(46, wire_type)?),
            47 => self.team_billed = Some(reader.read_bool(47, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.CreateGrokBotAgentResponse` (`1: agent`, `2: harness`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CreateGrokBotAgentResponse {
    pub agent: Option<GrokBotAgent>,
    pub harness: GrokBotAgentHarnessKind,
}

impl ProtoMessage for CreateGrokBotAgentResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_message(1, self.agent.as_ref());
        writer.write_enum(2, self.harness);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => {
                let sub = self.agent.get_or_insert_with(GrokBotAgent::default);
                reader.merge_message(1, wire_type, sub)?;
            }
            2 => self.harness = reader.read_enum(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.ListGrokBotAgentsRequest` (tags `1..=3`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListGrokBotAgentsRequest {
    pub role: Option<String>,
    pub include_team_agents: Option<bool>,
    pub added_team_agents_only: Option<bool>,
}

impl ProtoMessage for ListGrokBotAgentsRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_string(1, self.role.as_deref());
        writer.write_opt_bool(2, self.include_team_agents);
        writer.write_opt_bool(3, self.added_team_agents_only);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.role = Some(reader.read_string(1, wire_type)?),
            2 => self.include_team_agents = Some(reader.read_bool(2, wire_type)?),
            3 => self.added_team_agents_only = Some(reader.read_bool(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.ListGrokBotAgentsResponse` (`1: repeated GrokBotAgent agents`, `3: bool truncated`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListGrokBotAgentsResponse {
    pub agents: Vec<GrokBotAgent>,
    pub truncated: bool,
}

impl ProtoMessage for ListGrokBotAgentsResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_message(1, &self.agents);
        writer.write_bool(3, self.truncated);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agents.push(reader.read_message(1, wire_type)?),
            3 => self.truncated = reader.read_bool(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ============================================================================
// Client State & Model Preferences
// ============================================================================

/// `aiserver.v1.SetGrokBotAgentClientStateRequest` (tags `1..=8`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetGrokBotAgentClientStateRequest {
    pub agent_id: String,
    pub mark_read: Option<bool>,
    pub mark_unread: Option<bool>,
    pub notifications_enabled: Option<bool>,
    pub notify_on_updates_enabled: Option<bool>,
    pub hidden_from_sidebar: Option<bool>,
    pub mark_followed_threads_read: Option<bool>,
    pub dismiss_shared_section: Option<bool>,
}

impl ProtoMessage for SetGrokBotAgentClientStateRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_opt_bool(2, self.mark_read);
        writer.write_opt_bool(3, self.mark_unread);
        writer.write_opt_bool(4, self.notifications_enabled);
        writer.write_opt_bool(5, self.notify_on_updates_enabled);
        writer.write_opt_bool(6, self.hidden_from_sidebar);
        writer.write_opt_bool(7, self.mark_followed_threads_read);
        writer.write_opt_bool(8, self.dismiss_shared_section);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.mark_read = Some(reader.read_bool(2, wire_type)?),
            3 => self.mark_unread = Some(reader.read_bool(3, wire_type)?),
            4 => self.notifications_enabled = Some(reader.read_bool(4, wire_type)?),
            5 => self.notify_on_updates_enabled = Some(reader.read_bool(5, wire_type)?),
            6 => self.hidden_from_sidebar = Some(reader.read_bool(6, wire_type)?),
            7 => self.mark_followed_threads_read = Some(reader.read_bool(7, wire_type)?),
            8 => self.dismiss_shared_section = Some(reader.read_bool(8, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAgentClientState` (tags `1..=18`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentClientState {
    pub agent_id: String,
    pub last_viewed_at_ms: Option<i64>,
    pub unread_count: u32,
    pub last_activity_at_ms: Option<i64>,
    pub last_entry_id: Option<String>,
    pub last_entry_kind: Option<String>,
    pub last_message_id: Option<String>,
    pub last_message_preview: Option<String>,
    pub notifications_enabled: bool,
    pub notify_on_updates_enabled: bool,
    pub hidden_from_sidebar: bool,
    pub updated_at_ms: i64,
    pub last_message_task_id: Option<String>,
    pub removed_from_sidebar: Option<bool>,
    pub unread_thread_count: u32,
    pub last_entry_preview_entry_id: Option<String>,
    pub shared_section_expires_at_ms: Option<i64>,
}

impl ProtoMessage for GrokBotAgentClientState {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_opt_i64(2, self.last_viewed_at_ms);
        writer.write_u32(3, self.unread_count);
        writer.write_opt_i64(4, self.last_activity_at_ms);
        writer.write_opt_string(5, self.last_entry_id.as_deref());
        writer.write_opt_string(6, self.last_entry_kind.as_deref());
        writer.write_opt_string(7, self.last_message_id.as_deref());
        writer.write_opt_string(8, self.last_message_preview.as_deref());
        writer.write_bool(9, self.notifications_enabled);
        writer.write_bool(10, self.notify_on_updates_enabled);
        writer.write_bool(11, self.hidden_from_sidebar);
        writer.write_i64(12, self.updated_at_ms);
        writer.write_opt_string(14, self.last_message_task_id.as_deref());
        writer.write_opt_bool(15, self.removed_from_sidebar);
        writer.write_u32(16, self.unread_thread_count);
        writer.write_opt_string(17, self.last_entry_preview_entry_id.as_deref());
        writer.write_opt_i64(18, self.shared_section_expires_at_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.last_viewed_at_ms = Some(reader.read_i64(2, wire_type)?),
            3 => self.unread_count = reader.read_u32(3, wire_type)?,
            4 => self.last_activity_at_ms = Some(reader.read_i64(4, wire_type)?),
            5 => self.last_entry_id = Some(reader.read_string(5, wire_type)?),
            6 => self.last_entry_kind = Some(reader.read_string(6, wire_type)?),
            7 => self.last_message_id = Some(reader.read_string(7, wire_type)?),
            8 => self.last_message_preview = Some(reader.read_string(8, wire_type)?),
            9 => self.notifications_enabled = reader.read_bool(9, wire_type)?,
            10 => self.notify_on_updates_enabled = reader.read_bool(10, wire_type)?,
            11 => self.hidden_from_sidebar = reader.read_bool(11, wire_type)?,
            12 => self.updated_at_ms = reader.read_i64(12, wire_type)?,
            14 => self.last_message_task_id = Some(reader.read_string(14, wire_type)?),
            15 => self.removed_from_sidebar = Some(reader.read_bool(15, wire_type)?),
            16 => self.unread_thread_count = reader.read_u32(16, wire_type)?,
            17 => self.last_entry_preview_entry_id = Some(reader.read_string(17, wire_type)?),
            18 => self.shared_section_expires_at_ms = Some(reader.read_i64(18, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SetGrokBotAgentClientStateResponse` (`1: state`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetGrokBotAgentClientStateResponse {
    pub state: Option<GrokBotAgentClientState>,
}

impl ProtoMessage for SetGrokBotAgentClientStateResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_message(1, self.state.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => {
                let sub = self
                    .state
                    .get_or_insert_with(GrokBotAgentClientState::default);
                reader.merge_message(1, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAgentPreferenceParam` (`1: id`, `2: value`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentPreferenceParam {
    pub id: String,
    pub value: String,
}

impl ProtoMessage for GrokBotAgentPreferenceParam {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.id);
        writer.write_string(2, &self.value);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.id = reader.read_string(1, wire_type)?,
            2 => self.value = reader.read_string(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAgentPreference` (`1: id`, `2: mode`, `3: repeated params`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentPreference {
    pub id: String,
    pub mode: bool,
    pub params: Vec<GrokBotAgentPreferenceParam>,
}

impl ProtoMessage for GrokBotAgentPreference {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.id);
        writer.write_bool(2, self.mode);
        writer.write_repeated_message(3, &self.params);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.id = reader.read_string(1, wire_type)?,
            2 => self.mode = reader.read_bool(2, wire_type)?,
            3 => self.params.push(reader.read_message(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetGrokBotAgentPreferenceRequest` (`1: agent_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GetGrokBotAgentPreferenceRequest {
    pub agent_id: String,
}

impl ProtoMessage for GetGrokBotAgentPreferenceRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetGrokBotAgentPreferenceResponse` (tags `1..=6`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GetGrokBotAgentPreferenceResponse {
    pub enabled: bool,
    pub preference: Option<GrokBotAgentPreference>,
    pub executor_preference: Option<GrokBotAgentPreference>,
    pub layers: Vec<GrokBotAgentPreferenceLayer>,
    pub main_default: Option<GrokBotAgentPreference>,
    pub main_default_route: Option<GrokBotAgentPreference>,
}

impl ProtoMessage for GetGrokBotAgentPreferenceResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.enabled);
        writer.write_opt_message(2, self.preference.as_ref());
        writer.write_opt_message(3, self.executor_preference.as_ref());
        writer.write_packed_enum(4, &self.layers);
        writer.write_opt_message(5, self.main_default.as_ref());
        writer.write_opt_message(6, self.main_default_route.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.enabled = reader.read_bool(1, wire_type)?,
            2 => {
                let sub = self
                    .preference
                    .get_or_insert_with(GrokBotAgentPreference::default);
                reader.merge_message(2, wire_type, sub)?;
            }
            3 => {
                let sub = self
                    .executor_preference
                    .get_or_insert_with(GrokBotAgentPreference::default);
                reader.merge_message(3, wire_type, sub)?;
            }
            4 => reader.read_repeated_enum(4, wire_type, &mut self.layers)?,
            5 => {
                let sub = self
                    .main_default
                    .get_or_insert_with(GrokBotAgentPreference::default);
                reader.merge_message(5, wire_type, sub)?;
            }
            6 => {
                let sub = self
                    .main_default_route
                    .get_or_insert_with(GrokBotAgentPreference::default);
                reader.merge_message(6, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SetGrokBotAgentPreferenceRequest` (`1: agent_id`, `2: preference`, `3: layer`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetGrokBotAgentPreferenceRequest {
    pub agent_id: String,
    pub preference: Option<GrokBotAgentPreference>,
    pub layer: GrokBotAgentPreferenceLayer,
}

impl ProtoMessage for SetGrokBotAgentPreferenceRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_opt_message(2, self.preference.as_ref());
        writer.write_enum(3, self.layer);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => {
                let sub = self
                    .preference
                    .get_or_insert_with(GrokBotAgentPreference::default);
                reader.merge_message(2, wire_type, sub)?;
            }
            3 => self.layer = reader.read_enum(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SetGrokBotAgentPreferenceResponse` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetGrokBotAgentPreferenceResponse;

impl ProtoMessage for SetGrokBotAgentPreferenceResponse {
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

// ============================================================================
// Conversation Reset, Run Interrupt, User Message Dispatch & Status
// ============================================================================

/// `aiserver.v1.StartFreshGrokBotConversationRequest` (`1: agent_id`, `2: optional session_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartFreshGrokBotConversationRequest {
    pub agent_id: String,
    pub session_id: Option<String>,
}

impl ProtoMessage for StartFreshGrokBotConversationRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_opt_string(2, self.session_id.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.session_id = Some(reader.read_string(2, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.StartFreshGrokBotConversationResponse` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StartFreshGrokBotConversationResponse;

impl ProtoMessage for StartFreshGrokBotConversationResponse {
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

/// `aiserver.v1.InterruptGrokBotAgentRunRequest` (`1: agent_id`, `2: reason`, `3: optional session_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InterruptGrokBotAgentRunRequest {
    pub agent_id: String,
    pub reason: String,
    pub session_id: Option<String>,
}

impl ProtoMessage for InterruptGrokBotAgentRunRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_string(2, &self.reason);
        writer.write_opt_string(3, self.session_id.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.reason = reader.read_string(2, wire_type)?,
            3 => self.session_id = Some(reader.read_string(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.InterruptGrokBotAgentRunResponse` (`1: had_active_run`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InterruptGrokBotAgentRunResponse {
    pub had_active_run: bool,
}

impl ProtoMessage for InterruptGrokBotAgentRunResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.had_active_run);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.had_active_run = reader.read_bool(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SendGrokBotUserMessageRequest` (exact tags `1..=22, 24..=30` from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendGrokBotUserMessageRequest {
    pub agent_id: String,
    pub message_id: String,
    pub text: String,
    pub sent_at_ms: i64,
    pub rich_text: Option<String>,
    pub reply_to_id: Option<String>,
    pub is_fork: bool,
    pub attachment_paths: Vec<String>,
    pub attachment_names: Vec<String>,
    pub traceparent: Option<String>,
    pub enter_epoch_ms: Option<i64>,
    pub composed_at_ms: Option<i64>,
    pub source: GrokBotClientSurface,
    pub mcp_config_json: Option<String>,
    pub session_id: String,
    pub machine_id: Option<String>,
    pub one_password_app_installed: Option<bool>,
    pub initiator: GrokBotUserMessageInitiator,
    pub task_id: Option<String>,
    pub language: Option<String>,
    pub send_source: GrokBotSendSource,
    pub first_sent_age_ms: Option<i64>,
    pub reply_quote: Option<String>,
    pub renders_mcp_elicitation_forms: Option<bool>,
    pub rendered_card_kinds: Vec<String>,
    pub send_page: GrokBotSendPage,
    pub shopping_ask: GrokBotShoppingAsk,
    pub developer_mode: Option<bool>,
    pub shopping_origin: GrokBotShoppingOrigin,
}

impl ProtoMessage for SendGrokBotUserMessageRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_string(2, &self.message_id);
        writer.write_string(3, &self.text);
        writer.write_i64(4, self.sent_at_ms);
        writer.write_opt_string(5, self.rich_text.as_deref());
        writer.write_opt_string(6, self.reply_to_id.as_deref());
        writer.write_bool(7, self.is_fork);
        writer.write_repeated_string(8, &self.attachment_paths);
        writer.write_repeated_string(9, &self.attachment_names);
        writer.write_opt_string(10, self.traceparent.as_deref());
        writer.write_opt_i64(11, self.enter_epoch_ms);
        writer.write_opt_i64(12, self.composed_at_ms);
        writer.write_enum(13, self.source);
        writer.write_opt_string(14, self.mcp_config_json.as_deref());
        writer.write_string(15, &self.session_id);
        writer.write_opt_string(16, self.machine_id.as_deref());
        writer.write_opt_bool(17, self.one_password_app_installed);
        writer.write_enum(18, self.initiator);
        writer.write_opt_string(19, self.task_id.as_deref());
        writer.write_opt_string(20, self.language.as_deref());
        writer.write_enum(21, self.send_source);
        writer.write_opt_i64(22, self.first_sent_age_ms);
        writer.write_opt_string(24, self.reply_quote.as_deref());
        writer.write_opt_bool(25, self.renders_mcp_elicitation_forms);
        writer.write_repeated_string(26, &self.rendered_card_kinds);
        writer.write_enum(27, self.send_page);
        writer.write_enum(28, self.shopping_ask);
        writer.write_opt_bool(29, self.developer_mode);
        writer.write_enum(30, self.shopping_origin);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.message_id = reader.read_string(2, wire_type)?,
            3 => self.text = reader.read_string(3, wire_type)?,
            4 => self.sent_at_ms = reader.read_i64(4, wire_type)?,
            5 => self.rich_text = Some(reader.read_string(5, wire_type)?),
            6 => self.reply_to_id = Some(reader.read_string(6, wire_type)?),
            7 => self.is_fork = reader.read_bool(7, wire_type)?,
            8 => self
                .attachment_paths
                .push(reader.read_string(8, wire_type)?),
            9 => self
                .attachment_names
                .push(reader.read_string(9, wire_type)?),
            10 => self.traceparent = Some(reader.read_string(10, wire_type)?),
            11 => self.enter_epoch_ms = Some(reader.read_i64(11, wire_type)?),
            12 => self.composed_at_ms = Some(reader.read_i64(12, wire_type)?),
            13 => self.source = reader.read_enum(13, wire_type)?,
            14 => self.mcp_config_json = Some(reader.read_string(14, wire_type)?),
            15 => self.session_id = reader.read_string(15, wire_type)?,
            16 => self.machine_id = Some(reader.read_string(16, wire_type)?),
            17 => self.one_password_app_installed = Some(reader.read_bool(17, wire_type)?),
            18 => self.initiator = reader.read_enum(18, wire_type)?,
            19 => self.task_id = Some(reader.read_string(19, wire_type)?),
            20 => self.language = Some(reader.read_string(20, wire_type)?),
            21 => self.send_source = reader.read_enum(21, wire_type)?,
            22 => self.first_sent_age_ms = Some(reader.read_i64(22, wire_type)?),
            24 => self.reply_quote = Some(reader.read_string(24, wire_type)?),
            25 => self.renders_mcp_elicitation_forms = Some(reader.read_bool(25, wire_type)?),
            26 => self
                .rendered_card_kinds
                .push(reader.read_string(26, wire_type)?),
            27 => self.send_page = reader.read_enum(27, wire_type)?,
            28 => self.shopping_ask = reader.read_enum(28, wire_type)?,
            29 => self.developer_mode = Some(reader.read_bool(29, wire_type)?),
            30 => self.shopping_origin = reader.read_enum(30, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotHarnessRefusal` (`1: failure_code`, `2: message`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotHarnessRefusal {
    pub failure_code: String,
    pub message: String,
}

impl ProtoMessage for GrokBotHarnessRefusal {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.failure_code);
        writer.write_string(2, &self.message);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.failure_code = reader.read_string(1, wire_type)?,
            2 => self.message = reader.read_string(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SendGrokBotUserMessageResponse` (tags `1..=6`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendGrokBotUserMessageResponse {
    pub dispatched: bool,
    pub mode: GrokBotTemporalHarnessMode,
    pub workflow_id: Option<String>,
    pub delivery: GrokBotUserMessageDelivery,
    pub refusal: Option<GrokBotHarnessRefusal>,
    pub task_id: Option<String>,
}

impl ProtoMessage for SendGrokBotUserMessageResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.dispatched);
        writer.write_enum(2, self.mode);
        writer.write_opt_string(3, self.workflow_id.as_deref());
        writer.write_enum(4, self.delivery);
        writer.write_opt_message(5, self.refusal.as_ref());
        writer.write_opt_string(6, self.task_id.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.dispatched = reader.read_bool(1, wire_type)?,
            2 => self.mode = reader.read_enum(2, wire_type)?,
            3 => self.workflow_id = Some(reader.read_string(3, wire_type)?),
            4 => self.delivery = reader.read_enum(4, wire_type)?,
            5 => {
                let sub = self
                    .refusal
                    .get_or_insert_with(GrokBotHarnessRefusal::default);
                reader.merge_message(5, wire_type, sub)?;
            }
            6 => self.task_id = Some(reader.read_string(6, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetGrokBotSendStatusRequest` (tags `1..=5`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GetGrokBotSendStatusRequest {
    pub agent_id: String,
    pub message_id: String,
    pub session_id: String,
    pub first_sent_age_ms: Option<i64>,
    pub task_id: Option<String>,
}

impl ProtoMessage for GetGrokBotSendStatusRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_string(2, &self.message_id);
        writer.write_string(3, &self.session_id);
        writer.write_opt_i64(4, self.first_sent_age_ms);
        writer.write_opt_string(5, self.task_id.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.message_id = reader.read_string(2, wire_type)?,
            3 => self.session_id = reader.read_string(3, wire_type)?,
            4 => self.first_sent_age_ms = Some(reader.read_i64(4, wire_type)?),
            5 => self.task_id = Some(reader.read_string(5, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetGrokBotSendStatusResponse` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GetGrokBotSendStatusResponse {
    pub status: GrokBotSendStatus,
    pub echo_entry_id: Option<String>,
    pub rejection_code: Option<String>,
    pub accepted_at_ms: Option<i64>,
}

impl ProtoMessage for GetGrokBotSendStatusResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.status);
        writer.write_opt_string(2, self.echo_entry_id.as_deref());
        writer.write_opt_string(3, self.rejection_code.as_deref());
        writer.write_opt_i64(4, self.accepted_at_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.status = reader.read_enum(1, wire_type)?,
            2 => self.echo_entry_id = Some(reader.read_string(2, wire_type)?),
            3 => self.rejection_code = Some(reader.read_string(3, wire_type)?),
            4 => self.accepted_at_ms = Some(reader.read_i64(4, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ============================================================================
// PresignSandBoxStoreReads & Attachment Upload RPCs
// ============================================================================

/// `aiserver.v1.PresignSandBoxStoreReadsRequest` (`1: repeated string rel_paths`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresignSandBoxStoreReadsRequest {
    pub rel_paths: Vec<String>,
}

impl ProtoMessage for PresignSandBoxStoreReadsRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_string(1, &self.rel_paths);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.rel_paths.push(reader.read_string(1, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SandBoxStoreReadInstruction` (`1: rel_path`, `2: url`, `3: expires_at_ms`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SandBoxStoreReadInstruction {
    pub rel_path: String,
    pub url: String,
    pub expires_at_ms: i64,
}

impl ProtoMessage for SandBoxStoreReadInstruction {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.rel_path);
        writer.write_string(2, &self.url);
        writer.write_i64(3, self.expires_at_ms);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.rel_path = reader.read_string(1, wire_type)?,
            2 => self.url = reader.read_string(2, wire_type)?,
            3 => self.expires_at_ms = reader.read_i64(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.PresignSandBoxStoreReadsResponse` (`1: repeated instructions`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresignSandBoxStoreReadsResponse {
    pub instructions: Vec<SandBoxStoreReadInstruction>,
}

impl ProtoMessage for PresignSandBoxStoreReadsResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_message(1, &self.instructions);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.instructions.push(reader.read_message(1, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAttachmentUploadRequestTarget` (`1: url`, `2: map<string, string> headers`, `3: expires_at_ms`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAttachmentUploadRequestTarget {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub expires_at_ms: i64,
}

impl ProtoMessage for GrokBotAttachmentUploadRequestTarget {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.url);
        writer.write_string_map(2, &self.headers);
        writer.write_i64(3, self.expires_at_ms);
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
            3 => self.expires_at_ms = reader.read_i64(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.BeginGrokBotAttachmentUploadRequest` (tags `1..=8`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BeginGrokBotAttachmentUploadRequest {
    pub agent_id: String,
    pub session_id: Option<String>,
    pub file_name: String,
    pub size_bytes: i64,
    pub supports_store_attachment_refs: bool,
    pub supports_multipart: bool,
    pub sha256_hex: Option<String>,
    pub supports_server_write: bool,
}

impl ProtoMessage for BeginGrokBotAttachmentUploadRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_opt_string(2, self.session_id.as_deref());
        writer.write_string(3, &self.file_name);
        writer.write_i64(4, self.size_bytes);
        writer.write_bool(5, self.supports_store_attachment_refs);
        writer.write_bool(6, self.supports_multipart);
        writer.write_opt_string(7, self.sha256_hex.as_deref());
        writer.write_bool(8, self.supports_server_write);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.session_id = Some(reader.read_string(2, wire_type)?),
            3 => self.file_name = reader.read_string(3, wire_type)?,
            4 => self.size_bytes = reader.read_i64(4, wire_type)?,
            5 => self.supports_store_attachment_refs = reader.read_bool(5, wire_type)?,
            6 => self.supports_multipart = reader.read_bool(6, wire_type)?,
            7 => self.sha256_hex = Some(reader.read_string(7, wire_type)?),
            8 => self.supports_server_write = reader.read_bool(8, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.BeginGrokBotAttachmentUploadResponse` (tags `1..=9`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BeginGrokBotAttachmentUploadResponse {
    pub mode: GrokBotAttachmentUploadMode,
    pub use_box_reason: String,
    pub refusal: GrokBotAttachmentUploadRefusal,
    pub limit_bytes: i64,
    pub upload_token: String,
    pub session_expires_at_ms: i64,
    pub put: Option<GrokBotAttachmentUploadRequestTarget>,
    pub part_size_bytes: i64,
    pub part_count: u32,
}

impl ProtoMessage for BeginGrokBotAttachmentUploadResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.mode);
        writer.write_string(2, &self.use_box_reason);
        writer.write_enum(3, self.refusal);
        writer.write_i64(4, self.limit_bytes);
        writer.write_string(5, &self.upload_token);
        writer.write_i64(6, self.session_expires_at_ms);
        writer.write_opt_message(7, self.put.as_ref());
        writer.write_i64(8, self.part_size_bytes);
        writer.write_u32(9, self.part_count);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.mode = reader.read_enum(1, wire_type)?,
            2 => self.use_box_reason = reader.read_string(2, wire_type)?,
            3 => self.refusal = reader.read_enum(3, wire_type)?,
            4 => self.limit_bytes = reader.read_i64(4, wire_type)?,
            5 => self.upload_token = reader.read_string(5, wire_type)?,
            6 => self.session_expires_at_ms = reader.read_i64(6, wire_type)?,
            7 => {
                let sub = self
                    .put
                    .get_or_insert_with(GrokBotAttachmentUploadRequestTarget::default);
                reader.merge_message(7, wire_type, sub)?;
            }
            8 => self.part_size_bytes = reader.read_i64(8, wire_type)?,
            9 => self.part_count = reader.read_u32(9, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAttachmentUploadPartChecksum` (`1: part_number`, `2: checksum_sha256`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAttachmentUploadPartChecksum {
    pub part_number: u32,
    pub checksum_sha256: Bytes,
}

impl ProtoMessage for GrokBotAttachmentUploadPartChecksum {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_u32(1, self.part_number);
        writer.write_bytes(2, &self.checksum_sha256);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.part_number = reader.read_u32(1, wire_type)?,
            2 => self.checksum_sha256 = reader.read_bytes(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.PresignGrokBotAttachmentUploadPartsRequest` (`1: upload_token`, `2: repeated parts`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresignGrokBotAttachmentUploadPartsRequest {
    pub upload_token: String,
    pub parts: Vec<GrokBotAttachmentUploadPartChecksum>,
}

impl ProtoMessage for PresignGrokBotAttachmentUploadPartsRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.upload_token);
        writer.write_repeated_message(2, &self.parts);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.upload_token = reader.read_string(1, wire_type)?,
            2 => self.parts.push(reader.read_message(2, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAttachmentUploadPart` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAttachmentUploadPart {
    pub part_number: u32,
    pub offset_bytes: i64,
    pub size_bytes: i64,
    pub target: Option<GrokBotAttachmentUploadRequestTarget>,
}

impl ProtoMessage for GrokBotAttachmentUploadPart {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_u32(1, self.part_number);
        writer.write_i64(2, self.offset_bytes);
        writer.write_i64(3, self.size_bytes);
        writer.write_opt_message(4, self.target.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.part_number = reader.read_u32(1, wire_type)?,
            2 => self.offset_bytes = reader.read_i64(2, wire_type)?,
            3 => self.size_bytes = reader.read_i64(3, wire_type)?,
            4 => {
                let sub = self
                    .target
                    .get_or_insert_with(GrokBotAttachmentUploadRequestTarget::default);
                reader.merge_message(4, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.PresignGrokBotAttachmentUploadPartsResponse` (tags `1..=3`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresignGrokBotAttachmentUploadPartsResponse {
    pub refusal: GrokBotAttachmentUploadRefusal,
    pub parts: Vec<GrokBotAttachmentUploadPart>,
    pub put: Option<GrokBotAttachmentUploadRequestTarget>,
}

impl ProtoMessage for PresignGrokBotAttachmentUploadPartsResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.refusal);
        writer.write_repeated_message(2, &self.parts);
        writer.write_opt_message(3, self.put.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.refusal = reader.read_enum(1, wire_type)?,
            2 => self.parts.push(reader.read_message(2, wire_type)?),
            3 => {
                let sub = self
                    .put
                    .get_or_insert_with(GrokBotAttachmentUploadRequestTarget::default);
                reader.merge_message(3, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.CompleteGrokBotAttachmentUploadRequest` (`1: upload_token`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompleteGrokBotAttachmentUploadRequest {
    pub upload_token: String,
}

impl ProtoMessage for CompleteGrokBotAttachmentUploadRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.upload_token);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.upload_token = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.CompleteGrokBotAttachmentUploadResponse` (tags `1..=6`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompleteGrokBotAttachmentUploadResponse {
    pub refusal: GrokBotAttachmentUploadRefusal,
    pub limit_bytes: i64,
    pub alias: String,
    pub file_name: String,
    pub size_bytes: i64,
    pub content_type: String,
}

impl ProtoMessage for CompleteGrokBotAttachmentUploadResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.refusal);
        writer.write_i64(2, self.limit_bytes);
        writer.write_string(3, &self.alias);
        writer.write_string(4, &self.file_name);
        writer.write_i64(5, self.size_bytes);
        writer.write_string(6, &self.content_type);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.refusal = reader.read_enum(1, wire_type)?,
            2 => self.limit_bytes = reader.read_i64(2, wire_type)?,
            3 => self.alias = reader.read_string(3, wire_type)?,
            4 => self.file_name = reader.read_string(4, wire_type)?,
            5 => self.size_bytes = reader.read_i64(5, wire_type)?,
            6 => self.content_type = reader.read_string(6, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.AbortGrokBotAttachmentUploadRequest` (`1: upload_token`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AbortGrokBotAttachmentUploadRequest {
    pub upload_token: String,
}

impl ProtoMessage for AbortGrokBotAttachmentUploadRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.upload_token);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.upload_token = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.AbortGrokBotAttachmentUploadResponse` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AbortGrokBotAttachmentUploadResponse;

impl ProtoMessage for AbortGrokBotAttachmentUploadResponse {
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

/// `aiserver.v1.UploadGrokBotAgentAttachmentChunkRequest` (tags `1..=8`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadGrokBotAgentAttachmentChunkRequest {
    pub agent_id: String,
    pub upload_id: String,
    pub file_name: String,
    pub offset: i64,
    pub total_size: i64,
    pub data: Bytes,
    pub sha256_hex: Option<String>,
    pub session_id: Option<String>,
}

impl ProtoMessage for UploadGrokBotAgentAttachmentChunkRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_string(2, &self.upload_id);
        writer.write_string(3, &self.file_name);
        writer.write_i64(4, self.offset);
        writer.write_i64(5, self.total_size);
        writer.write_bytes(6, &self.data);
        writer.write_opt_string(7, self.sha256_hex.as_deref());
        writer.write_opt_string(8, self.session_id.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.upload_id = reader.read_string(2, wire_type)?,
            3 => self.file_name = reader.read_string(3, wire_type)?,
            4 => self.offset = reader.read_i64(4, wire_type)?,
            5 => self.total_size = reader.read_i64(5, wire_type)?,
            6 => self.data = reader.read_bytes(6, wire_type)?,
            7 => self.sha256_hex = Some(reader.read_string(7, wire_type)?),
            8 => self.session_id = Some(reader.read_string(8, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.UploadGrokBotAgentAttachmentChunkResponse` (`1: received_bytes`, `2: optional path`, `3: joins_on_team_machine`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadGrokBotAgentAttachmentChunkResponse {
    pub received_bytes: i64,
    pub path: Option<String>,
    pub joins_on_team_machine: bool,
}

impl ProtoMessage for UploadGrokBotAgentAttachmentChunkResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.received_bytes);
        writer.write_opt_string(2, self.path.as_deref());
        writer.write_bool(3, self.joins_on_team_machine);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.received_bytes = reader.read_i64(1, wire_type)?,
            2 => self.path = Some(reader.read_string(2, wire_type)?),
            3 => self.joins_on_team_machine = reader.read_bool(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ============================================================================
// Agent deletion, per-agent inline MCP plugins & skills
// ============================================================================

/// `aiserver.v1.DeleteGrokBotAgentRequest` (`1: id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeleteGrokBotAgentRequest {
    pub id: String,
}

impl ProtoMessage for DeleteGrokBotAgentRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.id = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.DeleteGrokBotAgentResponse` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeleteGrokBotAgentResponse;

impl ProtoMessage for DeleteGrokBotAgentResponse {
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

/// `aiserver.v1.GrokBotAgentInlinePlugin` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentInlinePlugin {
    pub name: String,
    pub display_name: String,
    pub description: String,
    pub mcp_config_json: String,
}

impl ProtoMessage for GrokBotAgentInlinePlugin {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.name);
        writer.write_string(2, &self.display_name);
        writer.write_string(3, &self.description);
        writer.write_string(4, &self.mcp_config_json);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.name = reader.read_string(1, wire_type)?,
            2 => self.display_name = reader.read_string(2, wire_type)?,
            3 => self.description = reader.read_string(3, wire_type)?,
            4 => self.mcp_config_json = reader.read_string(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotAgentPluginConfigUpdate` (`1: plugin_id`, `2: mcp_config_json`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentPluginConfigUpdate {
    pub plugin_id: i64,
    pub mcp_config_json: String,
}

impl ProtoMessage for GrokBotAgentPluginConfigUpdate {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.plugin_id);
        writer.write_string(2, &self.mcp_config_json);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.plugin_id = reader.read_i64(1, wire_type)?,
            2 => self.mcp_config_json = reader.read_string(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// Oneof `source` inside [`GrokBotAgentPluginEntry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrokBotAgentPluginSource {
    PluginId(i64),
    Inline(GrokBotAgentInlinePlugin),
    ConfigUpdate(GrokBotAgentPluginConfigUpdate),
}

/// `aiserver.v1.GrokBotAgentPluginEntry` (oneof `source`: `1: plugin_id`, `2: inline`, `3: config_update`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotAgentPluginEntry {
    pub source: Option<GrokBotAgentPluginSource>,
}

impl ProtoMessage for GrokBotAgentPluginEntry {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        match &self.source {
            Some(GrokBotAgentPluginSource::PluginId(id)) => writer.write_opt_i64(1, Some(*id)),
            Some(GrokBotAgentPluginSource::Inline(inline)) => {
                writer.write_opt_message(2, Some(inline));
            }
            Some(GrokBotAgentPluginSource::ConfigUpdate(update)) => {
                writer.write_opt_message(3, Some(update));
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
            1 => {
                self.source = Some(GrokBotAgentPluginSource::PluginId(
                    reader.read_i64(1, wire_type)?,
                ))
            }
            2 => {
                let inline = reader.read_message(2, wire_type)?;
                self.source = Some(GrokBotAgentPluginSource::Inline(inline));
            }
            3 => {
                let update = reader.read_message(3, wire_type)?;
                self.source = Some(GrokBotAgentPluginSource::ConfigUpdate(update));
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SetGrokBotAgentPluginsRequest` (`1: agent_id`, `2: repeated plugins`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SetGrokBotAgentPluginsRequest {
    pub agent_id: String,
    pub plugins: Vec<GrokBotAgentPluginEntry>,
}

impl ProtoMessage for SetGrokBotAgentPluginsRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_repeated_message(2, &self.plugins);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.plugins.push(reader.read_message(2, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SetGrokBotAgentPluginsResponse` (opaque acknowledgement; unknown fields skipped).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetGrokBotAgentPluginsResponse;

impl ProtoMessage for SetGrokBotAgentPluginsResponse {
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

/// `aiserver.v1.AddGrokBotAgentSkillRequest` (`1: agent_id`, `2: optional name`, `3: optional description`, `4: content`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddGrokBotAgentSkillRequest {
    pub agent_id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub content: String,
}

impl ProtoMessage for AddGrokBotAgentSkillRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.agent_id);
        writer.write_opt_string(2, self.name.as_deref());
        writer.write_opt_string(3, self.description.as_deref());
        writer.write_string(4, &self.content);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.agent_id = reader.read_string(1, wire_type)?,
            2 => self.name = Some(reader.read_string(2, wire_type)?),
            3 => self.description = Some(reader.read_string(3, wire_type)?),
            4 => self.content = reader.read_string(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.AddGrokBotAgentSkillResponse` (opaque acknowledgement; unknown fields skipped).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddGrokBotAgentSkillResponse;

impl ProtoMessage for AddGrokBotAgentSkillResponse {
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

impl_proto_inherent!(
    GetGrokBotRuntimeCapabilitiesRequest,
    GrokBotRuntimeCapabilities,
    GetGrokBotRuntimeCapabilitiesResponse,
    EnsureGrokBotDefaultMainAgentRequest,
    EnsureGrokBotDefaultMainAgentResponse,
    CreateGrokBotAgentRequest,
    GrokBotAgent,
    CreateGrokBotAgentResponse,
    DeleteGrokBotAgentRequest,
    DeleteGrokBotAgentResponse,
    GrokBotAgentInlinePlugin,
    GrokBotAgentPluginConfigUpdate,
    GrokBotAgentPluginEntry,
    SetGrokBotAgentPluginsRequest,
    SetGrokBotAgentPluginsResponse,
    AddGrokBotAgentSkillRequest,
    AddGrokBotAgentSkillResponse,
    ListGrokBotAgentsRequest,
    ListGrokBotAgentsResponse,
    SetGrokBotAgentClientStateRequest,
    GrokBotAgentClientState,
    SetGrokBotAgentClientStateResponse,
    GrokBotAgentPreferenceParam,
    GrokBotAgentPreference,
    GetGrokBotAgentPreferenceRequest,
    GetGrokBotAgentPreferenceResponse,
    SetGrokBotAgentPreferenceRequest,
    SetGrokBotAgentPreferenceResponse,
    StartFreshGrokBotConversationRequest,
    StartFreshGrokBotConversationResponse,
    InterruptGrokBotAgentRunRequest,
    InterruptGrokBotAgentRunResponse,
    SendGrokBotUserMessageRequest,
    GrokBotHarnessRefusal,
    SendGrokBotUserMessageResponse,
    GetGrokBotSendStatusRequest,
    GetGrokBotSendStatusResponse,
    PresignSandBoxStoreReadsRequest,
    SandBoxStoreReadInstruction,
    PresignSandBoxStoreReadsResponse,
    GrokBotAttachmentUploadRequestTarget,
    BeginGrokBotAttachmentUploadRequest,
    BeginGrokBotAttachmentUploadResponse,
    GrokBotAttachmentUploadPartChecksum,
    PresignGrokBotAttachmentUploadPartsRequest,
    GrokBotAttachmentUploadPart,
    PresignGrokBotAttachmentUploadPartsResponse,
    CompleteGrokBotAttachmentUploadRequest,
    CompleteGrokBotAttachmentUploadResponse,
    AbortGrokBotAttachmentUploadRequest,
    AbortGrokBotAttachmentUploadResponse,
    UploadGrokBotAgentAttachmentChunkRequest,
    UploadGrokBotAgentAttachmentChunkResponse,
);
