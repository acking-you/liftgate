//! Each Responses request carries exactly one document. Only the official endpoint
//! supports our cache key contract. A stable key is never evidence of a cache hit.
use super::*;
use liftgate_provider_http::{
    DefaultHttpTransport, NativeDriverInput, NativeStreamEvent, PlatformApiError,
    execute_driver_sse_step,
};
use liftgate_types::{
    canonical::{CanonicalMessage, CanonicalPart, CanonicalRole},
    provider::{ProviderRouteSource, is_official_openai_endpoint},
};

fn classify(error: &PlatformApiError) -> &'static str {
    match error {
        PlatformApiError::AuthenticationFailed { .. }
        | PlatformApiError::MissingCredentials { .. } => "unauthorized",
        PlatformApiError::RateLimited { .. } => "rate_limit",
        PlatformApiError::QuotaExhausted { .. } => "quota",
        _ => "upstream",
    }
}

pub(super) async fn run<B: AcpBackend>(
    state: &AppState<B>,
    id: &ProviderId,
    turn: Turn,
    mut lease: Lease<Saved<B>>,
    tx: &mpsc::Sender<Event>,
) -> Result<Event, &'static str> {
    let registry = state.telemetry.provider_registry();
    let provider = registry
        .resolve_instance(
            id,
            ProviderRouteSource::Path,
            None,
            Some(turn.model.clone()),
        )
        .map_err(|_| "stale")?;
    if provider.profile.driver != ProviderDriverKind::OpenAiResponses
        || !matches!(resolve(state, id, &turn), Some(Driver::Http))
    {
        return Err("stale");
    }
    let endpoint = provider
        .profile
        .effective_endpoint()
        .ok_or("stale")?
        .to_owned();
    let official = is_official_openai_endpoint(&endpoint);
    if official && provider.api_key.is_none() {
        return Err("unauthorized");
    }
    let (key, turns) = match lease.session.take() {
        Some(Saved::Cache { key, turns }) => (key, turns),
        _ => (
            format!("lgtr_{}", liftgate_translation::Uuid::new_v4().simple()),
            0,
        ),
    };
    let input = NativeDriverInput {
        provider_id: id.to_string(),
        driver: provider.profile.driver,
        endpoint,
        api_key: provider.api_key,
        proxy: provider.effective_proxy,
        force_direct_proxy: provider.profile.force_direct_proxy,
        model: turn.model.as_str().to_owned(),
        effort: None,
        thinking_disabled: true,
        max_output_tokens: None,
        system_blocks: vec![turn.purpose.rules().to_owned()],
        messages: vec![CanonicalMessage {
            role: CanonicalRole::User,
            parts: vec![CanonicalPart::Text(turn.document())],
        }],
        tools: vec![],
        tool_constraints: None,
        enable_native_web_search: false,
        enable_native_web_fetch: false,
        hosted_web_policy: Default::default(),
        forced_web_tool: None,
        thought_signatures: Default::default(),
        prompt_cache_key: official.then(|| key.clone()),
        align_cache_breakpoints: false,
        connect_timeout: Duration::from_secs(20),
        total_timeout: Duration::from_secs(state.config.limits.turn_timeout_secs().get()),
    };
    let (updates, mut rx) = mpsc::channel(16);
    let driver = async {
        let r = execute_driver_sse_step(&DefaultHttpTransport, &input, &updates).await;
        drop(updates);
        r.map_err(|e| classify(&e))
    };
    let stream = async {
        let mut usage = AcpUsage::default();
        let mut bytes = 0;
        let mut complete = false;
        while let Some(msg) = rx.recv().await {
            match msg.map_err(|e| classify(&e))? {
                NativeStreamEvent::TextDelta(text) if !text.is_empty() => {
                    bytes += text.len();
                    if bytes > MAX_OUTPUT {
                        return Err("too_long");
                    }
                    tx.send(Event::Delta { text }).await.map_err(|_| "closed")?;
                }
                NativeStreamEvent::Usage(u) => usage = u,
                NativeStreamEvent::Completed { stop_reason } => {
                    complete = stop_reason == "end_turn"
                }
                NativeStreamEvent::ToolCall { .. }
                | NativeStreamEvent::ProviderTool(_)
                | NativeStreamEvent::HostedWeb(..)
                | NativeStreamEvent::HostedFetchResult { .. } => return Err("tool"),
                _ => {}
            }
        }
        if bytes == 0 || !complete {
            return Err("incomplete");
        }
        Ok(usage)
    };
    let (_, usage) = tokio::try_join!(driver, stream)?;
    if official {
        lease.session = Some(Saved::Cache {
            key,
            turns: turns + 1,
        });
        lease.commit();
    }
    Ok(Event::Completed {
        reused: false,
        mode: Some(if official { "cache_key" } else { "stateless" }.into()),
        turn: turns + 1,
        prompt_tokens: usage.total_prompt_tokens(),
        cached_tokens: usage.cached_read_tokens,
        cache_hit_bps: usage.cache_hit_bps(),
    })
}
