// The page the scripts of a site work on: one tab in the background, in a group that says whose it
// is. A site sees one job at a time, as it would from a person. Loading the page takes seconds and
// asks a lot of the site, so it is kept for a while.

const KEEP = 5 * 60 * 1000;

/** @type {Map<object, Page>} by site */
const pages = new Map();
/** For each site, settles once its page is free. */
const lines = new Map();
/** Pages of an earlier life of this script are closed: what they were doing is not known. */
const cleared = chrome.storage.session.get("tabs").then(async ({ tabs = [] }) => {
  await Promise.all(tabs.map((id) => chrome.tabs.remove(id).catch(() => {})));
});

/** Thrown to stop a script whose caller has gone. */
export const UNWANTED = Symbol("unwanted");

/** Why a script gives up, with a word its caller knows. */
export class Failure extends Error {
  constructor(kind, message) {
    super(message);
    this.kind = kind;
  }
}

export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const remember = () => chrome.storage.session.set({ tabs: [...pages.values()].map((page) => page.tab) });

export class Page {
  /** @param {{ start: string, script: string }} site */
  constructor(site, tab) {
    this.site = site;
    this.tab = tab.id;
    this.busy = true;
    this.used = Date.now();
    /** Set by a script: what is left to do on the page once its caller has the result. */
    this.after = null;
  }

  /** Calls a function of the site's page script. */
  async do(name, ...args) {
    const target = { tabId: this.tab };
    const call = () => chrome.scripting.executeScript({
      target,
      args: [name, args],
      func: async (name, args) => (globalThis.liftgate ? { value: (await globalThis.liftgate[name](...args)) ?? null } : null),
    });
    let result;
    try {
      [{ result }] = await call();
    } catch (error) {
      throw await this.away(error);
    }
    if (!result) {
      await chrome.scripting.executeScript({ target, files: [this.site.script] });
      [{ result }] = await call();
    }
    if (!result) throw new Error(`the page did not run ${name}`);
    return result.value;
  }

  /** Says where the page went when its script cannot run there: a sign-in, a check or no page at all. */
  async away(error) {
    const { frameTree } = await chrome.debugger.sendCommand({ tabId: this.tab }, "Page.getFrameTree").catch(() => ({}));
    const url = URL.parse(frameTree?.frame.url ?? "");
    const at = frameTree?.frame.unreachableUrl ? "a page that did not load" : url && url.host + url.pathname;
    return at ? new Failure("away", `the page is at ${at}`) : error;
  }

  /** Repeats a call until its value satisfies `test`, for `ms` at most. */
  async until(ms, call, test = Boolean, step = 100) {
    const end = Date.now() + ms;
    for (;;) {
      const value = await call();
      if (test(value)) return value;
      if (Date.now() > end) return null;
      await sleep(step);
    }
  }

  async load(url = this.site.start) {
    const run = (func) => chrome.scripting.executeScript({ target: { tabId: this.tab }, func });
    await run(() => (globalThis.leaving = true)).catch(() => {});
    await chrome.tabs.update(this.tab, { url });
    await this.loaded(() => run(() => !globalThis.leaving));
  }

  /**
   * Waits until scripts run on the new page. The browser says it is complete only once its last
   * image is there, which can take half a minute, or when it is one they may not run on.
   */
  async loaded(run = () => chrome.scripting.executeScript({ target: { tabId: this.tab }, func: () => true })) {
    await sleep(300);
    await this.until(30_000, async () => {
      if ((await chrome.tabs.get(this.tab)).status === "complete") return true;
      const [{ result }] = await run().catch(() => [{}]);
      return result;
    });
  }

  async close() {
    if (pages.get(this.site) === this) pages.delete(this.site);
    await remember();
    await chrome.tabs.remove(this.tab).catch(() => {});
  }
}

async function open(site) {
  const [window] = await chrome.windows.getAll({ windowTypes: ["normal"] });
  // A browser without a window gets one, behind the others.
  const tab = window
    ? await chrome.tabs.create({ url: site.start, active: false, windowId: window.id })
    : (await chrome.windows.create({ url: site.start, focused: false })).tabs[0];
  const page = new Page(site, tab);
  pages.set(site, page);
  try {
    await remember();
    await chrome.tabs.update(page.tab, { autoDiscardable: false, muted: true });
    await gather(tab);
    await enliven(page.tab);
    await page.loaded();
  } catch (error) {
    await page.close();
    throw error;
  }
  return page;
}

/**
 * Lets a tab in the background run like the one in front. Browsers slow the others down, to a step a
 * second and less, and never draw them: a page then answers late or not at all. This is what the
 * developer tools call emulating a focused page. The browser says that the extension debugs it.
 */
async function enliven(tabId) {
  const target = { tabId };
  await chrome.debugger.attach(target, "1.3");
  await chrome.debugger.sendCommand(target, "Emulation.setFocusEmulationEnabled", { enabled: true });
}

/**
 * Puts the tab with the others of its window. The group stays unfolded: browsers freeze the tabs of
 * a folded one.
 */
async function gather(tab) {
  const [group] = await chrome.tabGroups.query({ title: "Liftgate", windowId: tab.windowId });
  const groupId = await chrome.tabs.group(group ? { tabIds: tab.id, groupId: group.id } : { tabIds: tab.id });
  await chrome.tabGroups.update(groupId, { title: "Liftgate", color: "blue", collapsed: false });
}

/** Runs `work` on the page of `site` once the jobs before it are done. */
export async function withPage(site, work) {
  const before = lines.get(site) ?? cleared;
  let leave;
  lines.set(site, new Promise((left) => (leave = left)));
  await before;
  let page;
  let kept = false;
  try {
    page = await current(site);
    page.busy = true;
    const value = await work(page);
    kept = true;
    return value;
  } catch (error) {
    // Nothing went wrong on the page.
    kept = error === UNWANTED;
    throw error;
  } finally {
    // The caller has its result before the page is tidied up.
    if (page) release(page, kept).finally(leave);
    else leave();
  }
}

async function current(site) {
  const page = pages.get(site);
  if (!page) return open(site);
  if (await chrome.tabs.get(page.tab).catch(() => null)) return page;
  await page.close();
  return open(site);
}

async function release(page, kept) {
  try {
    await page.after?.();
  } catch {
    kept = false;
  }
  page.after = null;
  page.used = Date.now();
  page.busy = false;
  // After a failure the page may be in any state.
  if (!kept) await page.close();
}

// The person ended it on the browser's own bar. A page that cannot run properly is of no use.
chrome.debugger.onDetach.addListener(({ tabId }) => [...pages.values()].find((page) => page.tab === tabId)?.close());

/** Closes the pages nobody has used for a while. */
export async function tidy() {
  for (const page of [...pages.values()]) {
    if (!page.busy && Date.now() - page.used > KEEP) await page.close();
  }
}
