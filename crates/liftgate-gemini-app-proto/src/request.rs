//! Request builders, bootstrap HTML parser, conversation metadata, and headers.

use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};
use serde_json::{Value, json};

use crate::{
    HEADER_MODEL, HEADER_MODEL_FLAGS_A, HEADER_MODEL_FLAGS_B, HEADER_REQUEST_ID,
    RPC_GET_USER_STATUS,
};

/// Query/form percent-encoding set matching `application/x-www-form-urlencoded`.
const FORM_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'+')
    .add(b',')
    .add(b'/')
    .add(b':')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

fn encode_component(value: &str) -> String {
    utf8_percent_encode(value, FORM_ENCODE_SET).to_string()
}

/// Tokens extracted from the `/app` bootstrap HTML page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bootstrap {
    /// `"SNlM0e"` — the `at=` form token every POST needs.
    pub access_token: String,
    /// `"cfb2h"` — sent back as `bl=`.
    pub build_label: Option<String>,
    /// `"FdrFJe"` — sent back as `f.sid=`.
    pub session_id: Option<String>,
    /// `"TuX5cc"` — the account language, e.g. `en`.
    pub language: Option<String>,
}

/// Finds `"<key>":"<value>"` (whitespace around `:` allowed) and returns the value up to
/// the next unescaped `"`. `None` when the page has no `SNlM0e` (signed out / expired).
#[must_use]
pub fn parse_bootstrap(html: &str) -> Option<Bootstrap> {
    let access_token = extract_json_string_field(html, "SNlM0e")?;
    Some(Bootstrap {
        access_token,
        build_label: extract_json_string_field(html, "cfb2h"),
        session_id: extract_json_string_field(html, "FdrFJe"),
        language: extract_json_string_field(html, "TuX5cc"),
    })
}

fn extract_json_string_field(haystack: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut search_from = 0;
    while let Some(rel_idx) = haystack[search_from..].find(&needle) {
        let after_key = search_from + rel_idx + needle.len();
        let rest = haystack[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let after_ws = after_colon.trim_start();
            if let Some(value_start) = after_ws.strip_prefix('"') {
                return read_escaped_string(value_start);
            }
        }
        search_from = after_key;
    }
    None
}

fn read_escaped_string(input: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                let next = chars.next()?;
                match next {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
            }
            other => out.push(other),
        }
    }
    None
}

/// The conversation metadata array Gemini expects at inner-JSPB slot 2.
/// `[cid, rid, rcid, null, null, null, null, null, null, ""]`.
#[must_use]
pub fn default_metadata() -> Value {
    json!(["", "", "", null, null, null, null, null, null, ""])
}

/// Cheap accessors over a conversation metadata `Value`.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversation {
    /// The raw metadata array exactly as the server returned it (`part_json[1]`), or
    /// [`default_metadata`] before the first reply.
    pub metadata: Value,
}

impl Conversation {
    #[must_use]
    pub fn new() -> Self {
        Self {
            metadata: default_metadata(),
        }
    }

    #[must_use]
    pub fn from_server(metadata: Value) -> Self {
        Self { metadata }
    }

    #[must_use]
    pub fn cid(&self) -> &str {
        self.metadata.get(0).and_then(Value::as_str).unwrap_or("")
    }

    #[must_use]
    pub fn rid(&self) -> &str {
        self.metadata.get(1).and_then(Value::as_str).unwrap_or("")
    }

    #[must_use]
    pub fn rcid(&self) -> &str {
        self.metadata.get(2).and_then(Value::as_str).unwrap_or("")
    }

    #[must_use]
    pub fn is_started(&self) -> bool {
        !self.cid().is_empty()
    }

    /// Merges a server-supplied metadata update (`part_json[1]` or saved-context
    /// `[null, ..., ctx]`) and candidate `rcid` into the 10-slot metadata array
    /// without clobbering previously captured `cid`, `rid`, `rcid`, or `saved_context`.
    pub fn merge(&mut self, update: &Value, rcid: &str) {
        if !self.metadata.is_array() {
            self.metadata = default_metadata();
        }
        if let Some(slots) = self.metadata.as_array_mut() {
            if slots.len() < 10 {
                let mut defaults = default_metadata();
                if let Some(def_slots) = defaults.as_array_mut() {
                    for (i, v) in slots.iter().enumerate() {
                        if i < def_slots.len() && !v.is_null() {
                            def_slots[i] = v.clone();
                        }
                    }
                    *slots = std::mem::take(def_slots);
                }
            }
            if let Some(incoming) = update.as_array() {
                for (i, val) in incoming.iter().enumerate() {
                    if val.is_null() || val.as_str().is_some_and(str::is_empty) {
                        continue;
                    }
                    if i < slots.len() {
                        slots[i] = val.clone();
                    } else {
                        slots.resize(i, Value::Null);
                        slots.push(val.clone());
                    }
                }
            }
            if !rcid.is_empty() && slots.len() > 2 {
                slots[2] = Value::String(rcid.to_owned());
            }
        }
    }
}

