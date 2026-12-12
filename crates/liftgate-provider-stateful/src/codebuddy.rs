//! What the official CodeBuddy Code CLI (`codebuddy --acp`) reports beyond plain ACP: its quota
//! refusals (error 6004 with `quota` / `resetAt`, `quotaExceed`), a restricted account (11140)
//! and the credits each request spent (`usage_update.usage.credit`).
//!
//! Everything here is read from the CLI's own ACP messages; nothing calls CodeBuddy's servers.

use serde_json::Value;

use crate::stdio_rpc::UpstreamFailure;

/// The CLI's error code for a rate-limit or free-quota refusal.
pub const CODEBUDDY_QUOTA_REFUSED: i64 = 6004;

/// The error code CodeBuddy answers a restricted account with ("unusual activity").
pub const CODEBUDDY_ACCOUNT_RESTRICTED: i64 = 11140;

/// The `_meta` key that names the request a `usage_update` belongs to.
pub const CODEBUDDY_REQUEST_ID_META: &str = "codebuddy.ai/conversationRequestId";

/// The CLI's default arguments: ACP over stdio, every built-in tool off (the caller harness owns
/// the workspace and reaches the model only through the loopback MCP server), and no MCP server
/// but the ones `session/new` names. Permission prompts are answered by the gateway, which
/// allows only MCP tools.
#[must_use]
pub fn codebuddy_default_args() -> Vec<String> {
    vec![
        "--acp".to_owned(),
        "--tools".to_owned(),
        String::new(),
        "--strict-mcp-config".to_owned(),
    ]
}

/// What a quota refusal said, as far as the CLI said it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaRefusal {
    /// How the CLI asked to show the refusal (`display.type`, e.g. `LIMIT_AUTHORIZE`).
    pub display_type: Option<String>,
    /// When the refusal ends (unix ms): `quotaExceed.cycleEnd`, else `resetAt`, else
    /// `quota.resetAt`.
    pub resets_at_unix_ms: Option<u64>,
    pub quota: Option<RefusedQuota>,
    pub exceeded: Option<QuotaExceeded>,
}

/// The `quota` object of a 6004 refusal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RefusedQuota {
    pub model: Option<String>,
    pub status: Option<String>,
    /// `percent`, read as the share of the quota already used (0–100).
    pub used_percent: Option<f64>,
    pub resets_at_unix_ms: Option<u64>,
    pub shared_models: Vec<String>,
}

/// The `quotaExceed` object of a refusal: the plan's cycle is used up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuotaExceeded {
    pub consumed: Option<f64>,
    pub limit: Option<f64>,
    pub cycle_start_unix_ms: Option<u64>,
    pub cycle_end_unix_ms: Option<u64>,
}

impl RefusedQuota {
    /// Whether this quota says it is used up, not only throttled: a `status` that says so, or
    /// a used share of 100 %.
    #[must_use]
    pub fn is_used_up(&self) -> bool {
        let by_status = self.status.as_deref().is_some_and(|status| {
            let status = status.to_ascii_lowercase();
            [
                "exhaust",
                "exceed",
                "used_up",
                "usedup",
                "deplet",
                "insufficient",
            ]
            .iter()
            .any(|word| status.contains(word))
        });
        by_status || self.used_percent.is_some_and(|used| used >= 100.0)
    }
}

impl QuotaRefusal {
    /// Rate limited, or out of quota when `quotaExceed` came or the quota says it is used up.
    #[must_use]
    pub fn kind(&self) -> UpstreamFailure {
        if self.exceeded.is_some() || self.quota.as_ref().is_some_and(RefusedQuota::is_used_up) {
            UpstreamFailure::QuotaExhausted
        } else {
            UpstreamFailure::RateLimited
        }
    }
}

