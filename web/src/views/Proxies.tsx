import * as React from "react";
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  CircleAlert,
  CircleCheck,
  Download,
  KeyRound,
  Pencil,
  Play,
  Plus,
  Shield,
  Star,
  Trash2,
  Waypoints,
} from "lucide-react";
import { ProviderLogo } from "@/components/Brand";
import {
  Button,
  Card,
  ConfirmButton,
  EmptyState,
  Field,
  Loading,
  Note,
  Pill,
  Select,
  SwitchRow,
  Unsupported,
} from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import { useGateway } from "@/hooks/gateway";
import type { ViewId } from "@/hooks/useHashRoute";
import { ApiError, errorMessage, isUnsupported } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import type {
  ProxyOverview,
  ProxyProbeTarget,
  ProxyTestResult,
  ProxyUsageView,
  ProviderTelemetrySummary,
} from "@/types/telemetry";

const PROXY_ID_RE = /^[a-z0-9][a-z0-9_-]{0,63}$/;
const RESERVED_PROXY_KEYWORDS = new Set([
  "off",
  "none",
  "direct",
  "clear",
  "unset",
  "false",
  "disable",
  "disabled",
  "system",
  "status",
  "inherit",
  "custom",
]);

export function isValidProxyId(raw: string): boolean {
  const s = raw.trim().toLowerCase();
  if (!PROXY_ID_RE.test(s)) return false;
  if (/^[0-9]+$/.test(s)) return false;
  if (RESERVED_PROXY_KEYWORDS.has(s)) return false;
  return true;
}

const PROBE_TARGETS: readonly ProxyProbeTarget[] = [
  "gstatic",
  "github",
  "openai",
  "anthropic",
  "gemini",
];

const SELECT_DEFAULT = "__default__";
const SELECT_DIRECT = "__direct__";
const SELECT_CUSTOM = "__custom__";
const NAMED_PREFIX = "named:";

export function selectionForProvider(p: ProviderTelemetrySummary): string {
  if (p.force_direct_proxy) return SELECT_DIRECT;
  if (p.proxy_id) return `${NAMED_PREFIX}${p.proxy_id}`;
  if (p.configured_proxy) return SELECT_CUSTOM;
  return SELECT_DEFAULT;
}

type EditTarget =
  | { kind: "add"; initialUrl?: string; initialId?: string; initialName?: string }
  | { kind: "edit"; entry: ProxyUsageView };

