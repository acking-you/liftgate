use liftgate_codex_models::Effort;
use liftgate_types::acp::AvailableModel;
use liftgate_types::config::ModelId;
use liftgate_types::openai::CodexModelCatalogResponse;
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
    pub(super) fn label_of(profile: &ProviderProfileConfig) -> String {
        match profile.driver {
            // Managed Claude settings detect Liftgate options by this marker.
            ProviderDriverKind::AgyAcp => "Antigravity ACP".to_owned(),
            driver if profile.display_name.trim().is_empty() => driver.display_name().to_owned(),
            _ => profile.display_name.trim().to_owned(),
        }
    }

    /// The instance's name without its transport notes (`Kiro Gateway (Anthropic)` → `Kiro
    /// Gateway`, `OpenAI Codex App-Server (stdio) #2` → `OpenAI Codex App-Server #2`): what a
    /// graph's catalog adds to its models' names. Its own id in parentheses stays, since that
    /// is what tells an instance with a default name from its siblings (`Anthropic Platform
    /// (/v1/messages) (kiro)` → `Anthropic Platform (kiro)`).
    pub(super) fn short_label(profile: &ProviderProfileConfig) -> String {
        let raw = match profile.display_name.trim() {
            "" => profile.driver.display_name(),
            name => name,
        };
        let mut out = String::with_capacity(raw.len());
        let mut depth = 0usize;
        for c in raw.chars() {
            match c {
                '(' => depth = depth.saturating_add(1),
                ')' => depth = depth.saturating_sub(1),
                c if depth == 0 => out.push(c),
                _ => {}
            }
        }
        let short = out.split_whitespace().collect::<Vec<_>>().join(" ");
        let id = profile.id.as_str();
        if short.is_empty() {
            id.to_owned()
        } else if raw.contains(&format!("({id})")) {
            format!("{short} ({id})")
        } else {
            short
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
    /// Who serves it, for its description: one instance, or each with its share.
    pub(super) via: String,
    /// Harness model menus list it; the others only answer lookups by id.
    pub(super) listed: bool,
    /// Its place in the menus: model groups, then the instances in graph order.
    pub(super) order: u32,
    /// The instance of a `model@instance` entry.
    pub(super) instance: Option<ProviderId>,
    /// Only a single-instance entry can be selected by provider for delegation.
    single: bool,
}

impl CatalogEntry {
    /// A model the instance of `profile` serves under its own name.
    fn native(model: AvailableModel, profile: &Arc<ProviderProfileConfig>) -> Self {
        Self {
            model,
            served_as: None,
            via: ProviderModelMeta::label_of(profile),
            profile: Arc::clone(profile),
            listed: true,
            order: 0,
            instance: None,
            single: true,
        }
    }

    /// The name the instance knows the model by.
    fn served(&self) -> &str {
        self.served_as.as_deref().unwrap_or(&self.model.model_id)
    }

    fn effort(&self, meta: &ProviderModelMeta) -> Effort {
        // A graph alias can end in "-low" without being a provider variant.
        if self.profile.driver == ProviderDriverKind::AgyAcp
            && self.served_as.is_some()
            && self.instance.is_none()
        {
            return Effort::Fixed;
        }
        let served = self.served();
        crate::provider_runtime::codex_effort(
            &self.profile,
            served,
            meta.catalog.iter().find(|m| m.id == served),
        )
    }
}

/// `Anthropic Platform`, `Anthropic Platform + Kiro Gateway`, `OpenAI Platform +4`: the
/// instances behind one menu entry, as its name ends.
fn instances_suffix(labels: &[&str]) -> String {
    match labels {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [a, b] => format!("{a} + {b}"),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    }
}

/// What menus call each instance: its short label, with its id where two would read the same
/// (`OpenAI (team)` and `OpenAI (backup)` are both `OpenAI` without their notes).
fn instance_labels<'a>(
    profiles: impl Iterator<Item = &'a Arc<ProviderProfileConfig>>,
) -> HashMap<ProviderId, String> {
    let short: Vec<(&ProviderId, String)> = profiles
        .map(|p| (&p.id, ProviderModelMeta::short_label(p)))
        .collect();
    short
        .iter()
        .map(|(id, label)| {
            let tag = format!("({id})");
            let shared = short.iter().filter(|(_, other)| other == label).count() > 1;
            let label = if shared && !label.ends_with(&tag) {
                format!("{label} {tag}")
            } else {
                label.clone()
            };
            ((*id).clone(), label)
        })
        .collect()
}

/// Cold catalogs must be able to switch accounts just like turns and
/// quota probes. A passive refresh cannot evict an active session.
pub(super) async fn resolve_agy_models<B: AcpBackend>(
    state: &AppState<B>,
    profile: &ProviderProfileConfig,
) -> Result<Vec<AvailableModel>, AcpError> {
    let backend = state.resolve_agy_backend(profile).await?;
    // Harness menus may still show the configured default during an outage.
    Ok(read_agy_catalog(state, &backend).await.unwrap_or_default())
}

