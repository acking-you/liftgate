import { Cpu, HardDrive, MemoryStick, Network, Pause, Play, RotateCw, Server } from "lucide-react";
import { memo, useEffect, useState, type ReactNode } from "react";
import { HostTerminal } from "@/components/host/HostTerminal";
import { Button, Card, Dot, Loading, Note, Unsupported } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { isUnsupported } from "@/lib/api";
import { formatBytes } from "@/lib/format";
import type { HostRequest, HostSample } from "@/lib/host";
import { useI18n } from "@/lib/i18n";

const HISTORY = 60;
const ink = "var(--lg-s1)";
const second = "var(--lg-s2)";

function useSamples(request: HostRequest, paused: boolean) {
  const [points, setPoints] = useState<HostSample[]>([]);
  const [error, setError] = useState<unknown>(null);
  const [revision, reload] = useState(0);
  useEffect(() => { setPoints([]); setError(null); }, [request]);
  useEffect(() => {
    if (paused) return;
    let pending: AbortController | undefined;
    let timer: number | undefined;
    const sample = async () => {
      const controller = new AbortController();
      pending = controller;
      let delay = 5000;
      try {
        const next = await request<HostSample>("metrics", {
          signal: AbortSignal.any([controller.signal, AbortSignal.timeout(8000)]),
        });
        if (controller.signal.aborted) return;
        setError(null);
        setPoints((all) => {
          const last = all.at(-1);
          if (last?.timestamp_ms === next.timestamp_ms) return all;
          if (!last || last.timestamp_ms > next.timestamp_ms || next.timestamp_ms - last.timestamp_ms > next.interval_ms * 4) return [next];
          return [...all.slice(1 - HISTORY), next];
        });
        delay = Math.max(1000, next.interval_ms);
      } catch (err) {
        if (controller.signal.aborted) return;
        setError(err);
        if (isUnsupported(err)) return;
      }
      if (!controller.signal.aborted) timer = window.setTimeout(sample, delay);
    };
    const stop = () => { pending?.abort(); window.clearTimeout(timer); };
    const resume = () => {
      stop();
      if (!document.hidden) void sample();
    };
    document.addEventListener("visibilitychange", resume);
    resume();
    return () => { stop(); document.removeEventListener("visibilitychange", resume); };
  }, [request, paused, revision]);
  return { points, error, retry: () => reload((n) => n + 1) };
}

type Series = Array<number | null>;

function Trend({ lines, max }: { lines: Series[]; max?: number }) {
  const ceiling = max ?? Math.max(1, ...lines.flat().map((v) => v ?? 0)) * 1.08;
  return (
    <svg viewBox="0 0 240 52" aria-hidden="true" preserveAspectRatio="none" className="mt-2 h-14 w-full">
      {[3, 26, 49].map((y) => <path key={y} d={`M0 ${y}H240`} stroke="var(--lg-grid)" strokeDasharray={y === 26 ? "3 4" : undefined} />)}
      {lines.map((line, index) => {
        const color = index ? second : ink;
        const x = (i: number) => 237 - ((line.length - 1 - i) * 234) / Math.max(8, line.length - 1);
        const y = (n: number) => 49 - Math.min(1, n / ceiling) * 46;
        const path = line.map((n, i) => n == null ? "" : `${line[i - 1] == null ? "M" : "L"}${x(i).toFixed(1)} ${y(n).toFixed(1)}`).join(" ");
        const last = line.at(-1);
        return (
          <g key={index}>
            <path d={path} fill="none" stroke={color} strokeWidth={1.8} strokeLinejoin="round" vectorEffect="non-scaling-stroke" />
            {last != null && <circle cx={237} cy={y(last)} r={2.4} fill={color} />}
          </g>
        );
      })}
    </svg>
  );
}

function Metric({ icon, title, children, lines, max }: { icon: ReactNode; title: string; children: ReactNode; lines: Series[]; max?: number }) {
  return (
    <div className="flex min-w-0 flex-col gap-2 rounded-xl border border-line bg-surface p-4">
      <h3 className="flex items-center gap-2 text-[13px] font-medium text-fg-2 [&_svg]:size-4">{icon}{title}</h3>
      <div className="flex grow flex-col justify-center gap-1.5 text-xs text-fg-3">{children}</div>
      <Trend lines={lines} max={max} />
    </div>
  );
}

