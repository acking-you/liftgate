import { type Arm, type Pair, type Side } from "./data";

type Complete = Pair & { on: Arm; off: Arm };
export type Values = [number, number];
export type Metric = "score" | "seconds" | "tokens" | "net" | "rate";
export const metrics: Record<Metric, string> = {
  score: "综合分",
  seconds: "用时",
  tokens: "Token",
  net: "扣除缓存读取",
  rate: "通过率",
};

export function reason(p: Pair) {
  if (p.off?.status === "unverified" || p.on?.status === "unverified") return "环境异常";
  if (!p.off || !p.on) return "缺少一侧";
  if (p.off.provider !== p.on.provider) return "提供方不一致";
  if (p.off.resolved !== p.on.resolved) return "实际模型不一致";
  return null;
}
export function quality(a: Arm) {
  return a.status === "valid" ? 45 + 3 * [...a.checks.slice(1)].filter((b) => b === "1").length : 0;
}

export function score(p: Pair, side: Side): number | null {
  if (reason(p) || !p.on?.tokens || !p.off?.tokens) return null;
  const a = p[side]!;
  const q = quality(a);
  return q === 0
    ? 0
    : q +
        (20 * Math.min(p.on.seconds, p.off.seconds)) / a.seconds +
        (20 * Math.min(p.on.tokens, p.off.tokens)) / a.tokens!;
}

export function total(
  rows: Complete[],
  get: (arm: Arm, row: Complete, side: Side) => number,
  mean = false,
): Values | null {
  if (!rows.length) return null;
  const sum = (side: Side) =>
    rows.reduce((n, p) => n + get(p[side], p, side), 0) / (mean ? rows.length : 1);
  return [sum("off"), sum("on")];
}

export function summarize(rows: Pair[]) {
  const paired = rows.filter((p): p is Complete => !reason(p));
  const metered = paired.filter((p) => p.on.tokens && p.off.tokens);
  const net = metered.filter((p) => p.on.net !== undefined && p.off.net !== undefined);
  const deltas = metered.map((p) => score(p, "on")! - score(p, "off")!);
  const wins = deltas.filter((n) => n > 1e-7).length;
  const losses = deltas.filter((n) => n < -1e-7).length;
  return {
    paired: paired.length,
    metered: metered.length,
    netCount: net.length,
    attempts: rows.reduce((n, p) => n + Number(!!p.off) + Number(!!p.on), 0),
    score: total(metered, (_, p, s) => score(p, s)!, true),
    seconds: total(paired, (a) => a.seconds),
    tokens: total(metered, (a) => a.tokens!),
    net: total(net, (a) => a.net!),
    quality: total(paired, quality, true),
    rate: total(paired, (a) => (quality(a) === 60 ? 100 : 0), true),
    passed: total(paired, (a) => Number(quality(a) === 60)),
    both: metered.filter(
      (p) =>
        quality(p.off) === 60 &&
        quality(p.on) === 60 &&
        p.on.seconds < p.off.seconds &&
        p.on.tokens! < p.off.tokens!,
    ).length,
    wins,
    losses,
    ties: deltas.length - wins - losses,
    sign: signTest(wins, losses),
  };
}

// Two-sided exact sign test over non-ties. Sum the lower tail in log space.
function signTest(wins: number, losses: number) {
  const n = wins + losses;
  if (!n) return null;
  let term = -n * Math.LN2;
  let lower = Math.exp(term);
  for (let k = 1; k <= Math.min(wins, losses); k++) {
    term += Math.log((n - k + 1) / k);
    lower += Math.exp(term);
  }
  return Math.min(1, 2 * lower);
}

export const diff = (v: Values | null) => (v ? v[1] - v[0] : null);
export const percent = (v: Values | null) => (v?.[0] ? (v[1] / v[0] - 1) * 100 : null);
export const fmt = (n?: number | null, digits = 0) =>
  n == null
    ? "—"
    : n.toLocaleString("en-US", { maximumFractionDigits: digits, minimumFractionDigits: digits });
export function compact(n?: number | null) {
  if (n == null) return "—";
  if (n >= 1e6) return fmt(n / 1e6, 2) + "M";
  return n >= 1000 ? fmt(n / 1000, 1) + "K" : fmt(n);
}
export function display(metric: Metric, n: number) {
  if (metric === "tokens" || metric === "net") return compact(n);
  if (metric === "seconds") return fmt(n, 1) + " s";
  return fmt(n, 1) + (metric === "rate" ? "%" : "");
}
export function signed(n: number | null, suffix = "", digits = 1) {
  if (n == null) return "—";
  const round = Number(n.toFixed(digits));
  return (round > 0 ? "+" : round < 0 ? "−" : "") + fmt(Math.abs(round), digits) + suffix;
}
