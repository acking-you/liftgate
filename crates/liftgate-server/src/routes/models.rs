use liftgate_types::acp::AvailableModel;
use liftgate_types::config::ModelId;
use liftgate_types::provider::ProviderId;

use super::*;

/// Per-provider model metadata source for `/v1/models`-style listings: the provider's merged
/// catalog (curated + discovered + user overrides) with a curated per-driver fallback.
pub(super) struct ProviderModelMeta {
    pub(super) driver: ProviderDriverKind,
    pub(super) catalog: Vec<ProviderModelEntry>,
    pub(super) label: String,
}

impl ProviderModelMeta {
    pub(super) fn new<B: AcpBackend>(state: &AppState<B>, profile: &ProviderProfileConfig) -> Self {
        let catalog = state
            .telemetry
            .provider_registry()
            .catalog_for(&profile.id)
            .unwrap_or_default();
        Self {
            driver: profile.driver,
            catalog,
            label: Self::label_of(profile),
        }
    }

    /// How listings name the provider of `profile`'s models.
    fn label_of(profile: &ProviderProfileConfig) -> String {
        match profile.driver {
            // Managed Claude settings detect Liftgate options by this marker.
            ProviderDriverKind::AgyAcp => "Antigravity ACP".to_owned(),
            driver if profile.display_name.trim().is_empty() => driver.display_name().to_owned(),
            _ => profile.display_name.trim().to_owned(),
        }
    }

    pub(super) fn limits(&self, model_id: &str) -> ModelContextLimits {
        ModelContextLimits::for_model(model_id, self.driver, &self.catalog)
    }

    const fn owned_by(&self) -> &'static str {
        match self.driver {
            ProviderDriverKind::AgyAcp => "antigravity",
            driver => driver.as_str(),
        }
    }
}

/// A catalog request's models: an explicit instance's, else the union over the graph the request
/// would be routed with, each model with the profile of an instance that serves it.
pub(super) struct CatalogView {
    pub(super) default_model: ModelId,
    /// The instance the request's graph prefers ([`preferred_profile`]).
    pub(super) preferred: Arc<ProviderProfileConfig>,
    /// Each model with the instance that serves it; an instance's profile is shared by its models.
    pub(super) entries: Vec<CatalogEntry>,
    /// The graph's name, when the models come from several instances.
    pub(super) graph: Option<String>,
}

/// One model of a catalog and the instance that serves it.
pub(super) struct CatalogEntry {
    pub(super) model: AvailableModel,
    /// The name the instance serves it under, when a graph maps it to another model: what its
    /// limits are looked up by.
    pub(super) served_as: Option<String>,
    pub(super) profile: Arc<ProviderProfileConfig>,
}

impl CatalogEntry {
    /// A model the instance of `profile` serves under its own name.
    fn native(model: AvailableModel, profile: &Arc<ProviderProfileConfig>) -> Self {
        Self {
            model,
            served_as: None,
            profile: Arc::clone(profile),
        }
    }

    /// The name the instance knows the model by.
    fn served(&self) -> &str {
        self.served_as.as_deref().unwrap_or(&self.model.model_id)
    }
}

/// One instance's models; `start` starts its `agy` backend when it is not running yet.
pub(super) async fn instance_models<B: AcpBackend>(
    state: &AppState<B>,
    profile: &ProviderProfileConfig,
    start: bool,
) -> Result<(ModelId, Vec<AvailableModel>), GatewayError> {
    let agy_models = if profile.driver == ProviderDriverKind::AgyAcp {
        if start {
            state
                .resolve_agy_backend(profile)
                .await?
                .refresh_models_if_empty()
                .await
        } else {
            state
                .agy_backends
                .cached_backend(profile.id.as_str())
                .map(|b| b.available_models())
                .unwrap_or_default()
        }
    } else {
        Vec::new()
    };
    Ok(state.telemetry.provider_registry().models_for_provider(
        &profile.id,
        &agy_models,
        &state.config.default_model.get(),
    ))
}

