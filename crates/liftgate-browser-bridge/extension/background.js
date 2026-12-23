// Pairs with the Liftgate gateways a person allows and works for them.

import { join, start } from "./gateway.js";
import { tidy } from "./pages.js";
import { keyOf, remember } from "./pairings.js";

// A dashboard on this computer asks: whether the extension is here, and to be paired.
chrome.runtime.onMessageExternal.addListener((message, sender, reply) => {
  if (message?.ask === "hello") {
    reply({ version: chrome.runtime.getManifest().version });
  } else if (message?.ask === "pair" && typeof message.key === "string") {
    pair(sender.origin, message.key).then((paired) => reply({ paired }), () => reply({ paired: false }));
    return true;
  }
});

async function pair(origin, key) {
  if ((await keyOf(origin)) !== key) {
    // A new key is a new pairing, also at an address that had one: another program may be there now.
    // The one before stays when the person or the gateway refuses.
    if (!(await isAllowed(origin)) || !(await join(origin, key))) return false;
    await remember(origin, key);
  }
  await start();
  return true;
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
