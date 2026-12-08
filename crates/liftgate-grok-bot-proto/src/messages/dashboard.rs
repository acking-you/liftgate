//! `aiserver.v1.DashboardService` (`GetSandUsageStatus`, `GetCurrentPeriodUsage`,
//! `GetGrokBotUsageBreakdown`, `GetSandAccessStatus`, `GetUserPrivacyMode`, `GetMe`)
//! Protobuf v3 messages and enums.

use crate::wire::{ProtoDecodeError, ProtoMessage, ProtoReader, ProtoWriter, WireType};

use super::common::{ProtoTimestamp, impl_proto_inherent, proto_enum};

pub const RPC_GET_SAND_USAGE_STATUS: &str = "/aiserver.v1.DashboardService/GetSandUsageStatus";
pub const RPC_GET_CURRENT_PERIOD_USAGE: &str =
    "/aiserver.v1.DashboardService/GetCurrentPeriodUsage";
pub const RPC_GET_GROK_BOT_USAGE_BREAKDOWN: &str =
    "/aiserver.v1.DashboardService/GetGrokBotUsageBreakdown";
pub const RPC_GET_SAND_ACCESS_STATUS: &str = "/aiserver.v1.DashboardService/GetSandAccessStatus";
pub const RPC_GET_USER_PRIVACY_MODE: &str = "/aiserver.v1.DashboardService/GetUserPrivacyMode";
pub const RPC_GET_ME: &str = "/aiserver.v1.DashboardService/GetMe";

