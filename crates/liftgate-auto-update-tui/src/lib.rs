//! Dedicated interactive Auto-Update Manager TUI (`lg auto-update` / `lg au`, Cockpit `[v]`,
//! and `lg top` `[u]`).
//!
//! Extracted into its own crate depending only on `liftgate-auto-update`, `liftgate-types`,
//! `ratatui`, `crossterm`, and `tokio` so it compiles in parallel with `liftgate-server` and
//! `liftgate-core`, and links once as an `rlib` across both `liftgate` and `lg` binaries.

#![forbid(unsafe_code)]

use std::future::Future;
use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use liftgate_auto_update::{
    AutoUpdateLedger, AutoUpdateProbeCache, AutoUpdateStatusReport, FleetSwitchSnapshot,
    IdleGateEvaluation, SingleTargetRunResult,
};
use liftgate_types::{
    config::AutoUpdateTarget,
    telemetry::{AutoUpdateLastOutcome, AutoUpdateTargetTelemetry},
};
use ratatui::{
    Frame, Terminal,
    backend::Backend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap},
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
};

const BRAILLE_SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Fast zero-subprocess initial state read synchronously from local disk before the background
/// probe worker finishes inspecting `--version` across installed binaries.
#[derive(Clone, Debug)]
pub struct AutoUpdateInitialView {
    pub switches: FleetSwitchSnapshot,
    pub ledger: AutoUpdateLedger,
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    pub local_idle: IdleGateEvaluation,
    pub lg_version: String,
}

/// Host persistence and execution driver injected into [`run_auto_update_loop`].
pub trait AutoUpdateTuiController: Clone + Send + Sync + 'static {
    /// Reads local `settings.json`, `auto-update-state.json`, and `daemon.json` synchronously.
    fn initial_view(&self) -> AutoUpdateInitialView;

    /// Reads the latest switch snapshot from `settings.json`.
    fn current_switches(&self) -> FleetSwitchSnapshot;

    /// Flips `target`'s auto-update toggle, persists `settings.json`, and returns `(switches, new_value)`.
    fn toggle_target(
        &self,
        target: AutoUpdateTarget,
    ) -> Result<(FleetSwitchSnapshot, bool), String>;

    /// Steps the periodic check interval backward (`forward = false`) or forward (`forward = true`).
    fn step_interval(&self, forward: bool) -> Result<FleetSwitchSnapshot, String>;

    /// Enables idle auto-update for all 8 components (`lg`, `agy`, and all 6 coding harnesses).
    fn enable_all(&self) -> Result<FleetSwitchSnapshot, String>;

    /// Resets auto-update switches to defaults (`lg` & `agy` ON; coding harnesses OFF).
    fn reset_defaults(&self) -> Result<FleetSwitchSnapshot, String>;

    /// Inspects live daemon telemetry + cached binary version probes.
    fn inspect_cached(
        &self,
        cache: &mut AutoUpdateProbeCache,
        force_reprobe: bool,
    ) -> impl Future<Output = Result<AutoUpdateStatusReport, String>> + Send;

    /// Runs an on-demand check or update for `target`.
    fn run_single_target(
        &self,
        target: AutoUpdateTarget,
        check_only: bool,
    ) -> impl Future<Output = SingleTargetRunResult> + Send;

    /// Runs an on-demand update pass across all currently enabled targets.
    fn run_all_enabled(
        &self,
    ) -> impl Future<Output = Result<Vec<SingleTargetRunResult>, String>> + Send;
}

enum AutoUpdateWorkerCmd {
    RunSingle {
        target: AutoUpdateTarget,
        check_only: bool,
    },
    RunAllEnabled,
}

struct AutoUpdateManagerApp {
    lg_version: String,
    selected: usize,
    probing: bool,
    running_target: Option<(AutoUpdateTarget, bool)>,
    running_batch: bool,
    show_help: bool,
    anim_tick: usize,
    toast: Option<(String, bool, u64)>,
    daemon_running: bool,
    daemon_pid: Option<u32>,
    interval_mins: u64,
    idle_ready: bool,
    busy_reason: Option<String>,
    rows: Vec<AutoUpdateTargetTelemetry>,
}

