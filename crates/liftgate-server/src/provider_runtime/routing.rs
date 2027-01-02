//! The gateway side of routing: what a request names, the instances as the gateway sees them, and
//! the turn a route plan sends where.

use std::cell::RefCell;
use std::collections::HashMap;

use liftgate_quota_groups::QuotaScope;
use liftgate_route_graph::{InstanceDirectory, Presence, RouteSource};
use liftgate_routing::{Pick, RouteRequest, Routed, Target};
use liftgate_types::harness_prompt::DetectedHarness;
use liftgate_types::openai::{CreateResponseRequest, extract_openai_body_session_keys};
use liftgate_types::provider::{ProviderRouteSource, ProviderRouteSpec, RouteTarget};

use super::*;

/// Names the launch a request came through (`<harness>/<launch>`, or just `<launch>`); the
/// gateway sets it for `/l/<harness>/<launch>/…` paths.
pub const HEADER_LAUNCH: &str = "x-liftgate-launch";

const MAX_LAUNCH_ID_BYTES: usize = 64;

/// The launch a request came through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchScope {
    pub harness: Option<String>,
    pub launch: String,
}

impl LaunchScope {
    /// `<harness>/<launch>` or `<launch>`: short slugs only.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let slug = |s: &str| {
            !s.is_empty()
                && s.len() <= MAX_LAUNCH_ID_BYTES
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        let raw = raw.trim();
        match raw.split_once('/') {
            Some((harness, launch)) if slug(harness) && slug(launch) => Some(Self {
                harness: Some(liftgate_route_graph::normalize_harness(harness).to_owned()),
                launch: launch.to_owned(),
            }),
            None if slug(raw) => Some(Self {
                harness: None,
                launch: raw.to_owned(),
            }),
            _ => None,
        }
    }
}

/// What a request names before its body is read: an explicit instance or graph, a policy, its
/// launch.
#[derive(Clone, Debug, Default)]
pub struct RequestScope {
    pub target: Option<(Target, RouteSource)>,
    pub optimization: Option<OptimizationPolicy>,
    pub launch: Option<LaunchScope>,
    /// A delegated turn can narrow the original routing graph to one owner.
    pub delegate: Option<ProviderId>,
    /// The harness the path itself names (`/claude-desktop`).
    pub path_harness: Option<String>,
}

impl RequestScope {
    /// Reads `/p/<spec>`, `x-liftgate-provider`, `x-liftgate-optimization` and
    /// `x-liftgate-launch`; the path's target wins over the header's.
    pub fn from_request(uri_path: &str, headers: &HeaderMap) -> Result<Self, GatewayError> {
        let header = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let invalid = |spec: &str| {
            GatewayError::from(ProviderRegistryError::InvalidRouteSpec {
                spec: spec.to_owned(),
            })
        };
        let spec = match extract_url_provider_spec(uri_path) {
            Some(raw) => Some(ProviderRouteSpec::parse(raw).ok_or_else(|| invalid(raw))?),
            None => None,
        };
        let header_target = match header(HEADER_PROVIDER_ID) {
            Some(raw) => Some(RouteTarget::parse(raw).ok_or_else(|| invalid(raw))?),
            None => None,
        };
        let optimization = header(HEADER_OPTIMIZATION_MODE)
            .and_then(OptimizationPolicy::from_slug)
            .or_else(|| spec.as_ref().and_then(|s| s.optimization.clone()));
        let target = match (spec.and_then(|s| s.target), header_target) {
            (Some(t), _) => Some((t, RouteSource::Path)),
            (None, Some(t)) => Some((t, RouteSource::Header)),
            (None, None) => None,
        }
        .map(|(target, source)| {
            let target = match target {
                RouteTarget::Provider(id) => Target::Instance(id),
                RouteTarget::Route(id) => Target::Route(id),
            };
            (target, source)
        });
        let delegate = uri_path
            .strip_suffix("/v1/responses")
            .or_else(|| uri_path.strip_suffix("/v1/images/generations"))
            .or_else(|| uri_path.strip_suffix("/v1/images/models"))
            .and_then(|path| path.rsplit_once("/delegate/"))
            .map(|(_, owner)| ProviderId::try_new(owner).map_err(|_| invalid(owner)))
            .transpose()?;
        Ok(Self {
            target,
            delegate,
            optimization,
            launch: header(HEADER_LAUNCH).and_then(LaunchScope::parse),
            path_harness: uri_path
                .contains("/claude-desktop")
                .then(|| "claude-desktop".to_owned()),
        })
    }

