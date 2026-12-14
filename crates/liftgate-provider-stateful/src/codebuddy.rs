//! What the official CodeBuddy Code CLI (`codebuddy --acp`) reports beyond plain ACP: its quota
//! refusals (error 6004 with `quota` / `resetAt`, `quotaExceed`), a restricted account (11140)
//! and the credits each request spent (`usage_update.usage.credit`).
//!
//! Everything here is read from the CLI's own ACP messages; nothing calls CodeBuddy's servers.

use serde_json::{Value, json};

use crate::stdio_rpc::{StatefulRpcError, UpstreamFailure};

/// The CLI's error code for a rate-limit or free-quota refusal.
pub const CODEBUDDY_QUOTA_REFUSED: i64 = 6004;

/// The error code CodeBuddy answers a restricted account with ("unusual activity").
pub const CODEBUDDY_ACCOUNT_RESTRICTED: i64 = 11140;

/// The `_meta` key that names the request a `usage_update` belongs to.
pub const CODEBUDDY_REQUEST_ID_META: &str = "codebuddy.ai/conversationRequestId";

/// Sign-in, catalog probes and conversations with no client tools.
#[must_use]
pub fn codebuddy_default_args() -> Vec<String> {
    acp_args("")
}

/// Eagerly expose the caller's MCP tools. With every built-in disabled the
/// model cannot discover deferred tools. The one built-in here can only wait
/// for the connection, never read files or run a command.
pub const MCP_TOOLS: &str = "WaitForMcpServers,NoDefer(mcp__lg__*)";

#[must_use]
pub fn codebuddy_mcp_args() -> Vec<String> {
    acp_args(MCP_TOOLS)
}

fn acp_args(tools: &str) -> Vec<String> {
    vec![
        "--acp".to_owned(),
        "--tools".to_owned(),
        tools.to_owned(),
        "--strict-mcp-config".to_owned(),
    ]
}

/// CodeBuddy sends permission requests and messages separately. Only a
/// request from the CLI can authorize a tool. A printed call is never run.
#[derive(Clone, Debug, Default)]
pub struct McpTurn {
    session: Option<String>,
    pending: String,
    printed: bool,
    corrected: bool,
    called: bool,
}

impl McpTurn {
    pub(crate) fn new(session: Option<String>) -> Self {
        Self {
            session,
            ..Self::default()
        }
    }

    pub(crate) fn reset(&mut self) {
        self.pending.clear();
        self.printed = false;
        self.corrected = false;
        self.called = false;
    }

    pub(crate) fn called(&mut self) {
        self.called = true;
    }

    /// CodeBuddy 2.191 sends the name in toolCall._meta without a title.
    /// Prefer that authoritative field to display labels used by older CLIs.
    pub(crate) fn permission(&mut self, params: &Value) -> Value {
        let tool = params.get("toolCall");
        let name = tool.and_then(|call| {
            call.pointer("/_meta/codebuddy.ai~1toolName")
                .or_else(|| call.get("name"))
                .or_else(|| call.get("title"))
                .and_then(Value::as_str)
        });
        let allow = self
            .session
            .as_deref()
            .is_some_and(|id| params.get("sessionId").and_then(Value::as_str) == Some(id))
            && name
                .and_then(|n| n.strip_prefix("mcp__lg__"))
                .is_some_and(|suffix| !suffix.is_empty());
        self.called |= allow;
        let kind = if allow { "allow_once" } else { "reject_once" };
        let option = params
            .get("options")
            .and_then(Value::as_array)
            .and_then(|options| {
                options.iter().find_map(|o| {
                    (o.get("kind")?.as_str()? == kind)
                        .then(|| o.get("optionId")?.as_str())
                        .flatten()
                })
            });
        match option {
            Some(id) => json!({"outcome":{"outcome":"selected","optionId":id}}),
            None => json!({"outcome":{"outcome":"cancelled"}}),
        }
    }

    /// Keep only an ambiguous suffix across ACP chunks. Arbitrary prose and
    /// XML still stream. Withhold the model's own serialized invocation.
    pub(crate) fn text(&mut self, chunk: &str) -> String {
        if self.printed {
            return String::new();
        }
        if self.session.is_none() || (self.pending.is_empty() && !chunk.contains('<')) {
            return chunk.to_owned();
        }
        let mut text = std::mem::take(&mut self.pending);
        text.push_str(chunk);
        for (at, _) in text.match_indices('<') {
            let Some(suffix) = text.get(at..) else {
                continue;
            };
            match call_prefix(suffix) {
                Prefix::Other => continue,
                Prefix::Partial if suffix.len() > 128 => continue,
                Prefix::Partial => self.pending = suffix.to_owned(),
                Prefix::Call => self.printed = true,
            }
            text.truncate(at);
            break;
        }
        text
    }

