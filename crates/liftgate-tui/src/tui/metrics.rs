use super::*;

pub(super) fn draw_top_dashboard(frame: &mut Frame<'_>, app: &TopApp) {
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(5),
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(1),
        ])
        .split(frame.area());

    if let Some(&r0) = root.first() {
        draw_top_header(frame, r0, app);
    }
    if let Some(&r1) = root.get(1) {
        draw_kpi_row(frame, r1, app);
    }
    if let Some(&r2) = root.get(2) {
        draw_tabs_bar(frame, r2, app);
    }
    if let Some(&r3) = root.get(3) {
        match app.tab_idx {
            0 => draw_turns_tab(frame, r3, app),
            1 => draw_sessions_tab(frame, r3, app),
            2 => draw_models_tab(frame, r3, app),
            _ => draw_logs_tab(frame, r3, app),
        }
    }
    if let Some(&r4) = root.get(4) {
        draw_footer_bar(frame, r4, app);
    }

    if app.show_help {
        draw_help_modal(frame);
    }
}

fn draw_top_header(frame: &mut Frame<'_>, area: Rect, app: &TopApp) {
    let pulse = BRAILLE_SPINNER
        .get((app.anim_tick / 2) % BRAILLE_SPINNER.len())
        .copied()
        .unwrap_or("⠋");

    let mut spans = vec![
        Span::styled(
            " LIFTGATE ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];

    if app.data.healthy {
        let mode = if app.data.is_remote {
            "remote".to_owned()
        } else {
            match (app.data.managed, app.data.daemon_pid) {
                (true, Some(pid)) => format!("managed pid {pid}"),
                (true, None) => "managed".to_owned(),
                (false, _) => "external".to_owned(),
            }
        };
        let up = app.data.telemetry.as_ref().map_or_else(
            || "—".to_owned(),
            |t| format_duration_secs(t.acp_process.uptime_secs),
        );
        let agy_pid = app
            .data
            .telemetry
            .as_ref()
            .and_then(|t| t.acp_process.pid)
            .map_or_else(|| "—".to_owned(), |p| p.to_string());
        let vision_on = app
            .data
            .telemetry
            .as_ref()
            .is_some_and(|t| t.vision_offload_enabled);
        let mcp_on = app
            .data
            .telemetry
            .as_ref()
            .is_none_or(|t| t.mcp_tool_bridge_enabled);
        let active_prov = app
            .data
            .telemetry
            .as_ref()
            .map_or("agy", |t| t.active_provider.as_str());
        let opt_mode = app
            .data
            .telemetry
            .as_ref()
            .map_or(liftgate_types::provider::OptimizationMode::Optimized, |t| {
                t.optimization_mode
            });
        spans.extend([
            Span::styled(
                " ● ONLINE ",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                &app.data.gateway_url,
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {mode} · up {up} · agy_pid {agy_pid}"),
                Style::default().fg(Color::Gray),
            ),
            Span::styled("   prov ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                active_prov,
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   opt ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                opt_mode.as_str(),
                Style::default()
                    .fg(match opt_mode {
                        liftgate_types::provider::OptimizationMode::Optimized => Color::Green,
                        liftgate_types::provider::OptimizationMode::Passthrough => Color::Yellow,
                        liftgate_types::provider::OptimizationMode::Custom => Color::Cyan,
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   model ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                &app.data.default_model,
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   vision ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                if vision_on { "on" } else { "off" },
                Style::default()
                    .fg(if vision_on {
                        Color::Green
                    } else {
                        Color::DarkGray
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   mcp ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                if mcp_on { "on" } else { "off" },
                Style::default()
                    .fg(if mcp_on {
                        Color::Green
                    } else {
                        Color::DarkGray
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("   {pulse}"), Style::default().fg(Color::Cyan)),
        ]);
    } else {
        spans.extend([
            Span::styled(
                " ○ OFFLINE ",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(&app.data.gateway_url, Style::default().fg(Color::DarkGray)),
            Span::styled(
                "  Press [s] to start the background gateway",
                Style::default().fg(Color::Yellow),
            ),
        ]);
    }

    let bar = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::Cyan)),
    );
    frame.render_widget(bar, area);
}

fn draw_kpi_row(frame: &mut Frame<'_>, area: Rect, app: &TopApp) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
        ])
        .split(area);

    let snap = app.data.telemetry.as_ref();

    // 1. Traffic KPI
    if let Some(&c0) = cols.first() {
        let (tot, act, ok, err, oai, ant) = snap.map_or((0, 0, 0, 0, 0, 0), |s| {
            (
                s.metrics.total_requests,
                s.metrics.active_requests,
                s.metrics.completed_requests,
                s.metrics.failed_requests,
                s.metrics.openai_requests,
                s.metrics.anthropic_requests,
            )
        });
        let prov_breakdown = snap.filter(|s| !s.usage.by_provider.is_empty()).map(|s| {
            s.usage
                .by_provider
                .iter()
                .take(3)
                .map(|p| format!("{} ${:.2} ({}c)", p.provider_id, p.cost_usd, p.calls))
                .collect::<Vec<_>>()
                .join(" · ")
        });
        let card = Paragraph::new(vec![
            Line::from(vec![
                Span::styled(
                    format!("{tot}"),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" total · ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!("{act} active"),
                    Style::default()
                        .fg(if act > 0 { Color::Cyan } else { Color::Gray })
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled(format!("✓ {ok}"), Style::default().fg(Color::Green)),
                Span::styled("  ", Style::default()),
                Span::styled(
                    format!("✗ {err}"),
                    Style::default().fg(if err > 0 { Color::Red } else { Color::DarkGray }),
                ),
            ]),
            if let Some(pb) = prov_breakdown {
                Line::from(Span::styled(pb, Style::default().fg(Color::Cyan)))
            } else {
                Line::from(vec![
                    Span::styled(format!("OAI {oai}"), Style::default().fg(Color::Cyan)),
                    Span::styled(" · ", Style::default().fg(Color::DarkGray)),
                    Span::styled(format!("ANT {ant}"), Style::default().fg(Color::Magenta)),
                ])
            },
        ])
        .block(kpi_block(" Requests "));
        frame.render_widget(card, c0);
    }

    // 2. Token Accounting KPI
    if let Some(&c1) = cols.get(1) {
        let (inp, outp, thk, cached, cache_line) = snap.map_or_else(
            || (0, 0, 0, 0, "Total processed: 0".to_owned()),
            |s| {
                let ct = &s.cache_telemetry;
                let line = if ct.evaluated_turns > 0 {
                    let rate_bps = ct.warm_cache_hit_rate_bps.or(ct.total_cache_hit_rate_bps);
                    let rate_str = rate_bps.map_or_else(
                        || "—".to_owned(),
                        |b| format!("{:.1}%", f64::from(b) / 100.0),
                    );
                    format!(
                        "KV hit {rate_str} · low {}/{}",
                        ct.stored_low_cache_count, ct.max_low_cache_records
                    )
                } else {
                    format!(
                        "Total processed: {}",
                        format_tokens(
                            s.metrics
                                .total_input_tokens
                                .saturating_add(s.metrics.total_output_tokens)
                        )
                    )
                };
                (
                    s.metrics.total_input_tokens,
                    s.metrics.total_output_tokens,
                    s.metrics.total_thought_tokens,
                    s.metrics.total_cached_tokens,
                    line,
                )
            },
        );
        let card = Paragraph::new(vec![
            Line::from(vec![
                Span::styled("In ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format_tokens(inp),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" · Out ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format_tokens(outp),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled("Think ", Style::default().fg(Color::DarkGray)),
                Span::styled(format_tokens(thk), Style::default().fg(Color::Yellow)),
                Span::styled(" · Cache ", Style::default().fg(Color::DarkGray)),
                Span::styled(format_tokens(cached), Style::default().fg(Color::Green)),
            ]),
            Line::from(Span::styled(
                cache_line,
                Style::default().fg(Color::DarkGray),
            )),
        ])
        .block(kpi_block(" Tokens & Cache "));
        frame.render_widget(card, c1);
    }

    // 3. Session Pool & Reuse Hit Rate Gauge
    if let Some(&c2) = cols.get(2) {
        let (act, susp, idle, max_idle, created, reused, mcp_cont) =
            snap.map_or((0, 0, 0, 64, 0, 0, 0), |s| {
                (
                    s.session_pool.active_leased_sessions,
                    s.session_pool.suspended_mcp_sessions,
                    s.session_pool.idle_cached_sessions,
                    s.session_pool.max_idle_sessions,
                    s.session_pool.total_sessions_created,
                    s.session_pool.total_sessions_reused,
                    s.session_pool.mcp_continuations,
                )
            });
        let total_acq = created.saturating_add(reused);
        let hit_pct = reused
            .saturating_mul(100)
            .checked_div(total_acq)
            .map_or(0u16, |v| u16::try_from(v.min(100)).unwrap_or(100));
        let inner_chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(2), Constraint::Length(1)])
            .margin(1)
            .split(c2);
        frame.render_widget(kpi_block(" Warm Session Pool "), c2);
        if let Some(&top_r) = inner_chunks.first() {
            let p = Paragraph::new(vec![
                Line::from(vec![
                    Span::styled(
                        format!("{act}"),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" act · ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{susp}"),
                        Style::default()
                            .fg(if susp > 0 {
                                Color::Magenta
                            } else {
                                Color::DarkGray
                            })
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" mcp · ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!("{}/{}", idle.saturating_add(susp), max_idle),
                        Style::default()
                            .fg(Color::Green)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" warm", Style::default().fg(Color::DarkGray)),
                ]),
                Line::from(Span::styled(
                    format!("Reused {reused} (mcp {mcp_cont}) · New {created}"),
                    Style::default().fg(Color::DarkGray),
                )),
            ]);
            frame.render_widget(p, top_r);
        }
        if let Some(&bar_r) = inner_chunks.get(1) {
            let gauge = Gauge::default()
                .gauge_style(Style::default().fg(Color::Green).bg(Color::Rgb(30, 35, 42)))
                .percent(hit_pct)
                .label(format!("Reuse {hit_pct}%"));
            frame.render_widget(gauge, bar_r);
        }
    }

    // 4. ACP JSON-RPC Transport
    if let Some(&c3) = cols.get(3) {
        let (sent, recv, notifs, streams, agy_meta) = snap.map_or_else(
            || (0, 0, 0, 0, "proxy=— · upd=—".to_owned()),
            |s| {
                let px = s.acp_process.agy_proxy.as_deref().unwrap_or("none");
                let au = if s.acp_process.auto_update_enabled {
                    "on"
                } else {
                    "off"
                };
                let ver = s.acp_process.agent_version.as_deref().unwrap_or("—");
                (
                    s.acp_process.rpc_requests_sent,
                    s.acp_process.rpc_responses_received,
                    s.acp_process.rpc_notifications_received,
                    s.acp_process.active_prompt_streams,
                    format!("v{ver} · px={px} · upd={au}"),
                )
            },
        );
        let card = Paragraph::new(vec![
            Line::from(vec![Span::styled(
                format!("RPC {sent}↑ / {recv}↓"),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )]),
            Line::from(vec![
                Span::styled(format!("{notifs} events"), Style::default().fg(Color::Cyan)),
                Span::styled(" · ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!("{streams} streams"),
                    Style::default().fg(Color::Yellow),
                ),
            ]),
            Line::from(Span::styled(agy_meta, Style::default().fg(Color::DarkGray))),
        ])
        .block(kpi_block(" ACP Subprocess "));
        frame.render_widget(card, c3);
    }
}

fn kpi_block(title: &'static str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ))
}

fn draw_tabs_bar(frame: &mut Frame<'_>, area: Rect, app: &TopApp) {
    let sess_cnt = app
        .data
        .telemetry
        .as_ref()
        .map_or(0, |s| s.session_pool.sessions.len());
    let model_cnt = app.data.models.len();
    let turn_cnt = app.combined_turns().len();

    let titles = vec![
        Line::from(format!(" [1] Turns & Inspector ({turn_cnt}) ")),
        Line::from(format!(" [2] Session Pool ({sess_cnt}) ")),
        Line::from(format!(" [3] Models ({model_cnt}) ")),
        Line::from(" [4] Live Logs "),
    ];

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(68), Constraint::Percentage(32)])
        .split(area);

    if let Some(&left) = cols.first() {
        let tabs = Tabs::new(titles)
            .select(app.tab_idx)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(Color::DarkGray)),
            )
            .style(Style::default().fg(Color::Gray))
            .highlight_style(
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            );
        frame.render_widget(tabs, left);
    }

    if let Some(&right) = cols.get(1) {
        let toast_line = if let Some((msg, ok, _)) = &app.toast {
            let (glyph, color) = if *ok {
                ("✓ ", Color::Green)
            } else {
                ("⚠ ", Color::Yellow)
            };
            Line::from(vec![
                Span::styled(
                    glyph,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(msg.as_str(), Style::default().fg(color)),
            ])
        } else {
            Line::from(Span::styled(
                format!("Updated {}", format_utc_hms(app.data.polled_at_ms)),
                Style::default().fg(Color::DarkGray),
            ))
        };
        let status_box = Paragraph::new(toast_line)
            .alignment(Alignment::Right)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(Color::DarkGray)),
            );
        frame.render_widget(status_box, right);
    }
}