/// The instance a request's graph prefers (an explicit instance, else the graph's preferred,
/// else the active provider): Claude Desktop's picker lists its models.
pub(super) fn preferred_profile<B: AcpBackend>(
    state: &AppState<B>,
    scope: &RequestScope,
    headers: &HeaderMap,
) -> Result<ProviderProfileConfig, GatewayError> {
    let registry = state.telemetry.provider_registry();
    let id = match scope.instance() {
        Some(id) => id.clone(),
        None => {
            let graph = registry
                .routing()
                .graph_for(&scope.catalog_request(headers), unix_timestamp_ms())
                .ok();
            // The graph's preferred instance, else its first instance, else the active provider:
            // the first of them that can take requests, so one unusable instance does not cost
            // the whole catalog.
            let candidates: Vec<ProviderId> = graph
                .iter()
                .flat_map(|g| g.preferred.iter().chain(g.instances()).cloned())
                .chain(std::iter::once(registry.active_provider()))
                .collect();
            candidates
                .iter()
                .find(|id| {
                    registry.readiness(id)
                        == Some(liftgate_types::telemetry::ProviderReadiness::Ready)
                })
                .or_else(|| candidates.first())
                .cloned()
                .unwrap_or_else(|| registry.active_provider())
        }
    };
    let profile = registry
        .profile(&id)
        .ok_or_else(|| GatewayError::NotFound {
            resource: format!("provider:{id}"),
        })?;
    if !profile.enabled {
        return Err(GatewayError::ProviderDisabled {
            provider_id: profile.id.as_str().to_owned(),
        });
    }
    Ok(profile)
}

pub(super) async fn catalog_view<B: AcpBackend>(
    state: &AppState<B>,
    scope: &RequestScope,
    headers: &HeaderMap,
) -> Result<CatalogView, GatewayError> {
    let registry = state.telemetry.provider_registry();
    let preferred = Arc::new(preferred_profile(state, scope, headers)?);
    let (default_model, preferred_models) = match instance_models(state, &preferred, true).await {
        Ok(found) => found,
        // A graph's catalog lists its other instances' models even when this one cannot start.
        Err(err) if scope.instance().is_none() => {
            tracing::debug!(instance = %preferred.id, error = %err, "the graph's preferred instance listed no models");
            (state.config.default_model.get(), Vec::new())
        }
        Err(err) => return Err(err),
    };
    if scope.instance().is_some() {
        return Ok(CatalogView {
            default_model,
            entries: preferred_models
                .into_iter()
                .map(|model| CatalogEntry::native(model, &preferred))
                .collect(),
            preferred,
            graph: None,
        });
    }
    let catalog = state
        .with_directory(|registry, dir| {
            registry.routing().instances_changed(dir);
            registry.routing().catalog_for(
                &scope.catalog_request(headers),
                dir,
                unix_timestamp_ms(),
            )
        })
        .map_err(GatewayError::from)?;
    // Each instance is looked up once: its profile and the names it gives its models (`None`:
    // no longer in `providers.json`).
    type Instance = Option<(Arc<ProviderProfileConfig>, Vec<AvailableModel>)>;
    let mut instances: HashMap<ProviderId, Instance> = HashMap::new();
    instances.insert(
        preferred.id.clone(),
        Some((Arc::clone(&preferred), preferred_models)),
    );
    let mut entries = Vec::with_capacity(catalog.models.len());
    for model in catalog.models {
        // Models only instances that cannot take requests serve stay out of harness pickers. A
        // member that serves the model under its own name gives it its display name; one that
        // maps every model (`*`) does only when nothing else can take it.
        let Some(serve) = model
            .served_by
            .iter()
            .filter(|s| s.ready)
            .min_by_key(|s| s.served_as.is_some())
        else {
            continue;
        };
        if !instances.contains_key(&serve.instance) {
            let found = match registry.profile(&serve.instance) {
                Some(profile) => {
                    let (_, names) = instance_models(state, &profile, false).await?;
                    Some((Arc::new(profile), names))
                }
                None => None,
            };
            instances.insert(serve.instance.clone(), found);
        }
        let Some(Some((profile, names))) = instances.get(&serve.instance) else {
            continue;
        };
        let name = names
            .iter()
            .find(|m| m.model_id == model.id)
            .map(|m| m.name.clone())
            .unwrap_or_default();
        // A `model@instance` entry is the model its instance serves under the bare name.
        let served_as = serve.served_as.clone().or_else(|| {
            let bare = model
                .id
                .strip_suffix(serve.instance.as_str())?
                .strip_suffix('@')?;
            model.qualified.then(|| bare.to_owned())
        });
        entries.push(CatalogEntry {
            served_as,
            model: AvailableModel {
                model_id: model.id,
                name,
            },
            profile: Arc::clone(profile),
        });
    }
    Ok(CatalogView {
        default_model,
        preferred,
        entries,
        graph: Some(catalog.route),
    })
}