impl AutoUpdateManagerApp {
    fn from_initial(init: AutoUpdateInitialView) -> Self {
        let rows = AutoUpdateTarget::ALL
            .into_iter()
            .map(|target| {
                let rec = init
                    .ledger
                    .targets
                    .get(&target)
                    .cloned()
                    .unwrap_or_default();
                let initial_ver = if target == AutoUpdateTarget::Liftgate {
                    Some(init.lg_version.clone())
                } else {
                    None
                };
                AutoUpdateTargetTelemetry {
                    target,
                    enabled: init.switches.is_enabled(target),
                    installed_version: initial_ver,
                    binary_path: None,
                    latest_seen_version: rec.latest_seen_version,
                    last_check_unix_ms: rec.last_check_unix_ms,
                    last_update_unix_ms: rec.last_update_unix_ms,
                    last_updated_from: rec.last_updated_from,
                    last_updated_to: rec.last_updated_to,
                    last_status: rec.last_status,
                    note: rec.note,
                    // The manager edits settings.json; start flags only bind a running gateway.
                    pinned: false,
                }
            })
            .collect();

        let idle_ready = init.local_idle.is_idle();
        let busy_reason = init.local_idle.busy_reason().map(str::to_owned);

        Self {
            lg_version: init.lg_version,
            selected: 0,
            probing: true,
            running_target: None,
            running_batch: false,
            show_help: false,
            anim_tick: 0,
            toast: None,
            daemon_running: init.daemon_running,
            daemon_pid: init.daemon_pid,
            interval_mins: init.switches.interval_mins.get(),
            idle_ready,
            busy_reason,
            rows,
        }
    }

