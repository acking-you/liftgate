//! lg-bench is independent of the lg executable and communicates with it over loopback.
mod cli;
mod management;
use clap::Parser;
use cli::{Action, Cli};
use liftgate_bench_api as api;
use liftgate_bench_core::{CATALOG, HISTORY, Invalid, MAX_REPORT_BYTES, Report, State, now_ms};
use liftgate_bench_runner::{Job, bridge};
use liftgate_bench_settings::Manager;
use liftgate_bench_tasks::{Settings, Source, pack, write_results};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    env, fs,
    io::{self, Read, Write},
    num::NonZeroU16,
    path::{Path, PathBuf},
    process::ExitCode,
};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

const WEB: &str = include_str!(concat!(env!("OUT_DIR"), "/index.html"));

#[derive(Debug, Error)]
enum Error {
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error(transparent)]
    Bench(#[from] api::Error),
    #[error(transparent)]
    Runner(#[from] liftgate_bench_runner::Error),
    #[error(transparent)]
    Task(#[from] liftgate_bench_tasks::Error),
    #[error(transparent)]
    Storage(#[from] liftgate_bench_store::Error),
    #[error(transparent)]
    Settings(#[from] liftgate_bench_settings::Error),
    #[error("Could not contact the local Bench server. Check --port")]
    Transport(#[from] liftgate_http_transport::error::PlatformApiError),
    #[error("Bench returned HTTP {0}. Check the target, storage credentials or current job")]
    Remote(u16),
    #[error("I/O error. Check paths, access permissions and listening port")]
    Io(#[from] io::Error),
    #[error("Invalid Bench configuration. See bench/config.example.toml")]
    Config(#[from] toml::de::Error),
    #[error("Invalid benchmark JSON. Use liftgate.bench/1 without embedded traces")]
    Json(#[from] serde_json::Error),
}
type Result<T> = std::result::Result<T, Error>;

impl Error {
    fn kind(&self) -> &'static str {
        use liftgate_bench_runner::Error as Worker;
        match self {
            Self::Bench(e) => e.kind(),
            Self::Invalid(_)
            | Self::Json(_)
            | Self::Settings(
                liftgate_bench_settings::Error::Credentials
                | liftgate_bench_settings::Error::Store(liftgate_bench_store::Error::Config),
            ) => "invalid_request",
            Self::Config(_) => "config",
            Self::Storage(liftgate_bench_store::Error::Disabled) => "disabled",
            Self::Settings(liftgate_bench_settings::Error::Conflict) => "stale_settings",
            Self::Settings(_)
            | Self::Transport(_)
            | Self::Remote(_)
            | Self::Storage(_)
            | Self::Runner(Worker::Storage(_)) => "storage",
            Self::Io(_) => "io",
            Self::Runner(Worker::Upgrade(_)) => "upgrade",
            Self::Runner(Worker::Busy) => "busy",
            Self::Runner(Worker::Cancelled) => "cancelled",
            Self::Runner(_) | Self::Task(_) => "worker",
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Config {
    lg_port: Option<NonZeroU16>,
    repo: Option<PathBuf>,
    storage: liftgate_bench_store::Config,
    capture_traces: bool,
    auto_update: Option<bool>,
    auto_update_interval_mins: liftgate_types::config::AutoUpdateIntervalMins,
}
fn config(cli: &Cli, root: &Path) -> Result<Config> {
    let path = cli
        .config
        .clone()
        .unwrap_or_else(|| root.join("config.toml"));
    if cli.config.is_none() && !path.try_exists()? {
        return Ok(Config::default());
    }
    if path.metadata()?.len() > 65536 {
        return Err(Invalid("Bench config exceeds 64 KiB").into());
    }
    Ok(toml::from_str(&fs::read_to_string(path)?)?)
}

fn emit<T: Serialize + ?Sized>(pretty: bool, value: &T) -> Result<bool> {
    let mut out = io::stdout().lock();
    if pretty {
        serde_json::to_writer_pretty(&mut out, value)?;
    } else {
        serde_json::to_writer(&mut out, value)?;
    }
    out.write_all(b"\n")?;
    Ok(true)
}
fn emit_bundled(pretty: bool, document: &str) -> Result<bool> {
    emit(
        pretty,
        &serde_json::from_str::<serde_json::Value>(document)?,
    )
}
fn read_report(reader: impl Read) -> Result<Report> {
    let mut data = Vec::new();
    reader
        .take(MAX_REPORT_BYTES as u64 + 1)
        .read_to_end(&mut data)?;
    if data.len() > MAX_REPORT_BYTES {
        return Err(Invalid("Split the input into reports of at most 8 MB").into());
    }
    Ok(serde_json::from_slice(&data)?)
}
async fn interrupt() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn start(cli: Cli) -> Result<bool> {
    let pretty = cli.pretty;
    let lang = cli.lang;
    // Offline exploration never needs a configured database, checkout or provider.
    match &cli.action {
        Action::Storage {
            port: Some(port),
            command,
        } => {
            return management::remote(*command, *port, pretty).await;
        }
        Action::Cancel { id, port } => return management::cancel(*port, *id, pretty).await,
        Action::Api => return emit_bundled(pretty, api::OPENAPI),
        Action::Task { id } => return emit(pretty, lang.task(id)?),
        Action::Categories => return emit(pretty, &lang.categories()),
        Action::Tasks { tasks } => return emit(pretty, &lang.select(tasks)?),
        Action::Harnesses => return emit(pretty, lang.harnesses()),
        Action::Difficulty => return emit_bundled(pretty, liftgate_bench_core::DIFFICULTY),
        Action::Modes => return emit_bundled(pretty, lang.modes()),
        Action::Rubric => return emit(pretty, &lang.catalog().rubric),
        Action::Compare(args) if args.run_id.is_none() && args.with_run.is_none() => {
            return emit(pretty, &args.filter().compare(&HISTORY, None)?);
        }
        Action::Search(args) => {
            if let Some(hits) = args.query(lang)?.builtin() {
                return emit(pretty, &hits);
            }
        }
        Action::History {
            scores,
            traces: false,
        } => {
            return if *scores {
                emit(pretty, &HISTORY.scores())
            } else {
                emit(pretty, &*HISTORY)
            };
        }
        Action::Pack { tasks, directory } => {
            let tasks = lang.select(tasks)?;
            pack(directory, &tasks, lang.catalog())?;
            return emit(pretty, &json!({"directory":directory,"tasks":tasks.len()}));
        }
        Action::Plan(args) => return emit(pretty, &args.request(lang)?.plan()?),
        _ => {}
    }
    let root = std::path::absolute(
        cli.state_dir
            .clone()
            .or_else(|| env::home_dir().map(|p| p.join(".liftgate/bench")))
            .ok_or(Invalid("Provide --state-dir"))?,
    )?;
    if let Action::Upgrade {
        check,
        force,
        version,
    } = cli.action
    {
        let args = liftgate_bench_runner::UpgradeArgs {
            check,
            force,
            version,
            ..Default::default()
        };
        return emit(
            pretty,
            &liftgate_bench_runner::upgrade(&root, &args, || {}).await?,
        );
    }
    let cfg = config(&cli, &root)?;
    let gateway = cli.lg_port.or(cfg.lg_port);
    if matches!(cli.action, Action::Models) {
        let catalog = liftgate_bench_runner::models(gateway.ok_or(api::Error::Disabled)?).await?;
        return emit(pretty, &catalog);
    }
    let cwd = env::current_dir()?;
    let repo = cli.repo.or(cfg.repo).unwrap_or_else(|| {
        cwd.ancestors()
            .find(|p| p.join(".git").exists())
            .unwrap_or(&cwd)
            .to_owned()
    });
    let settings = Settings::new(&std::path::absolute(repo)?, &root.join("cache"));
    match &cli.action {
        Action::Audit { tasks } => {
            let selected = lang.select(tasks)?;
            let source = Source::load(settings, &selected).await?;
            let mut verified = Vec::new();
            for t in selected {
                let out = source.verify(t, None).await?;
                if out.checks.bits() != t.initial || out.build != t.build {
                    eprintln!("Baseline mismatch for {}", t.id);
                    return Err(Invalid("Task baseline mismatch").into());
                }
                verified.push(&t.id);
            }
            return emit(pretty, &json!({"base":CATALOG.base,"verified":verified}));
        }
        Action::Prepare { id, workdir } => {
            let t = lang.task(id)?;
            let source = Source::load(settings, &[t]).await?;
            source.prepare(t, &std::path::absolute(workdir)?).await?;
            println!("{}", t.instruction);
            return Ok(true);
        }
        Action::Verify { id, workdir, out } => {
            let t = lang.task(id)?;
            let source = Source::load(settings, &[t]).await?;
            let start = now_ms();
            let result = source.verify(t, Some(workdir)).await?;
            if let Some(dir) = out {
                write_results(dir, t, &result, start)?;
            }
            emit(
                pretty,
                &json!({"task":t.id,"build":result.build,"scope_ok":result.scope_ok,"checks":result.checks,
                "resolved":result.resolved(),"patchBytes":result.patch_bytes,
                "capability":result.checks.grade(t, result.scope_ok && result.build)}),
            )?;
            return Ok(result.resolved());
        }
        _ => {}
    }
    let config_path = cli.config.map(std::path::absolute).transpose()?;
    let manager = Manager::load(
        &root,
        config_path.as_deref(),
        cfg.storage,
        cfg.capture_traces,
        (cli.no_traces || cli.capture_traces).then_some(!cli.no_traces),
    )?;
    let storage = manager.settings();
    if let Action::Storage { command, .. } = cli.action {
        return management::local(command, manager, pretty).await;
    }
    if matches!(cli.action, Action::History { traces: true, .. }) {
        if !storage.capture_traces {
            return Err(liftgate_bench_store::Error::Disabled.into());
        }
        return emit_bundled(pretty, api::ARCHIVE);
    }
    let connection = manager.open().await;
    if storage.recommend_traces && connection.is_ok() {
        eprintln!(
            "ClickHouse connected. Trace capture is OFF. Consider --capture-traces for route and tool diagnostics."
        );
    }
    if let Action::Serve {
        port,
        auto_update,
        no_auto_update,
    } = cli.action
    {
        let enabled = auto_update || (!no_auto_update && cfg.auto_update.unwrap_or(true));
        liftgate_bench_runner::sweep_stale_backups();
        let exe = env::current_exe()?;
        // Keep the settings UI reachable when a previously saved database is offline.
        let store = connection
            .map_err(|e| eprintln!("Storage disconnected. {e}"))
            .ok();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
        let address = listener.local_addr()?;
        emit(
            pretty,
            &json!({"url":format!("http://{address}/"),"storage":storage,"storage_connected":store.is_some(),"lg_port":gateway,"embedded_web":!WEB.is_empty()}),
        )?;
        let opts = api::Options {
            storage: tokio::sync::RwLock::new(api::Database { manager, store }),
            settings,
            state_dir: root,
            gateway,
            update_interval: enabled
                .then(|| std::time::Duration::from_secs(cfg.auto_update_interval_mins.as_secs())),
            html: WEB,
        };
        let stop = CancellationToken::new();
        let server = api::serve(listener, opts, stop.clone());
        tokio::pin!(server);
        let restart =
            tokio::select! {r=&mut server=>r?,()=interrupt()=>{stop.cancel();server.await?;false}};
        if restart {
            let mut next = std::process::Command::new(exe);
            // Keep clients on the same origin even when the first launch requested port 0.
            let mut args = env::args_os().skip(1);
            while let Some(arg) = args.next() {
                if arg == "--port" {
                    args.next();
                } else if !arg.as_encoded_bytes().starts_with(b"--port=") {
                    next.arg(arg);
                    continue;
                }
                next.arg(format!("--port={}", address.port()));
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt as _;
                return Err(next.exec().into());
            }
            #[cfg(not(unix))]
            next.spawn()?;
        }
        return Ok(true);
    }
    let store = connection?;
    match cli.action {
        Action::Status => emit(
            pretty,
            &json!({"version":env!("CARGO_PKG_VERSION"),"storage":storage,"base":CATALOG.base,
            "auto_update":cfg.auto_update.unwrap_or(true),"lg_port":gateway,"embedded_web":!WEB.is_empty()}),
        ),
        Action::Run(args) => {
            let plan = args.request(lang)?.plan()?;
            let job = Job::create(
                store,
                settings,
                &root,
                gateway.ok_or(api::Error::Disabled)?,
                plan,
            )?;
            let stop = CancellationToken::new();
            job.checkpoint().await?;
            eprintln!("Run {}", job.id());
            let work = job.run(stop.clone());
            tokio::pin!(work);
            let summary =
                tokio::select! {r=&mut work=>r?,()=interrupt()=>{stop.cancel();work.await?}};
            emit(pretty, &summary)?;
            Ok(summary.state == State::Completed)
        }
        Action::Runs { limit, offset } => emit(pretty, &store.list(limit, offset).await?),
        Action::Compare(args) => {
            let saved;
            let report = match args.run_id {
                Some(id) => {
                    saved = store.get(id).await?.ok_or(api::Error::Missing)?.report;
                    &saved
                }
                None => &HISTORY,
            };
            let filter = args.filter();
            let extra = api::additional_cohort(&store, report, &filter).await?;
            emit(pretty, &filter.compare(report, extra.as_ref())?)
        }
        Action::Search(args) => emit(pretty, &store.search(args.query(lang)?).await?),
        Action::Show { id } => emit(pretty, &store.get(id).await?.ok_or(api::Error::Missing)?),
        Action::Scores { id } => emit(
            pretty,
            &store.get(id).await?.ok_or(api::Error::Missing)?.scores,
        ),
        Action::Report { id } => emit(
            pretty,
            &store.get(id).await?.ok_or(api::Error::Missing)?.report,
        ),
        Action::Trace { id, ordinal } => emit(
            pretty,
            &store.trace(id, ordinal).await?.ok_or(api::Error::Missing)?,
        ),
        Action::Import { file } => {
            let report = if file == Path::new("-") {
                read_report(io::stdin().lock())?
            } else {
                read_report(fs::File::open(file)?)?
            };
            emit(pretty, &api::import(&store, report).await?)
        }
        _ => unreachable!("offline commands return before storage initialization"),
    }
}
#[tokio::main(worker_threads = 2)]
async fn main() -> ExitCode {
    liftgate_process_group::install_panic_cleanup_hook();
    let result = match bridge().await {
        Ok(true) => Ok(true),
        Ok(false) => match Cli::try_parse() {
            Ok(cli) => start(cli).await,
            Err(e) if !e.use_stderr() => e.exit(),
            Err(e) => {
                eprintln!(
                    "{}",
                    json!({"error":{"kind":"invalid_arguments","message":e.to_string()}})
                );
                return ExitCode::from(2);
            }
        },
        Err(e) => Err(e.into()),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!(
                "{}",
                json!({"error":{"kind":e.kind(),"message":e.to_string()}})
            );
            ExitCode::from(2)
        }
    }
}