/// A typed reading of a CodeBuddy JSON-RPC error: its failure kind and, for a quota refusal,
/// what the refusal said. `None` for any other error.
#[must_use]
pub fn classify_codebuddy_error(
    code: i64,
    data: Option<&Value>,
    error: &Value,
) -> Option<(UpstreamFailure, Option<QuotaRefusal>)> {
    // The details may sit in `error.data`, beside `code` and `message`, or one level further
    // down (`data.error`, `data.data`).
    let mut roots: Vec<&Value> = Vec::with_capacity(4);
    roots.push(error);
    if let Some(data) = data {
        roots.push(data);
        roots.extend(["error", "data"].iter().filter_map(|k| data.get(*k)));
    }
    let roots: Vec<&Value> = roots.into_iter().filter(|v| v.is_object()).collect();
    let field = |key: &str| roots.iter().find_map(|root| root.get(key));
    // CodeBuddy's own code may be the error's, or one a level down under a generic one.
    let codes: Vec<i64> = std::iter::once(code)
        .chain(
            roots
                .iter()
                .filter_map(|root| root.get("code").and_then(as_i64)),
        )
        .collect();
    if codes.contains(&CODEBUDDY_ACCOUNT_RESTRICTED) {
        return Some((UpstreamFailure::AuthRequired, None));
    }
    let quota = field("quota").filter(|q| q.is_object()).map(parse_quota);
    let exceeded = field("quotaExceed")
        .or_else(|| field("quota_exceed"))
        .filter(|q| q.is_object())
        .map(parse_exceeded);
    if !codes.contains(&CODEBUDDY_QUOTA_REFUSED) && quota.is_none() && exceeded.is_none() {
        return None;
    }
    let reset_at = field("resetAt").and_then(as_unix_ms);
    let refusal = QuotaRefusal {
        display_type: field("display")
            .and_then(|d| d.get("type"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        resets_at_unix_ms: exceeded
            .as_ref()
            .and_then(|e| e.cycle_end_unix_ms)
            .or(reset_at)
            .or_else(|| quota.as_ref().and_then(|q| q.resets_at_unix_ms)),
        quota,
        exceeded,
    };
    Some((refusal.kind(), Some(refusal)))
}

fn parse_quota(q: &Value) -> RefusedQuota {
    RefusedQuota {
        model: q.get("model").and_then(Value::as_str).map(str::to_owned),
        status: q.get("status").and_then(Value::as_str).map(str::to_owned),
        used_percent: q.get("percent").and_then(as_f64),
        resets_at_unix_ms: q.get("resetAt").and_then(as_unix_ms),
        shared_models: q
            .get("sharedModels")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter_map(|m| {
                        m.as_str()
                            .or_else(|| m.get("model").and_then(Value::as_str))
                            .or_else(|| m.get("id").and_then(Value::as_str))
                    })
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn parse_exceeded(q: &Value) -> QuotaExceeded {
    QuotaExceeded {
        consumed: q.get("consumed").and_then(as_f64),
        limit: q.get("limit").and_then(as_f64),
        cycle_start_unix_ms: q.get("cycleStart").and_then(as_unix_ms),
        cycle_end_unix_ms: q.get("cycleEnd").and_then(as_unix_ms),
    }
}

fn as_f64(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|n: &f64| n.is_finite())
}

fn as_i64(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// A unix time the CLI gives in seconds (`resetAt`), or in milliseconds when it is too large to
/// be seconds.
fn as_unix_ms(v: &Value) -> Option<u64> {
    let n = as_f64(v)?;
    if n <= 0.0 {
        return None;
    }
    // Seconds stay below 1e11 until the year 5138.
    let ms = if n < 1e11 { n * 1_000.0 } else { n };
    // Positive and finite: `as` keeps whole milliseconds and saturates at `u64::MAX`.
    Some(ms as u64)
}

/// Credits one request spent, in thousandths, from a `usage_update`: the request it belongs to
/// (`_meta['codebuddy.ai/conversationRequestId']`) and `usage.credit`.
#[must_use]
pub fn parse_credit_update(update: &Value, params: &Value) -> Option<(Option<String>, u64)> {
    let usage = update.get("usage").unwrap_or(update);
    let credit = usage
        .get("credit")
        .or_else(|| usage.get("credits"))
        .and_then(as_f64)?;
    if credit < 0.0 {
        return None;
    }
    let request_id = [update, params]
        .iter()
        .filter_map(|v| v.get("_meta"))
        .find_map(|meta| meta.get(CODEBUDDY_REQUEST_ID_META))
        .and_then(Value::as_str)
        .map(str::to_owned);
    // Non-negative and finite: `as` saturates at `u64::MAX`.
    let milli = (credit * 1_000.0).round() as u64;
    Some((request_id, milli))
}

/// One model `codebuddy --acp` lists, with the limits and capabilities its `_meta` carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBuddyModel {
    pub id: String,
    pub display_name: Option<String>,
    pub max_input_tokens: Option<u64>,
    pub default_context_window: Option<u64>,
    pub supports_images: Option<bool>,
    pub supports_reasoning: Option<bool>,
}

impl CodeBuddyModel {
    fn parse(item: &Value) -> Option<Self> {
        let text = |keys: &[&str]| {
            let found = keys.iter().find_map(|key| item.get(key)?.as_str())?.trim();
            (!found.is_empty()).then(|| found.to_owned())
        };
        let meta = |key| item.get("_meta")?.get(key);
        let limit = |key| meta(key)?.as_u64().filter(|&tokens| tokens > 0);
        Some(Self {
            id: text(&["modelId", "value", "id"])?,
            display_name: text(&["name", "displayName"]),
            max_input_tokens: limit("maxInputTokens"),
            default_context_window: limit("defaultContextWindow"),
            supports_images: meta("supportsImages").and_then(Value::as_bool),
            supports_reasoning: meta("supportsReasoning").and_then(Value::as_bool),
        })
    }
}

/// The models `codebuddy --acp` lists and the one it has selected, gathered from the frames
/// that say so: the `session/new` result, and the `config_option_update` sent before it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodeBuddyModels {
    pub models: Vec<CodeBuddyModel>,
    pub current: Option<String>,
}

impl CodeBuddyModels {
    /// Takes what `frame` (a result, or a `session/update` notification's params) says of the
    /// models: its `models` state and its `model` config option. A later frame fills in what an
    /// earlier one left out, and names the selected model anew.
    pub fn absorb(&mut self, frame: &Value) {
        if let Some(state) = frame
            .get("models")
            .or_else(|| frame.get("_meta")?.get("modelState"))
        {
            self.add(state.get("availableModels"), state.get("currentModelId"));
        }
        let options = frame
            .get("configOptions")
            .or_else(|| frame.get("update")?.get("configOptions"));
        for option in options.and_then(Value::as_array).into_iter().flatten() {
            let text = |key| option.get(key).and_then(Value::as_str);
            if text("id").or_else(|| text("configId")) == Some("model")
                || text("category") == Some("model")
            {
                self.add(option.get("options"), option.get("currentValue"));
            }
        }
    }

    fn add(&mut self, listed: Option<&Value>, current: Option<&Value>) {
        if let Some(current) = current.and_then(Value::as_str).map(str::trim)
            && !current.is_empty()
        {
            self.current = Some(current.to_owned());
        }
        let listed = listed.and_then(Value::as_array).into_iter().flatten();
        for model in listed.filter_map(CodeBuddyModel::parse) {
            let known = self
                .models
                .iter_mut()
                .find(|known| known.id.eq_ignore_ascii_case(&model.id));
            let Some(known) = known else {
                self.models.push(model);
                continue;
            };
            known.display_name = known.display_name.take().or(model.display_name);
            known.max_input_tokens = known.max_input_tokens.or(model.max_input_tokens);
            known.default_context_window = known
                .default_context_window
                .or(model.default_context_window);
            known.supports_images = known.supports_images.or(model.supports_images);
            known.supports_reasoning = known.supports_reasoning.or(model.supports_reasoning);
        }
    }
}

/// The `methodId` to `authenticate` with: the one `requested` names among those `initialize`
/// advertises (`authMethods`), by its id or by the word people use for it (`cn`, `intl`,
/// `enterprise`); the Chinese site's (`internal`) when none is asked for, or the first one
/// advertised when the CLI has no such method.
#[must_use]
pub fn codebuddy_auth_method(requested: Option<&str>, initialized: &Value) -> String {
    let advertised: Vec<&str> = initialized
        .get("authMethods")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|method| method.get("id")?.as_str())
        .collect();
    let requested = requested.map(str::trim).filter(|s| !s.is_empty());
    let wanted = match requested.map(str::to_ascii_lowercase).as_deref() {
        None | Some("cn" | "china" | "wechat") => "internal",
        Some("intl" | "international" | "global") => "external",
        Some("enterprise" | "self-hosted") => "selfhosted",
        Some(_) => requested.unwrap_or_default(),
    };
    let listed = advertised.iter().find(|id| id.eq_ignore_ascii_case(wanted));
    let fallback = advertised.first().filter(|_| requested.is_none());
    (*listed.or(fallback).unwrap_or(&wanted)).to_owned()
}

/// The sign-in page of a `_codebuddy.ai/authUrl` message, which `authenticate` sends for
/// the person to open.
#[must_use]
pub fn codebuddy_auth_url<'a>(method: &str, params: &'a Value) -> Option<&'a str> {
    if !matches!(method, "_codebuddy.ai/authUrl" | "codebuddy.ai/authUrl") {
        return None;
    }
    params
        .get("authUrl")
        .or_else(|| params.get("url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
}
