// The page the scripts of a site work on: one tab in the background, in a group that says whose it
// is. A site sees one job at a time, as it would from a person. Loading the page takes seconds and
// asks a lot of the site, so it is kept for a while.

const GROUP = "Liftgate";
const KEEP = 5 * 60 * 1000;
/**
 * How long a page may take for one step. A frozen one never answers, and one with a long chat on a
 * busy computer can stand still for half a minute.
 */
const STEP = 60_000;

/**
 * What a script works on: where a page starts, and the file with its functions.
 * @typedef {{ start: string, script: string }} Site
 */

/** @type {Map<Site, Page>} */
const pages = new Map();
/** For each site, settles once its page is free. */
const lines = new Map();
/**
 * Pages of an earlier life of this script are closed: what they were doing is not known, and
 * browsers freeze them, which can hold up a new one. This script can see the address of its sites'
 * tabs alone, so no other tab a person puts in the group is touched.
 */
const cleared = (async () => {
  const groups = await chrome.tabGroups.query({ title: GROUP });
  const tabs = (await Promise.all(groups.map(({ id }) => chrome.tabs.query({ groupId: id })))).flat();
  await remove(tabs.filter(({ url }) => url?.startsWith("https:")).map(({ id }) => id));
})().catch(() => {});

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

const remove = (tabs) => Promise.all(tabs.map((id) => chrome.tabs.remove(id).catch(() => {})));

/** The result of `work`, for `ms` at most. */
function within(ms, work) {
  let timer;
  const late = new Promise((_, fail) => {
    timer = setTimeout(() => fail(new Failure("page", "the page does not respond")), ms);
  });
  return Promise.race([work, late]).finally(() => clearTimeout(timer));
}

export class Page {
  /** @param {Site} site */
  constructor(site, tab) {
    this.site = site;
    this.tab = tab.id;
    this.busy = true;
    this.used = Date.now();
    /** Set by a script: what is left to do on the page once its caller has the result. */
    this.after = null;
  }

  async run(func, ...args) {
    const [{ result }] = await within(STEP, chrome.scripting.executeScript({ target: { tabId: this.tab }, args, func }));
    return result;
  }

  /** Calls a function of the site's page script. */
  async do(name, ...args) {
    const call = () => this.run(
      async (name, args) => (globalThis.liftgate ? { value: (await globalThis.liftgate[name](...args)) ?? null } : null),
      name,
      args,
    );
    let result;
    try {
      result = await call();
    } catch (error) {
      throw await this.away(error);
    }
    if (!result) {
      await within(STEP, chrome.scripting.executeScript({ target: { tabId: this.tab }, files: [this.site.script] }));
      result = await call();
    }
    if (!result) throw new Error(`the page did not run ${name}`);
    return result.value;
  }

  /** Says where the page went when its script cannot run there: a sign-in, a check or no page at all. */
  async away(error) {
    const { frameTree } = await chrome.debugger.sendCommand({ tabId: this.tab }, "Page.getFrameTree").catch(() => ({}));
    const { url = "", unreachableUrl } = frameTree?.frame ?? {};
    const at = unreachableUrl ? "a page that did not load" : url.replace(/^\w+:\/\/|[?#].*$/g, "");
    return at && !url.startsWith(new URL(this.site.start).origin) ? new Failure("away", `the page is at ${at}`) : error;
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
    await this.run(() => (globalThis.leaving = true)).catch(() => {});
    await chrome.tabs.update(this.tab, { url });
    await this.loaded();
  }

  /**
   * Waits until scripts run on the new page. The browser says it is complete only once its last
   * image is there, which can take half a minute, or when it is one they may not run on.
   */
  async loaded() {
    await sleep(300);
    await this.until(30_000, async () => {
      if ((await chrome.tabs.get(this.tab)).status === "complete") return true;
      return within(3000, this.run(() => !globalThis.leaving)).catch(() => false);
    });
  }

  async close() {
    if (pages.get(this.site) === this) pages.delete(this.site);
    await remove([this.tab]);
  }

  /** Leaves the tab to the person, who has begun to use it. */
  async leave() {
    if (pages.get(this.site) === this) pages.delete(this.site);
    await chrome.debugger.detach({ tabId: this.tab }).catch(() => {});
    await chrome.tabs.ungroup(this.tab).catch(() => {});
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
    await gather(tab);
    await chrome.tabs.update(page.tab, { autoDiscardable: false, muted: true });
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
  const [group] = await chrome.tabGroups.query({ title: GROUP, windowId: tab.windowId });
  const groupId = await chrome.tabs.group(group ? { tabIds: tab.id, groupId: group.id } : { tabIds: tab.id });
  await chrome.tabGroups.update(groupId, { title: GROUP, color: "blue", collapsed: false });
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

/** The page of `site`, or a new one when there is none, or the person went elsewhere on it. */
async function current(site) {
  const page = pages.get(site);
  if (!page) return open(site);
  page.busy = true;
  const tab = await chrome.tabs.get(page.tab).catch(() => null);
  if (tab?.url && new URL(tab.url).pathname === new URL(site.start).pathname) return page;
  await (tab ? page.leave() : page.close());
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
  if (!kept && pages.get(page.site) === page) await page.close();
}

// The person ended it on the browser's own bar. A page that cannot run properly is of no use.
chrome.debugger.onDetach.addListener(({ tabId }) => [...pages.values()].find((page) => page.tab === tabId)?.close());

/** Closes the pages nobody has used for a while. */
export async function tidy() {
  for (const page of [...pages.values()]) {
    if (!page.busy && Date.now() - page.used > KEEP) await page.close();
  }
}

/** Closes every page, before this script ends. */
export const closeAll = () => Promise.all([...pages.values()].map((page) => page.close()));
