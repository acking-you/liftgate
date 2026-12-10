import * as React from "react";
import { useMemo, useState } from "react";
import { CodeBlock, ProseBlock } from "@/components/CodeBlock";
import { DiffBlock } from "@/components/ContextRewrites";
import { SegmentedBar } from "@/components/charts";
import { Button, Disclosure, Pill, SearchInput, Segmented, Tag, type Tone } from "@/components/ui";
import { blockLabel, splitDocBlocks } from "@/lib/docblocks";
import { byteLength, formatBytes } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { prettyJson } from "@/lib/toolcalls";
import type {
  CapturedForwardedTool,
  CapturedFullMessage,
  CapturedFullPart,
  CapturedToolSpec,
  ContextRewrite,
  FullContextPayload,
  ProviderHostPromptTrace,
} from "@/types/telemetry";

/** Harness instructions the agy bridge carries inside its session prompt. */
const HARNESS_BLOCK_TAGS = new Set(["caller_system_instructions"]);

function partBytes(part: CapturedFullPart): number {
  return part.kind === "image" ? part.base64_bytes : part.bytes;
}

function isPromptMessage(msg: CapturedFullMessage): boolean {
  return msg.role === "system" || msg.role === "developer";
}

function isPromptPart(msg: CapturedFullMessage, part: CapturedFullPart): boolean {
  return part.kind === "text" && (isPromptMessage(msg) || part.is_developer_instructions);
}

/** A system / developer text part sent by the harness. */
interface PromptPart {
  messageIndex: number;
  partIndex: number;
  role: string;
  text: string;
  rewrite: ContextRewrite | null;
}

function promptParts(messages: readonly CapturedFullMessage[], rewrites: readonly ContextRewrite[]): PromptPart[] {
  const out: PromptPart[] = [];
  for (const msg of messages) {
    msg.parts.forEach((part, partIndex) => {
      if (part.kind !== "text" || !isPromptPart(msg, part)) return;
      const rewrite =
        rewrites.find(
          (rw) =>
            rw.kind.startsWith("prompt_") &&
            rw.message_index === msg.index &&
            (rw.part_index == null || rw.part_index === partIndex),
        ) ?? null;
      out.push({ messageIndex: msg.index, partIndex, role: msg.role, text: part.text, rewrite });
    });
  }
  return out;
}

/** Bytes of a prompt part as forwarded upstream. */
function sentPromptBytes(part: PromptPart): number {
  if (!part.rewrite) return byteLength(part.text);
  return part.rewrite.rewritten == null ? 0 : part.rewrite.rewritten_bytes;
}

/** One tool definition rendered as comparable text: name, kind, description, pretty schema. */
function definitionText(
  name: string,
  kind: string,
  description: string | null | undefined,
  schema: string | null | undefined,
): string {
  const pretty = schema ? (prettyJson(schema) ?? schema) : "";
  return [`name: ${name}`, `kind: ${kind}`, description ? `\n${description.trim()}` : "", pretty ? `\n${pretty}` : ""]
    .join("\n")
    .trim();
}

type ToolStatus = "same" | "changed" | "added" | "folded" | "hidden";
type ToolFilter = "all" | ToolStatus;

const STATUS_ORDER: readonly ToolStatus[] = ["changed", "added", "folded", "hidden", "same"];

interface ToolRow {
  key: string;
  name: string;
  status: ToolStatus;
  client: CapturedToolSpec | null;
  forwarded: CapturedForwardedTool | null;
  original: string;
  sent: string;
  /** Upstream bytes when sent, otherwise the client declaration's bytes. */
  bytes: number;
}

function statusTone(status: ToolStatus): Tone {
  if (status === "changed") return "accent";
  if (status === "added") return "ok";
  if (status === "folded" || status === "hidden") return "warn";
  return "neutral";
}

function forwardedText(tool: CapturedForwardedTool): string {
  return definitionText(tool.name, tool.kind ?? "function", tool.description, tool.input_schema);
}

