//! Streaming wire codecs for OpenAI /v1/responses, Anthropic /v1/messages, and Google Gemini streamGenerateContent.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use liftgate_types::{
    acp::AcpUsage,
    canonical::{CanonicalMessage, CanonicalPart, CanonicalRole, ReasoningEffort},
    config::ProxyUrl,
    provider::{ProviderDriverKind, is_official_openai_endpoint, openai_base_url},
};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use crate::{
    error::PlatformApiError,
    sse::SseFrame,
    transport::{HttpRequestSpec, HttpSseStream, HttpSseTransport},
};

static NEXT_GEMINI_CALL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Outbound tool definition prepared for a stateless Platform HTTP API.
#[derive(Clone, Debug)]
pub struct NativeWireTool {
    pub name: String,
    pub description: Option<String>,
    pub input_schema: Value,
    /// When true and targeting OpenAI /v1/responses, emits a native freeform custom tool.
    pub is_custom_freeform: bool,
    pub custom_format: Option<Value>,
}

/// Complete single-step turn request passed to a Platform HTTP driver.
#[derive(Clone, Debug)]
pub struct NativeDriverInput {
    pub provider_id: String,
    pub driver: ProviderDriverKind,
    pub endpoint: String,
    pub api_key: Option<String>,
    pub proxy: Option<ProxyUrl>,
    pub force_direct_proxy: bool,
    pub model: String,
    pub effort: Option<ReasoningEffort>,
    pub thinking_disabled: bool,
    pub max_output_tokens: Option<u64>,
    pub system_blocks: Vec<String>,
    pub messages: Vec<CanonicalMessage>,
    pub tools: Vec<NativeWireTool>,
    pub tool_constraints: Option<std::sync::Arc<liftgate_types::canonical::ToolCallConstraints>>,
    pub enable_native_web_search: bool,
    pub enable_native_web_fetch: bool,
    pub hosted_web_policy: liftgate_types::canonical::HostedWebPolicy,
    pub forced_web_tool: Option<&'static str>,
    /// Provider-issued `call_id -> thoughtSignature` map preserved across Gemini tool continuations.
    pub thought_signatures: HashMap<String, String>,
    pub prompt_cache_key: Option<String>,
    pub align_cache_breakpoints: bool,
    pub connect_timeout: Duration,
    pub total_timeout: Duration,
}

/// Metadata describing the serialized HTTP wire request before streaming starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreparedWireMetrics {
    pub wire_body_bytes: usize,
    pub cache_breakpoints_aligned: usize,
    /// The `budget_tokens` of the extended `thinking` the request carried (Anthropic).
    pub thinking_budget: Option<u64>,
}

/// The stop reason of a response the upstream ended for its content filter.
pub const CONTENT_FILTER_STOP_REASON: &str = "content_filter";

/// The smallest output cap the next call of a capped turn may carry, given the thinking budget
/// the turn's last call sent ([`PreparedWireMetrics::thinking_budget`]); with less left, the turn
/// ends at its cap instead. OpenAI's Responses API rejects a `max_output_tokens` below 16, and a
/// call that keeps a thinking budget needs more than that budget plus 1024: with less, it would
/// go out without `thinking`, changing the request (and dropping the cached prefix) mid-turn.
#[must_use]
pub const fn min_continuation_output_tokens(sent_thinking_budget: Option<u64>) -> u64 {
    match sent_thinking_budget {
        Some(budget) => budget.saturating_add(1_025),
        None => 16,
    }
}

/// Normalized streaming event emitted by any stateless Platform HTTP driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeStreamEvent {
    ReasoningDelta(String),
    ThinkingSignatureDelta(String),
    SignedThinkingBlock {
        thinking: String,
        signature: String,
    },
    RedactedThinkingBlock {
        data: String,
    },
    TextDelta(String),
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
        is_custom: bool,
        thought_signature: Option<String>,
    },
    HostedWeb(
        liftgate_provider_stateful::adapters::HostedWebActivity,
        liftgate_provider_activity::Report,
    ),
    /// Provider-side lifecycle or result. Never becomes a caller-executed tool.
    ProviderTool(liftgate_provider_activity::Activity),
    /// The upstream Messages result, or URL Context metadata if the provider omits the document.
    HostedFetchResult {
        id: String,
        url: String,
        content: Value,
    },
    /// The answer text is complete. A Responses snapshot or Gemini grounding
    /// metadata can describe hosted activity after the last text delta.
    AnswerComplete,
    Usage(AcpUsage),
    Completed {
        stop_reason: String,
    },
}