function Rate({ label, n, color }: { label: string; n: number | null; color: string }) {
  return (
    <div className="flex flex-wrap items-baseline justify-between gap-1">
      <span><i className="mr-1.5 inline-block size-2 rounded-full" style={{ background: color }} />{label}</span>
      <span className="lg-num text-[14px] font-medium text-fg">{n == null ? "—" : formatBytes(n) + "/s"}</span>
    </div>
  );
}

function memoryPercent(s: HostSample) {
  return 100 * (s.memory_total_bytes - s.memory_available_bytes) / s.memory_total_bytes;
}

const Monitor = memo(function Monitor({ request, origin }: { request: HostRequest; origin: string }) {
  const { m: { host: t, shell } } = useI18n();
  const [paused, pause] = useState(false);
  const { points, error, retry } = useSamples(request, paused);
  const s = points.at(-1);
  if (isUnsupported(error)) return <Unsupported feature={shell.views.host} endpoint="/api/host/metrics" />;
  const minutes = s?.uptime_secs == null ? null : Math.floor(s.uptime_secs / 60);
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-3 text-xs text-fg-3">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className="flex items-center gap-2 text-sm font-medium text-fg"><Server size={16} />{origin}</span>
          {minutes != null && <span>{t.up(Math.floor(minutes / 1440), Math.floor(minutes / 60) % 24, minutes % 60)}</span>}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {s && <span>{t.updated(new Date(s.timestamp_ms).toLocaleTimeString())} · {t.interval(s.interval_ms / 1000)}</span>}
          {error == null && s && <><Dot tone={paused ? "neutral" : "ok"} live={!paused} />{paused ? t.paused : t.live}</>}
          {error != null ?
            <Button size="sm" onClick={retry}><RotateCw />{t.retry}</Button> :
            s && <Button size="sm" onClick={() => pause(!paused)}>{paused ? <Play /> : <Pause />}{paused ? t.resume : t.pause}</Button>}
        </div>
      </div>
      {error != null && <Note tone="warn">{t.unavailable}</Note>}
      {!s && error == null && <Loading />}
      {s && (
        <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
          <Metric title="CPU" icon={<Cpu />} lines={[points.map((n) => n.cpu_percent)]} max={100}>
            <strong className="lg-num text-xl font-semibold text-fg">{s.cpu_percent == null ? (points.length === 1 ? t.sampling : "—") : s.cpu_percent.toFixed(1) + "%"}</strong>
            <span>{t.cpus(s.logical_cpus)}</span>
          </Metric>
          <Metric title={t.memory} icon={<MemoryStick />} lines={[points.map(memoryPercent)]} max={100}>
            <span className="lg-num text-fg"><strong className="text-[15px]">{formatBytes(s.memory_total_bytes - s.memory_available_bytes)}</strong> / {formatBytes(s.memory_total_bytes)}</span>
            <span>{t.available} {formatBytes(s.memory_available_bytes)}</span>
            <span>{t.swap} {formatBytes(s.swap_used_bytes)} / {formatBytes(s.swap_total_bytes)}</span>
          </Metric>
          <Metric title={t.disk} icon={<HardDrive />} lines={[points.map((n) => n.disk_read_bps), points.map((n) => n.disk_write_bps)]}>
            <Rate label={t.read} n={s.disk_read_bps} color={ink} />
            <Rate label={t.write} n={s.disk_write_bps} color={second} />
          </Metric>
          <Metric title={t.network} icon={<Network />} lines={[points.map((n) => n.network_rx_bps), points.map((n) => n.network_tx_bps)]}>
            <Rate label={t.rx} n={s.network_rx_bps} color={ink} />
            <Rate label={t.tx} n={s.network_tx_bps} color={second} />
          </Metric>
        </div>
      )}
    </>
  );
});

export function HostView() {
  const { client } = useGateway();
  const { m } = useI18n();
  if (!client.host) return <Card><Note>{m.host.sameOrigin}</Note></Card>;
  return (
    <div className="flex min-w-0 flex-col gap-4">
      <Monitor request={client.host} origin={window.location.host} />
      <HostTerminal request={client.host} />
    </div>
  );
}