function buildToolRows(client: readonly CapturedToolSpec[], forwarded: readonly CapturedForwardedTool[]): ToolRow[] {
  const rows: ToolRow[] = [];
  const consumed = new Set<string>();
  // A captured catalog can contain thousands of caller tools. Index each upstream
  // definition once; keep the first match, as in wire order.
  const byName = new Map<string, CapturedForwardedTool>();
  const single = new Map<string, CapturedForwardedTool>();
  const hosts = new Map<string, CapturedForwardedTool>();
  for (const tool of forwarded) {
    if (!byName.has(tool.name)) byName.set(tool.name, tool);
    const serves = tool.serves ?? [];
    for (const name of serves) {
      if (!hosts.has(name)) hosts.set(name, tool);
      if (serves.length === 1 && !single.has(name)) single.set(name, tool);
    }
  }
  for (const spec of client) {
    const original = definitionText(spec.name, spec.kind, spec.description, spec.schema_or_format);
    const direct = byName.get(spec.name) ?? single.get(spec.name);
    if (direct) {
      consumed.add(direct.name);
      const sent = forwardedText(direct);
      rows.push({
        key: `c:${spec.name}`,
        name: spec.name,
        status: sent === original ? "same" : "changed",
        client: spec,
        forwarded: direct,
        original,
        sent,
        bytes: direct.bytes,
      });
      continue;
    }
    const host = hosts.get(spec.name) ?? null;
    rows.push({
      key: `c:${spec.name}`,
      name: spec.name,
      status: host ? "folded" : "hidden",
      client: spec,
      forwarded: host,
      original,
      sent: "",
      bytes: spec.schema_bytes,
    });
  }
  for (const f of forwarded) {
    if (consumed.has(f.name)) continue;
    rows.push({
      key: `f:${f.name}`,
      name: f.name,
      status: "added",
      client: null,
      forwarded: f,
      original: "",
      sent: forwardedText(f),
      bytes: f.bytes,
    });
  }
  return rows.sort((a, b) => b.bytes - a.bytes);
}

/** One block lg added on top of the harness prompt. */
export interface InjectedRow {
  key: string;
  source: string;
  tag: string | null;
  label: string | null;
  text: string;
  bytes: number;
  fromHarness: boolean;
}

export function injectedRows(payload: FullContextPayload): InjectedRow[] {
  const sources: Array<{ kind: string; text: string }> = (payload.injected_system ?? []).map((b) => ({
    kind: b.kind,
    text: b.text,
  }));
  const append = payload.acp_system_append;
  // HTTP turns also report their bridge rules as `acp_system_append`.
  if (append && !sources.some((b) => b.text.trim() === append.trim())) {
    sources.unshift({ kind: "acp_append", text: append });
  }
  const delta = payload.tools_delta_xml;
  if (delta) {
    // A compaction turn sends its directive where a warm turn sends its tool changes.
    const kind = delta.trimStart().startsWith("<compaction_directive>") ? "compaction_directive" : "tools_delta";
    sources.push({ kind, text: delta });
  }
  const rows: InjectedRow[] = [];
  sources.forEach((source, sourceIdx) => {
    const segments = splitDocBlocks(source.text);
    if (!segments) {
      rows.push({
        key: `${sourceIdx}`,
        source: source.kind,
        tag: null,
        label: null,
        text: source.text,
        bytes: byteLength(source.text),
        fromHarness: false,
      });
      return;
    }
    segments.forEach((seg, segIdx) => {
      const text = seg.kind === "text" ? seg.text : seg.body;
      rows.push({
        key: `${sourceIdx}.${segIdx}`,
        source: source.kind,
        tag: seg.kind === "block" ? seg.tag : null,
        label: seg.kind === "block" ? blockLabel(seg.attrs) : null,
        text,
        bytes: byteLength(text),
        fromHarness: seg.kind === "block" && HARNESS_BLOCK_TAGS.has(seg.tag),
      });
    });
  });
  return rows;
}