    fn apply_report(&mut self, switches: FleetSwitchSnapshot, report: AutoUpdateStatusReport) {
        self.probing = false;
        self.daemon_running = report.daemon_running;
        self.daemon_pid = report.daemon_pid;
        self.interval_mins = switches.interval_mins.get();
        self.idle_ready = report.idle_ready;
        self.busy_reason = report.busy_reason;
        self.rows = report
            .targets
            .into_iter()
            .map(|mut r| {
                r.enabled = switches.is_enabled(r.target);
                r
            })
            .collect();
        if report.sweep_in_progress
            && self.running_target.is_none()
            && let Some(t) = report.active_target
        {
            self.running_target = Some((t, false));
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>, ok: bool) {
        self.toast = Some((msg.into(), ok, now_unix_ms()));
    }

    fn selected_target(&self) -> AutoUpdateTarget {
        self.rows
            .get(self.selected)
            .map_or(AutoUpdateTarget::Liftgate, |r| r.target)
    }

    fn sync_switches(&mut self, switches: FleetSwitchSnapshot) {
        self.interval_mins = switches.interval_mins.get();
        for row in &mut self.rows {
            row.enabled = switches.is_enabled(row.target);
        }
    }
}

/// Runs the full-screen interactive Auto-Update Manager event loop on `terminal`.
pub async fn run_auto_update_loop<B, C>(terminal: &mut Terminal<B>, controller: C) -> io::Result<()>
where
    B: Backend<Error = io::Error>,
    C: AutoUpdateTuiController,
{
    let mut app = AutoUpdateManagerApp::from_initial(controller.initial_view());
    let (refresh_tx, mut refresh_rx) = watch::channel::<(u64, bool)>((0, true));
    let (report_tx, mut report_rx) = mpsc::channel::<AutoUpdateStatusReport>(4);
    let (worker_tx, mut worker_rx) = mpsc::channel::<AutoUpdateWorkerCmd>(8);
    let (done_tx, mut done_rx) = mpsc::channel::<(String, bool)>(8);

    let mut tasks = JoinSet::new();
    {
        let poll_ctl = controller.clone();
        tasks.spawn(async move {
            let mut probe_cache = AutoUpdateProbeCache::default();
            let mut force_reprobe = true;
            loop {
                if let Ok(rep) = poll_ctl
                    .inspect_cached(&mut probe_cache, force_reprobe)
                    .await
                {
                    let _ = report_tx.send(rep).await;
                }
                force_reprobe = false;
                tokio::select! {
                    biased;
                    res = refresh_rx.changed() => {
                        if res.is_err() {
                            break;
                        }
                        force_reprobe = refresh_rx.borrow().1;
                    }
                    () = tokio::time::sleep(Duration::from_secs(3)) => {}
                }
            }
        });
    }

    {
        let act_ctl = controller.clone();
        let act_refresh = refresh_tx.clone();
        tasks.spawn(async move {
            while let Some(cmd) = worker_rx.recv().await {
                match cmd {
                    AutoUpdateWorkerCmd::RunSingle { target, check_only } => {
                        let res = act_ctl.run_single_target(target, check_only).await;
                        let ok = !matches!(res.status, AutoUpdateLastOutcome::Failed);
                        let _ = done_tx
                            .send((format!("{}: {}", target.display_name(), res.note), ok))
                            .await;
                    }
                    AutoUpdateWorkerCmd::RunAllEnabled => match act_ctl.run_all_enabled().await {
                        Ok(list) => {
                            let updated_cnt = list
                                .iter()
                                .filter(|r| r.status == AutoUpdateLastOutcome::Updated)
                                .count();
                            let failed_cnt = list
                                .iter()
                                .filter(|r| r.status == AutoUpdateLastOutcome::Failed)
                                .count();
                            let msg = format!(
                                "Checked {} enabled target(s): {} updated, {} failed",
                                list.len(),
                                updated_cnt,
                                failed_cnt
                            );
                            let _ = done_tx.send((msg, failed_cnt == 0)).await;
                        }
                        Err(err) => {
                            let _ = done_tx.send((err, false)).await;
                        }
                    },
                }
                let next = act_refresh.borrow().0.wrapping_add(1);
                let _ = act_refresh.send_replace((next, true));
            }
        });
    }

    loop {
        while let Ok(rep) = report_rx.try_recv() {
            app.apply_report(controller.current_switches(), rep);
        }
        while let Ok((msg, ok)) = done_rx.try_recv() {
            app.running_target = None;
            app.running_batch = false;
            app.set_toast(msg, ok);
        }
        if let Some((_, _, ts)) = &app.toast
            && now_unix_ms().saturating_sub(*ts) > 5_500
        {
            app.toast = None;
        }

        app.anim_tick = app.anim_tick.wrapping_add(1);
        terminal.draw(|frame| draw_auto_update_manager(frame, &app))?;

        if handle_auto_update_events(&controller, &mut app, &refresh_tx, &worker_tx)? {
            break;
        }

        tokio::time::sleep(Duration::from_millis(45)).await;
    }

    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    Ok(())
}

fn handle_auto_update_events<C: AutoUpdateTuiController>(
    controller: &C,
    app: &mut AutoUpdateManagerApp,
    refresh_tx: &watch::Sender<(u64, bool)>,
    worker_tx: &mpsc::Sender<AutoUpdateWorkerCmd>,
) -> io::Result<bool> {
    while event::poll(Duration::ZERO)? {
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(true);
        }
        if app.show_help {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') | KeyCode::Enter
            ) {
                app.show_help = false;
            }
            continue;
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return Ok(true),
            KeyCode::Char('?') => app.show_help = true,
            KeyCode::Up | KeyCode::Char('k') => {
                app.selected = if app.selected == 0 {
                    app.rows.len().saturating_sub(1)
                } else {
                    app.selected.saturating_sub(1)
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !app.rows.is_empty() {
                    app.selected = (app.selected + 1) % app.rows.len();
                }
            }
            KeyCode::Char(d @ '1'..='8') => {
                let idx = (d as usize).saturating_sub('1' as usize);
                if idx < app.rows.len() {
                    app.selected = idx;
                }
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                let target = app.selected_target();
                match controller.toggle_target(target) {
                    Ok((switches, next_val)) => {
                        app.sync_switches(switches);
                        app.set_toast(
                            format!(
                                "{} idle auto-update for {}",
                                if next_val { "Enabled" } else { "Disabled" },
                                target.display_name()
                            ),
                            true,
                        );
                        trigger_refresh(refresh_tx, false);
                    }
                    Err(err) => app.set_toast(err, false),
                }
            }
            KeyCode::Char('[') | KeyCode::Char('-') => match controller.step_interval(false) {
                Ok(switches) => {
                    app.sync_switches(switches);
                    app.set_toast(
                        format!(
                            "Idle check interval set to every {}m",
                            switches.interval_mins.get()
                        ),
                        true,
                    );
                    trigger_refresh(refresh_tx, false);
                }
                Err(err) => app.set_toast(err, false),
            },
            KeyCode::Char(']') | KeyCode::Char('+') | KeyCode::Char('=') => {
                match controller.step_interval(true) {
                    Ok(switches) => {
                        app.sync_switches(switches);
                        app.set_toast(
                            format!(
                                "Idle check interval set to every {}m",
                                switches.interval_mins.get()
                            ),
                            true,
                        );
                        trigger_refresh(refresh_tx, false);
                    }
                    Err(err) => app.set_toast(err, false),
                }
            }
            KeyCode::Char('a') => match controller.enable_all() {
                Ok(switches) => {
                    app.sync_switches(switches);
                    app.set_toast("Enabled idle auto-update for all 8 components", true);
                    trigger_refresh(refresh_tx, false);
                }
                Err(err) => app.set_toast(err, false),
            },
            KeyCode::Char('d') => match controller.reset_defaults() {
                Ok(switches) => {
                    app.sync_switches(switches);
                    app.set_toast("Reset to defaults: lg & agy ON, coding harnesses OFF", true);
                    trigger_refresh(refresh_tx, false);
                }
                Err(err) => app.set_toast(err, false),
            },
            KeyCode::Char('c') => {
                if app.running_target.is_none() && !app.running_batch {
                    let target = app.selected_target();
                    app.running_target = Some((target, true));
                    app.set_toast(format!("Checking {}…", target.display_name()), true);
                    let _ = worker_tx.try_send(AutoUpdateWorkerCmd::RunSingle {
                        target,
                        check_only: true,
                    });
                }
            }
            KeyCode::Char('u') => {
                if app.running_target.is_none() && !app.running_batch {
                    let target = app.selected_target();
                    app.running_target = Some((target, false));
                    app.set_toast(format!("Updating {}…", target.display_name()), true);
                    let _ = worker_tx.try_send(AutoUpdateWorkerCmd::RunSingle {
                        target,
                        check_only: false,
                    });
                }
            }
            KeyCode::Char('U') => {
                if app.running_target.is_none() && !app.running_batch {
                    app.running_batch = true;
                    app.set_toast("Running update pass for all enabled targets…", true);
                    let _ = worker_tx.try_send(AutoUpdateWorkerCmd::RunAllEnabled);
                }
            }
            KeyCode::Char('r') => {
                app.probing = true;
                app.set_toast("Refreshing installed versions & live status…", true);
                trigger_refresh(refresh_tx, true);
            }
            _ => {}
        }
    }
    Ok(false)
}

fn trigger_refresh(refresh_tx: &watch::Sender<(u64, bool)>, force_reprobe: bool) {
    let next = refresh_tx.borrow().0.wrapping_add(1);
    let _ = refresh_tx.send_replace((next, force_reprobe));
}

#[cfg(test)]
mod tests;

mod render;
use render::*;
