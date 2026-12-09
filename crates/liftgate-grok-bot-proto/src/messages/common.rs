//! Shared Protobuf v3 well-known types (`google.protobuf.Timestamp`), error details,
//! and enum/message helper macros.

use std::collections::BTreeMap;

use crate::wire::{ProtoDecodeError, ProtoMessage, ProtoReader, ProtoWriter, WireType};

/// A fieldless message still validates and skips unknown wire fields.
pub(crate) trait EmptyProtoMessage: Default {}

impl<T: EmptyProtoMessage> ProtoMessage for T {
    fn encode_fields(&self, _writer: &mut ProtoWriter) {}

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        reader.skip_field(field_number, wire_type)
    }
}

macro_rules! proto_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            #[default]
            $zero_variant:ident = 0,
            $($variant:ident = $val:literal),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        $vis enum $name {
            #[default]
            $zero_variant,
            $($variant,)*
            Unknown(i32),
        }

        impl $crate::wire::ProtoEnum for $name {
            fn to_i32(self) -> i32 {
                match self {
                    Self::$zero_variant => 0,
                    $(Self::$variant => $val,)*
                    Self::Unknown(raw) => raw,
                }
            }

            fn from_i32(value: i32) -> Self {
                match value {
                    0 => Self::$zero_variant,
                    $($val => Self::$variant,)*
                    other => Self::Unknown(other),
                }
            }
        }
    };
}

macro_rules! impl_proto_inherent {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl $ty {
                #[must_use]
                pub fn encode(&self) -> Vec<u8> {
                    <Self as $crate::wire::ProtoMessage>::encode_to_vec(self)
                }

                #[must_use]
                pub fn encode_bytes(&self) -> bytes::Bytes {
                    <Self as $crate::wire::ProtoMessage>::encode_to_bytes(self)
                }

                pub fn decode(buf: &[u8]) -> Result<Self, $crate::wire::ProtoDecodeError> {
                    <Self as $crate::wire::ProtoMessage>::decode(buf)
                }
            }
        )+
    };
}

pub(crate) use {impl_proto_inherent, proto_enum};

/// `google.protobuf.Timestamp` (`1: int64 seconds`, `2: int32 nanos`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ProtoTimestamp {
    pub seconds: i64,
    pub nanos: i32,
}

impl ProtoTimestamp {
    #[must_use]
    pub const fn to_unix_ms(self) -> i64 {
        self.seconds
            .saturating_mul(1_000)
            .saturating_add((self.nanos / 1_000_000) as i64)
    }

    #[must_use]
    pub const fn from_unix_ms(unix_ms: i64) -> Self {
        let seconds = unix_ms.div_euclid(1_000);
        let rem_ms = unix_ms.rem_euclid(1_000) as i32;
        Self {
            seconds,
            nanos: rem_ms * 1_000_000,
        }
    }
}

