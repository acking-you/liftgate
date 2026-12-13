import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArrowDown, ArrowUp, ArrowUpRight, Bookmark, Coins, FileText, ImagePlus, Paperclip, Route, ScanSearch, Settings2, Square, X } from "lucide-react";
import { HarnessLogo } from "@/components/Brand";
import { Button, Dot, Note } from "@/components/ui";
import { CopyButton } from "@/components/CopyButton";
import { Markdown } from "@/components/chat/Markdown";
import { useI18n } from "@/lib/i18n";
import { harnessMeta } from "@/lib/harness";
import { formatSmartTime } from "@/lib/format";
import type { AssistantState } from "@/lib/assistant/useAssistant";
import { evidence, maxAttachment } from "@/lib/assistant/evidence";
import { download, type Turn } from "@/lib/assistant/workspace";
import { useGateway } from "@/hooks/gateway";
import { Modal } from "@/components/ui/dialog";
import { CHAT_IMAGE_ACCEPT, isChatImage, MAX_CHAT_IMAGES, readChatImage } from "@/lib/chat/images";
import { Portrait } from "./Companion";

const fileTypes = CHAT_IMAGE_ACCEPT + ",.txt,.md,.log,.csv,.json,.jsonl";

function SavedImage({ id }: { id: string }) {
  const { client } = useGateway();
  const t = useI18n().m.assistant;
  const [src, setSrc] = useState<string>();
  const [zoom, setZoom] = useState(false);
  const [failed, setFailed] = useState(false);
  const thumb = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const node = thumb.current;
    if (!node || !client.assistant) return;
    const controller = new AbortController();
    const observer = new IntersectionObserver(([entry]) => {
      if (!entry?.isIntersecting) return;
      observer.disconnect();
      void client.assistant?.image(id, controller.signal).then(({ image }) => setSrc(image))
        .catch(() => { if (!controller.signal.aborted) setFailed(true); });
    });
    observer.observe(node);
    return () => { observer.disconnect(); controller.abort(); };
  }, [client, id]);
  return <>
    <button ref={thumb} className="lg-chat-thumb" aria-label={t.uploaded} disabled={!src} onClick={() => setZoom(true)}>
      {src ? <img src={src} alt={t.uploaded} /> : failed ? t.error : "…"}
    </button>
    {zoom && <Modal open onOpenChange={setZoom} title={t.uploaded} className="lg-chat-zoom">
      <img className="lg-chat-zoom-img" src={src} alt={t.uploaded} />
    </Modal>}
  </>;
}