    /// The instance the request names, if it names one.
    #[must_use]
    pub fn instance(&self) -> Option<&ProviderId> {
        match &self.target {
            Some((Target::Instance(id), _)) => Some(id),
            Some((Target::Route(_), _)) | None => None,
        }
    }

    /// The harness: the launch's, the path's (`/claude-desktop`), else the one detected.
    #[must_use]
    pub fn harness(&self, detected: Option<DetectedHarness>) -> Option<String> {
        self.launch
            .as_ref()
            .and_then(|l| l.harness.clone())
            .or_else(|| self.path_harness.clone())
            .or_else(|| {
                detected.map(|h| liftgate_route_graph::normalize_harness(h.id()).to_owned())
            })
    }
}

/// A turn's session keys and where they came from.
#[derive(Clone, Debug, Default)]
pub struct TurnKeys {
    pub keys: Vec<String>,
    /// The caller sent its own ids (headers, body metadata or a previous response).
    pub caller: bool,
    /// A first-exchange anchor stood in for missing ids.
    pub anchored: bool,
}

impl TurnKeys {
    /// Only thread identifiers distinguish collab siblings. Fail closed on
    /// conflicting signals, including proxies rewriting just one header.
    pub(crate) fn codex_thread(
        headers: &HeaderMap,
        request: &CreateResponseRequest,
    ) -> Option<Arc<str>> {
        let header = |key: &str| headers.get(key).and_then(|v| v.to_str().ok());
        let turn = codex_turn_metadata(headers);
        let mut ids = [
            header("thread-id"),
            header("thread_id"),
            request
                .client_metadata
                .as_ref()
                .and_then(|m| m.thread_id.as_deref()),
            request
                .metadata
                .as_ref()
                .and_then(|m| m.get("thread_id")?.as_str()),
            turn.as_ref().and_then(|m| m.get("thread_id")?.as_str()),
        ]
        .into_iter()
        .flatten()
        .map(str::trim);
        let id = ids.next()?;
        (!id.is_empty() && id.len() <= 256 && ids.all(|other| other == id)).then(|| Arc::from(id))
    }

    pub(crate) fn subagent<'a>(
        headers: &'a HeaderMap,
        request: &'a CreateResponseRequest,
    ) -> Option<&'a str> {
        headers
            .get("x-openai-subagent")
            .and_then(|v| v.to_str().ok())
            .or_else(|| request.client_metadata.as_ref()?.subagent.as_deref())
    }

    /// A spawned worker has its own conversation. Its session ID, parent ID and
    /// prompt cache key all point into the same tree, so adopting any of those
    /// aliases would merge siblings and move the parent's route on failover.
    #[must_use]
    pub fn responses(
        headers: &HeaderMap,
        request: &CreateResponseRequest,
        conv_anchor: Option<&str>,
    ) -> Self {
        let agent = Self::subagent(headers, request);
        if agent == Some("guardian") {
            // A review can carry its parent's thread ID and prompt cache key.
            // It must never move the parent's route or inherit its conversation.
            return Self::default();
        }
        if agent == Some("collab_spawn") {
            let mut keys = Vec::new();
            if let Some(thread) = Self::codex_thread(headers, request) {
                push_affinity_key(&mut keys, "sess:thread:", &thread);
            }
            // A proxy might have dropped the worker ID. Even the conversation
            // anchor can be shared by siblings forked with the same history.
            return Self {
                caller: !keys.is_empty(),
                keys,
                anchored: false,
            };
        }
        Self::collect(
            headers,
            &extract_openai_body_session_keys(request),
            request.previous_response_id.as_deref(),
            conv_anchor,
        )
    }

    #[must_use]
    pub fn collect(
        headers: &HeaderMap,
        body_keys: &[String],
        previous_response_id: Option<&str>,
        conv_anchor: Option<&str>,
    ) -> Self {
        let keys = collect_all_session_lookup_keys(headers, body_keys, previous_response_id);
        if !keys.is_empty() {
            return Self {
                keys,
                caller: true,
                anchored: false,
            };
        }
        match conv_anchor.map(str::trim).filter(|a| !a.is_empty()) {
            Some(anchor) => Self {
                keys: vec![anchor.to_owned()],
                caller: false,
                anchored: true,
            },
            None => Self::default(),
        }
    }
}

