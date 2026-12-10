import type * as React from "react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { ChevronRight, CircleAlert, KeyRound, Play, Plus, Trash2, Waypoints } from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import { Button, Card, Dot, EmptyState, Field, Loading, Note, Select, Unsupported } from "@/components/ui";
import { Modal, Sheet } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import { errorMessage, isUnsupported } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { sortProviders } from "@/lib/provider";
import { cn } from "@/lib/utils";
import type {
  InstanceProxy,
  ProviderTelemetrySummary,
  ProxyOverview,
  ProxyTestResult,
  ProxyView,
} from "@/types/telemetry";

/**
 * The saved proxy an instance's requests go through, as the gateway resolves it: `null` when
 * direct, `undefined` when it uses a URL of its own or the proxy the gateway was started with.
 */
export function routeOf(p: ProviderTelemetrySummary, overview: ProxyOverview): string | null | undefined {
  if (p.force_direct_proxy) return null;
  if (p.proxy_id && overview.proxies.some((x) => x.id === p.proxy_id)) return p.proxy_id;
  if (p.configured_proxy || overview.startup_proxy) return undefined;
  return overview.default_proxy_id;
}

function choiceOf(p: ProviderTelemetrySummary): string {
  if (p.force_direct_proxy) return "direct";
  if (p.proxy_id) return `saved:${p.proxy_id}`;
  return p.configured_proxy ? "url" : "default";
}

/** A proxy address without its user and password: where a masked password may still go. */
function endpointOf(url: string): string {
  return url.replace(/^(\w+:\/\/)?[^@/]*@/, "$1");
}

function instanceProxy(choice: string): InstanceProxy | null {
  if (choice === "default" || choice === "direct") return { mode: choice };
  if (choice.startsWith("saved:")) return { mode: "saved", proxy_id: choice.slice("saved:".length) };
  return null;
}

type Probe =
  | { state: "running" }
  | { state: "done"; result: ProxyTestResult }
  | { state: "failed"; message: string };

interface Draft {
  /** `null` for a new proxy. */
  id: string | null;
  name: string;
  url: string;
  /** The masked address it was opened with, when that holds a password. */
  masked: string | null;
}

function ProbeLabel({ probe }: { probe: Probe | undefined }): React.JSX.Element | null {
  const { m } = useI18n();
  if (!probe) return null;
  if (probe.state === "running") return <Dot live />;
  const failed =
    probe.state === "failed" ? probe.message : probe.result.ok ? null : m.proxies.result[probe.result.error ?? "unreachable"];
  return (
    <span className={cn("flex shrink-0 items-center gap-1.5 text-[12px]", failed ? "text-err" : "text-fg-3")}>
      <Dot tone={failed ? "err" : "ok"} />
      {failed ?? (probe.state === "done" && <span className="lg-num">{probe.result.latency_ms} ms</span>)}
    </span>
  );
}

function Users({ providers }: { providers: ProviderTelemetrySummary[] }): React.JSX.Element | null {
  if (providers.length === 0) return null;
  return (
    <span className="flex shrink-0 items-center" title={providers.map((p) => p.id).join(", ")}>
      {providers.slice(0, 4).map((p, i) => (
        <span key={p.id} className={cn("flex rounded-md ring-2 ring-surface", i > 0 && "-ml-1.5")}>
          <ProviderLogo provider={p} size={18} />
        </span>
      ))}
      {providers.length > 4 && <span className="lg-num ml-1 text-[11.5px] text-fg-3">+{providers.length - 4}</span>}
    </span>
  );
}

