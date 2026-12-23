// Asks each paired gateway for jobs, runs them and reports on them. A request and a job belong to
// the pairing they began with, and end with it: nothing of theirs is sent under another one.

import { UNWANTED, closeAll, sleep } from "./pages.js";
import { forget, keyOf, onPairing, pairings } from "./pairings.js";
import { gemini } from "./sites/gemini.js";

const SITES = { gemini };
/** Tells a gateway when the browser has started this script anew, and its jobs are lost. */
const RUN = crypto.randomUUID();

/**
 * The gateways that are being asked: with which key, and what ends that.
 * @type {Map<string, { key: string, end: AbortController }>}
 */
const asked = new Map();

onPairing((origin, key) => {
  if (key) serve(origin, key);
  else asked.get(origin)?.end.abort();
});

export async function start() {
  for (const [origin, key] of await pairings()) serve(origin, key);
}

/** Whether the gateway at `origin` lets this browser in with a new `key`. It answers at once. */
export async function join(origin, key) {
  const answer = await post({ origin, key }, "next", self());
  return answer.ok;
}

async function serve(origin, key) {
  const now = asked.get(origin);
  if (now?.key === key && !now.end.signal.aborted) return;
  now?.end.abort();
  const end = new AbortController();
  asked.set(origin, { key, end });
  try {
    while (await ask({ origin, key, signal: end.signal }));
  } catch {
    // The gateway is not running, or the pairing ended. The next alarm tries what is still paired.
  } finally {
    if (asked.get(origin)?.end === end) asked.delete(origin);
  }
}

async function post({ origin, key, signal }, path, body) {
  const answer = await fetch(`${origin}/api/browser/${path}`, {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Liftgate-Browser": key },
    body: JSON.stringify(body),
    signal,
  });
  // The gateway paired another browser or ended the pairing.
  if (answer.status === 401) await forget(origin, key);
  return answer;
}

/** Whether the pairing `gateway` was asked under still stands. */
const stands = async ({ origin, key, signal }) => !signal.aborted && (await keyOf(origin)) === key;

/** One round. Whether to go on. */
async function ask(gateway) {
  const answer = await post(gateway, "next", self());
  if (answer.status === 200) {
    const job = await answer.json();
    if (await stands(gateway)) run(gateway, job);
  }
  return answer.ok;
}

async function run(gateway, job) {
  if (job.call === "reload") {
    await closeAll();
    return chrome.runtime.reload();
  }
  /** Whether the gateway still wants to hear. `null` when it did not say. */
  const say = async (news) => {
    if (!(await stands(gateway))) return false;
    try {
      const answer = await post(gateway, "report", { id: job.id, ...news });
      return answer.ok && (await answer.json()).wanted;
    } catch {
      return null;
    }
  };
  const tell = async (event) => {
    if (!(await say({ event }))) throw UNWANTED;
  };
  let last;
  try {
    last = { result: (await SITES[job.site][job.call](job.args, tell)) ?? null };
  } catch (error) {
    if (error === UNWANTED) return;
    last = { failure: { kind: error.kind ?? "", message: String(error.message ?? error) } };
  }
  // The caller waits for this one, so a gateway that does not answer is told again.
  for (let tries = 0; tries < 3 && (await say(last)) === null; tries += 1) await sleep(1000);
}

/** What this browser says about itself with every request. */
function self() {
  const { version_name } = chrome.runtime.getManifest();
  const build = version_name.match(/\((.*)\)/)?.[1] ?? version_name;
  const brands = navigator.userAgentData?.brands?.map(({ brand }) => brand) ?? [];
  const name = brands.find((brand) => !/Chromium|Not.?A.?Brand/i.test(brand)) ?? "Chromium";
  return { build, name, run: RUN };
}
