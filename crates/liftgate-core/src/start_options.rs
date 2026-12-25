//! The settings that a start can give on the command line in place of `settings.json`.
//!
//! `daemon.json` keeps what was given, so that a restart and an update can tell it from what came
//! from the file. A change in the dashboard is saved in the file and takes the option away.

use std::collections::BTreeSet;

use liftgate_types::config::{
    CacheHitThresholdBps, ContextCaptureDiskMib, ContextCaptureRecordLimit, LowCacheRecordLimit,
    ModelId,
};
use serde::{Deserialize, Serialize};

use crate::cli::ServeArgs;
use crate::error::CliError;
use crate::state::{DaemonState, LiftgateSettings};

/// Each field has the name that it has in `settings.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_offload: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_tool_bridge: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_low_cache_records: Option<LowCacheRecordLimit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_cache_threshold_bps: Option<CacheHitThresholdBps>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_low_cache_request_details: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_full_context: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_context_captures: Option<ContextCaptureRecordLimit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_context_capture_mib: Option<ContextCaptureDiskMib>,
}

impl StartOptions {
    /// What the command line or the environment gave.
    pub fn given(serve: &ServeArgs) -> Result<Self, CliError> {
        let switch = |on: Option<bool>, is_off: bool| if is_off { Some(false) } else { on };
        Ok(Self {
            default_model: serve.default_model.clone(),
            vision_offload: switch(serve.vision_offload, serve.no_vision_offload),
            mcp_tool_bridge: switch(serve.mcp_tool_bridge, serve.no_mcp_tool_bridge),
            max_low_cache_records: serve
                .max_low_cache_records
                .map(LowCacheRecordLimit::try_new)
                .transpose()?,
            low_cache_threshold_bps: serve
                .low_cache_threshold_pct
                .map(CacheHitThresholdBps::try_from_percent)
                .transpose()?,
            capture_low_cache_request_details: switch(
                serve.low_cache_capture_payload,
                serve.no_low_cache_capture_payload,
            ),
            capture_full_context: switch(serve.capture_full_context, serve.no_capture_full_context),
            max_context_captures: serve
                .max_context_captures
                .map(ContextCaptureRecordLimit::try_new)
                .transpose()?,
            max_context_capture_mib: serve
                .max_context_capture_mib
                .map(ContextCaptureDiskMib::try_new)
                .transpose()?,
        })
    }

    /// What was given to a gateway from before v0.3.64, which did not write it down: whatever is
    /// not as `settings` say. `saved` are the names in that file.
    pub(crate) fn given_before(
        old: &DaemonState,
        settings: &LiftgateSettings,
        saved: &BTreeSet<String>,
    ) -> Self {
        // An option that gives the default cannot be told from an edit of the file, which the
        // gateway did not read. The edit is more likely.
        fn other<T: PartialEq>(used: T, saved: T, unset: T) -> Option<T> {
            (used != saved && used != unset).then_some(used)
        }
        let is_saved = |name: &str| saved.contains(name);
        // The contents of requests stay out of files if one of the two says so.
        let capture = |name: &str, was_on: bool, is_on: bool| {
            (was_on != is_on && !(was_on && is_saved(name))).then_some(was_on)
        };
        let unset = LiftgateSettings::default();
        let fallback = ModelId::fallback_primary();
        let model = Some(old.default_model.as_str()).filter(|model| !model.is_empty());
        let model = model.and_then(|model| {
            let saved = settings.saved_default_model().unwrap_or(fallback.as_str());
            other(model, saved, fallback.as_str())
        });
        Self {
            default_model: model.map(str::to_owned),
            vision_offload: other(
                old.vision_offload,
                settings.vision_offload,
                unset.vision_offload,
            ),
            mcp_tool_bridge: other(
                old.mcp_tool_bridge,
                settings.mcp_tool_bridge,
                unset.mcp_tool_bridge,
            ),
            max_context_captures: other(
                old.max_context_captures,
                settings.max_context_captures,
                unset.max_context_captures,
            ),
            max_context_capture_mib: other(
                old.max_context_capture_mib,
                settings.max_context_capture_mib,
                unset.max_context_capture_mib,
            ),
            // What the Cache page changed was only in the file.
            max_low_cache_records: other(
                old.max_low_cache_records,
                settings.max_low_cache_records,
                unset.max_low_cache_records,
            )
            .filter(|_| !is_saved("max_low_cache_records")),
            low_cache_threshold_bps: other(
                old.low_cache_threshold_bps,
                settings.low_cache_threshold_bps,
                unset.low_cache_threshold_bps,
            )
            .filter(|_| !is_saved("low_cache_threshold_bps")),
            capture_low_cache_request_details: capture(
                "capture_low_cache_request_details",
                old.capture_low_cache_request_details,
                settings.capture_low_cache_request_details,
            ),
            capture_full_context: capture(
                "capture_full_context",
                old.capture_full_context,
                settings.capture_full_context,
            ),
        }
    }

    /// Writes into `state` what a gateway with these options uses.
    pub(crate) fn note_in(self, state: &mut DaemonState, settings: &LiftgateSettings) {
        state.default_model = self
            .default_model
            .as_deref()
            .or(settings.saved_default_model())
            .map_or_else(|| ModelId::fallback_primary().into(), str::to_owned);
        state.vision_offload = self.vision_offload.unwrap_or(settings.vision_offload);
        state.mcp_tool_bridge = self.mcp_tool_bridge.unwrap_or(settings.mcp_tool_bridge);
        state.max_low_cache_records = self
            .max_low_cache_records
            .unwrap_or(settings.max_low_cache_records);
        state.low_cache_threshold_bps = self
            .low_cache_threshold_bps
            .unwrap_or(settings.low_cache_threshold_bps);
        state.capture_low_cache_request_details = self
            .capture_low_cache_request_details
            .unwrap_or(settings.capture_low_cache_request_details);
        state.capture_full_context = self
            .capture_full_context
            .unwrap_or(settings.capture_full_context);
        state.max_context_captures = self
            .max_context_captures
            .unwrap_or(settings.max_context_captures);
        state.max_context_capture_mib = self
            .max_context_capture_mib
            .unwrap_or(settings.max_context_capture_mib);
        state.command_line = Some(self);
    }
}
