// The gateways this browser works for, each with the key it knows the browser by. Every pairing is
// an entry of its own, so that two changes at once do not undo each other.

const PREFIX = "gateway ";

/** @returns {Promise<[origin: string, key: string][]>} */
export async function pairings() {
  const entries = Object.entries(await chrome.storage.local.get(null));
  return entries.filter(([name]) => name.startsWith(PREFIX)).map(([name, key]) => [name.slice(PREFIX.length), key]);
}

export async function keyOf(origin) {
  return (await chrome.storage.local.get(PREFIX + origin))[PREFIX + origin];
}

/** Changes come one after the other, so that one that looks first is not overtaken. */
let last = Promise.resolve();
const inTurn = (change) => (last = last.then(change, change));

export const remember = (origin, key) => inTurn(() => chrome.storage.local.set({ [PREFIX + origin]: key }));

/** Ends the pairing with `origin`, or only the one of `key`. */
export const forget = (origin, key) =>
  inTurn(async () => {
    if (key === undefined || (await keyOf(origin)) === key) await chrome.storage.local.remove(PREFIX + origin);
  });

/** Tells `listener` the key a gateway has from now on, or none. */
export function onPairing(listener) {
  chrome.storage.onChanged.addListener((changes, area) => {
    if (area !== "local") return;
    for (const [name, { newValue }] of Object.entries(changes)) {
      if (name.startsWith(PREFIX)) listener(name.slice(PREFIX.length), newValue);
    }
  });
}
