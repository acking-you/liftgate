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
| `paste` | `route`, `fragment` or `library` (a saved fragment's name), `at?`, `axis` (`horizontal`/`vertical`/`inside`) | copies with new ids |
| `replace` | `route`, `document` | the whole graph |
| `set_default` | `route` | the default graph |
| `bind_harness` | `harness`, `route` (`null`: follow the default) | a harness's graph |
| `rebind` | `instance` (`null`: let the graph choose) | (session) move the session to an instance |
| `use_route` | `route` (`null`: the harness binding) | (session) run the session on another graph |
| `reset_overlay` | — | (session) drop the tuned copy |
| `rebase_overlay` | — | (session) make the tuned copy again on the current version of the graph it was copied from, replaying the edits that made it |

In a session changeset, node edits (`add`, `update`, …) edit the session's own copy of its graph; leave `route` out.

New nodes need no `id`: one is generated (`n7`). A node `{"kind": "route", "route": "backup"}` uses another graph in place (topic `routing`). A fragment for `paste` is `{"liftgate": "route-fragment", "version": 1, "nodes": [ … ]}`; weights and conditions travel with the nodes.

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
- `GET …/catalog` (`?route=` for a config draft's graph; the default graph when left out): the models the draft graph serves and each instance's share, to see what an edit does to the coverage before committing it.

## Committing

```http
POST /api/changesets/{id}/commit   {"message": "codex first for coding", "apply": "next_user_turn"}
```

- `apply`: `next_user_turn` (default) or `next_request` — when running sessions take the change. New sessions take it at once.
- `409 conflict` when the configuration moved on since the changeset was opened; commit again with `"rebase": true` to replay its edits on the newer configuration.
- `422 invalid_draft` when validation finds errors (the report is in the answer).
- The answer: the new revision, the graphs changed, whether bindings changed, how many active sessions will switch.
- `202` with `"awaiting_review": true` when the person asked to review agents' commits (`GET /api/routing/settings`: `agent_commits: review`): the changeset is marked `submitted` and changes nothing until a person commits it from the dashboard or `lg route commit`; the commit record then names you in `proposed_by`. A commit that names no client (`X-Liftgate-Client`) counts as an agent's, and an MCP tool call always does. Editing a submitted draft takes it back. Only a person can change the setting.

Every draft has a `version`, raised by each batch, undo and redo, and sent as `ETag: "v<version>"`. Send `If-Match: "v<version>"` with a batch or a commit (or `"expect_version"` in the commit body) to act only on the draft you last saw; any other version answers `412 precondition_failed`. A graph's `ETag` is `"r<revision>"`; `If-None-Match` answers `304` while nothing changed.

Every commit bumps the configuration revision and the revision of each graph it changes; the 50 latest revisions of each graph are kept (`/api/routes/{id}/revisions`) and the latest 200 commits (`/api/routing/history`). `GET /api/routes/{id}/diff?from=7&to=9` shows how a graph changed between two revisions (`to` defaults to the one in effect). To roll a graph back, open a draft on an older revision and commit it: `POST /api/changesets {"scope": "config", "from": {"route": "coding", "revision": 7}}`.

`DELETE /api/changesets/{id}` drops a draft.

## Saved fragments

The fragment library keeps pieces of graphs to paste by name (at most 64):

```http
GET    /api/fragments
GET    /api/fragments/{name}
PUT    /api/fragments/{name}   {"description": "…", "fragment": {…}}
PUT    /api/fragments/{name}   {"from": {"route": "coding", "nodes": ["backup"]}}
DELETE /api/fragments/{name}
```

`{"op": "paste", "route": "coding", "library": "claude-backup", "axis": "vertical"}` pastes one. The edit log keeps the nodes that were pasted, so changing or deleting the fragment later changes no draft or graph. Saving a fragment never changes routing.

## Following changes

`GET /api/routing/events` streams server-sent `routing` events as they happen. Each carries a `type`: `committed` (with the commit record), `session_committed` (one session's own routing, with its timeline note), `changeset` (`change`: `opened`, `edited`, `submitted`, `committed` or `discarded`, and its author), `settings` or `fragments`.
