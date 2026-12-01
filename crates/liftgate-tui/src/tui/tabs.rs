use super::*;

pub(super) fn draw_turns_tab(frame: &mut Frame<'_>, area: Rect, app: &TopApp) {
    let turns = app.combined_turns();
    let panes = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
        .split(area);

    let spin = BRAILLE_SPINNER
        .get((app.anim_tick / 2) % BRAILLE_SPINNER.len())
        .copied()
        .unwrap_or("⠋");

    let rows: Vec<Row<'_>> = turns
        .iter()
        .map(|t| {
            let (phase_txt, phase_color) = format_phase(t.phase, spin);
            let api_txt = match t.protocol {
                TaskProtocol::OpenaiResponses => "OAI",
                TaskProtocol::AnthropicMessages => "ANT",
            };
            let warm_txt = if t.session_reused {
                "⚡ warm"
            } else {
                "· cold"
            };
            let tools_cnt =
                t.client_tool_calls.len() + t.native_web_searches + t.native_web_fetches;
            let tok_str = t.usage.as_ref().map_or_else(
                || format!("{}c", t.output_chars),
                |u| {
                    format!(
                        "{} / {}",
                        format_tokens(u.input_tokens),
                        format_tokens(u.output_tokens)
                    )
                },
            );
            let prov_badge = if matches!(
                t.optimization_mode,
                Some(liftgate_types::provider::OptimizationMode::Passthrough)
            ) {
                format!("{}@pass", t.provider_id)
            } else {
                t.provider_id.clone()
            };
            Row::new(vec![
                Cell::from(phase_txt).style(
                    Style::default()
                        .fg(phase_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from(prov_badge).style(Style::default().fg(Color::Yellow)),
                Cell::from(api_txt).style(Style::default().fg(Color::Cyan)),
                Cell::from(t.resolved_model.clone()),
                Cell::from(warm_txt).style(Style::default().fg(if t.session_reused {
                    Color::Green
                } else {
                    Color::DarkGray
                })),
                Cell::from(tools_cnt.to_string()),
                Cell::from(tok_str),
                Cell::from(format_latency_ms(t.elapsed_ms)),
            ])
        })
        .collect();

    let mut state = TableState::default();
    if !turns.is_empty() {
        state.select(Some(app.turn_idx));
    }

    let table = Table::new(
        rows,
        [
            Constraint::Length(16),
            Constraint::Length(12),
            Constraint::Length(5),
            Constraint::Percentage(24),
            Constraint::Length(9),
            Constraint::Length(7),
            Constraint::Length(16),
            Constraint::Length(10),
        ],
    )
    .header(
        Row::new(vec![
            "STATE", "PROVIDER", "API", "MODEL", "SESSION", "TOOLS", "IN / OUT", "ELAPSED",
        ])
        .style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::DarkGray))
            .title(Span::styled(
                " Active & Recent Turns ",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Rgb(24, 52, 74))
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol(" ❯ ");

    if let Some(&top_pane) = panes.first() {
        frame.render_stateful_widget(table, top_pane, &mut state);
    }

    if let Some(&bottom_pane) = panes.get(1) {
        let detail_lines = if let Some(selected) = turns.get(app.turn_idx) {
            let sess_id = selected.session_id.as_deref().unwrap_or("ephemeral");
            let vision_note = if selected.vision_offloaded_images > 0 {
                format!(" · vision_offload={}", selected.vision_offloaded_images)
            } else {
                String::new()
            };
            let zero_rtt_note = if selected.zero_rtt_mcp_ops > 0 {
                format!(" · 0-rtt={}", selected.zero_rtt_mcp_ops)
            } else {
                String::new()
            };
            let spill_note = if selected.spilled_tool_results > 0 {
                format!(" · spilled={}", selected.spilled_tool_results)
            } else {
                String::new()
            };
            let tools_summary = if selected.client_tool_calls.is_empty() {
                format!(
                    "web_search={} · web_fetch={}{vision_note}{zero_rtt_note}{spill_note}",
                    selected.native_web_searches, selected.native_web_fetches
                )
            } else {
                format!(
                    "{} (web_search={} · web_fetch={}{vision_note}{zero_rtt_note}{spill_note})",
                    selected.client_tool_calls.join(", "),
                    selected.native_web_searches,
                    selected.native_web_fetches
                )
            };
            let ttft_label = selected
                .ttft_ms
                .map_or_else(|| "—".to_owned(), format_latency_ms);
            let cache_hit_label = selected.cache_hit_rate_bps.map_or_else(
                || "—".to_owned(),
                |bps| format!("{:.1}%", f64::from(bps) / 100.0),
            );
            let preview = if let Some(err) = &selected.error_message {
                Line::from(vec![
                    Span::styled(
                        "Error  : ",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(single_line_clean(err, 220), Style::default().fg(Color::Red)),
                ])
            } else {
                Line::from(vec![
                    Span::styled("Output : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        single_line_clean(&selected.output_preview, 220),
                        Style::default().fg(Color::White),
                    ),
                ])
            };
            vec![
                Line::from(vec![
                    Span::styled("Task   : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(&selected.task_id, Style::default().fg(Color::Cyan)),
                    Span::styled("   Provider: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        format!(
                            "{} ({})",
                            selected.provider_id,
                            selected
                                .optimization_mode
                                .map_or("optimized", |m| m.as_str())
                        ),
                        Style::default().fg(Color::Yellow),
                    ),
                    Span::styled("   Session: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(sess_id, Style::default().fg(Color::Green)),
                    Span::styled("   TTFT: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(ttft_label, Style::default().fg(Color::Cyan)),
                    Span::styled("   Cache: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(cache_hit_label, Style::default().fg(Color::Green)),
                    Span::styled("   Stop: ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        selected.stop_reason.as_deref().unwrap_or("in-progress"),
                        Style::default().fg(Color::Yellow),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("Tools  : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(tools_summary, Style::default().fg(Color::Magenta)),
                ]),
                Line::from(vec![
                    Span::styled("Prompt : ", Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        single_line_clean(&selected.prompt_preview, 220),
                        Style::default().fg(Color::Gray),
                    ),
                ]),
                preview,
            ]
        } else {
            vec![Line::from(Span::styled(
                "No turns recorded yet. Send a request via `lg cx` or `lg cc` to watch live streaming telemetry.",
                Style::default().fg(Color::DarkGray),
            ))]
        };

        let inspector = Paragraph::new(detail_lines)
            .wrap(Wrap { trim: true })
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(Color::DarkGray))
                    .title(Span::styled(
                        " Turn Inspector ",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    )),
            );
        frame.render_widget(inspector, bottom_pane);
    }
}

pub(super) fn draw_sessions_tab(frame: &mut Frame<'_>, area: Rect, app: &TopApp) {
    let sessions = app
        .data
        .telemetry
        .as_ref()
        .map(|s| s.session_pool.sessions.as_slice())
        .unwrap_or(&[]);
    let now_ms = app.data.polled_at_ms;

    let rows: Vec<Row<'_>> = sessions
        .iter()
        .map(|s| {
            let (st_label, st_color) = match s.state {
                SessionSlotState::Running => ("● LEASED", Color::Cyan),
                SessionSlotState::Suspended => ("⏸ MCP WAIT", Color::Magenta),
                SessionSlotState::Idle => ("✓ IDLE", Color::Green),
            };
            let (kv_label, kv_color) = match s.cache_warmth {
                liftgate_types::telemetry::PromptCacheWarmth::Active => ("● ACTIVE", Color::Cyan),
                liftgate_types::telemetry::PromptCacheWarmth::Hot => ("★ HOT", Color::Green),
                liftgate_types::telemetry::PromptCacheWarmth::Warm => ("◐ WARM", Color::Yellow),
                liftgate_types::telemetry::PromptCacheWarmth::Cold
                | liftgate_types::telemetry::PromptCacheWarmth::Unknown => {
                    ("· COLD", Color::DarkGray)
                }
            };
            let ctx_label = if s.last_context_tokens > 0 {
                format_tokens(s.last_context_tokens)
            } else {
                "—".to_owned()
            };
            let mcp_label = match &s.mcp {
                Some(m) if m.is_passthrough => {
                    format!(
                        "1:1 {}/{} ({})",
                        m.eager_tools, m.declared_tools, m.harness_profile
                    )
                }
                Some(m) => {
                    format!(
                        "hub×{} {}/{} ({})",
                        m.virtualized_hubs, m.eager_tools, m.declared_tools, m.harness_profile
                    )
                }
                None => "xml/none".to_owned(),
            };
            Row::new(vec![
                Cell::from(s.session_id.clone()).style(Style::default().fg(Color::Cyan)),
                Cell::from(st_label)
                    .style(Style::default().fg(st_color).add_modifier(Modifier::BOLD)),
                Cell::from(kv_label)
                    .style(Style::default().fg(kv_color).add_modifier(Modifier::BOLD)),
                Cell::from(s.model_id.clone()),
                Cell::from(mcp_label).style(Style::default().fg(Color::Gray)),
                Cell::from(ctx_label),
                Cell::from(s.turn_count.to_string()),
                Cell::from(s.message_count.to_string()),
                Cell::from(format_relative_ms(s.last_active_unix_ms, now_ms)),
            ])
        })
        .collect();

    let mut state = TableState::default();
    if !sessions.is_empty() {
        state.select(Some(app.session_idx));
    }

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(19),
            Constraint::Length(12),
            Constraint::Length(10),
            Constraint::Percentage(19),
            Constraint::Length(20),
            Constraint::Length(9),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(11),
        ],
    )
    .header(
        Row::new(vec![
            "SESSION ID",
            "STATE",
            "KV CACHE",
            "MODEL",
            "MCP TOOLS",
            "CTX",
            "TURNS",
            "MSGS",
            "LAST ACTIVE",
        ])
        .style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::DarkGray))
            .title(Span::styled(
                " Pooled `agy acp` Sessions  (press [x] to close selected idle/suspended session) ",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Rgb(24, 52, 74))
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol(" ❯ ");

    frame.render_stateful_widget(table, area, &mut state);
}

pub(super) fn draw_models_tab(frame: &mut Frame<'_>, area: Rect, app: &TopApp) {
    let rows: Vec<Row<'_>> = app
        .data
        .models
        .iter()
        .map(|m| {
            let ctx_k = format!("{}k", m.context_limits().0 / 1_000);
            let is_def = m.id == app.data.default_model;
            let is_fast = m.id == app.data.fast_model;
            let is_title = app
                .data
                .title_model
                .as_ref()
                .is_some_and(|id| id.as_str() == m.id);
            let role = [
                (is_title, "title"),
                (is_def, "★ default"),
                (is_fast, "⚡ fast"),
            ]
            .into_iter()
            .filter_map(|(active, label)| active.then_some(label))
            .collect::<Vec<_>>()
            .join(" · ");
            Row::new(vec![
                Cell::from(m.id.clone()).style(
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from(if m.display_name.is_empty() {
                    m.id.clone()
                } else {
                    m.display_name.clone()
                }),
                Cell::from(ctx_k),
                Cell::from(role).style(
                    Style::default()
                        .fg(if is_def { Color::Green } else { Color::Yellow })
                        .add_modifier(Modifier::BOLD),
                ),
            ])
        })
        .collect();

    let mut state = TableState::default();
    if !app.data.models.is_empty() {
        state.select(Some(app.model_idx));
    }

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(36),
            Constraint::Percentage(34),
            Constraint::Length(10),
            Constraint::Percentage(20),
        ],
    )
    .header(
        Row::new(vec!["MODEL ID", "DISPLAY NAME", "CONTEXT", "ROLE"]).style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::DarkGray))
            .title(Span::styled(
                " Live Antigravity Models  [Enter] set primary  [t] set title model ",
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Rgb(24, 52, 74))
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol(" ❯ ");

    frame.render_stateful_widget(table, area, &mut state);
}

pub(super) fn draw_logs_tab(frame: &mut Frame<'_>, area: Rect, app: &TopApp) {
    let (title, lines): (&str, Vec<Line<'_>>) = match app.log_source {
        LogSourceTab::AcpStderr => {
            let entries = app
                .data
                .telemetry
                .as_ref()
                .map(|s| s.acp_process.recent_stderr.as_slice())
                .unwrap_or(&[]);
            let rendered = if entries.is_empty() {
                vec![Line::from(Span::styled(
                    "No `agy acp` stderr diagnostics recorded. Press [l] to view `gateway.log`.",
                    Style::default().fg(Color::DarkGray),
                ))]
            } else {
                entries
                    .iter()
                    .map(|e| {
                        Line::from(vec![
                            Span::styled(
                                format!("[{}] ", format_utc_hms(e.timestamp_unix_ms)),
                                Style::default().fg(Color::DarkGray),
                            ),
                            Span::raw(e.line.clone()),
                        ])
                    })
                    .collect()
            };
            (
                " `agy acp` Stderr Stream  (press [l] to switch to gateway.log) ",
                rendered,
            )
        }
        LogSourceTab::ServiceLog => {
            let rendered = if app.data.service_log_lines.is_empty() {
                vec![Line::from(Span::styled(
                    "No lines in `~/.liftgate/gateway.log` yet. Press [l] to switch to `agy acp` stderr.",
                    Style::default().fg(Color::DarkGray),
                ))]
            } else {
                app.data
                    .service_log_lines
                    .iter()
                    .map(|l| Line::from(l.as_str()))
                    .collect()
            };
            (
                " Gateway Service Log (`gateway.log`)  (press [l] to switch to `agy` stderr) ",
                rendered,
            )
        }
    };

    let para = Paragraph::new(lines)
        .scroll((app.log_scroll, 0))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::DarkGray))
                .title(Span::styled(
                    title,
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
        );
    frame.render_widget(para, area);
}

pub(super) fn draw_footer_bar(frame: &mut Frame<'_>, area: Rect, app: &TopApp) {
    let mut chips = vec![
        Span::styled(
            " 1-4/Tab ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("Views  ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            "↑↓/jk ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("Select  ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            "p ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("Provider  ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            "O ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("OptMode  ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            "u ",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("Auto-Update  ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            "s/S ",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("Start/Stop  ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            "o ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("Web UI  ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            "r ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("Refresh  ", Style::default().fg(Color::DarkGray)),
    ];

    match app.tab_idx {
        1 => {
            chips.push(Span::styled(
                "x ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
            chips.push(Span::styled(
                "Evict Idle  ",
                Style::default().fg(Color::DarkGray),
            ));
        }
        2 => {
            chips.push(Span::styled(
                "Enter / t ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
            chips.push(Span::styled(
                "Set Primary / Title  ",
                Style::default().fg(Color::DarkGray),
            ));
        }
        3 => {
            chips.push(Span::styled(
                "l ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ));
            chips.push(Span::styled(
                "Toggle Log  ",
                Style::default().fg(Color::DarkGray),
            ));
        }
        _ => {}
    }

    chips.push(Span::styled(
        "? ",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ));
    chips.push(Span::styled("Help  ", Style::default().fg(Color::DarkGray)));
    chips.push(Span::styled(
        "q ",
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    ));
    chips.push(Span::styled("Quit", Style::default().fg(Color::DarkGray)));

    let bar = Paragraph::new(Line::from(chips));
    frame.render_widget(bar, area);
}

pub(super) fn draw_help_modal(frame: &mut Frame<'_>) {
    let area = centered_rect(68, 19, frame.area());
    frame.render_widget(Clear, area);
    let lines = vec![
        Line::from(vec![
            Span::styled(
                "  Tab / Shift+Tab / 1-4  ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Switch dashboard views"),
        ]),
        Line::from(vec![
            Span::styled(
                "  ↑ / ↓ or j / k         ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Navigate rows or scroll logs"),
        ]),
        Line::from(vec![
            Span::styled(
                "  s                      ",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Start (if offline) or restart background gateway"),
        ]),
        Line::from(vec![
            Span::styled(
                "  S (Shift+s)            ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Gracefully stop background gateway"),
        ]),
        Line::from(vec![
            Span::styled(
                "  x / Delete             ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Close selected idle session (Session Pool tab)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  Enter                  ",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Switch primary model (Models tab); t sets the title model"),
        ]),
        Line::from(vec![
            Span::styled(
                "  l                      ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle `agy acp` stderr vs `gateway.log` (Logs tab)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  v                      ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle >=300k ephemeral vision sub-session offload"),
        ]),
        Line::from(vec![
            Span::styled(
                "  p                      ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Cycle the default provider (ready ones only)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  O (Shift+o)            ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle optimization (`optimized` / `passthrough`)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  b                      ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Toggle Hybrid Loopback MCP Tool Bridge"),
        ]),
        Line::from(vec![
            Span::styled(
                "  o                      ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open Web Dashboard in browser"),
        ]),
        Line::from(vec![
            Span::styled(
                "  u                      ",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Open Auto-Update Manager (lg, agy & coding harnesses)"),
        ]),
        Line::from(vec![
            Span::styled(
                "  r                      ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Immediate telemetry refresh"),
        ]),
        Line::from(vec![
            Span::styled(
                "  q / Esc / ?            ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("Close help / Quit dashboard"),
        ]),
    ];

    let modal = Paragraph::new(lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(Color::Cyan))
            .title(Span::styled(
                " Keyboard Shortcuts ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )),
    );
    frame.render_widget(modal, area);
}

fn format_phase(phase: TaskPhase, spin: &str) -> (String, Color) {
    match phase {
        TaskPhase::InitializingSession => (format!("{spin} INIT"), Color::Yellow),
        TaskPhase::Thinking => (format!("{spin} THINKING"), Color::Yellow),
        TaskPhase::SearchingWeb => (format!("{spin} WEB SEARCH"), Color::Cyan),
        TaskPhase::FetchingWeb => (format!("{spin} WEB FETCH"), Color::Cyan),
        TaskPhase::StreamingText => (format!("{spin} STREAMING"), Color::Green),
        TaskPhase::CallingClientTool => (format!("{spin} TOOL CALL"), Color::Magenta),
        TaskPhase::Completed => ("✓ COMPLETED".to_owned(), Color::Green),
        TaskPhase::Failed => ("✗ FAILED".to_owned(), Color::Red),
        TaskPhase::Cancelled => ("· CANCELLED".to_owned(), Color::DarkGray),
    }
}

fn single_line_clean(input: &str, max_chars: usize) -> String {
    let collapsed: String = input
        .chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\t') {
                ' '
            } else {
                c
            }
        })
        .take(max_chars)
        .collect();
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        "—".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(super) fn centered_rect(max_width: u16, max_height: u16, area: Rect) -> Rect {
    let width = max_width.min(area.width);
    let height = max_height.min(area.height);
    let x = area.x.saturating_add(area.width.saturating_sub(width) / 2);
    let y = area
        .y
        .saturating_add(area.height.saturating_sub(height) / 2);
    Rect::new(x, y, width, height)
}
