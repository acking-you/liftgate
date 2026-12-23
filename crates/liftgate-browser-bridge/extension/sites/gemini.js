// Works with the chat of gemini.google.com the way a person does: a message, a model from the
// menu, and the answer as it appears.

import { Failure, sleep, withPage } from "../pages.js";

/** In English, so that the menus read the same for everyone. */
const SITE = { start: "https://gemini.google.com/app?hl=en", script: "sites/gemini.page.js" };

/** How often a message is sent that the page gives back, and how long after. */
const MOST_SENDS = 2;
const RESEND = 10_000;
/**
 * How long nothing may change on the page before the chat is opened again. It can lose the line to
 * the server, which has the answer all the same. A model that thinks shows what it is at.
 */
const QUIET = 60_000;

/** The address of a chat. */
const CHAT = /^\/app\/\w+$/;

/** Works on the page, and says so when Google shows another in its place. */
async function onPage(work) {
  try {
    return await withPage(SITE, work);
  } catch (error) {
    if (error.kind !== "away") throw error;
    if (error.message.includes("accounts.google.com")) throw signedOut();
    // Never answered here. The gateway sends nothing more until the person has done it.
    if (error.message.includes("www.google.com/sorry")) {
      throw new Failure("check", "Google asks whether a person is using this browser. Open gemini.google.com in it and answer, then test the instance in Liftgate");
    }
    throw error;
  }
}

const signedOut = () => new Failure("signed_out", "this browser is not signed in to Gemini");

export const gemini = {
  /** Whether the browser is signed in, and what its model menu offers. */
  check: () => onPage(async (page) => {
    await ready(page);
    const open = await menu(page, ({ models }) => models.length > 0);
    await page.do("showMenu", false);
    return { models: open?.models ?? [] };
  }),

  /** The limits on Gemini's usage page. */
  usage: () => onPage(async (page) => {
    page.after = () => page.load();
    await page.load(new URL("/usage?hl=en", SITE.start).href);
    const limits = await page.until(15_000, () => page.do("limits"), Boolean, 250);
    if (!limits && (await page.do("state")).signedOut) throw signedOut();
    return limits;
  }),

  /**
   * Sends `prompt` in a chat of its own and tells the answer as `{ blocks }`, of which the last may
   * still change. `brief` is for a small task: a temporary chat, which is quick and chooses its
   * model itself.
   */
  turn: ({ prompt, model, level, brief }, tell) => onPage(async (page) => {
    await ready(page);
    await fresh(page);
    if (brief) await page.do("temporaryChat");
    else await choose(page, model, level);
    const chat = { path: null, sent: false };
    // Leaves the page as the next message needs it. The chat would only clutter the history.
    page.after = async () => {
      await page.do("stop");
      // One that was stopped early may be about to get its address.
      if (chat.sent && !brief) chat.path ??= (await page.until(5000, () => page.do("state"), ({ path }) => CHAT.test(path)))?.path;
      if (chat.path) await page.until(8000, () => page.do("remove", chat.path), Boolean, 250);
      await fresh(page);
    };
    return await answer(page, chat, prompt, tell);
  }),
};

async function ready(page) {
  // A cold start of the page can take more than ten seconds.
  const look = () => page.until(30_000, () => page.do("state"), ({ ready, signedOut }) => ready || signedOut);
  let state = await look();
  if (!state) {
    await page.load();
    state = await look();
  }
  if (!state) throw new Failure("page", "Gemini did not finish loading");
  if (state.signedOut) throw signedOut();
}

async function fresh(page) {
  const empty = ({ path, answers, ready, temporary }) => path === "/app" && !answers && !temporary && ready;
  if (empty(await page.do("state"))) return;
  await page.do("newChat");
  if (await page.until(3000, () => page.do("state"), empty)) return;
  await page.load();
  await ready(page);
}

/** Opens the model menu and waits until `test` holds of it. */
async function menu(page, test) {
  return page.until(5000, async () => {
    const open = await page.do("menu");
    if (!open.models.length) await page.do("showMenu", true);
    return open;
  }, test, 150);
}

