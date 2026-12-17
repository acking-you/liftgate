//! An operator can stage resource changes without interrupting active turns.
//! The old snapshot is required on writes to avoid overwriting CLI edits.
use super::*;
use liftgate_resource_budget::{self as budget, BudgetError, Overrides, Status};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    previous: Overrides,
    saved: Overrides,
}

pub(super) async fn handle<B: AcpBackend>(
    State(state): State<AppState<B>>,
    local: Option<axum::Extension<LocalDashboard>>,
    req: Request,
) -> Response {
    if let Err(err) = check_auth(req.headers(), state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let (Some(active), Some(root)) = (
        state.config.resources.clone(),
        state
            .config
            .settings_path
            .as_deref()
            .and_then(StdPath::parent)
            .map(StdPath::to_owned),
    ) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let change = if req.method() == Method::PUT {
        let local = local.is_some_and(|axum::Extension(LocalDashboard(enabled))| enabled)
            && instances::local_login_origin(req.headers());
        if !local && !instances::verified_dashboard(&req) {
            return forbidden_origin_response();
        }
        let change: Change = match read_authenticated_json_body(&state, req).await {
            Ok(value) => value,
            Err(err) => return err.into_openai_response(),
        };
        Some(change)
    } else {
        None
    };
    let result = tokio::task::spawn_blocking(move || {
        let next = match change {
            Some(change) => budget::edit(&root, &active, |current| {
                if *current != change.previous {
                    return Err(BudgetError::Conflict);
                }
                *current = change.saved;
                Ok(())
            })?,
            None => active.with_saved(budget::read(&root)?)?,
        };
        Ok::<_, BudgetError>(Status::new(Some(Box::new((*active).clone())), next))
    })
    .await;
    match result {
        Ok(Ok(status)) => Json(status).into_response(),
        Ok(Err(BudgetError::Invalid(message))) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error": {"code": "invalid_resources", "message": message}})),
        )
            .into_response(),
        Ok(Err(err @ BudgetError::Conflict)) => (
            StatusCode::CONFLICT,
            Json(json!({"error": {"code": "resources_changed", "message": err.to_string()}})),
        )
            .into_response(),
        error => {
            tracing::warn!(?error, "could not read or update gateway resources");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": {
                "code": "resource_storage", "message": "Could not read or update resource settings"
            }}))).into_response()
        }
    }
}
