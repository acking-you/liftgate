//! Terminal output of `lg route`, `lg session`, `lg trace`, `lg cooldown`, `lg guide` and
//! `lg mcp`: each `run_*` runs its command and prints the outcome (or `--json`).

use std::fmt::Write as _;

use crate::agent::{GuideOutcome, execute_guide_command, run_mcp_bridge};
use crate::route::{
    CommitReport, CooldownCommandOutcome, DiffReport, RouteCommandOutcome, RouteGraphReport,
    RoutingOverviewReport, SessionCommandOutcome, StageReport, TraceCommandOutcome,
    execute_cooldown_command, execute_route_command, execute_session_command,
    execute_trace_command, follow_traces,
};
use liftgate_core::cli::{CooldownArgs, GuideArgs, McpArgs, RouteArgs, SessionArgs, TraceArgs};
use liftgate_core::provider_cmd::RegistrySource;
use liftgate_core::state::now_unix_ms;
use liftgate_route_graph::{
    AttemptOutcome, ConfigDiff, CooldownSpec, GraphDiff, Node, NodeKind, RouteTrace, TraceStatus,
    TraceStep, ValidationReport, When,
};
use liftgate_routing::{Apply, AuthorKind, CommitOutcome, SessionView};

use comfy_table::Cell;
use liftgate_cli_ui::{self as ui, Tone};
use liftgate_core::cli::invoked_bin_name;
use liftgate_core::error::CliError;
use liftgate_core::state::StatePaths;
use serde_json::json;
use tokio::sync::watch;

fn source_label(source: RegistrySource) -> &'static str {
    match source {
        RegistrySource::Gateway => "live gateway",
        RegistrySource::RemoteGateway => "remote gateway",
        RegistrySource::LocalFile => "local routing store, gateway offline",
    }
}

fn print_json<T: serde::Serialize>(value: &T) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned())
    );
}

