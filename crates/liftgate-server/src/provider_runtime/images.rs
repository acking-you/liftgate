//! Resolve a driver only after the routing graph has selected its instance.
//! Image requests are independent, non-idempotent operations, never chat continuations.

use liftgate_images::{ImageModel, ImageProvider, ImageRequest, ImageResponse};
use liftgate_provider_agy_images as agy;
use liftgate_provider_instances::{AgySignIn, HomeError, prepare_command, require_version};
use liftgate_resource_budget::{Permit, WorkerPermit};
use liftgate_types::error::format_error_chain;
use liftgate_types::provider::{ProviderDriverKind, ProviderProfileConfig};

use super::{ProviderRegistry, ProviderRuntimeRegistry};
use crate::{acp_client::AcpBackend, error::GatewayError, routes::AppState};

/// Return once the client transport has accepted the image. Implementations
/// may buffer a batch, or release each image as it is streamed.
pub(crate) trait Delivery {
    fn push(
        &mut self,
        index: usize,
        image: ImageResponse,
    ) -> impl Future<Output = Result<(), Error>> + Send;
}

#[derive(Clone, Copy)]
pub(crate) enum Driver {
    Antigravity,
}

impl Driver {
    fn for_provider(provider: ProviderDriverKind) -> Option<Self> {
        match provider {
            ProviderDriverKind::AgyAcp => Some(Self::Antigravity),
            ProviderDriverKind::CodexAppServer
            | ProviderDriverKind::GrokAcp
            | ProviderDriverKind::ClaudeCode
            | ProviderDriverKind::CodeBuddyAcp
            | ProviderDriverKind::GrokBot
            | ProviderDriverKind::GeminiApp
            | ProviderDriverKind::PiRpc
            | ProviderDriverKind::OmpRpc
            | ProviderDriverKind::OpenAiResponses
            | ProviderDriverKind::AnthropicMessages
            | ProviderDriverKind::GoogleGemini => None,
        }
    }

    pub(crate) fn for_profile(
        registry: &ProviderRegistry,
        profile: &ProviderProfileConfig,
    ) -> Option<Self> {
        let driver = Self::for_provider(profile.driver)?;
        match driver {
            Self::Antigravity => agy_account(registry, profile).map(|_| driver),
        }
    }

    pub(crate) fn models(self) -> &'static [ImageModel] {
        match self {
            Self::Antigravity => agy::AgyImages::MODELS,
        }
    }

    pub(crate) fn select(self, model: Option<&str>) -> Option<&'static str> {
        let models = self.models();
        Some(match model {
            None | Some("auto") => models.first()?.id,
            Some(name) => models.iter().find(|m| m.accepts(name))?.id,
        })
    }

    /// Resolve names for graph matching before an instance has been selected.
    pub(crate) fn canonical_model(name: &str) -> Option<&'static str> {
        ProviderDriverKind::ALL
            .into_iter()
            .filter_map(Self::for_provider)
            .find_map(|driver| driver.select(Some(name)))
    }

    pub(crate) async fn run<B: AcpBackend>(
        self,
        state: &AppState<B>,
        profile: &ProviderProfileConfig,
        request: ImageRequest,
        delivery: &mut impl Delivery,
    ) -> Result<(), Error> {
        let permit = Permit::wait_for_turn().await.ok_or(Error::Busy)?;
        match self {
            Self::Antigravity => {
                let (provider, request, permit) =
                    agy_provider(state, profile, request, permit).await?;
                let registry = state.telemetry.provider_registry();
                if ProviderRuntimeRegistry::single_cli() {
                    registry.release_idle_cli(None).await;
                }
                let _worker = WorkerPermit::acquire_or_reclaim(
                    state.pool.park_one_idle_worker(&state.agy_backends),
                )
                .await
                .map_err(|_| Error::Busy)?;
                run_provider(provider, request, permit, delivery).await
            }
        }
    }
}

