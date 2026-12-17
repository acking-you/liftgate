use super::*;

/// Context occupancy threshold (`300,000` tokens) at and above which warm ACP sessions—when
/// `vision_offload` is explicitly enabled—inspect incoming `Image` blocks inside a zero-history
/// ephemeral ACP sub-session on the lowest reasoning effort tier of the active model family and
/// forward a structured text-only report.
pub const LONG_CONTEXT_VISION_OFFLOAD_THRESHOLD_TOKENS: u64 = 300_000;

pub(super) async fn configure_new_session<B: AcpBackend>(
    backend: &B,
    session_id: &liftgate_types::config::SessionId,
    model: &ModelId,
    mode: &AcpModeId,
    modes: &liftgate_types::acp::ModesCatalog,
) -> Result<(), AcpError> {
    let set_model = backend.set_session_model(session_id, model);
    let current = modes.current_mode_id.as_deref();
    // agy omits auto on hosts without its terminal sandbox. Only keep
    // the advertised default, never substitute a more permissive mode.
    let keep_default = mode.as_str() == "auto"
        && current == Some("default")
        && modes
            .available_modes
            .iter()
            .any(|item| item.id == "default")
        && !modes.available_modes.iter().any(|item| item.id == "auto");
    if current == Some(mode.as_str()) || keep_default {
        return set_model.await;
    }
    tokio::try_join!(set_model, backend.set_session_mode(session_id, mode))?;
    Ok(())
}

const VISION_SUBSESSION_SYSTEM_APPEND: &str = "<vision_subagent_rules>\n\
Isolated visual inspection sub-session contract:\n\
- NEVER invoke any tools (`read_file`, `write_file`, `edit_file`, `run_command`, `manage_task`, `update_steps`, `list_resources`, `read_resource`, `search_web`, `call_mcp_tool`, `mcp_*`) and NEVER emit XML tool blocks.\n\
- Inspect every attached image thoroughly against the caller context excerpt and respond in concise, exhaustive plain text covering: (1) exact visible text, numbers, labels, and error messages (verbatim OCR); (2) UI layout, component states, colors, alignment, or visual defects; (3) any file paths, stack traces, selectors, or structural relationships shown.\n\
</vision_subagent_rules>\n";

struct EphemeralVisionSessionGuard<B: AcpBackend> {
    pub(super) session_id: liftgate_types::config::SessionId,
    pub(super) backend: Arc<B>,
    armed: bool,
}

impl<B: AcpBackend> EphemeralVisionSessionGuard<B> {
    async fn close_gracefully(mut self) {
        self.armed = false;
        let _ = self.backend.close_session(&self.session_id).await;
    }
}

impl<B: AcpBackend> Drop for EphemeralVisionSessionGuard<B> {
    fn drop(&mut self) {
        if self.armed {
            self.backend.abort_session_nonblocking(&self.session_id);
        }
    }
}

