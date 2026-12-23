//! The usage limits on the `/usage` page.

use serde::Deserialize;

/// How much of an account's allowance is used.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub(crate) struct Usage {
    pub(crate) pools: Vec<Pool>,
}

/// One allowance that fills up again, such as `GXU_WEEKLY`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pool {
    pub(crate) pool_type: String,
    /// The used share, 0 to 1.
    pub(crate) percentage_used: f64,
    gxu: Option<Window>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    window_refreshes_at: Option<String>,
}

impl Pool {
    /// When it is full again, in RFC 3339.
    pub(crate) fn refreshes_at(&self) -> Option<&str> {
        self.gxu.as_ref()?.window_refreshes_at.as_deref()
    }
}

impl Usage {
    /// Reads the limits out of the page. It holds the answer to its own query as JSON inside a
    /// JSON string, beside other answers that name only some of the fields.
    pub(crate) fn parse(html: &str) -> Option<Self> {
        const FIELD: &str = r#"\"getUsageInfo\":"#;
        html.match_indices(FIELD).find_map(|(at, _)| {
            let escaped = format!("\"{}", html.get(at + FIELD.len()..)?);
            let json = first::<String>(&escaped)?;
            first(&json)
        })
    }
}

/// The JSON value `text` begins with.
fn first<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::Deserializer::from_str(text)
        .into_iter()
        .next()?
        .ok()
}
