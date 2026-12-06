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

Traces carry no prompt content and no credentials.

## Failure counts

`GET /api/traces/stats?route=coding&window_ms=86400000` counts failed attempts in the kept traces (a day by default): `classes` by error class and `instances` by instance, then class. It shows what a condition would catch before you add one.