proto_enum! {
    /// `aiserver.v1.SandBillingBrand`.
    pub enum SandBillingBrand {
        #[default]
        Unspecified = 0,
        Cursor = 1,
        Grok = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.PrivacyMode`.
    pub enum PrivacyMode {
        #[default]
        Unspecified = 0,
        NoStorage = 1,
        NoTraining = 2,
        UsageDataTrainingAllowed = 3,
        UsageCodebaseTrainingAllowed = 4,
    }
}

proto_enum! {
    /// `aiserver.v1.UnifiedDashboardMergeStatus`.
    pub enum UnifiedDashboardMergeStatus {
        #[default]
        Unspecified = 0,
        Unmerged = 1,
        Pending = 2,
        Merged = 3,
        Unread = 4,
    }
}

proto_enum! {
    /// `aiserver.v1.TeamKind`.
    pub enum TeamKind {
        #[default]
        Unspecified = 0,
        Team = 1,
        Personal = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.GetSandAccessStatusResponse.SandAccessState`.
    pub enum SandAccessState {
        #[default]
        Unspecified = 0,
        Granted = 1,
        Unavailable = 2,
        PaymentRequired = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GetSandAccessStatusResponse.SandPurchaseChannel`.
    pub enum SandPurchaseChannel {
        #[default]
        Unspecified = 0,
        InApp = 1,
        ManageInCursor = 2,
        ManageOnWeb = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.GetSandAccessStatusResponse.SandAccessBlockReason`.
    pub enum SandAccessBlockReason {
        #[default]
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
}

proto_enum! {
    /// `aiserver.v1.SandUpgradeOption.Reason`.
    pub enum SandUpgradeOptionReason {
        #[default]
        Unspecified = 0,
        Available = 1,
        TopTier = 2,
        TeamManaged = 3,
        NoUpgradePath = 4,
        UnknownReason = 5,
    }
}

proto_enum! {
    /// `aiserver.v1.SandAdditionalUsageLimit.State`.
    pub enum SandAdditionalUsageLimitState {
        #[default]
        Unspecified = 0,
        None = 1,
        Off = 2,
        Limited = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.SandFreeTierStanding`.
    pub enum SandFreeTierStanding {
        #[default]
        Unspecified = 0,
        Covered = 1,
        TrainingRequired = 2,
        AdmittedOtherwise = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.SandPlanHolder`.
    pub enum SandPlanHolder {
        #[default]
        Unspecified = 0,
        Personal = 1,
        Team = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.SandPlanBillingPlace`.
    pub enum SandPlanBillingPlace {
        #[default]
        Unspecified = 0,
        XaiWeb = 1,
        AppStore = 2,
        GooglePlay = 3,
        CursorStripe = 4,
    }
}

proto_enum! {
    /// `aiserver.v1.GrokBotUsageSource`.
    pub enum GrokBotUsageSource {
        #[default]
        Unspecified = 0,
        User = 1,
        Automation = 2,
        Agent = 3,
        Group = 4,
        Other = 5,
    }
}

// ============================================================================
// GetMe
// ============================================================================

/// `aiserver.v1.GetMeRequest` (tags `1..=6`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GetMeRequest {
    pub team_id: Option<i32>,
    pub source_site_hostname: Option<String>,
    pub include_mobile_app_status: Option<bool>,
    pub include_individual_plan: Option<bool>,
    pub include_context: Option<bool>,
    pub include_unification: Option<bool>,
}

impl ProtoMessage for GetMeRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_i32(1, self.team_id);
        writer.write_opt_string(2, self.source_site_hostname.as_deref());
        writer.write_opt_bool(3, self.include_mobile_app_status);
        writer.write_opt_bool(4, self.include_individual_plan);
        writer.write_opt_bool(5, self.include_context);
        writer.write_opt_bool(6, self.include_unification);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.team_id = Some(reader.read_i32(1, wire_type)?),
            2 => self.source_site_hostname = Some(reader.read_string(2, wire_type)?),
            3 => self.include_mobile_app_status = Some(reader.read_bool(3, wire_type)?),
            4 => self.include_individual_plan = Some(reader.read_bool(4, wire_type)?),
            5 => self.include_context = Some(reader.read_bool(5, wire_type)?),
            6 => self.include_unification = Some(reader.read_bool(6, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.UnificationStatus` (tags `1..=5`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnificationStatus {
    pub merge_status: UnifiedDashboardMergeStatus,
    pub personal_team_merge_status: UnifiedDashboardMergeStatus,
    pub is_unification_complete: Option<bool>,
    pub xai_email: Option<String>,
    pub cursor_login_email: Option<String>,
}

impl ProtoMessage for UnificationStatus {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.merge_status);
        writer.write_enum(2, self.personal_team_merge_status);
        writer.write_opt_bool(3, self.is_unification_complete);
        writer.write_opt_string(4, self.xai_email.as_deref());
        writer.write_opt_string(5, self.cursor_login_email.as_deref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.merge_status = reader.read_enum(1, wire_type)?,
            2 => self.personal_team_merge_status = reader.read_enum(2, wire_type)?,
            3 => self.is_unification_complete = Some(reader.read_bool(3, wire_type)?),
            4 => self.xai_email = Some(reader.read_string(4, wire_type)?),
            5 => self.cursor_login_email = Some(reader.read_string(5, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.ViewerContext` (`5: optional int32 acting_team_id`, `6: TeamKind acting_team_kind`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewerContext {
    pub acting_team_id: Option<i32>,
    pub acting_team_kind: TeamKind,
}

impl ProtoMessage for ViewerContext {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_i32(5, self.acting_team_id);
        writer.write_enum(6, self.acting_team_kind);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            5 => self.acting_team_id = Some(reader.read_i32(5, wire_type)?),
            6 => self.acting_team_kind = reader.read_enum(6, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetMeResponse` (exact tags `1..=29` from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GetMeResponse {
    pub auth_id: String,
    pub user_id: i32,
    pub email: Option<String>,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub workos_id: Option<String>,
    pub team_id: Option<i32>,
    pub created_at: Option<String>,
    pub is_enterprise_user: Option<bool>,
    pub team_name: Option<String>,
    pub email_domain_type: Option<String>,
    pub country: Option<String>,
    pub profile_picture_url: Option<String>,
    pub cursor_review_onboarding_use_cursor_github_app: Option<bool>,
    pub organization_id: Option<i64>,
    pub organization_public_id: Option<String>,
    pub is_team_admin: Option<bool>,
    pub has_active_mobile_session: Option<bool>,
    pub public_user_id: Option<String>,
    pub scm_only_restricted: Option<bool>,
    pub email_is_synthetic: Option<bool>,
    pub signup_source: Option<String>,
    pub admin_session_management_enabled: bool,
    pub has_individual_plan: Option<bool>,
    pub membership_type: Option<String>,
    pub unification: Option<UnificationStatus>,
    pub context: Option<ViewerContext>,
    pub use_case: Option<String>,
    pub personal_team_deploy_enabled: Option<bool>,
}

impl ProtoMessage for GetMeResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.auth_id);
        writer.write_i32(2, self.user_id);
        writer.write_opt_string(3, self.email.as_deref());
        writer.write_opt_string(4, self.first_name.as_deref());
        writer.write_opt_string(5, self.last_name.as_deref());
        writer.write_opt_string(6, self.workos_id.as_deref());
        writer.write_opt_i32(7, self.team_id);
        writer.write_opt_string(8, self.created_at.as_deref());
        writer.write_opt_bool(9, self.is_enterprise_user);
        writer.write_opt_string(10, self.team_name.as_deref());
        writer.write_opt_string(11, self.email_domain_type.as_deref());
        writer.write_opt_string(12, self.country.as_deref());
        writer.write_opt_string(13, self.profile_picture_url.as_deref());
        writer.write_opt_bool(14, self.cursor_review_onboarding_use_cursor_github_app);
        writer.write_opt_i64(15, self.organization_id);
        writer.write_opt_string(16, self.organization_public_id.as_deref());
        writer.write_opt_bool(17, self.is_team_admin);
        writer.write_opt_bool(18, self.has_active_mobile_session);
        writer.write_opt_string(19, self.public_user_id.as_deref());
        writer.write_opt_bool(20, self.scm_only_restricted);
        writer.write_opt_bool(21, self.email_is_synthetic);
        writer.write_opt_string(22, self.signup_source.as_deref());
        writer.write_bool(23, self.admin_session_management_enabled);
        writer.write_opt_bool(24, self.has_individual_plan);
        writer.write_opt_string(25, self.membership_type.as_deref());
        writer.write_opt_message(26, self.unification.as_ref());
        writer.write_opt_message(27, self.context.as_ref());
        writer.write_opt_string(28, self.use_case.as_deref());
        writer.write_opt_bool(29, self.personal_team_deploy_enabled);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.auth_id = reader.read_string(1, wire_type)?,
            2 => self.user_id = reader.read_i32(2, wire_type)?,
            3 => self.email = Some(reader.read_string(3, wire_type)?),
            4 => self.first_name = Some(reader.read_string(4, wire_type)?),
            5 => self.last_name = Some(reader.read_string(5, wire_type)?),
            6 => self.workos_id = Some(reader.read_string(6, wire_type)?),
            7 => self.team_id = Some(reader.read_i32(7, wire_type)?),
            8 => self.created_at = Some(reader.read_string(8, wire_type)?),
            9 => self.is_enterprise_user = Some(reader.read_bool(9, wire_type)?),
            10 => self.team_name = Some(reader.read_string(10, wire_type)?),
            11 => self.email_domain_type = Some(reader.read_string(11, wire_type)?),
            12 => self.country = Some(reader.read_string(12, wire_type)?),
            13 => self.profile_picture_url = Some(reader.read_string(13, wire_type)?),
            14 => {
                self.cursor_review_onboarding_use_cursor_github_app =
                    Some(reader.read_bool(14, wire_type)?);
            }
            15 => self.organization_id = Some(reader.read_i64(15, wire_type)?),
            16 => self.organization_public_id = Some(reader.read_string(16, wire_type)?),
            17 => self.is_team_admin = Some(reader.read_bool(17, wire_type)?),
            18 => self.has_active_mobile_session = Some(reader.read_bool(18, wire_type)?),
            19 => self.public_user_id = Some(reader.read_string(19, wire_type)?),
            20 => self.scm_only_restricted = Some(reader.read_bool(20, wire_type)?),
            21 => self.email_is_synthetic = Some(reader.read_bool(21, wire_type)?),
            22 => self.signup_source = Some(reader.read_string(22, wire_type)?),
            23 => self.admin_session_management_enabled = reader.read_bool(23, wire_type)?,
            24 => self.has_individual_plan = Some(reader.read_bool(24, wire_type)?),
            25 => self.membership_type = Some(reader.read_string(25, wire_type)?),
            26 => {
                let sub = self
                    .unification
                    .get_or_insert_with(UnificationStatus::default);
                reader.merge_message(26, wire_type, sub)?;
            }
            27 => {
                let sub = self.context.get_or_insert_with(ViewerContext::default);
                reader.merge_message(27, wire_type, sub)?;
            }
            28 => self.use_case = Some(reader.read_string(28, wire_type)?),
            29 => self.personal_team_deploy_enabled = Some(reader.read_bool(29, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ============================================================================
// GetUserPrivacyMode
// ============================================================================

/// `aiserver.v1.GetUserPrivacyModeRequest` (`1: inferred_privacy_mode`, `2: optional int32 team_id`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetUserPrivacyModeRequest {
    pub inferred_privacy_mode: PrivacyMode,
    pub team_id: Option<i32>,
}

impl ProtoMessage for GetUserPrivacyModeRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.inferred_privacy_mode);
        writer.write_opt_i32(2, self.team_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.inferred_privacy_mode = reader.read_enum(1, wire_type)?,
            2 => self.team_id = Some(reader.read_i32(2, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetUserPrivacyModeResponse` (tags `1..=7`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetUserPrivacyModeResponse {
    pub privacy_mode: PrivacyMode,
    pub hours_remaining_in_grace_period: i32,
    pub is_enforced_by_team: bool,
    pub is_not_migrated_to_server_source_of_truth: bool,
    pub partner_data_share: bool,
    pub has_acknowledged_grace_period_disclaimer: bool,
    pub account_privacy_mode: Option<PrivacyMode>,
}

impl ProtoMessage for GetUserPrivacyModeResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.privacy_mode);
        writer.write_i32(2, self.hours_remaining_in_grace_period);
        writer.write_bool(3, self.is_enforced_by_team);
        writer.write_bool(4, self.is_not_migrated_to_server_source_of_truth);
        writer.write_bool(5, self.partner_data_share);
        writer.write_bool(6, self.has_acknowledged_grace_period_disclaimer);
        writer.write_opt_enum(7, self.account_privacy_mode);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.privacy_mode = reader.read_enum(1, wire_type)?,
            2 => self.hours_remaining_in_grace_period = reader.read_i32(2, wire_type)?,
            3 => self.is_enforced_by_team = reader.read_bool(3, wire_type)?,
            4 => self.is_not_migrated_to_server_source_of_truth = reader.read_bool(4, wire_type)?,
            5 => self.partner_data_share = reader.read_bool(5, wire_type)?,
            6 => self.has_acknowledged_grace_period_disclaimer = reader.read_bool(6, wire_type)?,
            7 => self.account_privacy_mode = Some(reader.read_enum(7, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ============================================================================
// GetCurrentPeriodUsage & GetGrokBotUsageBreakdown
// ============================================================================

/// `aiserver.v1.GetCurrentPeriodUsageRequest` (tags `1..=3`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetCurrentPeriodUsageRequest {
    pub team_id: Option<i32>,
    pub include_pooled_usage: Option<bool>,
    pub personal_scope: Option<bool>,
}

impl ProtoMessage for GetCurrentPeriodUsageRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_i32(1, self.team_id);
        writer.write_opt_bool(2, self.include_pooled_usage);
        writer.write_opt_bool(3, self.personal_scope);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.team_id = Some(reader.read_i32(1, wire_type)?),
            2 => self.include_pooled_usage = Some(reader.read_bool(2, wire_type)?),
            3 => self.personal_scope = Some(reader.read_bool(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetCurrentPeriodUsageResponse.PlanUsage` (tags `1..=14`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CurrentPeriodPlanUsage {
    pub total_spend: i32,
    pub included_spend: i32,
    pub bonus_spend: i32,
    pub remaining: i32,
    pub limit: i32,
    pub remaining_bonus: Option<bool>,
    pub bonus_tooltip: Option<String>,
    pub auto_spend: Option<i32>,
    pub api_spend: Option<i32>,
    pub auto_limit: Option<i32>,
    pub api_limit: Option<i32>,
    pub auto_percent_used: Option<f64>,
    pub api_percent_used: Option<f64>,
    pub total_percent_used: Option<f64>,
}

impl ProtoMessage for CurrentPeriodPlanUsage {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i32(1, self.total_spend);
        writer.write_i32(2, self.included_spend);
        writer.write_i32(3, self.bonus_spend);
        writer.write_i32(4, self.remaining);
        writer.write_i32(5, self.limit);
        writer.write_opt_bool(6, self.remaining_bonus);
        writer.write_opt_string(7, self.bonus_tooltip.as_deref());
        writer.write_opt_i32(8, self.auto_spend);
        writer.write_opt_i32(9, self.api_spend);
        writer.write_opt_i32(10, self.auto_limit);
        writer.write_opt_i32(11, self.api_limit);
        writer.write_opt_f64(12, self.auto_percent_used);
        writer.write_opt_f64(13, self.api_percent_used);
        writer.write_opt_f64(14, self.total_percent_used);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.total_spend = reader.read_i32(1, wire_type)?,
            2 => self.included_spend = reader.read_i32(2, wire_type)?,
            3 => self.bonus_spend = reader.read_i32(3, wire_type)?,
            4 => self.remaining = reader.read_i32(4, wire_type)?,
            5 => self.limit = reader.read_i32(5, wire_type)?,
            6 => self.remaining_bonus = Some(reader.read_bool(6, wire_type)?),
            7 => self.bonus_tooltip = Some(reader.read_string(7, wire_type)?),
            8 => self.auto_spend = Some(reader.read_i32(8, wire_type)?),
            9 => self.api_spend = Some(reader.read_i32(9, wire_type)?),
            10 => self.auto_limit = Some(reader.read_i32(10, wire_type)?),
            11 => self.api_limit = Some(reader.read_i32(11, wire_type)?),
            12 => self.auto_percent_used = Some(reader.read_f64(12, wire_type)?),
            13 => self.api_percent_used = Some(reader.read_f64(13, wire_type)?),
            14 => self.total_percent_used = Some(reader.read_f64(14, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetCurrentPeriodUsageResponse.SpendLimitUsage` (tags `1..=11`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CurrentPeriodSpendLimitUsage {
    pub total_spend: i32,
    pub pooled_limit: Option<i64>,
    pub pooled_used: Option<i32>,
    pub pooled_remaining: Option<i64>,
    pub individual_limit: Option<i32>,
    pub individual_used: i32,
    pub individual_remaining: i32,
    pub limit_type: String,
    pub overall_limit: Option<i32>,
    pub overall_used: Option<i32>,
    pub overall_remaining: Option<i32>,
}

impl ProtoMessage for CurrentPeriodSpendLimitUsage {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i32(1, self.total_spend);
        writer.write_opt_i64(2, self.pooled_limit);
        writer.write_opt_i32(3, self.pooled_used);
        writer.write_opt_i64(4, self.pooled_remaining);
        writer.write_opt_i32(5, self.individual_limit);
        writer.write_i32(6, self.individual_used);
        writer.write_i32(7, self.individual_remaining);
        writer.write_string(8, &self.limit_type);
        writer.write_opt_i32(9, self.overall_limit);
        writer.write_opt_i32(10, self.overall_used);
        writer.write_opt_i32(11, self.overall_remaining);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.total_spend = reader.read_i32(1, wire_type)?,
            2 => self.pooled_limit = Some(reader.read_i64(2, wire_type)?),
            3 => self.pooled_used = Some(reader.read_i32(3, wire_type)?),
            4 => self.pooled_remaining = Some(reader.read_i64(4, wire_type)?),
            5 => self.individual_limit = Some(reader.read_i32(5, wire_type)?),
            6 => self.individual_used = reader.read_i32(6, wire_type)?,
            7 => self.individual_remaining = reader.read_i32(7, wire_type)?,
            8 => self.limit_type = reader.read_string(8, wire_type)?,
            9 => self.overall_limit = Some(reader.read_i32(9, wire_type)?),
            10 => self.overall_used = Some(reader.read_i32(10, wire_type)?),
            11 => self.overall_remaining = Some(reader.read_i32(11, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetCurrentPeriodUsageResponse.FreeBestOfNPromotion` (`1: trials_used`, `2: trials_remaining`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FreeBestOfNPromotion {
    pub trials_used: i32,
    pub trials_remaining: i32,
}

impl ProtoMessage for FreeBestOfNPromotion {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i32(1, self.trials_used);
        writer.write_i32(2, self.trials_remaining);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.trials_used = reader.read_i32(1, wire_type)?,
            2 => self.trials_remaining = reader.read_i32(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetCurrentPeriodUsageResponse` (tags `1..=8, 11..=13`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GetCurrentPeriodUsageResponse {
    pub billing_cycle_start: i64,
    pub billing_cycle_end: i64,
    pub plan_usage: Option<CurrentPeriodPlanUsage>,
    pub spend_limit_usage: Option<CurrentPeriodSpendLimitUsage>,
    pub display_threshold: Option<i32>,
    pub enabled: bool,
    pub display_message: String,
    pub free_best_of_n_promotion: Option<FreeBestOfNPromotion>,
    pub auto_model_selected_display_message: Option<String>,
    pub named_model_selected_display_message: Option<String>,
    pub auto_bucket_models: Vec<String>,
}

impl ProtoMessage for GetCurrentPeriodUsageResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.billing_cycle_start);
        writer.write_i64(2, self.billing_cycle_end);
        writer.write_opt_message(3, self.plan_usage.as_ref());
        writer.write_opt_message(4, self.spend_limit_usage.as_ref());
        writer.write_opt_i32(5, self.display_threshold);
        writer.write_bool(6, self.enabled);
        writer.write_string(7, &self.display_message);
        writer.write_opt_message(8, self.free_best_of_n_promotion.as_ref());
        writer.write_opt_string(11, self.auto_model_selected_display_message.as_deref());
        writer.write_opt_string(12, self.named_model_selected_display_message.as_deref());
        writer.write_repeated_string(13, &self.auto_bucket_models);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.billing_cycle_start = reader.read_i64(1, wire_type)?,
            2 => self.billing_cycle_end = reader.read_i64(2, wire_type)?,
            3 => {
                let sub = self
                    .plan_usage
                    .get_or_insert_with(CurrentPeriodPlanUsage::default);
                reader.merge_message(3, wire_type, sub)?;
            }
            4 => {
                let sub = self
                    .spend_limit_usage
                    .get_or_insert_with(CurrentPeriodSpendLimitUsage::default);
                reader.merge_message(4, wire_type, sub)?;
            }
            5 => self.display_threshold = Some(reader.read_i32(5, wire_type)?),
            6 => self.enabled = reader.read_bool(6, wire_type)?,
            7 => self.display_message = reader.read_string(7, wire_type)?,
            8 => {
                let sub = self
                    .free_best_of_n_promotion
                    .get_or_insert_with(FreeBestOfNPromotion::default);
                reader.merge_message(8, wire_type, sub)?;
            }
            11 => {
                self.auto_model_selected_display_message = Some(reader.read_string(11, wire_type)?);
            }
            12 => {
                self.named_model_selected_display_message =
                    Some(reader.read_string(12, wire_type)?);
            }
            13 => self
                .auto_bucket_models
                .push(reader.read_string(13, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetGrokBotUsageBreakdownRequest` (`1: optional int32 enterprise_team_id`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetGrokBotUsageBreakdownRequest {
    pub enterprise_team_id: Option<i32>,
}

impl ProtoMessage for GetGrokBotUsageBreakdownRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_i32(1, self.enterprise_team_id);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.enterprise_team_id = Some(reader.read_i32(1, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUsageSourceCents` (`1: day_ms`, `2: source`, `3: cents`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUsageSourceCents {
    pub day_ms: i64,
    pub source: GrokBotUsageSource,
    pub cents: i64,
}

impl ProtoMessage for GrokBotUsageSourceCents {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.day_ms);
        writer.write_enum(2, self.source);
        writer.write_i64(3, self.cents);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.day_ms = reader.read_i64(1, wire_type)?,
            2 => self.source = reader.read_enum(2, wire_type)?,
            3 => self.cents = reader.read_i64(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUsageBotCents` (`1: day_ms`, `2: optional bot_id`, `3: cents`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUsageBotCents {
    pub day_ms: i64,
    pub bot_id: Option<String>,
    pub cents: i64,
}

impl ProtoMessage for GrokBotUsageBotCents {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.day_ms);
        writer.write_opt_string(2, self.bot_id.as_deref());
        writer.write_i64(3, self.cents);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.day_ms = reader.read_i64(1, wire_type)?,
            2 => self.bot_id = Some(reader.read_string(2, wire_type)?),
            3 => self.cents = reader.read_i64(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUsageCentsSplits` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUsageCentsSplits {
    pub period_start_ms: i64,
    pub period_end_ms: i64,
    pub by_source: Vec<GrokBotUsageSourceCents>,
    pub by_bot: Vec<GrokBotUsageBotCents>,
}

impl ProtoMessage for GrokBotUsageCentsSplits {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.period_start_ms);
        writer.write_i64(2, self.period_end_ms);
        writer.write_repeated_message(3, &self.by_source);
        writer.write_repeated_message(4, &self.by_bot);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.period_start_ms = reader.read_i64(1, wire_type)?,
            2 => self.period_end_ms = reader.read_i64(2, wire_type)?,
            3 => self.by_source.push(reader.read_message(3, wire_type)?),
            4 => self.by_bot.push(reader.read_message(4, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUsageSourcePpm` (`1: day_ms`, `2: source`, `3: ppm`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUsageSourcePpm {
    pub day_ms: i64,
    pub source: GrokBotUsageSource,
    pub ppm: i32,
}

impl ProtoMessage for GrokBotUsageSourcePpm {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.day_ms);
        writer.write_enum(2, self.source);
        writer.write_i32(3, self.ppm);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.day_ms = reader.read_i64(1, wire_type)?,
            2 => self.source = reader.read_enum(2, wire_type)?,
            3 => self.ppm = reader.read_i32(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUsageBotPpm` (`1: day_ms`, `2: optional bot_id`, `3: ppm`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUsageBotPpm {
    pub day_ms: i64,
    pub bot_id: Option<String>,
    pub ppm: i32,
}

impl ProtoMessage for GrokBotUsageBotPpm {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.day_ms);
        writer.write_opt_string(2, self.bot_id.as_deref());
        writer.write_i32(3, self.ppm);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.day_ms = reader.read_i64(1, wire_type)?,
            2 => self.bot_id = Some(reader.read_string(2, wire_type)?),
            3 => self.ppm = reader.read_i32(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GrokBotUsagePpmSplits` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrokBotUsagePpmSplits {
    pub period_start_ms: i64,
    pub period_end_ms: i64,
    pub by_source: Vec<GrokBotUsageSourcePpm>,
    pub by_bot: Vec<GrokBotUsageBotPpm>,
}

impl ProtoMessage for GrokBotUsagePpmSplits {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.period_start_ms);
        writer.write_i64(2, self.period_end_ms);
        writer.write_repeated_message(3, &self.by_source);
        writer.write_repeated_message(4, &self.by_bot);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.period_start_ms = reader.read_i64(1, wire_type)?,
            2 => self.period_end_ms = reader.read_i64(2, wire_type)?,
            3 => self.by_source.push(reader.read_message(3, wire_type)?),
            4 => self.by_bot.push(reader.read_message(4, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `oneof breakdown` inside `GetGrokBotUsageBreakdownResponse`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrokBotUsageBreakdownPayload {
    BilledCents(GrokBotUsageCentsSplits),
    WeeklyLimitPpm(GrokBotUsagePpmSplits),
    BillingCyclePpm(GrokBotUsagePpmSplits),
}

/// `aiserver.v1.GetGrokBotUsageBreakdownResponse` (`1: billed_cents`, `2: weekly_limit_ppm`, `3: billing_cycle_ppm`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GetGrokBotUsageBreakdownResponse {
    pub breakdown: Option<GrokBotUsageBreakdownPayload>,
}

impl ProtoMessage for GetGrokBotUsageBreakdownResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        match &self.breakdown {
            Some(GrokBotUsageBreakdownPayload::BilledCents(v)) => writer.write_message(1, v),
            Some(GrokBotUsageBreakdownPayload::WeeklyLimitPpm(v)) => writer.write_message(2, v),
            Some(GrokBotUsageBreakdownPayload::BillingCyclePpm(v)) => writer.write_message(3, v),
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
                self.breakdown = Some(GrokBotUsageBreakdownPayload::BilledCents(
                    reader.read_message(1, wire_type)?,
                ));
            }
            2 => {
                self.breakdown = Some(GrokBotUsageBreakdownPayload::WeeklyLimitPpm(
                    reader.read_message(2, wire_type)?,
                ));
            }
            3 => {
                self.breakdown = Some(GrokBotUsageBreakdownPayload::BillingCyclePpm(
                    reader.read_message(3, wire_type)?,
                ));
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

// ============================================================================
// GetSandUsageStatus & GetSandAccessStatus
// ============================================================================

/// `aiserver.v1.GetSandUsageStatusRequest` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetSandUsageStatusRequest;

impl ProtoMessage for GetSandUsageStatusRequest {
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

/// `aiserver.v1.SandOnDemandSettings` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SandOnDemandSettings {
    pub visible: bool,
    pub eligible: bool,
    pub enabled: bool,
    pub dashboard_url: String,
}

impl ProtoMessage for SandOnDemandSettings {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.visible);
        writer.write_bool(2, self.eligible);
        writer.write_bool(3, self.enabled);
        writer.write_string(4, &self.dashboard_url);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.visible = reader.read_bool(1, wire_type)?,
            2 => self.eligible = reader.read_bool(2, wire_type)?,
            3 => self.enabled = reader.read_bool(3, wire_type)?,
            4 => self.dashboard_url = reader.read_string(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SandUpgradeOption` (`1: show`, `2: reason`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandUpgradeOption {
    pub show: bool,
    pub reason: SandUpgradeOptionReason,
}

impl ProtoMessage for SandUpgradeOption {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.show);
        writer.write_enum(2, self.reason);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.show = reader.read_bool(1, wire_type)?,
            2 => self.reason = reader.read_enum(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SandPlanUpgrade` (`1: plan_name`, `2: plan_id`, `3: url`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SandPlanUpgrade {
    pub plan_name: String,
    pub plan_id: String,
    pub url: String,
}

impl ProtoMessage for SandPlanUpgrade {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.plan_name);
        writer.write_string(2, &self.plan_id);
        writer.write_string(3, &self.url);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.plan_name = reader.read_string(1, wire_type)?,
            2 => self.plan_id = reader.read_string(2, wire_type)?,
            3 => self.url = reader.read_string(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SandTrialCredits` (`1: remaining_cents`, `2: total_cents`, `3: expires_at`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandTrialCredits {
    pub remaining_cents: i64,
    pub total_cents: i64,
    pub expires_at: Option<ProtoTimestamp>,
}

impl ProtoMessage for SandTrialCredits {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.remaining_cents);
        writer.write_i64(2, self.total_cents);
        writer.write_opt_message(3, self.expires_at.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.remaining_cents = reader.read_i64(1, wire_type)?,
            2 => self.total_cents = reader.read_i64(2, wire_type)?,
            3 => {
                let sub = self.expires_at.get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(3, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SandAdditionalUsageLimit` (tags `1..=4`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandAdditionalUsageLimit {
    pub state: SandAdditionalUsageLimitState,
    pub limit_cents: Option<i64>,
    pub spent_cents: Option<i64>,
    pub resets_at: Option<ProtoTimestamp>,
}

impl ProtoMessage for SandAdditionalUsageLimit {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.state);
        writer.write_opt_i64(2, self.limit_cents);
        writer.write_opt_i64(3, self.spent_cents);
        writer.write_opt_message(4, self.resets_at.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.state = reader.read_enum(1, wire_type)?,
            2 => self.limit_cents = Some(reader.read_i64(2, wire_type)?),
            3 => self.spent_cents = Some(reader.read_i64(3, wire_type)?),
            4 => {
                let sub = self.resets_at.get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(4, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SandFreeTierStatus` (`1: standing`, `2: weekly_cap_cents`, `3: surface`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SandFreeTierStatus {
    pub standing: SandFreeTierStanding,
    pub weekly_cap_cents: i64,
    pub surface: String,
}

impl ProtoMessage for SandFreeTierStatus {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.standing);
        writer.write_i64(2, self.weekly_cap_cents);
        writer.write_string(3, &self.surface);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.standing = reader.read_enum(1, wire_type)?,
            2 => self.weekly_cap_cents = reader.read_i64(2, wire_type)?,
            3 => self.surface = reader.read_string(3, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.SandPlanStanding` (tags `1..=6`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SandPlanStanding {
    pub holder: SandPlanHolder,
    pub payment_failed: bool,
    pub payment_due_by: Option<ProtoTimestamp>,
    pub set_to_cancel: bool,
    pub ends_at: Option<ProtoTimestamp>,
    pub billing_place: SandPlanBillingPlace,
}

impl ProtoMessage for SandPlanStanding {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.holder);
        writer.write_bool(2, self.payment_failed);
        writer.write_opt_message(3, self.payment_due_by.as_ref());
        writer.write_bool(4, self.set_to_cancel);
        writer.write_opt_message(5, self.ends_at.as_ref());
        writer.write_enum(6, self.billing_place);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.holder = reader.read_enum(1, wire_type)?,
            2 => self.payment_failed = reader.read_bool(2, wire_type)?,
            3 => {
                let sub = self
                    .payment_due_by
                    .get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(3, wire_type, sub)?;
            }
            4 => self.set_to_cancel = reader.read_bool(4, wire_type)?,
            5 => {
                let sub = self.ends_at.get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(5, wire_type, sub)?;
            }
            6 => self.billing_place = reader.read_enum(6, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetSandUsageStatusResponse` (exact tags `1..=34, 40..=44` from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GetSandUsageStatusResponse {
    pub current_period_start: Option<ProtoTimestamp>,
    pub next_reset_timestamp_utc: Option<ProtoTimestamp>,
    pub usage_percent: Option<f64>,
    pub included_limit_zero: bool,
    pub available_banked_reset_count: i64,
    pub uses_pooled_enterprise_allowance: bool,
    pub has_available_usage: bool,
    pub has_non_zero_included_limit: bool,
    pub sand_trial_expires_at: Option<ProtoTimestamp>,
    pub sand_trial_cancelable: bool,
    pub on_demand_settings: Option<SandOnDemandSettings>,
    pub included_usage_super_grok_plan: Option<String>,
    pub grok_plan_label: Option<String>,
    pub is_team_seat: bool,
    pub cursor_plan_name: String,
    pub is_unified: bool,
    pub billing_brand: SandBillingBrand,
    pub unified_billing_url: Option<String>,
    pub account_merge_pausing_bots: bool,
    pub unify_pending_merge_unread: bool,
    pub next_banked_reset_redeem_at: Option<ProtoTimestamp>,
    pub upgrade_option: Option<SandUpgradeOption>,
    pub prepaid_available_cents: Option<i64>,
    pub prepaid_balance_unknown: bool,
    pub managed_by_team_admin: bool,
    pub plan_upgrades: Vec<SandPlanUpgrade>,
    pub would_refuse_send: Option<bool>,
    pub sand_trial_credits: Option<SandTrialCredits>,
    pub sends_past_limit: Option<bool>,
    pub additional_usage_limit: Option<SandAdditionalUsageLimit>,
    pub additional_usage_limit_unknown: bool,
    pub free_tier: Option<SandFreeTierStatus>,
    pub plan_standing: Option<SandPlanStanding>,
}

impl ProtoMessage for GetSandUsageStatusResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_opt_message(1, self.current_period_start.as_ref());
        writer.write_opt_message(2, self.next_reset_timestamp_utc.as_ref());
        writer.write_opt_f64(3, self.usage_percent);
        writer.write_bool(4, self.included_limit_zero);
        writer.write_i64(5, self.available_banked_reset_count);
        writer.write_bool(6, self.uses_pooled_enterprise_allowance);
        writer.write_bool(7, self.has_available_usage);
        writer.write_bool(8, self.has_non_zero_included_limit);
        writer.write_opt_message(10, self.sand_trial_expires_at.as_ref());
        writer.write_bool(11, self.sand_trial_cancelable);
        writer.write_opt_message(13, self.on_demand_settings.as_ref());
        writer.write_opt_string(14, self.included_usage_super_grok_plan.as_deref());
        writer.write_opt_string(15, self.grok_plan_label.as_deref());
        writer.write_bool(16, self.is_team_seat);
        writer.write_string(17, &self.cursor_plan_name);
        writer.write_bool(18, self.is_unified);
        writer.write_enum(19, self.billing_brand);
        writer.write_opt_string(21, self.unified_billing_url.as_deref());
        writer.write_bool(24, self.account_merge_pausing_bots);
        writer.write_bool(25, self.unify_pending_merge_unread);
        writer.write_opt_message(26, self.next_banked_reset_redeem_at.as_ref());
        writer.write_opt_message(27, self.upgrade_option.as_ref());
        writer.write_opt_i64(28, self.prepaid_available_cents);
        writer.write_bool(29, self.prepaid_balance_unknown);
        writer.write_bool(30, self.managed_by_team_admin);
        writer.write_repeated_message(31, &self.plan_upgrades);
        writer.write_opt_bool(32, self.would_refuse_send);
        writer.write_opt_message(33, self.sand_trial_credits.as_ref());
        writer.write_opt_bool(34, self.sends_past_limit);
        writer.write_opt_message(40, self.additional_usage_limit.as_ref());
        writer.write_bool(41, self.additional_usage_limit_unknown);
        writer.write_opt_message(42, self.free_tier.as_ref());
        writer.write_opt_message(44, self.plan_standing.as_ref());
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
                    .current_period_start
                    .get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(1, wire_type, sub)?;
            }
            2 => {
                let sub = self
                    .next_reset_timestamp_utc
                    .get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(2, wire_type, sub)?;
            }
            3 => self.usage_percent = Some(reader.read_f64(3, wire_type)?),
            4 => self.included_limit_zero = reader.read_bool(4, wire_type)?,
            5 => self.available_banked_reset_count = reader.read_i64(5, wire_type)?,
            6 => self.uses_pooled_enterprise_allowance = reader.read_bool(6, wire_type)?,
            7 => self.has_available_usage = reader.read_bool(7, wire_type)?,
            8 => self.has_non_zero_included_limit = reader.read_bool(8, wire_type)?,
            10 => {
                let sub = self
                    .sand_trial_expires_at
                    .get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(10, wire_type, sub)?;
            }
            11 => self.sand_trial_cancelable = reader.read_bool(11, wire_type)?,
            13 => {
                let sub = self
                    .on_demand_settings
                    .get_or_insert_with(SandOnDemandSettings::default);
                reader.merge_message(13, wire_type, sub)?;
            }
            14 => self.included_usage_super_grok_plan = Some(reader.read_string(14, wire_type)?),
            15 => self.grok_plan_label = Some(reader.read_string(15, wire_type)?),
            16 => self.is_team_seat = reader.read_bool(16, wire_type)?,
            17 => self.cursor_plan_name = reader.read_string(17, wire_type)?,
            18 => self.is_unified = reader.read_bool(18, wire_type)?,
            19 => self.billing_brand = reader.read_enum(19, wire_type)?,
            21 => self.unified_billing_url = Some(reader.read_string(21, wire_type)?),
            24 => self.account_merge_pausing_bots = reader.read_bool(24, wire_type)?,
            25 => self.unify_pending_merge_unread = reader.read_bool(25, wire_type)?,
            26 => {
                let sub = self
                    .next_banked_reset_redeem_at
                    .get_or_insert_with(ProtoTimestamp::default);
                reader.merge_message(26, wire_type, sub)?;
            }
            27 => {
                let sub = self
                    .upgrade_option
                    .get_or_insert_with(SandUpgradeOption::default);
                reader.merge_message(27, wire_type, sub)?;
            }
            28 => self.prepaid_available_cents = Some(reader.read_i64(28, wire_type)?),
            29 => self.prepaid_balance_unknown = reader.read_bool(29, wire_type)?,
            30 => self.managed_by_team_admin = reader.read_bool(30, wire_type)?,
            31 => self.plan_upgrades.push(reader.read_message(31, wire_type)?),
            32 => self.would_refuse_send = Some(reader.read_bool(32, wire_type)?),
            33 => {
                let sub = self
                    .sand_trial_credits
                    .get_or_insert_with(SandTrialCredits::default);
                reader.merge_message(33, wire_type, sub)?;
            }
            34 => self.sends_past_limit = Some(reader.read_bool(34, wire_type)?),
            40 => {
                let sub = self
                    .additional_usage_limit
                    .get_or_insert_with(SandAdditionalUsageLimit::default);
                reader.merge_message(40, wire_type, sub)?;
            }
            41 => self.additional_usage_limit_unknown = reader.read_bool(41, wire_type)?,
            42 => {
                let sub = self
                    .free_tier
                    .get_or_insert_with(SandFreeTierStatus::default);
                reader.merge_message(42, wire_type, sub)?;
            }
            44 => {
                let sub = self
                    .plan_standing
                    .get_or_insert_with(SandPlanStanding::default);
                reader.merge_message(44, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetSandAccessStatusRequest` (empty).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetSandAccessStatusRequest;

impl ProtoMessage for GetSandAccessStatusRequest {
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

/// `aiserver.v1.SandUnifiedAccessPaywall` (tags `1..=4`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SandUnifiedAccessPaywall {
    pub title: String,
    pub body: String,
    pub action_label: String,
    pub href: String,
}

impl ProtoMessage for SandUnifiedAccessPaywall {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.title);
        writer.write_string(2, &self.body);
        writer.write_string(3, &self.action_label);
        writer.write_string(4, &self.href);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.title = reader.read_string(1, wire_type)?,
            2 => self.body = reader.read_string(2, wire_type)?,
            3 => self.action_label = reader.read_string(3, wire_type)?,
            4 => self.href = reader.read_string(4, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.GetSandAccessStatusResponse` (exact tags `1..=4, 6, 7, 9..=13, 15, 18, 20, 22, 24, 25` from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GetSandAccessStatusResponse {
    pub state: SandAccessState,
    pub purchase_channel: SandPurchaseChannel,
    pub block_reason: SandAccessBlockReason,
    pub purchasable_tiers: Vec<String>,
    pub is_paid_trial_plan: Option<bool>,
    pub unpaid_admin_needs_paid_seat: bool,
    pub privacy_disclaimer_required: bool,
    pub can_skip_onboarding: bool,
    pub pro_and_super_grok_plans_grant_access: bool,
    pub is_unified: bool,
    pub billing_brand: SandBillingBrand,
    pub unified_access_paywall: Option<SandUnifiedAccessPaywall>,
    pub speech_ui_hidden: bool,
    pub grok_connectors_only: bool,
    pub grok_connectors_only_allows: Vec<String>,
    pub grok_connectors_only_team_plugins: bool,
    pub free_tier: Option<SandFreeTierStatus>,
}

impl ProtoMessage for GetSandAccessStatusResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.state);
        writer.write_enum(2, self.purchase_channel);
        writer.write_enum(3, self.block_reason);
        writer.write_repeated_string(4, &self.purchasable_tiers);
        writer.write_opt_bool(6, self.is_paid_trial_plan);
        writer.write_bool(7, self.unpaid_admin_needs_paid_seat);
        writer.write_bool(9, self.privacy_disclaimer_required);
        writer.write_bool(10, self.can_skip_onboarding);
        writer.write_bool(11, self.pro_and_super_grok_plans_grant_access);
        writer.write_bool(12, self.is_unified);
        writer.write_enum(13, self.billing_brand);
        writer.write_opt_message(15, self.unified_access_paywall.as_ref());
        writer.write_bool(18, self.speech_ui_hidden);
        writer.write_bool(20, self.grok_connectors_only);
        writer.write_repeated_string(22, &self.grok_connectors_only_allows);
        writer.write_bool(24, self.grok_connectors_only_team_plugins);
        writer.write_opt_message(25, self.free_tier.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.state = reader.read_enum(1, wire_type)?,
            2 => self.purchase_channel = reader.read_enum(2, wire_type)?,
            3 => self.block_reason = reader.read_enum(3, wire_type)?,
            4 => self
                .purchasable_tiers
                .push(reader.read_string(4, wire_type)?),
            6 => self.is_paid_trial_plan = Some(reader.read_bool(6, wire_type)?),
            7 => self.unpaid_admin_needs_paid_seat = reader.read_bool(7, wire_type)?,
            9 => self.privacy_disclaimer_required = reader.read_bool(9, wire_type)?,
            10 => self.can_skip_onboarding = reader.read_bool(10, wire_type)?,
            11 => self.pro_and_super_grok_plans_grant_access = reader.read_bool(11, wire_type)?,
            12 => self.is_unified = reader.read_bool(12, wire_type)?,
            13 => self.billing_brand = reader.read_enum(13, wire_type)?,
            15 => {
                let sub = self
                    .unified_access_paywall
                    .get_or_insert_with(SandUnifiedAccessPaywall::default);
                reader.merge_message(15, wire_type, sub)?;
            }
            18 => self.speech_ui_hidden = reader.read_bool(18, wire_type)?,
            20 => self.grok_connectors_only = reader.read_bool(20, wire_type)?,
            22 => self
                .grok_connectors_only_allows
                .push(reader.read_string(22, wire_type)?),
            24 => self.grok_connectors_only_team_plugins = reader.read_bool(24, wire_type)?,
            25 => {
                let sub = self
                    .free_tier
                    .get_or_insert_with(SandFreeTierStatus::default);
                reader.merge_message(25, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

impl_proto_inherent!(
    GetMeRequest,
    UnificationStatus,
    ViewerContext,
    GetMeResponse,
    GetUserPrivacyModeRequest,
    GetUserPrivacyModeResponse,
    GetCurrentPeriodUsageRequest,
    CurrentPeriodPlanUsage,
    CurrentPeriodSpendLimitUsage,
    FreeBestOfNPromotion,
    GetCurrentPeriodUsageResponse,
    GetGrokBotUsageBreakdownRequest,
    GrokBotUsageSourceCents,
    GrokBotUsageBotCents,
    GrokBotUsageCentsSplits,
    GrokBotUsageSourcePpm,
    GrokBotUsageBotPpm,
    GrokBotUsagePpmSplits,
    GetGrokBotUsageBreakdownResponse,
    GetSandUsageStatusRequest,
    SandOnDemandSettings,
    SandUpgradeOption,
    SandPlanUpgrade,
    SandTrialCredits,
    SandAdditionalUsageLimit,
    SandFreeTierStatus,
    SandPlanStanding,
    GetSandUsageStatusResponse,
    GetSandAccessStatusRequest,
    SandUnifiedAccessPaywall,
    GetSandAccessStatusResponse,
);
