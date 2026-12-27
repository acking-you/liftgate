//! Keeping a session up with every paired device: who is due a dial, the
//! backoff after one fails, and moving a session from the LAN to the cable
//! when one appears.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tracing::debug;

use super::{Core, RETRY_MAX, connect, session};
use crate::identity::DeviceId;
use crate::path::{self, PathKind};
use crate::wire::{Purpose, Refusal};

/// How often the connector looks for paired devices to dial and re-reads
/// the interfaces.
const CONNECT_TICK: Duration = Duration::from_secs(2);

/// How often a session on the LAN tries the cable.
const UPGRADE_EVERY: Duration = Duration::from_secs(15);

impl Core {
    /// Paired devices to dial now: each without a session whose backoff
    /// has passed, and each with a session on the LAN while a cable
    /// candidate exists (at most every [`UPGRADE_EVERY`]). Marks them as
    /// dialling.
    pub(super) fn due_dials(&self) -> Vec<(DeviceId, Option<PathKind>)> {
        let mut state = self.state.lock();
        let now = Instant::now();
        let ids: Vec<DeviceId> = state
            .peers
            .peers
            .iter()
            .map(|peer| peer.id.clone())
            .collect();
        let mut due = Vec::new();
        for id in ids {
            if state.dialing.contains(&id) {
                continue;
            }
            let candidates = self.candidates_in(&state, &id);
            if candidates.is_empty() {
                continue;
            }
            let session_kind = state.sessions.get(&id).map(|session| session.kind);
            let retry = state.retry.entry(id.clone()).or_default();
            let dial = match session_kind {
                Some(PathKind::Direct) => None,
                Some(PathKind::Lan) => {
                    let has_cable = candidates.iter().any(|c| c.kind == PathKind::Direct);
                    let upgrade_due = retry
                        .last_upgrade
                        .is_none_or(|last| now.duration_since(last) >= UPGRADE_EVERY);
                    (has_cable && upgrade_due).then(|| {
                        retry.last_upgrade = Some(now);
                        Some(PathKind::Direct)
                    })
                }
                None => (now >= retry.next).then_some(None),
            };
            if let Some(only) = dial {
                state.dialing.insert(id.clone());
                due.push((id, only));
            }
        }
        due
    }

    /// A dial finished; a failure waits longer before the next one.
    pub(super) fn dialed(&self, peer: &DeviceId, failed: bool, upgrade: bool) {
        let mut state = self.state.lock();
        state.dialing.remove(peer);
        if failed && !upgrade {
            let retry = state.retry.entry(peer.clone()).or_default();
            retry.next = Instant::now() + retry.delay;
            retry.delay = (retry.delay * 2).min(RETRY_MAX);
        }
    }
}

/// Dials paired devices that need it, every tick or when woken.
pub(super) async fn connector(core: Arc<Core>) {
    let mut shutdown = core.shutdown_signal();
    let mut tick = tokio::time::interval(CONNECT_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = tick.tick() => {}
            () = core.wake.notified() => {}
        }
        let locals = path::local_interfaces().into();
        core.state.lock().locals = locals;
        for (peer, only) in core.due_dials() {
            core.handle.spawn(dial_session(core.clone(), peer, only));
        }
    }
}

/// Dials a session with `peer`, over `only` that kind of path when given
/// (moving a LAN session to the cable).
async fn dial_session(core: Arc<Core>, peer: DeviceId, only: Option<PathKind>) {
    let upgrade = only.is_some();
    let paths = only.map_or(connect::Paths::Any, connect::Paths::Only);
    match connect::open(&core, &peer, Purpose::Session, paths).await {
        Ok(opened) => {
            core.dialed(&peer, false, upgrade);
            let link = session::Link {
                kind: opened.kind,
                interface: opened.interface,
                addr: opened.addr,
                dialed_by_me: true,
                version: opened.version,
            };
            session::run(
                core,
                peer,
                link,
                opened.reader,
                opened.writer,
                opened.name,
                opened.os,
            )
            .await;
        }
        Err(connect::OpenError::Refused(Refusal::NotPaired)) => {
            core.dialed(&peer, true, upgrade);
            core.refused_by(&peer);
        }
        Err(error) => {
            debug!(%peer, ?error, upgrade, "could not open a session");
            core.dialed(&peer, true, upgrade);
        }
    }
}
