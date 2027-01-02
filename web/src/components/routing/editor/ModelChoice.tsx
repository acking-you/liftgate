import type * as React from "react";
import { useId } from "react";
import { Segmented } from "@/components/ui";
import { useI18n } from "@/lib/i18n";

/**
 * Which model an instance's requests are sent with: the one they ask for (`null`), or always the
 * same one. `models` are suggestions; any id can be typed. With `onCustom`, a third choice leaves
 * it to a rule edited elsewhere.
 */
export function ModelChoice({
  value,
  models,
  onChange,
  custom = false,
  onCustom,
}: {
  value: string | null;
  models: readonly string[];
  onChange: (model: string | null) => void;
  custom?: boolean;
  onCustom?: (custom: boolean) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.routing.node;
  const list = useId();
  return (
    <div className="flex flex-col gap-1.5">
      <Segmented
        value={custom ? "custom" : value === null ? "asked" : "fixed"}
        onChange={(v) => {
          onCustom?.(v === "custom");
          if (v !== "custom") onChange(v === "asked" ? null : (value ?? ""));
        }}
        ariaLabel={t.sendWith}
        options={[
          { value: "asked", label: t.sendAsked },
          { value: "fixed", label: t.sendFixed },
          ...(onCustom ? [{ value: "custom" as const, label: t.sendCustom }] : []),
        ]}
      />
      {!custom && value !== null && (
        <>
          <input
            className="lg-input lg-num w-full"
            aria-label={t.sendFixed}
            list={list}
            value={value}
            placeholder={models[0] ?? t.mapPlaceholder}
            onChange={(e) => onChange(e.target.value)}
          />
          <datalist id={list}>
            {models.map((id) => (
              <option key={id} value={id} />
            ))}
          </datalist>
        </>
      )}
    </div>
  );
}
