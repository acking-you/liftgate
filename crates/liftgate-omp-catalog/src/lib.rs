//! What Liftgate knows of Oh My Pi (`omp --mode rpc`) beyond what it shares with Pi, which it is
//! a fork of (`liftgate-pi-catalog`: the catalog entry and model types, provider slugs and the
//! `/lg_sync` protocol): the providers `omp login` signs in to, how its models rank, and the files
//! a gateway session starts it with. No async runtime, HTTP or I/O.

mod auth;
mod session;

pub use auth::{
    DEFAULT_OMP_AUTH_PROVIDER, OMP_AUTH_PROVIDERS, find_omp_auth_provider, omp_login_slug,
    routable_models, subscription_rank,
};
pub use session::{LIFTGATE_OMP_RPC_BRIDGE_MJS, LIFTGATE_OMP_RPC_CONFIG_YML};