/** One way out: picking its radio makes it the default; the rest opens it. */
function RouteRow({
  name,
  url,
  locked = false,
  checked,
  pickLabel,
  users,
  probe,
  onPick,
  onOpen,
}: {
  name: string;
  url?: string;
  locked?: boolean;
  checked: boolean;
  pickLabel: string;
  users: ProviderTelemetrySummary[];
  probe?: Probe;
  onPick: () => void;
  onOpen?: () => void;
}): React.JSX.Element {
  const body = (
    <>
      <span className="min-w-0 flex-1">
        <span className="flex items-center gap-1.5 font-medium text-fg">
          <span className="truncate">{name}</span>
          {locked && <KeyRound className="size-3 shrink-0 text-fg-4" aria-hidden="true" />}
        </span>
        {url && <span className="lg-num block truncate text-[12px] text-fg-3">{url}</span>}
      </span>
      <Users providers={users} />
      <ProbeLabel probe={probe} />
    </>
  );
  return (
    <li className="flex min-w-0 items-center gap-3 px-4 py-2.5 hover:bg-hover">
      <input
        type="radio"
        name="lg-default-proxy"
        className="size-4 shrink-0 cursor-pointer accent-accent-solid"
        checked={checked}
        onChange={onPick}
        aria-label={pickLabel}
      />
      {onOpen ? (
        <button type="button" className="flex min-w-0 flex-1 items-center gap-3 text-left" onClick={onOpen}>
          {body}
          <ChevronRight className="size-4 shrink-0 text-fg-4" aria-hidden="true" />
        </button>
      ) : (
        <span className="flex min-w-0 flex-1 items-center gap-3">{body}</span>
      )}
    </li>
  );
}

