import { useEffect, useRef, useState } from "react";
import {
  ArrowRightLeft,
  Check,
  ChevronDown,
  CircleAlert,
  ExternalLink,
  Plus,
  RefreshCw,
  Search,
  Trash2,
} from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { CopyButton } from "@/components/CopyButton";
import { WebSignInDialog, type SignInDialogTarget } from "@/components/providers/InstanceDialogs";
import { Button, Loading, Note } from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { useResource } from "@/hooks/useResource";
import { useWebAccess } from "@/hooks/webAccess";
import { ApiError, errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { cn } from "@/lib/utils";
import type { AccountBook, ClientChoice, LocalClient, LocalLogin } from "@/types/telemetry";
import type { ViewProps } from "./types";

const clients: Record<LocalClient, string> = {
  codex: "Codex CLI",
  "codex-app": "Codex App",
  agy: "Antigravity CLI",
  "agy-app": "Antigravity App",
  grok: "Grok Build",
  codebuddy: "CodeBuddy Code",
  pi: "Pi",
  omp: "Oh My Pi",
};

const command = (client: LocalClient): string =>
  client === "codex" ? "cx --native" : client === "codex-app" ? "cxa --native" : `native ${client}`;

const LOCAL = "@local";

function choices(book: AccountBook, target: ClientChoice, label: string): LocalLogin[] {
  const saved = book.accounts.filter((a) => a.driver === target.driver);
  if (target.local) saved.unshift({ id: LOCAL, name: label, driver: target.driver, available: true, instances: [] });
  return saved;
}

function accountLabel(book: AccountBook, login: LocalLogin): string {
  const owner = book.clients.find((c) => c.driver === login.driver);
  if (!owner) return login.name;
  const name =
    owner.driver === "codex_app_server" ? "Codex" : owner.driver === "agy_acp" ? "Antigravity" : clients[owner.client];
  return `${name} · ${login.name}`;
}

function logo(row: ClientChoice | LocalLogin, size: number) {
  return <ProviderLogo provider={{ id: row.driver, driver: row.driver }} size={size} />;
}

type Pick = { target: ClientChoice; login: LocalLogin };
type Feedback = { text: string; error?: boolean; opening?: boolean; undo?: Pick; revision?: number };

function QuickPicker({ book, busy, pick }: { book: AccountBook; busy: boolean; pick: (selection: Pick) => void }) {
  const t = useI18n().m.accounts;
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const options = book.clients.flatMap((target) =>
    target.available || target.local
      ? choices(book, target, t.local)
          .filter((login) => {
            const text = [target.client, clients[target.client], login.name, login.id === LOCAL ? LOCAL : ""]
              .join(" ")
              .toLowerCase();
            return login.available && (target.available || login.id === LOCAL) && words.every((part) => text.includes(part));
          })
          .map((login) => ({ target, login }))
      : [],
  );
  const current = Math.min(cursor, Math.max(0, options.length - 1));
  const list = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const frame = requestAnimationFrame(() => search.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, []);
  useEffect(() => {
    list.current?.children[current]?.scrollIntoView({ block: "nearest" });
  }, [current, query]);
  return (
    <div className="mt-4">
      <div className="relative">
        <Search className="absolute top-2.5 left-3 size-4 text-fg-3" aria-hidden="true" />
        <input
          ref={search}
          type="search"
          role="combobox"
          className="lg-input h-9 w-full pl-9"
          aria-label={t.filter}
          aria-expanded="true"
          autoComplete="off"
          aria-controls="lg-account-results"
          aria-activedescendant={options.length ? `lg-account-pick-${current}` : undefined}
          placeholder={t.filter}
          value={query}
          onChange={(ev) => {
            setQuery(ev.target.value);
            setCursor(0);
          }}
          onKeyDown={(ev) => {
            if (!options.length || ev.nativeEvent.isComposing) return;
            if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
              ev.preventDefault();
              setCursor((current + (ev.key === "ArrowDown" ? 1 : -1) + options.length) % options.length);
            } else if (ev.key === "Enter" && !busy && options[current]) {
              ev.preventDefault();
              pick(options[current]);
            }
          }}
        />
      </div>
      <div
        ref={list}
        role="listbox"
        id="lg-account-results"
        aria-label={t.next}
        className="mt-2 max-h-[42vh] overflow-y-auto"
      >
        {options.map(({ target, login }, i) => (
          <button
            key={target.client + login.id}
            id={`lg-account-pick-${i}`}
            role="option"
            aria-selected={current === i}
            type="button"
            disabled={busy}
            tabIndex={-1}
            className={cn(
              "flex w-full items-center gap-2.5 rounded-lg px-3 py-2 text-left text-[13px] hover:bg-hover",
              current === i && "bg-accent-soft",
            )}
            onClick={() => pick({ target, login })}
          >
            {logo(target, 18)}
            <span className="flex-1 text-fg-2">{clients[target.client]}</span>
            <strong className="max-w-[45%] truncate font-medium">{login.name}</strong>
            <span className="size-4 text-accent">
              {login.id === target.selected && (
                <>
                  <span className="sr-only">{t.activeIn}</span>
                  <Check className="size-4" />
                </>
              )}
            </span>
          </button>
        ))}
      </div>
      {!options.length && <p className="my-5 text-center text-sm text-fg-3">{t.empty}</p>}
    </div>
  );
}