type MessageKind = "user" | "assistant" | "reasoning" | "tool_call" | "tool_result" | "image";

function messageKind(msg: CapturedFullMessage, part: CapturedFullPart): MessageKind {
  if (part.kind === "text") return msg.role === "assistant" ? "assistant" : "user";
  return part.kind;
}

function SectionHead({ title, hint, meta }: { title: string; hint?: string; meta?: React.ReactNode }): React.JSX.Element {
  return (
    <div className="flex flex-col gap-0.5">
      <div className="flex items-baseline justify-between gap-2">
        <h3 className="m-0 text-[13.5px] font-semibold text-fg">{title}</h3>
        {meta && <span className="lg-num text-[12px] text-fg-3">{meta}</span>}
      </div>
      {hint && <p className="lg-hint m-0">{hint}</p>}
    </div>
  );
}

function TextSegment({ text, title }: { text: string; title: React.ReactNode }): React.JSX.Element {
  return (
    <Disclosure head={title} meta={formatBytes(byteLength(text))}>
      <ProseBlock text={text} maxHeight={420} />
    </Disclosure>
  );
}

function PromptPartView({ part }: { part: PromptPart }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.structure;
  const segments = useMemo(() => splitDocBlocks(part.text), [part.text]);
  const preview = (text: string): React.ReactNode => (
    <span className="lg-clip min-w-0 text-fg-2">{text.slice(0, 100)}</span>
  );
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex flex-wrap items-center gap-1.5 text-[12px] text-fg-3">
        <Tag>{part.role}</Tag>
        <span className="lg-num">
          #{part.messageIndex}.{part.partIndex} · {formatBytes(byteLength(part.text))}
          {part.rewrite && ` → ${formatBytes(sentPromptBytes(part))}`}
        </span>
        {part.rewrite && <Pill tone="accent">{t.rewritten}</Pill>}
      </div>
      {part.rewrite && (
        <Disclosure head={<span className="font-medium text-accent">{t.showDiff}</span>}>
          <DiffBlock original={part.rewrite.original} rewritten={part.rewrite.rewritten ?? ""} maxHeight={420} />
        </Disclosure>
      )}
      {segments ? (
        segments.map((seg, idx) =>
          seg.kind === "text" ? (
            <TextSegment key={idx} text={seg.text} title={preview(seg.text)} />
          ) : (
            <Disclosure
              key={idx}
              head={
                <>
                  <span className="lg-num flex-none font-medium text-fg-2">&lt;{seg.tag}&gt;</span>
                  {blockLabel(seg.attrs) && (
                    <span className="lg-num lg-clip min-w-0 text-[11.5px] text-fg-4">{blockLabel(seg.attrs)}</span>
                  )}
                </>
              }
              meta={formatBytes(byteLength(seg.body))}
            >
              <CodeBlock code={seg.body} language="text" title={`<${seg.tag}>`} wrap maxHeight={420} />
            </Disclosure>
          ),
        )
      ) : (
        <TextSegment text={part.text} title={preview(part.text)} />
      )}
    </div>
  );
}

function ToolRowView({ row }: { row: ToolRow }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.structure;
  const label =
    row.status === "folded" ? t.statusFolded(row.forwarded?.name ?? "") : t.status[row.status];
  const serves = row.forwarded?.serves ?? [];
  const mounted = row.forwarded && row.status !== "folded" ? row.forwarded : null;
  return (
    <Disclosure
      head={
        <>
          <span className="lg-num flex-none font-medium text-fg">{row.name}</span>
          <Pill tone={statusTone(row.status)}>{label}</Pill>
          {mounted && <Tag>{t.role[mounted.role] ?? mounted.role}</Tag>}
          {mounted && mounted.name !== row.name && (
            <span className="lg-num lg-clip min-w-0 text-[11.5px] text-fg-4">→ {mounted.name}</span>
          )}
        </>
      }
      meta={formatBytes(row.bytes)}
    >
      <div className="flex flex-col gap-2">
        {mounted && serves.length > 0 && (serves.length > 1 || serves[0] !== row.name) && (
          <p className="lg-hint m-0">{t.serves(serves.join(", "))}</p>
        )}
        {row.status === "hidden" && <p className="lg-hint m-0">{t.hiddenHint}</p>}
        {row.status === "same" ? (
          <CodeBlock code={row.sent} language="text" wrap maxHeight={420} />
        ) : row.status === "folded" || row.status === "hidden" ? (
          <CodeBlock code={row.original} language="text" wrap maxHeight={420} />
        ) : (
          <DiffBlock original={row.original} rewritten={row.sent} maxHeight={480} />
        )}
      </div>
    </Disclosure>
  );
}

