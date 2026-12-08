# Instances

An instance is one configured provider: an Antigravity (`agy`) instance with its own sign-in, a Codex or Grok CLI instance, or an OpenAI / Anthropic / Gemini API with a key. Route graphs name instances by id.

`GET /api/instances` shows each instance as routing sees it: `ready` (enabled and signed in), `stateful` (keeps upstream sessions warm), its model count, requests `in_flight` and active `cooldowns`.

## Cooldowns

After a failure (topic `routing`, error classes), an instance — or one of its models — is passed over for new sessions until its cooldown ends. Sessions already bound to it are still tried first. `DELETE /api/instances/{id}/cooldowns` (`?model=` for one model) ends them at once; an `auth_failed` cooldown also ends when the instance signs in or passes a test again.

## Quota

`GET /api/telemetry/quota` reads plan quota through each CLI's official interface (`agy usage`, Codex `account/rateLimits/read`, `grok usage`). A pool with `select: quota` prefers the member with the most left, as the gateway's quota cache last read it (an instance's tightest meter; an answer older than 15 minutes counts as unknown), and a `quota_exhausted` cooldown lasts until the reset time the CLI reported.

`GET /api/telemetry/quota/estimates` (`?provider=`, `?lookback_hours=` 1–336, default 168) estimates what each quota window is worth in USD, from the quota answers the gateway kept as samples (14 days) and the usage it priced between them at API prices: `window_usd` for a full window, `remaining_usd` and `used_usd` by the share left, `window_spend_usd` since the current window began, `last_hour_usd`. `confidence` is `none` (no estimate) below 3 % of a window observed, then `low`, `medium` from 10 %, `high` from 30 %; it is `unpriced` (no estimate either) while any call in the observed spans ran on a model without a price (`unpriced_calls`): the window fell for it too, but its cost is unknown, so the window would read too small until that model is priced. Where an instance has several quota groups, a model counts toward the group that names its family (Antigravity's Gemini and Claude/GPT pools); groups that do not say which models they hold (Codex's limits by id) get no estimate. It holds only while all of the account's usage goes through the gateway, since usage elsewhere lowers the share left without adding cost. Reading it never starts a CLI.

`GET /api/telemetry/usage` lists, under each of `providers`, the models that instance served (`models`), so cost can be split by instance and model.

## Configuration

Instance configuration takes effect at once (no changeset): `provider_upsert`, `provider_set_enabled`, `provider_remove`, `provider_add_instance`, `provider_fork`, `provider_test`, `provider_set_active` (the preferred instance for models no graph serves), `optimization_set`, `settings_default_model_set` (the model requests that name none get) and `settings_proxy_set` (the outbound proxy; an `agy` instance whose proxy changed starts a new process at its next request, and turns already running finish as they started). Signing an instance in is for the person (`lg provider login` or the dashboard). Keys are write-only.

A disabled or removed instance takes no requests: graphs keep naming it (validation warns) and pools skip it.