async fn run_provider<P: ImageProvider>(
    mut provider: P,
    mut request: ImageRequest,
    mut permit: Permit,
    delivery: &mut impl Delivery,
) -> Result<(), Error>
where
    Error: From<P::Error>,
{
    for index in 0..request.options.count().get() {
        let source = provider.generate(&request).await.map_err(Error::from)?;
        // The blocking task owns the permit until the bounded pixel work ends,
        // even if its HTTP caller disconnects during encoding.
        let rendered;
        (request, permit, rendered) = tokio::task::spawn_blocking(move || {
            let result = request
                .options
                .render(source, crate::telemetry::unix_timestamp_ms() / 1000);
            (request, permit, result)
        })
        .await?;
        // Apply backpressure before starting the next potentially billable call.
        delivery.push(usize::from(index), rendered?).await?;
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("Image response closed")]
    Cancelled,
    #[error("Image generator busy")]
    Busy,
    #[error("Image generator unavailable for this instance")]
    Unavailable,
    #[error(transparent)]
    NotIsolated(HomeError),
    #[error("Invalid image input")]
    Input(#[from] liftgate_images::InvalidRequest),
    #[error("Could not prepare the image worker")]
    Prepare(#[from] tokio::task::JoinError),
    #[error("Antigravity failed to generate the image")]
    Antigravity(#[from] agy::Error),
    #[error("Image processing failed")]
    Render(#[from] liftgate_images::RenderError),
}

impl Error {
    pub(crate) fn gateway_error(&self) -> GatewayError {
        use axum::http::StatusCode;
        let (status, code, message) = match self {
            Self::Cancelled => return GatewayError::from(crate::error::AcpError::Cancelled),
            Self::Busy => return GatewayError::gateway_busy(),
            Self::Input(err) => {
                return GatewayError::UpstreamProviderHttp {
                    status: StatusCode::BAD_REQUEST,
                    openai_type: "invalid_request_error",
                    openai_code: "invalid_image_request",
                    anthropic_type: "invalid_request_error",
                    message: err.to_string(),
                };
            }
            Self::NotIsolated(err) => {
                return GatewayError::UpstreamProviderHttp {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    openai_type: "server_error",
                    openai_code: "image_provider_unavailable",
                    anthropic_type: "api_error",
                    message: format_error_chain(err),
                };
            }
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "image_provider_unavailable",
                "Select a configured image provider. Antigravity requires a signed-in agy with a standard or Liftgate-managed home.",
            ),
            Self::Antigravity(agy::Error::Helper(_)) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "image_provider_unavailable",
                "Liftgate's own program was moved or renamed, and drawing needs it. Restart Liftgate.",
            ),
            Self::Antigravity(agy::Error::Capacity) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "image_model_at_capacity",
                "The image model is temporarily at capacity. No image was returned.",
            ),
            Self::Antigravity(agy::Error::Quota) => (
                StatusCode::TOO_MANY_REQUESTS,
                "image_quota_exceeded",
                "The image provider reported exhausted quota. Check image usage before retrying.",
            ),
            Self::Prepare(_) | Self::Antigravity(_) => (
                StatusCode::BAD_GATEWAY,
                "image_generation_failed",
                "Image generation did not return a usable artifact. A picture to edit has to come with the request. Otherwise check agy version, sign-in and image quota before trying again.",
            ),
            Self::Render(liftgate_images::RenderError::Opaque) => (
                StatusCode::BAD_GATEWAY,
                "image_not_transparent",
                "The provider returned an opaque image. Request background=auto or use a model with transparency.",
            ),
            Self::Render(_) => (
                StatusCode::BAD_GATEWAY,
                "invalid_generated_image",
                "The provider returned an invalid or oversized image.",
            ),
        };
        GatewayError::UpstreamProviderHttp {
            status,
            openai_type: "server_error",
            openai_code: code,
            anthropic_type: "api_error",
            message: message.to_owned(),
        }
    }
}

/// Headless agy and ACP must use the same account. ACP-specific arguments
/// cannot be replayed safely on a headless invocation. Refuse that profile
/// during discovery as well as execution rather than using the default home.
fn agy_account(registry: &ProviderRegistry, profile: &ProviderProfileConfig) -> Option<AgySignIn> {
    let data_dir = registry.checked_data_dir(profile).ok()?;
    if !profile.command_args.is_empty()
        || (profile.uses_default_isolated_dir() && data_dir.is_none())
    {
        return None;
    }
    match liftgate_provider_instances::agy_sign_in(
        profile,
        data_dir.as_deref(),
        registry.state_root().as_deref(),
    ) {
        AgySignIn::Own(home) => Some(AgySignIn::Own(home)),
        AgySignIn::Shared if data_dir.is_none() => Some(AgySignIn::Shared),
        AgySignIn::Shared | AgySignIn::Unavailable => None,
    }
}

async fn agy_provider<B: AcpBackend>(
    state: &AppState<B>,
    profile: &ProviderProfileConfig,
    mut request: ImageRequest,
    permit: Permit,
) -> Result<(agy::AgyImages, ImageRequest, Permit), Error> {
    let registry = state.telemetry.provider_registry();
    let sign_in = agy_account(&registry, profile).ok_or(Error::Unavailable)?;
    let launch = state
        .resolve_agy_backend(profile)
        .await
        .map_err(|_| Error::Unavailable)?
        .agy_launch()
        .ok_or(Error::Unavailable)?;
    let mut command = std::process::Command::new(launch.binary);
    crate::platform::configure_acp_std_child_env(&mut command, launch.proxy.as_ref());
    command.env_remove("LIFTGATE_API_KEY");
    let (own, home) = match sign_in {
        AgySignIn::Own(home) => {
            let dir = home.dir().to_owned();
            (Some(home), dir)
        }
        AgySignIn::Shared => {
            let dir = launch
                .home
                .or_else(std::env::home_dir)
                .ok_or(Error::Unavailable)?;
            command.env("HOME", &dir);
            (None, dir)
        }
        AgySignIn::Unavailable => return Err(Error::Unavailable),
    };
    // The model that draws would otherwise see the user's own MCP servers.
    let folder = launch.folder;
    let command = tokio::task::spawn_blocking(move || {
        require_version(&command, agy::hook::OLDEST_AGY)?;
        prepare_command(&mut command, own.as_ref(), folder.as_ref()).map(|()| command)
    })
    .await?
    .map_err(Error::NotIsolated)?;
    let max_bytes = state.config.limits.max_body_bytes().get();
    tokio::task::spawn_blocking(move || {
        let references = request.options.take_reference_pngs()?;
        let helper = liftgate_executable_path::own_program().map_err(agy::Error::Io)?;
        let provider =
            agy::AgyImages::prepare(command.into(), home, max_bytes, references, &helper)?;
        Ok((provider, request, permit))
    })
    .await?
}
