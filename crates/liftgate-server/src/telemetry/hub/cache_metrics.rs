use super::*;

impl TelemetryHub {
    /// Returns the persisted low-cache-hit records (newest first) alongside the current summary.
    #[must_use]
    pub fn low_cache_hits(&self) -> LowCacheHitsResponse {
        let guard = match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        let summary = guard.cache_store.summary();
        let records = guard
            .cache_store
            .file_state
            .low_cache_records
            .iter()
            .rev()
            .map(|record| record.as_ref().clone())
            .collect();
        LowCacheHitsResponse { summary, records }
    }

    /// Looks up a persisted low-cache-hit record by `task_id` and loads its lossless on-disk
    /// request payload if available.
    #[must_use]
    pub fn low_cache_hit_detail(&self, task_id: &str) -> Option<LowCachePayloadDetailResponse> {
        let (record, payload_dir) = {
            let guard = match self.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let found = guard
                .cache_store
                .file_state
                .low_cache_records
                .iter()
                .rev()
                .find(|r| r.task_id == task_id)
                .cloned()?;
            (found, guard.cache_store.payload_dir.clone())
        };

        let full_payload = load_full_payload_for_record(&record, payload_dir.as_deref());
        Some(LowCachePayloadDetailResponse {
            record: Arc::unwrap_or_clone(record),
            full_payload,
        })
    }

    /// Dynamically updates the low-cache retention limit and/or threshold, trimming excess
    /// records immediately and atomically persisting to disk.
    pub fn update_cache_config(
        &self,
        max_low_cache_records: Option<LowCacheRecordLimit>,
        low_cache_threshold_bps: Option<CacheHitThresholdBps>,
        capture_request_details: Option<bool>,
    ) -> Result<CacheTelemetrySummary, StateFileError> {
        let now_ms = unix_timestamp_ms();
        let settings_path = self.lock_inner().cache_store.settings_path.clone();
        let ((summary, prepared, evicted, payload_dir), saved) =
            change_settings(settings_path.as_deref(), || {
                let mut guard = self.lock_inner();
                let store = &mut guard.cache_store;
                let mut evicted = Vec::new();
                let mut changed = Vec::new();
                if let Some(limit) = max_low_cache_records {
                    store.max_low_cache_records = limit;
                    evicted =
                        trim_records_to_cap(&mut store.file_state.low_cache_records, limit.get());
                    changed.push(("max_low_cache_records", limit.get().into()));
                }
                if let Some(threshold) = low_cache_threshold_bps {
                    store.low_cache_threshold_bps = threshold;
                    changed.push(("low_cache_threshold_bps", threshold.get().into()));
                }
                if let Some(capture) = capture_request_details {
                    store.capture_request_details = capture;
                    changed.push(("capture_low_cache_request_details", capture.into()));
                }
                store.revision = store.revision.saturating_add(1);
                let prepared = store.prepare_persist_payload(now_ms);
                let payload_dir = store.payload_dir.clone();
                ((store.summary(), prepared, evicted, payload_dir), changed)
            });

        remove_payload_files(payload_dir.as_deref(), &evicted);
        self.flush_prepared_persist(prepared);
        self.notify_change();
        saved.map(|()| summary)
    }

    /// Clears persisted low-cache-hit records (and optionally resets cumulative cache counters).
    pub fn clear_low_cache_hits(&self, reset_totals: bool) -> CacheTelemetrySummary {
        let now_ms = unix_timestamp_ms();
        let (summary, prepared, cleared, payload_dir) = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let cleared: Vec<Arc<LowCacheHitRecord>> = guard
                .cache_store
                .file_state
                .low_cache_records
                .drain(..)
                .collect();
            if reset_totals {
                guard.cache_store.file_state.total_prompt_tokens = 0;
                guard.cache_store.file_state.total_uncached_input_tokens = 0;
                guard.cache_store.file_state.total_cached_read_tokens = 0;
                guard.cache_store.file_state.total_cached_write_tokens = 0;
                guard.cache_store.file_state.total_cache_creation = Default::default();
                guard.cache_store.file_state.warm_prompt_tokens = 0;
                guard.cache_store.file_state.warm_cached_read_tokens = 0;
                guard.cache_store.file_state.evaluated_turns = 0;
                guard.cache_store.file_state.warm_evaluated_turns = 0;
                guard.cache_store.file_state.total_low_cache_turns = 0;
                guard.cache_store.file_state.auxiliary_turns = 0;
                guard.cache_store.file_state.auxiliary_prompt_tokens = 0;
            }
            guard.cache_store.revision = guard.cache_store.revision.saturating_add(1);
            let prepared = guard.cache_store.prepare_persist_payload(now_ms);
            let payload_dir = guard.cache_store.payload_dir.clone();
            (guard.cache_store.summary(), prepared, cleared, payload_dir)
        };

