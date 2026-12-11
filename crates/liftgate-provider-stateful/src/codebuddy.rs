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

/// One model `codebuddy --acp` advertises on `session/new` or `config_option_update`, with the
/// limits and capabilities its `_meta` carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBuddyModelDescriptor {
    pub id: String,
    pub display_name: Option<String>,
    pub max_input_tokens: Option<u64>,
    pub default_context_window: Option<u64>,
    pub supports_images: Option<bool>,
    pub supports_reasoning: Option<bool>,
}

/// One login method `codebuddy --acp` advertises in `initialize.result.authMethods`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBuddyAuthMethod {
    pub id: String,
    pub name: String,
}

fn parse_model_item(item: &Value) -> Option<CodeBuddyModelDescriptor> {
    let id = item
        .get("modelId")
        .or_else(|| item.get("value"))
        .or_else(|| item.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let display_name = item
        .get("name")
        .or_else(|| item.get("displayName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let meta = item.get("_meta");
    let as_u64 = |key: &str| {
        meta.and_then(|m| m.get(key))
            .and_then(Value::as_u64)
            .filter(|&n| n > 0)
    };
    let as_bool = |key: &str| meta.and_then(|m| m.get(key)).and_then(Value::as_bool);
    Some(CodeBuddyModelDescriptor {
        id,
        display_name,
        max_input_tokens: as_u64("maxInputTokens"),
        default_context_window: as_u64("defaultContextWindow"),
        supports_images: as_bool("supportsImages"),
        supports_reasoning: as_bool("supportsReasoning"),
    })
}

/// Merges `(models, current_model)` discovered across `initialize`, `config_option_update` and
/// `session/new`, filling in any metadata an earlier frame left blank.
pub fn merge_codebuddy_models(
    into: &mut Vec<CodeBuddyModelDescriptor>,
    current: &mut Option<String>,
    (incoming, incoming_current): (Vec<CodeBuddyModelDescriptor>, Option<String>),
) {
    if incoming_current.is_some() {
        *current = incoming_current;
    }
    for next in incoming {
        if let Some(existing) = into
            .iter_mut()
            .find(|m| m.id.eq_ignore_ascii_case(&next.id))
        {
            if existing.display_name.is_none() {
                existing.display_name = next.display_name;
            }
            if existing.max_input_tokens.is_none() {
                existing.max_input_tokens = next.max_input_tokens;
            }
            if existing.default_context_window.is_none() {
                existing.default_context_window = next.default_context_window;
            }
            if existing.supports_images.is_none() {
                existing.supports_images = next.supports_images;
            }
            if existing.supports_reasoning.is_none() {
                existing.supports_reasoning = next.supports_reasoning;
            }
        } else {
            into.push(next);
        }
    }
}

/// Extracts `(models, current_model)` from an ACP `initialize` / `session/new` result or a
/// `session/update` (`config_option_update`) notification's `params`.
#[must_use]
pub fn extract_codebuddy_models(val: &Value) -> (Vec<CodeBuddyModelDescriptor>, Option<String>) {
    let mut models = Vec::new();
    let mut current = None;

    if let Some(state) = val
        .get("models")
        .or_else(|| val.get("_meta").and_then(|m| m.get("modelState")))
    {
        let cur = state
            .get("currentModelId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let list = state
            .get("availableModels")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_model_item).collect())
            .unwrap_or_default();
        merge_codebuddy_models(&mut models, &mut current, (list, cur));
    }

    let cfg_opts = val
        .get("configOptions")
        .or_else(|| val.get("update").and_then(|u| u.get("configOptions")))
        .and_then(Value::as_array);
    if let Some(opts) = cfg_opts {
        for opt in opts {
            let id = opt
                .get("id")
                .or_else(|| opt.get("configId"))
                .and_then(Value::as_str);
            if id == Some("model") || opt.get("category").and_then(Value::as_str) == Some("model") {
                let cur = opt
                    .get("currentValue")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let list = opt
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().filter_map(parse_model_item).collect())
                    .unwrap_or_default();
                merge_codebuddy_models(&mut models, &mut current, (list, cur));
            }
        }
    }

    (models, current)
}

/// Reads the `authMethods` `codebuddy --acp` offers in its `initialize` response.
#[must_use]
pub fn extract_codebuddy_auth_methods(init_res: &Value) -> Vec<CodeBuddyAuthMethod> {
    let Some(arr) = init_res.get("authMethods").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            Some(CodeBuddyAuthMethod {
                id: id.to_owned(),
                name: name.to_owned(),
            })
        })
        .collect()
}

/// Resolves the `methodId` to pass to `authenticate`: maps friendly aliases (`cn`/`wechat`,
/// `intl`/`global`, `ioa`, `enterprise`) onto CodeBuddy's ACP `authMethods` ids, defaulting to
/// `"internal"` (Chinese Site).
#[must_use]
pub fn resolve_codebuddy_auth_method(
    requested: Option<&str>,
    advertised: &[CodeBuddyAuthMethod],
) -> String {
    let canonical = match requested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "internal" | "cn" | "china" | "chinese" | "wechat" => "internal",
            "external" | "intl" | "international" | "global" => "external",
            "ioa" => "iOA",
            "selfhosted" | "self-hosted" | "enterprise" => "selfhosted",
            _ => {
                if let Some(found) = advertised.iter().find(|m| m.id.eq_ignore_ascii_case(raw)) {
                    return found.id.clone();
                }
                raw
            }
        },
        None => "internal",
    };
    if let Some(found) = advertised
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(canonical))
    {
        return found.id.clone();
    }
    if requested.is_none()
        && let Some(first) = advertised.first()
    {
        return first.id.clone();
    }
    canonical.to_owned()
}

/// Extracts the OAuth authorization URL from a `_codebuddy.ai/authUrl` ACP notification.
#[must_use]
pub fn extract_codebuddy_auth_url(method: &str, params: &Value) -> Option<String> {
    if !matches!(method, "_codebuddy.ai/authUrl" | "codebuddy.ai/authUrl") {
        return None;
    }
    params
        .get("authUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(str::to_owned)
}
