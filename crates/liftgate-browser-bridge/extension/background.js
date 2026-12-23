// Pairs with the Liftgate gateways a person allows and works for them.

import { serve, start } from "./gateway.js";
import { tidy } from "./pages.js";

// A dashboard on this computer asks: whether the extension is here, and to be paired.
chrome.runtime.onMessageExternal.addListener((message, sender, reply) => {
  if (message?.ask === "hello") {
    reply({ version: chrome.runtime.getManifest().version });
  } else if (message?.ask === "pair" && typeof message.key === "string") {
    pair(sender.origin, message.key).then(reply, () => reply({ paired: false }));
    return true;
  }
});

async function pair(origin, key) {
  const { gateways = {} } = await chrome.storage.local.get("gateways");
  if (!(origin in gateways) && !(await isAllowed(origin))) return { paired: false };
  await chrome.storage.local.set({ gateways: { ...gateways, [origin]: key } });
  serve(origin);
  return { paired: true };
}

/** Asks the person in a window of its own, which the page cannot cover or click. */
async function isAllowed(origin) {
  const url = `confirm.html?${new URLSearchParams({ origin })}`;
  const { id } = await chrome.windows.create({ url, type: "popup", width: 480, height: 380, focused: true });
  return new Promise((resolve) => {
    const answered = (message, sender) => {
      if (sender.tab?.windowId === id && message.answer) done(message.answer === "allow");
    };
    const closed = (closedId) => closedId === id && done(false);
    const done = (allow) => {
      chrome.runtime.onMessage.removeListener(answered);
      chrome.windows.onRemoved.removeListener(closed);
      resolve(allow);
    };
    chrome.runtime.onMessage.addListener(answered);
    chrome.windows.onRemoved.addListener(closed);
  });
}

// The browser ends an idle script. The alarm brings it back, for a gateway that was away.
chrome.alarms.create("wake", { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(() => {
  start();
  tidy();
});
chrome.runtime.onStartup.addListener(start);
chrome.runtime.onInstalled.addListener(start);
start();
