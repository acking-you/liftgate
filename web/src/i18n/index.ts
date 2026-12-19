import access from "./access";
import accounts from "./accounts";
import assistant from "./assistant";
import agents from "./agents";
import cache from "./cache";
import catalog from "./catalog";
import chat from "./chat";
import common from "./common";
import context from "./context";
import infra from "./infra";
import host from "./host";
import live from "./live";
import overview from "./overview";
import providers from "./providers";
import proxies from "./proxies";
import resources from "./resources";
import routing from "./routing";
import scheduler from "./scheduler";
import shell from "./shell";
import tools from "./tools";
import usage from "./usage";

/** Every UI string, grouped by area. Chinese defines the shape every locale must fill. */
const zh = {
  common: common.zh,
  access: access.zh,
  accounts: accounts.zh,
  shell: shell.zh,
  overview: overview.zh,
  live: live.zh,
  usage: usage.zh,
  tools: tools.zh,
  catalog: catalog.zh,
  context: context.zh,
  cache: cache.zh,
  infra: infra.zh,
  host: host.zh,
  providers: providers.zh,
  proxies: proxies.zh,
  resources: resources.zh,
  routing: routing.zh,
  scheduler: scheduler.zh,
  agents: agents.zh,
  assistant: assistant.zh,
  chat: chat.zh,
};

export type Messages = typeof zh;

const en: Messages = {
  common: common.en,
  access: access.en,
  accounts: accounts.en,
  shell: shell.en,
  overview: overview.en,
  live: live.en,
  usage: usage.en,
  tools: tools.en,
  catalog: catalog.en,
  context: context.en,
  cache: cache.en,
  infra: infra.en,
  host: host.en,
  providers: providers.en,
  proxies: proxies.en,
  resources: resources.en,
  routing: routing.en,
  scheduler: scheduler.en,
  agents: agents.en,
  assistant: assistant.en,
  chat: chat.en,
};

export const catalogs: Record<"zh" | "en", Messages> = { zh, en };
