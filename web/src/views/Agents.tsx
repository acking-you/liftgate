import * as React from "react";
import { useMemo, useState } from "react";
import { ExternalLink } from "lucide-react";
import { ProseBlock } from "@/components/CodeBlock";
import { CopyButton } from "@/components/CopyButton";
import { Button, Card, EmptyState, KV, Loading, Note, Pill, SearchInput, Select, Tabs } from "@/components/ui";
import { useGateway } from "@/hooks/gateway";
import { useResource } from "@/hooks/useResource";
import { CONNECT_TABS, type ConnectTab, connectSnippets, filterOperations, operationTags } from "@/lib/agents";
import { useI18n } from "@/lib/i18n";
import type { AgentGuide, GuideOperation } from "@/types/guide";
import type { ViewProps } from "@/views/types";

type AgentsText = ReturnType<typeof useI18n>["m"]["agents"];

const KIND_TONE: Record<string, "neutral" | "accent" | "warn" | "ok"> = {
  read: "neutral",
  draft: "accent",
  commit: "warn",
  immediate: "warn",
};

/** A value with a copy button, for the facts list. */
function Copyable({ value, href }: { value: string; href?: string }): React.JSX.Element {
  return (
    <span className="inline-flex min-w-0 items-center gap-1">
      {href ? (
        <a className="truncate text-accent hover:underline" href={href} target="_blank" rel="noreferrer">
          {value}
        </a>
      ) : (
        <code className="truncate">{value}</code>
      )}
      <CopyButton value={value} />
    </span>
  );
}

function ConnectCard({ guide, t }: { guide: AgentGuide; t: AgentsText }): React.JSX.Element {
  const [tab, setTab] = useState<ConnectTab>("launcher");
  const snippets = useMemo(
    () => connectSnippets(guide.base_url, guide.mcp.endpoint, guide.auth.required),
    [guide.base_url, guide.mcp.endpoint, guide.auth.required],
  );
  const hint: Record<ConnectTab, string> = {
    launcher: t.connect.launcherHint,
    codex: t.connect.codexHint,
    claude: t.connect.claudeHint,
    opencode: t.connect.opencodeHint,
    json: t.connect.jsonHint,
    rest: t.connect.restHint,
  };
  return (
    <Card title={t.connect.title} sub={t.connect.sub}>
      <div className="flex flex-col gap-3">
        <Tabs<ConnectTab>
          ariaLabel={t.connect.aria}
          value={tab}
          onChange={setTab}
          tabs={CONNECT_TABS.map((value) => ({ value, label: t.connect[value] }))}
        />
        <p className="lg-hint m-0">{hint[tab]}</p>
        <ProseBlock text={snippets[tab]} title={t.connect[tab]} maxHeight={null} />
      </div>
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
      sub={t.operations.sub(operations.length)}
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
                  </td>
                  <td className="hide-sm">
                    <code className="text-[11.5px] text-fg-3">{op.mcp_tool}</code>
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
        <ul className="m-0 flex list-none flex-col gap-1 p-0">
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

/** How an agent connects to Liftgate, the rules it follows, and every operation it can call. */
export function AgentsView({ navigate }: ViewProps): React.JSX.Element {
  const { client } = useGateway();
  const { m } = useI18n();
  const t = m.agents;
  const routing = client.routing;
  const guide = useResource(() => client.guide(), client);
  const settings = useResource(routing ? () => routing.settings() : null, client);

  if (guide.status === "unsupported") return <EmptyState title={t.unavailable} />;
  if (guide.status === "error" && !guide.data) return <Note tone="err">{guide.error}</Note>;
  const g = guide.data;
  if (!g) return <Loading />;

  const commits = settings.data?.agent_commits;
  const prompt = t.prompt.text(g.base_url, g.auth.required);
  return (
    <>
      <Card title={t.title} sub={t.sub}>
        <KV
          mono={false}
          items={[
            [t.facts.rest, <Copyable key="rest" value={g.base_url} />],
            [t.facts.mcpHttp, <Copyable key="http" value={g.mcp.endpoint} />],
            [t.facts.mcpStdio, <Copyable key="stdio" value={g.mcp.stdio} />],
            [
              t.facts.docs,
              <span key="docs" className="inline-flex flex-wrap items-center gap-x-3 gap-y-1">
                <Copyable value={`${g.base_url}/api/guide`} href={`${g.base_url}/api/guide`} />
                <a className="inline-flex items-center gap-1 text-accent hover:underline" href={g.openapi} target="_blank" rel="noreferrer">
                  OpenAPI <ExternalLink className="size-3" />
                </a>
                <a className="inline-flex items-center gap-1 text-accent hover:underline" href={`${g.base_url}/llms.txt`} target="_blank" rel="noreferrer">
                  llms.txt <ExternalLink className="size-3" />
                </a>
              </span>,
            ],
            [t.facts.auth, g.auth.required ? t.keyed : g.auth.note],
            [
              t.facts.commits,
              <span key="commits" className="inline-flex flex-wrap items-center gap-2">
                {commits && (
                  <Pill tone={commits === "direct" ? "neutral" : "accent"}>
                    {commits === "direct" ? t.commitsDirect : t.commitsReview}
                  </Pill>
                )}
                <span className="text-[12px] text-fg-3">{t.commitsHint}</span>
                <Button size="sm" variant="ghost" onClick={() => navigate("routing")}>
                  {t.openRouting}
                </Button>
              </span>,
            ],
          ]}
        />
      </Card>

      <ConnectCard guide={g} t={t} />

      <Card title={t.prompt.title} sub={t.prompt.sub}>
        <ProseBlock text={prompt} title={t.prompt.title} maxHeight={null} />
      </Card>

      <div className="grid gap-4 xl:grid-cols-2">
        <Card title={t.conventions.title} sub={t.conventions.sub}>
          <dl className="m-0 flex flex-col gap-3">
            {Object.entries(g.conventions).map(([name, text]) => (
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
            {g.workflows.map((flow) => (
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

      <OperationsCard operations={g.operations} t={t} />
      <TopicsCard guide={g} t={t} />
    </>
  );
}