/// The parts of each turn: first the results of tools, then their pictures, then all else.
/// Anthropic and Gemini want the results right behind the calls. But Codex puts there what its tool
/// hooks add, and between two results there can be a picture, or the note for an old one. What
/// leaves its result comes with a line that says which one it was.
fn turns_with_results_first(
    messages: &[CanonicalMessage],
) -> impl Iterator<Item = (CanonicalRole, impl Iterator<Item = Cow<'_, CanonicalPart>>)> {
    let is_picture = |part: &CanonicalPart| {
        matches!(
            part,
            CanonicalPart::ImageBase64 {
                in_tool_result: true,
                ..
            }
        )
    };
    let turns = messages.chunk_by(|one, next| one.role == next.role);
    turns.filter_map(move |turn| {
        let parts = turn.iter().flat_map(|msg| &msg.parts);
        let (mut results, mut others) = (Vec::new(), Vec::new());
        for part in parts {
            match part {
                CanonicalPart::ToolResult { .. } => results.push(Cow::Borrowed(part)),
                _ => others.push((results.len(), part)),
            }
        }
        others.sort_by_key(|(_, part)| !is_picture(part));
        let count = results.len();
        let others = others.into_iter().flat_map(move |(result, part)| {
            let origin = if is_picture(part) && count > 1 {
                Some(format!("[Image from tool result {result} of {count}]"))
            } else if (1..count).contains(&result) {
                Some(format!("[After tool result {result} of {count}]"))
            } else {
                None
            };
            let origin = origin.map(|origin| Cow::Owned(CanonicalPart::Text(origin)));
            origin.into_iter().chain([Cow::Borrowed(part)])
        });
        Some((turn.first()?.role, results.into_iter().chain(others)))
    })
}

/// Builds the outbound [`HttpRequestSpec`] and wire telemetry metrics for input.
pub fn build_driver_http_request(
    input: &NativeDriverInput,
) -> Result<(HttpRequestSpec, PreparedWireMetrics), PlatformApiError> {
    match input.driver {
        ProviderDriverKind::OpenAiResponses => build_openai_responses_request(input),
        ProviderDriverKind::AnthropicMessages => build_anthropic_messages_request(input),
        ProviderDriverKind::GoogleGemini => build_google_gemini_request(input),
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::CodexAppServer
        | ProviderDriverKind::GrokAcp
        | ProviderDriverKind::CodeBuddyAcp
        | ProviderDriverKind::PiRpc
        | ProviderDriverKind::OmpRpc
        | ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp => Err(PlatformApiError::Protocol {
            message: format!(
                "stateful driver `{}` cannot be executed via HTTP transport",
                input.driver.as_str()
            ),
        }),
    }
}

/// Pre-opened HTTP/SSE stream after status headers have been validated (`2xx`).
pub struct OpenedDriverSseStep {
    driver: ProviderDriverKind,
    require_search_evidence: bool,
    sse_stream: HttpSseStream,
    /// The endpoint rejected native freeform tools and accepted their function wrappers.
    pub wrapped_custom_tools: bool,
    pub metrics: PreparedWireMetrics,
}

/// Builds the outbound HTTP request and validates upstream response status headers before SSE streaming.
pub async fn open_driver_sse_step<T: HttpSseTransport>(
    transport: &T,
    input: &NativeDriverInput,
) -> Result<OpenedDriverSseStep, PlatformApiError> {
    let (spec, metrics) = build_driver_http_request(input)?;
    match transport.open_sse(spec).await {
        Ok(sse_stream) => Ok(OpenedDriverSseStep {
            driver: input.driver,
            require_search_evidence: input.forced_web_tool == Some("web_search"),
            sse_stream,
            wrapped_custom_tools: false,
            metrics,
        }),
        Err(PlatformApiError::InvalidRequest {
            status: 400,
            ref message,
        }) if input.forced_web_tool.is_none()
            && matches!(input.driver, ProviderDriverKind::OpenAiResponses)
            && !is_official_openai_endpoint(&input.endpoint)
            && (input.prompt_cache_key.is_some()
                || input.tools.iter().any(|t| t.is_custom_freeform))
            && is_custom_endpoint_extension_rejection(message) =>
        {
            let mut sanitized = input.clone();
            sanitized.prompt_cache_key = None;
            for tool in &mut sanitized.tools {
                tool.is_custom_freeform = false;
            }
            let (retry_spec, retry_metrics) = build_driver_http_request(&sanitized)?;
            let sse_stream = transport.open_sse(retry_spec).await?;
            Ok(OpenedDriverSseStep {
                driver: input.driver,
                require_search_evidence: false,
                sse_stream,
                wrapped_custom_tools: input.tools.iter().any(|tool| tool.is_custom_freeform),
                metrics: retry_metrics,
            })
        }
        Err(err) => Err(err),
    }
}

