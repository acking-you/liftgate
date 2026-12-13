//! Project gateway telemetry into a compact incident list and inspect the actual
//! request and outbound image headers. Large responses remain addressable by page.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use liftgate_types::canonical::image_signature;
use serde::{
    Deserialize, Serialize,
    de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Value, json, value::RawValue};

pub const PAGE_BYTES: usize = 16 * 1024;
const MAX_INCIDENTS: usize = 8;
const MAX_ERROR: usize = 1024;

#[derive(Deserialize)]
struct Snapshot {
    recent_tasks: Vec<Task>,
}

#[derive(Deserialize)]
struct Captures {
    records: Vec<Task>,
}

#[derive(Deserialize)]
struct Task {
    task_id: String,
    #[serde(alias = "recorded_at_unix_ms")]
    started_at_unix_ms: u64,
    #[serde(default)]
    provider_id: Option<String>,
    #[serde(default)]
    resolved_model: Option<String>,
    harness_profile: Option<String>,
    #[serde(alias = "error")]
    error_message: Option<String>,
    tool_error_count: Option<u64>,
    route_trace: Option<String>,
    phase: Option<String>,
    elapsed_ms: Option<u64>,
    ttft_ms: Option<u64>,
    session_reused: Option<bool>,
    requested_model: Option<String>,
    protocol: Option<String>,
    optimization_mode: Option<String>,
    stream: Option<bool>,
    orchestrator_mode: Option<String>,
    vision_offloaded_images: Option<usize>,
    zero_rtt_mcp_ops: Option<usize>,
    spilled_tool_results: Option<usize>,
}

// Only wire metadata shared by live telemetry and captures. Never serialize
// a full task, which also contains prompt, output and session identifiers.
#[derive(Default, Deserialize, Serialize)]
struct Transport {
    optimization_mode: Option<String>,
    stream: Option<bool>,
    orchestrator_mode: Option<String>,
    vision_offloaded_images: Option<usize>,
    zero_rtt_mcp_ops: Option<usize>,
    spilled_tool_results: Option<usize>,
}

#[derive(Deserialize, Serialize)]
struct Trace {
    #[serde(rename(serialize = "trace_id"))]
    id: String,
    #[serde(skip_serializing)]
    task: Option<String>,
    started_ms: u64,
    model: Option<String>,
    harness: Option<String>,
    result: Option<TraceResult>,
}

#[derive(Deserialize, Serialize)]
struct TraceResult {
    status: String,
    instance: Option<String>,
}

#[derive(Deserialize)]
struct Failures {
    entries: Vec<ToolFailure>,
}

#[derive(Deserialize, Serialize)]
struct ToolFailure {
    task_id: String,
    recorded_at_unix_ms: u64,
    call_id: String,
    error_kind: String,
    route: Option<String>,
    status: Option<String>,
    fingerprint: Option<String>,
    wire_tool_name: String,
    client_tool_name: Option<String>,
}

#[derive(Serialize)]
struct Incident {
    task_id: String,
    trace_id: Option<String>,
    at_ms: u64,
    provider: Option<String>,
    model: Option<String>,
    harness: Option<String>,
    error: Option<String>,
    captured: bool,
    tool_errors: u64,
    elapsed_ms: Option<u64>,
    ttft_ms: Option<u64>,
    session_reused: Option<bool>,
    requested_model: Option<String>,
    protocol: Option<String>,
    #[serde(flatten)]
    transport: Transport,
}

impl Incident {
    fn task(task: Task, captured: bool) -> Self {
        Self {
            task_id: task.task_id,
            trace_id: task.route_trace,
            at_ms: task.started_at_unix_ms,
            provider: task.provider_id,
            model: task.resolved_model,
            harness: task.harness_profile,
            error: task.error_message.map(|mut message| {
                message.truncate(message.floor_char_boundary(MAX_ERROR));
                message
            }),
            captured,
            tool_errors: task.tool_error_count.unwrap_or(0),
            elapsed_ms: task.elapsed_ms,
            ttft_ms: task.ttft_ms,
            session_reused: task.session_reused,
            requested_model: task.requested_model,
            protocol: task.protocol,
            transport: Transport {
                optimization_mode: task.optimization_mode,
                stream: task.stream,
                orchestrator_mode: task.orchestrator_mode,
                vision_offloaded_images: task.vision_offloaded_images,
                zero_rtt_mcp_ops: task.zero_rtt_mcp_ops,
                spilled_tool_results: task.spilled_tool_results,
            },
        }
    }
}

