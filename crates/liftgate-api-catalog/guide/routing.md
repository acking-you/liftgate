# Route graphs

A route graph arranges **instances** (provider instances, by id). It is a JSON document:

```json
{
  "id": "coding",
  "name": "Coding",
  "preferred": "agy",
  "on_unknown_model": "preferred",
  "catalog": { "listing": "split" },
  "model_groups": {
    "claude-opus-5-5": { "members": [
      { "instance": "anthropic", "weight": 1 },
      { "instance": "kiro", "model": "claude-opus-5.5", "weight": 3 } ] }
  },
  "root": {
    "kind": "chain", "id": "root",
    "stages": [
      { "kind": "pool", "id": "main", "select": "weighted", "stick": "session",
        "failover": { "errors": ["quota_exhausted"] },
        "members": [
          { "kind": "instance", "id": "main.agy", "instance": "agy", "weight": 70 },
          { "kind": "instance", "id": "main.codex", "instance": "codex", "weight": 30 }
        ] },
      { "kind": "pool", "id": "backup",
        "when": { "errors": ["quota_exhausted", "rate_limited"], "cooldown": "auto" },
        "members": [ { "kind": "instance", "id": "backup.anthropic", "instance": "anthropic" } ] }
    ]
  }
}
```

## Nodes

| kind | holds | meaning |
|---|---|---|
| `instance` | `instance`, `models` | one instance (a leaf) |
| `pool` | `members` or `auto_members` | side by side (horizontal): more models, more instances per model |
| `chain` | `stages` | one below the other (vertical): fallback |
| `route` | `route` | another graph, used in place (below) |

At most 64 nodes, 4 levels of nesting and 8 stages per chain; at most 64 graphs. With the graphs it uses expanded, a graph holds at most 512 nodes.

### Instance leaves

- `models.only` / `models.except`: which of the instance's models the leaf offers.
- `models.map`: requested model → model served. `"*"` maps every model the instance does not serve itself (`{"*": "gpt-5.4"}` sends requests for those with `gpt-5.4`).
- **One model for every request**, also when the instance serves the requested one: `{"only": ["gpt-5.4"], "map": {"*": "gpt-5.4"}}`. The leaf then offers `gpt-5.4` alone in menus.
- An instance can have **several leaves**, in one pool or in different stages, each with its own models. After a failure the request can go to another leaf of the same instance, with the other model. `rate_limited`, `timeout` and `upstream_unavailable` then cool only the model that failed. A used-up quota, a refused sign-in and a lost connection still hold back every model that shares them.
- `weight` (default 1, 0 takes no new sessions) and `model_weights` (`{"gpt-5.4": 5}`): the leaf's share in its pool.

### Pools (horizontal)

A pool offers the union of its members' models; a model several members serve is **one** model, shared out by weight (a request can still name an instance: `gpt-5.4@codex`).

- `select`: `weighted` (default, random by weight), `priority` (first in order), `least_busy` (fewest requests in flight), `quota` (most plan quota left, as the gateway's quota cache last read it: the tightest meter of the quota group the requested model draws on, as Antigravity's Gemini and Claude/GPT groups, or of the whole instance when no group names the model; an answer older than 15 minutes counts as unknown).
- `stick`: `session` (default: a session keeps the member it got) or `request` (pick for every request; a stateful instance there loses its warm context — validation warns).
- `failover`: a transition (below) that moves a failed request to **another member of the same pool**.
- `when_all_cooling`: `soonest` (default: use the member recovering first) or `fail` (take nothing, leaving the request to the next stage).
- `max_online`: at most this many of the pool's **accounts** have their local CLI running (`agy`, Codex, Grok, Claude Code, CodeBuddy, Pi, Oh My Pi). It counts instances, not processes, and HTTP APIs not at all. An account starts when a request needs it. At the limit an idle one goes offline first: one that is out of quota, else the least recently used. With all of them busy, new sessions join an account that is online, and a session whose own account is offline waits for a place (`queue_timeout_secs`, then `503 accounts_busy`). An account that runs out of quota goes offline when its turns end.
- `auto_members`: every instance, kept current as instances come and go (`{"exclude": [...], "weights": {"codex": 3}}`). Instances that are disabled, not signed in or not ready take no requests.

To use **several accounts in turn**, add each as an instance of its own, then pool them: `"select": "priority"`, `"failover": {"errors": ["quota_exhausted"]}`, `"max_online": 3`. The accounts must differ: a fork signs in to the same account and shares its quota (validation warns).

A pool picks in this order: the member a session was **pinned** to (a rebind), the member the session **sticks** to (unless its quota is used up or its sign-in refused, `failover` names that class, and another member is free), the graph's `preferred` instance for a model nobody serves, then the `select` policy among eligible members, and the soonest-recovering member when all are cooling down.

### Chains (vertical)

Every stage but the first has a `when`: the failures it takes over. A request starts at the first stage that serves its model and is not cooling down. A stage cooling down after a failure that a later stage takes over is passed: the request starts at that later stage, where the failure itself would have moved it.

When an attempt fails **before its first byte**, the failure goes up from the failed leaf to the nearest pool `failover` or later chain stage whose condition takes its class; an instance already tried is skipped, unless the leaf sends another model and that one is not cooling down. After the first byte, nothing moves: the error reaches the client. `max_attempts` (default 8) and `max_failover_ms` (default 60000) on the graph's root bound one request; set on a nested chain (or the root of a graph used inside another), they also bound the moves inside that chain.