/// The catalog a request under `uri` sees: its scope is read once.
async fn request_catalog_view<B: AcpBackend>(
    state: &AppState<B>,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<CatalogView, GatewayError> {
    let scope = RequestScope::from_request(uri.path(), headers)?;
    catalog_view(state, &scope, headers).await
}

/// `served` is the name the instance serves `id` under: its limits are that model's.
fn build_model_card(
    id: String,
    served: &str,
    display_name: String,
    created: u64,
    meta: &ProviderModelMeta,
) -> ModelCard {
    let limits = meta.limits(served);
    let description = format!(
        "{}k ctx \u{00b7} {} ({id})",
        limits.context_window / 1_000,
        meta.label
    );
    ModelCard {
        id,
        object: "model",
        item_type: "model",
        display_name,
        description,
        created,
        created_at: "2026-01-01T00:00:00Z",
        owned_by: meta.owned_by(),
        context_window: limits.context_window,
        auto_compact_token_limit: limits.auto_compact_token_limit,
        max_input_tokens: limits.context_window,
        max_output_tokens: limits.max_output_tokens,
        harness_context_window: limits.harness_context_window,
        harness_auto_compact_token_limit: limits.harness_auto_compact_token_limit,
        chat: ModelChatMetadata {
            modalities: ModelModalities {
                input: vec!["text", "image"],
                output: vec!["text"],
            },
        },
    }
}

pub(super) async fn handle_list_models<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let view = match request_catalog_view(&state, &uri, &headers).await {
        Ok(view) => view,
        Err(err) => return err.into_openai_response(),
    };
    let now = unix_timestamp_secs();
    let mut metas: HashMap<&ProviderId, ProviderModelMeta> = HashMap::new();
    let mut data: Vec<ModelCard> = Vec::with_capacity(view.entries.len());
    for entry in &view.entries {
        let meta = metas
            .entry(&entry.profile.id)
            .or_insert_with(|| ProviderModelMeta::new(&state, &entry.profile));
        let model = &entry.model;
        let display = if model.name.is_empty() {
            model.model_id.clone()
        } else {
            model.name.clone()
        };
        data.push(build_model_card(
            model.model_id.clone(),
            entry.served(),
            display,
            now,
            meta,
        ));
    }
    if data.is_empty() {
        let fallback_id = view.default_model.as_str();
        data.push(build_model_card(
            fallback_id.to_owned(),
            fallback_id,
            fallback_id.to_owned(),
            now,
            &ProviderModelMeta::new(&state, &view.preferred),
        ));
    }

    let first_id = data.first().map(|m| m.id.clone());
    let last_id = data.last().map(|m| m.id.clone());

    Json(ModelListResponse {
        object: "list",
        data,
        has_more: false,
        first_id,
        last_id,
    })
    .into_response()
}

pub(super) fn query_param<'a>(uri: &'a Uri, key: &str) -> Option<&'a str> {
    uri.query()?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        let trimmed = v.trim();
        (k == key && !trimmed.is_empty()).then_some(trimmed)
    })
}

pub(super) async fn handle_codex_model_catalog<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let view = match request_catalog_view(&state, &uri, &headers).await {
        Ok(view) => view,
        Err(err) => return err.into_openai_response(),
    };
    let preferred_default =
        query_param(&uri, "default_model").unwrap_or_else(|| view.default_model.as_str());
    let tool_mode = query_param(&uri, "tool_mode");
    // One metadata per instance; each model refers to its instance's.
    let mut by_profile: HashMap<&ProviderId, ProviderModelMeta> = HashMap::new();
    for entry in &view.entries {
        by_profile
            .entry(&entry.profile.id)
            .or_insert_with(|| ProviderModelMeta::new(&state, &entry.profile));
    }
    // Each model's metadata, and the name its limits are looked up by.
    let metas: HashMap<&str, (&ProviderModelMeta, &str)> = view
        .entries
        .iter()
        .filter_map(|entry| {
            let meta = by_profile.get(&entry.profile.id)?;
            Some((entry.model.model_id.as_str(), (meta, entry.served())))
        })
        .collect();
    let label = match (&view.graph, view.entries.first()) {
        (None, Some(entry)) => ProviderModelMeta::label_of(&entry.profile),
        (Some(graph), _) => format!("Liftgate route {graph}"),
        (None, None) => "Liftgate".to_owned(),
    };
    let available: Vec<AvailableModel> = view.entries.iter().map(|e| e.model.clone()).collect();
    let catalog = build_codex_model_catalog_with_limits(
        &available,
        preferred_default,
        tool_mode,
        &label,
        |id| {
            let limits = metas.get(id).map_or_else(
                || ModelContextLimits::for_model(id, ProviderDriverKind::AgyAcp, &[]),
                |(meta, served)| meta.limits(served),
            );
            CodexCatalogLimits {
                context_window: limits.harness_context_window,
                max_context_window: limits.context_window,
                auto_compact_token_limit: limits.harness_auto_compact_token_limit,
            }
        },
    );
    Json(catalog).into_response()
}

