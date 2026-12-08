/* The agent guide (`GET /api/guide`): what an agent needs to drive Liftgate over REST or MCP. */

export type OperationKind = "read" | "draft" | "commit" | "immediate" | (string & {});

/** One HTTP operation, with the MCP tool that runs it. */
export interface GuideOperation {
  id: string;
  method: string;
  path: string;
  tag: string;
  /** `read` changes nothing; `draft` edits a changeset; `commit` and `immediate` change the gateway. */
  kind: OperationKind;
  summary: string;
  /** Absent for the operations only a person or the HTTP API may run. */
  mcp_tool?: string;
  /** The operation only stages a change that a commit applies. */
  needs_commit?: boolean;
}

export interface GuideTopic {
  id: string;
  title: string;
  summary: string;
  url: string;
}

/** A common task as the calls that do it. */
export interface GuideWorkflow {
  id: string;
  summary: string;
  steps: string[];
  topic?: string | null;
}

export interface AgentGuide {
  name: string;
  version: string;
  base_url: string;
  /** `header` on a keyed gateway, `note` on a keyless one. */
  auth: { required: boolean; header?: string; note?: string };
  /** Rules every agent should follow, by name (`draft_then_commit`, `author`, …). */
  conventions: Record<string, string>;
  topics: GuideTopic[];
  operations: GuideOperation[];
  workflows: GuideWorkflow[];
  mcp: { endpoint: string; stdio: string };
  openapi: string;
}