`return`: `stay` (default: a session that moved down stays there, keeping its context and cache) or `when_recovered` (back up at its next user turn once the stage above has a member out of cooldown).

### Graphs inside graphs

A `route` node uses another graph where it stands, as a member of a pool or as a stage of a chain:

```json
{ "kind": "route", "id": "fallback", "route": "backup",
  "when": { "errors": ["quota_exhausted", "rate_limited"] } }
```

The graph is expanded when this one is compiled: its root takes the node's place with the node's `id`, `weight` and `when`, and the nodes inside keep their ids behind the node's (`fallback:n3`), which is how traces and session bindings name them. A commit to `backup` therefore reaches every graph that uses it, at the same moment.

Graphs may use one another 4 levels deep; a loop (`a` uses `b`, `b` uses `a`) is an error. A graph another graph uses cannot be deleted: `delete_route` names the graphs that use it.

## Model groups

`model_groups` makes one model of several instances' models: `{"<name>": {"label"?, "members": [{"instance", "model"?, "weight"?}]}}`. A request for `<name>` goes to one member, each serving its own `model` (the group's name by default). The graph routes it as it routes any model: pools pick, chains fall back stage by stage, a session keeps its member, cooldowns apply. A member's `weight` (default 1, 0 takes no new sessions) stands in for its node's weight, so it decides the share among members side by side in one `weighted` pool, not between stages. The group takes the name over: an instance that serves a model of that name but is not a member takes none of its requests. `<name>@<instance>` picks one member.

A group can also rename a model or join models the instances name differently. At most 64 groups per graph and 32 members per group, each instance once. Edit groups with `set_model_group` / `remove_model_group` (topic `changesets`). A graph used inside another through a `route` node keeps its groups to itself.

## Model menus

`catalog.listing` decides what harness model menus (`/v1/models`, Codex's catalog) list; requests can name every model either way, and every entry's name ends with its instance (`Claude Opus 5.5 · Kiro Gateway`):

- `split` (default): a model instances share side by side is listed once per instance as `model@instance`, every other model under its own id. An instance in a later stage does not share a model, it only takes it over after a failure, so such a model keeps its own id: `model@instance` pins the instance and never falls back.
- `merged`: every model once, shared out by weight.
- `all`: both.

Model groups are always listed, by their name, first. `GET /api/routes/{id}/catalog` returns every entry with `listed`, `qualified` and `group`, and the instances serving it with their `share` (`fallback: true` on one that only takes the model over after a failure). (`catalog.qualified: true`, from earlier versions, reads as `all`.)

## Transitions and error classes

```json
{ "errors": ["quota_exhausted", "rate_limited"], "slow_start_ms": 20000, "cooldown": "auto", "cooldown_scope": "instance" }
```

| class | meaning | automatic cooldown |
|---|---|---|
| `quota_exhausted` | plan or credit quota used up | until the quota resets, a day at most before one request tries again (else 300 s) |
| `rate_limited` | 429 / too many requests | `Retry-After` (else 30 s) |
| `auth_failed` | key or sign-in refused | until cleared |
| `model_unavailable` | the instance does not offer the model | 600 s, that model only |
| `context_overflow` | the request does not fit the model's window | none |
| `upstream_unavailable` | 5xx, overloaded | 30 s |
| `timeout` | no answer in time | 30 s |
| `connection` | could not connect | 30 s |
| `protocol` | malformed upstream answer | none |
| `invalid_request` | the upstream refused the request itself | none |
| `slow_start` | no first byte within `slow_start_ms` | none |
| `any` | every class above (`invalid_request` too — validation warns) | — |

`cooldown`: `auto` (the table), `none`, or seconds. `cooldown_scope`: `instance` (default) or `instance_model`. With `instance`, a used-up quota group (Antigravity's Gemini models, or its Claude and GPT models) cools only the models that draw on it. `quota_exhausted` cooldowns survive a gateway restart and end when the instance signs in again. `quota_exhausted`, `rate_limited` and `auth_failed` cool the instance even when nothing takes the request over, so new sessions start elsewhere. They cool every instance that signs in to the same account.

There is no silent failover: without a transition naming the class, the error reaches the client (a `429` stays a `429`).

## Which graph a request uses

1. An explicit target: `/p/<instance>/...` (that instance alone, no failover), `/p/route:<id>/...` or the `x-liftgate-provider` header.
2. The session's tuned copy of its graph (topic `sessions`).
3. The graph the session was moved to (`use_route`).
4. The graph the harness is bound to.
5. The default graph.

## The default graph

`default` pools every instance (`auto_members`), weighted, sticky per session, with no fallback stage. A model no instance serves goes to its `preferred` instance, else the active provider (`provider_set_active`). Edit it like any graph, or bind harnesses to graphs of their own.

## Validation

Errors (refuse a commit): missing or duplicate node ids, unknown instances, empty pools or chains, a weighted pool with no positive weight, too deep / too many nodes / too many stages, a later stage without `when` or with an empty one, bindings to unknown graphs or harnesses, a `route` node naming no graph or an unknown one, graphs that use one another in a loop or more than 4 levels deep, a model group with a bad name, no member, too many members, an instance twice or no positive weight. Warnings (allowed): instances not ready, stateful instances in per-request pools, `any` including `invalid_request`, `when` on a first stage, an unknown `preferred`, values this version does not know, a group member whose instance is not in the graph or does not list its model, a leaf whose fixed model the instance does not list, an instance listed again with the same models, two members of one account in a pool that fails over on a used-up quota, and `max_online` in a pool with local CLIs of fewer than two accounts.
