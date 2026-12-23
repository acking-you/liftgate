// Asks each paired gateway for jobs, runs them and reports on them.

import { UNWANTED } from "./pages.js";
import { gemini } from "./sites/gemini.js";

const SITES = { gemini };

/** The gateways that are being asked. */
const served = new Set();

export async function start() {
  const { gateways = {} } = await chrome.storage.local.get("gateways");
  for (const origin of Object.keys(gateways)) serve(origin);
}

export async function serve(origin) {
  if (served.has(origin)) return;
  served.add(origin);
  try {
    while (await ask(origin));
  } catch {
    // The gateway is not running. The next alarm tries again.
  } finally {
    served.delete(origin);
  }
}

async function post(origin, path, body) {
  const { gateways = {} } = await chrome.storage.local.get("gateways");
  const key = gateways[origin] ?? "";
  const answer = await fetch(`${origin}/api/browser/${path}`, {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Liftgate-Browser": key },
    body: JSON.stringify(body),
  });
  // The gateway paired another extension or ended the pairing: this one stops asking.
  if (answer.status === 401) await unpair(origin, key);
  return answer;
}

/** Forgets `origin`, unless it has been paired anew with another key meanwhile. */
async function unpair(origin, key) {
  const { gateways = {} } = await chrome.storage.local.get("gateways");
  if (gateways[origin] !== key) return;
  delete gateways[origin];
  await chrome.storage.local.set({ gateways });
}

/** One round. Whether to go on. */
async function ask(origin) {
  const { version_name } = chrome.runtime.getManifest();
  const build = version_name.match(/\((.*)\)/)?.[1] ?? version_name;
  const answer = await post(origin, "next", { build, name: browserName() });
  if (answer.status === 200) run(origin, await answer.json());
  return answer.ok;
}

async function run(origin, job) {
  if (job.call === "reload") return chrome.runtime.reload();
  const say = async (news) => {
    const answer = await post(origin, "report", { id: job.id, ...news });
    return answer.ok && (await answer.json()).wanted;
  };
  const tell = async (event) => {
    if (!(await say({ event }))) throw UNWANTED;
  };
  try {
    const result = await SITES[job.site][job.call](job.args, tell);
    await say({ result: result ?? null });
  } catch (error) {
    if (error !== UNWANTED) await say({ failure: { kind: error.kind ?? "", message: String(error.message ?? error) } });
  }
}

function browserName() {
  const brands = navigator.userAgentData?.brands?.map(({ brand }) => brand) ?? [];
  return brands.find((brand) => !/Chromium|Not.?A.?Brand/i.test(brand)) ?? "Chromium";
}
