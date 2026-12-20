//! The loopback dashboard can save launch choices and open the selected
//! desktop app. Only a separate, explicit link creates a provider.
use super::*;
use liftgate_local_accounts::{Account, AccountId, Accounts, Client, Error, LOCAL};
use liftgate_types::provider::ProviderId;

type Launch = dyn Fn(Client, Option<Account>) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send>>
    + Send
    + Sync;

type Status = std::collections::BTreeMap<Client, bool>;
type LastCheck = tokio::sync::Mutex<Option<(std::time::Instant, Status)>>;
type Detect = dyn Fn() -> std::pin::Pin<Box<dyn Future<Output = Status> + Send>> + Send + Sync;

#[derive(Clone)]
pub(super) struct LocalApps {
    open: Arc<Launch>,
    detect: Arc<Detect>,
    last_check: Arc<LastCheck>,
    command_prefix: Arc<str>,
}

/// The host owns executable discovery. An embedded server without a launcher
/// can still manage accounts and copy commands.
pub fn with_account_launcher<F, Fut, D, Read>(
    router: Router,
    command_prefix: String,
    launch: F,
    detect: D,
) -> Router
where
    D: Fn() -> Read + Send + Sync + 'static,
    Read: Future<Output = Status> + Send + 'static,
    F: Fn(Client, Option<Account>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = bool> + Send + 'static,
{
    router.layer(axum::Extension(LocalApps {
        open: Arc::new(move |client, account| Box::pin(launch(client, account))),
        detect: Arc::new(move || Box::pin(detect())),
        last_check: Arc::default(),
        command_prefix: command_prefix.into(),
    }))
}

// Only launch and select accept the default. Linking and forgetting still
// require an opaque, managed ID.
#[derive(Deserialize)]
#[serde(try_from = "String")]
enum Choice {
    Local,
    Saved(AccountId),
}

impl TryFrom<String> for Choice {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value == LOCAL {
            Ok(Self::Local)
        } else {
            AccountId::try_from(value).map(Self::Saved)
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Change {
    Select {
        client: Client,
        account: Choice,
        revision: u64,
    },
    Launch {
        client: Client,
        account: Choice,
        revision: u64,
    },
    Forget {
        account: AccountId,
        revision: u64,
    },
    Link {
        account: AccountId,
        provider_id: ProviderId,
    },
}

pub(super) fn account_error(error: Error) -> Response {
    let status = match error {
        Error::InvalidName | Error::Unsupported | Error::InvalidProvider => StatusCode::BAD_REQUEST,
        Error::Unavailable | Error::BadHome => StatusCode::UNPROCESSABLE_ENTITY,
        Error::Duplicate | Error::Changed | Error::Cancelled => StatusCode::CONFLICT,
        Error::Missing => StatusCode::NOT_FOUND,
        Error::InvalidIndex | Error::Io(_) | Error::State(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    error_response(
        status,
        "account_error",
        error.code(),
        error.to_string(),
        None,
    )
}

pub(super) async fn list<B: AcpBackend>(
    State(state): State<AppState<B>>,
    local: Option<axum::Extension<LocalDashboard>>,
    apps: Option<axum::Extension<LocalApps>>,
    headers: HeaderMap,
) -> Response {
    if !super::cli_install::installs_here(local.as_ref(), &headers)
        || !dashboard_origin_ok(&headers, state.config.api_key.is_some())
        || !headers
            .get("x-liftgate-client")
            .is_some_and(|v| v == "dashboard")
    {
        return forbidden_origin_response();
    }
    if let Err(error) = check_auth(&headers, state.config.api_key.as_deref()) {
        return error.into_openai_response();
    }
    let registry = state.telemetry.provider_registry();
    let Some(root) = registry.state_root() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Probing is opt-in for the local accounts page. Listing saved logins
    // for a provider binding never starts a process.
    if headers
        .get("x-liftgate-login-status")
        .is_some_and(|v| v == "local")
    {
        let Some(apps) = apps else {
            return StatusCode::NOT_IMPLEMENTED.into_response();
        };
        // Tabs refreshing together share one set of CLI processes. A new
        // request after that check finishes always gets a fresh verdict.
        let requested = std::time::Instant::now();
        let mut last = apps.last_check.lock().await;
        let status = match last.as_ref() {
            Some((finished, status)) if *finished >= requested => status,
            _ => {
                let status = (apps.detect)().await;
                &last.insert((std::time::Instant::now(), status)).1
            }
        };
        return ([(header::CACHE_CONTROL, "no-store")], Json(status)).into_response();
    }
    let has_launcher = apps.is_some();
    let snapshot = tokio::task::spawn_blocking(move || {
        let index = Accounts::read(&root)?;
        let links = registry.linked_instances();
        // The same launcher prefix as Connect. Never return login homes,
        // future index extensions, login responses or credentials.
        let prefix = apps.as_ref().map(|app| app.command_prefix.as_ref());
        let accounts: Vec<_> = index
            .iter()
            .map(|a| {
                json!({
                    "id": a.id(), "name": a.name(), "driver": a.client().driver(),
                    "available": a.home(&root).is_ok(),
                    "instances": links.get(a.id()).map(Vec::as_slice).unwrap_or_default(),
                })
            })
            .collect();
        let clients: Vec<_> = Client::ALL
            .into_iter()
            .map(|c| {
                json!({
                    "client": c, "driver": c.driver(), "available": c.check().is_ok(),
                    "selected": if index.uses_local(c) { Some(LOCAL) } else { index.selected(c).map(AccountId::as_str) },
                    "local": true, "can_launch": c.is_desktop() && has_launcher,
                })
            })
            .collect();
        Ok::<_, Error>(
            json!({"revision": index.revision(), "accounts": accounts, "clients": clients, "command_prefix": prefix}),
        )
    })
    .await;
    match snapshot {
        Ok(Ok(value)) => ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response(),
        Ok(Err(e)) => account_error(e),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub(super) async fn change<B: AcpBackend>(
    State(state): State<AppState<B>>,
    local: Option<axum::Extension<LocalDashboard>>,
    apps: Option<axum::Extension<LocalApps>>,
    req: Request,
) -> Response {
    if !super::cli_install::installs_here(local.as_ref(), req.headers())
        || !super::instances::local_login_origin(req.headers())
    {
        return forbidden_origin_response();
    }
    let change: Change = match read_authenticated_json_body(&state, req).await {
        Ok(change) => change,
        Err(error) => return error.into_openai_response(),
    };
    let registry = state.telemetry.provider_registry();
    let Some(root) = registry.state_root() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    enum Applied {
        Saved,
        Open(Client, Option<Account>),
        Link(
            ProviderId,
            Result<bool, liftgate_provider_registry::ProviderRegistryError>,
        ),
    }

    let applied = tokio::task::spawn_blocking(move || {
        match change {
            Change::Select {
                client,
                account,
                revision,
            } => match account {
                Choice::Local => Accounts::select_local(&root, client, revision)?,
                Choice::Saved(id) => Accounts::select(&root, client, &id, Some(revision))?,
            },
            Change::Forget { account, revision } => {
                Accounts::forget(&root, &account, Some(revision))?
            }
            Change::Launch {
                client,
                account,
                revision,
            } => {
                if !client.is_desktop() {
                    return Err(Error::Unsupported);
                }
                let index = Accounts::read(&root)?;
                if index.revision() != revision {
                    return Err(Error::Changed);
                }
                // Use the exact login seen on this page even if another tab
                // switches while the OS starts the process.
                let selected = match account {
                    Choice::Local if index.uses_local(client) => None,
                    Choice::Saved(id) if index.selected(client) == Some(&id) => {
                        Some(index.get(&id)?.clone())
                    }
                    _ => return Err(Error::Changed),
                };
                return Ok(Applied::Open(client, selected));
            }
            Change::Link {
                account,
                provider_id,
            } => {
                let index = Accounts::read(&root)?;
                let profile = index.get(&account)?.instance(&root, provider_id.clone())?;
                return Ok(Applied::Link(
                    provider_id,
                    registry.create_linked_provider(profile),
                ));
            }
        }
        Ok(Applied::Saved)
    })
    .await;
    let action = match applied {
        Ok(Ok(action)) => action,
        Ok(Err(e)) => return account_error(e),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    match action {
        Applied::Saved => Json(json!({"ok":true})).into_response(),
        Applied::Open(client, account) => {
            let Some(axum::Extension(LocalApps { open, .. })) = apps else {
                return StatusCode::NOT_IMPLEMENTED.into_response();
            };
            if open(client, account).await {
                Json(json!({"ok":true})).into_response()
            } else {
                error_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "account_error",
                    "app_unavailable",
                    "Check the app installation and local login, or use the terminal command."
                        .to_owned(),
                    None,
                )
            }
        }
        Applied::Link(id, Ok(true)) => {
            state.telemetry.notify_change();
            (StatusCode::CREATED, Json(json!({"provider_id":id}))).into_response()
        }
        Applied::Link(id, Ok(false)) => provider_exists_response(&id),
        Applied::Link(_, Err(error)) => registry_error_response(error),
    }
}
