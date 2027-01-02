import { useEffect, useState, type FormEvent, type ReactNode } from "react";
import { Activity, ArrowRight, CheckCircle2, ChevronLeft, ChevronRight, Clock3, Database, FileJson2, History, LockKeyhole, RefreshCw, Settings2, Trash2, X } from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { Button, Card, EmptyState, Loading, Meter, Note, Pill, Select, Stat, StatGrid, type Tone } from "@/components/ui";
import { Sheet } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { formatBytes, formatDateTime, formatDurationMs, formatNumber, formatSmartTime } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import { isProtected, percentage, type Collection, type Recovery, type RecoveryApi, type RecoveryPage, type RecoveryPolicy, type Stage } from "@/lib/recovery";
import type { ViewProps } from "./types";
import "./Recovery.css";

const PAGE = 25;
type L = (zh: string, en: string) => string;
const labeler = (zh: boolean): L => (left, right) => zh ? left : right;
const when = (time: number | null) => time ? formatDateTime(time) : "—";
const stages = (l: L): Record<Stage, string> => ({
  fresh: l("新会话", "New"), P0: l("活跃会话", "Live session"), P1: l("原生恢复", "Native resume"),
  P2: l("历史导入", "Import"), P3: l("安全回退", "Fallback"),
});
const state = (r: Recovery, l: L) => ({
  loading: l("加载中", "Loading"), running: l("推理中", "Running"), waiting: l("等待工具", "Waiting for tools"),
  completed: l("已完成", "Completed"), failed: l("失败", "Failed"), cancelled: l("已取消", "Cancelled"),
})[r.status];
const files = (r: Recovery, l: L) => ({
  none: l("无临时文件", "No files"), staging: l("写入中", "Staging"), present: l("待回收", "Retained"),
  reclaimed: l("文件已回收", "Files removed"), cleanup_failed: l("清理失败", "Cleanup failed"),
})[r.files];
const source = (key: string, l: L) => ({grok: "Grok", kiro: "Kiro", liftgate: "Liftgate", client: l("客户端", "Client"), unknown: l("来源未确认", "Unverified"), other: l("其他", "Other")} as Record<string,string>)[key] ?? key;
const tone = (r: Recovery): Tone => r.failure ? "err" : r.status === "completed" ? "ok" : r.status === "waiting" ? "warn" : "accent";
function failure(code: string, l: L) {
  const labels: Record<string, string> = {
    no_waiter: l("当前会话没有匹配的待回传工具", "No matching tool is waiting in this session"),
    already_received: l("已接收这批工具结果，请从最新的助手回复继续", "Results already received. Continue from the latest assistant reply."),
    model_changed: l("目标模型已变化", "Target model changed"),
    instructions_changed: l("会话指令已变化", "Session instructions changed"),
    response_mismatch: l("上一条响应未匹配", "Previous response did not match"),
    prefix_changed: l("会话历史前缀不一致", "Conversation prefix changed"),
    proof_missing: l("缺少裁剪前的历史校验信息", "Original image history proof missing"),
    issuer_mismatch: l("未验证原工具调用的来源", "Original tool issuer not verified"),
    parent_mismatch: l("来源请求或裁剪前的历史不一致", "The issuing request or original history changed"),
    history_length: l("历史轮数或新增消息数不符", "Unexpected history or delta length"),
    batch_changed: l("工具名称、参数或调用 ID 不符", "Tool names, arguments or IDs changed"),
    not_results_only: l("工具回传混入了其他内容", "Tool results include unrelated content"),
    image_count: l("图片数量与裁剪记录不符", "Image count does not match pruning record"),
    duplicate_result: l("同一个工具结果重复回传", "Duplicate tool result"),
    incomplete_batch: l("工具结果与待回传批次不完整匹配", "Tool results do not cover the pending batch"),
    ambiguous_turn: l("多个等待中的会话同时匹配", "Multiple waiting sessions match"),
    instance_busy: l("实例繁忙，未提交请求", "Instance busy, no submission"),
    five_hour_limit: l("5 小时额度已耗尽，未提交请求", "5-hour limit reached, no submission"),
    seven_day_limit: l("7 天额度已耗尽，未提交请求", "7-day limit reached, no submission"),
    unverified_fork: l("CLI 未确认已从历史文件恢复，未提交增量", "CLI did not confirm the history fork. Delta withheld."),
    invalid_batch: l("调用与结果无法逐一配对，或等待中的调用已失效", "Mismatched results or expired native calls"),
    invalid_reference: l("历史引用已过期或不属于当前会话", "Expired or unrelated history reference"),
    scope_conflict: l("账号、密钥、会话或项目不匹配", "Account, key, conversation or project mismatch"),
    mixed_source: l("同一批次含有不同来源的调用", "Calls from different sources in the same batch"),
    unverified_login: l("CLI 无法确认登录身份", "CLI sign-in could not be verified"),
    history_too_large: l("历史超过单次导入上限", "History exceeds the import limit"),
    context_limit: l("超出模型上下文预算", "Model context budget exceeded"),
    attachment_limit: l("保留当前附件后仍超限", "Required attachments exceed the limit"),
    input_limit: l("CLI 增量输入超限", "CLI delta exceeds input limit"),
    incomplete_read: l("未确认读完全部历史，已停止交付", "History read not acknowledged in full"),
    reader_unavailable: l("当前会话无法使用只读导入", "Read-only import unavailable"),
    storage_unavailable: l("私有存储不可用", "Private storage is unavailable"),
    capacity: l("临时存储容量不足", "Insufficient storage"), integrity: l("文件完整性核验失败", "File verification failed"),
    not_acknowledged: l("未收到完整输入确认", "CLI did not confirm the complete prompt"),
    interrupted: l("进程中断", "Interrupted"), cancelled: l("请求已取消", "Cancelled"),
    upstream: l("上游在接收后返回错误", "Upstream failed after submission"), expired: l("等待工具的会话已失效", "Tool session expired"),
    replay: l("重复的恢复请求", "Duplicate handoff"), rejected: l("请求被拒绝", "Rejected"),
  };
  return labels[code] ?? code;
}

