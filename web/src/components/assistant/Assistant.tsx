import { type CSSProperties, Activity, lazy, Suspense, useEffect, useRef, useState } from "react";
import {
  BookOpen,
  History,
  MessagesSquare,
  Download,
  EyeOff,
  FileSearch,
  Maximize2,
  MessageSquarePlus,
  Minimize2,
  Pencil,
  Settings2,
  Trash2,
  X,
} from "lucide-react";
import { LiftgateMark } from "@/components/Brand";
import { Button, HarnessBadge, Loading, Note, SwitchRow } from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import { CopyButton } from "@/components/CopyButton";
import { useGateway } from "@/hooks/gateway";
import type { Route } from "@/hooks/useHashRoute";
import { useI18n } from "@/lib/i18n";
import { useChatModels } from "@/lib/chat/models";
import { harnessMeta } from "@/lib/harness";
import { evidence, maxAttachment, onEvidence, redact, taskEvidence } from "@/lib/assistant/evidence";
import { pageEvidence } from "@/lib/assistant/page";
import { useAssistant, type AssistantState } from "@/lib/assistant/useAssistant";
import { download, newTopic, putTopic } from "@/lib/assistant/workspace";
import type { Evidence } from "@/types/assistant";
import type { ViewProps } from "@/views/types";
import { Companion, CompanionSize, Portrait, useCompanionPreferences, type Anchor, type Pose } from "./Companion";
import { Attachments, Thread } from "./Thread";
import "./assistant.css";

const Sessions = lazy(() => import("./Library").then((module) => ({ default: module.Sessions })));
const MemoryEditor = lazy(() => import("./Library").then((module) => ({ default: module.MemoryEditor })));
const Diagnostics = lazy(() => import("./Diagnostics").then((module) => ({ default: module.Diagnostics })));

/** Keep the open export and unsaved edits while moving between assistant tabs.
 * Do not fetch any of their code or data before the user opens them. */
function Panel({ visible, children }: { visible: boolean; children: React.ReactNode }) {
  const [visited, setVisited] = useState(false);
  useEffect(() => {
    if (visible) setVisited(true);
  }, [visible]);
  if (!visited && !visible) return null;
  return (
    <Activity mode={visible ? "visible" : "hidden"}>
      <Suspense
        fallback={
          <div className="lg-assistant-page">
            <Loading />
          </div>
        }
      >
        {children}
      </Suspense>
    </Activity>
  );
}

type Tab = "dialogue" | "memory" | "history" | "report" | "settings";
const tabs = { history: History, memory: BookOpen, report: FileSearch, settings: Settings2 } as const;
const settings = Object.keys(tabs) as (keyof typeof tabs)[];