export function ProxiesView(): React.JSX.Element {
  const { client, snapshot, refresh } = useGateway();
  const { m } = useI18n();
  const t = m.proxies;
  const [overview, setOverview] = useState<ProxyOverview | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [probes, setProbes] = useState<Record<string, Probe>>({});
  const [draft, setDraft] = useState<Draft | null>(null);
  const [removing, setRemoving] = useState<ProxyView | null>(null);

  const providers = useMemo(() => sortProviders(snapshot?.providers ?? []), [snapshot?.providers]);
  // Where each instance's requests go: when that changes, proxies changed, here or elsewhere
  // (`lg proxy`, another tab), and the list is read again.
  const routes = providers.map((p) => `${p.id}=${p.effective_proxy ?? ""}`).join(" ");

  useEffect(() => {
    let live = true;
    client
      .proxies()
      .then((next) => live && setOverview(next))
      .catch((e: unknown) => {
        if (!live) return;
        if (isUnsupported(e)) setUnsupported(true);
        else setError(errorMessage(e));
      });
    return () => {
      live = false;
    };
  }, [client, routes]);

  /** Runs a change; the gateway answers with the proxies as they are now. */
  const apply = useCallback(
    async (change: () => Promise<ProxyOverview>): Promise<boolean> => {
      setBusy(true);
      setError(null);
      try {
        setOverview(await change());
        // Each instance's proxy lives in the snapshot.
        void refresh();
        return true;
      } catch (e) {
        setError(errorMessage(e));
        return false;
      } finally {
        setBusy(false);
      }
    },
    [refresh],
  );

  const test = useCallback(
    async (key: string, target: { proxy_id?: string; url?: string }): Promise<void> => {
      setProbes((all) => ({ ...all, [key]: { state: "running" } }));
      const probe: Probe = await client.testProxy(target).then(
        (result) => ({ state: "done", result }),
        (e: unknown) => ({ state: "failed", message: errorMessage(e) }),
      );
      setProbes((all) => ({ ...all, [key]: probe }));
    },
    [client],
  );

  if (unsupported) return <Unsupported feature={m.shell.views.proxies} endpoint="GET /api/proxies" />;
  if (!overview) {
    return error ? <Note tone="err" icon={<CircleAlert />}>{error}</Note> : <Loading />;
  }

  const users = (route: string | null) => providers.filter((p) => routeOf(p, overview) === route);
  const defaultProxy = overview.proxies.find((px) => px.is_default);
  const defaultName = overview.startup_proxy ?? defaultProxy?.name ?? null;
  // The host's system proxy, offered until it is saved.
  const system = overview.proxies.some((px) => px.url === overview.system_proxy) ? null : overview.system_proxy;
  const followsSaved = !overview.startup_proxy;
  // A sheet's own test, apart from the list's: a result never shows in another proxy's sheet.
  const sheetKey = (d: Draft) => `sheet:${d.id ?? ""}`;
  const openSheet = (next: Draft): void => {
    setProbes((all) => {
      const rest = { ...all };
      delete rest[sheetKey(next)];
      return rest;
    });
    setDraft(next);
  };
  const close = () => {
    setDraft(null);
    setError(null);
  };
  const save = async (): Promise<void> => {
    if (!draft) return;
    const body = { name: draft.name.trim(), url: draft.url.trim() };
    const id = draft.id;
    if (await apply(() => (id ? client.updateProxy(id, body) : client.createProxy(body)))) close();
  };
  const errorNote = error && <Note tone="err" icon={<CircleAlert />}>{error}</Note>;

  return (
    <div className="flex flex-col gap-4">
      {!draft && !removing && errorNote}
      <Card
        title={t.defaultTitle}
        flush
        actions={
          <>
            {overview.proxies.length > 0 && (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => overview.proxies.forEach((px) => void test(px.id, { proxy_id: px.id }))}
              >
                <Play />
                {t.testAll}
              </Button>
            )}
            <Button size="sm" onClick={() => openSheet({ id: null, name: "", url: "", masked: null })}>
              <Plus />
              {t.add}
            </Button>
          </>
        }
      >
        {overview.startup_proxy && (
          <p className="m-0 border-b border-line px-4 py-2 text-[12.5px] text-fg-3">
            {t.startup(overview.startup_proxy)}
          </p>
        )}
        {overview.proxies.length === 0 ? (
          <EmptyState
            icon={<Waypoints />}
            title={t.empty}
            action={
              system && (
                <Button disabled={busy} onClick={() => void apply(() => client.createProxy({ name: "", url: system }))}>
                  {t.useSystem(system)}
                </Button>
              )
            }
          />
        ) : (
          <ul className="m-0 list-none divide-y divide-line p-0">
            <RouteRow
              name={t.direct}
              checked={followsSaved && !overview.default_proxy_id}
              pickLabel={t.makeDefault(t.direct)}
              users={users(null)}
              onPick={() => void apply(() => client.setDefaultProxy(null))}
            />
            {overview.proxies.map((px) => (
              <RouteRow
                key={px.id}
                name={px.name}
                url={px.url}
                locked={px.has_credentials}
                checked={followsSaved && px.is_default}
                pickLabel={t.makeDefault(px.name)}
                users={users(px.id)}
                probe={probes[px.id]}
                onPick={() => void apply(() => client.setDefaultProxy(px.id))}
                onOpen={() =>
                  openSheet({ id: px.id, name: px.name, url: px.url, masked: px.has_credentials ? px.url : null })
                }
              />
            ))}
          </ul>
        )}
      </Card>

      {providers.length > 0 && (
        <Card title={t.instances} flush>
          <ul className="m-0 list-none divide-y divide-line p-0">
            {providers.map((p) => (
              <li key={p.id} className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-2 px-4 py-2">
                <ProviderLogo provider={p} size={20} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-fg">{p.display_name || p.id}</span>
                  <span className="lg-num block truncate text-[12px] text-fg-3">{p.id}</span>
                </span>
                <Select
                  ariaLabel={`${t.instances} · ${p.id}`}
                  className="w-full sm:w-56 sm:shrink-0"
                  value={choiceOf(p)}
                  onChange={(choice) => {
                    const next = instanceProxy(choice);
                    if (next) void apply(() => client.setInstanceProxy(p.id, next));
                  }}
                  options={[
                    { value: "default", label: t.followDefault(defaultName) },
                    { value: "direct", label: t.direct },
                    ...overview.proxies.map((px) => ({ value: `saved:${px.id}`, label: px.name })),
                    ...(p.proxy_id && !overview.proxies.some((px) => px.id === p.proxy_id)
                      ? [{ value: `saved:${p.proxy_id}`, label: p.proxy_id }]
                      : []),
                    ...(p.configured_proxy ? [{ value: "url", label: t.ownUrl(p.configured_proxy) }] : []),
                  ]}
                />
              </li>
            ))}
          </ul>
        </Card>
      )}

      <Sheet
        open={draft !== null}
        onOpenChange={(open) => !open && close()}
        title={draft?.id ? draft.name || draft.id : t.sheet.newTitle}
        description={draft?.id ? <code className="lg-num">{draft.id}</code> : undefined}
      >
        {draft && (
          <form
            className="flex flex-col gap-4"
            onSubmit={(e) => {
              e.preventDefault();
              void save();
            }}
          >
            <Field label={t.sheet.name} htmlFor="lg-proxy-name">
              <input
                id="lg-proxy-name"
                className="lg-input w-full"
                value={draft.name}
                placeholder="Clash"
                onChange={(e) => setDraft({ ...draft, name: e.target.value })}
              />
            </Field>
            <Field
              label={t.sheet.address}
              htmlFor="lg-proxy-url"
              hint={
                draft.masked !== null && draft.url.includes("***@")
                  ? endpointOf(draft.url) === endpointOf(draft.masked)
                    ? t.sheet.keepsPassword
                    : t.sheet.retypePassword
                  : undefined
              }
            >
              <input
                id="lg-proxy-url"
                className="lg-input lg-num w-full"
                value={draft.url}
                placeholder="127.0.0.1:7890"
                autoComplete="off"
                spellCheck={false}
                onChange={(e) => setDraft({ ...draft, url: e.target.value })}
              />
            </Field>
            {!draft.id && system && draft.url !== system && (
              <button type="button" className="lg-chip self-start" onClick={() => setDraft({ ...draft, url: system })}>
                {t.useSystem(system)}
              </button>
            )}
            <div className="flex items-center gap-3">
              <Button
                size="sm"
                disabled={!draft.url.trim() || probes[sheetKey(draft)]?.state === "running"}
                onClick={() =>
                  void test(sheetKey(draft), draft.id ? { proxy_id: draft.id, url: draft.url } : { url: draft.url })
                }
              >
                <Play />
                {t.sheet.test}
              </Button>
              <ProbeLabel probe={probes[sheetKey(draft)]} />
            </div>
            {draft.id && users(draft.id).length > 0 && (
              <div>
                <span className="lg-label">{t.sheet.usedBy}</span>
                <div className="flex flex-wrap gap-1.5">
                  {users(draft.id).map((p) => (
                    <span key={p.id} className="lg-chip">
                      <ProviderLogo provider={p} size={14} />
                      {p.id}
                    </span>
                  ))}
                </div>
              </div>
            )}
            {errorNote}
            <div className="flex items-center gap-2 border-t border-line pt-4">
              {draft.id && (
                <Button
                  variant="danger"
                  onClick={() => setRemoving(overview.proxies.find((px) => px.id === draft.id) ?? null)}
                >
                  <Trash2 />
                  {t.sheet.delete}
                </Button>
              )}
              <span className="flex-1" />
              <Button variant="ghost" onClick={close}>
                {t.sheet.cancel}
              </Button>
              <Button variant="primary" type="submit" disabled={busy || !draft.url.trim()}>
                {t.sheet.save}
              </Button>
            </div>
          </form>
        )}
      </Sheet>

      <Modal
        open={removing !== null}
        onOpenChange={(open) => !open && !busy && setRemoving(null)}
        title={removing ? t.remove.title(removing.name) : ""}
        className="max-w-[420px]"
      >
        {removing && (
          <div className="mt-3 flex flex-col gap-4">
            <p className="m-0 text-[13px] text-fg-2">
              {users(removing.id).length > 0
                ? t.remove.moves(
                    users(removing.id)
                      .map((p) => p.id)
                      .join(", "),
                    removing.is_default ? null : defaultName,
                  )
                : t.remove.unused}
            </p>
            {errorNote}
            <div className="flex justify-end gap-2">
              <Button variant="ghost" disabled={busy} onClick={() => setRemoving(null)}>
                {t.sheet.cancel}
              </Button>
              <Button
                variant="danger"
                disabled={busy}
                onClick={() =>
                  void apply(() => client.deleteProxy(removing.id)).then((ok) => {
                    if (!ok) return;
                    setRemoving(null);
                    setDraft(null);
                  })
                }
              >
                <Trash2 />
                {t.remove.confirm}
              </Button>
            </div>
          </div>
        )}
      </Modal>
    </div>
  );
}
