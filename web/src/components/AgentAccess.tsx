import * as React from "react";
import { useId, useMemo, useState } from "react";
import { ExternalLink } from "lucide-react";
import { ProseBlock } from "@/components/CodeBlock";
import { CopyButton, CopyRows } from "@/components/CopyButton";
import {
  Button,
  Card,
  EmptyState,
  KV,
  Loading,
  Note,
  Pill,
  SearchInput,
  Select,
  tabPanelProps,
  Tabs,
} from "@/components/ui";
import { useWebAccess } from "@/hooks/webAccess";
import { useGateway } from "@/hooks/gateway";
import { type Resource, useResource } from "@/hooks/useResource";
import { CONNECT_TABS, type ConnectTab, connectSnippets, filterOperations, operationTags, remoteTarget } from "@/lib/agents";
import { harnessMeta } from "@/lib/harness";
import { useI18n } from "@/lib/i18n";
import type { AgentGuide, GuideOperation } from "@/types/guide";

type AgentsText = ReturnType<typeof useI18n>["m"]["agents"];

const KIND_TONE: Record<string, "neutral" | "accent" | "warn" | "ok"> = {
  read: "neutral",
  draft: "accent",
  commit: "warn",
  immediate: "warn",
};

/** A value with a copy button, for the endpoint list. */
function Copyable({ value }: { value: string }): React.JSX.Element {
  return (
    <span className="inline-flex min-w-0 items-center gap-1">
      <code className="truncate">{value}</code>
      <CopyButton value={value} />
    </span>
  );
}

function DocLink({ href, children }: { href: string; children: React.ReactNode }): React.JSX.Element {
  return (
    <a className="inline-flex items-center gap-1 text-accent hover:underline" href={href} target="_blank" rel="noreferrer">
      {children} <ExternalLink className="size-3" aria-hidden="true" />
    </a>
  );
}

function ConnectCard({ base, keyed, t }: { base: string; keyed: boolean; t: AgentsText }): React.JSX.Element {
  const [tab, setTab] = useState<ConnectTab>("launcher");
  const snippets = useMemo(() => connectSnippets(base, keyed), [base, keyed]);
  return (
    <Card title={t.connect.title} sub={t.connect.sub}>
      <div className="flex flex-col gap-3">
        <Tabs<ConnectTab>
          ariaLabel={t.connect.aria}
          value={tab}
          onChange={setTab}
          tabs={CONNECT_TABS.map((value) => ({ value, label: t.connect.tab[value] }))}
        />
        <p className="lg-hint m-0">{t.connect.hint[tab]}</p>
        {tab === "launcher" ? (
          <CopyRows
            labelClassName="w-36"
            rows={snippets.launcher.map(({ title, text }) => [harnessMeta(title).label, text] as const)}
          />
        ) : (
          snippets[tab].map(({ title, text }) => (
            <ProseBlock key={title} text={text} title={title ? <code>{title}</code> : t.connect.terminal} maxHeight={null} />
          ))
        )}
      </div>
    </Card>
  );
}