function Settings({ state, close, preference }: {
  state: AssistantState;
  close: () => void;
  preference: ReturnType<typeof useCompanionPreferences>;
}) {
  const { client } = useGateway();
  const t = useI18n().m.assistant;
  const { data, harnesses, loading, update, busy } = state;
  const [confirmSwitch, setConfirmSwitch] = useState(false);
  const [selected, select] = useState(data?.harness ?? "");
  const [picked, pick] = useState(data?.model ?? "");
  const models = useChatModels(client, null);
  const ready = harnesses?.filter((h) => h.supported);
  const harness = ready?.some((h) => h.id === selected) ? selected : ready?.[0]?.id;
  const model = models.models?.find((m) => m.id === picked)?.id ?? models.models?.[0]?.id;
  const topic = state.topic;
  const previous = topic?.selection?.harness ?? topic?.turns.at(-1)?.harness;
  const switching = !!previous && !!harness && previous !== harness && !!topic?.turns.length;
  const save = async () => {
    if (!data || !topic || !model || !harness) return;
    const segment = topic.selection?.harness === harness ? topic.selection.segment : crypto.randomUUID();
    const selection = { model, harness, segment };
    if (await update(putTopic({ ...data, nativeAccess: true }, { ...topic, selection }))) close();
  };
  return (
    <div className="lg-assistant-page">
      <h2>{t.settings}</h2>
      <div className="lg-companion-settings">
        <SwitchRow title={t.showCompanion} hint={t.companionHint} checked={!preference.hidden}
          onChange={(shown) => preference.change({ hidden: !shown })} />
        {!preference.hidden && <CompanionSize labels={t.companionSize} preference={preference} />}
      </div>
      <p>{t.configHint}</p>
      <h3>{t.select}</h3>
      {loading ? (
        <p>{t.checking}</p>
      ) : (
        !ready?.length && <Note>{client.demo ? t.demo : harnesses ? t.none : t.local}</Note>
      )}
      <div className="grid grid-cols-2 gap-2">
        {ready?.map((item) => (
          <button
            key={item.id}
            className="lg-assistant-choice"
            disabled={busy}
            aria-pressed={harness === item.id}
            onClick={() => select(item.id)}
          >
            <HarnessBadge id={item.id} />
            {harness === item.id && <span className="ml-auto text-accent">✓</span>}
          </button>
        ))}
      </div>
      {harnesses?.some((h) => !h.supported) && (
        <p>
          {t.detected} ·{" "}
          {harnesses
            .filter((h) => !h.supported)
            .map((h) => harnessMeta(h.id).label)
            .join(", ")}
        </p>
      )}
      {!client.demo && (
        <Button size="sm" disabled={busy || loading} className="self-start" onClick={() => void state.detect()}>
          {t.retry}
        </Button>
      )}
      <label className="flex flex-col gap-2 font-medium">
        {t.model}
        <select
          className="lg-input"
          value={model ?? ""}
          disabled={busy || !models.models?.length}
          onChange={(e) => pick(e.target.value)}
        >
          {models.models?.map((m) => (
            <option key={m.id} value={m.id}>
              {m.name === m.id ? m.name : m.name + " · " + m.id}
            </option>
          ))}
        </select>
      </label>
      {models.error && <Note tone="warn">{models.error}</Note>}
      <Note tone="warn">
        <strong className="block">{t.access}</strong>
        {t.nativeHint}
      </Note>
      <p>{t.stay}</p>
      {!topic?.selection && !!topic?.turns.length && <Note>{t.legacy}</Note>}
      <Button
        variant="primary"
        className="self-start"
        disabled={busy || !model || !harness || !data || loading}
        onClick={() => switching ? setConfirmSwitch(true) : void save()}
      >
        {!data?.nativeAccess ? t.enableNative : switching ? t.switchAction : t.confirmNew}
      </Button>
      {data?.nativeAccess && (
        <Button
          className="self-start"
          disabled={busy}
          onClick={async () => {
            if (await update({ ...data, nativeAccess: false })) close();
          }}
        >
          {t.disableNative}
        </Button>
      )}
      {switching && (
        <Modal
          open={confirmSwitch}
          onOpenChange={setConfirmSwitch}
          title={t.switchTitle}
          description={t.switching(harnessMeta(previous).label, harnessMeta(harness).label)}
        >
          <div className="flex justify-end gap-2 p-4">
            <Button onClick={() => setConfirmSwitch(false)}>{t.cancel}</Button>
            <Button variant="primary" disabled={busy} onClick={() => void save()}>{t.switchAction}</Button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function Topics({ state, show, tab }: { state: AssistantState; show: (tab: Tab) => void; tab: Tab }) {
  const t = useI18n().m.assistant;
  const { data, topic, update, busy } = state;
  if (!data || !topic) return null;
  const remove = async () => {
    if (!window.confirm(t.deleteTopic)) return;
    const topics = data.topics.filter((v) => v.id !== topic.id);
    const next = topics[0] ?? newTopic();
    const saved = await update({
      ...data,
      topics: topics.length ? topics : [next],
      active: next.id,
      memory: data.memory.filter((note) => note.topic !== topic.id),
    });
    if (saved) show("dialogue");
  };
  const rename = () => {
    const title = window.prompt(t.rename, topic.title)?.trim();
    if (title) void update(putTopic(data, { ...topic, title: title.slice(0, 80) }));
  };
  return (
    <aside className="lg-assistant-topics" aria-label={t.chats}>
      <Button
        disabled={busy}
        onClick={async () => {
          if (await update(putTopic(data, newTopic()))) show("dialogue");
        }}
      >
        <MessageSquarePlus />
        {t.newTopic}
      </Button>
      <div className="lg-assistant-topics-list">
        {data.topics.map((item) => (
          <button
            className="lg-assistant-choice"
            key={item.id}
            aria-pressed={item.id === data.active && tab === "dialogue"}
            disabled={busy && item.id !== data.active}
            onClick={async () => {
              if (item.id === data.active || (await update({ ...data, active: item.id }))) show("dialogue");
            }}
          >
            <span className="lg-clip">{item.title || t.newTopic}</span>
            <small>{item.turns.length}</small>
          </button>
        ))}
      </div>
      <div className="lg-topic-actions flex gap-1">
        <Button size="sm" variant="ghost" disabled={busy} aria-label={t.rename} title={t.rename} onClick={rename}>
          <Pencil />
          <span>{t.rename}</span>
        </Button>
        <Button
          size="sm"
          variant="ghost"
          aria-label={t.export}
          title={t.export}
          onClick={() => download("liftgate-topic.json", JSON.stringify(topic, null, 2))}
        >
          <Download />
          <span>{t.export}</span>
        </Button>
        <Button size="sm" variant="ghost" disabled={busy} icon aria-label={t.delete} onClick={() => void remove()}>
          <Trash2 />
        </Button>
      </div>
    </aside>
  );
}

export function Assistant({ view, arg, navigate }: Route & ViewProps) {
  const { m } = useI18n();
  const t = m.assistant;
  const { snapshot, client } = useGateway();
  const full = view === "chat" && arg === "assistant";
  const [mini, setMini] = useState(false);
  const preference = useCompanionPreferences();
  const [offerUndo, setOfferUndo] = useState(false);
  useEffect(() => {
    if (!offerUndo) return;
    const timer = window.setTimeout(() => setOfferUndo(false), 6500);
    return () => window.clearTimeout(timer);
  }, [offerUndo]);
  const anchor = useRef<Anchor | null>(null);
  const [tab, setTab] = useState<Tab>("dialogue");
  const [seed, setSeed] = useState("");
  const [preview, setPreview] = useState<Evidence>();
  const [report, setReport] = useState<string>();
  const [editing, setEditing] = useState<number>();
  const previousPage = useRef<Evidence | null>(null);
  const previous = useRef<Route & { top: number }>({ view: "chat", arg: null, top: 0 });
  const visible = mini || full;
  const state = useAssistant(visible);
  const { data, active, error, storageError, draft, change, configured } = state;
  const [celebrate, setCelebrate] = useState(false);
  const finished = state.stage === "done";
  useEffect(() => {
    if (!finished || visible) {
      setCelebrate(false);
      return;
    }
    setCelebrate(true);
    const timer = window.setTimeout(() => setCelebrate(false), 2200);
    return () => clearTimeout(timer);
  }, [finished]);
  const pose: Pose = preview || report
    ? "review"
    : active
      ? "working"
      : error || storageError || state.topic?.turns.at(-1)?.error
        ? "error"
        : celebrate
          ? "done"
          : "idle";

  useEffect(() => {
    if (full) return;
    previousPage.current = null;
    const update = () => {
      previous.current = { view, arg, top: window.scrollY };
    };
    update();
    window.addEventListener("scroll", update, { passive: true });
    return () => window.removeEventListener("scroll", update);
  }, [view, arg, full]);
  const capturePage = (source: Route, capture: boolean) => {
    const task = [...(snapshot?.active_tasks ?? []), ...(snapshot?.recent_tasks ?? [])].find(
      (v) => v.task_id === source.arg || (v.routing_session && "thread:" + v.routing_session === source.arg),
    );
    const label = m.shell.views[source.view];
    const details = task && snapshot
      ? taskEvidence(task, snapshot.gateway_version)
      : evidence(label, {
          page: source.view,
          selection: source.arg,
          version: snapshot?.gateway_version,
          provider: snapshot?.active_provider,
          optimization: snapshot?.optimization_mode,
        });
    return pageEvidence(source, label, details, capture);
  };
  const show = (next: Tab) => {
    setTab(next);
    if (!full) {
      // Once expanded, the previous view is unmounted. Keep one in-memory
      // snapshot for the paperclip, without adding it to any prompt.
      previousPage.current = capturePage({ view, arg }, true);
      navigate("chat", "assistant");
    }
    setMini(false);
  };
  const close = (small: boolean) => {
    setMini(small);
    if (full) {
      const target = previous.current;
      navigate(target.view, target.arg);
      requestAnimationFrame(() => requestAnimationFrame(() => window.scrollTo({ top: target.top })));
    }
    if (!small)
      requestAnimationFrame(() =>
        document.querySelector<HTMLButtonElement>(".lg-companion")?.focus({ preventScroll: true }),
      );
  };
  useEffect(() => {
    if (!visible) return;
    const key = (ev: KeyboardEvent) => {
      if (
        ev.key === "Escape" &&
        !ev.defaultPrevented &&
        !document.querySelector('[aria-modal="true"], .lg-overlay') &&
        !preview &&
        report === undefined
      ) {
        ev.preventDefault();
        close(full);
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });
  useEffect(
    () =>
      onEvidence(client, (item) => {
        setEditing(undefined);
        setTab("dialogue");
        setPreview(item);
        if (!full) setMini(true);
      }),
    [client, full],
  );
  if (!visible && preference.hidden) {
    if (!offerUndo) return null;
    return (
      <div className="lg-companion-notice" role="status">
        <span>{t.companionHidden}</span>
        <Button size="sm" onClick={() => {
          preference.change({ hidden: false });
          setOfferUndo(false);
        }}>{t.undoHide}</Button>
      </div>
    );
  }
  if (!visible)
    return <Companion label={t.open} pose={pose} size={preference.size} open={(point) => {
      anchor.current = point;
      setMini(true);
    }} />;

  const attachPage = () => {
    setEditing(undefined);
    setPreview(full
      ? previousPage.current ?? capturePage(previous.current, false)
      : capturePage({ view, arg }, true));
  };
  const configure = () => show("settings");
  const dialogue = () => setTab("dialogue");
  const previewItem = (value: Evidence) => {
    setEditing(undefined);
    setPreview(value);
  };
  const edit = (index: number) => {
    setEditing(index);
    setPreview(draft.evidence[index]);
  };
  const prepare = () => {
    change({ text: [draft.text, t.reportPrompt].filter(Boolean).join("\n\n") });
    setTab("dialogue");
  };
  const dismiss = () => {
    setPreview(undefined);
    setEditing(undefined);
  };
  return (
    <section
      className={"lg-assistant " + (full ? "is-full" : "is-mini")}
      data-pose={pose}
      data-companion-size={full || preference.hidden ? undefined : preference.size}
      style={full || !anchor.current ? undefined : anchor.current as CSSProperties}
      role={full ? "region" : "dialog"}
      aria-label={m.chat.assistant}
    >
      <header className="lg-assistant-header">
        {state.topic?.turns.length || (full && tab !== "dialogue") ? <Portrait pose={pose} /> : (
          <span className="lg-assistant-mark"><LiftgateMark size={23} /></span>
        )}
        <div className="mr-auto min-w-0">
          <strong>{m.chat.assistant}</strong>
          <button
            className="lg-clip block max-w-full text-left text-xs text-fg-3 hover:text-accent"
            onClick={configure}
          >
            {state.loading
              ? t.checking
              : configured && data
                ? harnessMeta(data.harness).label + " · " + data.model
                : t.select}
          </button>
        </div>
        {full && (
          <Button
            size="sm"
            className="max-sm:hidden"
            onClick={() => {
              setMini(false);
              navigate("chat");
            }}
          >
            {t.back}
          </Button>
        )}
        <Button
          size="sm"
          variant="ghost"
          icon
          aria-label={full ? t.shrink : t.expand}
          title={full ? t.shrink : t.expand}
          onClick={() => (full ? close(true) : show("dialogue"))}
        >
          {full ? <Minimize2 /> : <Maximize2 />}
        </Button>
        {!full && !preference.hidden && (
          <Button size="sm" variant="ghost" icon aria-label={t.hideCompanion} title={t.hideCompanion}
            onClick={() => {
              preference.change({ hidden: true });
              setOfferUndo(true);
              close(false);
            }}>
            <EyeOff />
          </Button>
        )}
        <Button size="sm" variant="ghost" icon aria-label={t.close} onClick={() => close(false)}>
          <X />
        </Button>
      </header>
      {full && (
        <nav className="lg-assistant-tabs">
          <button aria-pressed={tab === "dialogue"} onClick={dialogue}>
            <MessagesSquare />{t.dialogue}
          </button>
          {settings.map((name) => {
            const Icon = tabs[name];
            return (
              <button key={name} aria-pressed={tab === name} onClick={() => show(name)}>
                <Icon />
                {t[name]}
              </button>
            );
          })}
        </nav>
      )}
      {storageError && (
        <Note tone="err">
          {t.errors[storageError] ?? t.errors.assistant_storage}
          <Button size="sm" onClick={() => void state.restore()}>
            {t.reload}
          </Button>
          {data && (
            <Button size="sm" onClick={() => download("liftgate-assistant.json", JSON.stringify(data))}>
              {t.export}
            </Button>
          )}
        </Note>
      )}
      {error && (
        <Note tone="warn">
          {t.errors[error] ?? t.errors.unavailable}
          <Button size="sm" variant="ghost" onClick={() => state.setError("")}>
            {m.common.close}
          </Button>
        </Note>
      )}
      {client.demo && !full && <p className="lg-assistant-demo">{t.demo}</p>}
      <div className="lg-assistant-body">
        {full && tab === "dialogue" && <Topics state={state} show={show} tab={tab} />}
        {(!full || tab === "dialogue") && (
          <Thread
            state={state}
            edit={edit}
            mini={!full}
            configure={configure}
            attachPage={attachPage}
            remember={(value) => {
              setSeed(redact(value).slice(0, 2000));
              show("memory");
            }}
            issue={(value) => setReport(redact(value))}
          />
        )}
        {full && tab === "settings" && <Settings key={data?.active} state={state} close={dialogue} preference={preference} />}
        {full && (
          <>
            <Panel visible={tab === "history"}>
              <Sessions state={state} preview={previewItem} />
            </Panel>
            <Panel visible={tab === "memory"}>
              <MemoryEditor key={seed} state={state} seed={seed} clear={() => setSeed("")} />
            </Panel>
            <Panel visible={tab === "report"}>
              <Diagnostics preview={previewItem} count={draft.evidence.length} prepare={prepare}>
                <Attachments state={state} edit={edit} />
              </Diagnostics>
            </Panel>
          </>
        )}
      </div>
      {preview && (
        <Modal
          open
          onOpenChange={(open) => {
            if (!open) dismiss();
          }}
          title={t.preview}
          description={t.reviewHint}
        >
          <p className="my-2 text-xs text-fg-3">
            {preview.label} · {data?.model}
          </p>
          {preview.text.length === maxAttachment && <Note tone="warn">{t.trimmed}</Note>}
          <textarea
            aria-label={t.preview}
            className="lg-input min-h-48 w-full"
            value={preview.text}
            maxLength={maxAttachment}
            onChange={(ev) => setPreview({ ...preview, text: ev.target.value })}
          />
          <div className="mt-3 flex justify-end gap-2">
            <Button onClick={dismiss}>{t.cancel}</Button>
            <Button
              variant="primary"
              disabled={!preview.text.trim() || !data || (editing === undefined && draft.evidence.length >= 8)}
              onClick={() => {
                change({
                  evidence:
                    editing === undefined
                      ? [...draft.evidence, preview]
                      : draft.evidence.map((v, i) => (i === editing ? preview : v)),
                });
                dismiss();
                if (tab !== "report") dialogue();
              }}
            >
              {editing === undefined ? t.attach : t.save}
            </Button>
          </div>
        </Modal>
      )}
      {report !== undefined && (
        <Modal
          open
          onOpenChange={(open) => {
            if (!open) setReport(undefined);
          }}
          title={t.exportReport}
          description={t.reviewHint}
        >
          <textarea
            aria-label={t.exportReport}
            className="lg-input mt-3 w-full"
            rows={14}
            value={report}
            onChange={(ev) => setReport(ev.target.value)}
          />
          <p className="mt-2 text-xs text-fg-3">{t.handoffHint}</p>
          <div className="mt-2 flex flex-wrap items-center justify-end gap-2">
            <CopyButton value={report} title={t.copy} />
            <Button onClick={() => download("liftgate-issue.md", report)}>{t.download}</Button>
            <Button
              variant="primary"
              disabled={!report.trim() || state.busy}
              onClick={() => {
                change({ text: [draft.text, t.publishPrompt, report].filter(Boolean).join("\n\n") });
                setReport(undefined);
                dialogue();
              }}
            >
              {t.handoff}
            </Button>
          </div>
        </Modal>
      )}
    </section>
  );
}
