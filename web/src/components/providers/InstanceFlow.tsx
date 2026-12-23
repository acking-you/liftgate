import type * as React from "react";
import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { Activity, GitBranch, Globe, Link2, Plus, Star } from "lucide-react";
import { LiftgateMark, ProviderLogo } from "@/components/Brand";
import { Button, Dot } from "@/components/ui";
import { useI18n } from "@/lib/i18n";
import { driverLabel, endpointHost, providerReadiness, worksInBrowser } from "@/lib/provider";
import { cn } from "@/lib/utils";
import type { ProviderTelemetrySummary } from "@/types/telemetry";
import { type Lane, type LaneGroup, accountCount, laneGroups, laneOf } from "./model";

type Point = readonly [number, number];
type Wire = { key: string; d: string; kind: "base" | "add" | "live" };

/** `data-instance` of the "Add instance" row; no provider ID can contain `+`. */
const ADD = "+add";

const NODE = "relative rounded-xl border border-line bg-surface px-4 py-3.5 shadow-[0_1px_2px_rgba(15,17,21,0.05)]";

/** A horizontal S-curve between two points. */
const curve = ([x1, y1]: Point, [x2, y2]: Point): string => {
  const bend = Math.max(16, (x2 - x1) * 0.5);
  return `M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2} ${y2}`;
};

/** Out of the lane to a shared trunk, along it, and into one instance, with rounded corners. */
const branch = ([x1, y1]: Point, trunk: number, [x2, y2]: Point): string => {
  const dy = y2 - y1;
  if (Math.abs(dy) < 1) return `M ${x1} ${y1} H ${x2}`;
  const r = Math.max(0, Math.min(10, Math.abs(dy) / 2, trunk - x1, x2 - trunk));
  const s = Math.sign(dy);
  return `M ${x1} ${y1} H ${trunk - r} Q ${trunk} ${y1} ${trunk} ${y1 + s * r} V ${y2 - s * r} Q ${trunk} ${y2} ${trunk + r} ${y2} H ${x2}`;
};

/** A lane's mark: its driver's, or a globe for URLs of the person's choosing. */
function LaneMark({ lane, size }: { lane: Lane; size: number }): React.JSX.Element {
  if (lane !== "custom") return <ProviderLogo provider={{ id: lane, driver: lane }} size={size} />;
  return <Globe className="shrink-0 text-fg-3" style={{ width: size, height: size }} strokeWidth={1.75} aria-hidden="true" />;
}

/** A lane's name: the vendor's, or "Custom URL". */
function useLaneName(): (lane: Lane) => string {
  const { m } = useI18n();
  const t = m.providers;
  return (lane) => (lane === "custom" ? t.flow.custom : (t.catalog.names[lane] ?? driverLabel(lane)));
}

