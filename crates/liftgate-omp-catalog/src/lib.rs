//! What Liftgate knows of Oh My Pi (`omp --mode rpc`) as a provider: the sign-in providers
//! `omp login` offers (led by `google-ai-ultra`), which listed model serves a requested id, and
//! the lightweight bridge extension that overrides the session's system prompt and disables idle
//! cache warming while native `set_host_tools` handles client tools. No async runtime, HTTP or I/O.

mod auth;
mod bridge;
mod models;

pub use auth::{
    DEFAULT_OMP_AUTH_PROVIDER, GOOGLE_AI_ULTRA_PROVIDER_ID, OMP_AUTH_PROVIDERS,
    OMP_INHERITED_CREDENTIAL_ENVS, OmpAuthCategory, OmpAuthProviderEntry, find_omp_auth_provider,
    is_valid_omp_provider_slug, resolve_omp_login_slug, subscription_rank,
};
pub use bridge::{
    LIFTGATE_OMP_RPC_BRIDGE_MJS, OMP_RPC_SYNC_ACK_KEY, OMP_RPC_SYNC_COMMAND, OMP_RPC_SYNC_TOKEN_ENV,
};
pub use models::{
    OmpRpcModelDescriptor, recommend_default_and_fast_models, routable_models, select_omp_rpc_model,
};

/// The provider `lg config omp` and `lg omp` register in Oh My Pi (`models.yml`, the session
/// extension): its models are this gateway's own, so an OMP instance never routes to them.
pub const LIFTGATE_PROVIDER_ID: &str = "agy";