export function ProxiesView({
  navigate,
}: {
  navigate: (view: ViewId, arg?: string | null) => void;
}): React.JSX.Element {
  const { client, snapshot } = useGateway();
  const { m } = useI18n();
  const t = m.proxies;

  const [overview, setOverview] = useState<ProxyOverview | null>(null);
  const [loading, setLoading] = useState(true);
  const [unsupported, setUnsupported] = useState(false);
  const [banner, setBanner] = useState<{ tone: "ok" | "err"; text: string } | null>(null);
  const [probeTarget, setProbeTarget] = useState<ProxyProbeTarget>("gstatic");
  const [probes, setProbes] = useState<Record<string, ProxyTestResult | "running">>({});
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [editTarget, setEditTarget] = useState<EditTarget | null>(null);
  const [inUsePrompt, setInUsePrompt] = useState<{ id: string; providers: string[] } | null>(null);
  const [customDrafts, setCustomDrafts] = useState<Record<string, string>>({});
  const [customModes, setCustomModes] = useState<Record<string, boolean>>({});

  const load = useCallback(async () => {
    try {
      const data = await client.proxies();
      setOverview(data);
      setUnsupported(false);
    } catch (err) {
      if (isUnsupported(err)) setUnsupported(true);
      else setBanner({ tone: "err", text: t.toast.failed(errorMessage(err)) });
    } finally {
      setLoading(false);
    }
  }, [client, t.toast]);

  useEffect(() => {
    void load();
  }, [load]);

  const providers = snapshot?.providers ?? [];

  const defaultSelectOptions = useMemo(() => {
    const opts = [{ value: SELECT_DIRECT, label: t.defaultCard.direct }];
    for (const px of overview?.proxies ?? []) {
      opts.push({
        value: px.id,
        label: `${px.name} (${px.id}) · ${px.url}`,
      });
    }
    return opts;
  }, [overview?.proxies, t.defaultCard.direct]);

  const ambientImportable = useMemo(() => {
    const amb = overview?.ambient_system_proxy;
    if (!amb) return null;
    const exists = (overview?.proxies ?? []).some((p) => p.url === amb);
    return exists ? null : amb;
  }, [overview]);

  const handleDefaultChange = async (nextVal: string): Promise<void> => {
    const proxyId = nextVal === SELECT_DIRECT ? null : nextVal;
    setBusyKey("default");
    setBanner(null);
    try {
      const next = await client.setDefaultProxyId(proxyId);
      setOverview(next);
      setBanner({ tone: "ok", text: t.toast.defaultSet(proxyId) });
    } catch (err) {
      setBanner({ tone: "err", text: t.toast.failed(errorMessage(err)) });
    } finally {
      setBusyKey(null);
    }
  };

  const handleTest = async (proxyId: string): Promise<void> => {
    setProbes((prev) => ({ ...prev, [proxyId]: "running" }));
    try {
      const res = await client.testProxy({ proxy_id: proxyId, target: probeTarget });
      setProbes((prev) => ({ ...prev, [proxyId]: res }));
    } catch (err) {
      setProbes((prev) => ({
        ...prev,
        [proxyId]: {
          ok: false,
          target: probeTarget,
          target_url: "",
          proxy: proxyId,
          http_status: null,
          latency_ms: 0,
          error: errorMessage(err),
        },
      }));
    }
  };

  const handleDelete = async (entry: ProxyUsageView, force = false): Promise<void> => {
    if (!force && entry.bound_providers.length > 0) {
      setInUsePrompt({ id: entry.id, providers: entry.bound_providers });
      return;
    }
    setBusyKey(`del:${entry.id}`);
    setBanner(null);
    try {
      const next = await client.deleteProxy(entry.id, force);
      setOverview(next);
      setInUsePrompt(null);
      setBanner({ tone: "ok", text: t.toast.deleted(entry.id) });
    } catch (err) {
      if (err instanceof ApiError && err.code === "proxy_in_use") {
        const bound = Array.isArray(err.extra?.providers)
          ? err.extra.providers.filter((x): x is string => typeof x === "string")
          : entry.bound_providers;
        setInUsePrompt({ id: entry.id, providers: bound });
      } else {
        setBanner({ tone: "err", text: t.toast.failed(errorMessage(err)) });
      }
    } finally {
      setBusyKey(null);
    }
  };

  const handleInstanceSelect = async (
    provider: ProviderTelemetrySummary,
    choice: string,
  ): Promise<void> => {
    if (choice === SELECT_CUSTOM) {
      setCustomModes((prev) => ({ ...prev, [provider.id]: true }));
      setCustomDrafts((prev) => ({
        ...prev,
        [provider.id]: prev[provider.id] ?? provider.configured_proxy ?? "",
      }));
      return;
    }
    setCustomModes((prev) => ({ ...prev, [provider.id]: false }));
    setBusyKey(`inst:${provider.id}`);
    setBanner(null);
    try {
      const payload =
        choice === SELECT_DIRECT
          ? ({ mode: "direct" } as const)
          : choice.startsWith(NAMED_PREFIX)
            ? ({ mode: "named", proxy_id: choice.slice(NAMED_PREFIX.length) } as const)
            : ({ mode: "default" } as const);
      const res = await client.setProviderProxy(provider.id, payload);
      setOverview(res.overview);
      setBanner({ tone: "ok", text: t.toast.assigned(provider.id) });
    } catch (err) {
      setBanner({ tone: "err", text: t.toast.failed(errorMessage(err)) });
    } finally {
      setBusyKey(null);
    }
  };

  const handleSaveCustomUrl = async (providerId: string): Promise<void> => {
    const url = (customDrafts[providerId] ?? "").trim();
    if (!url) return;
    setBusyKey(`inst:${providerId}`);
    setBanner(null);
    try {
      const res = await client.setProviderProxy(providerId, { mode: "custom", url });
      setOverview(res.overview);
      setCustomModes((prev) => ({ ...prev, [providerId]: false }));
      setBanner({ tone: "ok", text: t.toast.assigned(providerId) });
    } catch (err) {
      setBanner({ tone: "err", text: t.toast.failed(errorMessage(err)) });
    } finally {
      setBusyKey(null);
    }
  };

  if (loading) return <Loading />;
  if (unsupported || !overview) {
    return <Unsupported feature={m.shell.views.proxies} endpoint="GET /api/proxies" />;
  }

  const savedProxies = overview.proxies;
  const instanceOptions = [
    { value: SELECT_DEFAULT, label: t.instances.followDefault(overview.default_proxy) },
    ...savedProxies.map((px) => ({
      value: `${NAMED_PREFIX}${px.id}`,
      label: `${px.name} (${px.id}) · ${px.url}`,
    })),
    { value: SELECT_DIRECT, label: t.instances.direct },
    { value: SELECT_CUSTOM, label: t.instances.customOption },
  ];

  const nextSuggestedSystemId = (): string => {
    const used = new Set(savedProxies.map((p) => p.id));
    if (!used.has("system-proxy")) return "system-proxy";
    let n = 2;
    while (used.has(`system-proxy-${n}`)) n++;
    return `system-proxy-${n}`;
  };

  return (
    <div className="flex flex-col gap-4">
      {banner && (
        <Note tone={banner.tone} icon={banner.tone === "ok" ? <CircleCheck /> : <CircleAlert />}>
          {banner.text}
        </Note>
      )}

      <Card
        title={t.defaultCard.title}
        sub={t.defaultCard.sub}
        actions={
          <>
            {ambientImportable && (
              <Button
                size="sm"
                onClick={() =>
                  setEditTarget({
                    kind: "add",
                    initialId: nextSuggestedSystemId(),
                    initialName: "System Proxy",
                    initialUrl: ambientImportable,
                  })
                }
              >
                <Download />
                {t.defaultCard.importSystem(ambientImportable)}
              </Button>
            )}
            <Button
              size="sm"
              variant="primary"
              onClick={() => setEditTarget({ kind: "add" })}
            >
              <Plus />
              {t.defaultCard.addProxy}
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-3">
          {overview.runtime_override && (
            <Note tone="warn" icon={<Shield />}>
              {t.defaultCard.runtimeOverride(overview.runtime_override)}
            </Note>
          )}
          <div className="flex flex-wrap items-center gap-3">
            <span className="lg-label m-0">{t.defaultCard.selectLabel}</span>
            <Select
              ariaLabel={t.defaultCard.selectLabel}
              className="min-w-[260px] max-w-md flex-1"
              value={overview.default_proxy_id ?? SELECT_DIRECT}
              onChange={(val) => {
                if (busyKey === "default") return;
                void handleDefaultChange(val);
              }}
              options={defaultSelectOptions}
            />
            {overview.default_proxy ? (
              <Pill tone="ok">
                <span className="lg-num">{overview.default_proxy}</span>
              </Pill>
            ) : (
              <Pill tone="neutral">{t.instances.effectiveDirect}</Pill>
            )}
          </div>
        </div>
      </Card>

      <Card
        title={t.list.title}
        flush={savedProxies.length > 0}
        actions={
          savedProxies.length > 0 ? (
            <div className="flex items-center gap-2">
              <span className="text-[12px] text-fg-3">{t.list.probeTarget}</span>
              <Select
                ariaLabel={t.list.probeTarget}
                className="w-40"
                value={probeTarget}
                onChange={(v) => setProbeTarget(v as ProxyProbeTarget)}
                options={PROBE_TARGETS.map((k) => ({
                  value: k,
                  label: t.list.targets[k],
                }))}
              />
            </div>
          ) : undefined
        }
      >
        {savedProxies.length === 0 ? (
          <EmptyState
            icon={<Waypoints />}
            title={t.list.emptyTitle}
            hint={t.list.emptySub}
            action={
              <Button variant="primary" onClick={() => setEditTarget({ kind: "add" })}>
                <Plus />
                {t.defaultCard.addProxy}
              </Button>
            }
          />
        ) : (
          <div className="divide-y divide-line">
            {savedProxies.map((entry) => {
              const probe = probes[entry.id];
              const testing = probe === "running";
              return (
                <div
                  key={entry.id}
                  className="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-medium text-fg">{entry.name}</span>
                      <code className="lg-num text-[12px] text-fg-3">{entry.id}</code>
                      {entry.is_default && (
                        <Pill tone="accent" icon={<Star className="h-3 w-3" />}>
                          {t.list.defaultBadge}
                        </Pill>
                      )}
                      {entry.has_credentials && (
                        <Pill tone="neutral" icon={<KeyRound className="h-3 w-3" />}>
                          {t.list.authBadge}
                        </Pill>
                      )}
                    </div>
                    <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-[12.5px]">
                      <code className="lg-num text-fg-2">{entry.url}</code>
                      {entry.note && <span className="text-fg-3">· {entry.note}</span>}
                    </div>
                    <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[12px] text-fg-3">
                      {entry.bound_providers.length > 0 && (
                        <>
                          <span>{t.list.boundLabel}:</span>
                          {entry.bound_providers.map((pid) => (
                            <button
                              key={pid}
                              type="button"
                              className="lg-tag cursor-pointer hover:text-fg"
                              onClick={() => navigate("providers", pid)}
                            >
                              <span className="lg-num">{pid}</span>
                            </button>
                          ))}
                        </>
                      )}
                      {entry.inherited_providers.length > 0 && (
                        <Pill tone="neutral">
                          {t.list.inheritedCount(entry.inherited_providers.length)}
                        </Pill>
                      )}
                      {entry.bound_providers.length === 0 &&
                        entry.inherited_providers.length === 0 && (
                          <span>{t.list.unused}</span>
                        )}
                      {probe && probe !== "running" && (
                        <Pill
                          tone={probe.ok ? "ok" : "err"}
                          icon={
                            probe.ok ? (
                              <CircleCheck className="h-3 w-3" />
                            ) : (
                              <CircleAlert className="h-3 w-3" />
                            )
                          }
                        >
                          {probe.ok
                            ? t.list.testOk(probe.http_status, probe.latency_ms)
                            : t.list.testFail(probe.error ?? "error")}
                        </Pill>
                      )}
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    <Button
                      size="sm"
                      disabled={testing}
                      onClick={() => void handleTest(entry.id)}
                    >
                      <Play />
                      {testing ? t.list.testing : t.list.test}
                    </Button>
                    {entry.is_default ? (
                      <Button
                        size="sm"
                        disabled={busyKey === "default"}
                        onClick={() => void handleDefaultChange(SELECT_DIRECT)}
                      >
                        {t.list.clearDefault}
                      </Button>
                    ) : (
                      <Button
                        size="sm"
                        disabled={busyKey === "default"}
                        onClick={() => void handleDefaultChange(entry.id)}
                      >
                        <Star />
                        {t.list.setDefault}
                      </Button>
                    )}
                    <Button
                      size="sm"
                      onClick={() => setEditTarget({ kind: "edit", entry })}
                    >
                      <Pencil />
                      {t.list.edit}
                    </Button>
                    {entry.bound_providers.length > 0 ? (
                      <Button
                        size="sm"
                        variant="danger"
                        disabled={busyKey === `del:${entry.id}`}
                        onClick={() => void handleDelete(entry, false)}
                      >
                        <Trash2 />
                        {t.list.remove}
                      </Button>
                    ) : (
                      <ConfirmButton
                        label={t.list.remove}
                        confirmLabel={t.list.confirmRemove}
                        icon={<Trash2 />}
                        disabled={busyKey === `del:${entry.id}`}
                        onConfirm={() => void handleDelete(entry, false)}
                      />
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </Card>

      {providers.length > 0 && (
        <Card title={t.instances.title} sub={t.instances.sub} flush>
          <div className="overflow-x-auto">
            <table className="lg-table w-full">
              <thead>
                <tr>
                  <th>{t.instances.colInstance}</th>
                  <th>{t.instances.colAssignment}</th>
                  <th>{t.instances.colEffective}</th>
                </tr>
              </thead>
              <tbody>
                {providers.map((p) => {
                  const currentSel = customModes[p.id]
                    ? SELECT_CUSTOM
                    : selectionForProvider(p);
                  const showCustomInput =
                    customModes[p.id] ||
                    (!p.force_direct_proxy && !p.proxy_id && Boolean(p.configured_proxy));
                  const draftVal = customDrafts[p.id] ?? p.configured_proxy ?? "";
                  const effective = p.effective_proxy ?? null;
                  return (
                    <tr key={p.id}>
                      <td>
                        <button
                          type="button"
                          className="inline-flex items-center gap-2.5 text-left hover:underline"
                          onClick={() => navigate("providers", p.id)}
                        >
                          <ProviderLogo provider={p} size={22} />
                          <span className="min-w-0">
                            <span className="block font-medium text-fg">
                              {p.display_name || p.id}
                            </span>
                            <span className="lg-num block text-[11.5px] text-fg-3">
                              {p.id}
                            </span>
                          </span>
                        </button>
                      </td>
                      <td>
                        <div className="flex flex-col gap-1.5">
                          <Select
                            ariaLabel={`${p.id} ${t.instances.colAssignment}`}
                            className="max-w-sm"
                            value={currentSel}
                            onChange={(val) => {
                              if (busyKey === `inst:${p.id}`) return;
                              void handleInstanceSelect(p, val);
                            }}
                            options={instanceOptions}
                          />
                          {showCustomInput && (
                            <div className="flex max-w-sm items-center gap-1.5">
                              <input
                                className="lg-input lg-num min-w-0 flex-1"
                                value={draftVal}
                                placeholder={t.instances.customPlaceholder}
                                aria-label={`${p.id} custom proxy URL`}
                                onChange={(e) =>
                                  setCustomDrafts((prev) => ({
                                    ...prev,
                                    [p.id]: e.target.value,
                                  }))
                                }
                              />
                              <Button
                                size="sm"
                                variant="primary"
                                disabled={
                                  busyKey === `inst:${p.id}` ||
                                  !draftVal.trim() ||
                                  (!customModes[p.id] && draftVal.trim() === p.configured_proxy)
                                }
                                onClick={() => void handleSaveCustomUrl(p.id)}
                              >
                                {t.instances.saveCustom}
                              </Button>
                            </div>
                          )}
                        </div>
                      </td>
                      <td>
                        {effective ? (
                          <code className="lg-num text-[12.5px] text-fg-2">{effective}</code>
                        ) : (
                          <Pill tone="neutral">{t.instances.effectiveDirect}</Pill>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </Card>
      )}

      {editTarget && (
        <ProxyEditModal
          target={editTarget}
          hasExistingDefault={Boolean(overview.default_proxy_id)}
          probeTarget={probeTarget}
          onClose={() => setEditTarget(null)}
          onSaved={(next, savedId) => {
            setOverview(next);
            setEditTarget(null);
            setBanner({ tone: "ok", text: t.toast.saved(savedId) });
          }}
        />
      )}

      {inUsePrompt && (
        <Modal
          open
          onOpenChange={(open) => {
            if (!open) setInUsePrompt(null);
          }}
          title={t.inUseModal.title(inUsePrompt.id)}
        >
          <div className="mt-3 flex flex-col gap-4">
            <p className="m-0 text-[13px] text-fg-2">
              {t.inUseModal.body(
                <code className="lg-num">{inUsePrompt.providers.join(", ")}</code>,
              )}
            </p>
            <div className="flex justify-end gap-2">
              <Button onClick={() => setInUsePrompt(null)}>{t.inUseModal.cancel}</Button>
              <Button
                variant="danger"
                disabled={busyKey === `del:${inUsePrompt.id}`}
                onClick={() => {
                  const found = savedProxies.find((p) => p.id === inUsePrompt.id);
                  if (found) void handleDelete(found, true);
                }}
              >
                {busyKey === `del:${inUsePrompt.id}`
                  ? t.inUseModal.deleting
                  : t.inUseModal.confirm}
              </Button>
            </div>
          </div>
        </Modal>
      )}
    </div>
  );
}

function ProxyEditModal({
  target,
  hasExistingDefault,
  probeTarget,
  onClose,
  onSaved,
}: {
  target: EditTarget;
  hasExistingDefault: boolean;
  probeTarget: ProxyProbeTarget;
  onClose: () => void;
  onSaved: (next: ProxyOverview, id: string) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.proxies;
  const isNew = target.kind === "add";
  const existing = target.kind === "edit" ? target.entry : null;

  const [id, setId] = useState(() =>
    target.kind === "edit" ? target.entry.id : (target.initialId ?? ""),
  );
  const [name, setName] = useState(() =>
    target.kind === "edit" ? target.entry.name : (target.initialName ?? ""),
  );
  const [url, setUrl] = useState(() =>
    target.kind === "edit" ? target.entry.url : (target.initialUrl ?? ""),
  );
  const [note, setNote] = useState(() =>
    target.kind === "edit" ? (target.entry.note ?? "") : "",
  );
  const [setAsDefault, setSetAsDefault] = useState(() =>
    target.kind === "edit" ? target.entry.is_default : !hasExistingDefault,
  );
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [probe, setProbe] = useState<ProxyTestResult | "running" | null>(null);

  const cleanId = id.trim().toLowerCase();
  const cleanUrl = url.trim();

  const handleTestInModal = async (): Promise<void> => {
    if (!cleanUrl && !existing) {
      setError(t.modal.needUrl);
      return;
    }
    setError(null);
    setProbe("running");
    try {
      const res = await client.testProxy({
        proxy_id: existing ? existing.id : undefined,
        url: cleanUrl || undefined,
        target: probeTarget,
      });
      setProbe(res);
    } catch (err) {
      setProbe(null);
      setError(errorMessage(err));
    }
  };

  const handleSave = async (ev: React.FormEvent): Promise<void> => {
    ev.preventDefault();
    if (!isValidProxyId(cleanId)) {
      setError(t.modal.invalidId);
      return;
    }
    if (!cleanUrl && !existing) {
      setError(t.modal.needUrl);
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const next = await client.upsertProxy({
        id: cleanId,
        name: name.trim() || undefined,
        url: cleanUrl || undefined,
        note: note.trim(),
        create: isNew,
        set_default: setAsDefault,
      });
      onSaved(next, cleanId);
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
      title={isNew ? t.modal.titleAdd : t.modal.titleEdit(existing?.id ?? "")}
      description={t.modal.description}
    >
      <form className="mt-4 flex flex-col gap-3.5" onSubmit={(ev) => void handleSave(ev)}>
        <div className="grid gap-3 sm:grid-cols-2">
          <Field label={t.modal.id} htmlFor="lg-proxy-id" hint={isNew ? t.modal.idHint : undefined}>
            <input
              id="lg-proxy-id"
              className="lg-input lg-num w-full"
              value={id}
              disabled={!isNew}
              placeholder="clash-local"
              onChange={(e) => setId(e.target.value)}
            />
          </Field>
          <Field label={t.modal.name} htmlFor="lg-proxy-name">
            <input
              id="lg-proxy-name"
              className="lg-input w-full"
              value={name}
              placeholder={t.modal.namePlaceholder}
              onChange={(e) => setName(e.target.value)}
            />
          </Field>
        </div>

        <Field
          label={t.modal.url}
          htmlFor="lg-proxy-url"
          hint={existing?.has_credentials ? t.modal.urlKeepCredsHint : undefined}
        >
          <input
            id="lg-proxy-url"
            className="lg-input lg-num w-full"
            value={url}
            placeholder={t.modal.urlPlaceholder}
            onChange={(e) => setUrl(e.target.value)}
          />
        </Field>

        <Field label={t.modal.note} htmlFor="lg-proxy-note">
          <input
            id="lg-proxy-note"
            className="lg-input w-full"
            value={note}
            onChange={(e) => setNote(e.target.value)}
          />
        </Field>

        <SwitchRow
          title={t.modal.setAsDefault}
          hint={t.modal.setAsDefaultHint}
          checked={setAsDefault}
          onChange={setSetAsDefault}
        />

        {probe && probe !== "running" && (
          <Note
            tone={probe.ok ? "ok" : "err"}
            icon={probe.ok ? <CircleCheck /> : <CircleAlert />}
          >
            {probe.ok
              ? t.list.testOk(probe.http_status, probe.latency_ms)
              : t.list.testFail(probe.error ?? "error")}
          </Note>
        )}

        {error && (
          <Note tone="err" icon={<CircleAlert />}>
            {error}
          </Note>
        )}

        <div className="mt-1 flex flex-wrap items-center justify-between gap-2">
          <Button
            disabled={probe === "running" || saving}
            onClick={() => void handleTestInModal()}
          >
            <Play />
            {probe === "running" ? t.list.testing : t.modal.testNow}
          </Button>
          <div className="flex items-center gap-2">
            <Button disabled={saving} onClick={onClose}>
              {t.modal.cancel}
            </Button>
            <button
              type="submit"
              className="lg-btn"
              data-variant="primary"
              disabled={saving}
            >
              {saving ? t.modal.saving : t.modal.save}
            </button>
          </div>
        </div>
      </form>
    </Modal>
  );
}