fn is_custom_endpoint_extension_rejection(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("custom")
        || lower.contains("web_search")
        || lower.contains("prompt_cache_key")
        || lower.contains("unknown parameter")
        || lower.contains("unrecognized")
        || lower.contains("unsupported")
        || lower.contains("invalid_value")
}

/// Pumps normalized [`NativeStreamEvent`]s from an already-opened [`OpenedDriverSseStep`] into `tx`.
pub async fn pump_opened_driver_sse_step(
    mut opened: OpenedDriverSseStep,
    tx: &mpsc::Sender<Result<NativeStreamEvent, PlatformApiError>>,
) -> Result<PreparedWireMetrics, PlatformApiError> {
    match opened.driver {
        ProviderDriverKind::OpenAiResponses => {
            decode_openai_sse(&mut opened.sse_stream.frames_rx, tx).await?;
        }
        ProviderDriverKind::AnthropicMessages => {
            decode_anthropic_sse(&mut opened.sse_stream.frames_rx, tx).await?;
        }
        ProviderDriverKind::GoogleGemini => {
            decode_gemini_sse(
                &mut opened.sse_stream.frames_rx,
                tx,
                opened.require_search_evidence,
            )
            .await?;
        }
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::CodexAppServer
        | ProviderDriverKind::GrokAcp
        | ProviderDriverKind::CodeBuddyAcp
        | ProviderDriverKind::PiRpc
        | ProviderDriverKind::OmpRpc
        | ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp => {}
    }

    Ok(opened.metrics)
}

/// Executes one streaming HTTP/SSE step and pumps normalized [`NativeStreamEvent`]s into tx.
pub async fn execute_driver_sse_step<T: HttpSseTransport>(
    transport: &T,
    input: &NativeDriverInput,
    tx: &mpsc::Sender<Result<NativeStreamEvent, PlatformApiError>>,
) -> Result<PreparedWireMetrics, PlatformApiError> {
    let opened = open_driver_sse_step(transport, input).await?;
    pump_opened_driver_sse_step(opened, tx).await
}

/// Runs a lightweight connectivity & credential probe (GET /models) for lg provider test.
pub async fn discover_http_models<T: HttpSseTransport>(
    transport: &T,
    driver: ProviderDriverKind,
    endpoint: &str,
    api_key: Option<&str>,
    proxy: Option<ProxyUrl>,
    force_direct_proxy: bool,
) -> Result<Vec<DiscoveredHttpModel>, PlatformApiError> {
    let base = endpoint.trim().trim_end_matches('/');
    let (url, mut headers) = match driver {
        ProviderDriverKind::OpenAiResponses => {
            let clean = base.trim_end_matches("/responses");
            let url = if clean.ends_with("/v1") {
                format!("{clean}/models")
            } else {
                format!("{clean}/v1/models")
            };
            let mut h = vec![("Accept".to_owned(), "application/json".to_owned())];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                h.push(("Authorization".to_owned(), format!("Bearer {k}")));
            }
            (url, h)
        }
        ProviderDriverKind::AnthropicMessages => {
            let url = if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            };
            let mut h = vec![
                ("Accept".to_owned(), "application/json".to_owned()),
                ("anthropic-version".to_owned(), "2023-06-01".to_owned()),
            ];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                h.push(("x-api-key".to_owned(), k.to_owned()));
            }
            (url, h)
        }
        ProviderDriverKind::GoogleGemini => {
            let clean = base.trim_end_matches("/v1beta").trim_end_matches("/v1");
            let url = format!("{clean}/v1beta/models");
            let mut h = vec![("Accept".to_owned(), "application/json".to_owned())];
            if let Some(k) = api_key.filter(|s| !s.is_empty()) {
                h.push(("x-goog-api-key".to_owned(), k.to_owned()));
            }
            (url, h)
        }
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::CodexAppServer
        | ProviderDriverKind::GrokAcp
        | ProviderDriverKind::CodeBuddyAcp
        | ProviderDriverKind::PiRpc
        | ProviderDriverKind::OmpRpc
        | ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp => {
            return Err(PlatformApiError::Protocol {
                message: "stateful driver does not support HTTP probe".to_owned(),
            });
        }
    };
    headers.push(("User-Agent".to_owned(), "liftgate/0.2".to_owned()));

    let resp = transport
        .send_buffered(HttpRequestSpec {
            method: "GET",
            url,
            headers,
            body: None,
            proxy,
            force_direct_proxy,
            connect_timeout: Duration::from_secs(10),
            total_timeout: Duration::from_secs(15),
        })
        .await?;

    if !(200..300).contains(&resp.status) {
        return Err(PlatformApiError::from_http_status(
            resp.status,
            resp.retry_after_ms,
            &resp.body,
        ));
    }

    let parsed: Value =
        serde_json::from_str(&resp.body).map_err(|_| PlatformApiError::Protocol {
            message: "model list response is not JSON".to_owned(),
        })?;
    Ok(parse_model_list(driver, &parsed))
}

