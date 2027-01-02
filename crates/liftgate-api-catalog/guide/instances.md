# Instances

An instance is one configured provider: an Antigravity (`agy`) instance with its own sign-in, a Codex or Grok CLI instance, or an OpenAI / Anthropic / Gemini API with a key. Route graphs name instances by id.

`GET /api/instances` shows each instance as routing sees it: `ready` (enabled and signed in), `stateful` (keeps upstream sessions warm), its model count, requests `in_flight` and active `cooldowns`. `local_cli` instances run a CLI on the gateway's machine: `presence` is `offline`, `idle` or `busy` (a turn runs, or waits for a tool's result). `same_account` names the instances with the same sign-in and quota. `?models=true` adds `model_ids`.

## Cooldowns

After a failure (topic `routing`, error classes), an instance — or one of its models — is passed over for new sessions until its cooldown ends. Sessions already bound to it are still tried there first, except after `quota_exhausted` or `auth_failed` in a pool whose `failover` takes that class: they move to another member. `DELETE /api/instances/{id}/cooldowns` (`?model=` for one model) ends them at once; an `auth_failed` cooldown also ends when the instance signs in or passes a test again.

## Quota

`GET /api/telemetry/quota` reads plan quota through each CLI's official interface (`agy usage`, Codex `account/rateLimits/read`, `grok usage`). A pool with `select: quota` prefers the member with the most left, as the gateway's quota cache last read it (the tightest meter of the quota group the requested model draws on, or of the whole instance when no group names it; an answer older than 15 minutes counts as unknown), and a `quota_exhausted` cooldown lasts until the reset time the refusal or the CLI reported, for a day at most before one request tries again.

`GET /api/telemetry/quota/estimates` (`?provider=`, `?lookback_hours=` 1–336) compares quota samples with usage at API prices. By default it looks back 7 days. A meter can use up to 14 days if that supplies an estimate or avoids partial pricing. Setting `lookback_hours` fixes the range. Each meter reports its own `lookback_ms` and the report gives the longest range.

Meters with enough evidence return `window_usd`, `remaining_usd` and `used_usd`. `window_spend_usd` and `last_hour_usd` track known costs independently. A positive `last_hour_unpriced_calls` means the hourly cost is incomplete, so avoid extrapolating a time to exhaustion. The request never starts a CLI.

Fully priced periods take priority. `confidence` is `none` below 3% of a window, `low` from 3%, `medium` from 10% and `high` from 30%. If fully priced samples fall short, periods with partial pricing also count. When `mixed_intervals` is positive, only known costs count and the estimate may be low, so confidence is capped at `low`. `unpriced_calls` includes skipped periods and does not by itself prevent an estimate. `unpriced` means unpriced calls were seen but no priced cost matched a drop.

Where an instance has several quota groups, a model counts toward the group that names its family (Antigravity's Gemini and Claude/GPT pools). Groups that do not say which models they hold (Codex's limits by id) get no estimate. Usage outside Liftgate may affect accuracy.

`GET /api/telemetry/usage` lists, under each of `providers`, the models that instance served (`models`), so cost can be split by instance and model.

## Configuration

Instance configuration takes effect at once (no changeset): `provider_upsert`, `provider_set_enabled`, `provider_remove`, `provider_add_instance`, `provider_fork`, `provider_test`, `provider_set_active` (the preferred instance for models no graph serves), `optimization_set` and `settings_default_model_set` (the model requests that name none get). Outbound proxies are for the person to change (the dashboard's Proxies page or `lg proxy`); `proxies_list` shows them, with passwords masked. Signing an instance in is for the person (`lg provider login` or the dashboard). Keys are write-only.

A disabled or removed instance takes no requests: graphs keep naming it (validation warns) and pools skip it.