#[derive(serde::Deserialize)]
pub(super) struct ModelPath {
    pub(super) model_id: String,
}

pub(super) async fn handle_get_model<B: AcpBackend>(
    State(state): State<AppState<B>>,
    headers: HeaderMap,
    uri: Uri,
    Path(path): Path<ModelPath>,
) -> Response {
    handle_get_model_for_uri(state, headers, uri, path.model_id).await
}

async fn handle_get_model_for_uri<B: AcpBackend>(
    state: AppState<B>,
    headers: HeaderMap,
    uri: Uri,
    model_id: String,
) -> Response {
    if let Err(err) = check_auth(&headers, state.config.api_key.as_deref()) {
        return err.into_openai_response();
    }
    let session_slot_plan = match parse_claude_desktop_slot_plan_from_path(uri.path()) {
        Ok(plan) => plan,
        Err(err) => return err.into_openai_response(),
    };
    let scope = match RequestScope::from_request(uri.path(), &headers) {
        Ok(scope) => scope,
        Err(err) => return err.into_openai_response(),
    };
    let now = unix_timestamp_secs();
    let desktop = is_claude_desktop_request_path(uri.path());
    let view = if desktop {
        let profile = match preferred_profile(&state, &scope, &headers) {
            Ok(profile) => Arc::new(profile),
            Err(err) => return err.into_openai_response(),
        };
        match instance_models(&state, &profile, true).await {
            Ok((default_model, models)) => CatalogView {
                default_model,
                entries: models
                    .into_iter()
                    .map(|model| CatalogEntry::native(model, &profile))
                    .collect(),
                preferred: profile,
                graph: None,
            },
            Err(err) => return err.into_openai_response(),
        }
    } else {
        match catalog_view(&state, &scope, &headers).await {
            Ok(view) => view,
            Err(err) => return err.into_openai_response(),
        }
    };
    let requested = view
        .entries
        .iter()
        .find(|e| e.model.model_id.eq_ignore_ascii_case(&model_id));
    let resolved_prov: &ProviderProfileConfig = requested.map_or(&view.preferred, |e| &e.profile);
    let prov_default = view.default_model.clone();
    let available: Vec<AvailableModel> = view.entries.iter().map(|e| e.model.clone()).collect();
    let effective_lookup = if desktop {
        match desktop_model(
            &state,
            resolved_prov,
            &model_id,
            None,
            &available,
            session_slot_plan.as_ref(),
        ) {
            Ok(id) => id,
            Err(err) => return err.into_anthropic_response(),
        }
    } else {
        None
    };
    if effective_lookup
        .as_deref()
        .is_none_or(|mapped| mapped.eq_ignore_ascii_case(&model_id))
        && let Some(exact) = available
            .iter()
            .find(|m| m.model_id.eq_ignore_ascii_case(&model_id))
    {
        let display = if exact.name.is_empty() {
            exact.model_id.clone()
        } else {
            exact.name.clone()
        };
        let meta = ProviderModelMeta::new(&state, resolved_prov);
        let served = requested.map_or(exact.model_id.as_str(), CatalogEntry::served);
        return Json(build_model_card(
            exact.model_id.clone(),
            served,
            display,
            now,
            &meta,
        ))
        .into_response();
    }
    let lookup_id = effective_lookup.as_deref().unwrap_or(&model_id);
    let resolved =
        liftgate_types::model::resolve_model_id(Some(lookup_id), None, &available, &prov_default);
    let display = available
        .iter()
        .find(|m| m.model_id == resolved.as_str())
        .filter(|m| !m.name.is_empty())
        .map_or_else(|| resolved.as_str().to_owned(), |m| m.name.clone());

    let meta = ProviderModelMeta::new(&state, resolved_prov);
    let served = view
        .entries
        .iter()
        .find(|e| e.model.model_id == resolved.as_str())
        .map_or(resolved.as_str(), CatalogEntry::served);
    let mut card = build_model_card(resolved.as_str().to_owned(), served, display, now, &meta);
    card.id = model_id;
    Json(card).into_response()
}