impl ProtoMessage for ProtoTimestamp {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_i64(1, self.seconds);
        writer.write_i32(2, self.nanos);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.seconds = reader.read_i64(1, wire_type)?,
            2 => self.nanos = reader.read_i32(2, wire_type)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

proto_enum! {
    /// `aiserver.v1.ErrorDetails.Error` enum codes attached to Connect RPC details and `turn_failed`.
    pub enum ErrorDetailsCode {
        #[default]
        Unspecified = 0,
        BadApiKey = 1,
        NotLoggedIn = 2,
        InvalidAuthId = 3,
        NotHighEnoughPermissions = 4,
        BadModelName = 5,
        UserNotFound = 6,
        FreeUserRateLimitExceeded = 7,
        ProUserRateLimitExceeded = 8,
        FreeUserUsageLimit = 9,
        ProUserUsageLimit = 10,
        AuthTokenNotFound = 11,
        AuthTokenExpired = 12,
        OpenAi = 13,
        OpenAiRateLimitExceeded = 14,
        AgentRequiresLogin = 18,
        MaxTokens = 20,
        UserAbortedRequest = 21,
        GenericRateLimitExceeded = 22,
        ProUserOnly = 23,
        Timeout = 25,
        Gpt4VisionPreviewRateLimit = 28,
        CustomMessage = 29,
        OutdatedClient = 30,
        ClaudeImageTooLarge = 31,
        FileNotFound = 33,
        ApiKeyRateLimit = 34,
        Debounced = 35,
        BadRequest = 36,
        RepositoryIsNotInitialized = 37,
        Unauthorized = 38,
        NotFound = 39,
        Deprecated = 40,
        ResourceExhausted = 41,
        BadUserApiKey = 42,
        ConversationTooLong = 43,
        UsagePricingRequired = 44,
        UsagePricingRequiredChangeable = 45,
        GithubNoUserCredentials = 46,
        GithubUserNoAccess = 47,
        GithubAppNoAccess = 48,
        GithubMultipleOwners = 49,
        RateLimited = 50,
        RateLimitedChangeable = 51,
        Custom = 52,
        HooksBlocked = 53,
        SuspiciousUsageBlocked = 54,
        ExtensionHostTimeout = 55,
        NetworkError = 56,
        ProviderError = 57,
        ModelBlocked = 58,
        Internal = 59,
        MaxModeRequired = 60,
        ModelNoLongerSupported = 61,
        PricingWarning = 62,
        SlowPool = 63,
        UnsupportedRegion = 64,
        AccountClosed = 65,
        TenantRestrictionViolation = 66,
        FreeTierUpgradeRequired = 67,
        RunLimitReached = 68,
    }
}

/// `aiserver.v1.CustomErrorDetails` (`1: title`, `2: detail`, `3: allow_command_links?`,
/// `4: is_retryable?`, `5: show_request_id?`, `6: should_show_immediate_error?`,
/// `7: map<string, string> additional_info`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustomErrorDetails {
    pub title: String,
    pub detail: String,
    pub allow_command_links: Option<bool>,
    pub is_retryable: Option<bool>,
    pub show_request_id: Option<bool>,
    pub should_show_immediate_error: Option<bool>,
    pub additional_info: BTreeMap<String, String>,
}

impl ProtoMessage for CustomErrorDetails {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_string(1, &self.title);
        writer.write_string(2, &self.detail);
        writer.write_opt_bool(3, self.allow_command_links);
        writer.write_opt_bool(4, self.is_retryable);
        writer.write_opt_bool(5, self.show_request_id);
        writer.write_opt_bool(6, self.should_show_immediate_error);
        writer.write_string_map(7, &self.additional_info);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.title = reader.read_string(1, wire_type)?,
            2 => self.detail = reader.read_string(2, wire_type)?,
            3 => self.allow_command_links = Some(reader.read_bool(3, wire_type)?),
            4 => self.is_retryable = Some(reader.read_bool(4, wire_type)?),
            5 => self.show_request_id = Some(reader.read_bool(5, wire_type)?),
            6 => self.should_show_immediate_error = Some(reader.read_bool(6, wire_type)?),
            7 => reader.read_string_map_entry(7, wire_type, &mut self.additional_info)?,
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

/// `aiserver.v1.ErrorDetails` (`1: Error error`, `2: CustomErrorDetails details`, `3: optional bool is_expected`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ErrorDetails {
    pub error: ErrorDetailsCode,
    pub details: Option<CustomErrorDetails>,
    pub is_expected: Option<bool>,
}

impl ProtoMessage for ErrorDetails {
    fn encode_fields(&self, writer: &mut ProtoWriter) {
        writer.write_enum(1, self.error);
        writer.write_opt_message(2, self.details.as_ref());
        writer.write_opt_bool(3, self.is_expected);
    }

    fn merge_field(
        &mut self,
        field_number: u32,
        wire_type: WireType,
        reader: &mut ProtoReader<'_>,
    ) -> Result<(), ProtoDecodeError> {
        match field_number {
            1 => self.error = reader.read_enum(1, wire_type)?,
            2 => reader.merge_optional_message(2, wire_type, &mut self.details)?,
            3 => self.is_expected = Some(reader.read_bool(3, wire_type)?),
            _ => reader.skip_field(field_number, wire_type)?,
        }
        Ok(())
    }
}

impl_proto_inherent!(ProtoTimestamp, CustomErrorDetails, ErrorDetails);