pub async fn run_route(state_paths: &StatePaths, args: RouteArgs) -> Result<(), CliError> {
    let RouteArgs { action, json } = args;
    let outcome = execute_route_command(state_paths, action).await?;
    if json {
        match &outcome {
            RouteCommandOutcome::Overview(r) => print_json(r),
            RouteCommandOutcome::Graph(r) => print_json(r),
            RouteCommandOutcome::Staged(r) => print_json(r),
            RouteCommandOutcome::Unchanged(m) | RouteCommandOutcome::Discarded(m) => {
                print_json(&json!({ "message": m }));
            }
            RouteCommandOutcome::Changesets(r) => print_json(r),
            RouteCommandOutcome::Diff(r) => print_json(r),
            RouteCommandOutcome::Committed(r) => print_json(r),
            RouteCommandOutcome::History(r) => print_json(r),
            RouteCommandOutcome::Revisions(r) => print_json(r),
            RouteCommandOutcome::Compare(r) => print_json(r),
            RouteCommandOutcome::Fragments(r) => print_json(r),
            RouteCommandOutcome::Fragment(r) => print_json(r),
            RouteCommandOutcome::Settings(r) => print_json(r),
            RouteCommandOutcome::Done(m) => print_json(&json!({ "message": m })),
        }
        return Ok(());
    }
    let bin = invoked_bin_name();
    match outcome {
        RouteCommandOutcome::Overview(report) => render_overview(&report, &bin),
        RouteCommandOutcome::Graph(report) => render_graph(&report),
        RouteCommandOutcome::Staged(report) => render_stage(&report, &bin),
        RouteCommandOutcome::Unchanged(message) => ui::note(Tone::Muted, &message),
        RouteCommandOutcome::Changesets(report) => {
            ui::headline(
                Tone::Info,
                &format!("Open changesets ({})", source_label(report.source)),
            );
            if report.changesets.is_empty() {
                ui::note(Tone::Muted, "No open changeset.");
                return Ok(());
            }
            let now = now_unix_ms();
            let mut table =
                ui::new_table(&["Changeset", "Scope", "Author", "Edits", "Updated", "State"]);
            for cs in &report.changesets {
                let scope = match &cs.scope {
                    liftgate_routing::Scope::Config => "config".to_owned(),
                    liftgate_routing::Scope::Session(id) => format!("session {id}"),
                };
                table.add_row(vec![
                    ui::accent_cell(&cs.id),
                    Cell::new(scope),
                    Cell::new(author_label(cs.author.kind)),
                    ui::right_cell(cs.ops.to_string()),
                    Cell::new(ui::format_relative_ms(cs.updated_ms, now)),
                    if cs.stale {
                        ui::status_cell("behind", Tone::Warn)
                    } else {
                        ui::status_cell("current", Tone::Ok)
                    },
                ]);
            }
            println!("{table}");
            ui::cmd_hint("Review the newest", &format!("{bin} route diff"));
        }
        RouteCommandOutcome::Diff(report) => render_diff(&report, &bin),
        RouteCommandOutcome::Committed(report) => render_commit(&report),
        RouteCommandOutcome::Discarded(id) => {
            ui::headline(Tone::Ok, &format!("Discarded changeset `{id}`"));
        }
        RouteCommandOutcome::History(report) => {
            ui::headline(
                Tone::Info,
                &format!("Routing commits ({})", source_label(report.source)),
            );
            if report.commits.is_empty() {
                ui::note(Tone::Muted, "Nothing committed yet.");
                return Ok(());
            }
            let now = now_unix_ms();
            let mut table = ui::new_table(&["Revision", "When", "Author", "Changed", "Message"]);
            for c in &report.commits {
                let mut changed: Vec<String> = c.routes.iter().map(|r| r.to_prefixed()).collect();
                if c.bindings {
                    changed.push("bindings".to_owned());
                }
                table.add_row(vec![
                    ui::right_cell(c.revision.to_string()),
                    Cell::new(ui::format_relative_ms(c.at_ms, now)),
                    Cell::new(author_label(c.author.kind)),
                    Cell::new(changed.join(", ")),
                    Cell::new(c.message.clone().unwrap_or_default()),
                ]);
            }
            println!("{table}");
        }
        RouteCommandOutcome::Compare(report) => render_compare(&report),
        RouteCommandOutcome::Fragments(report) => {
            ui::headline(
                Tone::Info,
                &format!("Fragment library ({})", source_label(report.source)),
            );
            if report.fragments.is_empty() {
                ui::note(Tone::Muted, "No fragment saved yet.");
                ui::cmd_hint(
                    "Save one",
                    &format!("{bin} route fragment save <name> --from <route> --node <id>"),
                );
                return Ok(());
            }
            let now = now_unix_ms();
            let mut table = ui::new_table(&["Name", "Nodes", "Saved", "By", "Description"]);
            for f in &report.fragments {
                let nodes: usize = f
                    .fragment
                    .nodes
                    .iter()
                    .map(liftgate_route_graph::Node::count)
                    .sum();
                table.add_row(vec![
                    ui::accent_cell(&f.name),
                    ui::right_cell(nodes.to_string()),
                    Cell::new(ui::format_relative_ms(f.saved_ms, now)),
                    Cell::new(author_label(f.author.kind)),
                    Cell::new(f.description.clone()),
                ]);
            }
            println!("{table}");
            ui::cmd_hint(
                "Paste one",
                &format!("{bin} route fragment paste <name> <route> --commit"),
            );
        }
        RouteCommandOutcome::Fragment(saved) => print_json(&saved.fragment),
        RouteCommandOutcome::Settings(settings) => {
            ui::headline(Tone::Info, "Routing settings");
            let mode = if settings.agent_commits.needs_review() {
                "review: an agent's commit waits until you commit it"
            } else {
                "direct: an agent's commit takes effect like anyone's"
            };
            ui::kv("Agent commits", mode);
        }
        RouteCommandOutcome::Done(message) => ui::headline(Tone::Ok, &message),
        RouteCommandOutcome::Revisions(report) => {
            ui::headline(
                Tone::Info,
                &format!("Revisions of `{}`", report.route.to_prefixed()),
            );
            let list: Vec<String> = report.revisions.iter().map(u64::to_string).collect();
            ui::kv("Saved", &list.join(", "));
            if let Some(first) = report.revisions.get(1) {
                ui::cmd_hint(
                    "Show one",
                    &format!("{bin} route show {} --revision {first}", report.route),
                );
            }
        }
    }
    Ok(())
}

const fn author_label(kind: AuthorKind) -> &'static str {
    match kind {
        AuthorKind::Dashboard => "dashboard",
        AuthorKind::Cli => "cli",
        AuthorKind::Agent => "agent",
        AuthorKind::Unknown => "unknown",
    }
}

