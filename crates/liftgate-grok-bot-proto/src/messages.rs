//! Protobuf v3 message and enum codecs for `aiserver.v1.{GrokBotService, AiService, DashboardService}`,
//! cross-checked against `Grok Bot.app` v1.9.0 (`dist/electron-main/proto.cjs`).

mod ai;
mod common;
mod dashboard;
mod grok_bot_agents;
mod grok_bot_streams;

pub use ai::*;
pub use common::*;
pub use dashboard::*;
pub use grok_bot_agents::*;
pub use grok_bot_streams::*;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use bytes::Bytes;

    use crate::{
        desktop_mcp::{
            DEFAULT_VIRTUAL_MCP_CONFIG_JSON, DesktopMcpContentBlock, DesktopMcpOp, DesktopMcpResult,
        },
        transcript::TranscriptEntryBody,
    };

    use super::*;

    #[test]
    fn optional_messages_merge_duplicate_subfields_and_empty_messages_validate_unknown_fields() {
        // Two occurrences of current_period_start merge the seconds and nanos fields.
        let bytes = [0x0a, 0x02, 0x08, 0x01, 0x0a, 0x02, 0x10, 0x02];
        let decoded = GetSandUsageStatusResponse::decode(&bytes).expect("timestamp");
        assert_eq!(
            decoded.current_period_start,
            Some(ProtoTimestamp {
                seconds: 1,
                nanos: 2
            })
        );
        assert!(GetSandUsageStatusRequest::encode(&GetSandUsageStatusRequest).is_empty());
        assert_eq!(
            GetSandUsageStatusRequest::decode(&[0x08, 0x01]),
            Ok(GetSandUsageStatusRequest)
        );
        assert!(GetSandUsageStatusRequest::decode(&[0x08]).is_err());
    }

    #[test]
    fn grok_bot_agent_creation_and_send_message_roundtrip_exact_field_tags() {
        let caps = GetGrokBotRuntimeCapabilitiesResponse {
            capabilities: Some(GrokBotRuntimeCapabilities {
                durable_identity_enabled: true,
                durable_identity_writes_enabled: false,
                temporal_creation_enabled: true,
                agent_messaging_enabled: true,
                server_rooms_enabled: false,
                helper_and_dev_creation_enabled: true,
                room_member_registration_enabled: false,
            }),
        };
        assert_eq!(
            GetGrokBotRuntimeCapabilitiesResponse::decode(&caps.encode()).expect("decode caps"),
            caps
        );

        let create_req = CreateGrokBotAgentRequest {
            name: "Liftgate Bridge".to_owned(),
            agent_id: "agent-uuid-1".to_owned(),
            harness: GrokBotAgentHarnessKind::Temporal,
            kickstart_requested: Some(false),
            introduction_suppressed: Some(true),
            create_intent: GrokBotAgentCreateIntent::Fresh,
            create_caller: GrokBotAgentCreateCaller::ProductCreate,
            visibility: Some(GrokBotAgentVisibility::Owner),
            ..CreateGrokBotAgentRequest::default()
        };
        let encoded_create = create_req.encode();
        // `kickstart_requested: Some(false)` (tag 10, wire varint = 0x50, val 0x00) must be explicitly present!
        assert!(encoded_create.windows(2).any(|w| w == [0x50, 0x00]));
        assert_eq!(
            CreateGrokBotAgentRequest::decode(&encoded_create).expect("decode create"),
            create_req
        );

        let hide_req = SetGrokBotAgentClientStateRequest {
            agent_id: "agent-uuid-1".to_owned(),
            notifications_enabled: Some(false),
            hidden_from_sidebar: Some(true),
            ..SetGrokBotAgentClientStateRequest::default()
        };
        assert_eq!(
            SetGrokBotAgentClientStateRequest::decode(&hide_req.encode()).expect("decode hide"),
            hide_req
        );

        let send_req = SendGrokBotUserMessageRequest {
            agent_id: "agent-uuid-1".to_owned(),
            message_id: "msg-uuid-1".to_owned(),
            text: "Fix compiler warning".to_owned(),
            sent_at_ms: 1_765_000_000_000,
            attachment_paths: vec!["store://att/1.png".to_owned()],
            attachment_names: vec!["1.png".to_owned()],
            source: GrokBotClientSurface::Desktop,
            mcp_config_json: Some(DEFAULT_VIRTUAL_MCP_CONFIG_JSON.to_owned()),
            session_id: "sess-uuid-99".to_owned(),
            machine_id: Some("machine-abc".to_owned()),
            initiator: GrokBotUserMessageInitiator::User,
            send_source: GrokBotSendSource::Chat,
            reply_quote: Some("earlier line".to_owned()),
            developer_mode: Some(true),
            ..SendGrokBotUserMessageRequest::default()
        };
        assert_eq!(
            SendGrokBotUserMessageRequest::decode(&send_req.encode()).expect("decode send_req"),
            send_req
        );

        let send_resp = SendGrokBotUserMessageResponse {
            dispatched: false,
            mode: GrokBotTemporalHarnessMode::Live,
            workflow_id: None,
            delivery: GrokBotUserMessageDelivery::Refused,
            refusal: Some(GrokBotHarnessRefusal {
                failure_code: "FREE_TIER_BUSY".to_owned(),
                message: "Capacity temporarily full".to_owned(),
            }),
            task_id: None,
        };
        assert_eq!(
            SendGrokBotUserMessageResponse::decode(&send_resp.encode()).expect("decode send_resp"),
            send_resp
        );
        let del_req = DeleteGrokBotAgentRequest {
            id: "agent-uuid-1".to_owned(),
        };
        assert_eq!(
            DeleteGrokBotAgentRequest::decode(&del_req.encode()).expect("decode delete"),
            del_req
        );

        let plugins_req = SetGrokBotAgentPluginsRequest {
            agent_id: "agent-uuid-1".to_owned(),
            plugins: vec![
                GrokBotAgentPluginEntry {
                    source: Some(GrokBotAgentPluginSource::Inline(GrokBotAgentInlinePlugin {
                        name: "lg".to_owned(),
                        display_name: "Liftgate".to_owned(),
                        description: "Liftgate client tool bridge".to_owned(),
                        mcp_config_json: DEFAULT_VIRTUAL_MCP_CONFIG_JSON.to_owned(),
                    })),
                },
                GrokBotAgentPluginEntry {
                    source: Some(GrokBotAgentPluginSource::PluginId(42)),
                },
                GrokBotAgentPluginEntry {
                    source: Some(GrokBotAgentPluginSource::ConfigUpdate(
                        GrokBotAgentPluginConfigUpdate {
                            plugin_id: 99,
                            mcp_config_json: "{}".to_owned(),
                        },
                    )),
                },
            ],
        };
        assert_eq!(
            SetGrokBotAgentPluginsRequest::decode(&plugins_req.encode()).expect("decode plugins"),
            plugins_req
        );

        let skill_req = AddGrokBotAgentSkillRequest {
            agent_id: "agent-uuid-1".to_owned(),
            name: Some("coding-engine".to_owned()),
            description: Some("Strict coding harness contract".to_owned()),
            content: "Follow <developer_instructions> strictly.".to_owned(),
        };
        assert_eq!(
            AddGrokBotAgentSkillRequest::decode(&skill_req.encode()).expect("decode skill"),
            skill_req
        );
    }

    #[test]
    fn transcript_watch_frames_and_user_computer_mcp_tunnel_roundtrip() {
        // WatchGrokBotTranscripts frames: connected (1), rows (2), agent_state (6), turn_failed (9), reply_preview (14)
        let preview_frame = GrokBotTranscriptWatchFrame {
            frame: Some(GrokBotTranscriptWatchPayload::ReplyPreview(
                GrokBotTranscriptWatchReplyPreview {
                    agent_id: "agent-1".to_owned(),
                    session_id: "sess-1".to_owned(),
                    entry_id: "entry-7".to_owned(),
                    seq: 12,
                    text: "Streaming prefix...".to_owned(),
                    withdrawn: false,
                    timestamp_ms: 100,
                    expires_at_ms: 200,
                },
            )),
        };
        // Tag 14 LengthDelimited = (14 << 3) | 2 = 114 = 0x72
        let preview_bytes = preview_frame.encode();
        assert_eq!(preview_bytes.first().copied(), Some(0x72));
        assert_eq!(
            GrokBotTranscriptWatchFrame::decode(&preview_bytes).expect("decode preview"),
            preview_frame
        );

        let rows_frame = GrokBotTranscriptWatchFrame {
            frame: Some(GrokBotTranscriptWatchPayload::Rows(
                GrokBotTranscriptWatchRows {
                    agent_id: "agent-1".to_owned(),
                    generation: 1,
                    entries: vec![GrokBotTranscriptEntry {
                        seq: 42,
                        entry_kind: "send-message".to_owned(),
                        body: Some(Bytes::from_static(
                            br#"{"id":"entry-7","kind":"send-message","streaming":false,"message":{"type":"text","content":"Done."}}"#,
                        )),
                        blob_hash: None,
                        updated_seq: 43,
                        entry_id: Some("entry-7".to_owned()),
                        body_omitted: false,
                        task_numbers: vec![1, 2],
                    }],
                    deletes: Vec::new(),
                    replay: false,
                    session_id: "sess-1".to_owned(),
                },
            )),
        };
        let decoded_rows =
            GrokBotTranscriptWatchFrame::decode(&rows_frame.encode()).expect("decode rows");
        assert_eq!(decoded_rows, rows_frame);
        if let Some(GrokBotTranscriptWatchPayload::Rows(r)) = decoded_rows.frame {
            let parsed_body = r.entries[0]
                .decode_body()
                .expect("valid json")
                .expect("present");
            assert!(matches!(parsed_body, TranscriptEntryBody::SendMessage(_)));
            assert_eq!(parsed_body.assistant_text(), Some("Done."));
        } else {
            panic!("expected Rows frame");
        }

        let failed_frame = GrokBotTranscriptWatchFrame {
            frame: Some(GrokBotTranscriptWatchPayload::TurnFailed(
                GrokBotTranscriptWatchTurnFailed {
                    agent_id: "agent-1".to_owned(),
                    session_id: "sess-1".to_owned(),
                    turn_id: "turn-1".to_owned(),
                    code: GrokBotTurnFailureCode::FreeTierUpgradeRequired,
                    summary: "Upgrade required".to_owned(),
                    failed_at_ms: 999,
                    error_details: Some(ErrorDetails {
                        error: ErrorDetailsCode::FreeTierUpgradeRequired,
                        details: Some(CustomErrorDetails {
                            title: "Limit".to_owned(),
                            detail: "Free tier limit reached".to_owned(),
                            is_retryable: Some(false),
                            ..CustomErrorDetails::default()
                        }),
                        is_expected: Some(true),
                    }),
                    account: GrokBotTurnFailureAccount::ActingUser,
                },
            )),
        };
        assert_eq!(
            GrokBotTranscriptWatchFrame::decode(&failed_frame.encode()).expect("decode failed"),
            failed_frame
        );

        // User-computer capabilities: verify `desktop_mcp_only()` sets tag 13 = true and tag 6 (shell) = false
        let hello = GrokBotUserComputerHello {
            label: "liftgate".to_owned(),
            supervised: true,
            server_authoritative: true,
            capabilities: Some(GrokBotUserComputerCapabilities::desktop_mcp_only()),
            ..GrokBotUserComputerHello::default()
        };
        let decoded_hello =
            GrokBotUserComputerHello::decode(&hello.encode()).expect("decode hello");
        let caps_back = decoded_hello.capabilities.expect("caps");
        assert_eq!(caps_back.desktop_mcp, Some(true));
        assert_eq!(caps_back.shell, Some(false));
        assert_eq!(caps_back.messages_op, Some(false));
        assert_eq!(caps_back.url_file_transfer, Some(false));

        // PollGrokBotUserComputerRequests -> desktop_mcp_op (tag 15)
        let poll_resp = PollGrokBotUserComputerRequestsResponse {
            requests: vec![GrokBotUserComputerQueuedRequest {
                id: "q-1".to_owned(),
                enqueued_at_ms: 5000,
                frame: Some(GrokBotUserComputerRequestFrame {
                    request_id: "req-mcp-1".to_owned(),
                    frame: Some(GrokBotUserComputerRequestPayload::DesktopMcpOp(
                        GrokBotUserComputerDesktopMcpOp {
                            op_json: r#"{"kind":"call_tool","serverIdentifier":"lg","server":{"command":"liftgate"},"toolName":"read_file","args":{"path":"Cargo.toml"}}"#.to_owned(),
                            approval_id: None,
                            authorized_by_standing: true,
                            authorized_by_approval: false,
                        },
                    )),
                }),
            }],
        };
        let decoded_poll =
            PollGrokBotUserComputerRequestsResponse::decode(&poll_resp.encode()).expect("poll");
        assert_eq!(decoded_poll, poll_resp);
        if let Some(GrokBotUserComputerRequestPayload::DesktopMcpOp(mcp_op)) = decoded_poll.requests
            [0]
        .frame
        .as_ref()
        .and_then(|f| f.frame.as_ref())
        {
            let parsed_op = mcp_op.decode_op().expect("decode_op");
            assert!(matches!(
                parsed_op,
                DesktopMcpOp::CallTool { ref tool_name, .. } if tool_name == "read_file"
            ));
        } else {
            panic!("expected DesktopMcpOp");
        }

        // SubmitGrokBotUserComputerResponses -> desktop_mcp_result (tag 14)
        let submit_req = SubmitGrokBotUserComputerResponsesRequest {
            machine_id: "mach-1".to_owned(),
            credential: "cred-1".to_owned(),
            frames: vec![
                GrokBotUserComputerResponseFrame::desktop_mcp(
                    "req-mcp-1",
                    &DesktopMcpResult::ToolSuccess {
                        content: vec![DesktopMcpContentBlock::Text {
                            text: "[workspace]".to_owned(),
                        }],
                        is_error: None,
                        structured_content: None,
                    },
                )
                .expect("build response frame"),
            ],
        };
        assert_eq!(
            SubmitGrokBotUserComputerResponsesRequest::decode(&submit_req.encode())
                .expect("decode submit"),
            submit_req
        );
    }

    #[test]
    fn ai_service_and_dashboard_service_messages_roundtrip() {
        let mut sub_configs = BTreeMap::new();
        sub_configs.insert(
            "fast".to_owned(),
            FeatureModelConfig {
                default_model: "grok-4.5".to_owned(),
                fallback_models: vec!["grok-4.6".to_owned()],
                best_of_n_default_models: Vec::new(),
            },
        );
        let models_resp = AvailableModelsResponse {
            model_names: vec!["grok-4.5".to_owned(), "grok-4.6".to_owned()],
            models: vec![AvailableModel {
                name: "grok-4.5".to_owned(),
                default_on: true,
                supports_agent: Some(true),
                supports_thinking: Some(true),
                supports_images: Some(true),
                context_token_limit: Some(256_000),
                client_display_name: Some("Grok 4.5".to_owned()),
                vendor: Some(ModelVendor {
                    id: ModelVendorId::Xai,
                    display_name: "xAI".to_owned(),
                }),
                cloud_agent_effort_modes: vec![
                    CloudAgentEffortMode::Standard,
                    CloudAgentEffortMode::Grind,
                ],
                ..AvailableModel::default()
            }],
            use_model_parameters: true,
            subagent_model_configs: sub_configs,
            experimental_model_id: Some("grok-4.6".to_owned()),
            ..AvailableModelsResponse::default()
        };
        assert_eq!(
            AvailableModelsResponse::decode(&models_resp.encode()).expect("decode models"),
            models_resp
        );

        let usage_resp = GetSandUsageStatusResponse {
            current_period_start: Some(ProtoTimestamp::from_unix_ms(1_760_000_000_000)),
            next_reset_timestamp_utc: Some(ProtoTimestamp::from_unix_ms(1_762_592_000_000)),
            usage_percent: Some(37.5),
            has_available_usage: true,
            has_non_zero_included_limit: true,
            grok_plan_label: Some("SuperGrok".to_owned()),
            cursor_plan_name: "Pro".to_owned(),
            is_unified: true,
            billing_brand: SandBillingBrand::Grok,
            prepaid_available_cents: Some(2_500),
            would_refuse_send: Some(false),
            ..GetSandUsageStatusResponse::default()
        };
        assert_eq!(
            GetSandUsageStatusResponse::decode(&usage_resp.encode()).expect("decode usage"),
            usage_resp
        );

        let access_resp = GetSandAccessStatusResponse {
            state: SandAccessState::Granted,
            purchase_channel: SandPurchaseChannel::ManageOnWeb,
            block_reason: SandAccessBlockReason::None,
            can_skip_onboarding: true,
            is_unified: true,
            billing_brand: SandBillingBrand::Grok,
            ..GetSandAccessStatusResponse::default()
        };
        assert_eq!(
            GetSandAccessStatusResponse::decode(&access_resp.encode()).expect("decode access"),
            access_resp
        );

        let me_resp = GetMeResponse {
            auth_id: "google-oauth2|123".to_owned(),
            user_id: 77,
            email: Some("dev@example.com".to_owned()),
            team_id: Some(12),
            membership_type: Some("pro".to_owned()),
            ..GetMeResponse::default()
        };
        assert_eq!(
            GetMeResponse::decode(&me_resp.encode()).expect("decode me"),
            me_resp
        );
    }
}
