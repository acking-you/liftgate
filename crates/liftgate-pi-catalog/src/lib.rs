//! What Liftgate knows of Pi (`pi --mode rpc`) as a provider: the sign-in providers
//! `pi auth login` offers, which listed model serves a requested id, and the bridge extension that
//! hands Pi the caller's tools. No async runtime, HTTP or I/O.

mod auth;
mod bridge;
mod models;

pub use auth::{
    DEFAULT_PI_AUTH_PROVIDER, GOOGLE_AI_ULTRA_PROVIDER_ID, PI_AUTH_PROVIDERS, PiAuthCategory,
    PiAuthProviderEntry, find_pi_auth_provider, is_valid_pi_provider_slug, subscription_rank,
};
pub use bridge::{
    LIFTGATE_PI_RPC_BRIDGE_MJS, PI_RPC_SYNC_ACK_KEY, PI_RPC_SYNC_COMMAND, PI_RPC_SYNC_TOKEN_ENV,
    PI_RPC_TOOL_CALL_UI_TITLE,
};
pub use models::{
    PiRpcModelDescriptor, Thinking, recommend_default_and_fast_models, routable_models,
    routable_models_ranked, select_pi_rpc_model,
};

/// The provider `lg config pi` and `lg pi` register in Pi (`models.json`, the session extension):
/// its models are this gateway's own, so a Pi instance never routes to them.
pub const LIFTGATE_PROVIDER_ID: &str = "agy";
