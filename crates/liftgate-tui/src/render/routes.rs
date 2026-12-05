use liftgate_core::cli::RouteArgs;
use liftgate_core::provider_cmd::RegistrySource;
use liftgate_core::route_cmd::{
    RouteCommandOutcome, RouteDetailReport, RouteListReport, execute_route_command,
};
use liftgate_core::state::now_unix_ms;
use liftgate_types::config::ModelId;
use liftgate_types::provider::ProviderId;
use liftgate_types::route::{RouteDetail, RouteMemberConfig, RouteMemberRole};

use super::providers::gateway_sync_label;
use super::*;

/// Fallbacks `lg route show` lists, newest first.
const SHOWN_FALLBACKS: usize = 10;

pub async fn run_route(state_paths: &StatePaths, args: RouteArgs) -> Result<(), CliError> {
    let RouteArgs { action, json } = args;
    let outcome = execute_route_command(state_paths, action).await?;
    if json {
        let rendered = match &outcome {
            RouteCommandOutcome::List(r) => serde_json::to_string_pretty(r),
            RouteCommandOutcome::Show(r) => serde_json::to_string_pretty(r),
            RouteCommandOutcome::Mutated(r) => serde_json::to_string_pretty(r),
            RouteCommandOutcome::CooldownCleared(r) => serde_json::to_string_pretty(r),
        };
        println!("{}", rendered.unwrap_or_else(|_| "{}".to_owned()));
        return Ok(());
    }

    let bin = invoked_bin_name();
    match outcome {
        RouteCommandOutcome::List(report) => render_route_list(&report, &bin),
        RouteCommandOutcome::Show(report) => render_route_detail(&report),
        RouteCommandOutcome::Mutated(report) => {
            ui::headline(Tone::Ok, &report.headline);
            ui::kv("Route", &report.route_id.to_prefixed());
            ui::kv("Gateway", gateway_sync_label(report.sync));
            if let Some(hint) = &report.hint {
                ui::cmd_hint("Start a session on it", hint);
            }
        }
        RouteCommandOutcome::CooldownCleared(report) => {
            let target = target_label(&report.provider_id, report.model.as_ref());
            if report.cleared {
                ui::headline(Tone::Ok, &format!("Cleared cooldown for `{target}`"));
            } else {
                ui::headline(Tone::Muted, &format!("No active cooldown for `{target}`"));
            }
        }
    }
    Ok(())
}

fn render_route_list(report: &RouteListReport, bin: &str) {
    let source = match report.source {
        RegistrySource::Gateway => "live gateway",
        RegistrySource::RemoteGateway => "remote gateway",
        RegistrySource::LocalFile => "routes.json (gateway offline)",
    };
    ui::headline(Tone::Info, &format!("Orchestration routes ({source})"));

    let overview = &report.overview;
    if overview.routes.is_empty() {
        ui::note(Tone::Muted, "No orchestration routes configured yet.");
        ui::cmd_hint(
            "Create one",
            &format!(
                "{bin} route add coding --strategy weighted --member agy=70 --member openai:gpt-5.4=30 --fallback anthropic"
            ),
        );
        return;
    }

    let mut table = ui::new_table(&["Route", "Strategy", "Status", "Members", "Cooldowns"]);
    for route in &overview.routes {
        let status = if route.enabled {
            ui::status_cell("enabled", Tone::Ok)
        } else {
            ui::status_cell("disabled", Tone::Muted)
        };
        let members = route
            .members
            .iter()
            .map(member_brief)
            .collect::<Vec<_>>()
            .join(", ");
        let cooling = overview
            .cooldowns
            .iter()
            .filter(|cd| route.members.iter().any(|m| cd.applies_to(m)))
            .count();
        let cooldown_cell = if cooling > 0 {
            ui::status_cell(&format!("{cooling} active"), Tone::Warn)
        } else {
            ui::status_cell("none", Tone::Muted)
        };
        table.add_row(vec![
            ui::accent_cell(route.id.to_prefixed()),
            Cell::new(route.strategy.as_str()),
            status,
            Cell::new(members),
            cooldown_cell,
        ]);
    }
    println!("{table}");
}

fn render_route_detail(report: &RouteDetailReport) {
    let RouteDetail {
        route,
        cooldowns,
        recent_fallbacks,
    } = &report.detail;
    ui::headline(Tone::Info, &format!("Route `{}`", route.id.to_prefixed()));
    ui::kv("Strategy", route.strategy.as_str());
    ui::kv("Status", if route.enabled { "enabled" } else { "disabled" });
    ui::kv("Cooldown", &ui::format_duration_secs(route.cooldown_secs));
    let fallback_on = route
        .fallback_on
        .iter()
        .map(|c| c.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    ui::kv(
        "Fallback on",
        if fallback_on.is_empty() {
            "none"
        } else {
            &fallback_on
        },
    );
    if let Some(opt) = &route.optimization {
        ui::kv("Optimization", opt.mode().as_str());
    }

    let now_ms = now_unix_ms();
    let mut table = ui::new_table(&["Provider", "Model", "Role", "Weight", "Health"]);
    for member in &route.members {
        let health = match cooldowns.iter().find(|cd| cd.applies_to(member)) {
            Some(cd) => {
                let left = cd.expires_at_secs.saturating_sub(now_ms / 1_000);
                let label = format!(
                    "{} · {} left",
                    cd.reason.as_str(),
                    ui::format_duration_secs(left)
                );
                ui::status_cell(&label, Tone::Warn)
            }
            None => ui::status_cell("ready", Tone::Ok),
        };
        table.add_row(vec![
            Cell::new(member.provider.as_str()),
            Cell::new(member.model.as_ref().map_or("(requested)", ModelId::as_str)),
            Cell::new(member.role.as_str()),
            ui::right_cell(member.weight.to_string()),
            health,
        ]);
    }
    println!("{table}");

    if !recent_fallbacks.is_empty() {
        ui::note(Tone::Info, "Recent fallbacks:");
        let mut fb_table = ui::new_table(&["When", "From", "To", "Reason"]);
        for ev in recent_fallbacks.iter().take(SHOWN_FALLBACKS) {
            fb_table.add_row(vec![
                Cell::new(ui::format_relative_ms(
                    ev.timestamp_secs.saturating_mul(1_000),
                    now_ms,
                )),
                Cell::new(target_label(&ev.from_provider, ev.from_model.as_ref())),
                Cell::new(target_label(&ev.to_provider, ev.to_model.as_ref())),
                Cell::new(ev.reason.as_str()),
            ]);
        }
        println!("{fb_table}");
    }

    ui::cmd_hint("Launch with Codex", &report.usage.launch);
    ui::kv("OpenAI base URL", &report.usage.openai_base_url);
    ui::kv("Anthropic base URL", &report.usage.anthropic_base_url);
}

/// `provider`, or `provider:model`.
fn target_label(provider: &ProviderId, model: Option<&ModelId>) -> String {
    match model {
        Some(model) => format!("{provider}:{}", model.as_str()),
        None => provider.to_string(),
    }
}

fn member_brief(member: &RouteMemberConfig) -> String {
    match member.role {
        RouteMemberRole::Primary => format!("{member}={}", member.weight),
        RouteMemberRole::Fallback | RouteMemberRole::Unknown => {
            format!("{member} [{}]", member.role.as_str())
        }
    }
}
