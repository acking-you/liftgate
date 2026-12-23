//! The usage limits, as the page's script takes them from Gemini's usage page.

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