type Tools = { remember: (value: string) => void; issue?: (value: Turn) => void };
function Entry({ turn, remember, issue, active }: Tools & { turn: Turn; active: boolean }) {
  const t = useI18n().m.assistant;
  const reporting = turn.issue || turn.actions.some(({ tool }) => tool.startsWith("issue_"));
  const actions = turn.actions.filter(({ tool }) => !tool.startsWith("issue_"));
  const steps = reporting ? turn.actions.filter(({ tool }, index, all) =>
    Object.hasOwn(t.issueSteps, tool) &&
    (tool !== "issue_duplicates" || all.findIndex((step) => step.tool === tool) === index),
  ) : [];
  return (
    <article className="lg-assistant-turn">
      {turn.user && <div className="lg-assistant-bubble">{turn.user}</div>}
      {!!turn.images?.length && <div className="lg-chat-thumbs mb-4 justify-end">
        {turn.images.map(({ id }) => <SavedImage key={id} id={id} />)}
      </div>}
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
      {!!reporting && (active || steps.length > 0) && (
        <details className="lg-issue-steps">
          <summary aria-live="polite">{t.issueActivity} · {t.issueSteps[steps.at(-1)?.tool ?? ""] ?? t.attaching}</summary>
          <ol>
            {steps.map(({ tool, task_id, status }, i) => (
              <li key={i} data-current={active && i === steps.length - 1}>
                {t.issueSteps[tool]} {task_id && <code>{task_id}</code>} {status && status >= 400 && t.failed}
              </li>
            ))}
          </ol>
        </details>
      )}
      {actions.length > 0 && (
        <details className="lg-assistant-actions" open={(active && !reporting) || undefined}>
          <summary>{t.nativeTools} · {actions.length}</summary>
          {actions.map(({ tool, status, awaiting }, i) => (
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
      {turn.github && <div className="mb-3 flex flex-wrap gap-3 text-sm">
        <a className="text-accent" href={`https://github.com/acking-you/liftgate/issues/${turn.github.issue}`}
          target="_blank" rel="noreferrer">Issue #{turn.github.issue} ↗</a>
        {turn.github.artifact && <a className="text-accent"
          href={`https://github.com/acking-you/liftgate/issues/${turn.github.issue}/artifacts/${turn.github.artifact}`}
          target="_blank" rel="noreferrer">liftgate-diagnostics.md ↗</a>}
        {!active && !turn.github.verified && !turn.github.duplicate && <span>{t.noArtifact}</span>}
      </div>}
      {turn.answer && <Markdown text={turn.answer} />}
      {turn.error && <Note tone="warn">{t.errors[turn.error] ?? t.errors.assistant_harness_failed}</Note>}
      {!active && (!!turn.answer || !!turn.error) && (
        <div className="mt-2 flex flex-wrap items-center gap-1">
          {!!turn.answer && <><CopyButton value={turn.answer} title={t.copy} />
          <Button variant="ghost" size="sm" onClick={() => remember(turn.answer)}>
            <Bookmark />
            {t.note}
          </Button>
          </>}
          {turn.issue === "draft" && turn.answer && (
            <Button variant="ghost" size="sm" onClick={() => download("liftgate-issue.md", turn.answer)}>{t.download}</Button>
          )}
          {issue && !turn.github && !turn.actions.some(({ tool }) => tool === "issue_submit") && (
            <Button variant="ghost" size="sm" onClick={() => issue(turn)} title={t.publishHint}>
              <FileText />
              {t.createIssue}
            </Button>
          )}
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
    const el = scroller.current;
    const content = el?.firstElementChild;
    if (!el || !content) return;
    const observer = new ResizeObserver(() => {
      if (follow.current) el.scrollTop = el.scrollHeight;
    });
    observer.observe(el);
    observer.observe(content);
    return () => observer.disconnect();
  }, [topic?.id, mini]);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && follow.current) el.scrollTop = el.scrollHeight;
  }, [topic?.id, topic?.turns.length, mini, active, stage]);
  const picker = useRef<HTMLInputElement>(null);
  const [reading, setReading] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [zoom, setZoom] = useState<string>();
  const add = async (files: File[]) => {
    if (!files.length || reading || busy) return;
    setReading(true);
    let reason = "assistant_image";
    try {
      const images = draft.images.slice();
      const snippets = draft.evidence.slice();
      for (const file of files) {
        if (isChatImage(file)) {
          reason = "assistant_image";
          if (images.length >= MAX_CHAT_IMAGES || file.size > 32 * 1024 * 1024) throw new Error();
          images.push(await readChatImage(file));
          if (images.reduce((size, image) => size + image.bytes, 0) > 12 * 1024 * 1024) throw new Error();
        } else {
          reason = "assistant_document";
          if (!/\.(txt|md|log|csv|jsonl?)$/i.test(file.name) || snippets.length >= 8 || file.size > maxAttachment * 4)
            throw new Error();
          const text = new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer());
          if (!text.trim() || text.includes("\0") || text.length > maxAttachment) throw new Error();
          snippets.push(evidence(file.name, text));
        }
      }
      change({ images, evidence: snippets });
    } catch {
      state.setError(reason);
    } finally {
      setReading(false);
    }
  };
  const stopping = stage === "stopping";
  const ready = !!(draft.text.trim() || draft.images.length || draft.evidence.length) && configured && !busy && !reading && !stopping && !state.storageError;
  const submit = () => {
    if (!ready) return;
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
              issue={issue && ((item) => {
                follow.current = true;
                issue(item);
              })}
            />
          ))}
          {!active && topic?.turns.at(-1)?.error && configured && (
            <Button size="sm" disabled={busy || !!state.storageError} onClick={() => {
              follow.current = true;
              void state.send({ text: t.continuePrompt, resume: true });
            }}>
              {t.resume}
            </Button>
          )}
          {active && (
            <div className="flex items-center gap-2 py-3 text-xs text-fg-3" role="status">
              <Dot tone="accent" live />
              {stopping ? t.stopping : stage === "starting" ? t.attaching : stage === "ready" ? t.mcp : t.running}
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
        <div className="lg-assistant-input lg-chat-composer" data-dragging={dragging}
          onDragOver={(e) => { if (e.dataTransfer.types.includes("Files")) { e.preventDefault(); setDragging(true); } }}
          onDragLeave={() => setDragging(false)}
          onDrop={(e) => { e.preventDefault(); setDragging(false); void add(Array.from(e.dataTransfer.files)); }}>
          <input ref={picker} type="file" hidden multiple accept={fileTypes} onChange={(e) => {
            void add(Array.from(e.target.files ?? []));
            e.target.value = "";
          }} />
          {!!draft.images.length && <div className="lg-chat-attachments">
            {draft.images.map((image) => <span key={image.id} className="lg-chat-attachment">
              <button type="button" onClick={() => setZoom(image.dataUrl)}><img src={image.dataUrl} alt={image.name} /></button>
              <button className="lg-chat-attachment-x" aria-label={t.remove + " " + image.name} disabled={reading}
                onClick={() => change({ images: draft.images.filter((i) => i.id !== image.id) })}><X /></button>
            </span>)}
          </div>}
          {zoom && <Modal open title={t.uploaded} onOpenChange={() => setZoom(undefined)} className="lg-chat-zoom">
            <img className="lg-chat-zoom-img" src={zoom} alt={t.uploaded} />
          </Modal>}
          <textarea
            className="lg-chat-input"
            disabled={!topic || busy}
            ref={area}
            value={draft.text}
            placeholder={active ? t.steerHint : topic ? t.hint : m.common.loading}
            aria-label={t.hint}
            rows={mini ? 2 : 3}
            maxLength={20000}
            onChange={(e) => change({ text: e.target.value, issue: e.target.value.includes(t.reportPrompt) ? "draft" : undefined })}
            onPaste={(ev) => {
              const files = Array.from(ev.clipboardData.files);
              if (files.length) { ev.preventDefault(); void add(files); }
            }}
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
              {!mini && <span className="max-sm:hidden">{t.page}</span>}
            </Button>
            <Button size="sm" variant="ghost" title={t.imageHint} aria-label={t.image}
              disabled={busy || reading || !topic} onClick={() => picker.current?.click()}>
              <ImagePlus />{!mini && <span className="max-sm:hidden">{t.image}</span>}
            </Button>
            <span className="ml-auto text-xs text-fg-3">{reading ? m.common.loading : ""}</span>
            {active && <button className="lg-chat-send" data-stop="true" aria-label={t.stop} title={t.stop}
              disabled={stopping || busy} onClick={() => void state.stop()}><Square /></button>}
            {active ? (
              <Button variant="primary" size="sm" disabled={!ready} title={t.steerHint} onClick={submit}>{t.steer}</Button>
            ) : (
              <button className="lg-chat-send" aria-label={t.send} disabled={!ready} onClick={submit}><ArrowUp /></button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
