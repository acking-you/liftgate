# Sessions

A **session** is one conversation of a harness. Liftgate recognizes it from what the harness sends (session headers, conversation ids, the first messages) and gives it an id: `ses_0123456789ab`. Launchers (`lg cx`, `lg cc`, …) also give every launch a scope (`/l/<harness>/<launch>/…`, sent as `x-liftgate-launch`) so a session knows its harness and launch for sure.

`GET /api/sessions/self` with `X-Liftgate-Launch: $LIFTGATE_LAUNCH_ID` answers the sessions of your launch, the most recently active (yours) first.

## What a session holds

- **bindings**: in each pool with `stick: session`, the member it got. A new session is placed by the pool's policy; later requests stay there.
- **pins**: members a rebind fixed it to.
- **stages**: the chain stage it moved down to.
- **graph**: the graph its requests use (topic `routing`, "Which graph a request uses"), possibly its own **tuned copy**.

Sessions expire after 7 days without a request (at most 2048 are kept). Their bindings survive a gateway restart; tuned copies do not.

## Changing one session

Open a session changeset: `POST /api/changesets {"scope": {"session": "ses_…"}}` (or `"self"`).

- `{"op": "rebind", "instance": "codex"}` — move it to `codex` from its next user turn. `null` lets the graph choose again.
- `{"op": "use_route", "route": "coding"}` — run it on another graph.
- Node edits (`update`, `add`, `wrap`, …) without `route` — tune its own copy of its graph: a different weight, an extra fallback stage, another `select`. The copy lives as long as the session, in memory only.
- `{"op": "reset_overlay"}` — drop the tuned copy.
- `{"op": "rebase_overlay"}` — the graph the copy was made from has changed since (`overlay_base_revision` is behind `overlay_base_live` in `GET /api/sessions/{id}`): make the copy again on the current version by replaying the edits that made it. If an edit no longer applies, the batch is refused (`edit_refused`) and nothing changes.

Commit to apply (`apply: next_user_turn` by default). Nothing changes for the session before the commit. A draft opened while an earlier commit still waits for the session's next user turn starts from the session as that commit will leave it, and its own commit waits as long.

Title and memory requests that carry the session's key follow its routing but never change it.

## Keeping a tuned graph

`POST /api/changesets/{id}/save-as` `{"id": "coding-tuned", "switch_session": true, "bind_harness": "codex"}` commits the session's draft graph as a graph of its own (optionally binding a harness to it); with `switch_session` the session moves onto it.

`POST /api/sessions/{id}/end` forgets a session: its next request starts a new one.

## Timeline

`GET /api/sessions/{id}` lists `notes`: the latest 16 commits to the session's own routing, each with its author, the turn it was committed at, what it did (`tuned`, `reset`, `rebound`, `moved_graph`, `saved_as`), its message, when it applies and, for a commit a person approved, the agent that proposed it (`proposed_by`). Notes live in memory, like tuned copies.
