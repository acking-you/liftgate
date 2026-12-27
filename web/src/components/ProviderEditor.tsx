import * as React from "react";
import { useEffect, useMemo, useState } from "react";
import { CircleAlert, CircleCheck, Play, RotateCcw, Save } from "lucide-react";
import { Modal } from "@/components/ui/dialog";
import { Button, ConfirmButton, Field, Note, Segmented, Select, SwitchRow, Tabs } from "@/components/ui";
import {
  ModelLimitsEditor,
  applyLimitDrafts,
  invalidLimitModel,
  limitDraftsFrom,
  type LimitDefaults,
  type LimitDrafts,
} from "@/components/ProviderModelLimits";
import { useGateway } from "@/hooks/gateway";
import { errorMessage } from "@/lib/api";
import { useI18n } from "@/lib/i18n";
import { PROVIDER_ID_PATTERN, codexServer, loginCommand, worksInBrowser } from "@/lib/provider";
import type {
  OptimizationPolicy,
  ProxyView,
  ProviderDriverKind,
  ProviderModelEntry,
  ProviderProbeFailure,
  ProviderProbeReport,
  ProviderProfile,
  ProviderTemplate,
} from "@/types/telemetry";

export type EditorTarget =
  /** `customEndpoint`: an API at a URL of the person's choosing, so no vendor endpoint is filled in. */
  | { kind: "new"; initialDriver?: ProviderDriverKind; customEndpoint?: boolean }
  | { kind: "edit"; id: string };

type AuthKind = "none" | "env" | "stored";
type OptChoice = "inherit" | "optimized" | "passthrough";
type EditorTab = "connection" | "models" | "advanced";

interface Draft {
  id: string;
  driver: ProviderDriverKind;
  displayName: string;
  endpoint: string;
  command: string;
  dataDir: string;
  authKind: AuthKind;
  envVar: string;
  apiKey: string;
  clearKey: boolean;
  defaultModel: string;
  fastModel: string;
  titleModel: string;
  /** `default`, `direct`, `url` or `saved:<id>`. */
  proxy: string;
  proxyUrl: string;
  opt: OptChoice;
  nativeSearch: boolean | undefined;
  freeform: boolean | undefined;
  codeMode: boolean;
  nativeChat: boolean;
  enabled: boolean;
}

const HTTP_DRIVERS: ReadonlySet<string> = new Set(["openai_responses", "anthropic_messages", "google_gemini"]);
/** Drivers that run a local CLI: an executable `command` and a `data_dir`. Only Codex takes an endpoint too. */
const LOCAL_CLI_DRIVERS: ReadonlySet<string> = new Set(["agy_acp", "codex_app_server", "grok_acp", "claude_code", "codebuddy_acp", "pi_rpc", "omp_rpc"]);
const DRIVER_ORDER = [
  "openai_responses",
  "anthropic_messages",
  "google_gemini",
  "codex_app_server",
  "grok_acp",
  "claude_code",
  "codebuddy_acp",
  "grok_bot",
  "gemini_app",
  "pi_rpc",
  "omp_rpc",
  "agy_acp",
] as const;

const OPTIMIZED: OptimizationPolicy = {
  prompt_distillation: true,
  tool_virtualization: true,
  code_mode_enhancements: true,
  strip_billing_noise: true,
  spill_truncation: null,
  media_retention: true,
};
const PASSTHROUGH: OptimizationPolicy = {
  prompt_distillation: false,
  tool_virtualization: false,
  code_mode_enhancements: false,
  strip_billing_noise: false,
  spill_truncation: false,
  media_retention: false,
};

/** Whether the draft sends a saved Codex instance to another server. Its key does not follow: the gateway forgets a stored one. */
function changesServer(base: ProviderProfile | null, isNew: boolean, d: Draft): boolean {
  return base !== null && !isNew && codexServer(d) !== codexServer(base);
}

