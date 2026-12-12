import { useMemo, useRef, useState } from "react";
import { ArrowLeft, FileUp, Pin, Plus, Trash2 } from "lucide-react";
import { Button, HarnessBadge, Note, Tag } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useI18n } from "@/lib/i18n";
import { HARNESS_ORDER, harnessMeta } from "@/lib/harness";
import { formatSmartTime } from "@/lib/format";
import {
  captureTranscript,
  evidence,
  liveTranscript,
  readExport,
  redact,
  type Transcript,
} from "@/lib/assistant/evidence";
import { errorCode, type AssistantState } from "@/lib/assistant/useAssistant";
import { download, newId, type Memory, type Topic } from "@/lib/assistant/workspace";
import type { Evidence } from "@/types/assistant";
import type { ContextCaptureRecord } from "@/types/telemetry";

export function MemoryEditor({ state, seed, clear }: { state: AssistantState; seed: string; clear: () => void }) {
  const t = useI18n().m.assistant;
  const [query, setQuery] = useState("");
  const [edit, setEdit] = useState<Memory>();
  const { data, update, busy } = state;
  if (!data) return null;
  const item = edit ?? { id: "", text: seed, tag: "", enabled: true, pinned: false, topic: null, updated: 0 };
  const cancel = () => {
    setEdit(undefined);
    clear();
  };
  const put = async (note: Memory, remove = false) => {
    const rest = data.memory.filter((n) => n.id !== note.id);
    const next = { ...note, text: note.text.trim(), id: note.id || newId(), updated: Date.now() };
    const stored = await update({ ...data, memory: remove ? rest : [next, ...rest] });
    if (stored && note.id === item.id) cancel();
  };
  const visible = data.memory
    .filter((n) => (n.text + n.tag).toLowerCase().includes(query.toLowerCase()))
    .sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated - a.updated);
  return (
    <div className="lg-assistant-page">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2>
          {t.memory} · {data.memory.length}
        </h2>
        <Button size="sm" onClick={() => download("liftgate-memory.json", JSON.stringify(data.memory, null, 2))}>
          {t.export}
        </Button>
      </div>
      <p>{t.noteHint}</p>
      <textarea
        className="lg-input"
        placeholder={t.memory}
        aria-label={t.memory}
        rows={4}
        value={item.text}
        maxLength={2000}
        onChange={(e) => setEdit({ ...item, text: e.target.value })}
      />
      <div className="flex flex-wrap items-center gap-2">
        <input
          className="lg-input min-w-24 flex-1"
          placeholder={t.tag}
          aria-label={t.tag}
          value={item.tag}
          maxLength={40}
          onChange={(e) => setEdit({ ...item, tag: e.target.value })}
        />
        <select
          className="lg-input max-w-40"
          value={item.topic ?? ""}
          aria-label={t.thisTopic}
          onChange={(e) => setEdit({ ...item, topic: e.target.value || null })}
        >
          <option value="">{t.gateway}</option>
          {data.topics.map((topic) => (
            <option key={topic.id} value={topic.id}>
              {topic.id === data.active ? t.thisTopic : topic.title || t.newTopic}
            </option>
          ))}
        </select>
        {item.text && (
          <Button size="sm" onClick={cancel}>
            {t.cancel}
          </Button>
        )}
        <Button variant="primary" disabled={busy || !item.text.trim()} onClick={() => void put(item)}>
          {t.save}
        </Button>
      </div>
      <input
        className="lg-input"
        type="search"
        placeholder={t.filter}
        aria-label={t.filter}
        value={query}
        onChange={(e) => setQuery(e.target.value)}
      />
      {visible.map((note) => (
        <article className="lg-assistant-entry" key={note.id}>
          <div className="flex flex-wrap items-center gap-2">
            {note.pinned && <Pin className="size-3 text-accent" />}
            {note.tag && <Tag>{note.tag}</Tag>}
            <span className="lg-clip max-w-44 text-xs text-fg-3">
              {note.topic ? data.topics.find((topic) => topic.id === note.topic)?.title || t.thisTopic : t.gateway}
            </span>
            <span className="ml-auto text-xs text-fg-4">{formatSmartTime(note.updated)}</span>
          </div>
          <div className="whitespace-pre-wrap py-2">{note.text}</div>
          <div className="flex flex-wrap items-center gap-1">
            <label className="mr-auto flex items-center gap-1.5 text-xs text-fg-2">
              <input
                type="checkbox"
                checked={note.enabled}
                disabled={busy}
                onChange={() => void put({ ...note, enabled: !note.enabled })}
              />
              {t.enabled}
            </label>
            <Button variant="ghost" size="sm" onClick={() => setEdit(note)}>
              {t.edit}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              disabled={busy}
              onClick={() => void put({ ...note, pinned: !note.pinned })}
            >
              {note.pinned ? t.unpin : t.pin}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              icon
              aria-label={t.delete}
              disabled={busy}
              onClick={() => {
                if (window.confirm(t.deleteNote)) void put(note, true);
              }}
            >
              <Trash2 />
            </Button>
          </div>
        </article>
      ))}
    </div>
  );
}