pub(super) async fn read_agy_catalog<B: AcpBackend>(
    state: &AppState<B>,
    backend: &Arc<B>,
) -> Result<Vec<AvailableModel>, liftgate_route_graph::ErrorClass> {
    let limits = liftgate_resource_budget::limits();
    let cached = backend.available_models();
    if !cached.is_empty() {
        return Ok(cached);
    }
    let admission = if limits.max_workers == 0 && !limits.quota_guard {
        None
    } else {
        let serial = liftgate_resource_budget::worker_probe().await;
        let cached = backend.available_models();
        if !cached.is_empty() {
            return Ok(cached);
        }
        let permit = liftgate_resource_budget::Permit::try_turn()
            .ok_or(liftgate_route_graph::ErrorClass::UpstreamUnavailable)?;
        state
            .telemetry
            .provider_registry()
            .release_idle_cli(None)
            .await;
        let turn = state
            .pool
            .prepare_worker(backend, Some(&state.agy_backends), permit)
            .await;
        Some((turn, serial))
    };
    state
        .agy_backends
        .probe_catalog(backend, |worker| async move {
            // Keep the worker reservation and global probe guard until cleanup,
            // even if every HTTP reader has stopped waiting.
            let _admission = admission;
            worker.live_catalog().await
        })
        .await
}