/// A request can still be in the disk index after it has left the live task
/// and trace rings. Preserve evidence from each available source independently.
#[derive(Serialize)]
pub struct Report {
    requests: Vec<Incident>,
    unlinked_traces: Vec<Trace>,
    tool_failures: Vec<ToolFailure>,
    unavailable: Vec<&'static str>,
}

impl Report {
    #[must_use]
    pub fn collect<'a>(
        snapshot: &[u8],
        traces: impl IntoIterator<Item = &'a [u8]>,
        captures: &[u8],
        failures: &[u8],
        task: Option<&str>,
    ) -> Self {
        let mut unavailable = Vec::new();
        let mut by_id = BTreeMap::new();
        let selected = |id: &str| task.is_none_or(|requested| id == requested);
        if let Ok(index) = serde_json::from_slice::<Captures>(captures) {
            for record in index.records.into_iter().filter(|r| selected(&r.task_id)) {
                by_id.insert(record.task_id.clone(), Incident::task(record, true));
            }
        } else {
            unavailable.push("context_captures");
        }
        if let Ok(snapshot) = serde_json::from_slice::<Snapshot>(snapshot) {
            for record in snapshot
                .recent_tasks
                .into_iter()
                .filter(|r| selected(&r.task_id))
            {
                let failed = record.phase.as_deref() == Some("failed");
                let mut live = Incident::task(record, false);
                if let Some(existing) = by_id.get_mut(&live.task_id) {
                    live.captured = true;
                    live.error = live.error.or_else(|| existing.error.take());
                    live.tool_errors = live.tool_errors.max(existing.tool_errors);
                    *existing = live;
                } else if failed || live.error.is_some() || task.is_some() {
                    if failed && live.error.is_none() {
                        live.error = Some("Request failed".into());
                    }
                    by_id.insert(live.task_id.clone(), live);
                }
            }
        } else {
            unavailable.push("telemetry_snapshot");
        }
        let mut unlinked_traces = Vec::new();
        for bytes in traces {
            let Ok(records) = serde_json::from_slice::<Vec<Trace>>(bytes) else {
                if !unavailable.contains(&"traces_list") {
                    unavailable.push("traces_list");
                }
                continue;
            };
            for trace in records {
                let Some(id) = trace.task else {
                    // A routing rejection may precede the telemetry task itself.
                    if task.is_none() {
                        unlinked_traces.push(trace);
                    }
                    continue;
                };
                if !selected(&id) {
                    continue;
                }
                let entry = by_id.entry(id.clone()).or_insert_with(|| Incident {
                    task_id: id,
                    trace_id: None,
                    at_ms: trace.started_ms,
                    model: trace.model,
                    provider: trace.result.and_then(|r| r.instance),
                    harness: trace.harness,
                    error: None,
                    captured: false,
                    tool_errors: 0,
                    elapsed_ms: None,
                    ttft_ms: None,
                    session_reused: None,
                    requested_model: None,
                    protocol: None,
                    transport: Transport::default(),
                });
                entry.trace_id = Some(trace.id);
                entry.error.get_or_insert_with(|| {
                    "Routing failed. Read the trace for attempts.".to_owned()
                });
            }
        }
        unlinked_traces.sort_unstable_by_key(|trace| std::cmp::Reverse(trace.started_ms));
        unlinked_traces.truncate(MAX_INCIDENTS);
        let mut tool_failures = if let Ok(data) = serde_json::from_slice::<Failures>(failures) {
            data.entries
                .into_iter()
                .filter(|entry| selected(&entry.task_id))
                .collect::<Vec<_>>()
        } else {
            unavailable.push("tool_failures");
            Vec::new()
        };
        tool_failures.sort_unstable_by_key(|f| std::cmp::Reverse(f.recorded_at_unix_ms));
        tool_failures.truncate(MAX_INCIDENTS);
        let mut requests: Vec<_> = by_id
            .into_values()
            .filter(|record| {
                task.is_some()
                    || record.error.is_some()
                    || record.tool_errors > 0
                    || tool_failures
                        .iter()
                        .any(|failure| failure.task_id == record.task_id)
            })
            .collect();
        requests.sort_unstable_by_key(|r| (r.error.is_none(), std::cmp::Reverse(r.at_ms)));
        requests.truncate(MAX_INCIDENTS);
        Self {
            requests,
            unlinked_traces,
            tool_failures,
            unavailable,
        }
    }

    #[must_use]
    pub fn trace_id(&self, task: &str) -> Option<&str> {
        self.requests
            .iter()
            .find(|record| record.task_id == task)?
            .trace_id
            .as_deref()
    }

    /// This value is used as one path component. Even a damaged disk index
    /// cannot select a different route or query.
    #[must_use]
    pub fn captured_task(&self) -> Option<&str> {
        self.requests
            .iter()
            .find(|record| record.captured)
            .map(|record| record.task_id.as_str())
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 200
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
    }
}