export function InjectedRowView({ row }: { row: InjectedRow }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.structure;
  return (
    <Disclosure
      head={
        <>
          {row.fromHarness ? <Tag>{t.fromHarness}</Tag> : <Pill tone="ok">+</Pill>}
          <span className="flex-none font-medium text-fg-2">{t.kind[row.source] ?? row.source}</span>
          {row.tag && <span className="lg-num lg-clip min-w-0 text-[11.5px] text-fg-4">&lt;{row.tag}&gt;</span>}
          {row.label && <span className="lg-num lg-clip min-w-0 text-[11.5px] text-fg-4">{row.label}</span>}
        </>
      }
      meta={formatBytes(row.bytes)}
    >
      {row.fromHarness ? (
        <CodeBlock code={row.text} language="text" wrap maxHeight={420} />
      ) : (
        <DiffBlock original="" rewritten={row.text} maxHeight={480} />
      )}
    </Disclosure>
  );
}

function dispositionTone(disposition: string): Tone {
  if (disposition === "overridden_by_gateway") return "ok";
  if (disposition === "base_retained_context_suppressed") return "accent";
  if (disposition === "retained_with_append") return "warn";
  return "neutral";
}

export function ProviderHostPromptSection({
  trace,
}: {
  trace: ProviderHostPromptTrace;
}): React.JSX.Element {
  const { m } = useI18n();
  const h = m.context.structure.hostPrompt;
  const hostComponents = trace.host_components ?? [];
  const suppressed = trace.suppressed_or_neutralized ?? [];
  const agentLabel = [trace.agent_name, trace.agent_version].filter(Boolean).join(" ");
  const dispositionLabel = h.disposition[trace.disposition] ?? trace.disposition;

  return (
    <section className="flex flex-col gap-2">
      <SectionHead
        title={h.title}
        hint={h.hint}
        meta={
          <Pill tone={dispositionTone(trace.disposition)}>{dispositionLabel}</Pill>
        }
      />
      <div className="flex flex-col gap-2 rounded-md border border-line bg-surface px-3 py-2.5">
        <div className="flex flex-wrap items-center gap-1.5 text-[12px]">
          <Tag>{trace.driver}</Tag>
          {agentLabel && <Tag>{agentLabel}</Tag>}
          <Pill tone={trace.session_reused ? "neutral" : "accent"}>
            {trace.session_reused ? h.sessionWarm : h.sessionInit}
          </Pill>
          <code className="lg-num text-[11.5px] text-fg-3">{trace.session_wire_field}</code>
        </div>
        <p className="lg-hint m-0">{h.opaqueNote}</p>
        {hostComponents.length > 0 && (
          <Disclosure head={<span className="font-medium text-fg-2">{h.hostSurface(hostComponents.length)}</span>}>
            <ul className="m-0 flex flex-col gap-1.5 pl-4 text-[12px] text-fg-2">
              {hostComponents.map((item, idx) => (
                <li key={idx} className="leading-relaxed">
                  {item}
                </li>
              ))}
            </ul>
          </Disclosure>
        )}
        {suppressed.length > 0 && (
          <Disclosure
            head={<span className="font-medium text-fg-2">{h.suppressedSurface(suppressed.length)}</span>}
            defaultOpen
          >
            <ul className="m-0 flex flex-col gap-1.5 pl-4 text-[12px] text-fg-2">
              {suppressed.map((item, idx) => (
                <li key={idx} className="leading-relaxed">
                  {item}
                </li>
              ))}
            </ul>
          </Disclosure>
        )}
        {trace.effective_system_prompt && (
          <Disclosure
            head={<span className="font-medium text-fg-2">{h.effectivePayload}</span>}
            meta={formatBytes(trace.effective_system_bytes || byteLength(trace.effective_system_prompt))}
          >
            <CodeBlock
              code={trace.effective_system_prompt}
              language="xml"
              title={trace.session_wire_field}
              wrap
              maxHeight={480}
            />
          </Disclosure>
        )}
      </div>
    </section>
  );
}

