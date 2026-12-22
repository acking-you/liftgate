import type * as React from "react";
import { useMemo } from "react";
import type { Tone } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { secretKind } from "@/lib/provider";
import type { ProviderReadiness, ProviderTelemetrySummary } from "@/types/telemetry";
import { credentialOf, instancesByGroup } from "./model";

export const READINESS_TONE: Record<ProviderReadiness, Tone> = {
  ready: "ok",
  missing_credentials: "warn",
  disabled: "neutral",
  unknown: "neutral",
};

/** A readable name; built-in display names are long, so the id is kept beside them. */
export const titleOf = (p: Pick<ProviderTelemetrySummary, "id" | "display_name">): string => p.display_name || p.id;

/** How an instance signs in, in words. Environment variable names and unknown sources stay verbatim. */
export function CredentialLabel({
  p,
}: {
  p: Pick<ProviderTelemetrySummary, "auth_source" | "driver">;
}): React.ReactNode {
  const { m } = useI18n();
  const credential = credentialOf(p.auth_source);
  if (credential.kind === "env") return <code className="lg-num">{credential.name}</code>;
  if (credential.kind === "other") return <code className="lg-num">{credential.raw}</code>;
  const secret = m.providers.secret[secretKind(p.driver)];
  if (credential.kind === "stored") return secret.saved;
  return secret.unset ?? m.providers.page.credential[credential.kind];
}

/** A native picker of instances, grouped like the Providers tabs. */
export function InstanceSelect({
  providers,
  value,
  onChange,
  id,
  className = "lg-input w-full",
  ariaLabel,
  disableOff = false,
}: {
  providers: readonly ProviderTelemetrySummary[];
  value: string;
  onChange: (id: string) => void;
  id?: string;
  className?: string;
  ariaLabel?: string;
  /** Disabled instances cannot be picked. */
  disableOff?: boolean;
}): React.JSX.Element {
  const { m } = useI18n();
  const groups = useMemo(() => instancesByGroup(providers), [providers]);
  return (
    <select id={id} className={className} aria-label={ariaLabel} value={value} onChange={(ev) => onChange(ev.target.value)}>
      {groups.map(({ group, instances }) => (
        <optgroup key={group} label={m.providers.flow.groups[group]}>
          {instances.map((p) => (
            <option key={p.id} value={p.id} disabled={disableOff && !p.enabled}>
              {p.id}
            </option>
          ))}
        </optgroup>
      ))}
    </select>
  );
}