async function choose(page, model, level) {
  const chosen = (items, name) => items.some((item) => item.chosen && item.name.toLowerCase() === name);
  const offered = (items, name) => items.some((item) => item.name.toLowerCase() === name);
  // The button names the model, and the level unless it is the lowest.
  const { mode } = await page.do("state");
  if (mode.replace(/\s/g, "").toLowerCase() === model + (level === "low" ? "" : level)) return;
  let open = await menu(page, ({ models }) => models.length > 0);
  if (!open) throw new Failure("page", "Gemini's model menu did not open");
  if (!offered(open.models, model)) {
    // A model that is used up shows when it is back in place of its name.
    const limit = open.models.find(({ name }) => /^limit /i.test(name));
    if (limit) throw new Failure("limit", `the account's limit for ${model} is used up: ${limit.name}`);
    throw new Failure("model", `Gemini offers this account no ${model}, only ${open.models.map(({ name }) => name).join(", ")}`);
  }
  if (!chosen(open.models, model)) {
    await page.do("chooseModel", model);
    await page.until(2000, () => page.do("menu"), ({ models }) => !models.length, 50);
    open = await menu(page, ({ models }) => chosen(models, model));
    if (!open) throw new Failure("page", `Gemini did not change to ${model}`);
  }
  await page.do("unfoldLevels");
  const levels = await page.until(1500, () => page.do("menu"), (open) => open.levels.length > 0, 50);
  // Some models think as they see fit.
  if (levels && offered(levels.levels, level) && !chosen(levels.levels, level)) {
    await page.do("chooseLevel", level);
    await page.until(2000, () => page.do("menu"), ({ models }) => !models.length, 50);
  }
  await page.do("showMenu", false);
}

/**
 * Sends `prompt` and tells the answer. `chat` learns the address of the chat this begins. The person
 * can use the tab meanwhile: a chat of theirs is neither read nor removed.
 */
async function answer(page, chat, prompt, tell) {
  // One press at a time: a page that is busy reacts late, and sends a message twice for two.
  const send = async () => {
    // Nobody may want it any more: getting here takes a while.
    await tell(null);
    for (let press = 0; press < 3; press += 1) {
      chat.sent = true;
      await page.until(5000, () => page.do("send"));
      if (await page.until(5000, () => page.do("sent"))) return;
    }
    throw new Failure("page", "Gemini did not take the message");
  };
  const { notice: old } = await page.do("answer");
  await page.do("write", prompt);
  await send();
  let sends = 1;
  let reopened = false;
  let last = "";
  let same = 0;
  let sign = "";
  let changed = Date.now();
  for (let round = 0; ; round += 1) {
    const now = await page.do("answer");
    if (!chat.path && CHAT.test(now.path) && now.answers <= 1) chat.path = now.path;
    if (now.path !== "/app" && now.path !== chat.path) {
      page.after = null;
      await page.leave();
      throw new Failure("page", "the tab Liftgate worked in was used for something else");
    }
    const text = JSON.stringify(now.blocks);
    if (text !== last) {
      last = text;
      same = 0;
      await tell({ blocks: now.blocks });
    } else {
      same += 1;
      // Also hears whether the answer is still wanted.
      if (round % 20 === 0) await tell(null);
    }
    if (sign !== now.sign) {
      sign = now.sign;
      changed = Date.now();
    }
    if (Date.now() - changed > QUIET) {
      if (reopened || now.blocks.length || !chat.path) throw new Failure("page", "Gemini stopped answering");
      reopened = true;
      await page.load(`${new URL(chat.path, SITE.start)}?hl=en`);
      changed = Date.now();
      same = 0;
    } else if (!now.busy && !now.answers && now.returned && same >= 4) {
      if (sends === MOST_SENDS) throw new Failure("page", now.notice || "Gemini could not send the message");
      sends += 1;
      same = 0;
      await sleep(RESEND);
      await send();
      changed = Date.now();
    } else if (!now.busy && now.blocks.length) {
      return { blocks: now.blocks };
    } else if (!now.busy && now.notice && now.notice !== old && same >= 4) {
      throw new Failure("refused", now.notice);
    }
    await sleep(120);
  }
}