function EndpointsCard({
  guide,
  base,
  t,
  onOpenRouting,
}: {
  guide: AgentGuide;
  base: string;
  t: AgentsText;
  onOpenRouting: () => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const remote = useWebAccess() !== null;
  const { m } = useI18n();
  const routing = client.routing;
  const settings = useResource(routing ? () => routing.settings() : null, client);
  const commits = settings.data?.agent_commits;
  const e = t.endpoints;
  return (
    <Card title={e.title}>
      <KV
        mono={false}
        items={[
          [e.rest, <Copyable key="rest" value={base} />],
          [e.mcpHttp, <Copyable key="http" value={`${base}/mcp`} />],
          [e.mcpStdio, <Copyable key="stdio" value={remote ? `lg mcp --gateway ${remoteTarget()}` : guide.mcp.stdio} />],
          [
            e.docs,
            <span key="docs" className="inline-flex flex-wrap items-center gap-x-3 gap-y-1">
              <DocLink href={`${base}/api/guide`}>/api/guide</DocLink>
              <DocLink href={`${base}/api/openapi.json`}>OpenAPI</DocLink>
              <DocLink href={`${base}/llms.txt`}>llms.txt</DocLink>
            </span>,
          ],
          [e.auth, remote ? m.access.pairedAuth : guide.auth.required ? <code key="auth">{e.keyed}</code> : e.keyless],
          [
            e.commits,
            <span key="commits" className="inline-flex flex-wrap items-center gap-2" title={e.commitsHint}>
              {commits && (
                <Pill tone={commits === "direct" ? "neutral" : "accent"}>
                  {commits === "direct" ? e.commitsDirect : e.commitsReview}
                </Pill>
              )}
              <Button size="sm" variant="ghost" onClick={onOpenRouting}>
                {e.openRouting}
              </Button>
            </span>,
          ],
        ]}
      />
    </Card>
  );
}

function OperationsCard({ operations, t }: { operations: readonly GuideOperation[]; t: AgentsText }): React.JSX.Element {
  const [query, setQuery] = useState("");
  const [tag, setTag] = useState("");
  const tags = useMemo(() => operationTags(operations), [operations]);
  const shown = useMemo(() => filterOperations(operations, query, tag), [operations, query, tag]);
  const kindLabel = (kind: string): string => t.operations.kind[kind as keyof AgentsText["operations"]["kind"]] ?? kind;
  return (
    <Card
      flush
      title={t.operations.title}
      sub={t.operations.sub(operations.length, operations.filter((op) => op.mcp_tool).length)}
      actions={
        <>
          <Select
            ariaLabel={t.operations.tag}
            value={tag}
            onChange={setTag}
            options={[{ value: "", label: t.operations.allTags }, ...tags.map((value) => ({ value, label: value }))]}
          />
          <SearchInput value={query} onChange={setQuery} placeholder={t.operations.search} className="w-64 max-w-full" />
        </>
      }
    >
      {shown.length === 0 ? (
        <EmptyState title={t.operations.none} />
      ) : (
        <div className="lg-table-wrap">
          <table className="lg-table">
            <thead>
              <tr>
                <th>{t.operations.col.method}</th>
                <th>{t.operations.col.path}</th>
                <th className="hide-sm">{t.operations.col.tool}</th>
                <th>{t.operations.col.kind}</th>
                <th className="hide-sm">{t.operations.col.summary}</th>
              </tr>
            </thead>
            <tbody>
              {shown.map((op) => (
                <tr key={op.id}>
                  <td>
                    <code className="text-[11.5px] font-semibold text-fg-2">{op.method}</code>
                  </td>
                  <td>
                    <span className="inline-flex min-w-0 items-center gap-1">
                      <code className="text-[12px] [overflow-wrap:anywhere]">{op.path}</code>
                      <CopyButton value={`${op.method} ${op.path}`} />
                    </span>
                    {/* Narrow screens drop the summary column: it goes under the path. */}
                    <span className="block text-[12px] text-fg-3 min-[761px]:hidden">{op.summary}</span>
                  </td>
                  <td className="hide-sm">
                    <code className="text-[11.5px] text-fg-3">{op.mcp_tool ?? "—"}</code>
                  </td>
                  <td>
                    <span title={op.needs_commit ? t.operations.needsCommit : undefined}>
                      <Pill tone={KIND_TONE[op.kind] ?? "neutral"}>{kindLabel(op.kind)}</Pill>
                    </span>
                  </td>
                  <td className="hide-sm text-fg-2">{op.summary}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </Card>
  );
}

function TopicsCard({ guide, t }: { guide: AgentGuide; t: AgentsText }): React.JSX.Element {
  const { client } = useGateway();
  const [topic, setTopic] = useState(guide.topics[0]?.id ?? "");
  const key = useMemo(() => ({ client, topic }), [client, topic]);
  const body = useResource(topic ? () => client.guideTopic(topic) : null, key);
  return (
    <Card title={t.topics.title} sub={t.topics.sub}>
      <div className="grid gap-4 md:grid-cols-[200px_minmax(0,1fr)]">
        <ul className="m-0 flex list-none flex-row flex-wrap gap-1 p-0 md:flex-col md:flex-nowrap">
          {guide.topics.map((entry) => (
            <li key={entry.id}>
              <button
                type="button"
                aria-pressed={entry.id === topic}
                className={
                  entry.id === topic
                    ? "w-full rounded-md bg-hover px-2.5 py-1.5 text-left text-[12.5px] font-medium text-fg"
                    : "w-full rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-fg-2 hover:bg-hover"
                }
                title={entry.summary}
                onClick={() => setTopic(entry.id)}
              >
                {entry.title}
              </button>
            </li>
          ))}
        </ul>
        <div className="min-w-0">
          {body.data !== null ? (
            <ProseBlock text={body.data} title={<code>/api/guide/{topic}</code>} clipChars={40_000} maxHeight={560} />
          ) : body.error ? (
            <Note tone="err">{body.error}</Note>
          ) : (
            <Loading label={t.topics.loading} />
          )}
        </div>
      </div>
    </Card>
  );
}

/** What the guide tells every agent: its rules, common tasks as calls, and the topics. */
function GuidePage({ guide, t }: { guide: AgentGuide; t: AgentsText }): React.JSX.Element {
  return (
    <>
      <div className="grid gap-4 xl:grid-cols-2">
        <Card title={t.conventions.title} sub={t.conventions.sub}>
          <dl className="m-0 flex flex-col gap-3">
            {Object.entries(guide.conventions).map(([name, text]) => (
              <div key={name} className="min-w-0">
                <dt>
                  <code className="text-[11.5px] text-fg-3">{name}</code>
                </dt>
                <dd className="m-0 text-[12.5px] text-fg-2">{text}</dd>
              </div>
            ))}
          </dl>
        </Card>
        <Card title={t.workflows.title} sub={t.workflows.sub}>
          <ul className="m-0 flex list-none flex-col gap-4 p-0">
            {guide.workflows.map((flow) => (
              <li key={flow.id} className="min-w-0">
                <div className="mb-1.5 flex flex-wrap items-center gap-2">
                  <span className="text-[13px] font-medium text-fg">{flow.summary}</span>
                  {flow.topic && <Pill>{`${t.workflows.topic}: ${flow.topic}`}</Pill>}
                </div>
                <ProseBlock
                  text={flow.steps.map((step, i) => `${i + 1}. ${step}`).join("\n")}
                  title={<code>{flow.id}</code>}
                  maxHeight={null}
                />
              </li>
            ))}
          </ul>
        </Card>
      </div>
      <TopicsCard guide={guide} t={t} />
    </>
  );
}

/** The agent section's tabs; the first is the default, kept out of the URL. */
export const AGENT_TABS = ["connect", "operations", "guide"] as const;
export type AgentTab = (typeof AGENT_TABS)[number];

/** The tab a URL argument names, the first one when it names none. */
export function agentTabOf(arg: string | null): AgentTab {
  return AGENT_TABS.find((id) => id === arg) ?? "connect";
}

/**
 * How an agent connects to Liftgate, every operation it can call, and the guide it reads. URLs
 * use the origin the dashboard reaches the gateway at, which is right behind a proxy too (the
 * guide's own `base_url` is what the gateway saw in `Host`).
 */
export function AgentAccess({
  guide,
  tab,
  onTab,
  onOpenRouting,
}: {
  guide: Resource<AgentGuide>;
  tab: AgentTab;
  onTab: (tab: AgentTab) => void;
  onOpenRouting: () => void;
}): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.agents;
  const remote = useWebAccess() !== null;
  const tabsId = useId();

  if (guide.status === "unsupported") return <EmptyState title={t.unavailable} />;
  if (guide.status === "error" && !guide.data) return <Note tone="err">{guide.error}</Note>;
  const g = guide.data;
  if (!g) return <Loading />;

  const base = client.origin;
  return (
    <>
      <Tabs<AgentTab>
        ariaLabel={t.tabs.aria}
        idPrefix={tabsId}
        value={tab}
        onChange={onTab}
        tabs={[
          { value: "connect", label: t.tabs.connect },
          { value: "operations", label: t.tabs.operations, count: g.operations.length },
          { value: "guide", label: t.tabs.guide },
        ]}
      />
      <div className="lg-page" {...tabPanelProps(tabsId, tab)}>
        {tab === "connect" && (
          <>
            <div className="grid gap-4 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
              {remote ? (
                <Card title={t.connect.title} sub={m.access.launchHint}>
                  <CopyRows
                    labelClassName="w-28"
                    wrap
                    rows={connectSnippets(base, true).launcher.map(({ title, text }) =>
                      [harnessMeta(title).label, `${text} --remote ${remoteTarget()}`] as const)}
                  />
                </Card>
              ) : (
                <ConnectCard base={base} keyed={g.auth.required} t={t} />
              )}
              <EndpointsCard guide={g} base={base} t={t} onOpenRouting={onOpenRouting} />
            </div>
            {!remote && (
              <Card title={t.prompt.title} sub={t.prompt.sub}>
                <ProseBlock text={t.prompt.text(base, g.auth.required)} maxHeight={null} />
              </Card>
            )}
          </>
        )}
        {tab === "operations" && <OperationsCard operations={g.operations} t={t} />}
        {tab === "guide" && <GuidePage guide={g} t={t} />}
      </div>
    </>
  );
}
