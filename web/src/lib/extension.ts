/** Liftgate's browser extension, through which a gateway works in the browser of the person. */

/** Follows from `key` in the extension's manifest. */
const EXTENSION_ID = "hofccnfgkffegfejnapkijjlifgengih";

interface Runtime {
  lastError?: unknown;
  sendMessage?: (id: string, message: unknown, reply: (answer: unknown) => void) => void;
}

const ask = <T>(question: { ask: "hello" } | { ask: "pair"; key: string }): Promise<T | null> =>
  new Promise((resolve) => {
    const runtime = (globalThis as { chrome?: { runtime?: Runtime } }).chrome?.runtime;
    if (!runtime?.sendMessage) resolve(null);
    // Without the extension the reply comes at once, with an error.
    else runtime.sendMessage(EXTENSION_ID, question, (answer) => resolve(runtime.lastError ? null : ((answer as T) ?? null)));
  });

/** Whether this browser can run it: Chrome, Edge and their kin, with the dashboard on this computer. */
export const canUseExtension = (): boolean =>
  /\bChrome\//.test(navigator.userAgent) && ["127.0.0.1", "localhost"].includes(location.hostname);

/** Where the browser lists its extensions. A page cannot link there. */
export const extensionsPage = (): string => (/\bEdg\//.test(navigator.userAgent) ? "edge://extensions" : "chrome://extensions");

export const isExtensionReady = async (): Promise<boolean> => (await ask({ ask: "hello" })) !== null;

/** Lets this gateway use the browser. The browser asks the person the first time. */
export const pairExtension = async (key: string): Promise<boolean> => (await ask<{ paired: boolean }>({ ask: "pair", key }))?.paired ?? false;