/** Every lane as a tab, in groups by how its instances sign in; one tab list for the keyboard. */
function LaneTabs({
  groups,
  value,
  counts,
  live,
  onChange,
}: {
  groups: readonly { group: LaneGroup; lanes: readonly Lane[] }[];
  value: Lane;
  counts: ReadonlyMap<Lane, number>;
  live: ReadonlyMap<Lane, number>;
  onChange: (lane: Lane) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const name = useLaneName();
  const lanes = groups.flatMap((g) => g.lanes);
  const buttons = useRef<Array<HTMLButtonElement | null>>([]);
  const current = Math.max(0, lanes.indexOf(value));
  const onKeyDown = (event: React.KeyboardEvent): void => {
    const moves: Partial<Record<string, number>> = {
      ArrowRight: (current + 1) % lanes.length,
      ArrowLeft: (current - 1 + lanes.length) % lanes.length,
      Home: 0,
      End: lanes.length - 1,
    };
    const next = moves[event.key];
    const lane = next === undefined ? undefined : lanes[next];
    if (next === undefined || !lane) return;
    event.preventDefault();
    buttons.current[next]?.focus();
    if (lane !== value) onChange(lane);
  };
  return (
    <div
      role="tablist"
      aria-label={m.providers.flow.tabs}
      onKeyDown={onKeyDown}
      className="flex flex-wrap gap-x-6 gap-y-3 px-4 pb-3"
    >
      {groups.map(({ group, lanes: mine }) => (
        <div key={group} role="presentation" className="flex min-w-0 flex-col gap-1">
          <span id={`lg-lane-group-${group}`} className="px-3 text-[11.5px] font-medium text-fg-4">
            {m.providers.flow.groups[group]}
          </span>
          <div role="presentation" className="flex flex-wrap gap-1">
            {mine.map((lane) => {
              const index = lanes.indexOf(lane);
              return (
                <button
                  key={lane}
                  ref={(el) => {
                    buttons.current[index] = el;
                  }}
                  type="button"
                  role="tab"
                  id={`lg-lane-tab-${lane}`}
                  aria-controls="lg-lane-flow"
                  aria-selected={lane === value}
                  aria-describedby={`lg-lane-group-${group}`}
                  tabIndex={index === current ? 0 : -1}
                  onClick={() => lane !== value && onChange(lane)}
                  className="inline-flex shrink-0 items-center gap-2 rounded-lg px-3 py-1.5 text-[13px] whitespace-nowrap text-fg-2 transition-colors hover:bg-hover hover:text-fg aria-selected:bg-accent-soft aria-selected:font-medium aria-selected:text-accent"
                >
                  <LaneMark lane={lane} size={16} />
                  {name(lane)}
                  <span className="lg-num text-[11.5px] text-fg-4">{counts.get(lane) ?? 0}</span>
                  {(live.get(lane) ?? 0) > 0 && <Dot tone="accent" live />}
                </button>
              );
            })}
          </div>
        </div>
      ))}
    </div>
  );
}

function InstanceRow({
  p,
  detail,
  live,
  current,
  onSelect,
}: {
  p: ProviderTelemetrySummary;
  /** A second line, such as a custom URL's protocol and host. */
  detail: string | null;
  live: number;
  current: boolean;
  onSelect: (id: string) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers;
  const readiness = providerReadiness(p);
  const shares = p.shares_sign_in_with ?? [];
  return (
    <button
      type="button"
      data-instance={p.id}
      aria-current={current ? "true" : undefined}
      onClick={() => onSelect(p.id)}
      className={cn(
        "@container/row flex min-h-[3.25rem] w-full min-w-0 items-center gap-3 rounded-xl border bg-surface px-3.5 py-2 text-left shadow-[0_1px_2px_rgba(15,17,21,0.05)] transition-[border-color,box-shadow] hover:border-line-strong focus-visible:shadow-[var(--lg-focus)]",
        current ? "border-accent-solid ring-[3px] ring-accent-solid/20 hover:border-accent-solid" : "border-line",
        !p.enabled && "border-dashed",
      )}
    >
      <GitBranch className={cn("size-4 shrink-0", live > 0 ? "text-accent" : "text-fg-3")} aria-hidden="true" />
      <span className="min-w-0 flex-1">
        <span className="flex min-w-0 items-center gap-2">
          <span className={cn("min-w-[2.5rem] truncate text-[13.5px] font-semibold", p.enabled ? "text-fg" : "text-fg-3")}>
            {p.id}
          </span>
          <code className="lg-num hidden min-w-0 truncate rounded bg-sunken px-1.5 py-0.5 text-[11.5px] text-fg-3 @lg/row:inline">
            {p.default_model}
          </code>
        </span>
        {detail && <span className="mt-0.5 block truncate text-[11.5px] text-fg-3">{detail}</span>}
        {shares.length > 0 && (
          <span className="mt-0.5 flex min-w-0 items-center gap-1 text-[11.5px] text-fg-3">
            <Link2 className="size-3 shrink-0" aria-hidden="true" />
            <span className="truncate">{t.flow.shares(shares.join(", "))}</span>
          </span>
        )}
      </span>
      {p.active && (
        <span className="inline-flex shrink-0 items-center gap-1 text-[12px] text-fg-3" title={t.isDefault}>
          <Star className="size-3.5" aria-hidden="true" />
          <span className="sr-only @md/row:not-sr-only">{t.isDefault}</span>
        </span>
      )}
      <span
        className={cn(
          "inline-flex shrink-0 items-center gap-1.5 text-[12px] whitespace-nowrap",
          live > 0 ? "font-medium text-accent" : readiness === "missing_credentials" ? "text-warn" : readiness === "ready" ? "text-fg-3" : "text-fg-4",
        )}
      >
        {live > 0 && <Dot tone="accent" live />}
        {readiness === "missing_credentials" && live === 0 && <Dot tone="warn" />}
        {/* A narrow row keeps the dot; the words need room. */}
        <span className={cn((live > 0 || readiness === "missing_credentials") && "sr-only @sm/row:not-sr-only")}>
          {live > 0 ? t.page.live(live) : readiness === "ready" ? t.flow.idle : worksInBrowser(p.driver) && readiness === "missing_credentials" ? t.browser.missing : t.status[readiness]}
        </span>
      </span>
    </button>
  );
}

/**
 * The instances of one lane, wired from the gateway: pick a tab (grouped by how instances sign
 * in), then an instance. A dotted wire moves while a request to that instance is in flight. The
 * last row adds an instance to the lane, which signs in on its own (a new CLI login or its own key).
 */
export function InstanceFlow({
  providers,
  lane,
  selectedId,
  live,
  busy,
  onLane,
  onSelect,
  onAdd,
  onAddProvider,
  onOpenLoginMetrics,
}: {
  providers: readonly ProviderTelemetrySummary[];
  lane: Lane;
  selectedId: string | null;
  /** Requests in flight per instance. */
  live: ReadonlyMap<string, number>;
  busy: boolean;
  onLane: (lane: Lane) => void;
  onSelect: (id: string) => void;
  onAdd: (lane: Lane) => void;
  onAddProvider: () => void;
  onOpenLoginMetrics?: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers;
  const name = useLaneName();
  const groups = useMemo(() => laneGroups(providers), [providers]);
  const group = groups.find((g) => g.lanes.includes(lane))?.group ?? "custom";
  const instances = useMemo(() => providers.filter((p) => laneOf(p) === lane), [providers, lane]);
  const [counts, liveByLane] = useMemo(() => {
    const total = new Map<Lane, number>();
    const busyNow = new Map<Lane, number>();
    for (const p of providers) {
      const of = laneOf(p);
      total.set(of, (total.get(of) ?? 0) + 1);
      busyNow.set(of, (busyNow.get(of) ?? 0) + (live.get(p.id) ?? 0));
    }
    return [total, busyNow];
  }, [providers, live]);
  const accounts = accountCount(instances);
  // A custom URL's row names the API it speaks and its host.
  const detailOf = (p: ProviderTelemetrySummary): string | null =>
    lane === "custom"
      ? [t.flow.protocols[p.driver] ?? driverLabel(p.driver), endpointHost(p.endpoint)].filter(Boolean).join(" · ")
      : null;
  const box = useRef<HTMLDivElement>(null);
  const [wires, setWires] = useState<Wire[]>([]);
  const layoutKey = [lane, ...instances.map((p) => `${p.id}:${live.get(p.id) ?? 0}:${(p.shares_sign_in_with ?? []).length}`)].join("|");

  useLayoutEffect(() => {
    const root = box.current;
    if (!root) return;
    const measure = (): void => {
      const base = root.getBoundingClientRect();
      const edge = (el: Element | null, side: "left" | "right"): Point | null => {
        if (!el) return null;
        const r = el.getBoundingClientRect();
        return [(side === "left" ? r.left : r.right) - base.left, r.top + r.height / 2 - base.top];
      };
      const node = root.querySelector('[data-node="lane"]');
      const gateway = edge(root.querySelector('[data-node="gateway"]'), "right");
      const laneIn = edge(node, "left");
      const laneOut = edge(node, "right");
      const rows = [...root.querySelectorAll<HTMLElement>("[data-instance]")].map((el) => ({
        id: el.dataset.instance ?? "",
        at: edge(el, "left"),
      }));
      // A narrow container stacks the rows under the two nodes, with no room for wires.
      if (!gateway || !laneIn || !laneOut || laneIn[0] <= gateway[0]) return setWires([]);
      const lefts = rows.flatMap((row) => (row.at ? [row.at[0]] : []));
      if (lefts.every((x) => x <= laneOut[0])) return setWires([]);
      const trunk = laneOut[0] + Math.max(12, (Math.min(...lefts) - laneOut[0]) * 0.55);
      const next: Wire[] = [{ key: "gateway", d: curve(gateway, laneIn), kind: "base" }];
      if (instances.some((p) => (live.get(p.id) ?? 0) > 0)) {
        next.push({ key: "gateway:live", d: curve(gateway, laneIn), kind: "live" });
      }
      for (const { id, at } of rows) {
        if (!at || at[0] <= laneOut[0]) continue;
        const d = branch(laneOut, trunk, at);
        next.push({ key: `to:${id}`, d, kind: id === ADD ? "add" : "base" });
        if (id !== ADD && (live.get(id) ?? 0) > 0) next.push({ key: `live:${id}`, d, kind: "live" });
      }
      setWires((prev) => (JSON.stringify(prev) === JSON.stringify(next) ? prev : next));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(root);
    return () => observer.disconnect();
    // `layoutKey` changes whenever anything the wires depend on does.
  }, [layoutKey]);

  return (
    <section className="lg-card overflow-hidden" aria-labelledby="lg-flow-title">
      <header className="flex flex-wrap items-start justify-between gap-3 px-5 pt-4 pb-3">
        <div className="min-w-0">
          <h2 id="lg-flow-title" className="lg-card-title">
            {t.flow.title}
          </h2>
          <p className="lg-card-sub">{t.flow.sub}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {onOpenLoginMetrics && (
            <Button variant="ghost" disabled={busy} onClick={onOpenLoginMetrics}>
              <Activity />
              {t.loginMetrics.openButton}
            </Button>
          )}
          <Button variant="primary" disabled={busy} onClick={onAddProvider}>
            <Plus />
            {t.page.add}
          </Button>
        </div>
      </header>
      <LaneTabs groups={groups} value={lane} counts={counts} live={liveByLane} onChange={onLane} />
      <div
        ref={box}
        id="lg-lane-flow"
        role="tabpanel"
        aria-labelledby={`lg-lane-tab-${lane}`}
        className="lg-dotgrid @container relative border-t border-line px-4 py-5 @4xl:px-7 @4xl:py-8"
      >
        <svg className="pointer-events-none absolute inset-0 size-full" aria-hidden="true">
          {wires.map((w) => (
            <path
              key={w.key}
              d={w.d}
              fill="none"
              stroke={w.kind === "live" ? "var(--lg-accent)" : "var(--lg-line-strong)"}
              strokeWidth={w.kind === "live" ? 3 : 1.25}
              strokeDasharray={w.kind === "live" ? "0 7" : w.kind === "add" ? "3 4" : undefined}
              strokeLinecap="round"
              className={w.kind === "live" ? "lg-flow" : undefined}
            />
          ))}
        </svg>
        <div className="relative grid items-center gap-3 @4xl:grid-cols-[minmax(110px,160px)_minmax(150px,220px)_minmax(0,1fr)] @4xl:gap-x-10 @6xl:gap-x-14">
          <div className="grid grid-cols-2 gap-3 @4xl:contents">
            <div data-node="gateway" className={NODE}>
              <LiftgateMark size={22} />
              <div className="mt-2 text-[14px] font-semibold text-fg">Liftgate</div>
              <div className="text-[12px] text-fg-3">{t.flow.gateway}</div>
            </div>
            <div data-node="lane" className={NODE}>
              <LaneMark lane={lane} size={22} />
              <div className="mt-2 truncate text-[14px] font-semibold text-fg">{name(lane)}</div>
              <div className="truncate text-[12px] text-fg-3">
                {t.flow.count(instances.length)}
                {accounts < instances.length && ` · ${t.flow.accounts(accounts)}`}
              </div>
            </div>
          </div>
          <ul className="m-0 flex min-w-0 list-none flex-col gap-2.5 p-0">
            {instances.map((p) => (
              <li key={p.id}>
                <InstanceRow
                  p={p}
                  detail={detailOf(p)}
                  live={live.get(p.id) ?? 0}
                  current={p.id === selectedId}
                  onSelect={onSelect}
                />
              </li>
            ))}
            {/* Another instance would work in the same browser, on the same account. */}
            {!(lane !== "custom" && worksInBrowser(lane) && instances.length > 0) && <li>
              <button
                type="button"
                data-instance={ADD}
                disabled={busy}
                onClick={() => onAdd(lane)}
                className="flex w-full flex-wrap items-center justify-center gap-x-2 gap-y-0.5 rounded-xl border border-dashed border-line-strong bg-surface/70 px-3.5 py-2.5 text-[13px] font-medium text-accent transition-colors hover:border-accent-solid hover:bg-accent-soft disabled:opacity-50"
              >
                <Plus className="size-4" aria-hidden="true" />
                {t.flow.add}
                <span className="text-[12px] font-normal text-fg-3">· {t.flow.addHint[group]}</span>
              </button>
            </li>}
          </ul>
        </div>
      </div>
    </section>
  );
}
