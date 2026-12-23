import type * as React from "react";
import { useEffect, useRef, useState } from "react";
import { CircleAlert, Globe, LoaderCircle } from "lucide-react";
import { CopyButton } from "@/components/CopyButton";
import { Button, Note } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useResource } from "@/hooks/useResource";
import { canUseExtension, extensionsPage, isExtensionReady, pairExtension } from "@/lib/extension";
import { useI18n } from "@/lib/i18n";

/** What the person does, in order. */
function Steps({ items }: { items: readonly React.ReactNode[] }): React.JSX.Element {
  return (
    <ol className="m-0 flex list-none flex-col gap-2.5 rounded-xl border border-line-strong bg-sunken/60 p-3">
      {items.map((item, idx) => (
        <li key={idx} className="flex items-start gap-2.5 text-[12.5px] text-fg-1">
          <span className="lg-num mt-px inline-grid size-5 shrink-0 place-items-center rounded-full bg-accent-soft text-[11px] font-semibold text-accent">
            {idx + 1}
          </span>
          <span className="min-w-0 flex-1">{item}</span>
        </li>
      ))}
    </ol>
  );
}

function Copied({ text }: { text: string }): React.JSX.Element {
  return (
    <span className="mt-1 flex items-center gap-1.5">
      <code className="lg-num min-w-0 truncate" title={text}>{text}</code>
      <CopyButton value={text} title={text} />
    </span>
  );
}

/**
 * Connects the browser this page is open in, for a provider that works on a website: guides through
 * installing the extension once, then pairs it and goes on with `onConnected`.
 */
export function BrowserConnect({
  busy,
  error,
  onConnected,
  onCancel,
}: {
  busy: boolean;
  error: string | null;
  onConnected: () => void;
  onCancel: () => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.providers.browser;
  const usable = client.demo || canUseExtension();
  const pairing = useResource(usable ? client.pairBrowser : null, client);
  const [ready, setReady] = useState(false);
  const [refused, setRefused] = useState(false);
  const [asking, setAsking] = useState(false);
  const open = useRef(true);
  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
    };
  }, []);
  useEffect(() => {
    if (!usable || ready) return;
    const look = () => void isExtensionReady().then((found) => found && setReady(true));
    look();
    const timer = window.setInterval(look, 1000);
    return () => window.clearInterval(timer);
  }, [usable, ready]);

  const connect = async (): Promise<void> => {
    if (!pairing.data) return;
    setRefused(false);
    setAsking(true);
    const paired = await pairExtension(pairing.data.key);
    // The person may have closed the dialog before they answered the browser.
    if (!open.current) return;
    setAsking(false);
    if (paired) return onConnected();
    setRefused(true);
    // Another page may have asked for a key since, which makes this one void.
    pairing.reload();
  };
  const problem = refused ? t.refused : error;
  return (
    <div className="mt-4 flex flex-col gap-4">
      <p className="m-0 text-[12.5px] text-fg-2">{t.intro}</p>
      {!usable ? (
        <Note tone="warn" icon={<CircleAlert />}>{t.unusable}</Note>
      ) : ready ? (
        <Steps items={t.connect} />
      ) : (
        <>
          <Steps
            items={[
              <>{t.openPage}<Copied text={extensionsPage()} /></>,
              t.developer,
              <>{t.load}{pairing.data?.folder && <Copied text={pairing.data.folder} />}</>,
            ]}
          />
          <p role="status" className="lg-hint m-0 flex items-center gap-1.5">
            <LoaderCircle className="size-3.5 animate-spin motion-reduce:animate-none" />
            {t.waiting}
          </p>
        </>
      )}
      {(problem ?? pairing.error) && (
        <Note tone="err" icon={<CircleAlert />}>{problem ?? String(pairing.error)}</Note>
      )}
      <div className="flex justify-end gap-2">
        <Button variant="ghost" onClick={onCancel}>{m.providers.editor.cancel}</Button>
        <Button variant="primary" disabled={!ready || busy || asking || pairing.refreshing || !pairing.data} onClick={() => void connect()}>
          {asking ? <LoaderCircle className="animate-spin motion-reduce:animate-none" /> : <Globe />}
          {asking ? t.asking : t.submit}
        </Button>
      </div>
    </div>
  );
}