        remove_payload_files(payload_dir.as_deref(), &cleared);
        clear_payload_directory(payload_dir.as_deref());
        self.flush_prepared_persist(prepared);
        self.notify_change();
        summary
    }
    /// Reconciles any rounding delta between intermediate `UsageUpdate` step estimates and the
    /// final authoritative `PromptTurnResult.usage` sum when a multi-step suspended MCP
    /// `session/prompt` completes, guaranteeing 0-token cumulative drift (including in the
    /// per-model usage ledger of `model_id`, unless usage was reset after the cascade began at
    /// `usage_epoch`; see [`Self::usage_epoch`]).
    pub fn reconcile_cascade_usage_drift(
        &self,
        model_id: &str,
        usage_epoch: u64,
        accounted_sum: AcpUsage,
        authoritative: AcpUsage,
        all_steps_warm: bool,
    ) {
        if accounted_sum == authoritative
            || (authoritative.total_prompt_tokens() == 0 && authoritative.output_tokens == 0)
        {
            return;
        }

        let adjust_u64 = |cur: u64, acc: u64, auth: u64| -> u64 {
            if auth >= acc {
                cur.saturating_add(auth - acc)
            } else {
                cur.saturating_sub(acc - auth)
            }
        };

        let acc_prompt = accounted_sum.total_prompt_tokens();
        let auth_prompt = authoritative.total_prompt_tokens();
        let now_ms = unix_timestamp_ms();
        let (cache_prepared, usage_prepared) = {
            let mut guard = match self.inner.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.metrics.total_input_tokens = adjust_u64(
                guard.metrics.total_input_tokens,
                accounted_sum.input_tokens,
                authoritative.input_tokens,
            );
            guard.metrics.total_output_tokens = adjust_u64(
                guard.metrics.total_output_tokens,
                accounted_sum.output_tokens,
                authoritative.output_tokens,
            );
            guard.metrics.total_thought_tokens = adjust_u64(
                guard.metrics.total_thought_tokens,
                accounted_sum.thought_tokens,
                authoritative.thought_tokens,
            );
            guard.metrics.total_cached_tokens = adjust_u64(
                guard.metrics.total_cached_tokens,
                accounted_sum.cached_read_tokens,
                authoritative.cached_read_tokens,
            );
            guard.metrics.total_cache_creation = guard
                .metrics
                .total_cache_creation
                .saturating_sub(accounted_sum.cache_creation)
                .saturating_add(authoritative.cache_creation);
            guard.metrics.total_cached_write_tokens = adjust_u64(
                guard.metrics.total_cached_write_tokens,
                accounted_sum.cached_write_tokens,
                authoritative.cached_write_tokens,
            );

            let cs = &mut guard.cache_store;
            cs.file_state.total_prompt_tokens =
                adjust_u64(cs.file_state.total_prompt_tokens, acc_prompt, auth_prompt);
            cs.file_state.total_uncached_input_tokens = adjust_u64(
                cs.file_state.total_uncached_input_tokens,
                accounted_sum.input_tokens,
                authoritative.input_tokens,
            );
            cs.file_state.total_cached_read_tokens = adjust_u64(
                cs.file_state.total_cached_read_tokens,
                accounted_sum.cached_read_tokens,
                authoritative.cached_read_tokens,
            );
            cs.file_state.total_cache_creation = cs
                .file_state
                .total_cache_creation
                .saturating_sub(accounted_sum.cache_creation)
                .saturating_add(authoritative.cache_creation);
            cs.file_state.total_cached_write_tokens = adjust_u64(
                cs.file_state.total_cached_write_tokens,
                accounted_sum.cached_write_tokens,
                authoritative.cached_write_tokens,
            );
            if all_steps_warm {
                cs.file_state.warm_prompt_tokens =
                    adjust_u64(cs.file_state.warm_prompt_tokens, acc_prompt, auth_prompt)
                        .min(cs.file_state.total_prompt_tokens);
                cs.file_state.warm_cached_read_tokens = adjust_u64(
                    cs.file_state.warm_cached_read_tokens,
                    accounted_sum.cached_read_tokens,
                    authoritative.cached_read_tokens,
                )
                .min(cs.file_state.warm_prompt_tokens);
            }
            cs.revision = cs.revision.saturating_add(1);
            guard.usage.reconcile_with_provider(
                "agy",
                model_id,
                usage_epoch,
                UsageTokens::from_acp(&accounted_sum),
                UsageTokens::from_acp(&authoritative),
                now_ms,
            );

            let cumulative_prompt = guard
                .metrics
                .total_input_tokens
                .saturating_add(guard.metrics.total_cached_tokens)
                .saturating_add(guard.metrics.total_cached_write_tokens);
            guard.metrics.cache_hit_rate_bps =
                if guard.cache_store.file_state.total_prompt_tokens > 0 {
                    compute_cache_hit_bps(
                        guard.cache_store.file_state.total_cached_read_tokens,
                        guard.cache_store.file_state.total_prompt_tokens,
                    )
                } else {
                    compute_cache_hit_bps(guard.metrics.total_cached_tokens, cumulative_prompt)
                };

            (
                guard.cache_store.prepare_persist_payload(now_ms),
                guard.usage.prepare_persist(),
            )
        };

        self.flush_prepared_persist(cache_prepared);
        self.persist_usage(usage_prepared);
        self.notify_change();
    }
}
