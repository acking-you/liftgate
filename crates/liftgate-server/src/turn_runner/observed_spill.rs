//! Records the tool results an outbound ACP prompt plan spilled, for the Tool Calls and Context
//! views.

use super::*;

/// [`TruncationSpillSink`] decorator that forwards outbound prompt-plan tool-result spills into
/// `ToolCallStore` and full-context rewrite telemetry so archival and warm XML truncations expose
/// the same visual diff as suspended MCP replies.
pub(super) struct ObservedSpillSink<'a, S> {
    inner: &'a mut S,
    task_guard: &'a ActiveTaskGuard,
    prior_messages: &'a [CanonicalMessage],
    messages: &'a [CanonicalMessage],
    excerpts: Vec<(String, String)>,
}

impl<'a, S> ObservedSpillSink<'a, S> {
    pub(super) fn new(
        inner: &'a mut S,
        task_guard: &'a ActiveTaskGuard,
        prior_messages: &'a [CanonicalMessage],
        messages: &'a [CanonicalMessage],
    ) -> Self {
        Self {
            inner,
            task_guard,
            prior_messages,
            messages,
            excerpts: Vec::new(),
        }
    }

    pub(super) fn finish(self) {
        if self.excerpts.is_empty() {
            return;
        }
        let outputs: HashMap<_, _> = self
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .filter_map(|part| {
                if let CanonicalPart::ToolResult {
                    call_id, output, ..
                } = part
                {
                    Some((call_id.as_str(), output.as_str()))
                } else {
                    None
                }
            })
            .collect();
        for (id, excerpt) in self.excerpts {
            if let Some(original) = outputs.get(id.as_str()) {
                let name = crate::provider_runtime::find_tool_name_for_call_id(self.messages, &id)
                    .or_else(|| {
                        crate::provider_runtime::find_tool_name_for_call_id(
                            self.prior_messages,
                            &id,
                        )
                    })
                    .unwrap_or("tool");
                self.task_guard
                    .record_observed_tool_result_spill(&id, name, original, &excerpt);
            }
        }
    }
}

impl<S: liftgate_types::session_key::TruncationSpillSink>
    liftgate_types::session_key::TruncationSpillSink for ObservedSpillSink<'_, S>
{
    fn spill_reader(&self) -> liftgate_types::session_key::SpillReaderName {
        self.inner.spill_reader()
    }

    fn spill_truncated_content(&mut self, kind_label: &str, full_content: &str) -> Option<String> {
        self.inner.spill_truncated_content(kind_label, full_content)
    }

    fn spill_for_budget(&mut self, kind: &str, text: &str, budget: usize) -> Option<String> {
        self.inner.spill_for_budget(kind, text, budget)
    }

    fn record_spilled_tool_result(&mut self, call_id: &str, forwarded: &str) {
        // Text comes from the bounded outbound plan, never clone the full original here.
        if self.excerpts.len() < 256 && call_id.len() <= 1024 {
            self.excerpts
                .push((call_id.to_owned(), forwarded.to_owned()));
        }
    }

    fn observation_checkpoint(&self) -> usize {
        self.excerpts.len()
    }

    fn discard_observations(&mut self, staged: std::ops::Range<usize>) {
        let end = staged.end.min(self.excerpts.len());
        self.excerpts.drain(staged.start.min(end)..end);
    }
}
