import type * as React from "react";
import { useMemo, useState } from "react";
import { ProseBlock } from "@/components/CodeBlock";
import { DiffBlock } from "@/components/ContextRewrites";
import { injectedRows, promptParts, type PromptPart } from "@/components/RequestStructure";
import { Disclosure, Pill, Segmented, Tag } from "@/components/ui";
import { byteLength, formatBytes } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import type { ContextCaptureDetailResponse } from "@/types/telemetry";

type Reference = ContextCaptureDetailResponse["prompt_reference"];
type Comparison = { original: string; revised: string };

// Only the desktop paragraph at the app-context boundary, never a quoted
// example in a project rule. Use the actual captured wording on both sides.
function monitoringRule(text: string): string | null {
  const end = text.indexOf("</app-context>");
  if (end < 0 || !text.slice(0, end).includes("# Codex desktop context")) return null;
  const line = text.slice(end + "</app-context>".length).trimStart().split(/[\r\n<]/, 1)[0];
  return line?.includes("update_up_next") && line.includes("result_ready") ? line : null;
}

function monitoringChange(part: PromptPart): Comparison | null {
  const rw = part.rewrite;
  if (!rw?.rewritten || rw.truncated) return null;
  const original = monitoringRule(rw.original);
  const revised = monitoringRule(rw.rewritten);
  return original && revised && original !== revised ? { original, revised } : null;
}

function templateVersion(text: string, reference: Reference): "current" | "previous" | null {
  if (!reference) return null;
  const body = text.trim().replace(/^<developer_instructions>\s*/, "").replace(/\s*<\/developer_instructions>$/, "");
  if (body === reference.current) return "current";
  if (body === reference.previous) return "previous";
  return null;
}

