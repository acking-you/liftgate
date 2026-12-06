# Changesets

A changeset is a draft. Nothing it holds affects routing until it is committed.

```http
POST /api/changesets            {"scope": "config"}                 → {"id": "cs_…", …}
POST /api/changesets            {"scope": {"session": "self"}}      → a session changeset
```

- **config** scope: graphs, the default graph, harness bindings. Kept on disk until committed or discarded (at most 32 open, 7 days).
- **session** scope: one session's own routing — its tuned copy of its graph, the graph it uses, its pins. Kept in memory; a session has at most one open changeset (opening again returns it).

## Edits

`POST /api/changesets/{id}/ops` with `{"ops": [...]}`. A batch applies in order, all or nothing; the answer is the draft with its validation report and what the batch did besides the obvious (`effects`: ids created, nodes dropped).

| op | fields | does |
|---|---|---|
| `create_route` | `id`, `name?`, `from?` (copy a graph), `root?` | a new graph (an empty pool by default) |
| `delete_route` | `id` | delete a graph no binding uses |
| `set_route` | `route`, `set: {name?, preferred?, on_unknown_model?, qualified?}`, `clear?` | graph settings |
| `add` | `route`, `parent`, `index?`, `node` | a member into a pool, a stage into a chain |
| `remove` | `route`, `node` | a node and everything under it |
| `move` | `route`, `node`, `parent`, `index?` | move a node |
| `update` | `route`, `node`, `set: {…node fields}`, `clear?: [field]` | weights, policies, conditions, model rules, optimization |
| `wrap` | `route`, `nodes`, `kind` (`pool`/`chain`), `id?` | group sibling nodes |
| `unwrap` | `route`, `node` | replace a pool or chain by its children |
| `paste` | `route`, `fragment`, `at?`, `axis` (`horizontal`/`vertical`/`inside`) | copies with new ids |
| `replace` | `route`, `document` | the whole graph |
| `set_default` | `route` | the default graph |
| `bind_harness` | `harness`, `route` (`null`: follow the default) | a harness's graph |
| `rebind` | `instance` (`null`: let the graph choose) | (session) move the session to an instance |
| `use_route` | `route` (`null`: the harness binding) | (session) run the session on another graph |
| `reset_overlay` | — | (session) drop the tuned copy |

In a session changeset, node edits (`add`, `update`, …) edit the session's own copy of its graph; leave `route` out.

New nodes need no `id`: one is generated (`n7`). A fragment for `paste` is `{"liftgate": "route-fragment", "version": 1, "nodes": [ … ]}`; weights and conditions travel with the nodes.

Example — add a fallback stage to the default graph:

```json
{"ops": [
  {"op": "wrap", "route": "default", "nodes": ["root"], "kind": "chain", "id": "main"},
  {"op": "add", "route": "default", "parent": "main",
   "node": {"kind": "pool", "when": {"errors": ["quota_exhausted"]},
            "members": [{"kind": "instance", "instance": "anthropic"}]}}
]}
```

`undo` / `redo` step through batches (50 kept).

## Checking

- `POST …/validate`: errors and warnings (topic `routing`).
- `POST …/simulate` `{"model": "gpt-5.4", "harness": "codex", "failures": [{"instance": "openai", "error": "quota_exhausted"}]}`: the trace the draft would produce. Nothing is sent upstream.
- `GET …/diff`: what changes, node by node; `conflict` when others committed since the changeset was opened.

## Committing

```http
POST /api/changesets/{id}/commit   {"message": "codex first for coding", "apply": "next_user_turn"}
```

- `apply`: `next_user_turn` (default) or `next_request` — when running sessions take the change. New sessions take it at once.
- `409 conflict` when the configuration moved on since the changeset was opened; commit again with `"rebase": true` to replay its edits on the newer configuration.
- `422 invalid_draft` when validation finds errors (the report is in the answer).
- The answer: the new revision, the graphs changed, whether bindings changed, how many active sessions will switch.

Every commit bumps the configuration revision and the revision of each graph it changes; the 50 latest revisions of each graph are kept (`/api/routes/{id}/revisions`) and the latest 200 commits (`/api/routing/history`). To roll a graph back, `replace` it with an older revision and commit.

`DELETE /api/changesets/{id}` drops a draft.