/// One instance's models; `start` starts its `agy` backend when it is not running yet.
pub(super) async fn instance_models<B: AcpBackend>(
    state: &AppState<B>,
    profile: &ProviderProfileConfig,
    start: bool,
) -> Result<(ModelId, Vec<AvailableModel>), GatewayError> {
    let registry = state.telemetry.provider_registry();
    let agy_models = if profile.driver == ProviderDriverKind::AgyAcp {
        if start {
            resolve_agy_models(state, profile).await?
        } else {
            state
                .agy_backends
                .cached_for(&registry, profile)
                .map(|b| b.available_models())
                .unwrap_or_default()
        }
    } else {
        Vec::new()
    };
    Ok(registry.models_for_provider(&profile.id, &agy_models, &state.config.default_model.get()))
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

async fn catalog_view<B: AcpBackend>(
    state: &AppState<B>,
    scope: &RequestScope,
    headers: &HeaderMap,
    start: bool,
) -> Result<CatalogView, GatewayError> {
    let registry = state.telemetry.provider_registry();
    let preferred = Arc::new(preferred_profile(state, scope, headers)?);
    let (default_model, preferred_models) = match instance_models(state, &preferred, start).await {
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
    // Menus list the instances in graph order.
    let mut positions: Vec<ProviderId> = Vec::new();
    // Instances are named last, once every one of them is known, so two never read the same.
    struct Pending {
        entry: CatalogEntry,
        /// The model's own name, before its instances are added.
        base_name: String,
        /// The instances behind it, with their shares.
        shares: Vec<(ProviderId, f64)>,
    }
    let mut pending: Vec<Pending> = Vec::with_capacity(catalog.models.len());
    for model in catalog.models {
        // Models only instances that cannot take requests serve stay out of harness pickers. A
        // member that serves the model under its own name gives it its display name; one that
        // maps every model (`*`) does only when nothing else can take it.
        let Some(serve) = model
            .served_by
            .iter()
            .filter(|s| s.ready)
            .min_by_key(|s| (s.served_as.is_some(), s.fallback))
        else {
            continue;
        };
        // Each ready instance that takes new sessions for it, once, with its share; one that
        // only takes it over after a failure is named when nothing else serves the model.
        let first_hand = model.served_by.iter().any(|s| s.ready && !s.fallback);
        let mut shares: Vec<(ProviderId, f64)> = Vec::new();
        for s in model
            .served_by
            .iter()
            .filter(|s| s.ready && !(first_hand && s.fallback))
        {
            match shares.iter_mut().find(|(i, _)| *i == s.instance) {
                Some((_, share)) => *share += s.share,
                None => shares.push((s.instance.clone(), s.share)),
            }
        }
        for (id, _) in &shares {
            if !instances.contains_key(id) {
                let found = match registry.profile(id) {
                    Some(profile) => {
                        let (_, names) = instance_models(state, &profile, false).await?;
                        Some((Arc::new(profile), names))
                    }
                    None => None,
                };
                instances.insert(id.clone(), found);
            }
            if !positions.contains(id) {
                positions.push(id.clone());
            }
        }
        let Some(Some((profile, names))) = instances.get(&serve.instance) else {
            continue;
        };
        // A `model@instance` entry is the model its instance serves under the bare name.
        let served_as = serve.served_as.clone().or_else(|| {
            let bare = model
                .id
                .strip_suffix(serve.instance.as_str())?
                .strip_suffix('@')?;
            model.qualified.then(|| bare.to_owned())
        });
        let served = served_as.as_deref().unwrap_or(&model.id);
        // A group goes by its label or its own name, never by one member's model.
        let own_name = || {
            names
                .iter()
                .find(|m| m.model_id == served)
                .map(|m| m.name.trim().to_owned())
                .filter(|n| !n.is_empty())
        };
        let base_name = match (model.label.clone(), model.group) {
            (Some(label), _) => label,
            (None, true) => model.id.clone(),
            (None, false) => own_name().unwrap_or_else(|| served.to_owned()),
        };
        let order = if model.group {
            0
        } else {
            positions
                .iter()
                .position(|i| *i == serve.instance)
                .and_then(|p| u32::try_from(p).ok())
                .map_or(u32::MAX, |p| p.saturating_add(1))
        };
        let entry = CatalogEntry {
            served_as,
            model: AvailableModel {
                model_id: model.id,
                name: String::new(),
            },
            profile: Arc::clone(profile),
            via: String::new(),
            listed: model.listed,
            order,
            instance: model.qualified.then(|| serve.instance.clone()),
            single: !model.group && model.served_by.iter().all(|s| s.instance == serve.instance),
        };
        pending.push(Pending {
            entry,
            base_name,
            shares,
        });
    }
    let profile_of = |id: &ProviderId| instances.get(id).and_then(Option::as_ref).map(|(p, _)| p);
    let labels = instance_labels(instances.values().flatten().map(|(p, _)| p));
    let entries = pending
        .into_iter()
        .map(|pending| {
            let Pending {
                mut entry,
                base_name,
                shares,
            } = pending;
            let names: Vec<&str> = shares
                .iter()
                .filter_map(|(id, _)| labels.get(id).map(String::as_str))
                .collect();
            entry.via = match shares.as_slice() {
                // One instance keeps the provider's own label (`Antigravity ACP` for agy).
                [(id, _)] => profile_of(id)
                    .map(|p| ProviderModelMeta::label_of(p))
                    .unwrap_or_default(),
                _ => shares
                    .iter()
                    .zip(&names)
                    .map(|((_, share), label)| format!("{label} {:.0}%", share * 100.0))
                    .collect::<Vec<_>>()
                    .join(" · "),
            };
            entry.model.name = format!("{base_name} \u{00b7} {}", instances_suffix(&names));
            entry
        })
        .collect();
    Ok(CatalogView {
        default_model,
        preferred,
        entries,
        graph: Some(catalog.route),
    })
}

/// Codex adds client_version to both automatic /models requests and explicit
/// catalog URLs. Ordinary model listings stay small and skip the cold wait.
fn codex_probe(uri: &Uri) -> bool {
    query_param(uri, "client_version").is_some()
}

/// The catalog a request under `uri` sees: its scope is read once.
async fn request_catalog_view<B: AcpBackend>(
    state: &AppState<B>,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<CatalogView, GatewayError> {
    let scope = RequestScope::from_request(uri.path(), headers)?;
    let probe = codex_probe(uri);
    let resolve = async {
        if probe || uri.path().ends_with("/codex-models") {
            let registry = state.telemetry.provider_registry();
            if let Some(instance) = scope.instance() {
                registry.await_cli_catalogs(|id| id == instance).await;
            } else if let Ok(graph) = registry
                .routing()
                .graph_for(&scope.catalog_request(headers), unix_timestamp_ms())
            {
                registry
                    .await_cli_catalogs(|id| graph.instances().contains(id))
                    .await;
            }
        }
        catalog_view(state, &scope, headers, true).await
    };
    if !probe {
        return resolve.await;
    }
    // Native Codex gives the entire fetch five seconds. Budget the initial
    // CLI wait, worker lock and live catalog together. On timeout, use this
    // route's cached and configured models without starting another worker.
    match tokio::time::timeout(Duration::from_secs(4), resolve).await {
        Ok(result) => result,
        Err(_) => catalog_view(state, &scope, headers, false).await,
    }
}

/// `served` is the name the instance serves `id` under: its limits are that model's.
fn build_model_card(
    id: String,
    served: &str,
    display_name: String,
    created: u64,
    meta: &ProviderModelMeta,
    via: &str,
) -> ModelCard {
    let limits = meta.limits(served);
    let description = format!(
        "{}k ctx \u{00b7} {via} ({id})",
        limits.context_window / 1_000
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
    for entry in view.entries.iter().filter(|e| e.listed) {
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
            &entry.via,
        ));
    }
    if data.is_empty() {
        let fallback_id = view.default_model.as_str();
        let meta = ProviderModelMeta::new(&state, &view.preferred);
        data.push(build_model_card(
            fallback_id.to_owned(),
            fallback_id,
            fallback_id.to_owned(),
            now,
            &meta,
            &meta.label,
        ));
    }

    let first_id = data.first().map(|m| m.id.clone());
    let last_id = data.last().map(|m| m.id.clone());

    let list = ModelListResponse {
        object: "list",
        data,
        has_more: false,
        first_id,
        last_id,
    };
    if !codex_probe(&uri) {
        return Json(list).into_response();
    }
    // A client_version query is not exclusive to Codex. Keep the standard
    // envelope and add the picker from the very same authenticated view.
    #[derive(serde::Serialize)]
    struct Discovery {
        #[serde(flatten)]
        list: ModelListResponse,
        #[serde(flatten)]
        catalog: CodexModelCatalogResponse,
    }
    Json(Discovery {
        list,
        catalog: codex_catalog(&state, &view, &uri, metas),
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
    Json(codex_catalog(&state, &view, &uri, HashMap::new())).into_response()
}

fn codex_catalog<'a, B: AcpBackend>(
    state: &AppState<B>,
    view: &'a CatalogView,
    uri: &Uri,
    mut by_profile: HashMap<&'a ProviderId, ProviderModelMeta>,
) -> CodexModelCatalogResponse {
    let requested = query_param(uri, "default_model").and_then(|model| {
        percent_encoding::percent_decode_str(model)
            .decode_utf8()
            .ok()
    });
    let preferred_default = requested
        .as_deref()
        .unwrap_or_else(|| view.default_model.as_str());
    let tool_mode = query_param(uri, "tool_mode");
    // One metadata per instance; each model refers to its instance's.
    for entry in &view.entries {
        by_profile
            .entry(&entry.profile.id)
            .or_insert_with(|| ProviderModelMeta::new(state, &entry.profile));
    }
    // Each model's metadata and entry (its limits are looked up by the name it is served as).
    let metas: HashMap<&str, (&ProviderModelMeta, &CatalogEntry)> = view
        .entries
        .iter()
        .filter_map(|entry| {
            let meta = by_profile.get(&entry.profile.id)?;
            Some((entry.model.model_id.as_str(), (meta, entry)))
        })
        .collect();
    let fallback_via = view
        .graph
        .as_ref()
        .map_or_else(|| "Liftgate".to_owned(), |g| format!("Liftgate route {g}"));
    let available: Vec<AvailableModel> = view.entries.iter().map(|e| e.model.clone()).collect();
    build_codex_model_catalog_with_limits(&available, preferred_default, tool_mode, |id| {
        let limits = metas.get(id).map_or_else(
            || ModelContextLimits::for_model(id, ProviderDriverKind::AgyAcp, &[]),
            |(meta, entry)| meta.limits(entry.served()),
        );
        let limits = CodexCatalogLimits {
            context_window: limits.harness_context_window,
            max_context_window: limits.context_window,
            auto_compact_token_limit: limits.harness_auto_compact_token_limit,
        };
        match metas.get(id) {
            Some((meta, entry)) => {
                let effort = entry.effort(meta);
                CodexCatalogModel {
                    limits,
                    via: entry.via.clone(),
                    // Only supported, single-owner routes are addressable by
                    // paired Codex clients. Never enroll the legacy bot driver.
                    provider: (entry.single
                        && entry.profile.driver != ProviderDriverKind::GrokBot
                        && entry.profile.driver != ProviderDriverKind::GeminiApp)
                        .then(|| entry.profile.id.as_str().to_owned()),
                    listed: entry.listed,
                    order: entry.order,
                    // A graph may already have a bare model on an entirely
                    // different provider. Qualify synthesized families only.
                    instance: entry
                        .instance
                        .as_ref()
                        .or_else(|| {
                            (view.graph.is_some() && effort == Effort::Variants)
                                .then_some(&entry.profile.id)
                        })
                        .map(|i| i.as_str().to_owned()),
                    effort,
                }
            }
            None => CodexCatalogModel::listed(limits, fallback_via.clone()),
        }
    })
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
        match catalog_view(&state, &scope, &headers, true).await {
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
        let via = requested.map_or(meta.label.as_str(), |e| e.via.as_str());
        return Json(build_model_card(
            exact.model_id.clone(),
            served,
            display,
            now,
            &meta,
            via,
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
    let resolved_entry = view
        .entries
        .iter()
        .find(|e| e.model.model_id == resolved.as_str());
    let served = resolved_entry.map_or(resolved.as_str(), CatalogEntry::served);
    let via = resolved_entry.map_or(meta.label.as_str(), |e| e.via.as_str());
    let mut card = build_model_card(
        resolved.as_str().to_owned(),
        served,
        display,
        now,
        &meta,
        via,
    );
    card.id = model_id;
    Json(card).into_response()
}