type Preview = (item: Evidence) => void;
const pageSize = 30;

function Reader({
  doc,
  close,
  preview,
  archive,
}: {
  doc: Transcript;
  close: () => void;
  preview: Preview;
  archive?: React.ReactNode;
}) {
  const { m } = useI18n();
  const t = m.assistant;
  const [selected, setSelected] = useState<number[]>([]);
  const [page, setPage] = useState(0);
  const [query, setQuery] = useState("");
  const [errors, setErrors] = useState(false);
  const rows = doc.rows
    .map((row, i) => ({ ...row, i }))
    .filter((row) => (!errors || row.role === "error") && row.text.toLowerCase().includes(query.toLowerCase()));
  const names = { assistant: m.chat.assistant, user: t.you, tool: t.tool, document: t.document, error: t.error };
  return (
    <div className="lg-assistant-page">
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" onClick={close}>
          <ArrowLeft />
          {t.list}
        </Button>
        <HarnessBadge id={doc.harness} />
        <span className="lg-clip">{doc.title}</span>
        {archive}
      </div>
      {doc.partial && <Note tone="warn">{t.partial}</Note>}
      <div className="sticky top-0 z-10 flex flex-wrap items-center gap-2 bg-surface py-2">
        <input
          type="search"
          className="lg-input min-w-28 flex-1"
          aria-label={t.filter}
          placeholder={t.filter}
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setPage(0);
          }}
        />
        <label className="flex items-center gap-1.5 text-xs">
          <input
            type="checkbox"
            checked={errors}
            onChange={(e) => {
              setErrors(e.target.checked);
              setPage(0);
            }}
          />
          {t.errorsOnly}
        </label>
        <Button
          variant="primary"
          disabled={!selected.length}
          onClick={() => {
            const text = doc.rows
              .flatMap((r, i) => (selected.includes(i) ? ["#" + (i + 1) + " " + r.role + "\n" + r.text] : []))
              .join("\n\n");
            preview(evidence(doc.harness + " · " + doc.title, text));
          }}
        >
          {t.attach} · {selected.length}
        </Button>
      </div>
      <p>
        {t.choose} · {rows.length}
      </p>
      {rows.slice(page * pageSize, (page + 1) * pageSize).map(({ i, text, role }) => (
        <article className="lg-assistant-entry" key={i}>
          <label className="flex cursor-pointer items-center gap-2 font-medium">
            <input
              type="checkbox"
              checked={selected.includes(i)}
              onChange={(ev) => setSelected(ev.target.checked ? [...selected, i] : selected.filter((v) => v !== i))}
            />
            <span className="lg-num text-xs text-fg-3">#{i + 1}</span>
            <span className={role === "error" ? "text-err" : ""}>
              {role === "assistant" ? harnessMeta(doc.harness).label : names[role]}
            </span>
          </label>
          {role === "tool" || role === "error" ? (
            <details>
              <summary className="cursor-pointer truncate py-2 text-xs text-fg-3">{text.slice(0, 120)}</summary>
              <pre>{text}</pre>
            </details>
          ) : (
            <div className="mt-2 whitespace-pre-wrap">{text}</div>
          )}
        </article>
      ))}
      {rows.length > pageSize && (
        <div className="flex justify-between">
          <Button disabled={!page} onClick={() => setPage(page - 1)}>
            {t.previous}
          </Button>
          <Button disabled={(page + 1) * pageSize >= rows.length} onClick={() => setPage(page + 1)}>
            {t.next}
          </Button>
        </div>
      )}
    </div>
  );
}

