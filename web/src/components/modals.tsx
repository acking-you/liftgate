import * as React from "react";
import { useEffect, useMemo, useState } from "react";
import { Play, Square } from "lucide-react";
import { ProbeRunView } from "@/components/ProbeRunView";
import { InstanceSelect } from "@/components/providers/parts";
import { Modal } from "@/components/ui/dialog";
import { Button, Field, Segmented } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useResource } from "@/hooks/useResource";
import { useI18n } from "@/lib/i18n";
import { SIMPLE_PROMPT, startProbe, stopProbe, useProbeRun } from "@/lib/probes";
import { sortProviders } from "@/lib/provider";
import type { TaskProtocol } from "@/types/telemetry";

export function ConnectionModal({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}): React.JSX.Element {
  const { baseUrl, apiKey, updateConnection } = useGateway();
  const { m } = useI18n();
  const t = m.shell.connect;
  const [draftUrl, setDraftUrl] = useState(baseUrl);
  const [draftKey, setDraftKey] = useState(apiKey);

  useEffect(() => {
    if (open) {
      setDraftUrl(baseUrl);
      setDraftKey(apiKey);
    }
  }, [open, baseUrl, apiKey]);

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={t.title}
      description={t.description}
    >
      <form
        className="flex flex-col gap-3.5"
        onSubmit={(ev) => {
          ev.preventDefault();
          updateConnection(draftUrl, draftKey);
          onOpenChange(false);
        }}
      >
        <Field label={t.baseUrl} htmlFor="conn-base-url" hint={t.baseUrlHint}>
          <input
            id="conn-base-url"
            className="lg-input lg-num"
            placeholder="http://127.0.0.1:8787"
            value={draftUrl}
            onChange={(e) => setDraftUrl(e.target.value)}
          />
        </Field>
        <Field label="API Key" htmlFor="conn-api-key" hint={t.apiKeyHint}>
          <input
            id="conn-api-key"
            className="lg-input lg-num"
            type="password"
            autoComplete="off"
            placeholder={t.optional}
            value={draftKey}
            onChange={(e) => setDraftKey(e.target.value)}
          />
        </Field>
        <div className="flex justify-end gap-2 pt-1">
          <Button onClick={() => onOpenChange(false)}>{m.common.cancel}</Button>
          <Button type="submit" variant="primary">
            {t.saveReconnect}
          </Button>
        </div>
      </form>
    </Modal>
  );
}

/**
 * A probe with a prompt of your choosing, through any instance's own route and either API. The
 * answer streams in here; the turn keeps running when the dialog closes and is a task in the
 * Overview meanwhile.
 */
export function ProbeModal({
  open,
  onOpenChange,
  onOpenTask,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Opens the probe's gateway task in the Overview. */
  onOpenTask: (taskId: string) => void;
}): React.JSX.Element {
  const { client, snapshot, baseUrl } = useGateway();
  const { m } = useI18n();
  const t = m.shell.probeModal;
  // Nothing to sort or group while the dialog is closed.
  const providers = useMemo(() => (open ? sortProviders(snapshot?.providers ?? []) : []), [open, snapshot?.providers]);
  const [picked, setPicked] = useState<string | null>(null);
  const instance = providers.find((p) => p.id === picked) ?? providers.find((p) => p.active) ?? providers[0];
  const [model, setModel] = useState("");
  const [protocol, setProtocol] = useState<TaskProtocol>("openai_responses");
  const [prompt, setPrompt] = useState(SIMPLE_PROMPT);
  const [runId, setRunId] = useState<string | null>(null);
  const run = useProbeRun(runId);
  const models = useResource(
    open && instance?.enabled ? () => client.providerModels(instance.id) : null,
    `${baseUrl}|${client.demo}|probe-models|${instance?.id ?? ""}`,
  );
  const target = model.trim() || instance?.default_model || "";
  const running = run?.status === "running";

  const send = (): void => {
    if (!instance || target === "") return;
    setRunId(startProbe(client, { providerId: instance.id, model: target, protocol, prompt: prompt.trim() || SIMPLE_PROMPT }));
  };

  return (
    <Modal open={open} onOpenChange={onOpenChange} title={t.title} description={t.description} className="max-w-[600px]">
      <form
        className="flex flex-col gap-3.5"
        onSubmit={(ev) => {
          ev.preventDefault();
          if (!running) send();
        }}
      >
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <Field label={t.instance} htmlFor="probe-instance">
            <InstanceSelect
              id="probe-instance"
              providers={providers}
              value={instance?.id ?? ""}
              disableOff
              onChange={(id) => {
                setPicked(id);
                setModel("");
              }}
            />
          </Field>
          <Field label={t.model} htmlFor="probe-model">
            <input
              id="probe-model"
              className="lg-input lg-num w-full"
              list="probe-model-list"
              value={model}
              placeholder={instance?.default_model}
              autoComplete="off"
              onChange={(ev) => setModel(ev.target.value)}
            />
            <datalist id="probe-model-list">
              {(models.data ?? []).map((card) => (
                <option key={card.id} value={card.id}>
                  {card.name}
                </option>
              ))}
            </datalist>
          </Field>
        </div>
        <Segmented<TaskProtocol>
          ariaLabel={t.protocol}
          value={protocol}
          onChange={setProtocol}
          options={[
            { value: "openai_responses", label: "OpenAI /v1/responses" },
            { value: "anthropic_messages", label: "Anthropic /v1/messages" },
          ]}
        />
        <Field label={t.prompt} htmlFor="probe-prompt">
          <textarea
            id="probe-prompt"
            className="lg-input h-auto py-2"
            rows={2}
            value={prompt}
            onChange={(ev) => setPrompt(ev.target.value)}
          />
        </Field>
        {run && (
          <>
            <ProbeRunView run={run} onOpenTask={onOpenTask} />
            {running && <p className="lg-hint m-0">{m.shell.probeRun.background}</p>}
          </>
        )}
        <div className="flex justify-end gap-2 pt-1">
          <Button onClick={() => onOpenChange(false)}>{m.common.close}</Button>
          {running && run ? (
            <Button variant="primary" onClick={() => stopProbe(run.id)}>
              <Square />
              {m.shell.probeRun.stop}
            </Button>
          ) : (
            <Button type="submit" variant="primary" disabled={!instance?.enabled || target === ""}>
              <Play />
              {t.send}
            </Button>
          )}
        </div>
      </form>
    </Modal>
  );
}
