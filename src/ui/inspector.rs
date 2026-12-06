use super::*;

/// Right column: Top standalone 4-tab `Token统计` card (`热力│当前│今日│总计`),
/// middle tabbed `对话大纲 │ 改动与产物(N)` panel, and optional pull-out `/btw` card at the bottom.
pub(super) fn render_right_column(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    let (stats_opt, bottom_area) = if area.height >= 20 {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(12), Constraint::Min(8)])
            .split(area);
        (Some(split[0]), split[1])
    } else if area.height >= 8 {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(50), Constraint::Min(1)])
            .split(area);
        (Some(split[0]), split[1])
    } else {
        (None, area)
    };

    if let Some(stats_area) = stats_opt {
        render_token_stats_panel(frame, app, stats_area, paper);
    }

    let (mid_area, btw_opt) = if let Some(drawer) = &app.btw_drawer
        && bottom_area.height >= 12
    {
        let target_h = (bottom_area.height / 2)
            .clamp(10, 15)
            .min(bottom_area.height.saturating_sub(6));
        let drawer_h = if cfg!(test) {
            target_h
        } else {
            let elapsed_ms = drawer.opened_at.elapsed().as_millis().min(160) as u32;
            let span_h = u32::from(target_h.saturating_sub(4));
            let cur = 4 + (span_h * elapsed_ms + 80) / 160;
            (cur as u16).clamp(4, target_h)
        };
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(6), Constraint::Length(drawer_h)])
            .split(bottom_area);
        (split[0], Some(split[1]))
    } else {
        (bottom_area, None)
    };

    app.hits.right_panel_rect = Some(mid_area);
    let outer = base_rounded_block(app, app.theme.bg_panel);
    let inner = outer.inner(mid_area);
    frame.render_widget(outer, mid_area);

    let files_title = format!(" 改动与产物({}) ", app.right_files.len());
    let tabs_hits = render_border_tabs(
        frame,
        mid_area,
        &[" 对话大纲 ", &files_title],
        app.right_sidebar_tab.index(),
        app,
        paper.textured,
    );
    app.hits.right_outline_tab = tabs_hits.first().copied();
    app.hits.right_files_tab = tabs_hits.get(1).copied();

    match app.right_sidebar_tab {
        RightSidebarTab::Outline => render_outline_tab_body(frame, app, mid_area, inner, paper),
        RightSidebarTab::Files => render_files_tab_body(frame, app, mid_area, inner, paper),
    }

    if let Some(drawer_area) = btw_opt {
        render_btw_drawer_panel(frame, app, drawer_area, paper);
    }
}

