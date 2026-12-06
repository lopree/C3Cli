use super::*;

/// Left column: Top = Global config (`规则` / `技能` / `About Me`), Middle = Workspace-grouped session tree (`会话(N)`), Bottom = `TODO │ 汇率 │ 定时任务`.
pub(super) fn render_left_column(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    bottom_h: u16,
    paper: &mut PaperRenderContext,
) {
    if area.height < 18 {
        render_sidebar(frame, app, area, paper);
        return;
    }

    if area.height < 24 {
        let left_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(8),           // Top: 会话(N) tree
                Constraint::Length(bottom_h), // Bottom: TODO / 汇率 / 定时任务 Tabs
            ])
            .split(area);

        render_sidebar(frame, app, left_rows[0], paper);
        render_left_bottom_panel(frame, app, left_rows[1], paper);
        return;
    }

    let top_h = 6u16.min(area.height.saturating_sub(bottom_h.saturating_add(6)));
    let left_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(top_h), // Top: 全局配置 (规则 / 技能 / MCP / About Me)
            Constraint::Min(6),        // Middle: 会话(N) tree
            Constraint::Length(bottom_h), // Bottom: TODO / 汇率 / 定时任务 Tabs
        ])
        .split(area);

    render_top_config_panel(frame, app, left_rows[0]);
    render_sidebar(frame, app, left_rows[1], paper);
    render_left_bottom_panel(frame, app, left_rows[2], paper);
}

