use super::*;

pub(super) fn draw_cockpit(
    frame: &mut Frame<'_>,
    summary: &CockpitSummary,
    list_state: &mut ListState,
) {
    let area = centered_rect(88, 30, frame.area());
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(7),
            Constraint::Min(15),
            Constraint::Length(2),
        ])
        .split(area);

    let status_spans = if summary.healthy {
        let mode_tag = if summary.is_remote {
            "remote"
        } else if summary.managed {
            "managed"
        } else {
            "external"
        };
        let pid_str = summary
            .pid
            .map_or_else(|| "—".to_owned(), |p| p.to_string());
        let up_str = summary
            .uptime_secs
            .map_or_else(|| "—".to_owned(), format_duration_secs);
        vec![
            Span::styled(
                " ● ONLINE ",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                &summary.endpoint,
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  ({mode_tag} · pid {pid_str} · up {up_str})"),
                Style::default().fg(Color::DarkGray),
            ),
        ]
    } else {
        vec![
            Span::styled(
                " ○ OFFLINE ",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(&summary.endpoint, Style::default().fg(Color::DarkGray)),
            Span::styled(
                "  (auto-starts when launching Codex, Claude, or Web UI)",
                Style::default().fg(Color::DarkGray),
            ),
        ]
    };

    let meta_line = Line::from(vec![
        Span::styled("Model: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            &summary.default_model,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("   Sessions: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!(
                "{} active / {} warm",
                summary.active_sessions, summary.idle_sessions
            ),
            Style::default().fg(Color::Cyan),
        ),
        Span::styled("   Traffic: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!(
                "{} reqs · {} tok",
                summary.total_requests,
                format_tokens(summary.total_tokens)
            ),
            Style::default().fg(Color::Magenta),
        ),
    ]);

    let cwd_line = Line::from(vec![
        Span::styled("Workspace: ", Style::default().fg(Color::DarkGray)),
        Span::styled(&summary.cwd_display, Style::default().fg(Color::Gray)),
    ]);

    let agy_badge = if summary.agy_installed {
        let v = summary.agy_version.as_deref().unwrap_or("installed");
        Span::styled(
            format!("v{v}"),
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            "MISSING (press [i] to install)",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )
    };
    let agy_line = Line::from(vec![
        Span::styled("AGY CLI: ", Style::default().fg(Color::DarkGray)),
        agy_badge,
        Span::styled("   Proxy: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            summary.agy_proxy.as_deref().unwrap_or("none"),
            Style::default().fg(if summary.agy_proxy.is_some() {
                Color::Cyan
            } else {
                Color::Gray
            }),
        ),
        Span::styled(
            "   Idle Auto-Update: ",
            Style::default().fg(Color::DarkGray),
        ),
        Span::styled(
            format!(
                "lg:{} · agy:{} · sidebar check:{}{}",
                if summary.lg_auto_update { "on" } else { "off" },
                if summary.agy_auto_update { "on" } else { "off" },
                if summary.sidebar_update_check {
                    "on"
                } else {
                    "off"
                },
                if summary.enabled_harness_updates > 0 {
                    format!(" · +{} harness", summary.enabled_harness_updates)
                } else {
                    String::new()
                }
            ),
            Style::default().fg(if summary.lg_auto_update || summary.agy_auto_update {
                Color::Green
            } else {
                Color::DarkGray
            }),
        ),
    ]);

    let header_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Line::from(vec![
            Span::styled(
                " LIFTGATE ",
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    " v{} · Antigravity Agent Hub (`lg`) ",
                    env!("CARGO_PKG_VERSION")
                ),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));

    if let Some(&header_rect) = chunks.first() {
        let header_para = Paragraph::new(vec![
            Line::from(status_spans),
            meta_line,
            agy_line,
            cwd_line,
        ])
        .block(header_block);
        frame.render_widget(header_para, header_rect);
    }

    let items: Vec<ListItem<'_>> = COCKPIT_ITEMS
        .iter()
        .map(|item| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!(" [{}] ", item.hotkey),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<25}", item.label),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(item.desc, Style::default().fg(Color::DarkGray)),
            ]))
        })
        .collect();

    let menu = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::DarkGray))
                .title(Span::styled(
                    " Quick Actions ",
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
        )
        .highlight_style(
            Style::default()
                .bg(Color::Rgb(24, 52, 74))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol(" ❯ ");

    if let Some(&menu_rect) = chunks.get(1) {
        frame.render_stateful_widget(menu, menu_rect, list_state);
    }

    if let Some(&footer_rect) = chunks.get(2) {
        let footer = Paragraph::new(Line::from(vec![
            Span::styled(
                " ↑/↓ ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Move   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                "Enter ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Run   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                "c/a/t/m/u/s/g/d/x ",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Instant Hotkey   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                "q / Esc ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Exit", Style::default().fg(Color::DarkGray)),
        ]))
        .alignment(Alignment::Center);
        frame.render_widget(footer, footer_rect);
    }
}

/// Interactive live-filtered model picker (`lg models --pick` / `lg m -i`).
pub async fn run_model_picker(
    models: &[DiscoveredModel],
    current_default: &str,
    fast_model: &str,
) -> Result<Option<String>, CliError> {
    if models.is_empty() {
        return Ok(None);
    }
    let mut session = TerminalSession::enter("interactive model picker")?;
    let mut query = String::new();
    let mut selected = models
        .iter()
        .position(|m| m.id == current_default)
        .unwrap_or(0);
    let mut table_state = TableState::default();

    let chosen = loop {
        let filtered: Vec<&DiscoveredModel> = models
            .iter()
            .filter(|m| {
                if query.trim().is_empty() {
                    return true;
                }
                let q = query.trim().to_ascii_lowercase();
                m.id.to_ascii_lowercase().contains(&q)
                    || m.display_name.to_ascii_lowercase().contains(&q)
            })
            .collect();

        if filtered.is_empty() {
            selected = 0;
            table_state.select(None);
        } else {
            selected = selected.min(filtered.len().saturating_sub(1));
            table_state.select(Some(selected));
        }

        session
            .terminal
            .draw(|frame| {
                draw_model_picker(
                    frame,
                    &query,
                    &filtered,
                    current_default,
                    fast_model,
                    &mut table_state,
                );
            })
            .map_err(|source| CliError::TuiIo { source })?;

        let mut stop_loop: Option<Option<String>> = None;
        while event::poll(Duration::ZERO).map_err(|source| CliError::TuiIo { source })? {
            let Event::Key(key) = event::read().map_err(|source| CliError::TuiIo { source })?
            else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if key.modifiers.contains(KeyModifiers::CONTROL) {
                match key.code {
                    KeyCode::Char('c') => {
                        stop_loop = Some(None);
                        break;
                    }
                    KeyCode::Char('u') => {
                        query.clear();
                        selected = 0;
                    }
                    KeyCode::Char('n') if !filtered.is_empty() => {
                        selected = (selected + 1) % filtered.len();
                    }
                    KeyCode::Char('p') if !filtered.is_empty() => {
                        selected = if selected == 0 {
                            filtered.len().saturating_sub(1)
                        } else {
                            selected.saturating_sub(1)
                        };
                    }
                    _ => {}
                }
                continue;
            }
            match key.code {
                KeyCode::Esc => {
                    stop_loop = Some(None);
                    break;
                }
                KeyCode::Up if !filtered.is_empty() => {
                    selected = if selected == 0 {
                        filtered.len().saturating_sub(1)
                    } else {
                        selected.saturating_sub(1)
                    };
                }
                KeyCode::Down if !filtered.is_empty() => {
                    selected = (selected + 1) % filtered.len();
                }
                KeyCode::Backspace => {
                    query.pop();
                    selected = 0;
                }
                KeyCode::Enter => {
                    if let Some(m) = filtered.get(selected) {
                        stop_loop = Some(Some(m.id.clone()));
                        break;
                    }
                }
                KeyCode::Char(c) => {
                    query.push(c);
                    selected = 0;
                }
                _ => {}
            }
        }

        if let Some(res) = stop_loop {
            break res;
        }
        tokio::time::sleep(Duration::from_millis(35)).await;
    };

    drop(session);
    Ok(chosen)
}

fn draw_model_picker(
    frame: &mut Frame<'_>,
    query: &str,
    filtered: &[&DiscoveredModel],
    current_default: &str,
    fast_model: &str,
    table_state: &mut TableState,
) {
    let area = centered_rect(92, 24, frame.area());
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(2),
        ])
        .split(area);

    if let Some(&search_rect) = chunks.first() {
        let search = Paragraph::new(Line::from(vec![
            Span::styled(
                " 🔍 Filter: ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                query,
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("█", Style::default().fg(Color::Cyan)),
            Span::styled(
                format!("   ({} matched)", filtered.len()),
                Style::default().fg(Color::DarkGray),
            ),
        ]))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(Color::Cyan))
                .title(Span::styled(
                    " Select Default Antigravity Model ",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
        );
        frame.render_widget(search, search_rect);
    }

    let rows: Vec<Row<'_>> = filtered
        .iter()
        .map(|m| {
            let ctx_k = format!("{}k", m.context_limits().0 / 1_000);
            let role = match (m.id == current_default, m.id == fast_model) {
                (true, true) => "★ default · ⚡ fast",
                (true, false) => "★ default",
                (false, true) => "⚡ fast",
                (false, false) => "",
            };
            let role_color = if m.id == current_default {
                Color::Green
            } else {
                Color::Yellow
            };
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
                Cell::from(ctx_k).style(Style::default().fg(Color::Gray)),
                Cell::from(role)
                    .style(Style::default().fg(role_color).add_modifier(Modifier::BOLD)),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Percentage(36),
            Constraint::Percentage(34),
            Constraint::Length(9),
            Constraint::Percentage(22),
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
            .border_style(Style::default().fg(Color::DarkGray)),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Rgb(24, 52, 74))
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol(" ❯ ");

    if let Some(&table_rect) = chunks.get(1) {
        frame.render_stateful_widget(table, table_rect, table_state);
    }

    if let Some(&footer_rect) = chunks.get(2) {
        let footer = Paragraph::new(Line::from(vec![
            Span::styled(
                " Type ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Filter   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                "↑/↓ ",
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Select   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                "Enter ",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Apply Default Model   ",
                Style::default().fg(Color::DarkGray),
            ),
            Span::styled(
                "Esc ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Cancel", Style::default().fg(Color::DarkGray)),
        ]))
        .alignment(Alignment::Center);
        frame.render_widget(footer, footer_rect);
    }
}