/// The request starts a user turn: its last message is the user's, not a tool result, and it is
/// not a title or memory request riding along with the session.
#[must_use]
pub fn starts_user_turn(req: &NormalizedTurnRequest) -> bool {
    req.auxiliary_task.is_none()
        // Codex renders mailbox notifications as user-role text. The
        // suspended call still belongs to the previous routing revision.
        && req.trailing_agent_messages == 0
        // A harness's own compaction ends in a user-role summarization prompt (judged by the
        // prompt alone: Codex declares tools on it).
        && !liftgate_types::session_key::is_compaction_summarization_turn(
            req.system_instructions.as_deref(),
            &req.messages,
            &[],
        )
        // Nor is the request that carries the turn on after Codex compacted mid-turn.
        && !liftgate_types::session_key::resumes_codex_compacted_turn(&req.messages)
        && req.messages.last().is_none_or(|last| {
            last.role == CanonicalRole::User
                && !last
                    .parts
                    .iter()
                    .any(|p| matches!(p, CanonicalPart::ToolResult { .. }))
        })
}

/// Live model catalogs of instances whose CLI reports them (`agy`).
pub trait LiveCatalogs {
    fn live_models(&self, id: &ProviderId) -> Option<Vec<String>>;

    /// A pool that keeps multiple accounts must match the current launch.
    fn live_models_for(
        &self,
        _registry: &ProviderRegistry,
        id: &ProviderId,
    ) -> Option<Vec<String>> {
        self.live_models(id)
    }
}

fn live_model_ids(backend: &impl AcpBackend) -> Option<Vec<String>> {
    let models: Vec<String> = backend
        .available_models()
        .into_iter()
        .map(|m| m.model_id)
        .collect();
    (!models.is_empty()).then_some(models)
}

impl<B: AcpBackend> LiveCatalogs for crate::agy_instances::AgyBackendPool<B> {
    fn live_models(&self, id: &ProviderId) -> Option<Vec<String>> {
        live_model_ids(self.cached_backend(id.as_str())?.as_ref())
    }

    fn live_models_for(&self, registry: &ProviderRegistry, id: &ProviderId) -> Option<Vec<String>> {
        if registry.driver(id)? != ProviderDriverKind::AgyAcp {
            return None;
        }
        let profile = registry.profile(id)?;
        live_model_ids(self.cached_for(registry, &profile)?.as_ref())
    }
}

/// The instances as the gateway sees them right now. Built per call: it memoizes catalogs.
pub struct GatewayDirectory<'a> {
    registry: &'a ProviderRegistry,
    live: Option<&'a dyn LiveCatalogs>,
    telemetry: Option<&'a TelemetryHub>,
    /// Plan quota as last read: `quota` pools rank by it, quota cooldowns end at its reset.
    quota: Option<&'a liftgate_provider_quota::QuotaCache>,
    /// What knows which CLIs run.
    runtime: Option<&'a ProviderRuntimeRegistry>,
    catalogs: RefCell<HashMap<ProviderId, Arc<[String]>>>,
    image_catalog: bool,
    /// Whether no browser is there for the instances that work in one.
    browser_away: bool,
}

impl<'a> GatewayDirectory<'a> {
    /// The instances as `registry` has them, with `live` catalogs and the turns in flight
    /// `telemetry` counts when given, but no plan quota (the CLI's offline routing store).
    #[must_use]
    pub fn new(
        registry: &'a ProviderRegistry,
        live: Option<&'a dyn LiveCatalogs>,
        telemetry: Option<&'a TelemetryHub>,
    ) -> Self {
        Self {
            registry,
            live,
            telemetry,
            quota: None,
            runtime: None,
            catalogs: RefCell::new(HashMap::new()),
            image_catalog: false,
            browser_away: false,
        }
    }