fn render_overview(report: &RoutingOverviewReport, bin: &str) {
    let o = &report.overview;
    ui::headline(
        Tone::Info,
        &format!(
            "Route graphs ({}, revision {})",
            source_label(report.source),
            o.revision
        ),
    );
    if let Some(err) = &o.load_error {
        ui::note(
            Tone::Err,
            &format!("The routing files could not be read: {err}"),
        );
    }
    let mut table = ui::new_table(&[
        "Graph",
        "Name",
        "Harnesses",
        "Instances",
        "Stages",
        "Sessions",
    ]);
    for g in &o.graphs {
        let id = if g.default {
            format!("{} (default)", g.id.to_prefixed())
        } else {
            g.id.to_prefixed()
        };
        let instances = if g.automatic {
            format!("every instance ({})", g.instances.len())
        } else {
            g.instances
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        table.add_row(vec![
            ui::accent_cell(id),
            Cell::new(&g.name),
            Cell::new(g.harnesses.join(", ")),
            Cell::new(instances),
            ui::right_cell(g.stages.to_string()),
            ui::right_cell(g.sessions.to_string()),
        ]);
    }
    println!("{table}");

    ui::section("Harnesses");
    let mut harnesses = ui::new_table(&["Harness", "Graph", "Sessions"]);
    for h in &o.harnesses {
        let graph = match &h.route {
            Some(route) => route.to_prefixed(),
            None => format!("{} (default)", h.effective.to_prefixed()),
        };
        harnesses.add_row(vec![
            Cell::new(&h.label),
            Cell::new(graph),
            ui::right_cell(h.sessions.to_string()),
        ]);
    }
    println!("{harnesses}");

    if !o.cooldowns.is_empty() {
        ui::note(
            Tone::Warn,
            &format!(
                "{} instance cooldown(s) active: {bin} cooldown",
                o.cooldowns.len()
            ),
        );
    }
    if !o.changesets.is_empty() {
        ui::note(
            Tone::Info,
            &format!(
                "{} open changeset(s) not committed: {bin} route diff",
                o.changesets.len()
            ),
        );
    }
    ui::cmd_hint("Show a graph", &format!("{bin} route show <id>"));
}

fn when_label(when: &When) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !when.errors.is_empty() {
        parts.push(
            when.errors
                .iter()
                .map(|e| e.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if let Some(ms) = when.slow_start_ms {
        parts.push(format!("no first byte in {ms} ms"));
    }
    match when.cooldown {
        CooldownSpec::Auto => {}
        CooldownSpec::Off => parts.push("no cooldown".to_owned()),
        CooldownSpec::Secs(s) => parts.push(format!("cooldown {s}s")),
    }
    parts.join("; ")
}

fn node_line(node: &Node) -> String {
    let mut line = node.id.to_string();
    let mut add = |text: String| {
        line.push_str("  ");
        line.push_str(&text);
    };
    match node.kind {
        NodeKind::Instance => {
            add(node
                .instance
                .as_ref()
                .map_or_else(|| "(no instance)".to_owned(), ToString::to_string));
            if let Some(model) = node.models.fixed_model() {
                add(format!("always {model}"));
            } else {
                if !node.models.only.is_empty() {
                    add(format!("only {}", node.models.only.join(", ")));
                }
                if !node.models.except.is_empty() {
                    add(format!("except {}", node.models.except.join(", ")));
                }
                for (from, to) in &node.models.map {
                    add(format!("{from} → {to}"));
                }
            }
        }
        NodeKind::Pool => {
            let mut text = format!("pool · {}", node.select_or_default().as_str());
            if node.stick == Some(liftgate_route_graph::Stick::Request) {
                text.push_str(" · per request");
            }
            add(text);
            if let Some(auto) = &node.auto_members {
                let mut t = "every instance".to_owned();
                if !auto.exclude.is_empty() {
                    let _ = write!(
                        t,
                        " except {}",
                        auto.exclude
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
                add(t);
            }
            if let Some(failover) = &node.failover {
                add(format!("failover on {}", when_label(failover)));
            }
            if let Some(max) = node.max_online {
                add(format!("at most {max} online"));
            }
        }
        NodeKind::Chain => add("chain".to_owned()),
        NodeKind::Route => add(node.route.as_ref().map_or_else(
            || "graph (none named)".to_owned(),
            |route| format!("graph {}", route.to_prefixed()),
        )),
        NodeKind::Unknown => add("(unknown kind)".to_owned()),
    }
    if let Some(w) = node.weight
        && w != 1
    {
        add(format!("×{w}"));
    }
    if !node.model_weights.is_empty() {
        add(node
            .model_weights
            .iter()
            .map(|(m, w)| format!("{m} ×{w}"))
            .collect::<Vec<_>>()
            .join(", "));
    }
    if let Some(when) = &node.when {
        add(format!("when {}", when_label(when)));
    }
    line
}

fn print_tree(node: &Node, prefix: &str, last: bool, root: bool) {
    if root {
        println!("  {}", node_line(node));
    } else {
        let branch = if last { "└─ " } else { "├─ " };
        println!("  {prefix}{branch}{}", node_line(node));
    }
    let children: &[Node] = match node.kind {
        NodeKind::Pool => &node.members,
        NodeKind::Chain => &node.stages,
        NodeKind::Instance | NodeKind::Route | NodeKind::Unknown => &[],
    };
    let child_prefix = if root {
        String::new()
    } else if last {
        format!("{prefix}   ")
    } else {
        format!("{prefix}│  ")
    };
    for (i, child) in children.iter().enumerate() {
        print_tree(child, &child_prefix, i + 1 == children.len(), false);
    }
}

fn render_graph(report: &RouteGraphReport) {
    let g = &report.graph;
    let title = match report.shown_revision {
        Some(rev) => format!("Route `{}`, revision {rev}", g.id.to_prefixed()),
        None => format!("Route `{}`", g.id.to_prefixed()),
    };
    ui::headline(Tone::Info, &title);
    if !g.name.is_empty() {
        ui::kv("Name", &g.name);
    }
    ui::kv("Revision", &g.revision.to_string());
    if report.default {
        ui::kv("Default", "yes: harnesses without a binding use it");
    }
    if !report.harnesses.is_empty() {
        ui::kv("Bound", &report.harnesses.join(", "));
    }
    if let Some(preferred) = &g.preferred {
        ui::kv("Preferred", preferred.as_str());
    }
    ui::section("Graph");
    print_tree(&g.root, "", true, true);
    if let Some(catalog) = &report.catalog
        && !catalog.models.is_empty()
    {
        ui::section("Models");
        let mut table = ui::new_table(&["Model", "Served by"]);
        // `model@instance` entries repeat a row's instances one by one.
        for m in catalog.models.iter().filter(|m| !m.qualified) {
            let served = m
                .served_by
                .iter()
                .map(|s| {
                    let mut t = format!("{} {:.0}%", s.instance, s.share * 100.0);
                    if let Some(as_model) = &s.served_as {
                        let _ = write!(t, " as {as_model}");
                    }
                    if s.fallback {
                        t.push_str(" (fallback)");
                    }
                    if !s.ready {
                        t.push_str(" (not ready)");
                    }
                    t
                })
                .collect::<Vec<_>>()
                .join(", ");
            let id = match (&m.label, m.group) {
                (Some(label), true) => format!("{} (group: {label})", m.id),
                (None, true) => format!("{} (group)", m.id),
                _ => m.id.clone(),
            };
            table.add_row(vec![Cell::new(id), Cell::new(served)]);
        }
        println!("{table}");
    }
    ui::cmd_hint("Launch with Codex", &report.usage.launch);
    ui::kv("OpenAI base URL", &report.usage.openai_base_url);
    ui::kv("Anthropic base URL", &report.usage.anthropic_base_url);
}

fn print_report(report: &ValidationReport) {
    for issue in &report.errors {
        ui::note(Tone::Err, &issue.message());
    }
    for issue in &report.warnings {
        ui::note(Tone::Warn, &issue.message());
    }
}

fn print_graph_diff(diff: &GraphDiff) {
    let id = diff.route.to_prefixed();
    let change = match diff.change {
        liftgate_route_graph::GraphChange::Added => "new",
        liftgate_route_graph::GraphChange::Removed => "deleted",
        _ => "changed",
    };
    ui::kv(&id, change);
    if !diff.fields.is_empty() {
        ui::kv("  settings", &diff.fields.join(", "));
    }
    let ids = |ids: &[liftgate_route_graph::NodeId]| {
        ids.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !diff.added.is_empty() {
        ui::kv("  + nodes", &ids(&diff.added));
    }
    if !diff.removed.is_empty() {
        ui::kv("  - nodes", &ids(&diff.removed));
    }
    if !diff.moved.is_empty() {
        ui::kv("  moved", &ids(&diff.moved));
    }
    for c in &diff.changed {
        ui::kv(&format!("  ~ {}", c.node), &c.fields.join(", "));
    }
}

fn print_config_diff(diff: &ConfigDiff) {
    if diff.is_empty() {
        ui::note(Tone::Muted, "No change.");
        return;
    }
    if let Some((from, to)) = &diff.default {
        ui::kv(
            "Default",
            &format!("{} → {}", from.to_prefixed(), to.to_prefixed()),
        );
    }
    for h in &diff.harness {
        let side = |r: &Option<liftgate_route_graph::RouteId>| {
            r.as_ref()
                .map_or_else(|| "(default)".to_owned(), |r| r.to_prefixed())
        };
        ui::kv(&h.harness, &format!("{} → {}", side(&h.from), side(&h.to)));
    }
    for g in &diff.graphs {
        print_graph_diff(g);
    }
}

fn print_draft_diff(diff: &liftgate_routing::DraftDiff) {
    if let Some(config) = &diff.config {
        print_config_diff(config);
    }
    if let Some(graph) = &diff.graph {
        print_graph_diff(graph);
    }
    if diff.pins_changed {
        ui::kv("Pins", "changed");
    }
    if diff.reset_overlay {
        ui::kv("Tuned graph", "dropped");
    }
    if let Some(route) = &diff.use_route {
        ui::kv(
            "Graph",
            &route
                .as_ref()
                .map_or_else(|| "its harness binding".to_owned(), |r| r.to_prefixed()),
        );
    }
    if let Some(conflict) = &diff.conflict {
        ui::note(
            Tone::Warn,
            &format!(
                "Opened at revision {}; revision {} is live. Commit with --rebase to replay these edits on it.",
                conflict.base_revision, conflict.live_revision
            ),
        );
    }
}

fn apply_label(apply: Apply) -> &'static str {
    match apply {
        Apply::NextRequest => "at their next request",
        Apply::NextUserTurn | Apply::Unknown => "at their next user turn",
    }
}

fn print_commit(commit: &CommitOutcome) {
    if commit.awaiting_review {
        ui::note(
            Tone::Warn,
            "Waiting for review: the routing settings make an agent's commit wait until a person commits it (dashboard: pending changes; or `lg route commit <changeset>` from your own terminal).",
        );
        return;
    }
    if !commit.committed {
        ui::note(
            Tone::Muted,
            "Nothing to commit: the changeset changes nothing.",
        );
        return;
    }
    ui::kv("Revision", &commit.revision.to_string());
    if !commit.routes.is_empty() {
        ui::kv(
            "Graphs",
            &commit
                .routes
                .iter()
                .map(|r| r.to_prefixed())
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if commit.bindings {
        ui::kv("Bindings", "changed");
    }
    ui::kv(
        "Takes effect",
        &format!(
            "for new sessions now; running sessions {} ({} active)",
            apply_label(commit.apply),
            commit.sessions_switching
        ),
    );
}

fn render_stage(report: &StageReport, bin: &str) {
    match &report.commit {
        Some(commit) => {
            ui::headline(Tone::Ok, &report.headline);
            print_commit(commit);
        }
        None => {
            ui::headline(Tone::Info, &format!("Staged: {}", report.headline));
            ui::kv("Changeset", &report.changeset);
            if let Some(diff) = &report.diff {
                print_draft_diff(diff);
            }
            ui::note(
                Tone::Muted,
                "Nothing changes until the changeset is committed.",
            );
            ui::cmd_hint(
                "Apply it",
                &format!("{bin} route commit {} -m \"<why>\"", report.changeset),
            );
            ui::cmd_hint(
                "Or drop it",
                &format!("{bin} route discard {}", report.changeset),
            );
        }
    }
    if report.session.is_some() {
        ui::note(
            Tone::Muted,
            "A session's own routing is kept in memory for the session's lifetime.",
        );
    }
    print_report(&report.report);
}

fn render_diff(report: &DiffReport, bin: &str) {
    ui::headline(
        Tone::Info,
        &format!(
            "Changeset `{}` ({} edit(s), opened at revision {})",
            report.changeset.id, report.changeset.ops, report.changeset.base_revision
        ),
    );
    print_draft_diff(&report.diff);
    print_report(&report.report);
    ui::cmd_hint(
        "Commit it",
        &format!("{bin} route commit {} -m \"<why>\"", report.changeset.id),
    );
}

fn render_compare(report: &crate::route::CompareReport) {
    let d = &report.diff;
    ui::headline(
        Tone::Info,
        &format!(
            "`{}` from revision {} to {}",
            d.route.to_prefixed(),
            d.from,
            d.to
        ),
    );
    let Some(diff) = &d.diff else {
        ui::note(Tone::Muted, "The two revisions are the same.");
        return;
    };
    if !diff.fields.is_empty() {
        ui::kv("Graph settings", &diff.fields.join(", "));
    }
    let ids = |list: &[liftgate_route_graph::NodeId]| {
        list.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !diff.added.is_empty() {
        ui::kv("Added", &ids(&diff.added));
    }
    if !diff.removed.is_empty() {
        ui::kv("Removed", &ids(&diff.removed));
    }
    if !diff.moved.is_empty() {
        ui::kv("Moved", &ids(&diff.moved));
    }
    for change in &diff.changed {
        ui::kv(
            &format!("Changed {}", change.node),
            &change.fields.join(", "),
        );
    }
}

fn render_commit(report: &CommitReport) {
    ui::headline(Tone::Ok, &format!("Committed `{}`", report.changeset));
    print_commit(&report.commit);
}

pub async fn run_session(state_paths: &StatePaths, args: SessionArgs) -> Result<(), CliError> {
    let SessionArgs { action, json } = args;
    let outcome = execute_session_command(state_paths, action).await?;
    if json {
        match &outcome {
            SessionCommandOutcome::List(r) => print_json(r),
            SessionCommandOutcome::Show(r) => print_json(r),
            SessionCommandOutcome::Staged(r) => print_json(r),
            SessionCommandOutcome::Saved(r) => print_json(r),
            SessionCommandOutcome::Unchanged(m) => print_json(&json!({ "message": m })),
            SessionCommandOutcome::Traces(r) => print_json(r),
            SessionCommandOutcome::Ended(r) => print_json(r),
        }
        return Ok(());
    }
    let bin = invoked_bin_name();
    match outcome {
        SessionCommandOutcome::List(report) => {
            ui::headline(Tone::Info, "Sessions");
            if report.sessions.is_empty() {
                ui::note(Tone::Muted, "No session yet.");
                return Ok(());
            }
            let now = now_unix_ms();
            let mut table =
                ui::new_table(&["Session", "Harness", "Graph", "On", "Turns", "Active"]);
            for s in &report.sessions {
                table.add_row(vec![
                    ui::accent_cell(s.id.to_string()),
                    Cell::new(s.harness.clone().unwrap_or_default()),
                    Cell::new(graph_label(s)),
                    Cell::new(bound_label(s)),
                    ui::right_cell(s.turns.to_string()),
                    if s.active {
                        ui::status_cell("now", Tone::Ok)
                    } else {
                        ui::dim_cell(ui::format_relative_ms(s.last_active_ms, now))
                    },
                ]);
            }
            println!("{table}");
            ui::cmd_hint("Show one", &format!("{bin} session show <id>"));
        }
        SessionCommandOutcome::Show(view) => render_session(&view),
        SessionCommandOutcome::Staged(report) => render_stage(&report, &bin),
        SessionCommandOutcome::Saved(report) => {
            ui::headline(Tone::Ok, "Saved the session's graph");
            print_commit(&report.commit);
        }
        SessionCommandOutcome::Unchanged(message) => ui::note(Tone::Muted, &message),
        SessionCommandOutcome::Traces(report) => render_traces(&report.traces),
        SessionCommandOutcome::Ended(report) => {
            if report.ended {
                ui::headline(Tone::Ok, &format!("Ended `{}`", report.session));
            } else {
                ui::headline(
                    Tone::Muted,
                    &format!("`{}` had already ended", report.session),
                );
            }
        }
    }
    Ok(())
}

fn graph_label(s: &SessionView) -> String {
    if s.graph.overlay {
        format!("{} (tuned)", s.graph.id)
    } else {
        s.graph.id.clone()
    }
}

fn bound_label(s: &SessionView) -> String {
    s.bound
        .iter()
        .filter_map(|b| {
            b.instance.as_ref().map(|i| {
                if b.pinned {
                    format!("{i} (pinned)")
                } else {
                    i.to_string()
                }
            })
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn render_session(s: &SessionView) {
    let now = now_unix_ms();
    ui::headline(Tone::Info, &format!("Session `{}`", s.id));
    if let Some(h) = &s.harness {
        ui::kv("Harness", h);
    }
    if let Some(l) = &s.launch {
        ui::kv("Launch", l);
    }
    ui::kv(
        "Graph",
        &format!(
            "{} (revision {}, from {})",
            graph_label(s),
            s.graph.revision,
            s.graph.source.as_str()
        ),
    );
    if let Some(base) = &s.overlay_base {
        ui::kv("Tuned from", base);
    }
    ui::kv("Turns", &s.turns.to_string());
    ui::kv(
        "Last active",
        &ui::format_relative_ms(s.last_active_ms, now),
    );
    if !s.bound.is_empty() {
        let mut table = ui::new_table(&["Pool", "Member", "Instance", "How"]);
        for b in &s.bound {
            table.add_row(vec![
                Cell::new(b.pool.to_string()),
                Cell::new(b.member.to_string()),
                Cell::new(
                    b.instance
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                ),
                Cell::new(if b.pinned { "pinned" } else { "sticky" }),
            ]);
        }
        println!("{table}");
    }
    for (chain, stage) in &s.place.stages {
        ui::kv(
            "Stage",
            &format!("{chain}: stage {}", u16::from(*stage) + 1),
        );
    }
    if let Some(p) = &s.pending {
        let when = if p.on_user_turn {
            "its next user turn"
        } else {
            "its next request"
        };
        ui::note(Tone::Info, &format!("Committed changes wait for {when}."));
    }
    if s.stale {
        ui::note(
            Tone::Info,
            "A newer configuration applies at its next user turn.",
        );
    }
    if let Some(doc) = &s.document {
        ui::section("Graph");
        print_tree(&doc.root, "", true, true);
    }
}

fn trace_path(t: &RouteTrace) -> String {
    let mut out: Vec<String> = Vec::new();
    for step in &t.steps {
        if let TraceStep::Attempt {
            instance,
            outcome,
            error,
            ..
        } = step
        {
            out.push(match (outcome, error) {
                (AttemptOutcome::Ok, _) => instance.to_string(),
                (_, Some(e)) => format!("{instance} ✗{}", e.as_str()),
                _ => format!("{instance} ✗"),
            });
        }
    }
    out.join(" → ")
}

fn render_traces(traces: &[RouteTrace]) {
    if traces.is_empty() {
        ui::note(Tone::Muted, "No trace yet.");
        return;
    }
    let now = now_unix_ms();
    let mut table = ui::new_table(&[
        "Trace", "When", "Session", "Model", "Graph", "Attempts", "Result",
    ]);
    for t in traces {
        table.add_row(vec![
            ui::accent_cell(&t.id),
            Cell::new(ui::format_relative_ms(t.started_ms, now)),
            Cell::new(t.session.clone().unwrap_or_default()),
            Cell::new(t.model.clone().unwrap_or_default()),
            Cell::new(format!("{} ({})", t.graph.id, t.graph.source.as_str())),
            Cell::new(trace_path(t)),
            trace_status_cell(t),
        ]);
    }
    println!("{table}");
}

fn trace_status_cell(t: &RouteTrace) -> Cell {
    let status = t.result.status;
    let tone = match status {
        TraceStatus::Ok => Tone::Ok,
        TraceStatus::Running => Tone::Info,
        TraceStatus::Failed | TraceStatus::Rejected | TraceStatus::Unknown => Tone::Err,
    };
    ui::status_cell(status.as_str(), tone)
}

fn render_trace(t: &RouteTrace) {
    ui::headline(Tone::Info, &format!("Trace `{}`", t.id));
    if let Some(s) = &t.session {
        ui::kv("Session", s);
    }
    if let Some(h) = &t.harness {
        ui::kv("Harness", h);
    }
    if let Some(m) = &t.model {
        ui::kv("Model", m);
    }
    ui::kv(
        "Graph",
        &format!(
            "{} revision {}{} (from {})",
            t.graph.id,
            t.graph.revision,
            if t.graph.overlay { ", tuned" } else { "" },
            t.graph.source.as_str()
        ),
    );
    ui::section("Steps");
    for step in &t.steps {
        let line = match step {
            TraceStep::UnknownModel {
                model,
                preferred,
                rejected,
            } => {
                if *rejected {
                    format!("no instance serves {model}: rejected")
                } else {
                    format!(
                        "no instance serves {model}: handed to {}",
                        preferred
                            .as_ref()
                            .map(ToString::to_string)
                            .unwrap_or_default()
                    )
                }
            }
            TraceStep::Stage {
                node,
                stage,
                skipped,
            } => {
                let mut l = format!("{node}: starts at stage {}", u16::from(*stage) + 1);
                if !skipped.is_empty() {
                    let s: Vec<String> = skipped
                        .iter()
                        .map(|s| (u16::from(*s) + 1).to_string())
                        .collect();
                    let _ = write!(l, " (skipped {})", s.join(", "));
                }
                l
            }
            TraceStep::Pool {
                node,
                decision,
                chosen,
                instance,
                ..
            } => format!(
                "{node}: {} → {chosen}{}",
                decision.as_str(),
                instance
                    .as_ref()
                    .map(|i| format!(" ({i})"))
                    .unwrap_or_default()
            ),
            TraceStep::Attempt {
                instance,
                model,
                outcome,
                error,
                first_byte_ms,
                elapsed_ms,
                ..
            } => {
                let model = model
                    .as_ref()
                    .map(|m| format!(" as {m}"))
                    .unwrap_or_default();
                match outcome {
                    AttemptOutcome::Ok => format!(
                        "attempt {instance}{model}: first byte after {} ms",
                        first_byte_ms.unwrap_or(*elapsed_ms)
                    ),
                    _ => format!(
                        "attempt {instance}{model}: failed ({}) after {elapsed_ms} ms",
                        error.map(|e| e.as_str()).unwrap_or("error")
                    ),
                }
            }
            TraceStep::Failover {
                node,
                via,
                error,
                to,
                ..
            } => format!(
                "{node}: {} moves the request to {to} ({})",
                error.as_str(),
                via.as_str()
            ),
            TraceStep::Online {
                instance,
                offline,
                waited_ms,
            } => {
                let mut text = format!("{instance} came online");
                if !offline.is_empty() {
                    let ended: Vec<&str> = offline.iter().map(|id| id.as_str()).collect();
                    let _ = write!(text, ", {} went offline", ended.join(", "));
                }
                if *waited_ms > 0 {
                    let _ = write!(text, ", waited {waited_ms} ms");
                }
                text
            }
            TraceStep::Cooldown {
                instance, error, ..
            } => {
                format!("{instance} cools down ({})", error.as_str())
            }
            TraceStep::Spill {
                instance,
                event,
                occurrences,
            } => {
                use liftgate_types::telemetry::{
                    HistoryScope, SpillKind, SpillReason, SpillStorage,
                };
                let kind = match event.kind {
                    SpillKind::History => "history",
                    SpillKind::ToolResult => "tool result",
                    SpillKind::ToolCatalog => "tool catalog",
                    SpillKind::Instructions => "instructions",
                    SpillKind::Context | SpillKind::Unknown => "context",
                };
                let reason = match event.reason {
                    SpillReason::InstructionExamples => "examples or commentary omitted",
                    SpillReason::CatalogCompaction => "tool descriptions or schemas compacted",
                    SpillReason::Unknown => "reason unavailable",
                    SpillReason::ByteLimit => "byte limit exceeded",
                    SpillReason::MessageLimit => "message count exceeded",
                    SpillReason::BothLimits => "byte and message limits exceeded",
                    SpillReason::PromptBudget => "prompt budget exceeded",
                    SpillReason::ArchiveBudget => "history budget exceeded",
                    SpillReason::SchemaBudget => "tool catalog budget exceeded",
                    SpillReason::InstructionsBudget => "instructions budget exceeded",
                    SpillReason::ToolResultBudget => "tool result budget exceeded",
                };
                let storage = match event.storage {
                    SpillStorage::Created => "saved",
                    SpillStorage::Reused => "reused",
                    SpillStorage::Failed => "save failed",
                    SpillStorage::Memory => "in memory",
                    SpillStorage::Unknown => "storage unknown",
                };
                let mut detail = format!(
                    "{instance} · {kind} spill ({reason}, {storage}) · {} B",
                    event.original_bytes
                );
                if let Some(count) = occurrences {
                    let noun = if *count == 1 { "spill" } else { "spills" };
                    detail.push_str(&format!(" total across {count} additional {noun}"));
                }
                if let Some(limit) = event.budget_bytes {
                    detail.push_str(&format!(" · budget {limit} B"));
                }
                if let Some(sent) = event.inline_bytes {
                    detail.push_str(&format!(" · inline {sent} B"));
                }
                if let Some(h) = &event.history {
                    let scope = match h.scope {
                        HistoryScope::ColdReplay => "cold replay",
                        HistoryScope::WarmDelta => "warm delta",
                        HistoryScope::ToolReply => "tool reply",
                        HistoryScope::Unknown => "messages",
                    };
                    if h.first == h.last {
                        detail.push_str(&format!(" · {scope} #{}", h.first));
                    } else {
                        detail.push_str(&format!(
                            " · {scope} #{}–{} (limit {})",
                            h.first, h.last, h.message_limit
                        ));
                    }
                    if let Some(from) = h.inline_from {
                        detail.push_str(&format!(" · kept #{from}–{}", h.last));
                    }
                }
                detail
            }
            TraceStep::Unknown => "(a step this version does not know)".to_owned(),
        };
        println!("  · {line}");
    }
    ui::kv(
        "Result",
        &format!(
            "{} on {} in {} ms",
            t.result.status.as_str(),
            t.result
                .instance
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| "nothing".to_owned()),
            t.result.duration_ms
        ),
    );
}

pub async fn run_trace(state_paths: &StatePaths, args: TraceArgs) -> Result<(), CliError> {
    if args.follow {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            let _ = cancel_tx.send(true);
        });
        if !args.json {
            ui::headline(Tone::Info, "Following route traces (Ctrl-C to stop)");
        }
        let json_out = args.json;
        return follow_traces(state_paths, &args, cancel_rx, |trace| {
            if json_out {
                println!("{}", serde_json::to_string(&trace).unwrap_or_default());
            } else {
                println!(
                    "{}  {}  {}  {}",
                    trace.session.clone().unwrap_or_else(|| "-".to_owned()),
                    trace.model.clone().unwrap_or_else(|| "-".to_owned()),
                    trace_path(&trace),
                    trace.result.status.as_str()
                );
            }
            true
        })
        .await;
    }
    let outcome = execute_trace_command(state_paths, &args).await?;
    match outcome {
        TraceCommandOutcome::List(report) => {
            if args.json {
                print_json(&report);
            } else {
                ui::headline(Tone::Info, "Route traces");
                render_traces(&report.traces);
            }
        }
        TraceCommandOutcome::One(trace) => {
            if args.json {
                print_json(&trace);
            } else {
                render_trace(&trace);
            }
        }
    }
    Ok(())
}

pub async fn run_cooldown(state_paths: &StatePaths, args: CooldownArgs) -> Result<(), CliError> {
    let CooldownArgs { action, json } = args;
    let outcome = execute_cooldown_command(state_paths, action).await?;
    match outcome {
        CooldownCommandOutcome::List(report) => {
            if json {
                print_json(&report);
                return Ok(());
            }
            ui::headline(Tone::Info, "Instance cooldowns");
            if report.cooldowns.is_empty() {
                ui::note(Tone::Muted, "No instance is cooling down.");
                return Ok(());
            }
            let now = now_unix_ms();
            let mut table = ui::new_table(&["Instance", "Model", "After", "Left"]);
            for c in &report.cooldowns {
                table.add_row(vec![
                    ui::accent_cell(c.instance.to_string()),
                    Cell::new(match (&c.model, &c.quota_group) {
                        (Some(model), _) => model.as_str(),
                        (None, Some(group)) => group.label.as_str(),
                        (None, None) => "every model",
                    }),
                    Cell::new(c.error.as_str()),
                    Cell::new(ui::format_duration_secs(
                        c.until_ms.saturating_sub(now) / 1_000,
                    )),
                ]);
            }
            println!("{table}");
        }
        CooldownCommandOutcome::Cleared(report) => {
            if json {
                print_json(&report);
                return Ok(());
            }
            let target = match &report.model {
                Some(model) => format!("{}:{}", report.instance, model.as_str()),
                None => report.instance.to_string(),
            };
            if report.cleared {
                ui::headline(Tone::Ok, &format!("Cleared the cooldown of `{target}`"));
            } else {
                ui::headline(Tone::Muted, &format!("`{target}` was not cooling down"));
            }
        }
    }
    Ok(())
}

pub async fn run_guide(state_paths: &StatePaths, args: GuideArgs) -> Result<(), CliError> {
    let bin = invoked_bin_name();
    match execute_guide_command(state_paths, &args).await {
        GuideOutcome::Topic(markdown) => print!("{markdown}"),
        GuideOutcome::OpenApi(doc) => print_json(&doc),
        GuideOutcome::Index(index) => {
            ui::headline(Tone::Info, "Liftgate guide");
            if let Some(url) = index.get("base_url").and_then(serde_json::Value::as_str) {
                ui::kv("Gateway", url);
            }
            ui::note(
                Tone::Info,
                "Routing rules change only when a changeset is committed: open, edit, simulate, commit once.",
            );
            let mut table = ui::new_table(&["Topic", "About"]);
            for t in liftgate_api_catalog_topics() {
                table.add_row(vec![ui::accent_cell(t.0), Cell::new(t.1)]);
            }
            println!("{table}");
            ui::cmd_hint("Read one", &format!("{bin} guide self-tuning"));
            ui::cmd_hint("Every operation", &format!("{bin} guide --openapi"));
        }
        GuideOutcome::UnknownTopic(topic) => {
            ui::headline(Tone::Err, &format!("No guide topic `{topic}`"));
            for t in liftgate_api_catalog_topics() {
                ui::kv(t.0, t.1);
            }
        }
    }
    Ok(())
}

fn liftgate_api_catalog_topics() -> Vec<(&'static str, &'static str)> {
    crate::agent::guide_topics()
}

pub async fn run_mcp(state_paths: &StatePaths, args: McpArgs) -> Result<(), CliError> {
    run_mcp_bridge(state_paths, &args).await
}
