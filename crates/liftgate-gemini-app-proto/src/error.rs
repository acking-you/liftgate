//! Account status, stream error codes, and frame decode errors.

/// Numeric status from `GetUserStatus` (`part_body[14]`) and error codes inside stream parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountStatus {
    Available,
    TemporarilyUnavailable,
    Unauthenticated,
    Rejected,
    Untrusted,
    TosPending,
    TosOutOfDate,
    GuardianRejected,
    GuardianApprovalRequired,
    LocationRejected,
    Unknown(i64),
}

impl AccountStatus {
    #[must_use]
    pub fn from_code(code: i64) -> Self {
        match code {
            1000 => Self::Available,
            1014 => Self::TemporarilyUnavailable,
            1016 => Self::Unauthenticated,
            1021 => Self::Rejected,
            1033 => Self::Untrusted,
            1040 => Self::TosPending,
            1042 => Self::TosOutOfDate,
            1054 => Self::GuardianRejected,
            1057 => Self::GuardianApprovalRequired,
            1060 => Self::LocationRejected,
            other => Self::Unknown(other),
        }
    }

    #[must_use]
    pub fn code(self) -> i64 {
        match self {
            Self::Available => 1000,
            Self::TemporarilyUnavailable => 1014,
            Self::Unauthenticated => 1016,
            Self::Rejected => 1021,
            Self::Untrusted => 1033,
            Self::TosPending => 1040,
            Self::TosOutOfDate => 1042,
            Self::GuardianRejected => 1054,
            Self::GuardianApprovalRequired => 1057,
            Self::LocationRejected => 1060,
            Self::Unknown(code) => code,
        }
    }

    #[must_use]
    pub fn is_available(self) -> bool {
        matches!(self, Self::Available)
    }
}

/// Error codes reported inside `StreamGenerate` reply parts (`part[5][2][0][1][0]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeminiAppErrorCode {
    Temporary,
    UsageLimitExceeded,
    ModelInconsistent,
    ModelHeaderInvalid,
    IpBlocked,
    Other(i64),
}

impl GeminiAppErrorCode {
    #[must_use]
    pub fn from_code(code: i64) -> Self {
        match code {
            1013 => Self::Temporary,
            1037 => Self::UsageLimitExceeded,
            1050 => Self::ModelInconsistent,
            1052 => Self::ModelHeaderInvalid,
            1060 => Self::IpBlocked,
            other => Self::Other(other),
        }
    }

    #[must_use]
    pub fn code(self) -> i64 {
        match self {
            Self::Temporary => 1013,
            Self::UsageLimitExceeded => 1037,
            Self::ModelInconsistent => 1050,
            Self::ModelHeaderInvalid => 1052,
            Self::IpBlocked => 1060,
            Self::Other(code) => code,
        }
    }
}

/// Typed decode error used by the stream parser.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("Gemini App reply frame is not valid JSON")]
    Json(#[from] serde_json::Error),
}