    pub(crate) fn tail(&mut self) -> String {
        std::mem::take(&mut self.pending)
    }

    /// Only a finished text-only attempt may get one correction. Do not
    /// repeat the user's message, quote the script or retry a real operation.
    pub(crate) fn correction(&mut self, stop: &str) -> Result<Option<Value>, StatefulRpcError> {
        if !self.printed {
            return Ok(None);
        }
        if self.corrected || self.called || stop != "end_turn" {
            return Err(StatefulRpcError::CodeBuddyMcp {
                reason: "the CLI printed a tool call in assistant text. No printed call was executed",
            });
        }
        self.corrected = true;
        self.printed = false;
        Ok(Some(json!({
            "sessionId":self.session,
            "prompt":[{"type":"text","text":"Your last message printed tool markup. No printed call ran. Use the registered mcp__lg__ tools through native tool calling now. Do not repeat completed operations or output tool markup. If unavailable, explain the limitation briefly."}]
        })))
    }
}

enum Prefix {
    Other,
    Partial,
    Call,
}

// Only match CodeBuddy's two matching nonce tags and our MCP namespace.
// An incomplete header can be split at any character in session/update.
fn call_prefix(text: &str) -> Prefix {
    const OPEN: &str = "<tool_calls:";
    if OPEN.starts_with(text) {
        return Prefix::Partial;
    }
    let Some(rest) = text.strip_prefix(OPEN) else {
        return Prefix::Other;
    };
    let nonce_len = rest
        .bytes()
        .take(9)
        .take_while(u8::is_ascii_hexdigit)
        .count();
    if nonce_len == rest.len() && nonce_len <= 8 {
        return Prefix::Partial;
    }
    let Some((nonce, rest)) = rest.split_at_checked(8).filter(|_| nonce_len == 8) else {
        return Prefix::Other;
    };
    let Some(rest) = rest.strip_prefix('>') else {
        return Prefix::Other;
    };
    let rest = rest.trim_start();
    let inner = format!("<tool_call:{nonce}>");
    if inner.starts_with(rest) {
        return Prefix::Partial;
    }
    let Some(name) = rest.strip_prefix(&inner).map(str::trim_start) else {
        return Prefix::Other;
    };
    if name.starts_with("mcp__lg__") {
        Prefix::Call
    } else if "mcp__lg__".starts_with(name) {
        Prefix::Partial
    } else {
        Prefix::Other
    }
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

/// `_meta` key naming the one model call a CodeBuddy `usage_update` reports.
const CODEBUDDY_MESSAGE_ID_META: &str = "codebuddy.ai/messageId";
/// `_meta` key naming the request a CodeBuddy 2.191+ `usage_update` belongs to.
const CODEBUDDY_CALL_REQUEST_ID_META: &str = "codebuddy.ai/requestId";

/// The usage object of a `usage_update`: `usage`, else `_meta.usage` (where CodeBuddy 2.191+
/// puts its tokens and credits), else the update itself.
#[must_use]
pub fn usage_payload(update: &Value) -> &Value {
    update
        .get("usage")
        .or_else(|| update.get("_meta")?.get("usage"))
        .unwrap_or(update)
}

/// The model call a `usage_update` reports (`_meta['codebuddy.ai/messageId']`), if it names
/// one. The request id is no key for tokens, since one request makes several model calls.
#[must_use]
pub fn usage_message_id(update: &Value, params: &Value) -> Option<String> {
    [update, params]
        .iter()
        .filter_map(|v| v.get("_meta")?.get(CODEBUDDY_MESSAGE_ID_META)?.as_str())
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Credits one model call spent, in thousandths, from a `usage_update`: the key of the call it
/// belongs to (`_meta['codebuddy.ai/messageId']`, else the request id) and `usage.credit`.
/// One request makes several model calls, each reported under its own message id.
#[must_use]
pub fn parse_credit_update(update: &Value, params: &Value) -> Option<(Option<String>, u64)> {
    let usage = usage_payload(update);
    let credit = usage
        .get("credit")
        .or_else(|| usage.get("credits"))
        .and_then(as_f64)?;
    if credit < 0.0 {
        return None;
    }
    let metas: Vec<&Value> = [update, params]
        .iter()
        .filter_map(|v| v.get("_meta"))
        .collect();
    let request_id = [
        CODEBUDDY_MESSAGE_ID_META,
        CODEBUDDY_REQUEST_ID_META,
        CODEBUDDY_CALL_REQUEST_ID_META,
    ]
    .iter()
    .find_map(|key| {
        metas
            .iter()
            .find_map(|meta| meta.get(*key)?.as_str().filter(|s| !s.is_empty()))
    })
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
