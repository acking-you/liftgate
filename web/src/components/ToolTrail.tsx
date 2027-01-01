import { useState } from "react";
import { Braces, CircleDashed, CornerDownRight, Globe2, LoaderCircle, Wrench } from "lucide-react";
import { useGateway } from "@/hooks/gateway";
import { orchestratorModeLabel } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import { baseToolName, classifyTool, displayToolName, errorKindLabel, isFailure } from "@/lib/toolcalls";
import { activityPreview } from "@/lib/webtools";
import type { TaskSnapshot, ToolCallRecord } from "@/types/telemetry";

const VISIBLE_GROUPS = 6;

interface Group {
  name: string;
  key: string;
  query: string;
  count: number;
  record?: ToolCallRecord;
  failed: boolean;
  pending: boolean;
  orchestrator: boolean;
}

/** Prefer the call ledger for outcomes. A task still knows its client calls after eviction. */
function summarize(task: TaskSnapshot, records: readonly ToolCallRecord[]) {
  const groups = new Map<string, Group>();
  const nested = new Map<string, number>();
  const counts = new Map<string, number>();
  const add = (name: string, record?: ToolCallRecord) => {
    const hosted = record?.route === "provider_hosted";
    const query = hosted ? activityPreview(record.input_preview) : "";
    // Separate searches with different queries or outcomes. A failed search
    // should not color every successful lookup in the same turn red.
    const key = hosted || record?.client_wait ? JSON.stringify([name, record.status, query, record.route]) : "local:" + name;
    const group = groups.get(key) ?? {
      name, key, query, count: 0, record, failed: false, pending: false,
      orchestrator: record?.is_orchestrator ?? classifyTool(name) === "orchestrator",
    };
    group.count++;
    if (record) {
      group.failed ||= isFailure(record);
      group.pending ||= record.status === "pending";
      if (!group.record || isFailure(record)) group.record = record;
      for (const [tool, n] of Object.entries(record.nested_tool_sites ?? {})) {
        nested.set(tool, (nested.get(tool) ?? 0) + n);
      }
    }
    groups.set(key, group);
  };
  for (const record of records) {
    const name = displayToolName(record);
    add(name, record);
    if (record.route === "client_roundtrip" || record.client_tool_name) {
      counts.set(name, (counts.get(name) ?? 0) + 1);
    }
  }
  for (const name of task.client_tool_calls) {
    const seen = counts.get(name) ?? 0;
    if (seen) counts.set(name, seen - 1);
    else add(name);
  }
  return { groups: [...groups.values()], nested: [...nested.entries()] };
}

/** Tool names and outcomes stay visible without opening the request inspector. */
export function ToolTrail({ task, includeHosted = true }: { task: TaskSnapshot; includeHosted?: boolean }) {
  const { callsByTask } = useGateway();
  const { m } = useI18n();
  const t = m.tools.hosted;
  const [expanded, setExpanded] = useState(false);
  const records = callsByTask.get(task.task_id) ?? [];
  const { groups, nested } = summarize(task, includeHosted ? records : records.filter((call) => call.route !== "provider_hosted"));
  const mode = task.orchestrator_mode ?? records.find((call) => call.orchestrator_mode)?.orchestrator_mode;
  const firstOrchestrator = groups.find((group) => group.orchestrator);
  const enabledOnly = mode && mode !== "direct" && mode !== "claude_bash_first" && !firstOrchestrator;
  if (!groups.length && !enabledOnly) return null;
  const visible = expanded ? groups : groups.slice(0, VISIBLE_GROUPS);
  // Keep a recorded call visible if it follows a long list of direct tools.
  if (!expanded && firstOrchestrator && !visible.includes(firstOrchestrator)) {
    visible[VISIBLE_GROUPS - 1] = firstOrchestrator;
  }
  return (
    <span className="lg-tool-trail">
      {enabledOnly && (
        <span className="lg-tool-bit" title={t.modeHint}>
          <CircleDashed /><span className="truncate">CodeMode · {orchestratorModeLabel(mode)}</span><b>×0</b>
        </span>
      )}
      {visible.map(({ key, name, query, count, record, orchestrator, failed, pending }) => {
        const hosted = record?.route === "provider_hosted";
        const unfinished = record?.status === "abandoned";
        const label = hosted && name === "web_search" ? t.search
          : hosted && name === "web_fetch" ? t.fetch : baseToolName(name);
        const Icon = pending ? LoaderCircle : unfinished ? CircleDashed : hosted && classifyTool(name) === "web"
          ? Globe2 : orchestrator || name.startsWith("code_") ? Braces : Wrench;
        const kind = failed ? "error" : unfinished ? "incomplete" : pending ? "pending" : hosted ? "hosted" : orchestrator ? "code" : undefined;
        const content = <>
          <Icon className={pending ? "animate-spin motion-reduce:animate-none" : undefined} />
          <span className="truncate">{orchestrator ? "CodeMode · " : ""}{label}</span>
          {(count > 1 || orchestrator) && <b>×{count}</b>}
          {query && <span className="min-w-0 truncate font-normal">{query}</span>}
        </>;
        const state = record?.status;
        const status = record?.client_wait && state === "pending" ? m.tools.clientWait.waiting
          : record?.client_wait && unfinished ? m.tools.clientWait.missing
          : !state ? "" : state === "error" ? errorKindLabel(record?.error_kind)
          : state === "preflight_rejected" ? m.tools.status.preflight : m.tools.status[state];
        const title = [name, query, status].filter(Boolean).join(" · ");
        return record ? (
          <a key={key} className="lg-tool-bit" data-kind={kind} title={title}
            href={"#/tools/" + encodeURIComponent(record.call_id)}
            onClick={(event) => event.stopPropagation()} onKeyDown={(event) => event.stopPropagation()}>
            {content}
          </a>
        ) : <span key={key} className="lg-tool-bit" data-kind={kind} title={title}>{content}</span>;
      })}
      {groups.length > VISIBLE_GROUPS && (
        <button type="button" className="lg-tool-bit lg-link" aria-expanded={expanded}
          onClick={(event) => { event.stopPropagation(); setExpanded(!expanded); }}
          onKeyDown={(event) => event.stopPropagation()}>
          {expanded ? t.collapse : t.expand(groups.length - VISIBLE_GROUPS)}
        </button>
      )}
      {nested.length > 0 && (
        <span className="lg-tool-sites" title={t.sitesHint}>
          <span className="inline-flex items-center gap-1 text-fg-3">
            <CornerDownRight className="size-3" />{t.sites(nested.reduce((n, [, num]) => n + num, 0))}
          </span>
          {nested.map(([name, n]) => (
            <span key={name} className="lg-num inline-flex min-w-0 max-w-full gap-1 text-accent" title={name}>
              <span className="truncate">{baseToolName(name)}</span><b>×{n}</b>
            </span>
          ))}
        </span>
      )}
    </span>
  );
}
