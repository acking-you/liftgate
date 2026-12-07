# Instances

An instance is one configured provider: an Antigravity (`agy`) instance with its own sign-in, a Codex or Grok CLI instance, or an OpenAI / Anthropic / Gemini API with a key. Route graphs name instances by id.

`GET /api/instances` shows each instance as routing sees it: `ready` (enabled and signed in), `stateful` (keeps upstream sessions warm), its model count, requests `in_flight` and active `cooldowns`.

## Cooldowns

After a failure (topic `routing`, error classes), an instance — or one of its models — is passed over for new sessions until its cooldown ends. Sessions already bound to it are still tried first. `DELETE /api/instances/{id}/cooldowns` (`?model=` for one model) ends them at once; an `auth_failed` cooldown also ends when the instance signs in or passes a test again.

## Quota

`GET /api/telemetry/quota` reads plan quota through each CLI's official interface (`agy usage`, Codex `account/rateLimits/read`, `grok usage`). A pool with `select: quota` prefers the member with the most left, as the gateway's quota cache last read it (an instance's tightest meter; an answer older than 15 minutes counts as unknown), and a `quota_exhausted` cooldown lasts until the reset time the CLI reported.

`GET /api/telemetry/quota/estimates` (`?provider=`, `?lookback_hours=` 1–336, default 168) puts a USD figure on each quota window. Every quota answer the gateway reads is kept as a sample (`~/.liftgate/quota-samples.json`, 14 days). Between two samples of the same window, the share used is set against what the instance's usage cost over the same span at API prices (the usage ledger's price book), and the sums give `window_usd`, what a full window is worth; `remaining_usd` and `used_usd` split it by the share left. `confidence` says how much of a window the estimate saw (`none` below 3 %, then `low`, `medium` from 10 %, `high` from 30 %); `window_spend_usd` is what the instance cost since its current window began, `last_hour_usd` the last hour's. An instance with several quota groups (Antigravity's Gemini and Claude/GPT pools) counts each model toward the group whose name or model list names its family. The estimate holds only while all of the account's usage goes through the gateway: usage elsewhere lowers the share left without adding cost. Reading it never starts a CLI.

`GET /api/telemetry/usage` lists, under each of `providers`, the models that instance served (`models`), so cost can be split by instance and model.

## Configuration

Instance configuration takes effect at once (no changeset): `provider_upsert`, `provider_set_enabled`, `provider_remove`, `provider_add_instance`, `provider_fork`, `provider_test`, `provider_set_active` (the preferred instance for models no graph serves), `optimization_set`, `settings_default_model_set` (the model requests that name none get) and `settings_proxy_set` (the outbound proxy; an `agy` instance whose proxy changed starts a new process at its next request, and turns already running finish as they started). Signing an instance in is for the person (`lg provider login` or the dashboard). Keys are write-only.

A disabled or removed instance takes no requests: graphs keep naming it (validation warns) and pools skip it.