fn render_top_config_panel(frame: &mut Frame, app: &mut App, area: Rect) {
    let outer = rounded_panel(app, "全局配置".to_string(), app.theme.bg_panel);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let w = inner.width as usize;
    let skills_count = if !app.categorized_skills.is_empty() {
        app.categorized_skills.len()
    } else {
        app.installed_skills.len()
    };
    let skills_hint = format!("{skills_count} 项");
    let rows: [(&str, &str, Color); 4] = [
        ("规则", "GEMINI.md", app.theme.accent_amber),
        ("技能", skills_hint.as_str(), app.theme.accent_green),
        ("MCP", "服务管理", app.theme.accent_soft),
        ("About Me", "HUMAN.md", app.theme.accent_brand),
    ];

    let mut lines: Vec<Line<'static>> = Vec::with_capacity(4);
    for (idx, (label, hint, dot_color)) in rows.iter().enumerate() {
        if idx >= inner.height as usize {
            break;
        }
        let left_str = format!("· {label}");
        let left_w = left_str.width();
        let hint_w = hint.width();
        let line = if w > left_w + hint_w + 1 {
            let gap = w - left_w - hint_w;
            Line::from(vec![
                Span::styled("· ", Style::default().fg(*dot_color)),
                Span::styled(
                    (*label).to_string(),
                    Style::default().fg(app.theme.fg_primary),
                ),
                Span::raw(" ".repeat(gap)),
                Span::styled((*hint).to_string(), Style::default().fg(app.theme.fg_muted)),
            ])
        } else {
            clip_line_to_width(
                &Line::from(vec![
                    Span::styled("· ", Style::default().fg(*dot_color)),
                    Span::styled(
                        (*label).to_string(),
                        Style::default().fg(app.theme.fg_primary),
                    ),
                ]),
                w,
            )
        };
        lines.push(line);

        let hit_rect = Rect {
            x: inner.x,
            y: inner.y + idx as u16,
            width: inner.width,
            height: 1,
        };
        match idx {
            0 => app.hits.top_config_rules_row = Some(hit_rect),
            1 => app.hits.top_config_skills_row = Some(hit_rect),
            2 => app.hits.top_config_mcp_row = Some(hit_rect),
            3 => app.hits.top_config_about_me_row = Some(hit_rect),
            _ => {}
        }
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_schedules_tab_body(frame: &mut Frame, app: &App, inner: Rect) {
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let w = inner.width as usize;
    let lines = vec![
        Line::from(Span::styled(
            truncate_str("· 暂无定时任务", w),
            Style::default().fg(app.theme.fg_secondary),
        )),
        Line::from(Span::styled(
            truncate_str("  输入 /schedule 创建定时任务", w),
            Style::default().fg(app.theme.fg_muted),
        )),
    ];
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Renders live `¥100` / inverted-100 FX rates inside the left-bottom `汇率` tab
/// (strictly keeping all interior rows free of Chinese characters).
fn render_fx_tab_body(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    inner: Rect,
    paper: &mut PaperRenderContext,
) {
    if inner.width == 0 || inner.height == 0 {
        app.fx_max_scroll = 0;
        app.fx_scroll = 0;
        return;
    }

    let visible_h = inner.height as usize;
    let build_fx_lines = |w: usize| -> Vec<Line<'static>> {
        let invert_lbl = "[⇄ ]";
        let invert_w = invert_lbl.width();
        let refresh_lbl = if app.fx_refresh_in_flight {
            "[…]"
        } else {
            "[↻]"
        };
        let refresh_w = refresh_lbl.width();
        let header_base = if app.fx_inverted { "100=¥" } else { "¥100" };
        let left_hdr_w = header_base.width();
        let show_both_btns = w > left_hdr_w + invert_w + 1 + refresh_w;
        let show_refresh_only = !show_both_btns && w > left_hdr_w + refresh_w;

        let left_hdr_style = Style::default()
            .fg(app.theme.accent_amber)
            .add_modifier(Modifier::BOLD);
        let invert_style = if app.fx_inverted {
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(app.theme.fg_secondary)
        };
        let refresh_style = if app.fx_refresh_in_flight {
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(app.theme.fg_secondary)
        };

        let header_line = if show_both_btns {
            let gap = w - left_hdr_w - invert_w - 1 - refresh_w;
            Line::from(vec![
                Span::styled(header_base, left_hdr_style),
                Span::raw(" ".repeat(gap)),
                Span::styled(invert_lbl, invert_style),
                Span::raw(" "),
                Span::styled(refresh_lbl, refresh_style),
            ])
        } else if show_refresh_only {
            let gap = w - left_hdr_w - refresh_w;
            Line::from(vec![
                Span::styled(header_base, left_hdr_style),
                Span::raw(" ".repeat(gap)),
                Span::styled(refresh_lbl, refresh_style),
            ])
        } else {
            clip_line_to_width(&Line::from(Span::styled(header_base, left_hdr_style)), w)
        };

        let entries = [
            ("US $", app.fx_rates.usd),
            ("JP ¥", app.fx_rates.jpy),
            ("AU $", app.fx_rates.aud),
            ("TR ₺", app.fx_rates.try_rate),
            ("AR $", app.fx_rates.ars),
        ];

        let mut lines = Vec::with_capacity(entries.len() + 1);
        lines.push(header_line);
        for (tag, rate) in entries {
            let val_str = if app.fx_inverted {
                format_foreign_100_to_cny(rate)
            } else {
                format_cny_100_amount(rate)
            };
            let max_tag_w = w.saturating_sub(val_str.width() + 1).max(2);
            let label = truncate_str(tag, max_tag_w);
            let gap = w.saturating_sub(label.width() + val_str.width()).max(1);
            lines.push(clip_line_to_width(
                &Line::from(vec![
                    Span::styled(label, Style::default().fg(app.theme.fg_secondary)),
                    Span::raw(" ".repeat(gap)),
                    Span::styled(
                        val_str,
                        Style::default()
                            .fg(app.theme.fg_primary)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                w,
            ));
        }
        lines
    };

    let mut lines = build_fx_lines(inner.width as usize);
    let has_scrollbar = lines.len() > visible_h && visible_h > 0 && area.width >= 10;
    let content_w = if has_scrollbar {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    if has_scrollbar {
        lines = build_fx_lines(content_w as usize);
    }

    let max_s = lines.len().saturating_sub(visible_h) as u16;
    app.fx_max_scroll = max_s;
    app.fx_scroll = app.fx_scroll.min(max_s);
    apply_aged_paper_scroll_pane(frame, area, paper, app.fx_scroll as usize);

    let start = app.fx_scroll as usize;
    let end = (start + visible_h).min(lines.len());
    let content_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: content_w,
        height: inner.height,
    };

    let w = content_w as usize;
    let invert_w = "[⇄ ]".width();
    let refresh_w = if app.fx_refresh_in_flight {
        "[…]"
    } else {
        "[↻]"
    }
    .width();
    let left_hdr_w = if app.fx_inverted { "100=¥" } else { "¥100" }.width();
    let show_both_btns = w > left_hdr_w + invert_w + 1 + refresh_w;
    let show_refresh_only = !show_both_btns && w > left_hdr_w + refresh_w;
    if start == 0 && (show_both_btns || show_refresh_only) {
        let rw = refresh_w as u16;
        let refresh_x = content_rect.right().saturating_sub(rw);
        app.hits.fx_refresh_btn = Some(Rect {
            x: refresh_x,
            y: content_rect.y,
            width: rw,
            height: 1,
        });
        if show_both_btns {
            let iw = invert_w as u16;
            app.hits.fx_invert_btn = Some(Rect {
                x: refresh_x.saturating_sub(1 + iw),
                y: content_rect.y,
                width: iw,
                height: 1,
            });
        }
    }

    frame.render_widget(Paragraph::new(lines[start..end].to_vec()), content_rect);

    if has_scrollbar {
        let sb_area = render_panel_scrollbar(
            frame,
            app,
            area,
            inner,
            max_s as usize,
            app.fx_scroll as usize,
        );
        app.hits.todo_scrollbar = Some(sb_area);
    }
}

/// Left column middle: Workspace-grouped collapsible session tree (`会话(N)`).
fn render_sidebar(frame: &mut Frame, app: &mut App, area: Rect, paper: &mut PaperRenderContext) {
    let title = format!("会话({})", app.sessions.len());
    let outer = rounded_panel(app, title, app.theme.bg_panel);

    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    // Top-right clickable icon pills on sidebar top border: `[🔍]` `[+]` `[󰈲]` `[󰈶]`
    if area.width >= 30 {
        let fold_lbl = "[\u{F0236}]";
        let filter_lbl = "[\u{F0232}]";
        let add_lbl = "[+]";
        let search_lbl = "[🔍]";
        let fold_w = fold_lbl.width() as u16;
        let filter_w = filter_lbl.width() as u16;
        let add_w = add_lbl.width() as u16;
        let search_w = search_lbl.width() as u16;
        let total_btns_w = search_w + 1 + add_w + 1 + filter_w + 1 + fold_w;
        let right_edge = area.right().saturating_sub(2);
        if right_edge >= area.x + 11 + total_btns_w {
            let fold_x = right_edge - fold_w;
            let filter_x = fold_x.saturating_sub(1 + filter_w);
            let add_x = filter_x.saturating_sub(1 + add_w);
            let search_x = add_x.saturating_sub(1 + search_w);
            let search_rect = Rect {
                x: search_x,
                y: area.y,
                width: search_w,
                height: 1,
            };
            let add_rect = Rect {
                x: add_x,
                y: area.y,
                width: add_w,
                height: 1,
            };
            let filter_rect = Rect {
                x: filter_x,
                y: area.y,
                width: filter_w,
                height: 1,
            };
            let fold_rect = Rect {
                x: fold_x,
                y: area.y,
                width: fold_w,
                height: 1,
            };
            let search_st =
                if app.sidebar_search_active || !app.sidebar_search_query.text.is_empty() {
                    Style::default()
                        .fg(app.theme.bg_base)
                        .bg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD)
                } else if paper.textured {
                    Style::default().fg(app.theme.fg_secondary)
                } else {
                    Style::default()
                        .fg(app.theme.fg_secondary)
                        .bg(app.theme.bg_panel)
                };
            let mut add_st = Style::default()
                .fg(app.theme.accent_green)
                .add_modifier(Modifier::BOLD);
            let filter_active = app.sidebar_filter != SidebarSessionFilter::All
                || matches!(
                    app.modal,
                    ModalState::PopupMenu(PopupMenuState {
                        kind: PopupMenuKind::SidebarFilter,
                        ..
                    })
                );
            let filter_st = if filter_active {
                Style::default()
                    .fg(app.theme.bg_base)
                    .bg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD)
            } else if paper.textured {
                Style::default().fg(app.theme.fg_secondary)
            } else {
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel)
            };
            let mut fold_st = if app.sidebar_filter == SidebarSessionFilter::All {
                Style::default()
                    .fg(app.theme.accent_amber)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(app.theme.fg_muted)
            };
            if !paper.textured {
                add_st = add_st.bg(app.theme.bg_panel);
                fold_st = fold_st.bg(app.theme.bg_panel);
            }
            frame.render_widget(
                Paragraph::new(Span::styled(search_lbl, search_st)),
                search_rect,
            );
            frame.render_widget(Paragraph::new(Span::styled(add_lbl, add_st)), add_rect);
            frame.render_widget(
                Paragraph::new(Span::styled(filter_lbl, filter_st)),
                filter_rect,
            );
            frame.render_widget(Paragraph::new(Span::styled(fold_lbl, fold_st)), fold_rect);
            app.hits.sidebar_search_btn = Some(search_rect);
            app.hits.add_workspace_btn = Some(add_rect);
            app.hits.sidebar_filter_btn = Some(filter_rect);
            app.hits.toggle_all_workspaces_btn = Some(fold_rect);
        }
    }

    let show_search_row = app.sidebar_search_active || !app.sidebar_search_query.text.is_empty();
    let after_search_area = if show_search_row && inner.height >= 2 {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Min(1)])
            .split(inner);
        let search_row = split[0];
        let mut s_spans = vec![Span::styled(
            "过滤: ",
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        )];
        let q_max = (search_row.width as usize).saturating_sub(8);
        let q_display = truncate_str(&app.sidebar_search_query.text, q_max);
        let q_disp_w = q_display.width();
        s_spans.push(Span::styled(
            q_display,
            Style::default().fg(app.theme.fg_primary),
        ));
        if app.sidebar_search_active && app.cursor_blink_visible() {
            s_spans.push(Span::styled(
                "▁",
                Style::default()
                    .fg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(s_spans)).style(Style::default().bg(app.theme.bg_surface)),
            search_row,
        );
        let prefix_w = "过滤: ".width();
        if app.sidebar_search_active
            && matches!(app.modal, ModalState::None)
            && search_row.width > prefix_w as u16
            && search_row.height >= 1
        {
            let cx = search_row
                .x
                .saturating_add(
                    (prefix_w
                        + app
                            .sidebar_search_query
                            .cursor_display_width()
                            .min(q_disp_w)) as u16,
                )
                .min(search_row.right().saturating_sub(1));
            frame.set_cursor_position((cx, search_row.y));
            paper.cursor_pos = Some((cx, search_row.y));
        }
        split[1]
    } else {
        inner
    };

    let show_filter_row = app.sidebar_filter != SidebarSessionFilter::All;
    let list_area = if show_filter_row && after_search_area.height >= 2 {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(1), Constraint::Min(1)])
            .split(after_search_area);
        let filter_row = split[0];
        let clear_lbl = "[×]";
        let clear_w = clear_lbl.width();
        let row_w = filter_row.width as usize;
        let count = app.sidebar_tree_rows.len();
        let prefix_lbl = "筛选: ";
        let mode_lbl = format!("{} ({count})", app.sidebar_filter.label());
        let max_mode_w = row_w.saturating_sub(prefix_lbl.width() + clear_w + 1);
        let mode_shown = truncate_str(&mode_lbl, max_mode_w);
        let gap = row_w
            .saturating_sub(prefix_lbl.width() + mode_shown.width() + clear_w)
            .max(1);
        let f_spans = vec![
            Span::styled(
                prefix_lbl,
                Style::default()
                    .fg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                mode_shown,
                Style::default()
                    .fg(app.theme.fg_primary)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" ".repeat(gap)),
            Span::styled(
                clear_lbl,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        frame.render_widget(
            Paragraph::new(Line::from(f_spans)).style(Style::default().bg(app.theme.bg_surface)),
            filter_row,
        );
        if filter_row.width >= clear_w as u16 {
            app.hits.sidebar_filter_clear_btn = Some(Rect {
                x: filter_row.right().saturating_sub(clear_w as u16),
                y: filter_row.y,
                width: clear_w as u16,
                height: 1,
            });
        }
        split[1]
    } else {
        after_search_area
    };

    let searching = !app.sidebar_search_query.text.trim().is_empty();
    let archive_expanded =
        !app.archive_collapsed || (searching && !app.archive_tree_rows.is_empty());
    let archive_count = app.archived_tree_indices.len();
    let archive_row_count = app.archive_tree_rows.len();
    let archive_contains_active = app
        .active_session()
        .is_some_and(|s| app.is_session_archived(&s.id));

    let (active_tree_area, archive_dock_area) = if list_area.height >= 2 {
        let has_divider = list_area.height >= 4;
        let archive_body_h: u16 = if !archive_expanded {
            0
        } else if archive_row_count == 0 {
            1
        } else {
            let max_body = ((list_area
                .height
                .saturating_sub(if has_divider { 3 } else { 2 }))
                / 2)
            .max(2);
            (archive_row_count as u16).min(max_body)
        };
        let archive_total_h = ((if has_divider { 1 } else { 0 }) + 1 + archive_body_h)
            .min(list_area.height.saturating_sub(1));
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(archive_total_h)])
            .split(list_area);
        (split[0], Some(split[1]))
    } else {
        (list_area, None)
    };

    // Cover the full interior width between left/right borders so clicking anywhere on a row works
    app.hits.sidebar_inner = Some(Rect {
        x: area.x.saturating_add(1),
        y: active_tree_area.y,
        width: area.width.saturating_sub(2),
        height: active_tree_area.height,
    });

    if app.sidebar_tree_rows.is_empty()
        && !searching
        && matches!(
            app.sidebar_filter,
            SidebarSessionFilter::Working | SidebarSessionFilter::Resident
        )
    {
        app.sidebar_scroll_offset = 0;
        let mid_y = active_tree_area.y + active_tree_area.height.saturating_sub(2) / 2;
        let empty_msg = match app.sidebar_filter {
            SidebarSessionFilter::Resident => "暂无常驻内存的会话",
            _ => "暂无正在工作的会话",
        };
        let msg_w = empty_msg.width() as u16;
        let msg_x = active_tree_area.x + active_tree_area.width.saturating_sub(msg_w) / 2;
        let msg_rect = Rect {
            x: msg_x,
            y: mid_y,
            width: msg_w.min(active_tree_area.width),
            height: 1,
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                empty_msg,
                Style::default().fg(app.theme.fg_muted),
            ))),
            msg_rect,
        );
        if active_tree_area.height >= 2 && mid_y + 1 < active_tree_area.bottom() {
            let btn_lbl = "[显示全部]";
            let btn_w = btn_lbl.width() as u16;
            let btn_x = active_tree_area.x + active_tree_area.width.saturating_sub(btn_w) / 2;
            let btn_rect = Rect {
                x: btn_x,
                y: mid_y + 1,
                width: btn_w.min(active_tree_area.width),
                height: 1,
            };
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    btn_lbl,
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD),
                ))),
                btn_rect,
            );
            app.hits.sidebar_filter_show_all_btn = Some(btn_rect);
        }
    } else if app.sidebar_tree_rows.is_empty() && searching {
        app.sidebar_scroll_offset = 0;
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  无匹配会话",
                Style::default().fg(app.theme.fg_muted),
            ))),
            active_tree_area,
        );
    } else if app.sidebar_tree_rows.is_empty() && !app.sessions.is_empty() && !searching {
        app.sidebar_scroll_offset = 0;
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  所有会话已归档",
                Style::default().fg(app.theme.fg_muted),
            ))),
            active_tree_area,
        );
    } else {
        let row_w = active_tree_area.width as usize;
        let items: Vec<ListItem> = app
            .sidebar_tree_rows
            .iter()
            .map(|row| match row {
                SidebarTreeRow::WorkspaceHeader {
                    label,
                    count,
                    collapsed,
                    contains_active,
                    ..
                } => {
                    let arrow = if *collapsed { "▸ " } else { "▾ " };
                    let mut spans = vec![
                        Span::styled(
                            arrow,
                            Style::default()
                                .fg(app.theme.accent_brand)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            label.clone(),
                            Style::default()
                                .fg(app.theme.accent_amber)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!(" ({count})"),
                            Style::default().fg(app.theme.fg_muted),
                        ),
                    ];
                    if *collapsed && *contains_active {
                        spans.push(Span::styled(
                            " ●",
                            Style::default()
                                .fg(app.theme.accent_brand)
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    let item = ListItem::new(Line::from(spans));
                    if *collapsed && *contains_active {
                        item.style(Style::default().bg(app.theme.bg_highlight))
                    } else {
                        item
                    }
                }
                SidebarTreeRow::SessionLeaf {
                    session_idx,
                    is_last_in_group,
                } => {
                    let item = ListItem::new(build_sidebar_session_leaf_line(
                        app,
                        *session_idx,
                        *is_last_in_group,
                    ));
                    if *session_idx == app.selected_session {
                        item.style(Style::default().bg(app.theme.bg_highlight))
                    } else {
                        item
                    }
                }
                SidebarTreeRow::FlatSession {
                    session_idx,
                    workspace_badge,
                } => {
                    let item = ListItem::new(build_sidebar_flat_session_line(
                        app,
                        *session_idx,
                        workspace_badge,
                        row_w,
                    ));
                    if *session_idx == app.selected_session {
                        item.style(Style::default().bg(app.theme.bg_highlight))
                    } else {
                        item
                    }
                }
            })
            .collect();

        let tree_list =
            List::new(items).highlight_style(Style::default().bg(app.theme.bg_highlight));
        frame.render_stateful_widget(tree_list, active_tree_area, &mut app.session_list_state);
        app.sidebar_scroll_offset = app.session_list_state.offset();
    }

    if let Some(dock) = archive_dock_area {
        let show_divider = dock.height >= 2 && list_area.height >= 4;
        if show_divider {
            let div_rect = Rect {
                x: dock.x,
                y: dock.y,
                width: dock.width,
                height: 1,
            };
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "─".repeat(dock.width as usize),
                    Style::default().fg(app.theme.border_dim),
                ))),
                div_rect,
            );
        }

        let header_y = dock.y + u16::from(show_divider);
        let add_lbl = "[+]";
        let add_w = add_lbl.width() as u16;
        let header_rect = Rect {
            x: dock.x,
            y: header_y,
            width: dock
                .width
                .saturating_sub(if dock.width >= 14 { add_w + 1 } else { 0 }),
            height: 1,
        };
        app.hits.sidebar_archive_header = Some(Rect {
            x: area.x.saturating_add(1),
            y: header_y,
            width: area.width.saturating_sub(2),
            height: 1,
        });
        let arrow = if archive_expanded { "▾ " } else { "▸ " };
        let mut hdr_spans = vec![
            Span::styled(
                arrow,
                Style::default()
                    .fg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "归档",
                Style::default()
                    .fg(app.theme.accent_soft)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" ({archive_count})"),
                Style::default().fg(app.theme.fg_muted),
            ),
        ];
        if !archive_expanded && archive_contains_active {
            hdr_spans.push(Span::styled(
                " ●",
                Style::default()
                    .fg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ));
        }
        frame.render_widget(Paragraph::new(Line::from(hdr_spans)), header_rect);

        if dock.width >= 14 {
            let add_rect = Rect {
                x: dock.right().saturating_sub(add_w),
                y: header_y,
                width: add_w,
                height: 1,
            };
            let mut add_st = Style::default()
                .fg(app.theme.accent_green)
                .add_modifier(Modifier::BOLD);
            if !paper.textured {
                add_st = add_st.bg(app.theme.bg_panel);
            }
            frame.render_widget(Paragraph::new(Span::styled(add_lbl, add_st)), add_rect);
            app.hits.sidebar_archive_add_folder_btn = Some(add_rect);
        }

        let body_y = header_y.saturating_add(1);
        let actual_body_h = dock.bottom().saturating_sub(body_y);
        if archive_expanded && actual_body_h > 0 {
            app.hits.sidebar_archive_list = Some(Rect {
                x: area.x.saturating_add(1),
                y: body_y,
                width: area.width.saturating_sub(2),
                height: actual_body_h,
            });
            if app.archive_tree_rows.is_empty() {
                let empty_rect = Rect {
                    x: dock.x,
                    y: body_y,
                    width: dock.width,
                    height: 1,
                };
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        "  暂无归档会话",
                        Style::default().fg(app.theme.fg_muted),
                    ))),
                    empty_rect,
                );
            } else {
                let max_scroll = archive_row_count.saturating_sub(actual_body_h as usize);
                app.archive_scroll_offset = app.archive_scroll_offset.min(max_scroll);
                let start = app.archive_scroll_offset;
                let end = (start + actual_body_h as usize).min(archive_row_count);
                for (row_offset, row_item) in app.archive_tree_rows[start..end].iter().enumerate() {
                    let row_rect = Rect {
                        x: dock.x,
                        y: body_y + row_offset as u16,
                        width: dock.width,
                        height: 1,
                    };
                    match row_item {
                        ArchiveTreeRow::FolderHeader {
                            folder_name,
                            count,
                            collapsed,
                            contains_active,
                        } => {
                            let f_arrow = if *collapsed { "▸ " } else { "▾ " };
                            let mut f_spans = vec![
                                Span::raw("  "),
                                Span::styled(
                                    f_arrow,
                                    Style::default()
                                        .fg(app.theme.accent_brand)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    folder_name.clone(),
                                    Style::default()
                                        .fg(app.theme.accent_amber)
                                        .add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!(" ({count})"),
                                    Style::default().fg(app.theme.fg_muted),
                                ),
                            ];
                            if *collapsed && *contains_active {
                                f_spans.push(Span::styled(
                                    " ●",
                                    Style::default()
                                        .fg(app.theme.accent_brand)
                                        .add_modifier(Modifier::BOLD),
                                ));
                            }
                            frame.render_widget(Paragraph::new(Line::from(f_spans)), row_rect);
                        }
                        ArchiveTreeRow::SessionLeaf {
                            session_idx,
                            folder_name,
                            is_last_in_group,
                        } => {
                            let line = build_sidebar_session_leaf_line_nested(
                                app,
                                *session_idx,
                                *is_last_in_group,
                                folder_name.is_some(),
                            );
                            let mut p = Paragraph::new(line);
                            if *session_idx == app.selected_session {
                                p = p.style(Style::default().bg(app.theme.bg_highlight));
                            }
                            frame.render_widget(p, row_rect);
                        }
                    }
                }
            }
        }
    }
}

