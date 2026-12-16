import * as React from "react";
import { useEffect, useMemo, useState } from "react";
import { ImagePlus, Play, Square, X } from "lucide-react";
import { ChatCompletionsUrls } from "@/components/ChatCompletionsUrls";
import { CopyButton } from "@/components/CopyButton";
import { ProbeRunView } from "@/components/ProbeRunView";
import { InstanceSelect } from "@/components/providers/parts";
import { Modal } from "@/components/ui/dialog";
import { Button, Field, Segmented, SwitchRow } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useResource } from "@/hooks/useResource";
import { CHAT_IMAGE_ACCEPT, isChatImage, readChatImage } from "@/lib/chat/images";
import { useI18n } from "@/lib/i18n";
import { SIMPLE_PROMPT, startProbe, stopProbe, useProbeRun } from "@/lib/probes";
import { sortProviders } from "@/lib/provider";
import type { ChatImage } from "@/types/chat";
import type { ProbeProtocol } from "@/types/telemetry";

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

/** Keep one screenshot batch in memory, large enough to test the ten-image retention policy. */
const MAX_PROBE_IMAGES = 16;

/**
 * A probe with a prompt of your choosing, through any instance's own route and client API. The
 * answer streams in here; the turn keeps running when the dialog closes and is a task in the
 * Overview meanwhile.
 */
export function ProbeModal({
  open,
  onOpenChange,
  protocol,
  onProtocolChange,
  onOpenTask,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  protocol: ProbeProtocol;
  onProtocolChange: (protocol: ProbeProtocol) => void;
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
  const chat = protocol === "openai_chat_completions";
  const [passthrough, setPassthrough] = useState(false);
  const picker = React.useRef<HTMLInputElement>(null);
  const [images, setImages] = useState<ChatImage[]>([]);
  const [reading, setReading] = useState(false);
  const [notice, setNotice] = useState("");
  const attach = m.chat.composer;
  const imageTarget = open && chat && instance ? `${client.origin}/${instance.id}` : null;
  useEffect(() => {
    setImages([]);
    setReading(false);
    setNotice("");
  }, [imageTarget]);
  const addImages = async (input: HTMLInputElement): Promise<void> => {
    const files = Array.from(input.files ?? []);
    input.value = "";
    if (files.some((file) => !isChatImage(file))) return setNotice(attach.unsupported);
    if (files.length + images.length > MAX_PROBE_IMAGES) return setNotice(attach.tooMany(MAX_PROBE_IMAGES));
    setNotice("");
    setReading(true);
    const batch: ChatImage[] = [];
    for (const file of files) {
      try {
        batch.push(await readChatImage(file));
      } catch {
        if (picker.current === input) {
          setNotice(attach.readFailed(file.name));
          setReading(false);
        }
        return;
      }
      // Changing the instance, leaving Chat or closing the dialog unmounts this picker.
      if (picker.current !== input) return;
    }
    setImages((prev) => [...prev, ...batch]);
    setReading(false);
  };
  const [prompt, setPrompt] = useState(SIMPLE_PROMPT);
  const [runId, setRunId] = useState<string | null>(null);
  const run = useProbeRun(runId);
  const models = useResource(
    open && instance?.enabled ? () => client.providerModels(instance.id) : null,
    `${baseUrl}|${client.demo}|probe-models|${instance?.id ?? ""}`,
  );
  const target = model.trim() || instance?.default_model || "";
  const running = run?.status === "running";
  const showResult = run && (running || (
    run.spec.protocol === protocol && run.spec.providerId === instance?.id &&
    run.spec.model === target && !!run.spec.passthrough === (chat && passthrough)
  ));

  const send = (): void => {
    if (!instance?.enabled || target === "" || reading) return;
    setRunId(startProbe(client, {
      providerId: instance.id,
      model: target,
      protocol,
      passthrough: chat && passthrough,
      imageUrls: chat ? images.map((image) => image.dataUrl) : undefined,
      prompt: prompt.trim() || SIMPLE_PROMPT,
    }));
    setImages([]);
    setNotice("");
  };

  return (
    <Modal open={open} onOpenChange={onOpenChange} title={t.title} description={t.description} className="max-w-[680px]">
      <form
        className="flex flex-col gap-3.5"
        onSubmit={(ev) => {
          ev.preventDefault();
          if (!running) send();
        }}
      >
        <div className="flex min-w-0 flex-col items-start gap-1.5 max-[360px]:[&_button]:px-[4px]">
          <Segmented<ProbeProtocol>
            ariaLabel={t.protocol}
            value={protocol}
            onChange={onProtocolChange}
            options={[
              { value: "openai_responses", label: "Responses" },
              { value: "openai_chat_completions", label: "Chat Completions" },
              { value: "anthropic_messages", label: "Messages" },
            ]}
          />
          <p className="lg-hint m-0">
            {chat ? t.chatTask : protocol === "openai_responses" ? "OpenAI · /v1/responses" : "Anthropic · /v1/messages"}
          </p>
        </div>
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
            <div className="flex items-center gap-1">
              <input
                id="probe-model"
                className="lg-input lg-num min-w-0 flex-1"
                list="probe-model-list"
                value={model}
                placeholder={instance?.default_model}
                autoComplete="off"
                onChange={(ev) => setModel(ev.target.value)}
              />
              {chat && target && <CopyButton key={target} value={target} title={m.infra.models.copyId} />}
            </div>
            <datalist id="probe-model-list">
              {(models.data ?? []).map((card) => (
                <option key={card.id} value={card.id}>
                  {card.name}
                </option>
              ))}
            </datalist>
          </Field>
        </div>
        {chat && instance && (
          <div className="flex min-w-0 flex-col gap-2.5">
            <ChatCompletionsUrls providerId={instance.id} passthrough={passthrough} />
            <SwitchRow
              title={t.passthrough}
              hint={t.passthroughHint}
              checked={passthrough}
              onChange={setPassthrough}
            />
          </div>
        )}
        <Field label={t.prompt} htmlFor="probe-prompt">
          <textarea
            id="probe-prompt"
            className="lg-input h-auto py-2"
            rows={2}
            value={prompt}
            onChange={(ev) => setPrompt(ev.target.value)}
          />
        </Field>
        {imageTarget && (
          <div className="flex min-w-0 flex-col gap-1">
            <input key={imageTarget} ref={picker} type="file" hidden multiple accept={CHAT_IMAGE_ACCEPT}
              onChange={(ev) => void addImages(ev.currentTarget)} />
            <div className="flex flex-wrap items-center gap-2">
              <Button size="sm" disabled={reading || running} onClick={() => picker.current?.click()}>
                <ImagePlus />{reading ? m.common.loading : attach.attach}
              </Button>
              {images.length > 0 && <span className="lg-hint">{m.shell.probeRun.images(images.length)}</span>}
              {notice && <span className="text-xs break-all text-err" role="alert">{notice}</span>}
            </div>
            {images.length > 0 && (
              <div className="lg-chat-attachments">
                {images.map((image) => (
                  <span className="lg-chat-attachment" key={image.id}>
                    <img src={image.dataUrl} alt={image.name} />
                    <button type="button" className="lg-chat-attachment-x" aria-label={attach.remove(image.name)}
                      onClick={() => setImages((prev) => prev.filter((i) => i.id !== image.id))}>
                      <X />
                    </button>
                  </span>
                ))}
              </div>
            )}
          </div>
        )}
        {showResult && (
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
            <Button type="submit" variant="primary" disabled={!instance?.enabled || target === "" || reading}>
              <Play />
              {t.send}
            </Button>
          )}
        </div>
      </form>
    </Modal>
  );
}
