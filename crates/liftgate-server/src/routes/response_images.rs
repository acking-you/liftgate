//! Capture a hosted image call while forwarding normal planner events unchanged.
//! Run inference only after a complete, successful planning turn. This matters
//! for installations with a single CLI worker or one active turn at a time.

use super::*;
use crate::provider_runtime::{
    ResolvedRequestProvider,
    images::{Driver, Error as ImageError},
};
use liftgate_resource_budget::Permit;
use liftgate_response_images::{Error, Plan, completed, previous_image};
use liftgate_types::openai::HOSTED_IMAGE_TOOL;

pub(super) struct ResponseTurn<B: AcpBackend> {
    pub stream: ActiveTurnStream,
    pub host: Option<Box<Host<B>>>,
}

pub(super) struct Host<B: AcpBackend> {
    state: AppState<B>,
    resolved: ResolvedRequestProvider,
    stream: bool,
    plan: Plan,
    open: Option<String>,
    arguments: Option<String>,
    mixed: bool,
    finished: bool,
}

fn bad_call(error: Error) -> GatewayError {
    let invalid = matches!(
        error,
        Error::Options | Error::MissingInput | Error::Invalid(_)
    );
    GatewayError::UpstreamProviderHttp {
        status: if invalid {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::BAD_GATEWAY
        },
        openai_type: if invalid {
            "invalid_request_error"
        } else {
            "server_error"
        },
        openai_code: "image_generation_call_failed",
        anthropic_type: "api_error",
        message: error.to_string(),
    }
}

impl<B: AcpBackend> Host<B> {
    pub async fn prepare(
        state: &AppState<B>,
        resolved: &ResolvedRequestProvider,
        raw: &[u8],
        req: &mut CreateResponseRequest,
        normalized: &NormalizedTurnRequest,
    ) -> Result<Option<Box<Self>>, GatewayError> {
        if !normalized.hosted_image_tool {
            return Ok(None);
        }
        let mut plan = Plan::prepare(raw, req, normalized, |id| {
            previous_image(&state.pool.get_response_json(id)?)
        })
        .map_err(bad_call)?;
        if Driver::for_profile(&state.telemetry.provider_registry(), &resolved.profile)
            .and_then(|driver| driver.select(plan.options.model.as_deref()))
            .is_none()
        {
            return Err(bad_call(Error::Options));
        }
        if plan.options.needs_reference_check() {
            // Bound pixel work even if the caller disconnects. Release the
            // slot before the planner acquires its own on single-turn hosts.
            let permit = Permit::wait_for_turn()
                .await
                .ok_or_else(GatewayError::gateway_busy)?;
            plan = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                plan.options.prepare_references().map(|()| plan)
            })
            .await
            .map_err(|err| ImageError::Prepare(err).gateway_error())?
            .map_err(|err| ImageError::Input(err).gateway_error())?;
        }
        Ok(Some(Box::new(Self {
            state: state.clone(),
            resolved: resolved.clone(),
            stream: normalized.stream,
            plan,
            open: None,
            arguments: None,
            mixed: false,
            finished: false,
        })))
    }

    fn capture(&mut self, event: &mut TurnEvent) -> bool {
        match event {
            TurnEvent::ClientToolCallStart { call_id, name, .. } if name == HOSTED_IMAGE_TOOL => {
                self.mixed |= self.open.replace(std::mem::take(call_id)).is_some();
                true
            }
            TurnEvent::ClientToolCallDelta { call_id, .. } => self.open.as_ref() == Some(call_id),
            TurnEvent::ClientToolCall {
                name, arguments, ..
            } if name == HOSTED_IMAGE_TOOL => {
                self.open = None;
                self.mixed |= self.arguments.replace(std::mem::take(arguments)).is_some();
                true
            }
            TurnEvent::Completed { .. } => {
                self.finished = true;
                false
            }
            TurnEvent::ClientToolCall { .. } => {
                self.mixed = true;
                false
            }
            _ => false,
        }
    }
}

impl<B: AcpBackend> ResponseTurn<B> {
    pub async fn recv(&mut self) -> Option<TurnEvent> {
        while let Some(mut event) = self.stream.rx.recv().await {
            if !self
                .host
                .as_mut()
                .is_some_and(|host| host.capture(&mut event))
            {
                return Some(event);
            }
        }
        None
    }

    pub fn has_image(&self) -> bool {
        self.host
            .as_ref()
            .is_some_and(|h| h.arguments.is_some() || h.open.is_some() || h.plan.forced)
    }

    pub async fn generate(
        self,
        id: String,
        usage: &mut AcpUsage,
    ) -> Result<ResponseOutputItem, GatewayError> {
        let host = self.host.ok_or_else(|| bad_call(Error::Call))?;
        if !host.finished || host.mixed || host.open.is_some() {
            return Err(bad_call(Error::Call));
        }
        let arguments = host.arguments.ok_or_else(|| bad_call(Error::Call))?;
        let request = host.plan.resolve(&arguments).map_err(bad_call)?;
        let image = images::execute(
            &host.state,
            &host.resolved,
            request,
            images::Origin::Responses {
                item_id: &id,
                stream: host.stream,
            },
        )
        .await?;
        usage.input_tokens = usage.input_tokens.saturating_add(image.usage.input_tokens);
        usage.output_tokens = usage
            .output_tokens
            .saturating_add(image.usage.output_tokens);
        usage.total_tokens = usage.total_tokens.saturating_add(image.usage.total_tokens);
        completed(id, image).map_err(bad_call)
    }
}
