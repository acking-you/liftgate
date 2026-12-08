//! `aiserver.v1.AiService` (`AvailableModels`) Protobuf v3 messages and enums.

use std::collections::BTreeMap;

use crate::wire::{ProtoDecodeError, ProtoMessage, ProtoReader, ProtoWriter, WireType};

use super::common::{impl_proto_inherent, proto_enum};

/// Connect RPC path for `AiService/AvailableModels`.
pub const RPC_AVAILABLE_MODELS: &str = "/aiserver.v1.AiService/AvailableModels";

proto_enum! {
    /// `aiserver.v1.AvailableModelsScope`.
    pub enum AvailableModelsScope {
        #[default]
        Unspecified = 0,
        UserAvailable = 1,
        Automations = 2,
        AdminSettingsAllApplicationModels = 3,
    }
}

proto_enum! {
    /// `aiserver.v1.AvailableModelsResponse.DegradationStatus`.
    pub enum ModelDegradationStatus {
        #[default]
        Unspecified = 0,
        Degraded = 1,
        Disabled = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.CloudAgentEffortMode`.
    pub enum CloudAgentEffortMode {
        #[default]
        Unspecified = 0,
        Standard = 1,
        Grind = 2,
    }
}

proto_enum! {
    /// `aiserver.v1.AvailableModelsResponse.ModelVendorId`.
    pub enum ModelVendorId {
        #[default]
        Unspecified = 0,
        Anthropic = 1,
        OpenAi = 2,
        Google = 3,
        Xai = 4,
        Moonshot = 5,
        Cursor = 6,
        Nvidia = 7,
        Zai = 8,
        Meta = 9,
        DeepSeek = 10,
        Alibaba = 11,
        Mistral = 12,
    }
}

/// `aiserver.v1.CloudAgentPersonalScope` (empty marker message).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CloudAgentPersonalScope;

impl ProtoMessage for CloudAgentPersonalScope {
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

/// `oneof scope` inside `CloudAgentRequestScope`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudAgentScopeTarget {
    Personal(CloudAgentPersonalScope),
    TeamId(i32),
}

/// `aiserver.v1.CloudAgentRequestScope` (`1: personal` | `2: int32 team_id`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CloudAgentRequestScope {
    pub scope: Option<CloudAgentScopeTarget>,
}

impl ProtoMessage for CloudAgentRequestScope {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        match &self.scope {
            Some(CloudAgentScopeTarget::Personal(p)) => writer.write_message(1, p),
            Some(CloudAgentScopeTarget::TeamId(id)) => writer.write_raw_i32_field(2, *id),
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
                let p = reader.read_message::<CloudAgentPersonalScope>(1, wire_type)?;
                self.scope = Some(CloudAgentScopeTarget::Personal(p));
            }
            2 => {
                self.scope = Some(CloudAgentScopeTarget::TeamId(
                    reader.read_i32(2, wire_type)?,
                ));
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.ClientLlmGatewayCredential` (`1: string bearer_token`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientLlmGatewayCredential {
    pub bearer_token: String,
}

impl ProtoMessage for ClientLlmGatewayCredential {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.bearer_token);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.bearer_token = reader.read_string(1, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.AvailableModelsRequest` (exact tags `1..=13, 15..=19` from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AvailableModelsRequest {
    pub is_nightly: bool,
    pub include_long_context_models: bool,
    pub exclude_max_named_models: bool,
    pub additional_model_names: Vec<String>,
    pub use_model_parameters: Option<bool>,
    pub include_hidden_models: Option<bool>,
    pub do_not_use_markdown: Option<bool>,
    pub variants_will_be_shown_in_exploded_list: Option<bool>,
    pub for_automations: Option<bool>,
    pub scope: Option<AvailableModelsScope>,
    pub use_react_model_picker: Option<bool>,
    pub use_cloud_agent_effort_modes: Option<bool>,
    pub admin_settings_group_public_id: Option<String>,
    pub use_parameterized_automations_models: Option<bool>,
    pub expected_scope: Option<CloudAgentRequestScope>,
    pub client_llm_gateway_credential: Option<ClientLlmGatewayCredential>,
    pub refresh_llm_gateway_models: Option<bool>,
    pub include_cloud_agent_default_model: Option<bool>,
}

impl ProtoMessage for AvailableModelsRequest {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_bool(1, self.is_nightly);
        writer.write_bool(2, self.include_long_context_models);
        writer.write_bool(3, self.exclude_max_named_models);
        writer.write_repeated_string(4, &self.additional_model_names);
        writer.write_opt_bool(5, self.use_model_parameters);
        writer.write_opt_bool(6, self.include_hidden_models);
        writer.write_opt_bool(7, self.do_not_use_markdown);
        writer.write_opt_bool(8, self.variants_will_be_shown_in_exploded_list);
        writer.write_opt_bool(9, self.for_automations);
        writer.write_opt_enum(10, self.scope);
        writer.write_opt_bool(11, self.use_react_model_picker);
        writer.write_opt_bool(12, self.use_cloud_agent_effort_modes);
        writer.write_opt_string(13, self.admin_settings_group_public_id.as_deref());
        writer.write_opt_bool(15, self.use_parameterized_automations_models);
        writer.write_opt_message(16, self.expected_scope.as_ref());
        writer.write_opt_message(17, self.client_llm_gateway_credential.as_ref());
        writer.write_opt_bool(18, self.refresh_llm_gateway_models);
        writer.write_opt_bool(19, self.include_cloud_agent_default_model);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.is_nightly = reader.read_bool(1, wire_type)?,
            2 => self.include_long_context_models = reader.read_bool(2, wire_type)?,
            3 => self.exclude_max_named_models = reader.read_bool(3, wire_type)?,
            4 => self
                .additional_model_names
                .push(reader.read_string(4, wire_type)?),
            5 => self.use_model_parameters = Some(reader.read_bool(5, wire_type)?),
            6 => self.include_hidden_models = Some(reader.read_bool(6, wire_type)?),
            7 => self.do_not_use_markdown = Some(reader.read_bool(7, wire_type)?),
            8 => {
                self.variants_will_be_shown_in_exploded_list =
                    Some(reader.read_bool(8, wire_type)?);
            }
            9 => self.for_automations = Some(reader.read_bool(9, wire_type)?),
            10 => self.scope = Some(reader.read_enum(10, wire_type)?),
            11 => self.use_react_model_picker = Some(reader.read_bool(11, wire_type)?),
            12 => self.use_cloud_agent_effort_modes = Some(reader.read_bool(12, wire_type)?),
            13 => self.admin_settings_group_public_id = Some(reader.read_string(13, wire_type)?),
            15 => {
                self.use_parameterized_automations_models = Some(reader.read_bool(15, wire_type)?);
            }
            16 => {
                let sub = self
                    .expected_scope
                    .get_or_insert_with(CloudAgentRequestScope::default);
                reader.merge_message(16, wire_type, sub)?;
            }
            17 => {
                let sub = self
                    .client_llm_gateway_credential
                    .get_or_insert_with(ClientLlmGatewayCredential::default);
                reader.merge_message(17, wire_type, sub)?;
            }
            18 => self.refresh_llm_gateway_models = Some(reader.read_bool(18, wire_type)?),
            19 => self.include_cloud_agent_default_model = Some(reader.read_bool(19, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.AvailableModelsResponse.ModelVendor` (`1: id`, `2: display_name`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelVendor {
    pub id: ModelVendorId,
    pub display_name: String,
}

impl ProtoMessage for ModelVendor {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.id);
        writer.write_string(2, &self.display_name);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.id = reader.read_enum(1, wire_type)?,
            2 => self.display_name = reader.read_string(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.AvailableModelsResponse.AvailableModel` (exact tags from `proto.cjs`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AvailableModel {
    pub name: String,
    pub default_on: bool,
    pub is_long_context_only: Option<bool>,
    pub is_chat_only: Option<bool>,
    pub supports_agent: Option<bool>,
    pub degradation_status: Option<ModelDegradationStatus>,
    pub price: Option<f64>,
    pub supports_thinking: Option<bool>,
    pub supports_images: Option<bool>,
    pub supports_auto_context: Option<bool>,
    pub auto_context_max_tokens: Option<i32>,
    pub auto_context_extended_max_tokens: Option<i32>,
    pub supports_max_mode: Option<bool>,
    pub context_token_limit: Option<i32>,
    pub context_token_limit_for_max_mode: Option<i32>,
    pub client_display_name: Option<String>,
    pub server_model_name: Option<String>,
    pub supports_non_max_mode: Option<bool>,
    pub is_recommended_for_background_composer: Option<bool>,
    pub supports_plan_mode: Option<bool>,
    pub is_user_added: Option<bool>,
    pub inputbox_short_model_name: Option<String>,
    pub supports_sandboxing: Option<bool>,
    pub supports_cmd_k: Option<bool>,
    pub only_supports_cmd_k: Option<bool>,
    pub background_composer_sort_order: Option<i32>,
    pub cloud_agent_effort_mode: Option<CloudAgentEffortMode>,
    pub cloud_migrate_to_model: Option<String>,
    pub upgrade_model_id: Option<String>,
    pub is_hidden: Option<bool>,
    pub legacy_slugs: Vec<String>,
    pub id_aliases: Vec<String>,
    pub named_model_section_index: Option<i32>,
    pub tagline: Option<String>,
    pub visible_in_routed_model_view: Option<bool>,
    pub vendor_name: Option<String>,
    pub vendor: Option<ModelVendor>,
    pub default_disabled_in_admin_allowlist: Option<bool>,
    pub cloud_agent_effort_modes: Vec<CloudAgentEffortMode>,
    pub supports_smart_mode_classifier: Option<bool>,
    pub requires_data_retention: Option<bool>,
    pub reason_for_zdr_consent_block: Option<String>,
    pub gateway_published_model_id: Option<String>,
    pub is_early_access: Option<bool>,
    pub is_dev_only: Option<bool>,
}

impl ProtoMessage for AvailableModel {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.name);
        writer.write_bool(2, self.default_on);
        writer.write_opt_bool(3, self.is_long_context_only);
        writer.write_opt_bool(4, self.is_chat_only);
        writer.write_opt_bool(5, self.supports_agent);
        writer.write_opt_enum(6, self.degradation_status);
        writer.write_opt_f64(7, self.price);
        writer.write_opt_bool(9, self.supports_thinking);
        writer.write_opt_bool(10, self.supports_images);
        writer.write_opt_bool(11, self.supports_auto_context);
        writer.write_opt_i32(12, self.auto_context_max_tokens);
        writer.write_opt_i32(13, self.auto_context_extended_max_tokens);
        writer.write_opt_bool(14, self.supports_max_mode);
        writer.write_opt_i32(15, self.context_token_limit);
        writer.write_opt_i32(16, self.context_token_limit_for_max_mode);
        writer.write_opt_string(17, self.client_display_name.as_deref());
        writer.write_opt_string(18, self.server_model_name.as_deref());
        writer.write_opt_bool(19, self.supports_non_max_mode);
        writer.write_opt_bool(21, self.is_recommended_for_background_composer);
        writer.write_opt_bool(22, self.supports_plan_mode);
        writer.write_opt_bool(23, self.is_user_added);
        writer.write_opt_string(24, self.inputbox_short_model_name.as_deref());
        writer.write_opt_bool(25, self.supports_sandboxing);
        writer.write_opt_bool(26, self.supports_cmd_k);
        writer.write_opt_bool(27, self.only_supports_cmd_k);
        writer.write_opt_i32(28, self.background_composer_sort_order);
        writer.write_opt_enum(32, self.cloud_agent_effort_mode);
        writer.write_opt_string(33, self.cloud_migrate_to_model.as_deref());
        writer.write_opt_string(34, self.upgrade_model_id.as_deref());
        writer.write_opt_bool(35, self.is_hidden);
        writer.write_repeated_string(36, &self.legacy_slugs);
        writer.write_repeated_string(37, &self.id_aliases);
        writer.write_opt_i32(38, self.named_model_section_index);
        writer.write_opt_string(39, self.tagline.as_deref());
        writer.write_opt_bool(40, self.visible_in_routed_model_view);
        writer.write_opt_string(41, self.vendor_name.as_deref());
        writer.write_opt_message(42, self.vendor.as_ref());
        writer.write_opt_bool(43, self.default_disabled_in_admin_allowlist);
        writer.write_packed_enum(44, &self.cloud_agent_effort_modes);
        writer.write_opt_bool(45, self.supports_smart_mode_classifier);
        writer.write_opt_bool(46, self.requires_data_retention);
        writer.write_opt_string(47, self.reason_for_zdr_consent_block.as_deref());
        writer.write_opt_string(49, self.gateway_published_model_id.as_deref());
        writer.write_opt_bool(50, self.is_early_access);
        writer.write_opt_bool(51, self.is_dev_only);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.name = reader.read_string(1, wire_type)?,
            2 => self.default_on = reader.read_bool(2, wire_type)?,
            3 => self.is_long_context_only = Some(reader.read_bool(3, wire_type)?),
            4 => self.is_chat_only = Some(reader.read_bool(4, wire_type)?),
            5 => self.supports_agent = Some(reader.read_bool(5, wire_type)?),
            6 => self.degradation_status = Some(reader.read_enum(6, wire_type)?),
            7 => self.price = Some(reader.read_f64(7, wire_type)?),
            9 => self.supports_thinking = Some(reader.read_bool(9, wire_type)?),
            10 => self.supports_images = Some(reader.read_bool(10, wire_type)?),
            11 => self.supports_auto_context = Some(reader.read_bool(11, wire_type)?),
            12 => self.auto_context_max_tokens = Some(reader.read_i32(12, wire_type)?),
            13 => self.auto_context_extended_max_tokens = Some(reader.read_i32(13, wire_type)?),
            14 => self.supports_max_mode = Some(reader.read_bool(14, wire_type)?),
            15 => self.context_token_limit = Some(reader.read_i32(15, wire_type)?),
            16 => self.context_token_limit_for_max_mode = Some(reader.read_i32(16, wire_type)?),
            17 => self.client_display_name = Some(reader.read_string(17, wire_type)?),
            18 => self.server_model_name = Some(reader.read_string(18, wire_type)?),
            19 => self.supports_non_max_mode = Some(reader.read_bool(19, wire_type)?),
            21 => {
                self.is_recommended_for_background_composer =
                    Some(reader.read_bool(21, wire_type)?);
            }
            22 => self.supports_plan_mode = Some(reader.read_bool(22, wire_type)?),
            23 => self.is_user_added = Some(reader.read_bool(23, wire_type)?),
            24 => self.inputbox_short_model_name = Some(reader.read_string(24, wire_type)?),
            25 => self.supports_sandboxing = Some(reader.read_bool(25, wire_type)?),
            26 => self.supports_cmd_k = Some(reader.read_bool(26, wire_type)?),
            27 => self.only_supports_cmd_k = Some(reader.read_bool(27, wire_type)?),
            28 => self.background_composer_sort_order = Some(reader.read_i32(28, wire_type)?),
            32 => self.cloud_agent_effort_mode = Some(reader.read_enum(32, wire_type)?),
            33 => self.cloud_migrate_to_model = Some(reader.read_string(33, wire_type)?),
            34 => self.upgrade_model_id = Some(reader.read_string(34, wire_type)?),
            35 => self.is_hidden = Some(reader.read_bool(35, wire_type)?),
            36 => self.legacy_slugs.push(reader.read_string(36, wire_type)?),
            37 => self.id_aliases.push(reader.read_string(37, wire_type)?),
            38 => self.named_model_section_index = Some(reader.read_i32(38, wire_type)?),
            39 => self.tagline = Some(reader.read_string(39, wire_type)?),
            40 => self.visible_in_routed_model_view = Some(reader.read_bool(40, wire_type)?),
            41 => self.vendor_name = Some(reader.read_string(41, wire_type)?),
            42 => {
                let sub = self.vendor.get_or_insert_with(ModelVendor::default);
                reader.merge_message(42, wire_type, sub)?;
            }
            43 => {
                self.default_disabled_in_admin_allowlist = Some(reader.read_bool(43, wire_type)?);
            }
            44 => reader.read_repeated_enum(44, wire_type, &mut self.cloud_agent_effort_modes)?,
            45 => self.supports_smart_mode_classifier = Some(reader.read_bool(45, wire_type)?),
            46 => self.requires_data_retention = Some(reader.read_bool(46, wire_type)?),
            47 => self.reason_for_zdr_consent_block = Some(reader.read_string(47, wire_type)?),
            49 => self.gateway_published_model_id = Some(reader.read_string(49, wire_type)?),
            50 => self.is_early_access = Some(reader.read_bool(50, wire_type)?),
            51 => self.is_dev_only = Some(reader.read_bool(51, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.AvailableModelsResponse.FeatureModelConfig`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeatureModelConfig {
    pub default_model: String,
    pub fallback_models: Vec<String>,
    pub best_of_n_default_models: Vec<String>,
}

impl ProtoMessage for FeatureModelConfig {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.default_model);
        writer.write_repeated_string(2, &self.fallback_models);
        writer.write_repeated_string(3, &self.best_of_n_default_models);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.default_model = reader.read_string(1, wire_type)?,
            2 => self.fallback_models.push(reader.read_string(2, wire_type)?),
            3 => self
                .best_of_n_default_models
                .push(reader.read_string(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.CloudAgentModelSelection.ParameterValue`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudAgentModelParameterValue {
    pub id: String,
    pub value: String,
}

impl ProtoMessage for CloudAgentModelParameterValue {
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

/// `aiserver.v1.CloudAgentModelSelection`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloudAgentModelSelection {
    pub model_id: String,
    pub parameters: Vec<CloudAgentModelParameterValue>,
    pub max_mode: Option<bool>,
}

impl ProtoMessage for CloudAgentModelSelection {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.model_id);
        writer.write_repeated_message(2, &self.parameters);
        writer.write_opt_bool(3, self.max_mode);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.model_id = reader.read_string(1, wire_type)?,
            2 => self.parameters.push(reader.read_message(2, wire_type)?),
            3 => self.max_mode = Some(reader.read_bool(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.AvailableModelsResponse` (exact tags from `proto.cjs`: note `model_names = 1`, `models = 2`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AvailableModelsResponse {
    pub model_names: Vec<String>,
    pub models: Vec<AvailableModel>,
    pub composer_model_config: Option<FeatureModelConfig>,
    pub cmd_k_model_config: Option<FeatureModelConfig>,
    pub background_composer_model_config: Option<FeatureModelConfig>,
    pub plan_execution_model_config: Option<FeatureModelConfig>,
    pub spec_model_config: Option<FeatureModelConfig>,
    pub deep_search_model_config: Option<FeatureModelConfig>,
    pub quick_agent_model_config: Option<FeatureModelConfig>,
    pub use_model_parameters: bool,
    pub disable_unused_models_after_n_hours: Option<i32>,
    pub upgrade_unchanged_models_after_n_hours: Option<i32>,
    pub subagent_model_configs: BTreeMap<String, FeatureModelConfig>,
    pub experimental_model_id: Option<String>,
    pub experimental_model_display_name: Option<String>,
    pub nudge_new_chats_to_auto_optimize_for: Option<String>,
    pub cloud_agent_default_model_selection: Option<CloudAgentModelSelection>,
}

impl ProtoMessage for AvailableModelsResponse {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_repeated_string(1, &self.model_names);
        writer.write_repeated_message(2, &self.models);
        writer.write_opt_message(4, self.composer_model_config.as_ref());
        writer.write_opt_message(5, self.cmd_k_model_config.as_ref());
        writer.write_opt_message(6, self.background_composer_model_config.as_ref());
        writer.write_opt_message(7, self.plan_execution_model_config.as_ref());
        writer.write_opt_message(8, self.spec_model_config.as_ref());
        writer.write_opt_message(9, self.deep_search_model_config.as_ref());
        writer.write_opt_message(10, self.quick_agent_model_config.as_ref());
        writer.write_bool(11, self.use_model_parameters);
        writer.write_opt_i32(12, self.disable_unused_models_after_n_hours);
        writer.write_opt_i32(13, self.upgrade_unchanged_models_after_n_hours);
        writer.write_string_message_map(16, &self.subagent_model_configs);
        writer.write_opt_string(19, self.experimental_model_id.as_deref());
        writer.write_opt_string(20, self.experimental_model_display_name.as_deref());
        writer.write_opt_string(21, self.nudge_new_chats_to_auto_optimize_for.as_deref());
        writer.write_opt_message(22, self.cloud_agent_default_model_selection.as_ref());
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.model_names.push(reader.read_string(1, wire_type)?),
            2 => self.models.push(reader.read_message(2, wire_type)?),
            4 => {
                let sub = self
                    .composer_model_config
                    .get_or_insert_with(FeatureModelConfig::default);
                reader.merge_message(4, wire_type, sub)?;
            }
            5 => {
                let sub = self
                    .cmd_k_model_config
                    .get_or_insert_with(FeatureModelConfig::default);
                reader.merge_message(5, wire_type, sub)?;
            }
            6 => {
                let sub = self
                    .background_composer_model_config
                    .get_or_insert_with(FeatureModelConfig::default);
                reader.merge_message(6, wire_type, sub)?;
            }
            7 => {
                let sub = self
                    .plan_execution_model_config
                    .get_or_insert_with(FeatureModelConfig::default);
                reader.merge_message(7, wire_type, sub)?;
            }
            8 => {
                let sub = self
                    .spec_model_config
                    .get_or_insert_with(FeatureModelConfig::default);
                reader.merge_message(8, wire_type, sub)?;
            }
            9 => {
                let sub = self
                    .deep_search_model_config
                    .get_or_insert_with(FeatureModelConfig::default);
                reader.merge_message(9, wire_type, sub)?;
            }
            10 => {
                let sub = self
                    .quick_agent_model_config
                    .get_or_insert_with(FeatureModelConfig::default);
                reader.merge_message(10, wire_type, sub)?;
            }
            11 => self.use_model_parameters = reader.read_bool(11, wire_type)?,
            12 => {
                self.disable_unused_models_after_n_hours = Some(reader.read_i32(12, wire_type)?);
            }
            13 => {
                self.upgrade_unchanged_models_after_n_hours = Some(reader.read_i32(13, wire_type)?);
            }
            16 => reader.read_string_message_map_entry(
                16,
                wire_type,
                &mut self.subagent_model_configs,
            )?,
            19 => self.experimental_model_id = Some(reader.read_string(19, wire_type)?),
            20 => self.experimental_model_display_name = Some(reader.read_string(20, wire_type)?),
            21 => {
                self.nudge_new_chats_to_auto_optimize_for =
                    Some(reader.read_string(21, wire_type)?);
            }
            22 => {
                let sub = self
                    .cloud_agent_default_model_selection
                    .get_or_insert_with(CloudAgentModelSelection::default);
                reader.merge_message(22, wire_type, sub)?;
            }
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

impl_proto_inherent!(
    CloudAgentPersonalScope,
    CloudAgentRequestScope,
    ClientLlmGatewayCredential,
    AvailableModelsRequest,
    ModelVendor,
    AvailableModel,
    FeatureModelConfig,
    CloudAgentModelParameterValue,
    CloudAgentModelSelection,
    AvailableModelsResponse,
);
