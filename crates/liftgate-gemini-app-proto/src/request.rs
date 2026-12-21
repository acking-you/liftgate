//! The tokens on the `/app` page, where a conversation continues from, and one
//! `StreamGenerate` request.

use std::fmt;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::{ORIGIN, SessionCookie};

const HEADER_REQUEST_ID: &str = "x-goog-ext-525005358-jspb";
const HEADER_MODEL: &str = "x-goog-ext-525001261-jspb";
const HEADER_MODEL_FLAGS_A: &str = "x-goog-ext-73010989-jspb";
const HEADER_MODEL_FLAGS_B: &str = "x-goog-ext-73010990-jspb";

/// Everything but the unreserved characters of RFC 3986.
const FORM: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// What the signed-in `/app` page hands its own requests. `Debug` hides the token.
#[derive(Clone, PartialEq, Eq)]
pub struct Bootstrap {
    /// `SNlM0e`, the form token (`at`) every request carries.
    access_token: String,
    /// `cfb2h`, sent back as `bl`.
    build_label: Option<String>,
    /// `FdrFJe`, sent back as `f.sid`.
    session_id: Option<String>,
}

impl Bootstrap {
    /// `None` when the page has no form token: it is not a signed-in one.
    #[must_use]
    pub fn parse(html: &str) -> Option<Self> {
        Some(Self {
            access_token: string_field(html, "SNlM0e")?,
            build_label: string_field(html, "cfb2h"),
            session_id: string_field(html, "FdrFJe"),
        })
    }
}

impl fmt::Debug for Bootstrap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bootstrap")
            .field("build_label", &self.build_label)
            .finish_non_exhaustive()
    }
}

/// The non-empty string value of `"key": "value"` in the JSON embedded in a page.
fn string_field(html: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    html.match_indices(&needle).find_map(|(at, _)| {
        let value = html
            .get(at + needle.len()..)?
            .trim_start()
            .strip_prefix(':')?;
        serde_json::Deserializer::from_str(value)
            .into_iter::<String>()
            .next()?
            .ok()
            .filter(|value| !value.is_empty())
    })
}

/// Where the next message continues from: the server's ids for the conversation, its last reply
/// and that reply's draft, and the context it saved. Sent back as received, since it means
/// something only to the server; a message with the default starts a conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversation([Value; 10]);

const DRAFT_SLOT: usize = 2;
const CONTEXT_SLOT: usize = 9;

impl Default for Conversation {
    fn default() -> Self {
        let mut slots = [const { Value::Null }; 10];
        for id in [0, 1, DRAFT_SLOT, CONTEXT_SLOT] {
            slots[id] = json!("");
        }
        Self(slots)
    }
}

impl Conversation {
    /// Takes the ids in `update`. Replies send them piecemeal, so an empty slot keeps its value.
    pub(crate) fn merge(&mut self, update: &[Value]) {
        for (slot, value) in self.0.iter_mut().zip(update) {
            if !value.is_null() && value.as_str() != Some("") {
                slot.clone_from(value);
            }
        }
    }

    pub(crate) fn set_draft(&mut self, id: &str) {
        self.0[DRAFT_SLOT] = json!(id);
    }

    pub(crate) fn set_context(&mut self, context: &str) {
        self.0[CONTEXT_SLOT] = json!(context);
    }
}

/// Picks a model other than the account's default, by the ids the web app uses for it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModelSelector {
    pub model_id: String,
    pub capacity_tail: u32,
    pub model_number: u32,
}

impl ModelSelector {
    fn header(&self, client_id: &str) -> String {
        json!([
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
            1,
            client_id,
        ])
        .to_string()
    }
}

/// One message to the chat.
#[derive(Clone, Copy)]
pub struct GenerateRequest<'a> {
    pub prompt: &'a str,
    pub conversation: &'a Conversation,
    /// The interface language, e.g. `en`.
    pub language: &'a str,
    /// An upper-case UUID of this request.
    pub request_id: &'a str,
}

impl GenerateRequest<'_> {
    /// The query string, without its `?`.
    #[must_use]
    pub fn query(&self, bootstrap: &Bootstrap) -> String {
        let mut query = format!("hl={}&_reqid=100000&rt=c", encode(self.language));
        for (name, value) in [
            ("bl", &bootstrap.build_label),
            ("f.sid", &bootstrap.session_id),
        ] {
            if let Some(value) = value {
                query.push_str(&format!("&{name}={}", encode(value)));
            }
        }
        query
    }

    /// The `application/x-www-form-urlencoded` body.
    #[must_use]
    pub fn form(&self, bootstrap: &Bootstrap) -> String {
        let request = json!([null, self.fields().to_string()]).to_string();
        format!(
            "at={}&f.req={}",
            encode(&bootstrap.access_token),
            encode(&request)
        )
    }

    /// The positional fields the web app sends. Unnamed ones hold what it sends for a plain,
    /// streamed text message.
    fn fields(&self) -> Value {
        let mut fields = vec![Value::Null; 81];
        for (slot, value) in [
            (0, json!([self.prompt, 0, null, null, null, null, 0])),
            (1, json!([self.language])),
            (2, json!(self.conversation.0)),
            (6, json!([1])),
            // Stream the reply.
            (7, json!(1)),
            (10, json!(1)),
            (11, json!(0)),
            (17, json!([[0]])),
            (18, json!(0)),
            (27, json!(1)),
            (30, json!([4])),
            (41, json!([1])),
            (53, json!(0)),
            (59, json!(self.request_id)),
            (61, json!([])),
            (68, json!(1)),
            (79, json!(1)),
            (80, json!(1)),
        ] {
            fields[slot] = value;
        }
        Value::Array(fields)
    }

    /// The headers, the session cookie among them.
    #[must_use]
    pub fn headers(
        &self,
        cookie: &SessionCookie,
        model: Option<&ModelSelector>,
        client_id: &str,
    ) -> Vec<(String, String)> {
        let mut headers = vec![
            (
                "Content-Type",
                "application/x-www-form-urlencoded;charset=utf-8".to_owned(),
            ),
            ("Origin", ORIGIN.to_owned()),
            ("Referer", format!("{ORIGIN}/")),
            ("X-Same-Domain", "1".to_owned()),
            ("Cookie", cookie.header().to_owned()),
            (HEADER_REQUEST_ID, json!([self.request_id, 1]).to_string()),
        ];
        if let Some(model) = model {
            headers.extend([
                (HEADER_MODEL, model.header(client_id)),
                (HEADER_MODEL_FLAGS_A, "[0]".to_owned()),
                (HEADER_MODEL_FLAGS_B, "[0,0,0]".to_owned()),
            ]);
        }
        headers
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect()
    }
}

fn encode(value: &str) -> String {
    utf8_percent_encode(value, FORM).to_string()
}