impl Default for Conversation {
    fn default() -> Self {
        Self::new()
    }
}

/// Parameters for one `StreamGenerate` request.
#[derive(Clone, Debug)]
pub struct GenerateRequest {
    pub prompt: String,
    pub metadata: Value,
    pub language: String,
    pub streaming: bool,
    pub temporary: bool,
    pub extended_thinking: bool,
    /// `req_file_data` (uploaded file refs); `None` in this part.
    pub files: Option<Value>,
    /// Upper-case UUID string; also sent in `x-goog-ext-525005358-jspb`.
    pub request_uuid: String,
}

impl GenerateRequest {
    #[must_use]
    pub fn new(
        prompt: impl Into<String>,
        language: impl Into<String>,
        request_uuid: impl Into<String>,
    ) -> Self {
        Self {
            prompt: prompt.into(),
            metadata: default_metadata(),
            language: language.into(),
            streaming: true,
            temporary: false,
            extended_thinking: false,
            files: None,
            request_uuid: request_uuid.into(),
        }
    }

    #[must_use]
    pub fn continuing(
        prompt: impl Into<String>,
        language: impl Into<String>,
        request_uuid: impl Into<String>,
        conversation: &Conversation,
    ) -> Self {
        let mut req = Self::new(prompt, language, request_uuid);
        req.metadata = conversation.metadata.clone();
        req
    }

    /// Builds the 81-slot inner JSON list (unnamed slots are `null`).
    #[must_use]
    pub fn inner_jspb(&self) -> String {
        let mut slots = vec![Value::Null; 81];
        slots[0] = json!([self.prompt, 0, null, self.files, null, null, 0]);
        slots[1] = json!([self.language]);
        slots[2] = self.metadata.clone();
        slots[6] = json!([1]);
        slots[7] = if self.streaming {
            json!(1)
        } else {
            Value::Null
        };
        slots[10] = json!(1);
        slots[11] = json!(0);
        slots[17] = json!([[0]]);
        slots[18] = json!(0);
        slots[27] = json!(1);
        slots[30] = json!([4]);
        slots[41] = json!([1]);
        slots[45] = if self.temporary {
            json!(1)
        } else {
            Value::Null
        };
        slots[53] = json!(0);
        slots[59] = json!(self.request_uuid);
        slots[61] = json!([]);
        slots[68] = json!(1);
        slots[79] = json!(1);
        slots[80] = json!(if self.extended_thinking { 2 } else { 1 });
        serde_json::to_string(&slots).unwrap_or_else(|_| "[]".to_owned())
    }

    /// URL query string (no leading `?`).
    #[must_use]
    pub fn query(&self, reqid: u64, bootstrap: &Bootstrap) -> String {
        let mut out = format!(
            "hl={}&_reqid={reqid}&rt=c",
            encode_component(&self.language)
        );
        if let Some(bl) = &bootstrap.build_label {
            out.push_str("&bl=");
            out.push_str(&encode_component(bl));
        }
        if let Some(sid) = &bootstrap.session_id {
            out.push_str("&f.sid=");
            out.push_str(&encode_component(sid));
        }
        out
    }

    /// `application/x-www-form-urlencoded` body.
    #[must_use]
    pub fn form_body(&self, access_token: &str) -> String {
        let outer = serde_json::to_string(&json!([null, self.inner_jspb()]))
            .unwrap_or_else(|_| "[null,\"[]\"]".to_owned());
        format!(
            "at={}&f.req={}",
            encode_component(access_token),
            encode_component(&outer)
        )
    }
}

/// Caller-supplied model selector for `HEADER_MODEL`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSelector {
    /// Internal model id, e.g. the flash id `fbb127bbb056c959`.
    pub model_id: String,
    /// `capacity_tail` in the model header (1 = free tier, 4 = AI Pro).
    pub capacity_tail: u32,
    /// Model number, e.g. 1 = flash, 3 = pro.
    pub model_number: u32,
}