    /// Select on image capability without adding image IDs to any chat model menu.
    pub(crate) fn for_images(&self) -> Self {
        Self {
            image_catalog: true,
            browser_away: self.browser_away,
            quota: self.quota,
            runtime: self.runtime,
            ..Self::new(self.registry, self.live, self.telemetry)
        }
    }

    fn image_driver(&self, id: &ProviderId) -> Option<super::images::Driver> {
        super::images::Driver::for_profile(self.registry, &self.registry.profile(id)?)
    }

    /// Expand a Codex family before graph matching, using only the same
    /// instance's real catalog. Otherwise a base also served by a field-based
    /// provider could send a turn to a different provider. Keep ordinary
    /// callers' exact, suffixed model IDs intact.
    pub(crate) fn codex_model(
        &self,
        scope: &RequestScope,
        req: &NormalizedTurnRequest,
    ) -> Option<String> {
        let raw = req.requested_model.as_deref()?;
        let is_codex = scope.harness(req.detected_harness).as_deref() == Some("codex");
        let (name, instance, qualified) = match raw.rsplit_once('@') {
            Some((name, id)) => {
                let id = ProviderId::try_new(id).ok()?;
                if scope.instance().is_some_and(|p| *p != id) {
                    return None;
                }
                (name, id, scope.instance().is_none())
            }
            None => (
                raw,
                scope.instance().or(scope.delegate.as_ref())?.clone(),
                false,
            ),
        };
        if self.registry.profile(&instance)?.driver != ProviderDriverKind::AgyAcp
            || (!is_codex && liftgate_codex_models::variant(name).is_some())
        {
            return None;
        }
        let models = self.models(&instance);
        let effort = req.model_selection_effort().map(ReasoningEffort::as_suffix);
        let selected = liftgate_codex_models::resolve(name, effort, &models)?;
        Some(if qualified {
            format!("{selected}@{instance}")
        } else {
            selected.to_owned()
        })
    }

    /// The instances as the running gateway sees them now: `live` catalogs, the turns in flight
    /// `telemetry` counts, and plan quota as last read (never starting a read).
    #[must_use]
    pub fn current(
        registry: &'a ProviderRuntimeRegistry,
        live: Option<&'a dyn LiveCatalogs>,
        telemetry: &'a TelemetryHub,
    ) -> Self {
        Self {
            quota: Some(registry.quota_cache()),
            runtime: Some(registry),
            browser_away: registry.browser().connected().is_none(),
            ..Self::new(registry, live, Some(telemetry))
        }
    }
}

