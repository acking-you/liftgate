import * as React from "react";
import { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, Image as ImageIcon } from "lucide-react";
import { Dot, SearchInput, Segmented } from "@/components/ui";
import type { GatewayClient } from "@/lib/api";
import { useChatModels } from "@/lib/chat/models";
import { formatCompact } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { providerMeta, providerReadiness, sortProviders } from "@/lib/provider";
import type { ProviderTelemetrySummary } from "@/types/telemetry";
import type { ChatModel, ChatTarget } from "@/types/chat";

type Mode = "model" | "instance";

export function effortLabel(effort: string, labels: Record<string, string>): string {
  return labels[effort] ?? effort;
}

/** The target after picking `model`: its effort carried over when the model takes it. */
export function targetFor(instance: string | null, model: ChatModel, effort: string | null): ChatTarget {
  const keep = effort !== null && model.efforts.includes(effort);
  return { instance, model: model.id, effort: keep ? effort : (model.defaultEffort ?? model.efforts[0] ?? null) };
}

/**
 * The chip that names where messages go, and the panel that changes it: a model on the
 * default route graph, or a model on one chosen instance, with its reasoning effort.
 */
export function TargetPicker({
  client,
  providers,
  target,
  onChange,
}: {
  client: GatewayClient;
  providers: readonly ProviderTelemetrySummary[];
  target: ChatTarget | null;
  onChange: (target: ChatTarget) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.chat.picker;
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState<Mode>(target?.instance ? "instance" : "model");
  const usable = useMemo(
    () => sortProviders(providers).filter((p) => providerReadiness(p) !== "disabled"),
    [providers],
  );
  const [instance, setInstance] = useState<string | null>(target?.instance ?? null);
  const [query, setQuery] = useState("");
  const root = useRef<HTMLDivElement | null>(null);

  // Reopening starts from the current target.
  useEffect(() => {
    if (!open) return;
    setMode(target?.instance ? "instance" : "model");
    setInstance(target?.instance ?? usable[0]?.id ?? null);
    setQuery("");
    // Only on opening: later target changes come from this panel.
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (ev: PointerEvent): void => {
      if (root.current && !root.current.contains(ev.target as Node)) setOpen(false);
    };
    const onKey = (ev: KeyboardEvent): void => {
      if (ev.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const listInstance = mode === "instance" ? (instance ?? usable[0]?.id ?? null) : null;
  const listed = useChatModels(client, listInstance, open && (mode === "model" || listInstance !== null));
  // The chip shows the target model's display name once its list is known.
  const current = useChatModels(client, target?.instance ?? null, target !== null);
  const currentModel = current.models?.find((model) => model.id === target?.model) ?? null;
  const selectedModel =
    (target && listed.models?.find((model) => model.id === target.model && (target.instance ?? null) === listInstance)) ?? null;

  const models = useMemo(() => {
    const q = query.trim().toLowerCase();
    const all = listed.models ?? [];
    return q === "" ? all : all.filter((model) => model.id.toLowerCase().includes(q) || model.name.toLowerCase().includes(q));
  }, [listed.models, query]);

  const efforts = (selectedModel ?? currentModel)?.efforts ?? [];

  return (
    <div className="lg-chat-picker" ref={root}>
      <button
        type="button"
        className="lg-chat-target"
        aria-expanded={open}
        aria-haspopup="dialog"
        title={t.open}
        onClick={() => setOpen((o) => !o)}
      >
        {target ? (
          <>
            <span className="lg-chat-target-tag" data-pinned={target.instance ? "true" : undefined}>
              {target.instance ? (
                <>
                  <span className="lg-swatch" style={{ background: providerMeta(target.instance).color }} aria-hidden="true" />
                  {target.instance}
                </>
              ) : (
                t.byModel
              )}
            </span>
            <span className="lg-num lg-clip font-medium text-fg">{currentModel?.name ?? target.model}</span>
            {target.effort && (
              <span className="lg-chat-target-effort">{m.chat.effortTag(effortLabel(target.effort, m.chat.efforts))}</span>
            )}
          </>
        ) : (
          <span className="text-fg-3">{t.choose}</span>
        )}
        <ChevronDown className="lg-chat-target-chevron" />
      </button>

      {open && (
        <div className="lg-chat-pop" role="dialog" aria-label={t.open}>
          <div className="lg-chat-pop-head">
            <Segmented<Mode>
              value={mode}
              onChange={(next) => {
                setMode(next);
                if (next === "instance" && instance === null) setInstance(usable[0]?.id ?? null);
              }}
              ariaLabel={t.mode}
              options={[
                { value: "model", label: t.byModelLong },
                { value: "instance", label: t.byInstance },
              ]}
            />
            <SearchInput value={query} onChange={setQuery} placeholder={t.search} className="lg-chat-pop-search" />
          </div>
          <div className="lg-chat-pop-body" data-mode={mode}>
            {mode === "instance" && (
              <div className="lg-chat-pop-col" aria-label={t.instances}>
                <div className="lg-chat-pop-label">{t.instances}</div>
                {usable.length === 0 && <div className="lg-chat-pop-empty">{t.noInstances}</div>}
                {usable.map((p) => {
                  const readiness = providerReadiness(p);
                  return (
                    <button
                      key={p.id}
                      type="button"
                      className="lg-chat-pop-item"
                      aria-pressed={p.id === listInstance}
                      onClick={() => setInstance(p.id)}
                    >
                      <Dot tone={readiness === "ready" ? "ok" : readiness === "missing_credentials" ? "warn" : "neutral"} />
                      <span className="lg-num lg-clip flex-1 text-left">{p.id}</span>
                      {readiness === "missing_credentials" && <span className="text-[11px] text-fg-4">{t.noCredentials}</span>}
                    </button>
                  );
                })}
              </div>
            )}
            <div className="lg-chat-pop-col lg-chat-pop-models" aria-label={t.models}>
              <div className="lg-chat-pop-label">{t.models}</div>
              {listed.loading && <div className="lg-chat-pop-empty">{t.loading}</div>}
              {listed.error && <div className="lg-chat-pop-empty text-err">{t.loadFailed(listed.error)}</div>}
              {!listed.loading && !listed.error && models.length === 0 && (
                <div className="lg-chat-pop-empty">{t.noModels}</div>
              )}
              {models.map((model) => {
                const chosen = target?.model === model.id && (target.instance ?? null) === listInstance;
                return (
                  <button
                    key={model.id}
                    type="button"
                    className="lg-chat-pop-item"
                    data-model="true"
                    aria-pressed={chosen}
                    onClick={() => onChange(targetFor(listInstance, model, target?.effort ?? null))}
                  >
                    <span className="min-w-0 flex-1 text-left">
                      <span className="lg-clip block font-medium text-fg">{model.name}</span>
                      <span className="lg-clip lg-num block text-[11.5px] text-fg-4">
                        {model.name !== model.id ? `${model.id}${model.contextWindow ? " · " : ""}` : ""}
                        {model.contextWindow ? t.context(formatCompact(model.contextWindow)) : ""}
                      </span>
                    </span>
                    {model.images && <ImageIcon className="h-3.5 w-3.5 flex-none text-fg-4" aria-label={t.images} />}
                    {chosen && <Check className="h-4 w-4 flex-none text-accent" />}
                  </button>
                );
              })}
            </div>
          </div>
          <div className="lg-chat-pop-foot">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-[12px] text-fg-3">{t.effort}</span>
              {target && efforts.length > 0 ? (
                <Segmented<string>
                  value={target.effort ?? ""}
                  onChange={(effort) => onChange({ ...target, effort })}
                  ariaLabel={t.effort}
                  options={efforts.map((effort) => ({ value: effort, label: effortLabel(effort, m.chat.efforts) }))}
                />
              ) : (
                <span className="text-[12px] text-fg-4">{t.noEffort}</span>
              )}
            </div>
            <span className="text-[11.5px] text-fg-4">{t.switchNote}</span>
          </div>
        </div>
      )}
    </div>
  );
}
