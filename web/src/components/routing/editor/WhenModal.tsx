import type * as React from "react";
import { useState } from "react";
import { Modal } from "@/components/ui/dialog";
import { Note, Segmented } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { ERROR_GROUPS } from "@/lib/routing";
import { cn } from "@/lib/utils";
import type { CooldownSpec, ErrorClass, FailureStats, When } from "@/types/routing";

/** What a transition takes, in a few words. */
export function useWhenLabel(): (when: When | undefined) => string {
  const { m } = useI18n();
  const t = m.routing;
  return (when) => {
    if (!when) return t.graph.whenEmpty;
    const parts = when.errors.filter((e) => e !== "unknown").map((e) => t.classes[e]);
    if (when.slow_start_ms) parts.push(`${t.whenEditor.slowStart} ${when.slow_start_ms} ${t.whenEditor.ms}`);
    if (when.cooldown === "none") parts.push(t.whenEditor.cooldownNone);
    else if (typeof when.cooldown === "number") parts.push(`${t.whenEditor.cooldown} ${when.cooldown}${t.whenEditor.seconds}`);
    return parts.length > 0 ? parts.join(" · ") : t.graph.whenEmpty;
  };
}

/** The condition editor: error classes by group, cooldown, its scope, a first-byte timeout. */
export function WhenModal({
  open,
  onOpenChange,
  title,
  initial,
  required,
  onApply,
  onRemove,
  stats,
  onViewTraces,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  initial: When | undefined;
  /** A stage below the first must take something. */
  required: boolean;
  onApply: (when: When) => void;
  onRemove?: () => void;
  /** Failed attempts of the graph in the last day: how often this condition would apply. */
  stats?: FailureStats | null;
  onViewTraces?: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing;
  const w = t.whenEditor;
  const [errors, setErrors] = useState<ErrorClass[]>(initial?.errors ?? ["quota_exhausted"]);
  const [cooldown, setCooldown] = useState<"auto" | "fixed" | "none">(
    initial?.cooldown === "none" ? "none" : typeof initial?.cooldown === "number" ? "fixed" : "auto",
  );
  const [secs, setSecs] = useState<number>(typeof initial?.cooldown === "number" ? initial.cooldown : 300);
  const [scope, setScope] = useState<"instance" | "instance_model">(initial?.cooldown_scope ?? "instance");
  const [slow, setSlow] = useState<number | "">(initial?.slow_start_ms ?? "");
  const any = errors.includes("any");
  const toggle = (cls: ErrorClass): void =>
    setErrors((prev) => (prev.includes(cls) ? prev.filter((e) => e !== cls) : [...prev, cls]));
  const empty = errors.length === 0 && slow === "";
  const caught = stats
    ? Object.entries(stats.classes)
        .filter(([cls]) => any || errors.includes(cls as ErrorClass))
        .reduce((sum, [, n]) => sum + n, 0)
    : null;

  const apply = (): void => {
    const spec: CooldownSpec = cooldown === "auto" ? "auto" : cooldown === "none" ? "none" : Math.max(0, secs);
    const when: When = { errors: any ? ["any"] : errors };
    if (spec !== "auto") when.cooldown = spec;
    if (scope !== "instance") when.cooldown_scope = scope;
    if (slow !== "") when.slow_start_ms = slow;
    onApply(when);
    onOpenChange(false);
  };

  return (
    <Modal open={open} onOpenChange={onOpenChange} title={title} description={w.note}>
      <div className="mt-4 flex flex-col gap-4">
        {ERROR_GROUPS.map((group) => (
          <fieldset key={group.key} className="m-0 flex flex-col gap-1.5 border-0 p-0" disabled={any}>
            <legend className="lg-label mb-1">{t.groups[group.key]}</legend>
            <div className="flex flex-wrap gap-x-4 gap-y-1.5">
              {group.classes.map((cls) => (
                <label key={cls} className={cn("inline-flex items-center gap-1.5 text-[13px]", any ? "text-fg-4" : "text-fg")} title={t.classHint[cls]}>
                  <input type="checkbox" checked={any || errors.includes(cls)} onChange={() => toggle(cls)} />
                  {t.classes[cls]}
                </label>
              ))}
            </div>
          </fieldset>
        ))}
        <label className="inline-flex items-center gap-1.5 text-[13px] text-fg" title={t.classHint.any}>
          <input type="checkbox" checked={any} onChange={() => setErrors(any ? ["quota_exhausted"] : ["any"])} />
          {t.classes.any}
        </label>
        {any && <Note tone="warn">{w.anyNote}</Note>}
        <div className="flex flex-col gap-1.5">
          <span className="lg-label">{w.cooldown}</span>
          <div className="flex flex-wrap items-center gap-3 text-[13px]">
            {(["auto", "fixed", "none"] as const).map((c) => (
              <label key={c} className="inline-flex items-center gap-1.5">
                <input type="radio" name="cooldown" checked={cooldown === c} onChange={() => setCooldown(c)} />
                {c === "auto" ? w.cooldownAuto : c === "none" ? w.cooldownNone : w.cooldownFixed}
                {c === "fixed" && (
                  <>
                    <input
                      type="number"
                      min={0}
                      className="lg-input lg-num w-20"
                      value={secs}
                      disabled={cooldown !== "fixed"}
                      onChange={(e) => setSecs(Number(e.target.value))}
                    />
                    {w.seconds}
                  </>
                )}
              </label>
            ))}
          </div>
        </div>
        <div className="flex flex-col gap-1.5">
          <span className="lg-label">{w.scope}</span>
          <Segmented
            value={scope}
            onChange={setScope}
            ariaLabel={w.scope}
            options={[
              { value: "instance", label: w.scopeInstance },
              { value: "instance_model", label: w.scopeModel },
            ]}
          />
        </div>
        <label className="flex items-center gap-2 text-[13px]">
          <span className="lg-label">{w.slowStart}</span>
          <input
            type="number"
            min={1000}
            max={600000}
            step={1000}
            className="lg-input lg-num w-28"
            placeholder={w.off}
            value={slow}
            onChange={(e) => setSlow(e.target.value === "" ? "" : Number(e.target.value))}
          />
          {w.ms}
        </label>
        {required && empty && <Note tone="err">{w.required}</Note>}
        {caught !== null && (
          <p className="m-0 flex flex-wrap items-center gap-2 text-[12.5px] text-fg-3">
            {w.stats(caught)}
            {onViewTraces && (
              <button type="button" className="lg-link text-[12.5px]" onClick={onViewTraces}>
                {w.viewTraces}
              </button>
            )}
          </p>
        )}
        <div className="flex justify-between gap-2">
          {onRemove ? (
            <button type="button" className="lg-btn" data-variant="ghost" onClick={() => { onRemove(); onOpenChange(false); }}>
              {w.remove}
            </button>
          ) : <span />}
          <button type="button" className="lg-btn" data-variant="primary" disabled={required && empty} onClick={apply}>
            {w.apply}
          </button>
        </div>
      </div>
    </Modal>
  );
}
