import { Pill, Tag } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { transportKind } from "@/lib/taskfilter";
import type { ClientToolTransport, XmlCounters } from "@/types/telemetry";

/** The channel attached to the request, even if the reply needed no tool call. */
export function TransportBadge({ transport, counts, detail }: {
  transport?: ClientToolTransport;
  counts?: XmlCounters;
  detail?: boolean;
}) {
  const { m } = useI18n();
  const t = m.overview.transport;
  const kind = transportKind(transport?.kind);
  const label = t.kinds[kind];
  if (kind !== "xml_fallback") {
    return <Tag title={t.hints[kind]}>{label}</Tag>;
  }
  const reason = transport?.kind === "xml_fallback" ? t.reasons[transport.reason] ?? t.reasons.unknown : t.reasons.unknown;
  const badge = <Pill tone="warn" title={reason}>{label}</Pill>;
  if (!detail) return badge;
  const keys = Object.keys(t.counts) as (keyof typeof t.counts)[];
  return (
    <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
      {badge}
      <span>{reason}</span>
      {counts && <span className="lg-num w-full text-fg-3">
        {keys.filter((key) => key === "calls" || counts[key] > 0)
          .map((key) => t.counts[key] + " " + counts[key]).join(" · ")}
      </span>}
    </div>
  );
}
