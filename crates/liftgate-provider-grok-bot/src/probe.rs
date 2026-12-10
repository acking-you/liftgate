//! The connection test: the account's access to Grok Bot.

use std::time::Instant;

use liftgate_grok_bot_proto::messages::{
    Empty, GetSandAccessStatusResponse, SandAccessBlockReason, SandAccessState, rpc,
};
use liftgate_types::provider::{ProviderDriverKind, ProviderModelEntry, builtin_models_for_driver};

use crate::{
    client::{RpcClient, UNARY_TIMEOUT},
    config::GrokBotInstanceConfig,
    error::GrokBotRuntimeError,
};

/// What a passing connection test learned.
#[derive(Clone, Debug)]
pub struct GrokBotProbeReport {
    pub endpoint: String,
    pub latency_ms: u64,
    /// The two models every instance serves (`grok-bot-auto`, `grok-bot-chat`).
    pub models: Vec<ProviderModelEntry>,
}

pub(crate) async fn probe(
    client: &RpcClient,
    cfg: &GrokBotInstanceConfig,
) -> Result<GrokBotProbeReport, GrokBotRuntimeError> {
    let started = Instant::now();
    let (access, _) = client
        .unary::<GetSandAccessStatusResponse>(
            cfg,
            rpc::GET_SAND_ACCESS_STATUS,
            &Empty {},
            UNARY_TIMEOUT,
        )
        .await?;
    check_access(&access)?;
    Ok(GrokBotProbeReport {
        endpoint: cfg.endpoint.clone(),
        latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        models: builtin_models_for_driver(ProviderDriverKind::GrokBot),
    })
}

/// Fails when the account may not use Grok Bot, with the server's paywall text or a reason.
fn check_access(access: &GetSandAccessStatusResponse) -> Result<(), GrokBotRuntimeError> {
    use SandAccessBlockReason as R;
    let (state, block_reason) = (access.state(), access.block_reason());
    let blocked = !matches!(block_reason, R::Unspecified | R::None);
    let denied = match state {
        SandAccessState::PaymentRequired | SandAccessState::Unavailable => true,
        SandAccessState::Unspecified => blocked,
        SandAccessState::Granted => false,
    };
    if !denied {
        return Ok(());
    }
    let paywall = access.unified_access_paywall.as_ref().map(|pw| {
        [pw.title.trim(), pw.body.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(": ")
    });
    let reason = paywall.filter(|text| !text.is_empty()).unwrap_or_else(|| {
        match block_reason {
            R::TeamPrivacyMode => "team privacy mode blocks Grok Bot cloud agents",
            R::TeamSetupRequired => "the team must be set up before Grok Bot can be used",
            R::TeamAccessRequired => "a team administrator has not granted Grok Bot access",
            R::NotOffered => "Grok Bot is not offered for this account or region",
            R::FreeTrialAvailable => {
                "activate the Grok Bot trial in Grok Bot.app or on cursor.com first"
            }
            R::PaywallIndividual | R::PaywallTeamMember | R::PaywallTeamAdmin => {
                "a Cursor Pro or SuperGrok plan, or usage credit, is required"
            }
            R::UnderMinimumAge => "the account does not meet Grok Bot's minimum age",
            R::FreeTierTrainingRequired => {
                "the free tier requires accepting data sharing in Grok Bot's settings"
            }
            R::Unspecified | R::None => match state {
                SandAccessState::PaymentRequired => "a plan or payment is required to use Grok Bot",
                SandAccessState::Unavailable
                | SandAccessState::Granted
                | SandAccessState::Unspecified => "Grok Bot is not available for this account",
            },
        }
        .to_owned()
    });
    Err(GrokBotRuntimeError::AccessDenied {
        state,
        block_reason,
        reason,
    })
}
