import * as React from "react";
import { memo, useState } from "react";
import { ChevronRight, CircleAlert, RotateCcw } from "lucide-react";
import { ProviderActivity } from "@/components/ProviderActivity";
import { CopyButton } from "@/components/CopyButton";
import { Markdown } from "@/components/chat/Markdown";
import { Modal } from "@/components/ui/dialog";
import { formatCompact, formatDurationMs } from "@/lib/format";
import { useI18n } from "@/lib/i18n";
import type { ChatImage, ChatMessage as Message } from "@/types/chat";

function ImageThumbs({ images }: { images: readonly ChatImage[] }): React.JSX.Element {
  const { m } = useI18n();
  const [zoom, setZoom] = useState<ChatImage | null>(null);
  return (
    <>
      <div className="lg-chat-thumbs">
        {images.map((image) => (
          <button
            key={image.id}
            type="button"
            className="lg-chat-thumb"
            title={`${image.name} · ${image.width} × ${image.height}`}
            onClick={() => setZoom(image)}
          >
            <img src={image.dataUrl} alt={image.name || m.chat.message.image} loading="lazy" />
          </button>
        ))}
      </div>
      <Modal
        open={zoom !== null}
        onOpenChange={(open) => !open && setZoom(null)}
        title={zoom?.name || m.chat.message.image}
        description={zoom ? `${zoom.mediaType} · ${zoom.width} × ${zoom.height}` : undefined}
        className="lg-chat-zoom"
      >
        {zoom && <img className="lg-chat-zoom-img" src={zoom.dataUrl} alt={zoom.name || m.chat.message.image} />}
      </Modal>
    </>
  );
}

function Reasoning({ text, live }: { text: string; live: boolean }): React.JSX.Element {
  const { m } = useI18n();
  const [open, setOpen] = useState<boolean | null>(null);
  // Open while the model is still only thinking, unless the reader chose otherwise.
  const shown = open ?? live;
  return (
    <div className="lg-chat-reasoning" data-open={shown}>
      <button type="button" className="lg-chat-reasoning-head" aria-expanded={shown} onClick={() => setOpen(!shown)}>
        <ChevronRight />
        <span>{live ? m.chat.message.thinking : m.chat.message.thought}</span>
      </button>
      {shown && <div className="lg-chat-reasoning-body"><Markdown text={text} /></div>}
    </div>
  );
}

/** One message of a conversation: the user's as a bubble, a reply as formatted text. */
export const ChatMessage = memo(function ChatMessage({
  message,
  modelName,
  last,
  busy,
  onRegenerate,
}: {
  message: Message;
  /** The display name of the model that answered, when known. */
  modelName?: string;
  /** The conversation's last reply: it can be generated again. */
  last: boolean;
  /** A turn of this conversation is streaming. */
  busy: boolean;
  onRegenerate: () => void;
}): React.JSX.Element {
  const { m } = useI18n();
  const t = m.chat.message;

  if (message.role === "user") {
    return (
      <div className="lg-chat-row" data-role="user">
        <div className="lg-chat-user">
          {message.images && message.images.length > 0 && <ImageThumbs images={message.images} />}
          {message.text.trim() !== "" && <div className="lg-chat-bubble">{message.text}</div>}
        </div>
      </div>
    );
  }

  const streaming = message.status === "streaming";
  const reasoning = message.reasoning?.trim() ?? "";
  const hasText = message.text.trim() !== "";
  const target = message.target;
  const answeredBy = message.instance ?? target?.instance ?? null;
  const meta: string[] = [];
  if (target) meta.push(`${modelName ?? target.model}${answeredBy ? ` @ ${answeredBy}` : ""}`);
  if (message.firstTokenMs !== undefined) meta.push("TTFT " + formatDurationMs(message.firstTokenMs));
  if (message.usage) meta.push(t.tokens(formatCompact(message.usage.input), formatCompact(message.usage.output)));
  if (message.durationMs !== undefined && !streaming) meta.push(formatDurationMs(message.durationMs));

  return (
    <div className="lg-chat-row" data-role="assistant">
      <div className="lg-chat-reply">
        <ProviderActivity taskId={message.taskId} fallback={(message.searched || target?.search) && (
          <div className="mb-2 flex flex-wrap gap-2 text-xs text-fg-3">
            {message.queries?.map((query) => <span key={query} className="lg-tool-bit" data-kind="hosted">{query}</span>)}
          {message.searched ? m.chat.webActivity :
            streaming ? m.chat.enabled : m.chat.noneReported}
          </div>
        )} />
        {!!message.sources?.length && <div className="my-2 flex flex-wrap gap-2 text-xs text-fg-3">
          {message.sources.map((url, i) => <a key={url} className="text-accent" href={url} target="_blank" rel="noopener noreferrer" title={url}>
            {i + 1} · {new URL(url).hostname}
          </a>)}
        </div>}
        {reasoning !== "" && <Reasoning text={reasoning} live={streaming && !hasText} />}
        {hasText && <Markdown text={message.text} />}
        {streaming && !hasText && reasoning === "" && <div className="lg-chat-waiting">{t.waiting}</div>}
        {streaming && <span className="lg-chat-caret" aria-hidden="true" />}
        {message.status === "stopped" && <div className="lg-chat-note">{t.stoppedNote}</div>}
        {message.status === "incomplete" && (
          <div className="lg-chat-note" data-tone="warn">
            {t.incompleteNote(
              (message.incompleteReason && t.incompleteReasons[message.incompleteReason]) ||
                message.incompleteReason ||
                t.incompleteUnknown,
            )}
          </div>
        )}
        {message.status === "error" && (
          <div className="lg-chat-error" role="alert">
            <CircleAlert />
            <div className="min-w-0">
              <div className="font-medium">{t.errorTitle}</div>
              {message.error && <div className="lg-chat-error-text">{message.error}</div>}
            </div>
          </div>
        )}
        {message.previous && (
          <details className="my-2 rounded-lg border border-line px-3 py-2">
            <summary className="cursor-pointer text-xs text-fg-3">{m.chat.compare} · {message.previous.model}</summary>
            <Markdown text={message.previous.text} />
          </details>
        )}
        {!streaming && (
          <div className="lg-chat-meta">
            {meta.length > 0 && <span className="lg-num lg-clip">{meta.join(" · ")}</span>}
            {message.taskId && <a className="shrink-0 text-accent" href={"#/live/" + encodeURIComponent(message.taskId)} title={message.taskId}>
              {m.chat.inspect} ↗
            </a>}
            <span className="lg-chat-actions">
              {hasText && <CopyButton value={message.text} title={t.copy} />}
              {last && (
                <button
                  type="button"
                  className="lg-btn"
                  data-size="sm"
                  data-variant="ghost"
                  data-icon="true"
                  title={m.chat.tryAgain}
                  aria-label={message.status === "error" ? t.retry : t.regenerate}
                  disabled={busy}
                  onClick={onRegenerate}
                >
                  <RotateCcw />
                </button>
              )}
            </span>
          </div>
        )}
      </div>
    </div>
  );
});