impl ModelSelector {
    /// `[1,null,null,null,"<id>",null,null,0,[4,5,6,8],null,null,<capacity_tail>,null,null,<model_number>,<thinking>,"<client_session_id>"]`
    /// where `<thinking>` is 2 when `extended_thinking`, else 1.
    #[must_use]
    pub fn header_value(&self, extended_thinking: bool, client_session_id: &str) -> String {
        let thinking = if extended_thinking { 2 } else { 1 };
        serde_json::to_string(&json!([
            1,
            null,
            null,
            null,
            self.model_id,
            null,
            null,
            0,
            [4, 5, 6, 8],
            null,
            null,
            self.capacity_tail,
            null,
            null,
            self.model_number,
            thinking,
            client_session_id,
        ]))
        .unwrap_or_else(|_| "[]".to_owned())
    }
}

fn base_headers(cookie: &str, request_uuid: &str) -> Vec<(String, String)> {
    vec![
        (
            "Content-Type".to_owned(),
            "application/x-www-form-urlencoded;charset=utf-8".to_owned(),
        ),
        ("Origin".to_owned(), "https://gemini.google.com".to_owned()),
        (
            "Referer".to_owned(),
            "https://gemini.google.com/".to_owned(),
        ),
        ("X-Same-Domain".to_owned(), "1".to_owned()),
        ("Cookie".to_owned(), cookie.to_owned()),
        (
            HEADER_REQUEST_ID.to_owned(),
            serde_json::to_string(&json!([request_uuid, 1]))
                .unwrap_or_else(|_| format!("[\"{request_uuid}\",1]")),
        ),
    ]
}

/// Headers for one `StreamGenerate` POST. `cookie` is the raw `Cookie:` header value.
#[must_use]
pub fn generate_headers(
    request: &GenerateRequest,
    _bootstrap: &Bootstrap,
    cookie: &str,
    selector: Option<&ModelSelector>,
    client_session_id: &str,
) -> Vec<(String, String)> {
    let mut headers = base_headers(cookie, &request.request_uuid);
    if let Some(sel) = selector {
        headers.push((
            HEADER_MODEL.to_owned(),
            sel.header_value(request.extended_thinking, client_session_id),
        ));
        headers.push((HEADER_MODEL_FLAGS_A.to_owned(), "[0]".to_owned()));
        headers.push((HEADER_MODEL_FLAGS_B.to_owned(), "[0,0,0]".to_owned()));
    }
    headers
}

/// One `batchexecute` call. Only `GetUserStatus` (`payload` = `"[]"`) is used here.
#[derive(Clone, Debug)]
pub struct BatchRequest {
    pub rpc_id: &'static str,
    pub payload: String,
    pub language: String,
    pub request_uuid: String,
}

impl BatchRequest {
    #[must_use]
    pub fn user_status(language: &str, request_uuid: String) -> Self {
        Self {
            rpc_id: RPC_GET_USER_STATUS,
            payload: "[]".to_owned(),
            language: language.to_owned(),
            request_uuid,
        }
    }

    #[must_use]
    pub fn query(&self, reqid: u64, bootstrap: &Bootstrap) -> String {
        let mut out = format!(
            "rpcids={}&hl={}&_reqid={reqid}&rt=c&source-path=%2Fapp",
            encode_component(self.rpc_id),
            encode_component(&self.language),
        );
        if let Some(bl) = &bootstrap.build_label {
            out.push_str("&bl=");
            out.push_str(&encode_component(bl));
        }
        if let Some(sid) = &bootstrap.session_id {
            out.push_str("&f.sid=");
            out.push_str(&encode_component(sid));
        }
        out
    }

    #[must_use]
    pub fn form_body(&self, access_token: &str) -> String {
        let outer = serde_json::to_string(&json!([[[self.rpc_id, self.payload, null, "generic"]]]))
            .unwrap_or_else(|_| "[]".to_owned());
        format!(
            "at={}&f.req={}",
            encode_component(access_token),
            encode_component(&outer)
        )
    }

    #[must_use]
    pub fn headers(&self, _bootstrap: &Bootstrap, cookie: &str) -> Vec<(String, String)> {
        let mut headers = base_headers(cookie, &self.request_uuid);
        headers.push((
            HEADER_MODEL.to_owned(),
            "[1,null,null,null,null,null,null,null,[4,5,6,8],null,null,null,null,null,null,null]"
                .to_owned(),
        ));
        headers
    }
}