/** One row per local executable. API routing stays in the existing provider UI. */
export default function AccountsView({
  page,
  quick,
  setQuick,
  navigate,
}: {
  page: boolean;
  quick: boolean;
  setQuick: (open: boolean) => void;
  navigate: ViewProps["navigate"];
}) {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.accounts;
  const api = useWebAccess() ? undefined : client.accounts;
  const { data: book, status, error, reload, refreshing } = useResource(api?.list ?? null, client);
  const { data: signIns, refreshing: checking, reload: detect } = useResource(
    page && book?.clients.some((c) => c.local) ? api?.localStatus ?? null : null,
    client,
  );
  const [adding, setAdding] = useState<SignInDialogTarget | null>(null);
  const [removing, setRemoving] = useState<LocalLogin | null>(null);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    const refresh = () => {
      reload();
      detect();
    };
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [reload, detect]);
  useEffect(() => {
    if (!feedback) return;
    const timeout = window.setTimeout(() => setFeedback(null), feedback.undo || feedback.error ? 9000 : 5000);
    return () => window.clearTimeout(timeout);
  }, [feedback]);

  async function apply(run: () => Promise<void>, done: Feedback) {
    if (busy) return;
    setBusy(true);
    try {
      await run();
      setFeedback(done);
      if (quick && page) setQuick(false);
    } catch (e) {
      setFeedback({
        text:
          e instanceof ApiError && e.status === 409
            ? t.changed
            : e instanceof ApiError && e.status === 422 && done.opening
              ? t.openFailed
              : errorMessage(e),
        error: true,
      });
    } finally {
      setBusy(false);
      setRemoving(null);
      reload();
    }
  }
  const pick = ({ target, login }: Pick) => {
    if (!api || !book || busy || refreshing) return;
    if (target.selected === login.id) {
      setQuick(false);
      return;
    }
    const previous = choices(book, target, t.local).find((a) => a.id === target.selected && a.available);
    void apply(() => api.select(target.client, login.id, book.revision), {
      text: t.switched(clients[target.client], login.name),
      undo: previous ? { target: { ...target, selected: login.id }, login: previous } : undefined,
      revision: book.revision + 1,
    });
  };
  const add = (target: ClientChoice) => {
    if (!book) return;
    const names = book.accounts.filter((a) => a.driver === target.driver).map((a) => a.name);
    setAdding({
      kind: "new",
      driver: target.driver,
      local: {
        client: target.client,
        label: clients[target.client],
        names,
      },
    });
  };
  const message = !api || status === "unsupported" ? t.localOnly : error;
  const alert = message ? (
    <Note tone={error ? "err" : "neutral"}>{message}</Note>
  ) : !book ? (
    <Loading />
  ) : (
    feedback && (
      <Note tone={feedback.error ? "err" : "ok"} icon={feedback.error ? <CircleAlert /> : <Check />}>
        <div className="flex flex-wrap items-center gap-2" role="status">
          {feedback.text}
          {feedback.undo && feedback.revision === book.revision && (
            <Button
              variant="ghost"
              size="sm"
              disabled={busy || refreshing}
              onClick={() => feedback.undo && pick(feedback.undo)}
            >
              {t.undo}
            </Button>
          )}
        </div>
      </Note>
    )
  );
  return (
    <>
      {page && (
        <div className="mx-auto flex w-full max-w-[1000px] flex-col gap-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex min-w-0 flex-col gap-1">
              <h2 className="m-0 text-[17px] font-semibold tracking-tight">{t.title}</h2>
              <p className="lg-hint m-0">{t.hint}</p>
              {book?.command_prefix && book.command_prefix !== "lg" && (
                <code className="truncate text-xs text-fg-3" title={book.command_prefix}>
                  {book.command_prefix}
                </code>
              )}
            </div>
            {api && (
              <div className="flex items-center gap-2">
                <Button
                  icon
                  variant="ghost"
                  aria-label={t.refresh}
                  title={t.refresh}
                  disabled={refreshing || checking || busy}
                  onClick={() => {
                    reload();
                    detect();
                  }}
                >
                  <RefreshCw className={refreshing || checking ? "animate-spin" : ""} />
                </Button>
                {book && (book.accounts.length > 0 || book.clients.some((c) => c.local)) && (
                  <Button onClick={() => setQuick(true)}>
                    <ArrowRightLeft />
                    {t.quick}
                    <kbd className="ml-1 hidden rounded border border-line px-1 text-[11px] font-normal text-fg-3 sm:inline">
                      {/Mac|iPhone|iPad/.test(navigator.platform) ? "⌘K" : "Ctrl K"}
                    </kbd>
                  </Button>
                )}
              </div>
            )}
          </div>
          {!quick &&
            alert &&
            (feedback && !message && book ? (
              <div className="fixed bottom-6 left-1/2 z-40 w-max max-w-[calc(100%-2rem)] -translate-x-1/2 rounded-xl bg-surface shadow-lg">
                {alert}
              </div>
            ) : (
              alert
            ))}
          {book && api && (
            <>
              <section className="lg-card overflow-hidden" aria-label={t.next}>
                <div className="hidden grid-cols-[1fr_1fr_1fr] items-center gap-6 bg-sunken py-2.5 pr-[32px] pl-5 text-xs font-medium text-fg-3 md:grid">
                  <span>{t.client}</span>
                  <span>{t.next}</span>
                  <span>{t.command}</span>
                </div>
                {book.clients.map((row) => {
                  const logins = choices(book, row, t.local);
                  const status = signIns?.[row.client];
                  const localStatus = checking ? t.checking : status === true ? t.signedIn : status === false ? t.signedOut : t.unknown;
                  const name = clients[row.client];
                  const prefix = book.command_prefix ?? "lg";
                  const args = command(row.client);
                  const launch = `${prefix} ${args}`;
                  const selected = logins.find((a) => a.id === row.selected && a.available);
                  return (
                    <div
                      key={row.client}
                      data-client={row.client}
                      className="grid grid-cols-[minmax(0,1fr)_minmax(0,1fr)] items-center gap-x-3 gap-y-2 border-line py-4 pr-[32px] pl-4 not-first:border-t md:grid-cols-[1fr_1fr_1fr] md:gap-x-6 md:pl-5"
                    >
                      <div className="flex min-w-0 items-center gap-2.5 text-[13px] font-medium text-fg">
                        {logo(row, 23)}
                        {name}
                      </div>
                      {!row.available && !row.local ? (
                        <span className="text-xs text-fg-3">{t.unavailable}</span>
                      ) : (
                        <div className="flex min-w-0 items-center gap-1">
                          {logins.length > 0 && (
                            <select
                              aria-label={t.accountFor(name)}
                              className="lg-input min-w-0 flex-1 text-[13px]"
                              value={row.selected ?? ""}
                              disabled={busy || refreshing}
                              onChange={(ev) => {
                                const login = logins.find((a) => a.id === ev.target.value);
                                if (login) pick({ target: row, login });
                              }}
                            >
                              {!row.selected && (
                                <option disabled value="">
                                  {t.choose}
                                </option>
                              )}
                              {logins.map((a) => (
                                <option value={a.id} key={a.id} disabled={!a.available || (!row.available && a.id !== LOCAL)}>
                                  {a.id === LOCAL ? `${a.name} · ${localStatus}` : a.available ? a.name : `${a.name} · ${t.missing}`}
                                </option>
                              ))}
                            </select>
                          )}
                          <Button
                            onClick={() => add(row)}
                            disabled={busy || !row.available}
                            title={row.available ? t.addFor(name) : t.unavailable}
                            aria-label={t.addFor(name)}
                            variant="ghost"
                            icon={logins.length > 0}
                            className={logins.length ? "" : "text-accent"}
                          >
                            <Plus />
                            {!logins.length && t.add}
                          </Button>
                        </div>
                      )}
                      <div className="col-span-2 flex min-w-0 flex-wrap items-center gap-1.5 md:col-span-1">
                        {selected ? (
                          <>
                            <div className="flex max-w-full items-center gap-1 rounded-lg bg-sunken pr-0.5 pl-2.5">
                              <code className="lg-num truncate text-[12.5px] text-fg-2" title={launch}>
                                {prefix === "lg" ? launch : `lg … ${args}`}
                              </code>
                              <CopyButton value={launch} title={`${m.common.copy} ${launch}`} />
                            </div>
                            {row.can_launch && (
                              <Button
                                variant="ghost"
                                size="sm"
                                className="text-accent"
                                disabled={busy || refreshing}
                                aria-label={t.openFor(name, selected.name)}
                                onClick={() =>
                                  void apply(() => api.launch(row.client, selected.id, book.revision), {
                                    text: t.opened(name, selected.name),
                                    opening: true,
                                  })
                                }
                              >
                                <ExternalLink />
                                {t.open}
                              </Button>
                            )}
                          </>
                        ) : (
                          <span aria-hidden="true" className="hidden text-fg-4 md:inline">
                            —
                          </span>
                        )}
                      </div>
                    </div>
                  );
                })}
              </section>
              <p className="lg-hint m-0 pr-14 md:pr-0">{t.independent}</p>
              {book.accounts.length > 0 && (
                <details className="lg-card group">
                  <summary className="flex cursor-pointer list-none items-center gap-2 px-4 py-3 text-[13px] font-medium">
                    <ChevronDown className="size-4 text-fg-3 transition-transform group-open:rotate-180" />
                    {t.manage(book.accounts.length)}
                  </summary>
                  {book.accounts.map((a) => {
                    const uses = book.clients.filter((c) => c.selected === a.id).map((c) => clients[c.client]);
                    const label = accountLabel(book, a);
                    return (
                      <div key={a.id} className="flex items-center gap-3 border-t border-line py-2.5 pr-[32px] pl-4 text-[13px]">
                        {logo(a, 20)}
                        <div className="min-w-0 flex-1">
                          <div className="truncate font-medium">{label}</div>
                          {!a.available && <span className="text-xs text-err-fg">{t.missing}</span>}
                          {uses.length > 0 && (
                            <div className="text-xs text-fg-3">
                              {t.activeIn} · {uses.join(" / ")}
                            </div>
                          )}
                          {a.instances.length > 0 && (
                            <div className="text-xs break-all text-fg-3">
                              {t.linkedInstances} · {a.instances.join(", ")}
                            </div>
                          )}
                        </div>
                        <Button
                          variant="ghost"
                          size="sm"
                          aria-label={`${t.forget} · ${label}`}
                          onClick={() => setRemoving(a)}
                        >
                          <Trash2 />
                          {t.forget}
                        </Button>
                      </div>
                    );
                  })}
                </details>
              )}
              <div className="flex flex-wrap items-center gap-2 pr-20 pb-4 text-xs text-fg-3">
                {t.bot}
                <button
                  type="button"
                  className="cursor-pointer text-accent hover:underline"
                  onClick={() => navigate("providers")}
                >
                  {t.providers} →
                </button>
              </div>
              <WebSignInDialog
                target={adding}
                onClose={() => setAdding(null)}
                onCompleted={(name) => {
                  setAdding(null);
                  setFeedback({ text: t.saved(name) });
                  reload();
                }}
              />
              <Modal
                open={removing !== null}
                onOpenChange={(open) => !open && setRemoving(null)}
                title={t.forgetTitle(removing ? accountLabel(book, removing) : "")}
                description={t.forgetBody}
              >
                {removing && (
                  <div className="mt-5 flex justify-end gap-2">
                    <Button variant="ghost" onClick={() => setRemoving(null)}>
                      {m.providers.editor.cancel}
                    </Button>
                    <Button
                      variant="danger"
                      disabled={busy}
                      onClick={() => {
                        void apply(() => api.forget(removing.id, book.revision), { text: t.removed(removing.name) });
                      }}
                    >
                      {t.forget}
                    </Button>
                  </div>
                )}
              </Modal>
            </>
          )}
        </div>
      )}
      <Modal open={quick} title={t.quick} onOpenChange={setQuick} className="max-w-[500px]">
        {book && <QuickPicker book={book} busy={busy || refreshing} pick={pick} />}
        {alert && <div className="mt-3">{alert}</div>}
        <div className="mt-4 flex items-center justify-between gap-3">
          <Button
            size="sm"
            variant="ghost"
            onClick={() => {
              setQuick(false);
              navigate("accounts");
            }}
          >
            {m.shell.views.accounts} →
          </Button>
          <Button size="sm" onClick={() => setQuick(false)}>
            {m.providers.addInstance.done}
          </Button>
        </div>
      </Modal>
    </>
  );
}