fn render_btw_drawer_panel(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    let Some(drawer) = app.btw_drawer.clone() else {
        return;
    };
    app.hits.btw_drawer_rect = Some(area);

    let mut outer = Block::default()
        .borders(Borders::ALL)
        .border_type(panel_border_type(app))
        .border_style(Style::default().fg(app.theme.border_accent))
        .padding(Padding::horizontal(1))
        .style(optional_panel_style(app, app.theme.bg_panel));
    if area.width >= 18 {
        let mut title_st = Style::default()
            .fg(app.theme.accent_brand)
            .add_modifier(Modifier::BOLD);
        if !paper.textured {
            title_st = title_st.bg(app.theme.bg_panel);
        }
        outer = outer.title(Span::styled(" 顺便问一下 ", title_st));
    }

    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    // Top-right border icon pills: `[⧉ ]` (when answered) `[□ ]` `[×]`
    if area.width >= 26 {
        let has_ans = drawer.answer.is_some();
        let close_lbl = "[×]";
        let expand_lbl = "[□ ]";
        let copy_lbl = "[⧉ ]";
        let close_w = close_lbl.width() as u16;
        let expand_w = expand_lbl.width() as u16;
        let copy_w = if has_ans { copy_lbl.width() as u16 } else { 0 };
        let right_edge = area.right().saturating_sub(2);
        let close_x = right_edge.saturating_sub(close_w);
        let expand_x = close_x.saturating_sub(1 + expand_w);
        let close_rect = Rect {
            x: close_x,
            y: area.y,
            width: close_w,
            height: 1,
        };
        let expand_rect = Rect {
            x: expand_x,
            y: area.y,
            width: expand_w,
            height: 1,
        };
        let mut close_st = Style::default().fg(app.theme.fg_secondary);
        let mut expand_st = Style::default()
            .fg(app.theme.accent_amber)
            .add_modifier(Modifier::BOLD);
        if !paper.textured {
            close_st = close_st.bg(app.theme.bg_panel);
            expand_st = expand_st.bg(app.theme.bg_panel);
        }
        frame.render_widget(
            Paragraph::new(Span::styled(close_lbl, close_st)),
            close_rect,
        );
        frame.render_widget(
            Paragraph::new(Span::styled(expand_lbl, expand_st)),
            expand_rect,
        );
        app.hits.btw_close_btn = Some(close_rect);
        app.hits.btw_expand_btn = Some(expand_rect);

        if has_ans && expand_x > area.x + 15 + copy_w {
            let copy_x = expand_x.saturating_sub(1 + copy_w);
            let copy_rect = Rect {
                x: copy_x,
                y: area.y,
                width: copy_w,
                height: 1,
            };
            let mut copy_st = Style::default()
                .fg(app.theme.accent_green)
                .add_modifier(Modifier::BOLD);
            if !paper.textured {
                copy_st = copy_st.bg(app.theme.bg_panel);
            }
            frame.render_widget(Paragraph::new(Span::styled(copy_lbl, copy_st)), copy_rect);
            if !matches!(app.modal, ModalState::Btw) {
                app.hits.btw_copy_btn = Some(copy_rect);
            }
        }
    }

    if inner.width < 6 || inner.height == 0 {
        return;
    }

    // Row 0: concise `Q: <question>` line
    let q_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: 1,
    };
    let q_prefix = "Q: ";
    let max_q_w = (inner.width as usize).saturating_sub(q_prefix.width());
    let q_shown = truncate_str(&drawer.question, max_q_w);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                q_prefix,
                Style::default()
                    .fg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(q_shown, Style::default().fg(app.theme.fg_primary)),
        ])),
        q_rect,
    );

    let body_h = inner.height.saturating_sub(1);
    if body_h == 0 {
        return;
    }
    let body_rect = Rect {
        x: inner.x,
        y: inner.y + 1,
        width: inner.width,
        height: body_h,
    };

    let mut max_s_out = 0usize;
    let mut clamped_scroll_out = 0usize;

    if let Some(err) = drawer.error {
        let err_lines: Vec<Line<'static>> = wrap_plain_width(&err, body_rect.width as usize)
            .into_iter()
            .take(body_h as usize)
            .map(|l| Line::from(Span::styled(l, Style::default().fg(app.theme.accent_red))))
            .collect();
        frame.render_widget(Paragraph::new(err_lines), body_rect);
    } else if let Some(ans) = drawer.answer {
        let mut md_lines =
            crate::markdown::render_markdown_with_meta(&ans, body_rect.width.max(8), app.theme).0;
        let has_sb = md_lines.len() > body_h as usize && body_h > 0 && area.width >= 10;
        let content_w = if has_sb {
            body_rect.width.saturating_sub(1).max(6)
        } else {
            body_rect.width
        };
        if has_sb {
            md_lines =
                crate::markdown::render_markdown_with_meta(&ans, content_w.max(6), app.theme).0;
        }
        max_s_out = md_lines.len().saturating_sub(body_h as usize);
        clamped_scroll_out = (drawer.scroll as usize).min(max_s_out);
        apply_aged_paper_scroll_pane(frame, area, paper, clamped_scroll_out);

        let end = (clamped_scroll_out + body_h as usize).min(md_lines.len());
        let text_rect = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: content_w,
            height: body_rect.height,
        };
        frame.render_widget(
            Paragraph::new(md_lines[clamped_scroll_out..end].to_vec()),
            text_rect,
        );
        if has_sb {
            let sb_area =
                render_panel_scrollbar(frame, app, area, body_rect, max_s_out, clamped_scroll_out);
            app.hits.btw_drawer_scrollbar = Some(sb_area);
        }
    } else {
        const BTW_SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        let spin = BTW_SPINNER[app.global_spinner_frame() % BTW_SPINNER.len()];
        let elapsed = app.btw_elapsed_secs();
        let wait_lines = vec![
            Line::from(vec![
                Span::styled(
                    format!("{spin} "),
                    Style::default()
                        .fg(app.theme.accent_green)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_str(
                        &format!("思考中… {elapsed:.1}s"),
                        (body_rect.width as usize).saturating_sub(2),
                    ),
                    Style::default().fg(app.theme.fg_primary),
                ),
            ]),
            Line::from(Span::styled(
                truncate_str("  不打断主任务 · 不写入主对话", body_rect.width as usize),
                Style::default().fg(app.theme.fg_muted),
            )),
        ];
        frame.render_widget(Paragraph::new(wait_lines), body_rect);
    }

    if let Some(d_mut) = &mut app.btw_drawer {
        d_mut.scroll = clamped_scroll_out.min(u16::MAX as usize) as u16;
        d_mut.max_scroll = max_s_out.min(u16::MAX as usize) as u16;
    }
}

