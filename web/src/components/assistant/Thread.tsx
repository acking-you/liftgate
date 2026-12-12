import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowUp, Bookmark, FileText, Paperclip, Square, X } from "lucide-react";
import { Button, Dot, Note, Pill } from "@/components/ui";
import { CopyButton } from "@/components/CopyButton";
import { Markdown } from "@/components/chat/Markdown";
import { useI18n } from "@/lib/i18n";
import { harnessMeta } from "@/lib/harness";
import { formatSmartTime } from "@/lib/format";
import type { AssistantState } from "@/lib/assistant/useAssistant";
import type { Proposal } from "@/types/assistant";
import type { Turn } from "@/lib/assistant/workspace";
import { Portrait } from "./Companion";

const fields = (value: unknown) =>
  typeof value === "object" && value !== null ? (value as Record<string, unknown>) : {};

/** Use the server's review snapshot, never a possibly stale local price catalog. */
function PriceChange({ review }: { review: Proposal }) {
  const { m } = useI18n();
  const args = fields(review.args);
  const entry = fields(fields(review.before).entry);
  const before = fields(entry.custom_price ?? entry.default_price);
  const next = fields(args.price ?? entry.default_price);
  const { input, cached, write, output } = m.usage.pcol;
  const labels = { input, cached_input: cached, cache_write: write, output };
  const show = (v: unknown) => (typeof v === "number" ? "$" + v : "—");
  return (
    <table className="mb-2 w-full table-fixed text-right text-xs">
      <caption className="pb-2 text-left font-medium">
        {String(args.key ?? "")} · {args.price == null ? m.usage.editor.restore : m.usage.custom}
      </caption>
      <thead className="text-fg-3">
        <tr>
          <th className="text-left">{m.usage.pricing}</th>
          <th>{m.assistant.before}</th>
          <th>{m.assistant.nextValue}</th>
        </tr>
      </thead>
      <tbody>
        {Object.entries(labels).map(([key, label]) => (
          <tr key={key}>
            <th className="py-1.5 text-left font-normal text-fg-2">{label}</th>
            <td className="lg-num">{show(before[key])}</td>
            <td className={before[key] === next[key] ? "lg-num" : "lg-num font-medium text-accent"}>
              {show(next[key])}
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

function Review({ state }: { state: AssistantState }) {
  const t = useI18n().m.assistant;
  const { review, pending, decide } = state;
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(timer);
  }, []);
  if (!review) return null;
  const remaining = Math.max(0, Math.ceil((review.expires - now) / 1000));
  const hint =
    review.tool === "pricing_set"
      ? t.pricing
      : review.effect === "commit"
        ? t.commit
        : review.effect === "draft"
          ? t.draftOnly
          : t.immediate;
  return (
    <div className="lg-assistant-review">
      <div className="flex flex-wrap items-center gap-2">
        <Pill tone="warn">{t.review}</Pill>
        <code>{review.tool}</code>
        <span className="ml-auto text-xs">{remaining ? remaining + "s" : t.expired}</span>
      </div>
      <p>{hint}</p>
      {review.tool === "pricing_set" && <PriceChange review={review} />}
      <details className="mb-3" open={review.tool !== "pricing_set"}>
        <summary className="mb-2 text-xs text-fg-3">{t.raw}</summary>
        {review.before != null && (
          <>
            <strong>{t.before}</strong>
            <pre>{JSON.stringify(review.before, null, 2)}</pre>
          </>
        )}
        <strong>{t.args}</strong>
        <pre>{JSON.stringify(review.args, null, 2)}</pre>
      </details>
      <div className="flex flex-wrap justify-end gap-2">
        <Button disabled={!remaining || pending} onClick={() => void decide(false)}>
          {t.reject}
        </Button>
        <Button variant="primary" disabled={!remaining || pending} onClick={() => void decide(true)}>
          {pending ? t.pending : t.approve}
        </Button>
      </div>
    </div>
  );
}

type Tools = { remember: (value: string) => void; issue: (value: string) => void };
function Entry({ turn, remember, issue, active }: Tools & { turn: Turn; active: boolean }) {
  const t = useI18n().m.assistant;
  return (
    <article className="lg-assistant-turn">
      <div className="lg-assistant-bubble">{turn.user}</div>
      {!!turn.evidence.length && (
        <details className="mb-3 text-xs text-fg-3">
          <summary>
            {t.attached} · {turn.evidence.length}
          </summary>
          {turn.evidence.map((item, i) => (
            <pre key={i}>
              {item.label}
              {"\n"}
              {item.text}
            </pre>
          ))}
        </details>
      )}
      <div className="mb-2 flex flex-wrap items-center gap-2 text-xs text-fg-3">
        <span className="size-2 rounded-full" style={{ background: harnessMeta(turn.harness).color }} />
        <strong>{harnessMeta(turn.harness).label}</strong>
        <span className="lg-clip">{turn.model}</span>
        <span className="ml-auto">{formatSmartTime(turn.at)}</span>
      </div>
      {turn.actions.length > 0 && (
        <details className="mb-2 text-xs text-fg-3" open={active || undefined}>
          <summary>MCP · {turn.actions.length}</summary>
          {turn.actions.map(({ tool, status, awaiting }, i) => (
            <div key={i} className="py-1">
              <code>{tool}</code> ·{" "}
              {awaiting ? (
                <a href="#/routing" className="text-accent">
                  {t.waiting} ↗
                </a>
              ) : status === undefined ? (
                t.read
              ) : status === 403 ? (
                t.rejected
              ) : status === 412 ? (
                t.changedElsewhere
              ) : status < 300 ? (
                t.changed
              ) : (
                status + " · " + t.check
              )}
            </div>
          ))}
        </details>
      )}
      {turn.answer && <Markdown text={turn.answer} />}
      {turn.error && <Note tone="warn">{t.errors[turn.error] ?? t.errors.assistant_harness_failed}</Note>}
      {!active && !!turn.answer && (
        <div className="mt-2 flex flex-wrap items-center gap-1">
          <CopyButton value={turn.answer} title={t.copy} />
          <Button variant="ghost" size="sm" onClick={() => remember(turn.answer)}>
            <Bookmark />
            {t.note}
          </Button>
          <Button variant="ghost" size="sm" onClick={() => issue(turn.answer)}>
            <FileText />
            {t.exportReport}
          </Button>
        </div>
      )}
    </article>
  );
}

export function Attachments({ state, edit }: { state: AssistantState; edit: (index: number) => void }) {
  const t = useI18n().m.assistant;
  const { draft, change } = state;
  if (!draft.evidence.length) return null;
  return (
    <div className="mb-1 flex max-h-20 flex-wrap gap-1 overflow-auto" aria-label={t.attached}>
      {draft.evidence.map((item, i) => (
        <span key={i} className="lg-tag flex max-w-full items-center gap-1">
          <button className="lg-clip text-accent" title={t.preview} onClick={() => edit(i)}>
            {item.label}
          </button>
          <button
            className="shrink-0 p-1"
            aria-label={t.remove + " " + item.label}
            onClick={() => change({ evidence: draft.evidence.filter((_, k) => k !== i) })}
          >
            <X className="size-3" />
          </button>
        </span>
      ))}
    </div>
  );
}

type Props = Tools & {
  edit: (index: number) => void;
  state: AssistantState;
  configure: () => void;
  attachPage: () => void;
  mini: boolean;
};

export function Thread({ state, configure, remember, issue, attachPage, mini, edit }: Props) {
  const { m } = useI18n();
  const t = m.assistant;
  const { topic, active, draft, change, notes, configured, busy, review, outcome, stage } = state;
  const area = useRef<HTMLTextAreaElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (mini && topic && matchMedia("(pointer: fine)").matches && !document.querySelector('[aria-modal="true"]')) {
      area.current?.focus({ preventScroll: true });
    }
  }, [mini, topic?.id]);
  const follow = useRef(true);
  useLayoutEffect(() => {
    follow.current = true;
  }, [topic?.id, mini, active?.id]);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && (follow.current || review)) el.scrollTop = el.scrollHeight;
  }, [topic?.id, topic?.turns.length, mini, active, stage, review, outcome]);
  const submit = () => {
    follow.current = true;
    void state.send();
  };
  const selected = notes.filter((n) => !draft.omit.includes(n.id));
  return (
    <div className="lg-assistant-thread">
      <div
        className="lg-assistant-scroll"
        ref={scroller}
        onScroll={(e) => {
          const el = e.currentTarget;
          follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
        }}
      >
        <div className="lg-assistant-column">
          {!topic?.turns.length && (
            <div className="lg-assistant-intro">
              <Portrait pose="idle" />
              <h2>{t.start}</h2>
              <p>{t.intro}</p>
              <div className="flex flex-wrap justify-center gap-2">
                {[t.suggestRoute, t.suggestPrice].map((text) => (
                  <Button
                    key={text}
                    size="sm"
                    onClick={() => {
                      change({ text });
                      area.current?.focus();
                    }}
                  >
                    {text}
                  </Button>
                ))}
              </div>
            </div>
          )}
          {topic?.turns.map((turn) => (
            <Entry
              key={turn.id}
              turn={active?.id === turn.id ? active : turn}
              active={active?.id === turn.id}
              remember={remember}
              issue={issue}
            />
          ))}
          {outcome && outcome.after != null && (
            <details className="my-2 text-xs text-fg-3">
              <summary>
                {t.after} · {outcome.tool}
              </summary>
              <pre>{JSON.stringify(outcome.after, null, 2)}</pre>
            </details>
          )}
          {active && !review && (
            <div className="flex items-center gap-2 py-3 text-xs text-fg-3" role="status">
              <Dot tone="accent" live />
              {!stage ? t.attaching : stage === "ready" ? t.mcp : t.running}
            </div>
          )}
          {review && <Review key={review.id} state={state} />}
        </div>
      </div>
      <div className="lg-assistant-footer">
        {!configured && !state.loading && (
          <button className="mb-2 text-left text-xs text-accent" onClick={configure}>
            {t.blocked} ↗
          </button>
        )}
        <Attachments state={state} edit={edit} />
        {notes.length > 0 && (
          <details className="mb-2 text-xs text-fg-3">
            <summary>
              {t.notes} · {selected.length} / {notes.length}
            </summary>
            <div className="max-h-32 overflow-auto py-1">
              {notes.map((note) => (
                <label key={note.id} className="flex items-start gap-2 py-1">
                  <input
                    type="checkbox"
                    checked={!draft.omit.includes(note.id)}
                    onChange={(e) =>
                      change({
                        omit: e.target.checked ? draft.omit.filter((id) => id !== note.id) : [...draft.omit, note.id],
                      })
                    }
                  />
                  <span>{note.text}</span>
                </label>
              ))}
            </div>
          </details>
        )}
        <div className="lg-assistant-input lg-chat-composer">
          <textarea
            className="lg-chat-input"
            disabled={!topic}
            ref={area}
            value={draft.text}
            placeholder={topic ? t.hint : m.common.loading}
            aria-label={t.hint}
            rows={mini ? 2 : 3}
            maxLength={20000}
            onChange={(e) => change({ text: e.target.value })}
            onKeyDown={(ev) => {
              if (ev.key === "Enter" && !ev.shiftKey && !ev.nativeEvent.isComposing && ev.nativeEvent.keyCode !== 229) {
                ev.preventDefault();
                if (!busy && configured) submit();
              }
            }}
          />
          <div className="flex items-center gap-2">
            <Button size="sm" variant="ghost" title={t.page} aria-label={t.page} onClick={attachPage}>
              <Paperclip />
              <span>{t.page}</span>
            </Button>
            <button
              className="lg-chat-send ml-auto"
              data-stop={!!active}
              aria-label={active ? t.stop : t.send}
              disabled={!active && (!configured || !draft.text.trim() || busy || !!state.storageError)}
              onClick={active ? state.stop : submit}
            >
              {active ? <Square /> : <ArrowUp />}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