impl InstanceDirectory for GatewayDirectory<'_> {
    fn instances(&self) -> Vec<ProviderId> {
        self.registry.instance_ids()
    }

    fn automatic(&self) -> Vec<ProviderId> {
        self.registry.automatic_instances()
    }

    fn exists(&self, id: &ProviderId) -> bool {
        self.registry.readiness(id).is_some()
    }

    fn ready(&self, id: &ProviderId) -> bool {
        self.registry.readiness(id) == Some(ProviderReadiness::Ready)
            && (!self.image_catalog || self.image_driver(id).is_some())
            && !(self.browser_away
                && self.registry.driver(id) == Some(ProviderDriverKind::GeminiApp))
    }

    fn stateful(&self, id: &ProviderId) -> bool {
        self.registry
            .driver(id)
            .is_some_and(|driver| driver.family() != ProviderFamily::StatelessHttp)
    }

    fn local_cli(&self, id: &ProviderId) -> bool {
        self.registry
            .driver(id)
            .is_some_and(|driver| driver.default_binary_name().is_some())
    }

    fn presence(&self, id: &ProviderId) -> Presence {
        self.runtime
            .map_or(Presence::Offline, |runtime| runtime.presence(id))
    }

    fn same_account(&self, id: &ProviderId) -> Vec<ProviderId> {
        let mut shared = self.registry.signed_in_instances(id);
        shared.retain(|other| other != id);
        shared
    }

    fn models(&self, id: &ProviderId) -> Arc<[String]> {
        if let Some(cached) = self.catalogs.borrow().get(id) {
            return Arc::clone(cached);
        }
        if self.image_catalog {
            let models = self
                .image_driver(id)
                .map_or(&[][..], super::images::Driver::models);
            let catalog = models
                .iter()
                .map(|model| model.id.to_owned())
                .collect::<Arc<[_]>>();
            self.catalogs
                .borrow_mut()
                .insert(id.clone(), Arc::clone(&catalog));
            return catalog;
        }
        let models: Arc<[String]> = self
            .live
            .and_then(|live| live.live_models_for(self.registry, id))
            .or_else(|| {
                self.registry
                    .catalog_for(id)
                    .map(|catalog| catalog.into_iter().map(|m| m.id).collect())
            })
            .unwrap_or_default()
            .into();
        self.catalogs
            .borrow_mut()
            .insert(id.clone(), Arc::clone(&models));
        models
    }

    fn in_flight(&self, id: &ProviderId) -> u32 {
        self.telemetry.map_or(0, |t| t.active_turns_on(id.as_str()))
    }

    fn quota_remaining(&self, id: &ProviderId, model: Option<&str>) -> Option<f64> {
        let now = crate::telemetry::unix_timestamp_ms();
        let good = self.quota?.latest(id.as_str())?;
        (now.saturating_sub(good.fetched_at_unix_ms) <= QUOTA_FRESH_MS)
            .then(|| liftgate_quota_groups::remaining_share(&good.snapshot, model))
            .flatten()
    }

    fn quota_resets_at_ms(&self, id: &ProviderId, model: Option<&str>, now_ms: u64) -> Option<u64> {
        let good = self.quota?.latest(id.as_str())?;
        liftgate_quota_groups::resets_at(&good.snapshot, model, now_ms)
    }

    fn quota_group(&self, id: &ProviderId, model: &str) -> Option<QuotaScope> {
        match self.quota.and_then(|quota| quota.latest(id.as_str())) {
            Some(good) => QuotaScope::of(&good.snapshot, model),
            None => (self.registry.driver(id) == Some(ProviderDriverKind::AgyAcp))
                .then(|| QuotaScope::antigravity(model))
                .flatten(),
        }
    }

    fn default_preferred(&self) -> Option<ProviderId> {
        Some(self.registry.active_provider())
    }

    fn verified_ms(&self, id: &ProviderId) -> Option<u64> {
        self.registry.verified_ms(id)
    }
}

/// A plan-quota answer older than this does not rank instances.
const QUOTA_FRESH_MS: u64 = 15 * 60 * 1_000;

/// An explicit instance takes the request whether or not it looks ready: its driver reports what
/// is missing, as it always has.
struct ForceReady<'a, D> {
    inner: &'a D,
    instance: &'a ProviderId,
}

impl<D: InstanceDirectory> InstanceDirectory for ForceReady<'_, D> {
    fn instances(&self) -> Vec<ProviderId> {
        self.inner.instances()
    }
    fn exists(&self, id: &ProviderId) -> bool {
        self.inner.exists(id)
    }
    fn ready(&self, id: &ProviderId) -> bool {
        id == self.instance || self.inner.ready(id)
    }
    fn stateful(&self, id: &ProviderId) -> bool {
        self.inner.stateful(id)
    }
    fn same_account(&self, id: &ProviderId) -> Vec<ProviderId> {
        self.inner.same_account(id)
    }
    fn models(&self, id: &ProviderId) -> Arc<[String]> {
        self.inner.models(id)
    }
    fn in_flight(&self, id: &ProviderId) -> u32 {
        self.inner.in_flight(id)
    }
    fn default_preferred(&self) -> Option<ProviderId> {
        self.inner.default_preferred()
    }
}

/// A turn routed: its plan, the first attempt's instance and what later attempts need.
#[derive(Debug)]
pub struct RoutedTurn {
    pub routed: Routed,
    pub resolved: ResolvedRequestProvider,
    pub pick: Pick,
    /// The policy the request itself named.
    pub requested_policy: Option<OptimizationPolicy>,
    pub caller_keys: bool,
    pub anchored: bool,
}

impl RoutedTurn {
    /// Closes the trace of a turn the gateway refused before any attempt started.
    pub fn abandon(self, registry: &ProviderRuntimeRegistry, error: &GatewayError) {
        registry.routing().gave_up(
            self.routed,
            error.error_class(),
            crate::telemetry::unix_timestamp_ms(),
        );
    }
}