fn build_sidebar_session_leaf_line(
    app: &App,
    session_idx: usize,
    is_last_in_group: bool,
) -> Line<'static> {
    build_sidebar_session_leaf_line_nested(app, session_idx, is_last_in_group, false)
}

fn build_sidebar_session_leaf_line_nested(
    app: &App,
    session_idx: usize,
    is_last_in_group: bool,
    nested: bool,
) -> Line<'static> {
    let connector = match (nested, is_last_in_group) {
        (true, true) => "    └─ ",
        (true, false) => "    ├─ ",
        (false, true) => "  └─ ",
        (false, false) => "  ├─ ",
    };
    let is_active = session_idx == app.selected_session;
    let session_opt = app.sessions.get(session_idx);
    let is_pinned = session_opt.is_some_and(|s| app.is_session_pinned(&s.id));
    let is_running = session_opt.is_some_and(|s| app.is_session_running_turn(&s.id));
    let has_question = session_opt.is_some_and(|s| app.has_pending_question_for_session(&s.id));
    let in_pool = session_opt.is_some_and(|s| app.is_session_in_memory_pool(&s.id));
    let clean_title: String = session_opt
        .map(|s| app.display_session_title(s))
        .unwrap_or_default();

    let mut spans = vec![Span::styled(
        connector,
        Style::default().fg(app.theme.border_dim),
    )];
    if is_active {
        spans.push(Span::styled(
            "▸ ",
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::raw("  "));
    }
    if is_pinned {
        spans.push(Span::styled(
            "📌 ",
            Style::default().fg(app.theme.accent_amber),
        ));
    }
    if is_running {
        let spin = SIDEBAR_SPINNER[app.global_spinner_frame() % SIDEBAR_SPINNER.len()];
        spans.push(Span::styled(
            format!("{spin} "),
            Style::default()
                .fg(app.theme.accent_green)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if has_question {
        spans.push(Span::styled(
            "[?] ",
            Style::default()
                .fg(app.theme.accent_amber)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if !is_running && !has_question && in_pool {
        spans.push(Span::styled(
            "\u{F035B} ",
            Style::default().fg(app.theme.accent_soft),
        ));
    }
    let title_style = if is_active {
        Style::default()
            .fg(app.theme.accent_brand)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(app.theme.fg_primary)
    };
    spans.push(Span::styled(clean_title, title_style));
    Line::from(spans)
}

fn build_sidebar_flat_session_line(
    app: &App,
    session_idx: usize,
    workspace_badge: &str,
    row_width: usize,
) -> Line<'static> {
    let is_active = session_idx == app.selected_session;
    let session_opt = app.sessions.get(session_idx);
    let is_pinned = session_opt.is_some_and(|s| app.is_session_pinned(&s.id));
    let is_running = session_opt.is_some_and(|s| app.is_session_running_turn(&s.id));
    let has_question = session_opt.is_some_and(|s| app.has_pending_question_for_session(&s.id));
    let in_pool = session_opt.is_some_and(|s| app.is_session_in_memory_pool(&s.id));
    let clean_title: String = session_opt
        .map(|s| app.display_session_title(s))
        .unwrap_or_default();

    let mut spans: Vec<Span<'static>> = Vec::with_capacity(8);
    if is_active {
        spans.push(Span::styled(
            "▸ ",
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::raw("  "));
    }
    if is_pinned {
        spans.push(Span::styled(
            "📌 ",
            Style::default().fg(app.theme.accent_amber),
        ));
    }
    if is_running {
        let spin = SIDEBAR_SPINNER[app.global_spinner_frame() % SIDEBAR_SPINNER.len()];
        spans.push(Span::styled(
            format!("{spin} "),
            Style::default()
                .fg(app.theme.accent_green)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if has_question {
        spans.push(Span::styled(
            "[?] ",
            Style::default()
                .fg(app.theme.accent_amber)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if !is_running && !has_question && in_pool {
        spans.push(Span::styled(
            "\u{F035B} ",
            Style::default().fg(app.theme.accent_soft),
        ));
    }

    let prefix_w: usize = spans.iter().map(|s| s.content.width()).sum();
    let badge_cap = 11.min(row_width.saturating_sub(prefix_w + 8));
    let badge_shown = if badge_cap >= 2 && !workspace_badge.is_empty() {
        truncate_str(workspace_badge, badge_cap)
    } else {
        String::new()
    };
    let badge_w = badge_shown.width();

    let title_style = if is_active {
        Style::default()
            .fg(app.theme.accent_brand)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(app.theme.fg_primary)
    };

    if badge_w > 0 {
        let max_title_w = row_width.saturating_sub(prefix_w + 1 + badge_w);
        let title_shown = truncate_str(&clean_title, max_title_w);
        let title_w = title_shown.width();
        let gap = row_width
            .saturating_sub(prefix_w + title_w + badge_w)
            .max(1);
        spans.push(Span::styled(title_shown, title_style));
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(
            badge_shown,
            Style::default().fg(app.theme.fg_muted),
        ));
    } else {
        let title_shown = truncate_str(&clean_title, row_width.saturating_sub(prefix_w));
        spans.push(Span::styled(title_shown, title_style));
    }
    Line::from(spans)
}

/// Left-bottom panel with browser-style `Tabs` (`TODO` / `汇率`), clicked via mouse
/// without hijacking keyboard `Tab` navigation.
fn render_left_bottom_panel(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    app.hits.todo_panel_rect = Some(area);
    let outer = base_rounded_block(app, app.theme.bg_panel);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let tabs_hits = render_border_tabs(
        frame,
        area,
        &[" TODO ", " 汇率 ", " 定时任务 "],
        app.left_bottom_tab.index(),
        app,
        paper.textured,
    );
    app.hits.left_bottom_todo_tab = tabs_hits.first().copied();
    app.hits.left_bottom_fx_tab = tabs_hits.get(1).copied();
    app.hits.left_bottom_schedules_tab = tabs_hits.get(2).copied();

    match app.left_bottom_tab {
        LeftBottomTab::Todo => render_todo_tab_body(frame, app, area, inner, paper),
        LeftBottomTab::FxRates => render_fx_tab_body(frame, app, area, inner, paper),
        LeftBottomTab::Schedules => render_schedules_tab_body(frame, app, inner),
    }
}

fn render_todo_tab_body(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    inner: Rect,
    paper: &mut PaperRenderContext,
) {
    if inner.width < 6 || inner.height == 0 {
        app.todo_max_scroll = 0;
        app.todo_scroll = 0;
        return;
    }

    let visible_h = inner.height as usize;
    if app.todos.is_empty() {
        app.todo_max_scroll = 0;
        app.todo_scroll = 0;
        app.hits.todo_list_inner = Some(inner);
        let hint_lines = vec![
            Line::from(Span::styled(
                truncate_str("暂无今日待办", inner.width as usize),
                Style::default().fg(app.theme.fg_muted),
            )),
            Line::from(Span::styled(
                truncate_str("中间输入 /todo 内容 添加", inner.width as usize),
                Style::default().fg(app.theme.fg_muted),
            )),
        ];
        frame.render_widget(Paragraph::new(hint_lines), inner);
        return;
    }

    struct VisualTodoRow {
        line: Line<'static>,
        todo_id: u64,
        has_checkbox: bool,
        cb_width: u16,
    }

    let build_visual_rows = |content_w: usize| -> Vec<VisualTodoRow> {
        let cb_w = 3usize; // "[ ]" or "[✓]"
        let lead_w = 2usize; // "· " or "  "
        let text_col_w = content_w.saturating_sub(lead_w + 1 + cb_w).max(2);
        let mut out = Vec::new();
        for item in &app.todos {
            let text_style = if item.done {
                Style::default()
                    .fg(app.theme.fg_muted)
                    .add_modifier(Modifier::CROSSED_OUT)
            } else {
                Style::default().fg(app.theme.fg_primary)
            };
            let cb_str = if item.done { "[✓]" } else { "[ ]" };
            let cb_style = if item.done {
                Style::default()
                    .fg(app.theme.accent_green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(app.theme.accent_brand)
            };
            let lead_style = Style::default().fg(if item.done {
                app.theme.accent_green
            } else {
                app.theme.accent_amber
            });

            let chunks = wrap_plain_width(&item.text, text_col_w);
            for (idx, chunk) in chunks.into_iter().enumerate() {
                if idx == 0 {
                    let pad = content_w
                        .saturating_sub(lead_w + chunk.width() + cb_w)
                        .max(1);
                    out.push(VisualTodoRow {
                        line: Line::from(vec![
                            Span::styled("· ", lead_style),
                            Span::styled(chunk, text_style),
                            Span::raw(" ".repeat(pad)),
                            Span::styled(cb_str, cb_style),
                        ]),
                        todo_id: item.id,
                        has_checkbox: true,
                        cb_width: cb_w as u16,
                    });
                } else {
                    out.push(VisualTodoRow {
                        line: Line::from(vec![Span::raw("  "), Span::styled(chunk, text_style)]),
                        todo_id: item.id,
                        has_checkbox: false,
                        cb_width: 0,
                    });
                }
            }
        }
        out
    };

    let mut rows = build_visual_rows(inner.width as usize);
    let has_scrollbar = rows.len() > visible_h && visible_h > 0 && area.width >= 10;
    let content_w = if has_scrollbar {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    if has_scrollbar {
        rows = build_visual_rows(content_w as usize);
    }

    let content_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: content_w,
        height: inner.height,
    };
    app.hits.todo_list_inner = Some(content_rect);

    let total_rows = rows.len();
    app.todo_max_scroll = total_rows.saturating_sub(visible_h);
    app.todo_scroll = app.todo_scroll.min(app.todo_max_scroll);
    let todo_scroll_u16 = app.todo_scroll.min(u16::MAX as usize) as u16;
    if paper.textured && todo_scroll_u16 > 0 {
        let border_inner = Rect {
            x: area.x.saturating_add(1),
            y: area.y.saturating_add(1),
            width: area.width.saturating_sub(2),
            height: area.height.saturating_sub(2),
        };
        if border_inner.width > 0 && border_inner.height > 0 {
            aged_paper::render_aged_paper_pane_scroll(
                frame.buffer_mut(),
                border_inner,
                paper.viewport,
                todo_scroll_u16 as usize,
            );
            paper
                .scroll_regions
                .push((border_inner, todo_scroll_u16 as usize));
        }
    }

    let mut visible_lines = Vec::with_capacity(visible_h);
    for (slot, vr) in rows
        .into_iter()
        .skip(app.todo_scroll)
        .take(visible_h)
        .enumerate()
    {
        let y = content_rect.y + slot as u16;
        let row_rect = Rect {
            x: content_rect.x,
            y,
            width: content_rect.width,
            height: 1,
        };
        let checkbox_rect = vr.has_checkbox.then(|| Rect {
            x: content_rect.right().saturating_sub(vr.cb_width),
            y,
            width: vr.cb_width,
            height: 1,
        });
        app.hits.todo_row_hits.push(TodoVisualRowHit {
            row_rect,
            checkbox_rect,
            todo_id: vr.todo_id,
        });
        visible_lines.push(vr.line);
    }

    frame.render_widget(Paragraph::new(visible_lines), content_rect);

    if has_scrollbar {
        let sb_area = Rect {
            x: area.right().saturating_sub(2),
            y: inner.y,
            width: 1,
            height: inner.height,
        };
        app.hits.todo_scrollbar = Some(sb_area);
        let mut sb_state = ScrollbarState::new(app.todo_max_scroll + 1).position(app.todo_scroll);
        let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some("│"))
            .track_style(Style::default().fg(app.theme.border_dim))
            .thumb_symbol("┃")
            .thumb_style(Style::default().fg(app.theme.accent_brand));
        frame.render_stateful_widget(sb, sb_area, &mut sb_state);
    }
}