function Metadata({ rows }: { rows: [string, ReactNode][] }) {
  return <dl className="lg-rc-meta">{rows.map(([label, value]) =>
    <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>;
}
function Identifier({ value }: { value: string | null }) {
  return value ? <span className="lg-rc-id"><code>{value}</code><CopyButton value={value} /></span> : <>—</>;
}

function TransferInfo({ row, l }: { row: Recovery; l: L }) {
  const t = row.transfer;
  if (!t?.input_limit) return null;
  const trigger = {
    live: l("原生会话 · 本次增量", "Live session · delta"),
    resume: l("官方恢复 · 本次增量", "Native resume · delta"),
    ordinary: l("新会话", "New session"),
    external_tools: l("接收外部工具结果", "External tool results"),
    input_limit: l("终端输入超限", "Terminal input limit"),
    both: l("外部工具结果及大输入", "External results and large input"),
    large_history: l("长对话", "Long conversation"),
    large_tool_history: l("长对话含外部工具结果", "Long conversation with tool results"),
  }[t.trigger];
  const reasons = [t.count_exceeded && l("数量", "count"), t.bytes_exceeded && l("体积", "size")].filter(Boolean);
  const number = (count: number, size: number) => formatNumber(count) + " · " + formatBytes(size);
  const text = (value: number) => formatNumber(value) + " B";
  const log = t.terminal;
  const flag = (v: boolean) => v ? l("是", "Yes") : l("否", "No");
  const issue: Record<string,string> = {
    prepare_timeout: l("准备超时", "Preparation timeout"),
    paste_timeout: l("粘贴超时", "Paste timeout"),
    suffix_timeout: l("等待尾部超时", "Suffix timeout"),
    ack_timeout: l("回车后确认超时", "Timed out after Enter"),
    image_prefix: l("附件标签不匹配", "Attachment mismatch"),
    text_mismatch: l("文本不匹配", "Text mismatch"),
    missing_expectation: l("重复或未预期的提交", "Unexpected submission"),
    session_mismatch: l("会话不匹配", "Session mismatch"),
    prompt_mismatch: l("轮次不匹配", "Turn mismatch"),
    invalid_callback: l("回调格式异常", "Invalid callback"),
    unexpected_callback: l("意外回调", "Unexpected callback"),
    hook_size: l("回调超限", "Callback too large"),
    hook_queue: l("回调队列异常", "Hook queue error"),
  };
  const methods = {
    direct: l("直接提交", "Direct"),
    live_tool: l("原会话接收工具结果", "Live tool continuation"),
    live_prefix: l("复用在线会话", "Live prefix match"),
    native_resume: l("从原生检查点恢复", "Native checkpoint"),
    transcript_fork: l("从历史副本启动新会话", "Native transcript fork"),
    inline_history: l("短历史随请求提交", "Inline history"),
    reader: l("分段只读导入", "Read-only fragments"),
  };
  const reasonsByKey = {
    first_turn: l("首次请求", "First request"),
    awaiting_tool: l("匹配等待中的工具调用", "Matched pending calls"),
    compacted_tool: l("客户端压缩后，已核验原会话与工具批次", "Verified session and pending calls after client compaction"),
    exact_prefix: l("历史前缀一致", "Exact history prefix"),
    verified_checkpoint: l("已核验检查点", "Verified checkpoint"),
    no_checkpoint: l("无匹配检查点", "No matching checkpoint"),
    ambiguous: l("分支不唯一", "Ambiguous branch"),
    foreign_results: l("工具来自其他上游", "External tool results"),
    expired_tool_results: l("热会话已释放，已核验迟到的工具结果", "Verified tool results after idle release"),
    auxiliary_history: l("旁路任务只读历史，主会话保留", "Read-only side task, main session untouched"),
    no_text_boundary: l("没有已完成的文字回复", "No completed text reply"),
    large_delta: l("新增内容超过直贴阈值", "Delta above paste threshold"),
  };
  const ms = (value?: number) => value == null ? "—" : formatNumber(value) + " ms";
  const body = t.text_source && { display: "MessageDisplay", stop: "Stop", transcript: l("会话记录补全", "Transcript") }[t.text_source];
  const summary = t.summary_source === "transcript" ? l("公开摘要", "Public summary") + " · " + ms(t.first_summary_ms)
    : row.status === "completed" ? l("无公开摘要", "No public summary") : "—";
  return <>
    {t.method && <Card title={l("会话与增量", "Session & delta")}>
      <Metadata rows={[
        [l("恢复方式", "Method"), methods[t.method] ?? "—"],
        [l("匹配依据", "Match reason"), t.reuse && reasonsByKey[t.reuse] || "—"],
        [l("匿名会话", "Session reference"), <Identifier value={row.session_ref ?? null} />],
        [l("前缀 / 新增消息", "Prefix / new messages"), formatNumber(t.matched_messages ?? 0) + " / " + formatNumber(t.delta_messages ?? 0)],
        [l("历史图片", "Archived images"), formatNumber(t.archived_images ?? 0)],
        ...(t.native_usage ? [
          [l("模型用量", "Model usage"), t.usage_shared ? l("共享回复 · 只计一次", "Shared reply · counted once") : l("本次新增", "New usage")],
          [l("普通输入 / 输出", "Uncached / output"), formatNumber(t.native_usage.inputTokens) + " / " + formatNumber(t.native_usage.outputTokens)],
          [l("缓存读 / 写", "Cache read / write"), formatNumber(t.native_usage.cachedReadTokens) + " / " + formatNumber(t.native_usage.cachedWriteTokens)],
        ] as [string, string][] : []),
        ...(t.pruned_prefix_images ? [[l("裁剪前历史一致", "Original history verified"), l(`沿用会话，上游少传 ${t.pruned_prefix_images} 张旧图`, `Resumed with ${t.pruned_prefix_images} earlier images omitted`)] as [string, string]] : []),
        [l("Reader 调用", "Reader calls"), formatNumber(t.reader_calls ?? 0)],
        [l("首段摘要", "First summary"), summary],
        [l("首段正文", "First text"), body ? body + " · " + ms(t.first_text_ms) : "—"],
      ]} />
    </Card>}
  <Card title={l("输入与交付", "Input & delivery")}>
    <Metadata rows={[
      [l("处理原因", "Trigger"), trigger],
      [l("规范化 / 上限", "Normalized / cap"), text(t.normalized_bytes) + " / " + text(t.input_limit)],
      [l("终端输入", "Terminal input"), text(t.prompt_bytes)],
      ...(t.paste_limit ? [[l("直贴上限", "Direct paste limit"), text(t.paste_limit)] as [string,string]] : []),
      ...(log ? [
        [l("准备 / 粘贴", "Prepare / paste"), log.prepare_ms + " ms / " + log.paste_ms + " ms"],
        [l("已粘贴", "Pasted"), text(log.pasted_bytes)],
        ...(log.hook_text_bytes != null && log.first_difference_byte != null ? [
          [l("回执文本", "Hook text"), text(log.hook_text_bytes)],
          [l("首个差异字节偏移", "First difference offset"), text(log.first_difference_byte)],
        ] : []),
        [l("尾部可见 / 回车", "End visible / Enter"), flag(log.suffix_visible) + " / " + flag(log.enter_sent)],
        [l("回调 / 确认", "Hook / ACK"), flag(log.hook_received) + " / " + (log.ack_ms == null ? "—" : log.ack_ms + " ms")],
        ...(log.issue ? [[l("交付异常", "Delivery issue"), issue[log.issue] ?? log.issue]] : []),
      ] as [string, string][] : []),
      [l("CLI 接收", "CLI receipt"), t.submitted_ms ? when(t.submitted_ms) : l("未确认", "Unconfirmed")],
      [l("分段读取", "Reader"), t.reader_parts ? t.confirmed_parts + " / " + t.reader_parts + " · " + formatBytes(t.reader_bytes) : "—"],
      [l("原始附件", "Images in"), number(t.image_count, t.image_bytes)],
      [l("允许上限", "Limits"), number(t.image_count_limit, t.image_bytes_limit)],
      [l("实际交付", "Delivered"), t.submitted_ms ? number(t.prepared_count, t.prepared_bytes) : "—"],
      [l("移除旧附件", "Omitted"), number(t.removed, t.removed_bytes) + (reasons.length ? " · " + reasons.join(" + ") : "")],
      [l("无损优化", "Repacked"), formatNumber(t.optimized)],
    ]} />
  </Card></>;
}

function Inspector({ row, busy, onRelease, l }: { row: Recovery; busy: boolean; onRelease: () => void; l: L }) {
  const [confirm, setConfirm] = useState(false);
  const locked = isProtected(row);
  const path = stages(l);
  return <div className="lg-rc-inspector">
    <div className="lg-rc-route">
      <Pill tone={tone(row)}>{state(row, l)}</Pill>
      {row.failed_stage && <><strong>{row.failed_stage}</strong><ArrowRight /></>}
      <strong>{row.stage === "fresh" ? "" : row.stage} {path[row.stage]}</strong>
      <span className="lg-num">{formatDurationMs(row.elapsed_ms)}</span>
    </div>
    {row.failure && <Note tone="err">{failure(row.transfer?.tool_match_failure ?? row.failure, l)} · <code>{row.transfer?.tool_match_failure ?? row.failure}</code></Note>}
    <Card title={l("请求关联", "Request links")}>
      <Metadata rows={[
        [l("恢复编号", "Recovery ID"), <Identifier value={row.id} />],
        ["Usage", <Identifier value={row.usage_id} />],
        [l("来源 Usage", "Source Usage"), <Identifier value={row.source_usage_id} />],
        [l("原始请求", "Requested"), row.requested_model],
        [l("上一次调用", "Tool source"), [source(row.source, l), row.source_model].filter(Boolean).join(" · ")],
        [l("目标实例", "Destination"), row.instance + " · " + row.model],
        [l("实际协议", "Protocol"), row.protocol],
      ]} />
    </Card>
    <TransferInfo row={row} l={l} />
    <Card title={l("导入与回收", "Import & cleanup")}>
      <Metadata rows={[
        [l("消息 / 附件", "Messages / images"), row.messages + " / " + row.images],
        [l("声明 / 调用 / 结果", "Tools / calls / results"), [row.tools, row.calls, row.results].join(" / ")],
        [l("预估 Token", "Est. tokens"), formatNumber(row.estimated_tokens)],
        [l("历史大小", "History size"), formatBytes(row.file_bytes)],
        [l("文件状态", "Files"), files(row, l)],
        [l("创建", "Created"), when(row.created_ms)],
        [l("确认加载", "Acknowledged"), when(row.acknowledged_ms)],
        [l("最后访问", "Last activity"), when(row.accessed_ms)],
        [l("文件删除", "Files removed"), when(row.deleted_ms)],
        [l("会话回收", "Retired"), when(row.retired_ms)],
        [row.retired_ms ? l("元数据到期", "Metadata expires") : l("预计回收", "Eligible for GC"), locked ? l("使用中，暂不回收", "In use") : when(row.reclaim_ms)],
      ]} />
    </Card>
    {locked ? <Note icon={<LockKeyhole size={15} />}>{l("加载、推理和等待工具期间，自动和手动回收都会跳过此会话。", "Both manual and scheduled cleanup protect active sessions and pending tools.")}</Note> :
      row.retired_ms ? <Note tone="ok">{l("已回收。仅保留脱敏元数据。", "Retired. Only metadata remains.")}</Note> :
      <div className="lg-rc-actions">
        {confirm && <><span>{l("清除残留文件并保留元数据？", "Remove remaining files and keep metadata?")}</span><Button onClick={() => setConfirm(false)}>{l("取消", "Cancel")}</Button></>}
        <Button disabled={busy} variant={confirm ? "danger" : undefined} onClick={() => confirm ? onRelease() : setConfirm(true)}><Trash2 />{confirm ? l("确认回收", "Confirm") : l("回收此会话", "Retire session")}</Button>
      </div>}
  </div>;
}

const MIB = 1024 * 1024;
function PolicyForm({ initial, busy, save, l }: {
  initial: RecoveryPolicy; busy: boolean; save: (policy: RecoveryPolicy) => void; l: L;
}) {
  const fields: [keyof RecoveryPolicy, string, number, number, number][] = [
    ["scan_seconds", l("自动扫描间隔（秒）", "Scan interval (s)"), 10, 86400, 1],
    ["idle_seconds", l("空闲回收（秒）", "Idle timeout (s)"), 60, 604800, 1],
    ["failed_seconds", l("失败文件保留（秒）", "Keep failed imports (s)"), 0, 86400, 1],
    ["metadata_days", l("已回收元数据保留（天）", "Retired metadata (days)"), 1, 30, 1],
    ["paste_bytes", l("新会话直贴上限（KiB）", "Direct paste (KiB)"), 16, 1024, 1024],
    ["history_bytes", l("单次历史上限（MiB）", "One import (MiB)"), 1, 64, MIB],
    ["capacity_bytes", l("临时文件总上限（MiB）", "Total capacity (MiB)"), 1, 16384, MIB],
    ["high_percent", l("触发清理（%）", "Start at (%)"), 2, 100, 1],
    ["low_percent", l("清理目标（%）", "Clean down to (%)"), 1, 99, 1],
  ];
  const [error, setError] = useState("");
  const submit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const form = new FormData(e.currentTarget);
    const values = { ...initial };
    for (const [key, , , , factor] of fields) values[key] = Number(form.get(key)) * factor;
    if (values.low_percent >= values.high_percent || values.history_bytes > values.capacity_bytes) {
      setError(l("清理目标需低于触发比例，单次历史上限不能超过总容量。", "The low mark must be below the high mark. Each history must fit in total capacity."));
      return;
    }
    setError("");
    save(values);
  };
  return <form className="lg-rc-inspector" onSubmit={submit}>
    <Note icon={<LockKeyhole size={15} />}>{l("CLI 确认加载后立即删除原始 JSON 和附件。仅失败文件按下方时限保留，设置为 0 可在下一次扫描时清除。", "JSON and images are removed after CLI acknowledgement. Only failed imports are retained. Use 0 to clear them on the next scan.")}</Note>
    <div className="lg-rc-fields">{fields.map(([key, label, min, max, factor]) => <label key={key}>
      {label}<input name={key} className="lg-input" type="number" required min={min} max={max} step={1} defaultValue={(initial[key] ?? (key === "paste_bytes" ? 128 * 1024 : 0)) / factor} />
    </label>)}</div>
    <p className="text-[13px] text-fg-3">{l("保存后立即应用。容量不足时优先清理较早的闲置文件。若仅剩受保护的文件，新导入会停止并安全回退。", "Changes apply immediately. Old inactive files go first. If only protected files remain, new imports fall back safely.")}</p>
    {error && <Note tone="err">{error}</Note>}
    <div><Button type="submit" variant="primary" disabled={busy}>{l("保存策略", "Save policy")}</Button></div>
  </form>;
}

function Dashboard({ api, arg, navigate, l }: ViewProps & { api: RecoveryApi; l: L }) {
  const [page, setPage] = useState<RecoveryPage | null>(null);
  const [detail, setDetail] = useState<Recovery | null>(null);
  const [error, setError] = useState("");
  const [panelError, setPanelError] = useState("");
  const [notice, setNotice] = useState("");
  const [showPolicy, setShowPolicy] = useState(false);
  const [revision, refresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState(true);
  const [term, setTerm] = useState("");
  const [filter, setFilter] = useState("");
  const [offset, setOffset] = useState(0);
  const choose = (value: string) => { setOffset(0); setTerm(""); setFilter(value); };
  const stagesText = stages(l);
  useEffect(() => {
    const c = new AbortController();
    setPending(true);
    setError("");
    api.page(filter, offset, PAGE, c.signal).then((data) => {
      if (c.signal.aborted) return;
      setPage(data);
      if (!data.records.length && offset > 0) setOffset(0);
    }).catch(e => { if (!c.signal.aborted) setError(errorMessage(e)); })
      .finally(() => { if (!c.signal.aborted) setPending(false); });
    return () => c.abort();
  }, [api, filter, offset, revision]);
  useEffect(() => {
    setDetail(null);
    setPanelError("");
    if (!arg) return;
    const c = new AbortController();
    void (async () => {
      try {
        const row = await api.detail(arg, c.signal);
        if (!c.signal.aborted) setDetail(row);
      } catch (e) { if (!c.signal.aborted) setPanelError(errorMessage(e)); }
    })();
    return () => c.abort();
  }, [api, arg, revision]);
  const mutate = async (action: () => Promise<Collection | null>) => {
    setBusy(true);
    setNotice("");
    setError("");
    setPanelError("");
    try {
      const done = await action();
      if (done) setNotice(l("已回收 ", "Retired ") + done.reclaimed + l(" 条，释放 ", " · freed ") + formatBytes(done.freed_bytes) + l("，保护中 ", " · protected ") + done.protected + l("，错误 ", " · errors ") + done.errors);
      else setNotice(l("已保存回收策略", "Retention policy saved"));
      setShowPolicy(false);
      refresh(v => v + 1);
    } catch (e) {
      (arg || showPolicy ? setPanelError : setError)(errorMessage(e));
    } finally { setBusy(false); }
  };
  const filters = [
    ["", l("全部状态", "All records")], ["active", l("使用中", "In use")], ["waiting", l("等待工具", "Waiting")], ["failed", l("失败或已取消", "Failed or cancelled")],
    ...(["P0", "P1", "P2", "P3"] as const).map(s => [s, s + " · " + stagesText[s]]),
  ].map(([value = "", label = ""]) => ({ value, label }));
  const stats = page?.stats;
  const sources = Object.entries(stats?.sources ?? {}).sort((a,b) => b[1]-a[1]);
  const open = (r: Recovery) => navigate("recovery",r.id);
  return <>
    <div className="lg-rc-toolbar">
      <div><strong>Claude Code</strong><span>{l("仅保留恢复元数据", "Recovery metadata only")}</span></div>
      <div className="lg-rc-actions">
        <Button disabled={pending || busy} onClick={() => refresh(v => v+1)}><RefreshCw />{l("刷新", "Refresh")}</Button>
        <Button disabled={!page || busy} onClick={() => { setPanelError(""); setShowPolicy(true); }}><Settings2 />{l("回收策略", "Policy")}</Button>
        <Button disabled={!page || busy} onClick={() => void mutate(api.collect)}><Trash2 />{l("立即 GC", "Run GC")}</Button>
      </div>
    </div>
    {error && <Note tone="err">{error}</Note>}
    {notice && <Note tone="ok"><div className="lg-rc-toolbar"><span>{notice}</span><Button icon size="sm" variant="ghost" aria-label={l("关闭", "Dismiss")} onClick={() => setNotice("")}><X /></Button></div></Note>}
    {pending && !page && <Loading />}
    {page && stats && <>
      {(!page.storage_ready || page.storage_errors > 0) && <Note tone="warn">{l("私有存储不可用或清理遇到异常，请检查私有目录权限。异常计数 ", "Private storage is unavailable or cleanup failed. Check directory permissions. Errors ")}{page.storage_errors}</Note>}
      <StatGrid>
        <Stat icon={<Activity />} label={l("活跃会话", "Active sessions")} value={stats.active} foot={l("等待工具 ", "Waiting for tools ") + stats.waiting} onClick={() => choose("active")} />
        <Stat icon={<FileJson2 />} label={l("P2 历史导入", "P2 imports")} value={formatNumber(stats.imports)} foot={l("全部记录 ", "Total records ") + formatNumber(stats.total)} onClick={() => choose("P2")} />
        <Stat icon={<CheckCircle2 />} label={l("导入成功率", "Import success")} value={percentage(stats.successful, stats.imports)} foot={l("CLI 已确认 ", "CLI confirmed ") + stats.successful + " / " + stats.imports} />
        <Stat icon={<Database />} label={l("临时文件占用", "Temporary storage")} value={formatBytes(stats.disk_bytes)} foot={l("上限 ", "Capacity ") + formatBytes(page.policy.capacity_bytes)}>
          <Meter ratio={stats.disk_bytes / page.policy.capacity_bytes} label={l("磁盘占用", "Disk usage")} />
        </Stat>
      </StatGrid>
      <div className="lg-rc-overview">
        <Card title={l("恢复路径", "Recovery paths")} sub={l("按最终路径统计。选择路径筛选下方记录。", "Final path counts. Select a path to filter the list.")}>
          <div className="lg-rc-stages">{(["P0","P1","P2","P3"] as const).map(stage =>
            <button key={stage} aria-pressed={filter === stage} onClick={() => choose(filter === stage ? "" : stage)}>
              <code>{stage}</code><span>{stagesText[stage]}</span><strong className="lg-num">{formatNumber(stats.stages[stage] ?? 0)}</strong>
            </button>)}</div>
        </Card>
        <Card title={l("调用来源", "Tool sources")} sub={l("按已记录的工具来源分组", "Grouped by recorded source")}>
          {sources.length ? <>
            <div className="lg-rc-bar" aria-hidden="true">{sources.map(([key,n],i) => <span key={key} style={{ flex: n, background: "var(--lg-s" + (i+1) + ")" }} />)}</div>
            <div className="lg-rc-legend">{sources.map(([key,n],i) => <button key={key} aria-pressed={key===filter} onClick={() => choose(filter === key ? "" : key)}>
              <i style={{ background: "var(--lg-s" + (i+1) + ")" }} />{source(key,l)} <b className="lg-num">{n}</b>
            </button>)}</div>
          </> : <p className="text-[13px] text-fg-3">{l("还没有调用记录", "No activity yet")}</p>}
        </Card>
      </div>

      <Card title={l("会话记录", "Session records")} flush actions={<>
        <Select ariaLabel={l("状态与路径", "Status and path")} value={filters.some(f => f.value===filter) ? filter : ""}
          onChange={choose} options={filters} className="!w-auto" />
        <form className="lg-rc-search" onSubmit={e => {e.preventDefault(); setFilter(term.trim()); setOffset(0);}}>
          <input maxLength={128} className="lg-input" value={term} onChange={e => setTerm(e.target.value)} aria-label={l("查找会话", "Find session")} placeholder={l("模型、恢复或 Usage 编号", "Model, recovery or Usage ID")} />
          <Button type="submit">{l("查询", "Search")}</Button>
        </form>
        {filter && <Button variant="ghost" onClick={() => choose("")}><X />{l("清除", "Clear")}</Button>}
      </>}>
        {filter && <div className="lg-rc-filter">{l("当前筛选", "Filter")} · {filters.find(v => v.value===filter)?.label ?? source(filter,l)} · {page.matched}</div>}
        {page.records.length ? <div className="lg-rc-rows" aria-busy={pending}>
          <div className="lg-rc-row lg-rc-label">{[l("创建时间", "Created"), l("来源与目标", "Source & destination"), l("路径", "Path"),l("状态", "Status"), l("消息 / 调用", "Msgs / calls"), l("耗时", "Latency"), l("文件", "Files")].map(k => <span key={k}>{k}</span>)}</div>
          {page.records.map(r => <button type="button" key={r.id} className="lg-rc-row" onClick={() => open(r)}>
            <span className="lg-num lg-rc-when" title={when(r.created_ms)}>{formatSmartTime(r.created_ms)}<small>{r.id.slice(0,10)}</small></span>
            <span className="lg-rc-models" title={r.source_model ?? r.requested_model}><span>{r.source_model ?? source(r.source,l)} <ArrowRight /></span><strong>{r.model}</strong></span>
            <span className="lg-rc-path">{r.failed_stage && r.failed_stage !== "fresh" ? r.failed_stage + " → " : ""}{r.stage === "fresh" ? stagesText.fresh : r.stage}</span>
            <span className="lg-rc-state"><Pill tone={tone(r)} title={r.failure ? failure(r.transfer?.tool_match_failure ?? r.failure,l) : undefined}>{state(r,l)}</Pill>{r.failure && <small>{failure(r.transfer?.tool_match_failure ?? r.failure,l)}</small>}</span>
            <span className="lg-num lg-rc-count">{r.messages} / {r.calls}</span>
            <span className="lg-num lg-rc-time">{formatDurationMs(r.elapsed_ms)}</span>
            <span className="lg-rc-files">{files(r,l)}{r.file_bytes>0 && <small>{formatBytes(r.file_bytes)}</small>}</span>
            <ChevronRight size={14} className="text-fg-4" />
          </button>)}
        </div> : <EmptyState icon={<History />} title={filter ? l("没有匹配的记录", "No matching sessions") : l("还没有恢复记录", "No recovery records yet")} hint={l("Claude Code 接到请求后会在此显示恢复路径。", "Recovery paths appear here after a Claude Code request.")} />}
        <div className="lg-rc-footer">
          <span><Clock3 size={13} />{l("上次扫描", "Last scan")} {when(page.last_scan_ms)} · {l("文件已清理 ", "Files removed ")}{stats.reclaimed} · {l("启动清理 ", "At startup ")}{page.orphaned}</span>
          <div className="lg-rc-actions"><span className="lg-num">{page.matched ? offset+1 : 0}–{offset+page.records.length} / {formatNumber(page.matched)}</span>
            <Button icon size="sm" disabled={pending || offset===0} aria-label={l("上一页", "Previous page")} onClick={() => setOffset(n=>Math.max(n-PAGE,0))}><ChevronLeft /></Button>
            <Button icon size="sm" disabled={pending || offset+PAGE>=page.matched} aria-label={l("下一页", "Next page")} onClick={() => setOffset(n=>n+PAGE)}><ChevronRight /></Button>
          </div>
        </div>
      </Card>
    </>}
    <Sheet open={!!arg} onOpenChange={value => {if (!value) navigate("recovery");}} title={l("恢复详情", "Recovery details")}>
      {panelError && <Note tone="err">{panelError}</Note>}
      {detail ? <Inspector row={detail} busy={busy} l={l} onRelease={() => void mutate(() => api.release(detail.id))} /> : !panelError && <Loading />}
    </Sheet>
    <Sheet open={showPolicy} onOpenChange={setShowPolicy} title={l("回收策略", "Retention policy")}>
      {panelError && <Note tone="err">{panelError}</Note>}
      {page && <PolicyForm initial={page.policy} busy={busy} l={l} save={p => void mutate(async () => { await api.save(p); return null; })} />}
    </Sheet>
  </>;
}

export default function RecoveryView(props: ViewProps) {
  const { client } = useGateway();
  const l = labeler(useI18n().locale === "zh");
  if (!client.recovery) return <Note>{l("连接支持会话恢复的网关查看记录。", "Connect to a gateway with session recovery.")}</Note>;
  return <Dashboard key={client.origin} api={client.recovery} {...props} l={l} />;
}
