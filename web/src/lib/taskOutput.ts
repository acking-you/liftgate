import type { Messages } from "@/lib/i18n";
import type { TaskSnapshot } from "@/types/telemetry";

// Older servers enter "thinking" as soon as a session is bound. It does
// not itself prove that a public block has crossed the provider boundary.
export function taskPhaseLabel(task: TaskSnapshot, m: Messages): string {
  if (task.phase !== "thinking") return m.overview.phase[task.phase];
  return task.thought_chars > 0 ? m.overview.publicOutput.received : m.overview.publicOutput.waiting;
}

export function firstArrivals(task: TaskSnapshot, m: Messages) {
  const t = m.overview.publicOutput;
  const arrivals = [
    { label: t.summary, ms: task.first_summary_ms },
    { label: t.text, ms: task.first_text_ms },
    { label: t.tool, ms: task.first_tool_ms },
  ];
  return arrivals.filter((entry): entry is {label: string; ms: number} =>
    typeof entry.ms === "number" && Number.isFinite(entry.ms) && entry.ms >= 0,
  ).sort((a, b) => a.ms - b.ms);
}

export function firstOutputLabel(task: TaskSnapshot, m: Messages): string {
  if (task.stop_reason === "tool_use" && task.client_tool_calls.length &&
      !task.output_chars && !task.thought_chars) return m.overview.publicOutput.toolOnly;
  // Do not infer ordering from a shared billing receipt or old character counters.
  const first = firstArrivals(task, m).filter(event => event.ms === task.ttft_ms);
  return first.length === 1 ? first[0]?.label ?? "" : "";
}