/// The rule that chose a turn's instance, as task telemetry reports it.
#[must_use]
pub fn route_source(source: RouteSource, sticky: bool) -> ProviderRouteSource {
    match source {
        RouteSource::Path => ProviderRouteSource::Path,
        RouteSource::Header => ProviderRouteSource::Header,
        _ if sticky => ProviderRouteSource::SessionPin,
        RouteSource::Overlay => ProviderRouteSource::Overlay,
        RouteSource::Session => ProviderRouteSource::Session,
        RouteSource::Harness => ProviderRouteSource::Harness,
        RouteSource::Default | RouteSource::Unknown => ProviderRouteSource::Default,
    }
}

impl RequestScope {
    /// A routing request for a model catalog: no model, a new turn.
    #[must_use]
    pub fn catalog_request(&self, headers: &HeaderMap) -> RouteRequest {
        RouteRequest {
            target: self.target.clone(),
            keys: TurnKeys::collect(headers, &[], None, None).keys,
            harness: self.harness(None),
            launch: self.launch.as_ref().map(|l| l.launch.clone()),
            model: None,
            new_user_turn: true,
            auxiliary: false,
            task: None,
        }
    }
}

/// Keeps routing state: writes changed sessions, quota cooldowns and Antigravity model lists
/// every 2 seconds (off the async workers), drops expired sessions and drafts every minute, and
/// writes once more when `stop` turns true.
pub async fn run_routing_maintenance(
    registry: Arc<ProviderRuntimeRegistry>,
    mut stop: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks: u64 = 0;
    loop {
        tokio::select! {
            biased;
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break;
                }
            }
            _ = tick.tick() => {
                ticks = ticks.wrapping_add(1);
                if ticks.is_multiple_of(30) {
                    registry.routing().sweep(crate::telemetry::unix_timestamp_ms());
                }
                flush_routing(&registry).await;
            }
        }
    }
    flush_routing(&registry).await;
}

async fn flush_routing(registry: &Arc<ProviderRuntimeRegistry>) {
    let registry = Arc::clone(registry);
    let _ = tokio::task::spawn_blocking(move || {
        let routing = registry.routing();
        if let Err(err) = routing.flush_sessions() {
            tracing::warn!(error = ?err, "failed to write sessions");
        }
        if let Err(err) = routing.flush_quota_cooldowns(crate::telemetry::unix_timestamp_ms()) {
            tracing::warn!(error = ?err, "failed to write quota cooldowns");
        }
        if let Err(err) = registry.flush_agy_catalogs() {
            tracing::warn!(error = ?err, "failed to write Antigravity model lists");
        }
    })
    .await;
}

impl ProviderRuntimeRegistry {
    /// Every route trace from now on, as it is kept.
    #[must_use]
    pub fn subscribe_traces(
        &self,
    ) -> tokio::sync::broadcast::Receiver<Arc<liftgate_route_graph::RouteTrace>> {
        self.traces.subscribe()
    }

    /// Every routing event from now on: commits, drafts, settings and fragments.
    #[must_use]
    pub fn subscribe_routing_events(
        &self,
    ) -> tokio::sync::broadcast::Receiver<Arc<liftgate_routing::RoutingEvent>> {
        self.routing_events.subscribe()
    }

    /// The routing coordinator.
    #[must_use]
    pub fn routing(&self) -> &liftgate_routing::Routing {
        &self.routing
    }

    /// Automatic discovery and quota warming may start a CLI or contact a
    /// provider. Built-in templates are enabled even on a fresh installation.
    /// A graph can deliberately name an instance outside the automatic pool.
    #[must_use]
    pub fn may_probe_in_background(&self, profile: &ProviderProfileConfig) -> bool {
        self.may_probe_with_routes(profile, &self.routing.config())
    }

    pub(super) fn may_probe_with_routes(
        &self,
        profile: &ProviderProfileConfig,
        routes: &liftgate_route_graph::RoutingConfig,
    ) -> bool {
        profile.enabled
            && (self.configured_for_discovery(profile) || routes.names_instance(&profile.id))
    }