/** Another endpoint for the draft. The saved variable was named for the saved server, so it is filled in for that one only. */
function withEndpoint(base: ProviderProfile | null, isNew: boolean, d: Draft, endpoint: string): Partial<Draft> {
  const saved = !isNew && base?.auth.kind === "env" ? base.auth.var : "";
  const typed = d.envVar === saved ? "" : d.envVar;
  return { endpoint, envVar: changesServer(base, isNew, { ...d, endpoint }) ? typed : typed || saved };
}

/** Whether a Codex instance would be saved without a key for its server. */
function lacksServerKey(base: ProviderProfile | null, isNew: boolean, d: Draft): boolean {
  if (d.authKind === "none") return codexServer(d) !== "";
  return changesServer(base, isNew, d) && !(d.authKind === "stored" ? d.apiKey : d.envVar).trim();
}

/** Built-in model limits keyed by lower-cased id (empty on gateways without `default_catalog`). */
function defaultsOf(list: ProviderModelEntry[] | undefined): LimitDefaults {
  return new Map((list ?? []).map((entry) => [entry.id.toLowerCase(), entry]));
}

function optChoice(policy: OptimizationPolicy | null | undefined): OptChoice {
  if (!policy) return "inherit";
  return policy.prompt_distillation ? "optimized" : "passthrough";
}

function toDraft(profile: ProviderProfile, isNew: boolean): Draft {
  const auth = profile.auth;
  const boolExtra = (key: string): boolean | undefined =>
    typeof profile[key] === "boolean" ? (profile[key] as boolean) : undefined;
  return {
    id: isNew ? "" : profile.id,
    driver: profile.driver,
    displayName: isNew ? "" : profile.display_name,
    endpoint: profile.endpoint ?? "",
    command: profile.command ?? "",
    dataDir: isNew ? "" : (profile.data_dir ?? ""),
    authKind: auth.kind,
    // A new instance never starts on another instance's variable.
    envVar: auth.kind === "env" && !isNew ? auth.var : "",
    apiKey: "",
    clearKey: false,
    defaultModel: profile.default_model,
    fastModel: profile.fast_model ?? "",
    titleModel: profile.title_model ?? "",
    proxy: profile.force_direct_proxy
      ? "direct"
      : profile.proxy_id
        ? `saved:${profile.proxy_id}`
        : profile.proxy
          ? "url"
          : "default",
    proxyUrl: profile.proxy ?? "",
    opt: optChoice(profile.optimization),
    nativeSearch: boolExtra("supports_native_web_search"),
    freeform: boolExtra("supports_custom_freeform_tools"),
    codeMode: profile.code_mode ?? false,
    nativeChat: boolExtra("native_chat") === true,
    enabled: profile.enabled,
  };
}

function fromDraft(base: ProviderProfile, d: Draft): ProviderProfile {
  const isCli = LOCAL_CLI_DRIVERS.has(d.driver);
  const out: ProviderProfile = {
    ...base,
    id: d.id.trim(),
    driver: d.driver,
    display_name: d.displayName.trim(),
    enabled: d.enabled,
    endpoint: !isCli || d.driver === "codex_app_server" ? d.endpoint.trim() || null : null,
    command: isCli ? d.command.trim() || null : null,
    data_dir: isCli ? d.dataDir.trim() || null : null,
    auth:
      d.authKind === "env"
        ? { kind: "env", var: d.envVar.trim() }
        : d.authKind === "stored"
          ? { kind: "stored" }
          : { kind: "none" },
    proxy_id: d.proxy.startsWith("saved:") ? d.proxy.slice("saved:".length) : null,
    proxy: d.proxy === "url" ? d.proxyUrl.trim() || null : null,
    force_direct_proxy: d.proxy === "direct",
    default_model: d.defaultModel.trim(),
    fast_model: d.fastModel.trim() || null,
    title_model: d.titleModel.trim() || null,
    optimization: d.opt === "inherit" ? null : d.opt === "optimized" ? OPTIMIZED : PASSTHROUGH,
  };
  if (d.nativeSearch === undefined) delete out.supports_native_web_search;
  else out.supports_native_web_search = d.nativeSearch;
  delete out.gateway_web_search; // Retire the legacy local-search opt-in when saving.
  if (d.freeform === undefined) delete out.supports_custom_freeform_tools;
  else out.supports_custom_freeform_tools = d.freeform;
  if (d.driver === "claude_code") {
    out.code_mode = d.codeMode;
    delete out.cli_default_state;
    delete out.command_args;
    out.auth = { kind: "none" };
  } else delete out.code_mode;
  if (d.driver === "grok_bot" && d.nativeChat) out.native_chat = true;
  else delete out.native_chat;
  return out;
}

