import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowDown, ArrowUp, ArrowUpRight, Bookmark, Coins, FileText, Paperclip, Route, ScanSearch, Settings2, Square, X } from "lucide-react";
import { HarnessLogo } from "@/components/Brand";
import { Button, Dot, Note } from "@/components/ui";
import { CopyButton } from "@/components/CopyButton";
import { Markdown } from "@/components/chat/Markdown";
import { useI18n } from "@/lib/i18n";
import { harnessMeta } from "@/lib/harness";
import { formatSmartTime } from "@/lib/format";
import type { AssistantState } from "@/lib/assistant/useAssistant";
import type { Turn } from "@/lib/assistant/workspace";
import { Portrait } from "./Companion";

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
        <HarnessLogo id={turn.harness} size={18} />
        <strong>{harnessMeta(turn.harness).label}</strong>
        <span className="lg-clip">{turn.model}</span>
        {turn.resumed != null && <span>{turn.resumed ? t.resumed : t.fresh}</span>}
        <span className="ml-auto">{formatSmartTime(turn.at)}</span>
      </div>
      {turn.actions.length > 0 && (
        <details className="lg-assistant-actions" open={active || undefined}>
          <summary>{t.nativeTools} · {turn.actions.length}</summary>
          {turn.actions.map(({ tool, status, awaiting }, i) => (
            <div key={i} data-state={awaiting ? "waiting" : status == null ? "called" : status >= 300 ? "failed" : "done"}>
              <code>{tool}</code> ·{" "}
              {awaiting ? (
                <a href="#/routing" className="text-accent">
                  {t.waiting} ↗
                </a>
              ) : status === undefined ? (
                t.invoked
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

function WelcomePortrait({label}: {label: string}) {
  const [hello, setHello] = useState(false);
  useEffect(() => {
    if (!hello) return;
    const timer = window.setTimeout(() => setHello(false), 1200);
    return () => window.clearTimeout(timer);
  }, [hello]);
  return (
    <button className="lg-gate" type="button" aria-label={label} data-hello={hello}
      onClick={() => setHello(true)}>
      <span className="lg-gate-arch" aria-hidden="true" />
      <span className="lg-glints" aria-hidden="true"><i /><i /><i /></span>
      <Portrait pose={hello ? "done" : "wave"} />
    </button>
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
  const { topic, active, draft, change, notes, configured, busy, stage } = state;
  const area = useRef<HTMLTextAreaElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (mini && topic && matchMedia("(pointer: fine)").matches && !document.querySelector('[aria-modal="true"]')) {
      area.current?.focus({ preventScroll: true });
    }
  }, [mini, topic?.id]);
  const follow = useRef(true);
  const [scrolled, setScrolled] = useState(false);
  useLayoutEffect(() => {
    follow.current = true;
    setScrolled(false);
  }, [topic?.id, mini]);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && follow.current) el.scrollTop = el.scrollHeight;
  }, [topic?.id, topic?.turns.length, mini, active, stage]);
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
          setScrolled(!follow.current);
        }}
      >
        <div className="lg-assistant-column">
          {!topic?.turns.length && (
            <div className="lg-assistant-intro">
              <WelcomePortrait label={t.greet} />
              <h2>{t.start}</h2>
              <p>{t.intro}</p>
              <div className="lg-assistant-ideas">
                {[
                  { text: t.diagnose, Icon: ScanSearch },
                  { text: t.suggestRoute, Icon: Route },
                  { text: t.suggestPrice, Icon: Coins },
                ].map(({text, Icon}) => (
                  <button key={text} type="button" onClick={() => {
                    const prompt = [draft.text.trimEnd(), text].filter(Boolean).join("\n");
                    if (prompt.length <= 20_000) change({text: prompt});
                    area.current?.focus();
                  }}>
                    <Icon /><span>{text}</span><ArrowUpRight />
                  </button>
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
          {active && (
            <div className="flex items-center gap-2 py-3 text-xs text-fg-3" role="status">
              <Dot tone="accent" live />
              {!stage ? t.attaching : stage === "ready" ? t.mcp : t.running}
            </div>
          )}
        </div>
      </div>
      {scrolled && !!topic?.turns.length && (
        <button type="button" className="lg-btn lg-assistant-jump" data-size="sm" onClick={() => {
          const el = scroller.current;
          if (el) el.scrollTop = el.scrollHeight;
          follow.current = true;
          setScrolled(false);
        }}><ArrowDown />{m.live.jumpLatest}</button>
      )}
      <div className="lg-assistant-footer">
        {!configured && !state.loading && (
          <button className="lg-assistant-config" onClick={configure}>
            <Settings2 /> {t.blocked} <ArrowUpRight />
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
