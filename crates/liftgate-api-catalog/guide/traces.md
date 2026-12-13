# Traces

Every routed request leaves a trace (the latest 2048 are kept in memory): the graph it used and why, every decision, every attempt and every move.

```http
GET /api/traces?session=ses_…&limit=10
GET /api/traces/{id}
GET /api/sessions/{id}/traces
GET /api/traces/stream            server-sent "trace" events as requests are routed
```

```json
{
  "id": "trc_…", "session": "ses_…", "harness": "codex", "model": "gpt-5.4",
  "graph": {"id": "coding", "revision": 4, "overlay": false, "source": "harness"},
  "steps": [
    {"step": "stage", "node": "root", "stage": 0},
    {"step": "pool", "node": "main", "decision": "sticky", "chosen": "main.openai", "instance": "openai"},
    {"step": "attempt", "node": "main.openai", "instance": "openai", "outcome": "failed", "error": "quota_exhausted", "elapsed_ms": 820},
    {"step": "failover", "node": "root", "via": "chain", "error": "quota_exhausted", "to": "backup", "cooldown_until_ms": 1764982800000},
    {"step": "pool", "node": "backup", "decision": "priority", "chosen": "backup.anthropic", "instance": "anthropic"},
    {"step": "attempt", "node": "backup.anthropic", "instance": "anthropic", "outcome": "ok", "first_byte_ms": 640, "elapsed_ms": 640}
  ],
  "result": {"status": "ok", "instance": "anthropic", "duration_ms": 1490}
}
```

- `graph.source`: `path`, `header`, `overlay` (the session's tuned copy), `session` (`use_route`), `harness`, `default`.
- `stage` steps: where a chain started, and stages `skipped` because nothing in them could take the request.
- `pool` steps: `decision` is `pinned`, `sticky`, `preferred`, `weighted`, `priority`, `least_busy`, `quota`, `soonest` or `failover`; `candidates` lists each member's status (`eligible`, `cooling`, `not_ready`, `no_model`, `tried`, `zero_weight`, `unavailable`) and `roll` the weighted draw.
- `attempt` steps: `outcome` `ok` (its first byte arrived) or `failed` with the error class.
- `failover` steps: `via` `pool` (another member) or `chain` (a lower stage).
- `cooldown` steps: an instance passed over after a failure nothing took over.
- `unknown_model`: no instance serves the model; `preferred` took it, or it was `rejected`.
- `result.status`: `ok`, `failed`, `rejected` or `running`.

A `spill` step names the instance and records an `event` with the content
kind, reason, original byte count and storage outcome (`created`, `reused`,
`memory` or `failed`). `budget_bytes` and `inline_bytes` give the applicable
limit and retained size when available. History events distinguish a cold
replay, warm delta or suspended tool reply. The range counts conversation
messages starting at 1, excluding system instructions. `inline_from` marks
the first recent message kept whole. For example, a 53-message replay that
exceeded both limits can produce this step.

```json
{"step":"spill","instance":"grok-bot","event":{"kind":"history","reason":"both_limits","storage":"created","original_bytes":195053,"budget_bytes":98304,"inline_bytes":56762,"history":{"scope":"cold_replay","first":1,"last":53,"message_limit":32,"inline_from":38}}}
```

Each trace keeps the first 256 spills individually. Further steps with
`occurrences` group additional spills by kind, reason and storage outcome.
Original and inline bytes are totals for the group. A shared per-spill budget
or message range is shown only when identical. An instance of `*` means
multiple instances contributed to that group.

A spill after the first byte can update an existing trace. Replace the entry
with the same trace id when consuming the event stream. Traces carry no prompt
content, spill paths or credentials.

## Failure counts

`GET /api/traces/stats?route=coding&window_ms=86400000` counts failed attempts in the kept traces (a day by default): `classes` by error class and `instances` by instance, then class. It shows what a condition would catch before you add one.