/// Live connectivity probe: lists the endpoint's models and returns how many it serves.
pub async fn probe_http_provider<T: HttpSseTransport>(
    transport: &T,
    driver: ProviderDriverKind,
    endpoint: &str,
    api_key: Option<&str>,
    proxy: Option<ProxyUrl>,
    force_direct_proxy: bool,
) -> Result<usize, PlatformApiError> {
    discover_http_models(
        transport,
        driver,
        endpoint,
        api_key,
        proxy,
        force_direct_proxy,
    )
    .await
    .map(|models| models.len())
}

/// One model advertised by an HTTP provider's model-list endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredHttpModel {
    pub id: String,
    pub display_name: Option<String>,
    pub context_window_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
}

/// OpenAI-style `/models` lists mix chat models with audio, image, embedding and moderation
/// models that `/v1/responses` cannot serve.
fn is_openai_chat_model(id: &str) -> bool {
    const NON_CHAT: [&str; 14] = [
        "audio",
        "realtime",
        "transcribe",
        "tts",
        "image",
        "embedding",
        "moderation",
        "whisper",
        "dall-e",
        "davinci",
        "babbage",
        "search-api",
        "-live",
        "computer-use",
    ];
    let lower = id.to_ascii_lowercase();
    !NON_CHAT.iter().any(|needle| lower.contains(needle)) && !lower.starts_with("gpt-live")
}

fn parse_model_list(driver: ProviderDriverKind, body: &Value) -> Vec<DiscoveredHttpModel> {
    let as_u64 = |v: Option<&Value>| v.and_then(Value::as_u64).filter(|n| *n > 0);
    match driver {
        ProviderDriverKind::GoogleGemini => body
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|m| {
                m.get("supportedGenerationMethods")
                    .and_then(Value::as_array)
                    .is_none_or(|methods| {
                        methods.iter().any(|x| {
                            matches!(
                                x.as_str(),
                                Some("generateContent" | "streamGenerateContent")
                            )
                        })
                    })
            })
            .filter_map(|m| {
                let name = m.get("name").and_then(Value::as_str)?;
                let id = name.strip_prefix("models/").unwrap_or(name);
                (!id.is_empty()).then(|| DiscoveredHttpModel {
                    id: id.to_owned(),
                    display_name: m
                        .get("displayName")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    context_window_tokens: as_u64(m.get("inputTokenLimit")),
                    max_output_tokens: as_u64(m.get("outputTokenLimit")),
                })
            })
            .collect(),
        ProviderDriverKind::OpenAiResponses | ProviderDriverKind::AnthropicMessages => body
            .get("data")
            .or_else(|| body.get("models"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let id = m.get("id").and_then(Value::as_str)?.trim();
                if id.is_empty()
                    || (driver == ProviderDriverKind::OpenAiResponses && !is_openai_chat_model(id))
                {
                    return None;
                }
                Some(DiscoveredHttpModel {
                    id: id.to_owned(),
                    display_name: m
                        .get("display_name")
                        .or_else(|| m.get("name"))
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    context_window_tokens: as_u64(
                        m.get("context_window")
                            .or_else(|| m.get("context_length"))
                            .or_else(|| m.get("max_context_length"))
                            .or_else(|| m.get("max_input_tokens")),
                    ),
                    max_output_tokens: as_u64(
                        m.get("max_tokens").or_else(|| m.get("max_output_tokens")),
                    ),
                })
            })
            .collect(),
        ProviderDriverKind::AgyAcp
        | ProviderDriverKind::CodexAppServer
        | ProviderDriverKind::GrokAcp
        | ProviderDriverKind::CodeBuddyAcp
        | ProviderDriverKind::PiRpc
        | ProviderDriverKind::OmpRpc
        | ProviderDriverKind::GrokBot
        | ProviderDriverKind::GeminiApp => Vec::new(),
    }
}

mod openai;
use openai::*;

mod anthropic;
use anthropic::*;
pub use anthropic::{anthropic_reasoning_levels, anthropic_supports_forced_tool_choice};

mod gemini;
pub use gemini::*;