#[derive(Deserialize)]
struct Block<'a> {
    #[serde(alias = "mime_type")]
    media_type: Option<&'a str>,
    declared_media_type: Option<String>,
    base64_bytes: Option<usize>,
    data: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow, default)]
    parts: Vec<Block<'a>>,
}

#[derive(Deserialize)]
struct Payload<'a> {
    #[serde(borrow, default)]
    messages: Vec<Message<'a>>,
    #[serde(borrow, default)]
    outbound_acp_prompt_blocks: Vec<Block<'a>>,
    payload_truncated: Option<bool>,
    upstream_wire: Option<liftgate_types::telemetry::UpstreamWireSummary>,
    #[serde(default)]
    rewrites: Vec<Rewrite>,
    #[serde(default)]
    tool_calls: Vec<Tool>,
    assistant_output_truncated: Option<bool>,
    error: Option<String>,
}

// A public report needs the transformation and outcome, never original
// prompts, code, reasoning, raw requests, command output or embedded media.
#[derive(Deserialize, Serialize)]
struct Rewrite {
    kind: String,
    message_index: Option<usize>,
    part_index: Option<usize>,
    original_bytes: usize,
    rewritten_bytes: usize,
    truncated: Option<bool>,
}

#[derive(Deserialize, Serialize)]
struct Tool {
    step_index: Option<u32>,
    route: Option<String>,
    duration_ms: Option<u64>,
    input_bytes: Option<usize>,
    output_bytes: Option<usize>,
    forwarded_output_bytes: Option<usize>,
    wire_tool_name: Option<String>,
    client_tool_name: Option<String>,
    status: Option<String>,
    error_kind: Option<String>,
    output_sanitized: Option<bool>,
    output_spilled: Option<bool>,
}

#[derive(Deserialize)]
struct Detail<'a> {
    #[serde(borrow)]
    payload: Payload<'a>,
    record: &'a RawValue,
}