    /// Routes a turn: its graph, the instance of its first attempt and that instance's profile.
    #[expect(
        clippy::too_many_arguments,
        reason = "routing reads the request's scope, keys, harness, model and turn position"
    )]
    pub fn route_turn(
        &self,
        scope: &RequestScope,
        keys: TurnKeys,
        detected: Option<DetectedHarness>,
        model: Option<&str>,
        new_user_turn: bool,
        auxiliary: bool,
        dir: &GatewayDirectory<'_>,
    ) -> Result<RoutedTurn, GatewayError> {
        if let Some(instance) = scope.instance() {
            // A named instance must exist and be enabled, as before routing graphs.
            let profile = self.core.profile(instance).ok_or_else(|| {
                GatewayError::from(ProviderRegistryError::UnknownProvider {
                    provider_id: instance.as_str().to_owned(),
                })
            })?;
            if !profile.enabled {
                return Err(GatewayError::ProviderDisabled {
                    provider_id: profile.id.as_str().to_owned(),
                });
            }
        }
        // Qualifying the model inside the selected graph preserves its
        // policy and model mappings while excluding every other leaf.
        // Check the pick too: an owner removed since selection is no
        // longer a recognized suffix and must not hit the default route.
        let model = match (&scope.delegate, model) {
            (Some(owner), Some(model))
                if scope.instance().is_none()
                    && !model
                        .rsplit_once('@')
                        .is_some_and(|(_, suffix)| suffix == owner.as_str()) =>
            {
                Some(format!("{model}@{owner}"))
            }
            _ => model.map(str::to_owned),
        };
        let request = RouteRequest {
            target: scope.target.clone(),
            keys: keys.keys,
            harness: scope.harness(detected),
            launch: scope.launch.as_ref().map(|l| l.launch.clone()),
            model,
            new_user_turn,
            auxiliary,
            task: None,
        };
        let now = crate::telemetry::unix_timestamp_ms();
        self.routing.instances_changed(dir);
        let fallback = scope.instance().is_none().then(|| request.clone());
        let routed = match scope.instance() {
            Some(instance) => self.routing.route(
                request,
                &ForceReady {
                    inner: dir,
                    instance,
                },
                now,
            ),
            None => self.routing.route(request, dir, now),
        };
        let (routed, mut pick) = match routed {
            Ok(routed) => routed,
            Err(
                err @ liftgate_routing::RouteError::NoRoute(
                    liftgate_routing::NoRoute::NoEligibleInstance,
                ),
            ) => {
                // Nothing could take the request. When the instance it falls back to is
                // disabled, that is the reason, as it was before routing graphs.
                let preferred = fallback
                    .and_then(|request| self.routing.graph_for(&request, now).ok())
                    .and_then(|graph| graph.preferred.clone())
                    .unwrap_or_else(|| self.core.active_provider());
                if self.core.profile(&preferred).is_some_and(|p| !p.enabled) {
                    return Err(GatewayError::ProviderDisabled {
                        provider_id: preferred.as_str().to_owned(),
                    });
                }
                return Err(GatewayError::Route(err));
            }
            Err(err) => return Err(GatewayError::from(err)),
        };
        if let Some(owner) = &scope.delegate {
            if &pick.instance != owner {
                self.routing.gave_up(routed, None, now);
                return Err(GatewayError::Route(liftgate_routing::RouteError::NoRoute(
                    liftgate_routing::NoRoute::NoEligibleInstance,
                )));
            }
            pick.can_fail_over = false;
        }
        let resolved = self.resolve_pick(&routed, &pick, scope.optimization.clone())?;
        Ok(RoutedTurn {
            routed,
            resolved,
            pick,
            requested_policy: scope.optimization.clone(),
            caller_keys: keys.caller,
            anchored: keys.anchored,
        })
    }

    /// The profile and policy of a pick: the request's policy, else the one the session started
    /// with, else the nearest node's, else the profile's, else the global one.
    pub(crate) fn resolve_pick(
        &self,
        routed: &Routed,
        pick: &Pick,
        requested: Option<OptimizationPolicy>,
    ) -> Result<ResolvedRequestProvider, GatewayError> {
        let policy = requested
            .or_else(|| routed.session_optimization().cloned())
            .or_else(|| pick.optimization.clone());
        let model = pick.model.as_deref().and_then(|m| ModelId::try_new(m).ok());
        Ok(self.core.resolve_instance(
            &pick.instance,
            route_source(routed.graph.source, pick.sticky),
            policy,
            model,
        )?)
    }
}
