//! Typed runtime errors, classified for route-graph failover and cooldowns.

use liftgate_browser_bridge::{BridgeError, Failure};
use liftgate_provider_chat::ChatError;
use liftgate_route_graph::ErrorClass;
use liftgate_spill::HistoryError;
use liftgate_types::quota::{QuotaFailure, QuotaFailureKind};

/// Why a Gemini App call or turn failed.
#[derive(Debug, thiserror::Error)]
pub enum GeminiAppError {
    #[error("the Gemini page in the browser could not be used")]
    Browser(#[from] BridgeError),
    #[error("the Gemini page did not respond")]
    Silent,
    #[error("Liftgate saves its messages to Gemini for the work itself for now")]
    Spared,
    #[error("the turn did not finish within {elapsed_ms} ms")]
    Timeout { elapsed_ms: u64 },
    #[error("Gemini returned an empty reply")]
    EmptyReply,
    #[error("the Gemini page answered in a way this version cannot read")]
    UnreadableAnswer,
    #[error("Gemini repeated an invalid tool call: {reason}")]
    InvalidToolBatch { reason: &'static str },
    #[error("Gemini kept calling local tools without an answer")]
    LocalToolLimit,
    #[error("a part of the history could not be kept for the model to read")]
    History(#[from] HistoryError),
}

impl GeminiAppError {
    /// The word the page's script gave for a failure.
    fn kind(&self) -> &str {
        match self {
            Self::Browser(BridgeError::Failed(Failure { kind, .. })) => kind,
            _ => "",
        }
    }

    /// Google's check that a person is there. Only the person can answer it.
    pub(crate) fn check(&self) -> Option<&Failure> {
        match self {
            Self::Browser(BridgeError::Failed(failure)) if failure.kind == "check" => Some(failure),
            _ => None,
        }
    }

    /// Whether the page or the service did not work as it should, and is better left alone for a
    /// while.
    pub(crate) fn is_trouble(&self) -> bool {
        match self {
            Self::Browser(BridgeError::Failed(_)) => {
                !matches!(self.kind(), "signed_out" | "model" | "limit" | "check")
            }
            Self::Silent => true,
            _ => false,
        }
    }

    /// Whether the page got stuck. Another one may do.
    pub(crate) fn is_stuck(&self) -> bool {
        self.kind() == "page"
    }

    /// Whether no message can have gone out.
    pub(crate) fn is_unsent(&self) -> bool {
        matches!(self, Self::Browser(BridgeError::NotConnected))
            || matches!(self.kind(), "signed_out" | "model" | "limit" | "check")
    }

    /// The failure the quota view shows.
    #[must_use]
    pub fn quota_failure(&self) -> QuotaFailure {
        let (kind, message) = match self {
            Self::Browser(BridgeError::NotConnected | BridgeError::Gone) => (
                QuotaFailureKind::SignedOut,
                "No browser is connected. Connect one in the dashboard",
            ),
            _ if self.kind() == "signed_out" => (
                QuotaFailureKind::SignedOut,
                "The connected browser is not signed in to Gemini",
            ),
            _ if self.check().is_some() => (
                QuotaFailureKind::Upstream,
                "Google asks whether a person is there. Answer it in the browser, then test the instance",
            ),
            Self::UnreadableAnswer => (
                QuotaFailureKind::Malformed,
                "Gemini's usage page shows no limits this version can read",
            ),
            _ => (
                QuotaFailureKind::Upstream,
                "Gemini's usage page could not be read",
            ),
        };
        QuotaFailure {
            kind,
            message: message.to_owned(),
        }
    }
}

impl ChatError for GeminiAppError {
    fn error_class(&self) -> ErrorClass {
        match self {
            // It comes back when the person opens the browser.
            Self::Browser(BridgeError::NotConnected | BridgeError::Gone) => ErrorClass::Connection,
            Self::Browser(BridgeError::Failed(_)) => match self.kind() {
                // Both last until the person does something in the browser.
                "signed_out" | "check" => ErrorClass::AuthFailed,
                "model" => ErrorClass::ModelUnavailable,
                "limit" => ErrorClass::QuotaExhausted,
                _ => ErrorClass::UpstreamUnavailable,
            },
            Self::Silent | Self::Timeout { .. } => ErrorClass::Timeout,
            // Says nothing about the next request, and is not worth another try.
            Self::Spared => ErrorClass::InvalidRequest,
            Self::EmptyReply
            | Self::UnreadableAnswer
            | Self::InvalidToolBatch { .. }
            | Self::LocalToolLimit => ErrorClass::Protocol,
            Self::History(_) => ErrorClass::Unknown,
        }
    }

    fn is_model_only(&self) -> bool {
        self.kind() == "limit"
    }

    fn retry_after_ms(&self) -> Option<u64> {
        None
    }

    fn is_turn_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }
}