/// Describe the stored image blocks without copying multi-megabyte base64 strings
/// into the model context. Both sides use the same detector as the ingress codec.
#[must_use]
pub fn inspect_capture(bytes: &[u8]) -> Option<Value> {
    let detail = serde_json::from_slice::<Detail<'_>>(bytes).ok()?;
    let describe = |side: &str, block: &Block<'_>| {
        let effective = block.media_type?;
        let declared = block.declared_media_type.as_deref().unwrap_or(effective);
        let data = block
            .data
            .and_then(|raw| raw.get().strip_prefix('"')?.strip_suffix('"'));
        // Old captures only have the label and a preview. A new correction
        // records both types even when the preview itself was over budget.
        let detected = data
            .and_then(image_signature)
            .or_else(|| block.declared_media_type.as_ref().map(|_| effective));
        let size = block.base64_bytes.or_else(|| data.map(str::len));
        Some(json!({"side":side,"declared":declared,"detected":detected,
            "mismatch":detected.is_some_and(|mime| mime != declared),"base64_bytes":size}))
    };
    let input = detail
        .payload
        .messages
        .iter()
        .rev()
        .flat_map(|m| &m.parts)
        .filter_map(|block| describe("input", block))
        .take(12);
    let outbound = detail
        .payload
        .outbound_acp_prompt_blocks
        .iter()
        .filter_map(|block| describe("outbound", block))
        .take(12);
    let images = input.chain(outbound).collect::<Vec<_>>();
    #[derive(Deserialize, Serialize)]
    struct Meta<'a> {
        task_id: &'a str,
        recorded_at_unix_ms: Option<u64>,
        session_turn_index: Option<u64>,
        total_prompt_tokens: Option<u64>,
        output_tokens: Option<u64>,
        delta_message_count: Option<usize>,
        payload_bytes: Option<u64>,
        raw_request_bytes: Option<u64>,
        spill_count: Option<usize>,
    }
    let meta: Meta<'_> = serde_json::from_str(detail.record.get()).ok()?;
    let payload = detail.payload;
    let tools = payload.tool_calls.iter().rev().take(16).collect::<Vec<_>>();
    let rewrites = payload.rewrites.iter().take(16).collect::<Vec<_>>();
    Some(
        json!({"task_id":meta.task_id,"record":meta,"message_count":payload.messages.len(),
       "wire":payload.upstream_wire,"output_truncated":payload.assistant_output_truncated,
       "error":payload.error.map(|mut text| {text.truncate(text.floor_char_boundary(4096)); text}),
       "tool_count":payload.tool_calls.len(),"last_tools":tools,
       "rewrite_count":payload.rewrites.len(),"first_rewrites":rewrites,
       "truncated":payload.payload_truncated,"images":images,
       "next":"Call liftgate_context_capture_get with this task_id to inspect the messages, tools, rewrites and upstream wire."}),
    )
}

/// Follow the pointer in a single pass. Ignore siblings instead of allocating an
/// index for every message, tool or array element in a multi-megabyte response.
struct Section<'a>(&'a [String]);

impl<'de> DeserializeSeed<'de> for Section<'_> {
    type Value = &'de RawValue;

    fn deserialize<D: de::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        match self.0.split_first() {
            Some((key, rest)) => d.deserialize_any(Select { key, rest }),
            None => <&RawValue>::deserialize(d),
        }
    }
}

struct Select<'a> {
    key: &'a str,
    rest: &'a [String],
}

impl<'de> Visitor<'de> for Select<'_> {
    type Value = &'de RawValue;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an object or array at the requested JSON Pointer")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let index = self.key.parse::<usize>().map_err(de::Error::custom)?;
        for _ in 0..index {
            if seq.next_element::<IgnoredAny>()?.is_none() {
                return Err(de::Error::custom("index out of bounds"));
            }
        }
        let found = seq
            .next_element_seed(Section(self.rest))?
            .ok_or_else(|| de::Error::custom("index out of bounds"))?;
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(found)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut found = None;
        while let Some(key) = map.next_key::<String>()? {
            if key == self.key {
                found = Some(map.next_value_seed(Section(self.rest))?);
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        found.ok_or_else(|| de::Error::custom("field not found"))
    }
}

/// The selected JSON stays borrowed until the requested page is copied. Offsets
/// are byte positions on UTF-8 boundaries, relative to the selected section.
#[must_use]
pub fn page(bytes: &[u8], pointer: &str, offset: usize) -> Option<Value> {
    let raw = if pointer.is_empty() {
        std::str::from_utf8(bytes).ok()?
    } else {
        if pointer.len() > 512 {
            return None;
        }
        let keys: Vec<_> = pointer
            .strip_prefix('/')?
            .split('/')
            .map(|key| key.replace("~1", "/").replace("~0", "~"))
            .collect();
        Section(&keys)
            .deserialize(&mut serde_json::Deserializer::from_slice(bytes))
            .ok()?
            .get()
    };
    let remaining = raw.get(offset..)?;
    let end = remaining.floor_char_boundary(PAGE_BYTES);
    let next = (end < remaining.len()).then(|| offset.saturating_add(end));
    Some(
        json!({"path":pointer,"offset":offset,"bytes":raw.len(),"next_offset":next,
        "text":remaining.get(..end)?}),
    )
}