/** Every part of one captured request, split out, with lg's changes shown as diffs. */
export function RequestStructureView({
  payload,
  onOpenTimeline,
}: {
  payload: FullContextPayload;
  onOpenTimeline?: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.structure;
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<ToolFilter>("all");
  const rewrites = payload.rewrites ?? [];
  const prompts = useMemo(() => promptParts(payload.messages, rewrites), [payload.messages, rewrites]);
  const forwarded = payload.forwarded_tools ?? [];
  const hasForwarded = forwarded.length > 0;
  const toolRows = useMemo(
    () =>
      hasForwarded
        ? buildToolRows(payload.client_tools, forwarded)
        : [...payload.client_tools]
            .sort((a, b) => b.schema_bytes - a.schema_bytes)
            .map(
              (spec): ToolRow => ({
                key: `c:${spec.name}`,
                name: spec.name,
                status: "same",
                client: spec,
                forwarded: null,
                original: "",
                sent: definitionText(spec.name, spec.kind, spec.description, spec.schema_or_format),
                bytes: spec.schema_bytes,
              }),
            ),
    [hasForwarded, payload.client_tools, forwarded],
  );
  const injected = useMemo(() => injectedRows(payload), [payload]);

  const breakdown = useMemo(() => {
    const totals = new Map<MessageKind, { count: number; bytes: number }>();
    let bytes = 0;
    for (const msg of payload.messages) {
      for (const part of msg.parts) {
        if (isPromptPart(msg, part)) continue;
        const kind = messageKind(msg, part);
        const entry = totals.get(kind) ?? { count: 0, bytes: 0 };
        entry.count += 1;
        entry.bytes += partBytes(part);
        totals.set(kind, entry);
        bytes += partBytes(part);
      }
    }
    return { totals, bytes };
  }, [payload.messages]);

  const harnessPromptBytes = prompts.reduce((sum, p) => sum + byteLength(p.text), 0);
  const promptBytes = prompts.reduce((sum, p) => sum + sentPromptBytes(p), 0);
  const injectedBytes = injected.reduce((sum, row) => sum + (row.fromHarness ? 0 : row.bytes), 0);
  const clientToolBytes = payload.client_tools.reduce((sum, tool) => sum + tool.schema_bytes, 0);
  const forwardedToolBytes = forwarded.reduce((sum, tool) => sum + tool.bytes, 0);
  const conversationCount = payload.messages.filter((msg) => !isPromptMessage(msg)).length;
  const deltaCount = payload.messages.filter((msg) => msg.in_delta).length;

  const statusCounts = useMemo(() => {
    const counts = new Map<ToolStatus, number>();
    for (const row of toolRows) counts.set(row.status, (counts.get(row.status) ?? 0) + 1);
    return counts;
  }, [toolRows]);
  const q = query.trim().toLowerCase();
  const shownRows = toolRows.filter(
    (row) => (filter === "all" || row.status === filter) && (q === "" || row.name.toLowerCase().includes(q)),
  );

  return (
    <div className="flex min-w-0 flex-col gap-5">
      <div className="lg-well">
        <SegmentedBar
          ariaLabel={t.aria}
          format={formatBytes}
          parts={[
            { key: "prompt", label: t.partPrompt, value: promptBytes, color: "var(--lg-s1)" },
            { key: "injected", label: t.partInjected, value: injectedBytes, color: "var(--lg-s2)" },
            {
              key: "tools",
              label: t.partTools,
              value: hasForwarded ? forwardedToolBytes : clientToolBytes,
              color: "var(--lg-s4)",
              ink: "dark",
            },
            { key: "messages", label: t.partMessages, value: breakdown.bytes, color: "var(--lg-s-neutral)" },
          ]}
        />
      </div>

      {payload.provider_host_prompt && <ProviderHostPromptSection trace={payload.provider_host_prompt} />}

      <section className="flex flex-col gap-2">
        <SectionHead
          title={t.prompts}
          hint={t.promptsHint}
          meta={
            harnessPromptBytes === promptBytes
              ? formatBytes(promptBytes)
              : `${formatBytes(harnessPromptBytes)} → ${formatBytes(promptBytes)}`
          }
        />
        {prompts.length === 0 ? (
          <p className="lg-hint m-0">{t.noPrompts}</p>
        ) : (
          prompts.map((part) => <PromptPartView key={`${part.messageIndex}.${part.partIndex}`} part={part} />)
        )}
      </section>

      <section className="flex flex-col gap-2">
        <SectionHead title={t.injected} hint={t.injectedHint} meta={formatBytes(injectedBytes)} />
        {injected.length === 0 ? (
          <p className="lg-hint m-0">{t.noInjected}</p>
        ) : (
          injected.map((row) => <InjectedRowView key={row.key} row={row} />)
        )}
      </section>

      <section className="flex flex-col gap-2">
        <SectionHead
          title={t.tools}
          hint={hasForwarded ? t.toolsHint(payload.client_tools.length, forwarded.length) : t.toolsLegacy}
          meta={
            hasForwarded
              ? `${formatBytes(clientToolBytes)} → ${formatBytes(forwardedToolBytes)}`
              : formatBytes(clientToolBytes)
          }
        />
        {toolRows.length === 0 ? (
          <p className="lg-hint m-0">{t.noTools}</p>
        ) : (
          <div className="flex flex-wrap items-center justify-between gap-2">
            {hasForwarded ? (
              <Segmented<ToolFilter>
                ariaLabel={t.filterAria}
                value={filter}
                onChange={setFilter}
                options={[
                  { value: "all", label: t.filterAll, count: toolRows.length },
                  ...STATUS_ORDER.filter((status) => statusCounts.has(status)).map((status) => ({
                    value: status,
                    label: t.status[status],
                    count: statusCounts.get(status),
                  })),
                ]}
              />
            ) : (
              <span />
            )}
            {toolRows.length > 10 && (
              <SearchInput value={query} onChange={setQuery} placeholder={t.filter} className="w-52" />
            )}
          </div>
        )}
        {shownRows.map((row) => (
          <ToolRowView key={row.key} row={row} />
        ))}
      </section>

      <section className="flex flex-col gap-2">
        <SectionHead
          title={t.messages}
          hint={t.messagesHint(conversationCount, deltaCount)}
          meta={formatBytes(breakdown.bytes)}
        />
        <div className="flex flex-wrap items-center gap-1.5">
          {(["user", "assistant", "reasoning", "tool_call", "tool_result", "image"] as const)
            .filter((kind) => breakdown.totals.has(kind))
            .map((kind) => {
              const entry = breakdown.totals.get(kind);
              return (
                <Tag key={kind}>
                  {t.messageKind[kind]} <span className="lg-num">{entry?.count ?? 0}</span> ·{" "}
                  <span className="lg-num">{formatBytes(entry?.bytes ?? 0)}</span>
                </Tag>
              );
            })}
          {onOpenTimeline && (
            <Button size="sm" variant="ghost" onClick={onOpenTimeline}>
              {t.openTimeline}
            </Button>
          )}
        </div>
      </section>
    </div>
  );
}