function ChangeView({ change, focus, hint }: {
  change: Comparison;
  focus: Comparison | null;
  hint: string;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.promptTrace;
  const r = m.context.rewrites;
  const [mode, setMode] = useState<"rule" | "diff" | "split">(focus ? "rule" : "diff");
  return (
    <div className="flex min-w-0 flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="lg-hint min-w-[min(100%,15rem)] flex-1">{focus ? t.monitoringHint : hint}</span>
        <Segmented
          ariaLabel={r.viewAria}
          value={mode}
          onChange={setMode}
          options={[
            ...(focus ? [{ value: "rule" as const, label: t.rule }] : []),
            { value: "diff", label: t.fullDiff },
            { value: "split", label: r.split },
          ]}
        />
      </div>
      {mode === "split" ? (
        <div className="@container">
          <div className="grid min-w-0 gap-3 @2xl:grid-cols-2">
            <ProseBlock title={r.original} text={change.original} />
            <ProseBlock title={t.revised} text={change.revised} />
          </div>
        </div>
      ) : (
        <DiffBlock
          original={mode === "rule" && focus ? focus.original : change.original}
          rewritten={mode === "rule" && focus ? focus.revised : change.revised}
        />
      )}
    </div>
  );
}

function InputPrompt({
  part, reference, initial, tracked,
}: {
  part: PromptPart;
  reference: Reference;
  initial: boolean;
  tracked: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.promptTrace;
  const r = m.context.rewrites;
  const rw = part.rewrite;
  const focus = monitoringChange(part);
  const original = rw?.original ?? part.text;
  const revised = rw ? rw.rewritten : part.text;
  const version = templateVersion(original, reference);
  const cut = rw?.truncated || byteLength(original) < (rw?.original_bytes ?? part.bytes)
    || (rw?.rewritten != null && byteLength(rw.rewritten) < rw.rewritten_bytes);
  const after = rw?.rewritten && templateVersion(rw.rewritten, reference);
  const base = version || rw?.slot === "primary_base" || after;
  const name = base ? t.base : original.includes("<app-context>") ? t.desktop
    : (rw?.slot && r.slot[rw.slot]) || m.context.structure.prompts;
  const [compare, setCompare] = useState(false);
  return (
    <Disclosure
      defaultOpen={initial}
      head={
        <>
          <span className="flex min-w-0 flex-wrap items-center gap-1.5">
            <Pill tone={rw ? (revised == null ? "warn" : "accent") : "neutral"}>
              {rw ? (revised == null ? t.dropped : t.changed) : tracked ? t.original : t.captured}
            </Pill>
            <span className="font-medium">{name}</span>
            <span className="lg-num text-fg-3">#{part.messageIndex}.{part.partIndex}</span>
            {!part.inDelta && <Tag>{t.history}</Tag>}
          </span>
        </>
      }
      meta={<>{formatBytes(rw?.original_bytes ?? part.bytes)}{rw && <> → {formatBytes(rw.rewritten_bytes)}</>}</>}
    >
      <div className="flex min-w-0 flex-col gap-2">
        {cut && <p className="lg-hint m-0">{r.cut}</p>}
        {rw && revised != null ? (
          <ChangeView
            change={{ original, revised }}
            focus={focus}
            hint={version === "previous" && after === "current" ? t.upgrade : t.rewrittenHint}
          />
        ) : (
          <>
            {rw && <p className="lg-hint m-0">{r.droppedNote}</p>}
            {!rw && tracked && version && reference && (
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="lg-hint min-w-[min(100%,15rem)] flex-1">
                  {compare ? t.reference : version === "current" ? t.current : t.previous}
                </span>
                <Segmented
                  ariaLabel={r.viewAria}
                  value={compare ? "catalog" : "request"}
                  onChange={(next) => setCompare(next === "catalog")}
                  options={[
                    { value: "request", label: t.captured },
                    { value: "catalog", label: t.compare },
                  ]}
                />
              </div>
            )}
            {compare && reference ? (
              <DiffBlock original={reference.previous} rewritten={reference.current} />
            ) : (
              <ProseBlock title={r.original} text={original} />
            )}
          </>
        )}
      </div>
    </Disclosure>
  );
}

/** Show the recorded rules, including the session prompt on a warm ACP turn. */
function BridgePrompt({ text, title, reused }: {
  text: string;
  title: string;
  reused: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.promptTrace;
  const lines = useMemo(() => text.split("\n").filter((line) =>
    /\bupdate_plan\b|update_up_next|clock(?:__|\.)sleep|write_stdin|before the first call/i.test(line),
  ).join("\n"), [text]);
  const focused = lines.length > 0 && lines !== text;
  const [full, setFull] = useState(false);
  return (
    <Disclosure
      head={
        <>
          <Pill tone={reused ? "neutral" : "ok"}>{reused ? t.reused : t.added}</Pill>
          <span className="lg-clip font-medium">{title}</span>
          {focused && <Tag>{t.activity}</Tag>}
        </>
      }
      meta={formatBytes(byteLength(text))}
    >
      <div className="flex min-w-0 flex-col gap-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <span className="lg-hint min-w-[min(100%,15rem)] flex-1">{reused ? t.reusedHint : t.addedHint}</span>
          {focused && (
            <Segmented
              ariaLabel={m.context.rewrites.viewAria}
              value={full ? "full" : "activity"}
              onChange={(next) => setFull(next === "full")}
              options={[
                { value: "activity", label: t.activity },
                { value: "full", label: t.full },
              ]}
            />
          )}
        </div>
        <ProseBlock text={!full && focused ? lines : text} title={!full && focused ? t.excerpt : title} />
      </div>
    </Disclosure>
  );
}

export function SystemPromptTrace({ detail }: { detail: ContextCaptureDetailResponse }): React.JSX.Element {
  const { m } = useI18n();
  const t = m.context.promptTrace;
  const s = m.context.structure;
  const { payload } = detail;
  const { inputs, commands } = useMemo(() => {
    const inputs: PromptPart[] = [];
    const commands: PromptPart[] = [];
    for (const part of promptParts(payload.messages, payload.rewrites ?? [])) {
      // Keep mixed instructions (including the desktop wait rule) in the diff.
      if (!part.rewrite && /^<developer_instructions>\s*<command_sessions>[^<]*<\/command_sessions>\s*<\/developer_instructions>$/.test(part.text.trim())) {
        commands.push(part);
      } else {
        inputs.push(part);
      }
    }
    return { inputs, commands };
  }, [payload]);
  const additions = useMemo(() =>
    injectedRows(payload).filter((r) => !r.fromHarness && r.source !== "tools_delta"), [payload]);
  const host = payload.provider_host_prompt;
  const reused = host?.session_reused && !payload.acp_system_append ? host.effective_system_prompt : null;
  const tracked = payload.rewrites != null || detail.record.rewrite_count != null;
  const initial = inputs.find((p) => monitoringChange(p)) ?? inputs.find((p) => p.rewrite) ?? inputs[0];
  const changed = inputs.filter((p) => p.rewrite).length;
  if (!inputs.length && !commands.length && !additions.length && !reused) return <p className="lg-hint m-0">{t.empty}</p>;

  return (
    <div className="flex min-w-0 flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="lg-section-title m-0">{t.title}</h3>
        <span className="text-[12px] text-fg-3">
          {tracked ? t.counts(changed, inputs.length - changed, additions.length) : t.untracked}
        </span>
      </div>
      {inputs.some((p) => !p.inDelta) && <p className="lg-hint m-0">{t.historyHint}</p>}
      {payload.payload_truncated && <p className="lg-hint m-0">{m.context.sheet.truncated}</p>}
      {inputs.map((part) => (
        <InputPrompt
          key={part.messageIndex + "." + part.partIndex}
          part={part}
          reference={detail.prompt_reference}
          initial={part === initial}
          tracked={tracked}
        />
      ))}
      {(additions.length > 0 || reused) && <h4 className="lg-section-title m-0 mt-1">{t.bridge}</h4>}
      {reused && <BridgePrompt title={s.kind.acp_append ?? t.bridge} text={reused} reused />}
      {additions.map((row) => {
        const name = row.tag === "api_gateway_bridge_rules" ? "bridge_rules" : row.tag ?? row.source;
        return <BridgePrompt key={row.key} title={s.kind[name] ?? name} text={row.text} reused={false} />;
      })}
      {commands.length > 0 && (
        <Disclosure head={<span className="font-medium">{t.commands(commands.length)}</span>}>
          <p className="lg-hint mt-0">{t.commandsHint}</p>
          <ProseBlock
            title={t.captured}
            text={commands.map((p) => `#${p.messageIndex}.${p.partIndex}\n${p.text}`).join("\n\n")}
          />
        </Disclosure>
      )}
    </div>
  );
}
