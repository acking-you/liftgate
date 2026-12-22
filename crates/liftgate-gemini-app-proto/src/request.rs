//! One `StreamGenerate` request: a message to the chat.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};

use crate::{Conversation, GENERATE_PATH, PageTokens};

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
    /// `None` leaves the account's default model.
    pub model: Option<&'a ModelSelector>,
    /// An upper-case UUID of this request.
    pub request_id: &'a str,
    /// An upper-case UUID of this client, the same in all its requests.
    pub client_id: &'a str,
}

impl GenerateRequest<'_> {
    /// The path and query string.
    #[must_use]
    pub fn target(&self, tokens: &PageTokens) -> String {
        let mut target = format!(
            "{GENERATE_PATH}?hl={}&_reqid=100000&rt=c",
            encode(self.language)
        );
        for (name, value) in [("bl", &tokens.build_label), ("f.sid", &tokens.session_id)] {
            if let Some(value) = value {
                target.push_str(&format!("&{name}={}", encode(value)));
            }
        }
        target
    }

    /// The `application/x-www-form-urlencoded` body.
    #[must_use]
    pub fn form(&self, tokens: &PageTokens) -> String {
        let request = json!([null, self.fields().to_string()]).to_string();
        format!("at={}&f.req={}", encode(&tokens.form), encode(&request))
    }

    /// The positional fields the web app sends. Unnamed ones hold what it sends for a plain,
    /// streamed text message.
    fn fields(&self) -> Value {
        let mut fields = vec![Value::Null; 81];
        for (slot, value) in [
            (0, json!([self.prompt, 0, null, null, null, null, 0])),
            (1, json!([self.language])),
            (2, json!(self.conversation.slots())),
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

    /// The headers of the protocol. Where the request goes and who is signed in is the
    /// caller's to add.
    #[must_use]
    pub fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![
            (
                "Content-Type",
                "application/x-www-form-urlencoded;charset=utf-8".to_owned(),
            ),
            ("X-Same-Domain", "1".to_owned()),
            (HEADER_REQUEST_ID, json!([self.request_id, 1]).to_string()),
        ];
        if let Some(model) = self.model {
            headers.extend([
                (HEADER_MODEL, model.header(self.client_id)),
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