/** An absent override follows endpoint detection; it is not an explicit “off”. */
function CapabilityOverride({ title, hint, value, change }: {
  title: string; hint?: string; value: boolean | undefined; change: (value: boolean | undefined) => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.providers.editor;
  return (
    <div className="flex flex-col gap-1">
      <span className="lg-label">{title}</span>
      <Segmented<"auto" | "on" | "off">
        ariaLabel={title}
        value={value === undefined ? "auto" : value ? "on" : "off"}
        onChange={(choice) => change(choice === "auto" ? undefined : choice === "on")}
        options={[
          { value: "auto", label: t.capAuto }, { value: "on", label: t.capOn }, { value: "off", label: t.capOff },
        ]}
      />
      {hint && <p className="lg-hint m-0">{hint}</p>}
    </div>
  );
}

export function ProviderEditor({
  target,
  reset,
  onClose,
  onSaved,
}: {
  target: EditorTarget | null;
  /** Resets a built-in provider to its defaults; `null` for other instances and the default one. */
  reset?: (() => void) | null;
  onClose: () => void;
  /** `failed`: why its test failed; `disabled`: whether it was then disabled (never the default). */
  onSaved: (id: string, failed?: string, disabled?: boolean) => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers.editor;
  const [templates, setTemplates] = useState<ProviderTemplate[]>([]);
  const [base, setBase] = useState<ProviderProfile | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [hasStoredKey, setHasStoredKey] = useState(false);
  const [catalog, setCatalog] = useState<ProviderModelEntry[]>([]);
  const [limitDrafts, setLimitDrafts] = useState<LimitDrafts>({});
  const [limitDefaults, setLimitDefaults] = useState<LimitDefaults>(new Map());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [probe, setProbe] = useState<ProviderProbeReport | ProviderProbeFailure | null>(null);
  const [tab, setTab] = useState<EditorTab>("connection");
  const [resolvedDataDir, setResolvedDataDir] = useState<string | null>(null);
  const [idTouched, setIdTouched] = useState(false);
  const [nameTouched, setNameTouched] = useState(false);
  const [savedProxies, setSavedProxies] = useState<ProxyView[]>([]);
  const isNew = target?.kind === "new";
  const custom = target?.kind === "new" && target.customEndpoint === true;

  useEffect(() => {
    if (!target) return;
    let cancelled = false;
    setError(null);
    setProbe(null);
    setDraft(null);
    setResolvedDataDir(null);
    setIdTouched(false);
    setNameTouched(false);
    setTab("connection");
    // A gateway without saved proxies offers the rest.
    client
      .proxies()
      .then((overview) => !cancelled && setSavedProxies(overview.proxies))
      .catch(() => !cancelled && setSavedProxies([]));
    const load = async (): Promise<void> => {
      try {
        if (target.kind === "edit") {
          const detail = await client.providerDetail(target.id);
          if (cancelled) return;
          setBase(detail.profile);
          setDraft(toDraft(detail.profile, false));
          setResolvedDataDir(detail.resolved_data_dir ?? null);
          setHasStoredKey(detail.has_stored_key);
          const defaults = defaultsOf(detail.default_catalog);
          setCatalog(detail.catalog);
          setLimitDefaults(defaults);
          setLimitDrafts(limitDraftsFrom(detail.catalog, defaults));
        } else {
          const { templates: list } = await client.providerTemplates();
          if (cancelled) return;
          setTemplates(list);
          const first =
            list.find((x) => x.driver === (target.initialDriver ?? "openai_responses")) ?? list[0];
          if (first) {
            setBase(first.profile);
            // A custom URL names itself: no vendor endpoint, ID or name is suggested.
            const fresh = target.customEndpoint === true;
            setDraft({
              ...toDraft(first.profile, true),
              id: fresh ? "" : (first.suggested_id ?? first.profile.id),
              displayName: fresh ? "" : (first.suggested_display_name ?? first.profile.display_name),
              ...(fresh ? { endpoint: "" } : {}),
              authKind: HTTP_DRIVERS.has(first.driver) ? "stored" : "none",
            });
          }
          setHasStoredKey(false);
          setCatalog([]);
          setLimitDefaults(new Map());
          setLimitDrafts({});
        }
      } catch (err) {
        if (!cancelled) setError(errorMessage(err));
      }
    };
    void load();
    return () => {
      cancelled = true;
    };
  }, [target, client]);

  const patch = (p: Partial<Draft>): void => setDraft((prev) => (prev ? { ...prev, ...p } : prev));

  const pickTemplate = (driver: string): void => {
    const tpl = templates.find((x) => x.driver === driver);
    if (!tpl || !draft) return;
    setBase(tpl.profile);
    setDraft({
      ...toDraft(tpl.profile, true),
      id: idTouched || custom ? draft.id : (tpl.suggested_id ?? tpl.profile.id),
      displayName: nameTouched || custom ? draft.displayName : (tpl.suggested_display_name ?? tpl.profile.display_name),
      // A custom URL keeps the one typed; only the API it speaks changes.
      ...(custom ? { endpoint: draft.endpoint } : {}),
      authKind: HTTP_DRIVERS.has(tpl.driver) ? "stored" : "none",
    });
  };

  const issue = useMemo((): { tab: EditorTab; text: string } | null => {
    if (!draft) return null;
    if (!PROVIDER_ID_PATTERN.test(draft.id.trim())) return { tab: "connection", text: t.invalidId };
    if (HTTP_DRIVERS.has(draft.driver) && !draft.endpoint.trim()) return { tab: "connection", text: t.needEndpoint };
    if (lacksServerKey(base, isNew, draft)) {
      return { tab: "connection", text: codexServer(draft) ? t.needEndpointKey : t.needOpenAiKey };
    }
    if (!draft.defaultModel.trim()) return { tab: "models", text: t.needModel };
    const badLimit = invalidLimitModel(catalog, limitDefaults, limitDrafts);
    if (badLimit) return { tab: "models", text: t.limitsInvalid(badLimit) };
    return null;
  }, [draft, base, isNew, t, catalog, limitDefaults, limitDrafts]);
  // A new instance signs in on its own (sharing an account is what Fork is for). Until its key is
  // entered, saving waits quietly: the field and its hint say why.
  const keyMissing = isNew && draft?.authKind === "stored" && !draft.apiKey.trim();
  const validation = issue?.text ?? (keyMissing ? t.needKey : null);

  // Tests the saved instance. One that has just signed in is disabled when it fails, except the
  // default provider, which the gateway never disables (`disabled` then stays false).
  const test = async (id: string, signedIn: boolean) => {
    const result = await client.testProvider(id);
    const disabled =
      !result.ok &&
      signedIn &&
      (await client.setProviderEnabled(id, false).then(
        () => true,
        () => false,
      ));
    return { result, disabled };
  };

  const save = async (andTest: boolean): Promise<void> => {
    if (!draft || !base || validation) return;
    setBusy(true);
    setError(null);
    setProbe(null);
    try {
      const profile = fromDraft(base, draft);
      if (catalog.length > 0) profile.custom_models = applyLimitDrafts(base, catalog, limitDefaults, limitDrafts);
      const key =
        draft.authKind === "stored" && draft.apiKey.trim()
          ? draft.apiKey.trim()
          : draft.clearKey || draft.authKind !== "stored"
            ? // Without a stored key to remove, it says that the variable is meant for the new server.
              hasStoredKey || (draft.authKind === "env" && changesServer(base, isNew, draft))
              ? ""
              : undefined
            : undefined;
      await client.upsertProvider(profile, key, isNew);
      // A new instance, or one given a new key, has just signed in: it is tested at once and
      // disabled when the test fails.
      const signedIn = (isNew && draft.authKind !== "none") || (draft.authKind === "stored" && draft.apiKey.trim() !== "");
      if (signedIn && !andTest) {
        const { result, disabled } = await test(profile.id, true);
        onSaved(profile.id, result.ok ? undefined : `${m.providers.testFail(result.kind)} — ${result.error}`, disabled);
        onClose();
        return;
      }
      onSaved(profile.id);
      if (andTest) {
        const { result, disabled } = await test(profile.id, signedIn);
        setProbe(result);
        if (!result.ok && signedIn) setError((disabled ? t.testedDisabled : t.testedEnabled)(profile.id, result.error));
        const detail = await client.providerDetail(profile.id).catch(() => null);
        if (detail) {
          const defaults = defaultsOf(detail.default_catalog);
          setBase(detail.profile);
          setCatalog(detail.catalog);
          setLimitDefaults(defaults);
          setLimitDrafts(limitDraftsFrom(detail.catalog, defaults));
          setHasStoredKey(detail.has_stored_key);
        }
      } else {
        onClose();
      }
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const isCli = draft ? LOCAL_CLI_DRIVERS.has(draft.driver) : false;
  const isWebsite = worksInBrowser(draft?.driver ?? null);
  const isCodex = draft?.driver === "codex_app_server";
  // A setting for the endpoint's web search stays in force without the endpoint, so it stays in view.
  const hasEndpoint = isCodex ? draft.endpoint.trim() !== "" || draft.nativeSearch !== undefined : !isCli && !isWebsite;
  const isHttp = draft ? HTTP_DRIVERS.has(draft.driver) : true;
  const activeTemplate = draft ? templates.find((x) => x.driver === draft.driver) : undefined;
  const modelListId = "lg-provider-models";
  const modalTitle = isNew ? (custom ? t.titleCustom : t.titleNew) : t.titleEdit(target?.kind === "edit" ? target.id : "");

  return (
    <Modal
      open={target !== null}
      onOpenChange={(open) => !open && onClose()}
      title={modalTitle}
      description={t.description}
      className="max-w-[760px]"
    >
      {!draft ? (
        error ? (
          <Note tone="err" icon={<CircleAlert />}>
            {error}
          </Note>
        ) : (
          <div className="py-6 text-center text-[12.5px] text-fg-3">…</div>
        )
      ) : (
        <form
          className="mt-3 flex max-h-[72vh] flex-col gap-4 overflow-y-auto pr-1"
          onSubmit={(ev) => {
            ev.preventDefault();
            void save(false);
          }}
        >
          {/* The tabs scroll sideways, so they would give up their height to a long form. */}
          <div className="shrink-0">
            <Tabs<EditorTab>
              ariaLabel={t.tabsLabel}
              value={tab}
              onChange={setTab}
              tabs={[
                { value: "connection", label: t.tabConnection },
                { value: "models", label: t.tabModels, count: catalog.length > 0 ? catalog.length : undefined },
                { value: "advanced", label: t.tabAdvanced },
              ]}
            />
          </div>
          {tab === "connection" && (
          <>
          {target?.kind === "new" && (
            <Field label={t.kind} htmlFor="pe-kind">
              <Select
                ariaLabel={t.kind}
                className="w-full"
                value={draft.driver}
                onChange={pickTemplate}
                options={DRIVER_ORDER.filter((d) => templates.some((x) => x.driver === d) && (!custom || HTTP_DRIVERS.has(d))).map((d) => ({
                  value: d,
                  label: t.kinds[d] ?? d,
                }))}
              />
            </Field>
          )}
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <Field label={t.id} htmlFor="pe-id" hint={isNew ? t.idHint : undefined}>
              <input
                id="pe-id"
                className="lg-input lg-num w-full"
                value={draft.id}
                disabled={!isNew}
                placeholder="my-llm"
                autoComplete="off"
                onChange={(ev) => {
                  setIdTouched(true);
                  patch({ id: ev.target.value.toLowerCase() });
                }}
              />
            </Field>
            <Field label={t.name} htmlFor="pe-name">
              <input
                id="pe-name"
                className="lg-input w-full"
                value={draft.displayName}
                placeholder={base?.display_name}
                onChange={(ev) => {
                  setNameTouched(true);
                  patch({ displayName: ev.target.value });
                }}
              />
            </Field>
          </div>

          {base?.local_account ? (
            <Note>{m.accounts.linked}</Note>
          ) : isWebsite ? null : !isCli ? (
            <Field label={t.endpoint} htmlFor="pe-endpoint" hint={t.endpointHint}>
              <input
                id="pe-endpoint"
                className="lg-input lg-num w-full"
                value={draft.endpoint}
                placeholder="https://…"
                autoComplete="off"
                onChange={(ev) => patch({ endpoint: ev.target.value })}
              />
            </Field>
          ) : (
            <>
              <Field label={t.command} htmlFor="pe-command" hint={t.commandHint}>
                <input
                  id="pe-command"
                  className="lg-input lg-num w-full"
                  value={draft.command}
                  placeholder={
                    draft.driver === "claude_code"
                      ? "claude"
                      : draft.driver === "grok_acp"
                      ? "grok"
                      : draft.driver === "codebuddy_acp"
                        ? "codebuddy"
                        : draft.driver === "pi_rpc"
                          ? "pi"
                          : draft.driver === "omp_rpc"
                            ? "omp"
                            : draft.driver === "agy_acp"
                            ? "agy"
                            : "codex"
                  }
                  autoComplete="off"
                  onChange={(ev) => patch({ command: ev.target.value })}
                />
              </Field>
              <Field label={t.dataDir} htmlFor="pe-data-dir" hint={t.dataDirHint}>
                <input
                  id="pe-data-dir"
                  className="lg-input lg-num w-full"
                  value={draft.dataDir}
                  placeholder={
                    (base?.cli_default_state ? t.cliDefaultState : null) ??
                    resolvedDataDir ??
                    (draft.id.trim() && draft.id.trim() !== activeTemplate?.suggested_id
                      ? `~/.liftgate/providers/${draft.id.trim()}`
                      : (activeTemplate?.default_data_dir ?? "~/.liftgate/providers/<id>"))
                  }
                  autoComplete="off"
                  onChange={(ev) => patch({ dataDir: ev.target.value })}
                />
              </Field>
              {(draft.driver === "agy_acp" || draft.driver === "codex_app_server") &&
                codexServer(draft) === "" &&
                (draft.dataDir.trim() !== "" ||
                  resolvedDataDir !== null ||
                  (isNew && (activeTemplate?.uses_isolated_state_dir ?? false))) && (
                  <Note>
                    <span className="[overflow-wrap:anywhere]">
                      {t.isolatedSignInHint(
                        <code>
                          {loginCommand(draft.id.trim() || "<id>", draft.driver, true)}
                        </code>,
                      )}
                    </span>
                  </Note>
                )}
              {isCodex && (
                <Field label={t.endpoint} htmlFor="pe-endpoint" hint={t.codexEndpointHint}>
                  <input
                    id="pe-endpoint"
                    className="lg-input lg-num w-full"
                    value={draft.endpoint}
                    placeholder="https://api.openai.com/v1"
                    autoComplete="off"
                    onChange={(ev) => patch(withEndpoint(base, isNew, draft, ev.target.value))}
                  />
                </Field>
              )}
            </>
          )}

          {draft.driver === "claude_code" && (
            <>
              <SwitchRow title={t.claudeCodeMode} checked={draft.codeMode} onChange={(codeMode) => patch({ codeMode })} />
              <Note>{t.claudeSetup}</Note>
            </>
          )}
          {!base?.local_account && draft.driver !== "claude_code" && <div className="flex flex-col gap-2">
            <span className="lg-label">{t.auth}</span>
            <Segmented<AuthKind>
              ariaLabel={t.auth}
              value={draft.authKind}
              onChange={(authKind) => patch({ authKind })}
              options={[
                { value: "stored", label: t.authStored },
                { value: "env", label: t.authEnv },
                { value: "none", label: t.authNone },
              ]}
            />
            {draft.authKind === "stored" && (
              <>
                <input
                  type="password"
                  className="lg-input lg-num w-full"
                  value={draft.apiKey}
                  autoComplete="new-password"
                  placeholder={hasStoredKey ? t.apiKeyKeep : t.apiKeyNew}
                  aria-label={t.authStored}
                  onChange={(ev) => patch({ apiKey: ev.target.value, clearKey: false })}
                />
                {hasStoredKey && (
                  <label className="flex items-center gap-2 text-[12px] text-fg-3">
                    <input
                      type="checkbox"
                      checked={draft.clearKey}
                      onChange={(ev) => patch({ clearKey: ev.target.checked, apiKey: "" })}
                    />
                    {t.clearKey}
                  </label>
                )}
              </>
            )}
            {draft.authKind === "env" && (
              <input
                className="lg-input lg-num w-full"
                value={draft.envVar}
                placeholder="OPENAI_API_KEY"
                aria-label={t.envVar}
                autoComplete="off"
                onChange={(ev) => patch({ envVar: ev.target.value })}
              />
            )}
            {isNew && isHttp && <p className="lg-hint m-0">{t.ownKeyHint}</p>}
          </div>}

          <SwitchRow title={t.enabled} checked={draft.enabled} onChange={(enabled) => patch({ enabled })} />
          {draft.driver === "grok_bot" && (
            <SwitchRow
              title={t.nativeChat}
              checked={draft.nativeChat}
              onChange={(nativeChat) => patch({ nativeChat })}
            />
          )}
          </>
          )}

          {tab === "models" && (
          <>
          <div className="flex flex-col gap-2">
            <datalist id={modelListId}>
              {catalog.map((model) => (
                <option key={model.id} value={model.id}>
                  {model.display_name}
                </option>
              ))}
            </datalist>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              {(
                [
                  ["defaultModel", t.defaultModel],
                  ["fastModel", t.fastModel],
                  ["titleModel", t.titleModel],
                ] as const
              ).map(([key, label]) => (
                <Field key={key} label={label} htmlFor={`pe-${key}`}>
                  <input
                    id={`pe-${key}`}
                    className="lg-input lg-num w-full"
                    list={modelListId}
                    value={draft[key]}
                    autoComplete="off"
                    onChange={(ev) => patch({ [key]: ev.target.value } as Partial<Draft>)}
                  />
                </Field>
              ))}
            </div>
            <p className="lg-hint m-0">{t.modelsHint(catalog.length)}</p>
          </div>
          <div className="flex flex-col gap-2">
            <span className="lg-label">{t.limitsTitle}</span>
            <ModelLimitsEditor
              catalog={catalog}
              defaults={limitDefaults}
              drafts={limitDrafts}
              onChange={(id, p) =>
                setLimitDrafts((prev) => {
                  const cur = prev[id];
                  return cur ? { ...prev, [id]: { ...cur, ...p } } : prev;
                })
              }
              t={t}
            />
          </div>
          </>
          )}

          {tab === "advanced" && (
          <>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div className="flex flex-col gap-2">
              <span className="lg-label">{t.proxy}</span>
              <Select
                ariaLabel={t.proxy}
                value={draft.proxy}
                onChange={(proxy) => patch({ proxy })}
                options={[
                  { value: "default", label: t.proxyInherit },
                  { value: "direct", label: t.proxyDirect },
                  ...savedProxies.map((px) => ({ value: `saved:${px.id}`, label: px.name })),
                  ...(draft.proxy.startsWith("saved:") &&
                  !savedProxies.some((px) => `saved:${px.id}` === draft.proxy)
                    ? [{ value: draft.proxy, label: draft.proxy.slice("saved:".length) }]
                    : []),
                  { value: "url", label: t.proxyCustom },
                ]}
              />
              {draft.proxy === "url" && (
                <input
                  className="lg-input lg-num w-full"
                  value={draft.proxyUrl}
                  placeholder="http://127.0.0.1:7890"
                  aria-label={t.proxyCustom}
                  onChange={(ev) => patch({ proxyUrl: ev.target.value })}
                />
              )}
            </div>
            <div className="flex flex-col gap-2">
              <span className="lg-label">{t.optimization}</span>
              <Segmented<OptChoice>
                ariaLabel={t.optimization}
                value={draft.opt}
                onChange={(opt) => patch({ opt })}
                options={[
                  { value: "inherit", label: t.optInherit },
                  { value: "optimized", label: m.providers.optModes.optimized },
                  { value: "passthrough", label: m.providers.optModes.passthrough },
                ]}
              />
            </div>
          </div>

          {hasEndpoint && (
            <div className="flex flex-col gap-2.5">
              <span className="lg-label">{t.capabilities}</span>
              <CapabilityOverride
                title={t.nativeSearch}
                hint={t.nativeSearchHint}
                value={draft.nativeSearch}
                change={(nativeSearch) => patch({ nativeSearch })}
              />
              {draft.driver === "openai_responses" && (
                <CapabilityOverride
                  title={t.freeform}
                  value={draft.freeform}
                  change={(freeform) => patch({ freeform })}
                />
              )}
            </div>
          )}

          {isCli && !hasEndpoint && <p className="lg-hint m-0">{t.capabilitiesCli}</p>}
          </>
          )}

          {(issue || error) && (
            <Note tone="err" icon={<CircleAlert />}>
              <span className="inline-flex flex-wrap items-center gap-2">
                {error ?? issue?.text}
                {!error && issue && issue.tab !== tab && (
                  <Button size="sm" variant="ghost" onClick={() => setTab(issue.tab)}>
                    {t.goFix}
                  </Button>
                )}
              </span>
            </Note>
          )}
          {probe && (
            <Note tone={probe.ok ? "ok" : "err"} icon={probe.ok ? <CircleCheck /> : <CircleAlert />}>
              {probe.ok
                ? m.providers.testOk(Math.round(probe.latency_ms), probe.models_discovered ?? null)
                : `${m.providers.testFail(probe.kind)} — ${probe.error}`}
            </Note>
          )}

          <div className="sticky bottom-0 flex flex-wrap justify-end gap-2 bg-surface pt-2">
            {!isNew && reset && (
              <span className="mr-auto">
                <ConfirmButton
                  label={m.providers.resetBuiltin}
                  confirmLabel={m.providers.confirmReset}
                  icon={<RotateCcw />}
                  disabled={busy}
                  onConfirm={reset}
                />
              </span>
            )}
            <Button type="button" variant="ghost" onClick={onClose}>
              {t.cancel}
            </Button>
            <Button type="button" disabled={busy || validation !== null} title={validation ?? undefined} onClick={() => void save(true)}>
              <Play />
              {busy ? t.saving : t.saveAndTest}
            </Button>
            <Button type="submit" variant="primary" disabled={busy || validation !== null} title={validation ?? undefined}>
              <Save />
              {busy ? t.saving : t.save}
            </Button>
          </div>
        </form>
      )}
    </Modal>
  );
}