fn render_outline_tab_body(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    inner: Rect,
    paper: &mut PaperRenderContext,
) {
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let visible_h = inner.height as usize;
    let total_items = app.chat_cache.outline.len();
    let has_scrollbar = total_items > visible_h && visible_h > 0 && area.width >= 10;
    let content_w = if has_scrollbar {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    let content_rect = Rect {
        x: area.x.saturating_add(1),
        y: inner.y,
        width: if has_scrollbar {
            area.width.saturating_sub(3)
        } else {
            area.width.saturating_sub(2)
        },
        height: inner.height,
    };
    app.hits.outline_inner = Some(content_rect);

    if app.chat_cache.outline.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "暂无提问轮次",
                Style::default().fg(app.theme.fg_muted),
            ))),
            inner,
        );
        return;
    }

    let scroll_active_idx = if app.auto_follow_chat {
        app.chat_cache.outline.len().saturating_sub(1)
    } else {
        app.chat_cache
            .outline
            .iter()
            .rposition(|e| e.line_offset <= app.chat_scroll)
            .unwrap_or(0)
    };
    let active_idx = app
        .selected_outline_idx
        .filter(|&i| i < total_items)
        .unwrap_or(scroll_active_idx);

    let max_s = total_items.saturating_sub(visible_h.max(1)) as u16;
    if app.auto_follow_outline {
        app.outline_scroll = max_s;
    } else {
        app.outline_scroll = app.outline_scroll.min(max_s);
    }
    apply_aged_paper_scroll_pane(frame, area, paper, app.outline_scroll as usize);

    let start = app.outline_scroll as usize;
    let end = (start + visible_h).min(total_items);

    let text_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: content_w,
        height: inner.height,
    };

    const EDIT_TAG: &str = "[编辑]";
    let edit_w = EDIT_TAG.width();
    let lines: Vec<Line<'static>> = app.chat_cache.outline[start..end]
        .iter()
        .enumerate()
        .map(|(offset, entry)| {
            let idx = start + offset;
            let is_active = idx == active_idx;
            let marker = "· ";
            if is_active && content_w as usize >= 18 {
                let left_budget = (content_w as usize).saturating_sub(edit_w + 1);
                let avail_summary = left_budget.saturating_sub(marker.width());
                let summary = truncate_str(&entry.summary, avail_summary);
                let left_padded = pad_or_truncate(&format!("{marker}{summary}"), left_budget);
                let btn_x = text_rect.x.saturating_add(left_budget as u16 + 1);
                app.hits.outline_edit_btn = Some((
                    Rect {
                        x: btn_x,
                        y: text_rect.y.saturating_add(offset as u16),
                        width: edit_w as u16,
                        height: 1,
                    },
                    idx,
                ));
                Line::from(vec![
                    Span::styled(
                        left_padded,
                        Style::default()
                            .fg(app.theme.accent_brand)
                            .bg(app.theme.bg_highlight)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ", Style::default().bg(app.theme.bg_highlight)),
                    Span::styled(
                        EDIT_TAG,
                        Style::default()
                            .fg(app.theme.accent_soft)
                            .bg(app.theme.bg_highlight)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])
            } else {
                let avail_summary = (content_w as usize).saturating_sub(marker.width());
                let summary = truncate_str(&entry.summary, avail_summary);
                let text_row = pad_or_truncate(&format!("{marker}{summary}"), content_w as usize);
                let st = if is_active {
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .bg(app.theme.bg_highlight)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(app.theme.fg_primary)
                };
                Line::from(Span::styled(text_row, st))
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), text_rect);

    if has_scrollbar {
        let sb_area = render_panel_scrollbar(
            frame,
            app,
            area,
            inner,
            max_s as usize,
            app.outline_scroll as usize,
        );
        app.hits.outline_scrollbar = Some(sb_area);
    }
}

fn render_files_tab_body(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    inner: Rect,
    paper: &mut PaperRenderContext,
) {
    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let visible_h = inner.height as usize;
    let has_scrollbar = app.right_files.len() > visible_h && visible_h > 0 && area.width >= 10;
    let content_w = if has_scrollbar {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    app.hits.files_inner = Some(Rect {
        x: area.x.saturating_add(1),
        y: inner.y,
        width: if has_scrollbar {
            area.width.saturating_sub(3)
        } else {
            area.width.saturating_sub(2)
        },
        height: inner.height,
    });

    if app.right_files.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "暂无产物或文件改动",
                Style::default().fg(app.theme.fg_muted),
            ))),
            inner,
        );
        return;
    }

    let max_s = app.right_files.len().saturating_sub(visible_h.max(1)) as u16;
    app.files_scroll = app.files_scroll.min(max_s);
    apply_aged_paper_scroll_pane(frame, area, paper, app.files_scroll as usize);

    let start = app.files_scroll as usize;
    let end = (start + visible_h).min(app.right_files.len());

    let lines: Vec<Line<'static>> = app.right_files[start..end]
        .iter()
        .map(|entry| {
            let badge = entry.kind.badge();
            let badge_color = match entry.kind {
                RightFileKind::Artifact => app.theme.accent_soft,
                RightFileKind::GitAdded | RightFileKind::GitUntracked => app.theme.accent_green,
                RightFileKind::GitModified => app.theme.accent_amber,
            };
            let badge_w = badge.width() + 1;
            let avail = (content_w as usize).saturating_sub(badge_w);
            let label = truncate_str(&entry.label, avail);
            Line::from(vec![
                Span::styled(
                    badge,
                    Style::default()
                        .fg(badge_color)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                Span::styled(label, Style::default().fg(app.theme.fg_primary)),
            ])
        })
        .collect();

    let text_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: content_w,
        height: inner.height,
    };
    frame.render_widget(Paragraph::new(lines), text_rect);

    if has_scrollbar {
        let _ = render_panel_scrollbar(
            frame,
            app,
            area,
            inner,
            max_s as usize,
            app.files_scroll as usize,
        );
    }
}

