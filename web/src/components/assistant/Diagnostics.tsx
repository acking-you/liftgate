import { useEffect, useRef, useState } from "react";
import { FileText, GitBranch, Plus } from "lucide-react";
import { Button, Note } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useI18n } from "@/lib/i18n";
import { evidence, publicSource, taskEvidence, toolEvidence } from "@/lib/assistant/evidence";
import { errorCode } from "@/lib/assistant/useAssistant";
import type { Evidence, FailureEntry } from "@/types/assistant";

type Preview = (item: Evidence) => void;

function Source({ preview }: { preview: Preview }) {
  const t = useI18n().m.assistant;
  const [repo, setRepo] = useState("acking-you/liftgate");
  const [path, setPath] = useState("crates/liftgate-server/src/provider_runtime.rs");
  const [lines, setLines] = useState<string[]>([]);
  const [start, setStart] = useState(1);
  const [end, setEnd] = useState(80);
  const [paste, setPaste] = useState("");
  const [status, setStatus] = useState("");
  const active = useRef<AbortController>(null);
  useEffect(() => () => active.current?.abort(), []);
  const fetchFile = async () => {
    const controller = new AbortController();
    active.current = controller;
    const timer = window.setTimeout(() => controller.abort(), 20000);
    setStatus("loading");
    setLines([]);
    try {
      const text = await publicSource(repo, path, controller.signal);
      const next = text.split("\n");
      setLines(next);
      setStart(1);
      setEnd(Math.min(next.length - 1, 80));
      setStatus("");
    } catch {
      setStatus(t.errors.source_error ?? "");
    } finally {
      window.clearTimeout(timer);
    }
  };
  const citation = (lines[0] ?? "") + "#L" + start + "-L" + end;
  const fragment = citation + "\n" + lines.slice(start, end + 1).join("\n");
  return (
    <>
      <h3>{t.source}</h3>
      <p>{t.sourceHint}</p>
      <div className="flex flex-col gap-2">
        <input
          className="lg-input"
          disabled={status === "loading"}
          value={repo}
          aria-label={t.repo}
          placeholder={t.repo}
          onChange={(e) => {
            setLines([]);
            setRepo(e.target.value);
          }}
        />
        <input
          className="lg-input"
          disabled={status === "loading"}
          value={path}
          aria-label={t.file}
          placeholder={t.file}
          onChange={(e) => {
            setLines([]);
            setPath(e.target.value);
          }}
        />
        <Button className="self-start" onClick={() => void fetchFile()} disabled={status === "loading"}>
          <GitBranch />
          {t.fetch}
        </Button>
        {status && status !== "loading" && <Note tone="warn">{status}</Note>}
        {lines.length > 1 && (
          <>
            <div className="flex flex-wrap items-center gap-2">
              <input
                className="lg-input max-w-24"
                type="number"
                min="1"
                max={end}
                value={start}
                aria-label={t.line + " 1"}
                onChange={(e) => setStart(Number(e.target.value))}
              />{" "}
              –
              <input
                className="lg-input max-w-24"
                type="number"
                min={start}
                max={lines.length - 1}
                value={end}
                aria-label={t.line + " 2"}
                onChange={(e) => setEnd(Number(e.target.value))}
              />{" "}
              / {lines.length - 1}
              <Button
                disabled={start < 1 || end < start || end >= lines.length}
                onClick={() => preview(evidence(t.source, fragment))}
              >
                {t.attach}
              </Button>
            </div>
            <pre>{fragment.slice(0, 20000)}</pre>
          </>
        )}
      </div>
      <textarea
        rows={5}
        className="lg-input"
        placeholder={t.paste}
        value={paste}
        maxLength={16000}
        onChange={(e) => setPaste(e.target.value)}
      />
      <Button className="self-start" disabled={!paste.trim()} onClick={() => preview(evidence(t.sourceLabel, paste))}>
        <Plus />
        {t.attach}
      </Button>
    </>
  );
}

export function Diagnostics({
  preview,
  prepare,
  publish,
  count,
  children,
}: {
  children: React.ReactNode;
  preview: Preview;
  prepare: () => void;
  publish?: () => void;
  count: number;
}) {
  const t = useI18n().m.assistant;
  const { snapshot, client, toolCalls } = useGateway();
  const [failures, setFailures] = useState<FailureEntry[]>();
  const [query, setQuery] = useState("");
  const [error, setError] = useState("");
  const tasks = [...(snapshot?.active_tasks ?? []), ...(snapshot?.recent_tasks ?? [])].filter((v) => !v.auxiliary_task);
  const matches = (text: string) => text.toLowerCase().includes(query.toLowerCase());
  const attempt = (fn: () => Promise<void>) => {
    setError("");
    void fn().catch((err) => setError(t.errors[errorCode(err)] ?? t.errors.unavailable ?? ""));
  };
  return (
    <div className="lg-assistant-page">
      <h2>{t.report}</h2>
      <p>{t.reportHint}</p>
      <div className="sticky top-0 flex flex-wrap items-center gap-2 bg-surface py-2">
        <input
          className="lg-input min-w-28 flex-1"
          type="search"
          placeholder={t.filter}
          aria-label={t.filter}
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        <Button variant="primary" disabled={!publish} onClick={publish} title={t.publishHint}>
          <FileText />
          {t.createIssue}{count ? " · " + count : ""}
        </Button>
        <Button onClick={prepare}>{t.draft}</Button>
      </div>
      {children}
      {error && <Note tone="warn">{error}</Note>}
      <h3>{t.evidence}</h3>
      <details>
        <summary>
          {t.recent} · {tasks.length}
        </summary>
        {tasks
          .filter((v) => matches(v.task_id + v.provider_id + v.prompt_preview))
          .slice(0, 40)
          .map((task) => (
            <button
              className="lg-assistant-choice"
              key={task.task_id}
              onClick={() => preview(taskEvidence(task, snapshot?.gateway_version ?? ""))}
            >
              <span className="lg-clip">
                {task.provider_id} · {task.resolved_model} · {task.task_id}
              </span>
              <small>{task.phase}</small>
            </button>
          ))}
      </details>
      <details>
        <summary>
          {t.calls} · {toolCalls.length}
        </summary>
        {toolCalls
          .filter((v) => matches(v.wire_tool_name + v.task_id + v.call_id))
          .slice(0, 40)
          .map((tool) => (
            <button
              className="lg-assistant-choice"
              key={tool.call_id}
              onClick={() => attempt(async () => preview(await toolEvidence(client, tool)))}
            >
              <span className="lg-clip">
                {tool.wire_tool_name} · {tool.task_id}
              </span>
              <small>{tool.error_kind || tool.status}</small>
            </button>
          ))}
      </details>
      <details
        onToggle={(e) => {
          if (e.currentTarget.open && !failures && client.assistant)
            attempt(async () => setFailures((await client.assistant?.failures())?.entries));
        }}
      >
        <summary>{t.failures}</summary>
        {(failures?.length === 0 || !client.assistant) && <p>{t.empty}</p>}
        {failures
          ?.filter((v) => matches(v.wire_tool_name + v.task_id + v.call_id + v.error_kind))
          .map((item) => (
            <button
              key={item.call_id}
              className="lg-assistant-choice"
              onClick={() => preview(evidence(t.failures, { gateway_version: snapshot?.gateway_version, ...item }))}
            >
              <span className="lg-clip">
                {item.wire_tool_name} · {item.task_id}
              </span>
              <small>{item.error_kind}</small>
            </button>
          ))}
      </details>
      <Source preview={preview} />
    </div>
  );
}
