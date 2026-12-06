# Tuning your own routing

You are an agent running inside a harness that Liftgate routes. You can change how **your own session** is routed — move it to another instance, add a fallback for when an instance runs out of quota, change weights — without touching anyone else's routing, and without disturbing your requests while you edit.

## The rules

1. **Edit in a changeset; commit once, at the end.** Until you commit, your requests (including the ones you make while editing) are routed exactly as before.
2. **Simulate before you commit.** `simulate` shows which instance a request would reach and where it moves when instances fail.
3. **Commit with a message** saying what and why. The change reaches your session at its next user turn.
4. A session's tuned graph lives as long as the session, in memory. Save it as a graph (`save-as`) only when the person wants it kept.
5. If the person reviews agents' commits (`GET /api/routing/settings` → `agent_commits: review`), your commit answers `202` with `awaiting_review`: nothing changes until the person commits it. Tell them what you submitted; do not commit again.

## Step by step

```text
1  GET  /api/sessions/self                                   your session, its graph and bindings
2  GET  /api/instances                                       instances, readiness, cooldowns
3  POST /api/changesets   {"scope": {"session": "self"}}       → changeset id (cs_…) and your draft graph
4  POST /api/changesets/cs_…/ops   {"ops": [ … ]}             edit the draft (repeat as needed)
5  POST /api/changesets/cs_…/simulate
        {"model": "gpt-5.4", "failures": [{"instance": "openai", "error": "quota_exhausted"}]}
6  GET  /api/changesets/cs_…/diff                             what will change
7  POST /api/changesets/cs_…/commit  {"message": "fall back to anthropic when openai runs out"}
```

With MCP the same steps are the tools `liftgate_session_self`, `liftgate_instances_list`, `liftgate_changeset_open`, `liftgate_changeset_edit`, `liftgate_changeset_simulate`, `liftgate_changeset_diff`, `liftgate_changeset_commit`.

## Common edits (session scope: leave `route` out)

Move to another instance:

```json
{"ops": [{"op": "rebind", "instance": "codex"}]}
```

Fall back to another instance on quota or rate limits (your graph's root is a pool `root`):

```json
{"ops": [
  {"op": "wrap", "nodes": ["root"], "kind": "chain", "id": "tuned"},
  {"op": "add", "parent": "tuned",
   "node": {"kind": "pool", "when": {"errors": ["quota_exhausted", "rate_limited"]},
            "members": [{"kind": "instance", "instance": "anthropic"}]}}
]}
```

Prefer one instance for one model:

```json
{"ops": [{"op": "update", "node": "root.codex", "set": {"model_weights": {"gpt-5.4": 10}}}]}
```

Undo a batch: `POST /api/changesets/cs_…/undo`. Give up: `DELETE /api/changesets/cs_…`. Go back to the shared graph later: a changeset with `{"op": "reset_overlay"}`, committed. When the graph your copy was made from changes, `{"op": "rebase_overlay"}` makes your copy again on its new version.

Paste a piece the person saved: `GET /api/fragments` lists them, and `{"op": "paste", "library": "<name>", "axis": "vertical"}` adds one as a fallback stage.

With MCP, the resource `liftgate://sessions/self/route` is your session's routing at any moment (`liftgate_routing_settings` says whether your commits are reviewed).

## Do not

- Commit after every edit: batch the edits, then commit once.
- Change the configuration scope (other harnesses' and sessions' routing) unless the person asked for it.
- Expect a failover after the first byte: a stream that started stays on its instance.