/// Right-top standalone 4-tab `Token统计` panel:
/// 1) `热力` (GitHub-style daily contribution grid)
/// 2) `当前` (current session stats + per-model usage in Chinese units)
/// 3) `今日` (today stats + per-model + today's ranked sessions)
/// 4) `总计` (all-time stats + per-model + ranked sessions)
fn render_token_stats_panel(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    app.hits.token_stats_panel_rect = Some(area);
    let outer = base_rounded_block(app, app.theme.bg_panel);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let tabs_hits = render_border_tabs(
        frame,
        area,
        &["热力", "当前", "今日", "总计"],
        app.token_stats_tab.index(),
        app,
        paper.textured,
    );
    app.hits.token_stats_tab_btns = tabs_hits
        .into_iter()
        .zip(TokenStatsTab::ALL.iter().copied())
        .collect();

    if area.width >= 34 {
        let title = " Token统计 ";
        let tw = title.width() as u16;
        let tx = area.right().saturating_sub(tw + 2);
        let title_rect = Rect {
            x: tx,
            y: area.y,
            width: tw,
            height: 1,
        };
        let mut st = Style::default()
            .fg(app.theme.accent_brand)
            .add_modifier(Modifier::BOLD);
        if !paper.textured {
            st = st.bg(app.theme.bg_panel);
        }
        frame.render_widget(Paragraph::new(Span::styled(title, st)), title_rect);
    }

    if inner.width < 8 || inner.height == 0 {
        app.token_usage_max_scroll = 0;
        app.token_usage_scroll = 0;
        return;
    }

    match app.token_stats_tab {
        TokenStatsTab::Heatmap => render_token_heatmap_body(frame, app, inner),
        TokenStatsTab::CurrentSession => render_token_scope_body(
            frame,
            app,
            area,
            inner,
            paper,
            TokenStatsTab::CurrentSession,
        ),
        TokenStatsTab::Today => {
            render_token_scope_body(frame, app, area, inner, paper, TokenStatsTab::Today)
        }
        TokenStatsTab::AllTime => {
            render_token_scope_body(frame, app, area, inner, paper, TokenStatsTab::AllTime)
        }
    }
}

