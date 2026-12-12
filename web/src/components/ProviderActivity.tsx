import type * as React from "react";
import { useState } from "react";
import { ArrowUpRight, ChevronDown } from "lucide-react";
import { StatusPill } from "@/components/ToolCallInspector";
import { ToolGlyph, ToolInputView } from "@/components/ToolExchange";
import { ToolResultComparison } from "@/components/ToolResultComparison";
import { Button, Disclosure, Loading, Note } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useRevisionResource } from "@/hooks/useResource";
import { formatDurationMs, formatSmartTime } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { isFailure, recordKind } from "@/lib/toolcalls";
import { activityPreview, parseWebInput } from "@/lib/webtools";
import type { ToolCallRecord } from "@/types/telemetry";

const RECENT = 6;

function Exchange({ record }: { record: ToolCallRecord }): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.tools.hosted;
  const detail = useRevisionResource(() => client.toolCallDetail(record.call_id), record.call_id, record.revision);
  const call = detail.data;
  if (!call) {
    if (detail.status === "loading") return <Loading />;
    return <Note tone="warn">{detail.error || t.expired}</Note>;
  }
  return (
    <div className="flex min-w-0 flex-col gap-3">
      {call.wire_arguments !== "{}" && (
        <ToolInputView toolName={call.wire_tool_name} raw={call.wire_arguments} maxHeight={240} />
      )}
      <ToolResultComparison call={call} />
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="lg-num text-xs text-fg-3">
          {call.provider_id} · {call.wire_tool_name} · {formatSmartTime(call.started_at_unix_ms)}
        </span>
        <a className="lg-link" href={"#/tools/" + encodeURIComponent(call.call_id)}>
          {t.details} <ArrowUpRight />
        </a>
      </div>
    </div>
  );
}

function ProviderCall({ call }: { call: ToolCallRecord }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.tools.hosted;
  const label = call.wire_tool_name === "web_search" ? t.search
    : call.wire_tool_name === "web_fetch" ? (parseWebInput(call.input_preview)?.prompt ? t.find : t.fetch)
    : call.wire_tool_name;
  const input = activityPreview(call.input_preview);
  const failed = isFailure(call);
  return (
    <Disclosure
      tone={failed ? "err" : undefined}
      head={
        <>
          <ToolGlyph kind={recordKind(call)} size="sm" failed={failed} />
          <span className="shrink-0 font-medium">{label}</span>
          <span className="min-w-0 truncate text-fg-2" title={input}>{input || t.noInput}</span>
        </>
      }
      meta={
        <span className="inline-flex items-center gap-2">
          {call.duration_ms != null && <span className="max-sm:hidden">{formatDurationMs(call.duration_ms)}</span>}
          <StatusPill record={call} />
        </span>
      }
    >
      <Exchange record={call} />
    </Disclosure>
  );
}

/** Live records are already in the telemetry stream. Only expanded rows fetch their bodies. */
export function ProviderActivity({
  taskId,
  fallback,
}: {
  taskId?: string;
  fallback?: React.ReactNode;
}): React.JSX.Element | null {
  const { callsByTask } = useGateway();
  const { m } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const calls = taskId && callsByTask.get(taskId)?.filter((call) => call.route === "provider_hosted");
  if (!calls || !calls.length) return fallback ? <>{fallback}</> : null;
  const hidden = expanded ? 0 : Math.max(0, calls.length - RECENT);
  return (
    <section className="flex min-w-0 flex-col gap-1.5" aria-label={m.tools.hosted.title}>
      <div className="flex items-center justify-between gap-2 text-xs text-fg-3">
        <span>{m.tools.hosted.title} · {calls.length}</span>
        <a className="lg-link" href={"#/tools/hosted:" + encodeURIComponent(taskId)}>
          {m.tools.hosted.filter} <ArrowUpRight />
        </a>
      </div>
      {hidden > 0 && (
        <Button size="sm" variant="ghost" onClick={() => setExpanded(true)}>
          <ChevronDown />{m.tools.hosted.more(hidden)}
        </Button>
      )}
      {calls.slice(hidden).map((call) => <ProviderCall key={call.call_id} call={call} />)}
    </section>
  );
}
