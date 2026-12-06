//! Changesets: drafts of rule changes. Edits only touch the draft; only a commit applies it.
//!
//! `types` holds the drafts and what the API exchanges about them, `edit` opens, edits and
//! drops them, `simulate` shows what a draft would do (its diff, catalog, validation and
//! simulated requests), and `commit` makes one live.

mod commit;
mod edit;
mod simulate;
mod types;

use liftgate_route_graph::{
    CompiledGraph, InstanceDirectory, RouteGraph, ValidationReport, validate_config,
    validate_graph_in,
};
use liftgate_session_registry::SessionRecord;

use types::Changeset;
pub(crate) use types::Entry;
pub use types::{
    Apply, ChangesetSummary, ChangesetView, CommitOptions, CommitOutcome, Conflict, DraftDiff,
    ManageError, RevisionDiff, SaveAs, Scope, SessionDraftView, SimulateFailure, SimulateInput,
    Submission,
};

use crate::request::apply_pending;
use crate::{CHANGESET_TTL_MS, Routing, Snapshot, lock};

impl Routing {
    pub(crate) fn load_drafts(&self, now_ms: u64) {
        let drafts: Vec<Changeset> = self.store.drafts();
        let mut table = lock(&self.changesets);
        for cs in drafts {
            if cs.scope == Scope::Config
                && cs.config.is_some()
                && now_ms.saturating_sub(cs.updated_ms) <= CHANGESET_TTL_MS
            {
                table.insert(cs.id.clone(), Entry::new(cs));
            }
        }
    }

    fn persist(&self, cs: &Changeset) {
        if cs.scope == Scope::Config {
            // A draft that is not saved still lives until the gateway stops.
            let _ = self.store.save_draft(&cs.id, cs);
        }
    }

    fn with_changeset<R>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Entry) -> Result<R, ManageError>,
    ) -> Result<R, ManageError> {
        let mut table = lock(&self.changesets);
        let entry = table
            .get_mut(id)
            .ok_or_else(|| ManageError::UnknownChangeset(id.to_owned()))?;
        if entry.committing {
            return Err(ManageError::Committing);
        }
        f(entry)
    }

    /// Reads an open draft, also while it commits.
    fn read_changeset<R>(
        &self,
        id: &str,
        f: impl FnOnce(&Entry) -> Result<R, ManageError>,
    ) -> Result<R, ManageError> {
        let table = lock(&self.changesets);
        let entry = table
            .get(id)
            .ok_or_else(|| ManageError::UnknownChangeset(id.to_owned()))?;
        f(entry)
    }

    fn compile_draft(
        &self,
        graph: &RouteGraph,
        snapshot: &Snapshot,
        dir: &impl InstanceDirectory,
    ) -> CompiledGraph {
        let preferred = (graph.id == snapshot.config.bindings.default)
            .then(|| dir.default_preferred())
            .flatten();
        CompiledGraph::compile_in(graph, &snapshot.config.graphs, &dir.automatic(), preferred)
    }

    fn report(&self, cs: &Changeset, dir: &impl InstanceDirectory) -> ValidationReport {
        match (&cs.config, &cs.session) {
            (Some(config), _) => validate_config(&config.draft, dir),
            (None, Some(draft)) if draft.graph_changed => {
                validate_graph_in(&draft.graph, &self.config().graphs, dir)
            }
            _ => ValidationReport::default(),
        }
    }
}

/// The session as it will be once the changes committed for it so far take effect.
fn projected(session: &SessionRecord) -> SessionRecord {
    let mut projected = session.clone();
    apply_pending(&mut projected);
    projected
}