fn heatmap_level_color(level: u8, theme: Theme) -> Color {
    if theme.is_light {
        match level {
            0 => theme.bg_surface,
            1 => Color::Rgb(155, 214, 165),
            2 => Color::Rgb(92, 184, 118),
            3 => Color::Rgb(48, 138, 78),
            _ => Color::Rgb(22, 92, 50),
        }
    } else {
        match level {
            0 => theme.bg_surface,
            1 => Color::Rgb(26, 74, 47),
            2 => Color::Rgb(42, 118, 69),
            3 => Color::Rgb(66, 168, 92),
            _ => Color::Rgb(98, 218, 122),
        }
    }
}

fn render_token_heatmap_body(frame: &mut Frame, app: &mut App, inner: Rect) {
    app.token_usage_max_scroll = 0;
    app.token_usage_scroll = 0;

    let content_w = inner.width as usize;
    let visible_h = inner.height as usize;
    if visible_h == 0 || content_w < 14 {
        return;
    }

    let today_ymd = today_local_ymd_str();
    let ((year, month), can_prev, can_next) = app.active_heatmap_month_state(&today_ymd);
    let grid = month_calendar_grid(year, month, &today_ymd);

    let mut max_day = 0u64;
    for week in &grid {
        for ymd in week.iter().flatten() {
            let v = app.token_usage.daily_totals.get(ymd).copied().unwrap_or(0);
            if v > max_day {
                max_day = v;
            }
        }
    }

    let level_for = |val: u64| -> u8 {
        if val == 0 || max_day == 0 {
            0
        } else {
            let ratio = (val as f64 / max_day as f64).sqrt();
            if ratio <= 0.25 {
                1
            } else if ratio <= 0.50 {
                2
            } else if ratio <= 0.78 {
                3
            } else {
                4
            }
        }
    };

    // 7-column calendar layout: 26 cols wide (`一  二  三  四  五  六  日`), centered inside `inner`.
    let cal_w = 26usize;
    let left_pad = content_w.saturating_sub(cal_w) / 2;
    let pad_str = " ".repeat(left_pad);

    let mut cal_lines: Vec<Line<'static>> = Vec::with_capacity(visible_h);
    cal_lines.push(clip_line_to_width(
        &Line::from(vec![
            Span::raw(pad_str.clone()),
            Span::styled(
                "一  二  三  四  五  六  日",
                Style::default().fg(app.theme.fg_muted),
            ),
        ]),
        content_w,
    ));

    // Add a subtle vertical breathing row when panel height allows (e.g. 10 interior rows)
    if visible_h >= grid.len() + 3 {
        cal_lines.push(Line::default());
    }

    for week in &grid {
        let mut row_spans = vec![Span::raw(pad_str.clone())];
        for (c_idx, day_opt) in week.iter().enumerate() {
            if c_idx > 0 {
                row_spans.push(Span::raw("  "));
            }
            match day_opt {
                Some(ymd) => {
                    let val = app.token_usage.daily_totals.get(ymd).copied().unwrap_or(0);
                    let lvl = level_for(val);
                    row_spans.push(Span::styled(
                        "■",
                        Style::default().fg(heatmap_level_color(lvl, app.theme)),
                    ));
                    row_spans.push(Span::raw(" "));
                }
                None => row_spans.push(Span::raw("  ")),
            }
        }
        cal_lines.push(clip_line_to_width(&Line::from(row_spans), content_w));
    }

    // Render calendar rows in upper part, reserving bottom row for month switcher
    let cal_h = visible_h.saturating_sub(1);
    if cal_h > 0 {
        let cal_area = Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width,
            height: cal_h as u16,
        };
        let shown: Vec<Line<'static>> = cal_lines.into_iter().take(cal_h).collect();
        frame.render_widget(Paragraph::new(shown), cal_area);
    }

    // Bottom row: centered `[ ◀ ]   YYYY年MM月   [ ▶ ]` month switcher
    let nav_y = inner.bottom().saturating_sub(1);
    let prev_lbl = "[ ◀ ]";
    let month_lbl = format!("{year:04}年{month:02}月");
    let next_lbl = "[ ▶ ]";
    let prev_w = prev_lbl.width() as u16;
    let month_w = month_lbl.width() as u16;
    let next_w = next_lbl.width() as u16;
    let nav_gap = 3u16;
    let nav_total_w = prev_w + nav_gap + month_w + nav_gap + next_w;
    let nav_x = inner.x + inner.width.saturating_sub(nav_total_w) / 2;

    let prev_rect = Rect {
        x: nav_x,
        y: nav_y,
        width: prev_w.min(inner.right().saturating_sub(nav_x)),
        height: 1,
    };
    let month_x = nav_x + prev_w + nav_gap;
    let month_rect = Rect {
        x: month_x,
        y: nav_y,
        width: month_w.min(inner.right().saturating_sub(month_x)),
        height: 1,
    };
    let next_x = month_x + month_w + nav_gap;
    let next_rect = Rect {
        x: next_x,
        y: nav_y,
        width: next_w.min(inner.right().saturating_sub(next_x)),
        height: 1,
    };

    let prev_st = if can_prev {
        Style::default()
            .fg(app.theme.accent_brand)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(app.theme.fg_secondary)
    };
    let next_st = if can_next {
        Style::default()
            .fg(app.theme.accent_brand)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(app.theme.fg_secondary)
    };
    let month_st = Style::default()
        .fg(app.theme.fg_primary)
        .add_modifier(Modifier::BOLD);

    if prev_rect.width > 0 {
        frame.render_widget(Paragraph::new(Span::styled(prev_lbl, prev_st)), prev_rect);
        app.hits.heatmap_prev_month_btn = Some(prev_rect);
    }
    if month_rect.width > 0 {
        frame.render_widget(
            Paragraph::new(Span::styled(month_lbl, month_st)),
            month_rect,
        );
    }
    if next_rect.width > 0 {
        frame.render_widget(Paragraph::new(Span::styled(next_lbl, next_st)), next_rect);
        app.hits.heatmap_next_month_btn = Some(next_rect);
    }
}