pub(super) enum VisionOffloadOutcome {
    Replaced {
        text_blocks: Vec<AcpPromptBlock>,
        usage: AcpUsage,
        image_count: usize,
    },
    FallbackOriginal,
    RateLimited(AcpError),
    Cancelled,
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper borrows existing turn state without extra heap wrapper"
)]
pub(super) async fn offload_images_via_ephemeral_session<B: AcpBackend>(
    backend: &Arc<B>,
    prompt_blocks: &[AcpPromptBlock],
    active_model: &ModelId,
    acp_mode: &AcpModeId,
    deadline: Instant,
    channel_cap: usize,
    spill_store: &mut Option<SpillStore>,
    cancel: &CancellationToken,
) -> VisionOffloadOutcome {
    let mut image_blocks = Vec::new();
    let mut context_text = String::new();
    for block in prompt_blocks {
        match block {
            AcpPromptBlock::Image { data, mime_type } => {
                image_blocks.push((mime_type.clone(), data.clone()));
            }
            AcpPromptBlock::Text { text } => {
                if !text.trim().is_empty() {
                    if !context_text.is_empty() && !context_text.ends_with('\n') {
                        context_text.push('\n');
                    }
                    context_text.push_str(text.trim());
                }
            }
        }
    }
    let image_count = image_blocks.len();
    if image_count == 0 {
        return VisionOffloadOutcome::FallbackOriginal;
    }

    let created = tokio::select! {
        biased;
        () = cancel.cancelled() => return VisionOffloadOutcome::Cancelled,
        res = timeout_at(deadline, backend.create_session(VISION_SUBSESSION_SYSTEM_APPEND)) => {
            match res {
                Ok(Ok(c)) => c,
                Ok(Err(err)) => {
                    let upgraded = upgrade_acp_error(err, active_model);
                    if matches!(upgraded, AcpError::UpstreamRateLimited { .. } | AcpError::UpstreamQuotaExhausted { .. }) {
                        return VisionOffloadOutcome::RateLimited(upgraded);
                    }
                    tracing::warn!(error = ?upgraded, "ephemeral vision sub-session creation failed; falling back to inline image prompt");
                    return VisionOffloadOutcome::FallbackOriginal;
                }
                Err(_) => return VisionOffloadOutcome::FallbackOriginal,
            }
        }
    };

    let guard = EphemeralVisionSessionGuard {
        session_id: created.session_id.clone(),
        backend: Arc::clone(backend),
        armed: true,
    };

    let subsession_model = if created.models.available_models.is_empty() {
        let fallback_catalog = backend.available_models();
        resolve_model_id(
            Some(active_model.as_str()),
            Some(ReasoningEffort::Low),
            &fallback_catalog,
            active_model,
        )
    } else {
        resolve_model_id(
            Some(active_model.as_str()),
            Some(ReasoningEffort::Low),
            &created.models.available_models,
            active_model,
        )
    };

    let setup_ok = tokio::select! {
        biased;
        () = cancel.cancelled() => return VisionOffloadOutcome::Cancelled,
        res = timeout_at(deadline, configure_new_session(
            backend.as_ref(), &created.session_id, &subsession_model, acp_mode,
            &created.modes,
        )) => matches!(res, Ok(Ok(()))),
    };
    if !setup_ok {
        return VisionOffloadOutcome::FallbackOriginal;
    }

    let bounded_excerpt = liftgate_types::session_key::truncate_head_tail_lines(
        &context_text,
        4_096,
        "caller context excerpt",
    );
    let mut vision_prompt = Vec::with_capacity(image_count + 1);
    vision_prompt.push(AcpPromptBlock::Text {
        text: format!(
            "<caller_turn_context_excerpt>\n{bounded_excerpt}\n</caller_turn_context_excerpt>\n\
             Inspect the {image_count} attached image(s) in detail and provide a complete plain-text visual inspection report:"
        ),
    });
    for (mime_type, data) in image_blocks {
        vision_prompt.push(AcpPromptBlock::Image { data, mime_type });
    }

    let (v_tx, mut v_rx) = mpsc::channel::<SessionUpdatePayload>(channel_cap);
    let prompt_backend = Arc::clone(backend);
    let vision_sid = created.session_id.clone();
    let mut prompt_fut = std::pin::pin!(async move {
        timeout_at(
            deadline,
            prompt_backend.start_prompt(&vision_sid, &vision_prompt, v_tx),
        )
        .await
    });

    let mut banner_filter = AcpBannerFilter::new();
    let mut filter_chunk = String::new();
    let mut report_text = String::new();
    let mut prompt_done: Option<Result<PromptTurnResult, AcpError>> = None;
    let mut fatal_sig: Option<(UpstreamBannerSignal, String)> = None;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return VisionOffloadOutcome::Cancelled,
            maybe_upd = v_rx.recv() => {
                match maybe_upd {
                    Some(SessionUpdatePayload::AgentMessageChunk { content }) => {
                        filter_chunk.clear();
                        banner_filter.feed(&content.text, &mut filter_chunk);
                        report_text.push_str(&filter_chunk);
                        if let Some(sig_pair) = banner_filter.take_signal() {
                            fatal_sig = Some(sig_pair);
                            break;
                        }
                    }
                    Some(SessionUpdatePayload::Error { message, error }) => {
                        let detail = format_update_error_detail(&message, error.as_deref());
                        if !detail.is_empty() {
                            let sig = classify_upstream_error_text(&detail)
                                .unwrap_or(UpstreamBannerSignal::FatalAgentError);
                            fatal_sig = Some((sig, detail));
                            break;
                        }
                    }
                    Some(_) => {}
                    None => {
                        if prompt_done.is_some() {
                            break;
                        }
                    }
                }
            }
            res = &mut prompt_fut, if prompt_done.is_none() => {
                prompt_done = Some(match res {
                    Ok(inner) => inner,
                    Err(_) => Err(AcpError::Cancelled),
                });
            }
        }
    }

    if fatal_sig.is_none() {
        while let Ok(upd) = v_rx.try_recv() {
            if let SessionUpdatePayload::AgentMessageChunk { content } = upd {
                filter_chunk.clear();
                banner_filter.feed(&content.text, &mut filter_chunk);
                report_text.push_str(&filter_chunk);
            }
        }
        filter_chunk.clear();
        banner_filter.finish(&mut filter_chunk);
        report_text.push_str(&filter_chunk);
        if fatal_sig.is_none() {
            fatal_sig = banner_filter.take_signal();
        }
    }

    if let Some((
        sig @ (UpstreamBannerSignal::RateLimited | UpstreamBannerSignal::QuotaExhausted),
        detail,
    )) = fatal_sig
    {
        return VisionOffloadOutcome::RateLimited(signal_to_acp_error(
            sig,
            &subsession_model,
            detail,
        ));
    }

    let turn_res = match prompt_done {
        Some(Ok(r)) => r,
        Some(Err(err)) => {
            let upgraded = upgrade_acp_error(err, &subsession_model);
            if matches!(
                upgraded,
                AcpError::UpstreamRateLimited { .. } | AcpError::UpstreamQuotaExhausted { .. }
            ) {
                return VisionOffloadOutcome::RateLimited(upgraded);
            }
            tracing::warn!(error = ?upgraded, "ephemeral vision sub-session prompt failed; falling back to inline image prompt");
            return VisionOffloadOutcome::FallbackOriginal;
        }
        None => return VisionOffloadOutcome::FallbackOriginal,
    };

    let trimmed_report = report_text.trim();
    if trimmed_report.is_empty() {
        return VisionOffloadOutcome::FallbackOriginal;
    }

    guard.close_gracefully().await;

    let bounded_report = if trimmed_report.len() > 24_000 {
        truncate_head_tail_lines_with_spill(
            trimmed_report,
            24_000,
            "ephemeral vision inspection",
            spill_store,
        )
    } else {
        trimmed_report.to_owned()
    };

    let mut merged = String::with_capacity(context_text.len() + bounded_report.len() + 256);
    let mut img_idx = 0usize;
    for block in prompt_blocks {
        match block {
            AcpPromptBlock::Text { text } => {
                if !merged.is_empty() && !merged.ends_with('\n') {
                    merged.push('\n');
                }
                merged.push_str(text);
            }
            AcpPromptBlock::Image { mime_type, .. } => {
                img_idx += 1;
                if !merged.is_empty() && !merged.ends_with('\n') {
                    merged.push('\n');
                }
                merged.push_str(&format!(
                    "[Attached Image #{img_idx} ({mime_type}) — inspected in isolated sub-session below for >=300k session]\n"
                ));
            }
        }
    }
    if !merged.ends_with('\n') {
        merged.push('\n');
    }
    merged.push_str(&format!(
        "<ephemeral_vision_inspection images=\"{image_count}\">\n{bounded_report}\n</ephemeral_vision_inspection>\n"
    ));
    if merged.len() > MAX_ACP_PROMPT_TEXT_BYTES {
        merged = truncate_head_tail_lines_with_spill(
            &merged,
            MAX_ACP_PROMPT_TEXT_BYTES,
            "vision-augmented prompt",
            spill_store,
        );
    }

    tracing::info!(
        images = image_count,
        subsession_model = %subsession_model,
        report_bytes = bounded_report.len(),
        "offloaded multimodal image inspection to ephemeral zero-history ACP session (>=300k opt-in)"
    );

    VisionOffloadOutcome::Replaced {
        text_blocks: vec![AcpPromptBlock::Text { text: merged }],
        usage: turn_res.usage,
        image_count,
    }
}
