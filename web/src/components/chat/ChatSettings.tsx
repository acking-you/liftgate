import * as React from "react";
import { useEffect, useState } from "react";
import { Trash2 } from "lucide-react";
import { Button, ConfirmButton, Field } from "@/components/ui";
import { Modal } from "@/components/ui/dialog";
import {
  CHAT_LIMITS,
  type ChatState,
  chatStorageBytes,
  clearConversations,
  updateChatSettings,
} from "@/lib/chat/store";
import { formatBytes } from "@/lib/format";
import { useI18n } from "@/lib/i18n";

/** Retention and the system prompt: how much this browser keeps, and what every turn starts with. */
export function ChatSettingsDialog({
  open,
  onOpenChange,
  state,
  onCleared,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  state: ChatState;
  onCleared: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.chat.settingsDialog;
  const [conversations, setConversations] = useState(String(state.settings.maxConversations));
  const [messages, setMessages] = useState(String(state.settings.maxMessages));
  const [system, setSystem] = useState(state.settings.systemPrompt);
  const [clearError, setClearError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setConversations(String(state.settings.maxConversations));
    setMessages(String(state.settings.maxMessages));
    setSystem(state.settings.systemPrompt);
    setClearError(null);
  }, [open, state.settings]);

  const save = (ev: React.FormEvent): void => {
    ev.preventDefault();
    const c = Number.parseInt(conversations, 10);
    const n = Number.parseInt(messages, 10);
    updateChatSettings({
      maxConversations: Number.isFinite(c) ? c : undefined,
      maxMessages: Number.isFinite(n) ? n : undefined,
      systemPrompt: system.trim(),
    });
    onOpenChange(false);
  };

  return (
    <Modal open={open} onOpenChange={onOpenChange} title={m.chat.settings} description={t.description}>
      <form className="mt-4 flex flex-col gap-4" onSubmit={save}>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field
            label={t.conversations}
            htmlFor="lg-chat-keep"
            hint={t.conversationsHint(CHAT_LIMITS.conversations.min, CHAT_LIMITS.conversations.max)}
          >
            <input
              id="lg-chat-keep"
              className="lg-input lg-num"
              type="number"
              inputMode="numeric"
              min={CHAT_LIMITS.conversations.min}
              max={CHAT_LIMITS.conversations.max}
              value={conversations}
              onChange={(ev) => setConversations(ev.target.value)}
            />
          </Field>
          <Field
            label={t.messages}
            htmlFor="lg-chat-msgs"
            hint={t.messagesHint(CHAT_LIMITS.messages.min, CHAT_LIMITS.messages.max)}
          >
            <input
              id="lg-chat-msgs"
              className="lg-input lg-num"
              type="number"
              inputMode="numeric"
              min={CHAT_LIMITS.messages.min}
              max={CHAT_LIMITS.messages.max}
              value={messages}
              onChange={(ev) => setMessages(ev.target.value)}
            />
          </Field>
        </div>
        <Field label={t.system} htmlFor="lg-chat-system" hint={t.systemHint}>
          <textarea
            id="lg-chat-system"
            className="lg-input lg-chat-system"
            rows={4}
            placeholder={t.systemPlaceholder}
            value={system}
            onChange={(ev) => setSystem(ev.target.value)}
          />
        </Field>
        <div className="flex flex-wrap items-center justify-between gap-3 border-t border-line pt-4">
          <div className="flex flex-col gap-2">
            <span className="text-[12px] text-fg-3">
              {t.used(formatBytes(chatStorageBytes(state.conversations)), state.conversations.length)}
            </span>
            <ConfirmButton
              label={t.clear}
              confirmLabel={t.clearConfirm}
              icon={<Trash2 />}
              disabled={!state.loaded || state.conversations.length === 0}
              onConfirm={() => {
                setClearError(null);
                clearConversations().then(onCleared, (err: unknown) =>
                  setClearError(m.chat.deleteFailed(err instanceof Error ? err.message : String(err))),
                );
              }}
            />
            {clearError && (
              <span className="max-w-[300px] text-[12px] text-err" role="alert">
                {clearError}
              </span>
            )}
          </div>
          <Button type="submit" variant="primary">
            {t.save}
          </Button>
        </div>
      </form>
    </Modal>
  );
}