/** Preserve native session boundaries. Legacy turns have no segment id. */
function segments(topic: Topic) {
  const list: (Transcript & { id: string; model: string; at: number })[] = [];
  let previousSegment: string | undefined;
  for (const turn of topic.turns) {
    let group = list.at(-1);
    if (!group || previousSegment !== turn.segment || group.harness !== turn.harness || (!turn.segment && group.model !== turn.model)) {
      group = {
        id: turn.id,
        model: turn.model,
        at: turn.at,
        title: topic.title,
        harness: turn.harness,
        rows: [],
        partial: false,
      };
      list.push(group);
    } else if (group.model !== turn.model) {
      group.rows.push({ role: "document", text: group.model + " → " + turn.model });
      group.model = turn.model;
    }
    previousSegment = turn.segment;
    group.rows.push({ role: "user", text: turn.user });
    for (const action of turn.actions) {
      const failed = (action.status ?? 200) >= 400;
      group.rows.push({
        role: failed ? "error" : "tool",
        text: [action.tool, action.status].filter(Boolean).join(" · "),
      });
    }
    if (turn.answer) group.rows.push({ role: "assistant", text: turn.answer });
    if (turn.error) group.rows.push({ role: "error", text: turn.error });
  }
  return list;
}

export function Sessions({ state, preview }: { state: AssistantState; preview: Preview }) {
  const { client, snapshot } = useGateway();
  const t = useI18n().m.assistant;
  const { data, update } = state;
  const records = useMemo(() => (data?.topics.flatMap(segments) ?? []).sort((a, b) => b.at - a.at), [data?.topics]);
  const [limit, setLimit] = useState(20);
  const [source, setSource] = useState("codex");
  const [doc, setDoc] = useState<Transcript>();
  const [files, setFiles] = useState<Transcript[]>([]);
  const [saved, setSaved] = useState<ContextCaptureRecord[]>();
  const [titles, setTitles] = useState<string[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [query, setQuery] = useState("");
  const open = useRef<HTMLInputElement>(null);
  const read = async (fetchDoc: () => Promise<Transcript>, keep = false) => {
    setBusy(true);
    setError("");
    try {
      const next = await fetchDoc();
      if (!next.rows.length) throw new Error("no_messages");
      if (keep) setFiles((old) => [next, ...old].slice(0, 6));
      setDoc(next);
    } catch (err) {
      setError(t.errors[errorCode(err)] ?? t.errors.unavailable ?? "");
    } finally {
      setBusy(false);
    }
  };
  const inspect = async () => {
    setBusy(true);
    setError("");
    const [captures, index] = await Promise.allSettled([client.contextCaptures(), client.launchers()]);
    if (captures.status === "fulfilled") setSaved(captures.value.records);
    else setError(t.errors.unavailable ?? "");
    if (index.status === "fulfilled")
      setTitles(index.value.directories.flatMap((d) => d.recent?.map((v) => v.thread_name) ?? []));
    setBusy(false);
  };
  const archives = data?.archives ?? [];
  if (doc) {
    const canArchive = !("id" in doc) && data;
    const archive = async () => {
      if (!data || !window.confirm(t.confirmSave)) return;
      const copy = {
        ...doc,
        id: newId(),
        at: Date.now(),
        title: redact(doc.title),
        rows: doc.rows.map((row) => ({ ...row, text: redact(row.text) })),
      };
      if (await update({ ...data, archives: [copy, ...archives] })) {
        setFiles((old) => old.filter((item) => item !== doc));
        setDoc(copy);
      }
    };
    return (
      <Reader
        doc={doc}
        close={() => setDoc(undefined)}
        preview={preview}
        archive={
          canArchive && (
            <Button size="sm" className="ml-auto" disabled={state.busy} onClick={() => void archive()}>
              <Pin />
              {t.saveRecording}
            </Button>
          )
        }
      />
    );
  }
  const matches = (text: string) => text.toLowerCase().includes(query.toLowerCase());
  const history = records.filter((v) => matches([v.title, harnessMeta(v.harness).label, v.model].join(" ")));
  const recent = [...(snapshot?.active_tasks ?? []), ...(snapshot?.recent_tasks ?? [])].filter(
    (item) => !item.auxiliary_task,
  );
  return (
    <div className="lg-assistant-page">
      <h2>{t.history}</h2>
      <p>{t.readOnly}</p>
      <div className="flex flex-wrap items-center gap-2">
        <select
          className="lg-input max-w-44"
          aria-label={t.from}
          value={source}
          onChange={(e) => setSource(e.target.value)}
        >
          {HARNESS_ORDER.map((id) => (
            <option value={id} key={id}>
              {harnessMeta(id).label}
            </option>
          ))}
        </select>
        <Button disabled={busy} onClick={() => open.current?.click()}>
          <FileUp />
          {t.load}
        </Button>
        <input
          ref={open}
          type="file"
          hidden
          accept=".json,.jsonl,.md,.txt"
          onChange={(e) => {
            const file = e.target.files?.[0];
            if (file) void read(() => readExport(file, source), true);
            e.target.value = "";
          }}
        />
      </div>
      {error && <Note tone="warn">{error}</Note>}
      <input
        className="lg-input"
        placeholder={t.filterHistory}
        aria-label={t.filterHistory}
        type="search"
        value={query}
        onChange={(e) => {
          setQuery(e.target.value);
          setLimit(20);
        }}
      />
      {history.length > 0 && (
        <>
          <h3>
            {t.historySegments} · {history.length}
          </h3>
          {history.slice(0, limit).map((item) => (
            <button className="lg-assistant-choice" key={item.id} onClick={() => setDoc(item)}>
              <HarnessBadge id={item.harness} />
              <span className="min-w-0 flex-1">
                <span className="lg-clip block">{item.title}</span>
                <span className="lg-clip block text-xs text-fg-3">{item.model}</span>
              </span>
              <small>{formatSmartTime(item.at)}</small>
            </button>
          ))}
          {history.length > limit && (
            <Button size="sm" onClick={() => setLimit(limit + 20)}>
              {t.moreHistory}
            </Button>
          )}
        </>
      )}
      {archives.length > 0 && <h3>{t.stored}</h3>}
      {archives
        .filter((v) => matches(v.title + v.harness))
        .map((v) => (
          <div className="flex min-w-0 gap-2" key={v.id}>
            <button className="lg-assistant-choice flex-1" onClick={() => setDoc(v)}>
              <HarnessBadge id={v.harness} />
              <span className="lg-clip">{v.title}</span>
              <small>{formatSmartTime(v.at)}</small>
            </button>
            <Button
              icon
              variant="ghost"
              disabled={state.busy}
              aria-label={t.delete}
              onClick={() => {
                if (data && window.confirm(t.removeRecording))
                  void update({ ...data, archives: archives.filter((item) => item.id !== v.id) });
              }}
            >
              <Trash2 />
            </Button>
          </div>
        ))}
      {files
        .filter((v) => matches(v.title + v.harness))
        .map((v, i) => (
          <div className="flex min-w-0 gap-2" key={i}>
            <button className="lg-assistant-choice flex-1" onClick={() => setDoc(v)}>
              <HarnessBadge id={v.harness} />
              {v.title}
            </button>
            <Button icon variant="ghost" aria-label={t.remove} onClick={() => setFiles(files.filter((f) => f !== v))}>
              <Trash2 />
            </Button>
          </div>
        ))}
      <h3>{t.captures}</h3>
      <Button className="self-start" disabled={busy} onClick={() => void inspect()}>
        <Plus />
        {saved ? t.refresh : t.captures}
      </Button>
      {saved
        ?.filter((v) => matches(v.task_id + v.harness_profile + v.prompt_preview))
        .slice(0, 40)
        .map((v) => (
          <button
            key={v.task_id}
            className="lg-assistant-choice"
            disabled={busy}
            onClick={() => void read(() => captureTranscript(client, v.task_id))}
          >
            <HarnessBadge id={v.harness_profile ?? ""} />
            <span className="lg-clip">{v.prompt_preview || v.task_id}</span>
            <small>{formatSmartTime(v.recorded_at_unix_ms)}</small>
          </button>
        ))}
      {saved?.length === 0 && <p>{t.empty}</p>}
      {titles.length > 0 && (
        <details>
          <summary>Codex · {t.index}</summary>
          {titles.filter(matches).map((title, i) => (
            <p key={i}>{title}</p>
          ))}
        </details>
      )}
      <h3>{t.recent}</h3>
      {recent
        .filter((v) => matches(v.task_id + v.harness_profile + v.prompt_preview))
        .slice(0, 40)
        .map((v) => (
          <button
            key={v.task_id}
            className="lg-assistant-choice"
            disabled={busy}
            onClick={() => void read(() => liveTranscript(client, v))}
          >
            <HarnessBadge id={v.harness_profile ?? ""} />
            <span className="lg-clip">{v.prompt_preview || v.task_id}</span>
            <small>{formatSmartTime(v.started_at_unix_ms)}</small>
          </button>
        ))}
    </div>
  );
}
