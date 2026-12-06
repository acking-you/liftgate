# Errors

Refusals use one envelope:

```json
{"error": {"type": "invalid_request_error", "code": "conflict", "message": "…", "conflict": { … }}}
```

| status | code | meaning |
|---|---|---|
| 400 | `edit_refused` | an edit in the batch cannot apply (`index` names it, `detail` says why); nothing applied |
| 400 | `too_many_edits` | a changeset holds at most 500 edits |
| 400 | `not_applicable` | nothing to undo or redo; a session-only operation on a config changeset |
| 400 | `invalid_route_id`, `invalid_session_id`, `invalid_provider_id` | an id is malformed |
| 401 | `invalid_api_key` | the gateway key is missing or wrong |
| 403 | `cross_origin_rejected` | a write from another web origin |
| 404 | `not_found` | no such route, changeset, session, trace or revision |
| 404 | `route_not_found` | a request named a graph that does not exist |
| 404 | `model_not_found` | the graph serves no such model and rejects unknown models |
| 409 | `conflict` | the configuration moved on since the changeset was opened: `conflict.theirs` / `conflict.ours`; commit with `"rebase": true` |
| 409 | `rebase_failed` | an edit no longer applies on the newer configuration |
| 422 | `invalid_draft` | validation found errors; `report` lists them |
| 429 | `too_many_changesets` | at most 32 open config changesets |
| 429 | `rate_limit_error` | an upstream rate limit nothing took over (model requests) |
| 503 | `no_eligible_instance` | no instance of the graph can take the request now |
| 503 | `routing_store_unavailable` | the routing files could not be read at start; fix them and restart |
| 500 | `routing_store_error` | the routing files could not be written |

Model requests (`/v1/responses`, `/v1/messages`) keep their API's own error shapes.