fn push_cn_breakdown_bar(
    out: &mut Vec<Line<'static>>,
    totals: &TokenBucketTotals,
    content_w: usize,
    theme: Theme,
) {
    let total = totals.total();
    let bar_w = content_w.saturating_sub(9).clamp(6, 22);
    let mut bar_spans = vec![Span::styled("[", Style::default().fg(theme.border_dim))];
    if total > 0 {
        let mut in_cells = if totals.input_tokens > 0 {
            (((totals.input_tokens as f64 / total as f64) * bar_w as f64).round() as usize).max(1)
        } else {
            0
        };
        let mut out_cells = if totals.output_tokens > 0 {
            (((totals.output_tokens as f64 / total as f64) * bar_w as f64).round() as usize).max(1)
        } else {
            0
        };
        let mut cache_cells = if totals.cache_read_tokens > 0 {
            (((totals.cache_read_tokens as f64 / total as f64) * bar_w as f64).round() as usize)
                .max(1)
        } else {
            0
        };
        while in_cells + cache_cells + out_cells > bar_w {
            if cache_cells >= in_cells && cache_cells >= out_cells && cache_cells > 1 {
                cache_cells -= 1;
            } else if in_cells >= out_cells && in_cells > 1 {
                in_cells -= 1;
            } else if out_cells > 1 {
                out_cells -= 1;
            } else if cache_cells > 0 {
                cache_cells -= 1;
            } else if in_cells > 0 {
                in_cells -= 1;
            } else {
                out_cells = out_cells.saturating_sub(1);
            }
        }
        cache_cells += bar_w.saturating_sub(in_cells + cache_cells + out_cells);
        if in_cells > 0 {
            bar_spans.push(Span::styled(
                "█".repeat(in_cells),
                Style::default().fg(theme.accent_amber),
            ));
        }
        if cache_cells > 0 {
            bar_spans.push(Span::styled(
                "▓".repeat(cache_cells),
                Style::default().fg(theme.accent_green),
            ));
        }
        if out_cells > 0 {
            bar_spans.push(Span::styled(
                "▒".repeat(out_cells),
                Style::default().fg(theme.accent_brand),
            ));
        }
        bar_spans.push(Span::styled("] ", Style::default().fg(theme.border_dim)));
        bar_spans.push(Span::styled(
            format!("缓{}%", totals.cache_hit_pct()),
            Style::default()
                .fg(theme.accent_green)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        bar_spans.push(Span::styled(
            "░".repeat(bar_w),
            Style::default().fg(theme.border_dim),
        ));
        bar_spans.push(Span::styled("] ", Style::default().fg(theme.border_dim)));
        bar_spans.push(Span::styled("0%", Style::default().fg(theme.fg_muted)));
    }
    out.push(clip_line_to_width(&Line::from(bar_spans), content_w));

    out.push(clip_line_to_width(
        &Line::from(vec![
            Span::styled("入 ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                format_token_cn(totals.input_tokens),
                Style::default().fg(theme.accent_amber),
            ),
            Span::styled(" · 缓 ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                format_token_cn(totals.cache_read_tokens),
                Style::default().fg(theme.accent_green),
            ),
            Span::styled(" · 出 ", Style::default().fg(theme.fg_muted)),
            Span::styled(
                format_token_cn(totals.output_tokens),
                Style::default().fg(theme.accent_brand),
            ),
        ]),
        content_w,
    ));
}

fn push_model_ranking_section(
    out: &mut Vec<Line<'static>>,
    models: &[ModelTokenSummary],
    content_w: usize,
    theme: Theme,
) {
    out.push(Line::from(Span::styled(
        truncate_str("── 模型消耗 ──", content_w),
        Style::default().fg(theme.border_dim),
    )));
    if models.is_empty() {
        out.push(clip_line_to_width(
            &Line::from(Span::styled(
                "暂无模型消耗记录",
                Style::default().fg(theme.fg_muted),
            )),
            content_w,
        ));
        return;
    }
    for (idx, m) in models.iter().enumerate() {
        let prefix = format!("{}. ", idx + 1);
        let val_str = format_token_cn(m.totals.total());
        let name_w = content_w
            .saturating_sub(prefix.width() + val_str.width() + 1)
            .max(2);
        let name = truncate_str(&m.model, name_w);
        let gap = content_w
            .saturating_sub(prefix.width() + name.width() + val_str.width())
            .max(1);
        out.push(Line::from(vec![
            Span::styled(prefix, Style::default().fg(theme.fg_muted)),
            Span::styled(name, Style::default().fg(theme.fg_primary)),
            Span::styled(" ".repeat(gap), Style::default()),
            Span::styled(val_str, Style::default().fg(theme.accent_soft)),
        ]));
    }
}

fn render_token_scope_body(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    inner: Rect,
    paper: &mut PaperRenderContext,
    scope: TokenStatsTab,
) {
    let textured = paper.textured;
    let u = &app.token_usage;
    let visible_h = inner.height as usize;
    let active_sid = app.active_session().map(|s| s.id.as_str());

    let (scope_label, totals, models, ranked_sessions): (
        &str,
        &TokenBucketTotals,
        &[ModelTokenSummary],
        Option<&[SessionTokenSummary]>,
    ) = match scope {
        TokenStatsTab::CurrentSession => (
            "当前 ",
            &u.current_session,
            &u.current_session_by_model,
            None,
        ),
        TokenStatsTab::Today => (
            "今日 ",
            &u.today,
            &u.today_by_model,
            Some(&u.today_per_session),
        ),
        _ => (
            "总计 ",
            &u.all_time,
            &u.all_time_by_model,
            Some(&u.per_session),
        ),
    };

    let build_lines = |content_w: usize| -> Vec<Line<'static>> {
        let sess_len = ranked_sessions.map_or(0, |s| s.len());
        let mut out: Vec<Line<'static>> = Vec::with_capacity(6 + models.len() + sess_len);

        // 1. Scope total (Chinese counting units) + estimated API value (USD + CNY)
        let total_str = format_token_cn(totals.total());
        let total_usd = totals.estimated_cost_usd();
        let usd_str = format_api_cost_usd(total_usd);
        let cny_opt = (app.fx_rates.usd.is_finite() && app.fx_rates.usd > 0.0)
            .then(|| format!(" ({})", format_api_cost_cny(total_usd / app.fx_rates.usd)));

        let mut total_spans = vec![
            Span::styled(scope_label, Style::default().fg(app.theme.fg_secondary)),
            Span::styled(
                total_str.clone(),
                Style::default()
                    .fg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" · ", Style::default().fg(app.theme.fg_muted)),
            Span::styled(
                usd_str.clone(),
                Style::default()
                    .fg(app.theme.accent_green)
                    .add_modifier(Modifier::BOLD),
            ),
        ];
        if let Some(cny_part) = cny_opt {
            let used_w = scope_label.width() + total_str.width() + " · ".width() + usd_str.width();
            if used_w + cny_part.width() <= content_w {
                total_spans.push(Span::styled(
                    cny_part,
                    Style::default().fg(app.theme.fg_muted),
                ));
            }
        }
        out.push(clip_line_to_width(&Line::from(total_spans), content_w));

        // 2. Proportional bar + Chinese bucket counts (入 / 缓 / 出)
        push_cn_breakdown_bar(&mut out, totals, content_w, app.theme);

        // 3. Per-model consumption ranking
        push_model_ranking_section(&mut out, models, content_w, app.theme);

        // 4. Ranked per-session breakdown (for Today & AllTime)
        if let Some(sessions_rank) = ranked_sessions {
            out.push(Line::from(Span::styled(
                truncate_str("── 会话排行 ──", content_w),
                Style::default().fg(app.theme.border_dim),
            )));
            if sessions_rank.is_empty() {
                out.push(clip_line_to_width(
                    &Line::from(Span::styled(
                        "暂无历史用量记录",
                        Style::default().fg(app.theme.fg_muted),
                    )),
                    content_w,
                ));
            } else {
                for (idx, s_tok) in sessions_rank.iter().enumerate() {
                    let is_cur = active_sid == Some(s_tok.session_id.as_str());
                    let raw_title = app
                        .sessions
                        .iter()
                        .find(|s| s.id == s_tok.session_id)
                        .map(|s| app.display_session_title(s))
                        .unwrap_or_else(|| truncate_str(&s_tok.session_id, 12));
                    let prefix = format!("{}. ", idx + 1);
                    let val_str = format_token_cn(s_tok.totals.total());
                    let title_w = content_w
                        .saturating_sub(prefix.width() + val_str.width() + 1)
                        .max(2);
                    let title = truncate_str(&raw_title, title_w);
                    let gap = content_w
                        .saturating_sub(prefix.width() + title.width() + val_str.width())
                        .max(1);
                    let row_bg = if is_cur {
                        Some(app.theme.bg_highlight)
                    } else if textured {
                        None
                    } else {
                        Some(app.theme.bg_panel)
                    };
                    let with_row_bg = |st: Style| match row_bg {
                        Some(bg) => st.bg(bg),
                        None => st,
                    };
                    let title_st = if is_cur {
                        with_row_bg(
                            Style::default()
                                .fg(app.theme.accent_brand)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        with_row_bg(Style::default().fg(app.theme.fg_primary))
                    };
                    out.push(Line::from(vec![
                        Span::styled(prefix, with_row_bg(Style::default().fg(app.theme.fg_muted))),
                        Span::styled(title, title_st),
                        Span::styled(" ".repeat(gap), with_row_bg(Style::default())),
                        Span::styled(
                            val_str,
                            with_row_bg(Style::default().fg(app.theme.accent_amber)),
                        ),
                    ]));
                }
            }
        }
        out
    };

    let mut lines = build_lines(inner.width as usize);
    let has_scrollbar = lines.len() > visible_h && visible_h > 0 && area.width >= 10;
    let content_w = if has_scrollbar {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    if has_scrollbar {
        lines = build_lines(content_w as usize);
    }

    let content_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: content_w,
        height: inner.height,
    };
    app.token_usage_max_scroll = lines.len().saturating_sub(visible_h);
    app.token_usage_scroll = app.token_usage_scroll.min(app.token_usage_max_scroll);
    let tok_scroll_u16 = app.token_usage_scroll.min(u16::MAX as usize) as u16;
    if textured && tok_scroll_u16 > 0 {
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
                tok_scroll_u16 as usize,
            );
            paper
                .scroll_regions
                .push((border_inner, tok_scroll_u16 as usize));
        }
    }

    let end = (app.token_usage_scroll + visible_h).min(lines.len());
    let slice = lines[app.token_usage_scroll..end].to_vec();
    frame.render_widget(Paragraph::new(slice), content_rect);

    if has_scrollbar {
        let sb_area = Rect {
            x: area.right().saturating_sub(2),
            y: inner.y,
            width: 1,
            height: inner.height,
        };
        app.hits.token_stats_scrollbar = Some(sb_area);
        let mut sb_state =
            ScrollbarState::new(app.token_usage_max_scroll + 1).position(app.token_usage_scroll);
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
