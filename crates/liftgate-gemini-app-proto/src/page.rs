//! The tokens on the `/app` page.

use std::fmt;

/// What the signed-in page hands its own requests. `Debug` hides the form token.
#[derive(Clone, PartialEq, Eq)]
pub struct PageTokens {
    /// `SNlM0e`, the form token (`at`) every request carries.
    pub(crate) form: String,
    /// `cfb2h`, sent back as `bl`.
    pub(crate) build_label: Option<String>,
    /// `FdrFJe`, sent back as `f.sid`.
    pub(crate) session_id: Option<String>,
}

impl PageTokens {
    /// `None` when the page has no form token: it is not a signed-in one.
    #[must_use]
    pub fn parse(html: &str) -> Option<Self> {
        Some(Self {
            form: string_field(html, "SNlM0e")?,
            build_label: string_field(html, "cfb2h"),
            session_id: string_field(html, "FdrFJe"),
        })
    }
}

impl fmt::Debug for PageTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageTokens")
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
