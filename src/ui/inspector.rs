use super::*;

pub(super) fn render_right_column(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    let (stats_opt, bottom_area) = if area.height >= 20 {
        let s = Layout::vertical([Constraint::Length(12), Constraint::Min(8)]).split(area);
        (Some(s[0]), s[1])
    } else if area.height >= 8 {
        let s = Layout::vertical([Constraint::Percentage(50), Constraint::Min(1)]).split(area);
        (Some(s[0]), s[1])
    } else {
        (None, area)
    };
    if let Some(sa) = stats_opt {
        render_token_stats_panel(frame, app, sa, paper);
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
            let ms = drawer.opened_at.elapsed().as_millis().min(160) as u32;
            let span = u32::from(target_h.saturating_sub(4));
            ((4 + (span * ms + 80) / 160) as u16).clamp(4, target_h)
        };
        let s =
            Layout::vertical([Constraint::Min(6), Constraint::Length(drawer_h)]).split(bottom_area);
        (s[0], Some(s[1]))
    } else {
        (bottom_area, None)
    };

    app.hits.set_panel(PanelZone::RightPanel, mid_area);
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
    for (r, tab) in tabs_hits
        .into_iter()
        .zip([RightSidebarTab::Outline, RightSidebarTab::Files])
    {
        app.hits
            .register(HitLayer::Base, r, UiHitAction::RightSidebarTab(tab));
    }
    match app.right_sidebar_tab {
        RightSidebarTab::Outline => render_outline_tab_body(frame, app, mid_area, inner, paper),
        RightSidebarTab::Files => render_files_tab_body(frame, app, mid_area, inner, paper),
    }
    if let Some(da) = btw_opt {
        render_btw_drawer_panel(frame, app, da, paper);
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
    let t = app.theme;
    let obg = |st| opt_bg(st, t.bg_panel, paper.textured);
    app.hits.set_panel(PanelZone::BtwDrawer, area);

    let mut outer = Block::default()
        .borders(Borders::ALL)
        .border_type(panel_border_type(app))
        .border_style(sty(t.border_accent))
        .padding(Padding::horizontal(1))
        .style(optional_panel_style(app, t.bg_panel));
    if area.width >= 18 {
        outer = outer.title(Span::styled(" 顺便问一下 ", obg(sty_bold(t.accent_brand))));
    }
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    if area.width >= 26 {
        let has_ans = drawer.answer.is_some();
        let (close_w, expand_w, copy_w) = (
            "[×]".width() as u16,
            "[□ ]".width() as u16,
            if has_ans { "[⧉ ]".width() as u16 } else { 0 },
        );
        let close_x = area.right().saturating_sub(2 + close_w);
        let expand_x = close_x.saturating_sub(1 + expand_w);
        let (close_r, expand_r) = (
            Rect::new(close_x, area.y, close_w, 1),
            Rect::new(expand_x, area.y, expand_w, 1),
        );
        frame.render_widget(
            Paragraph::new(Span::styled("[×]", obg(sty(t.fg_secondary)))),
            close_r,
        );
        frame.render_widget(
            Paragraph::new(Span::styled("[□ ]", obg(sty_bold(t.accent_amber)))),
            expand_r,
        );
        app.hits
            .register(HitLayer::Drawer, close_r, UiHitAction::BtwClose);
        app.hits
            .register(HitLayer::Drawer, expand_r, UiHitAction::BtwExpand);
        if has_ans && expand_x > area.x + 15 + copy_w {
            let copy_r = Rect::new(expand_x.saturating_sub(1 + copy_w), area.y, copy_w, 1);
            frame.render_widget(
                Paragraph::new(Span::styled("[⧉ ]", obg(sty_bold(t.accent_green)))),
                copy_r,
            );
            if !matches!(app.modal, ModalState::Btw) {
                app.hits
                    .register(HitLayer::Drawer, copy_r, UiHitAction::BtwCopy);
            }
        }
    }

    if inner.width < 6 || inner.height == 0 {
        return;
    }
    let q_shown = truncate_str(&drawer.question, (inner.width as usize).saturating_sub(3));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Q: ", sty_bold(t.accent_brand)),
            Span::styled(q_shown, sty(t.fg_primary)),
        ])),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    let body_h = inner.height.saturating_sub(1);
    if body_h == 0 {
        return;
    }
    let body_r = Rect::new(inner.x, inner.y + 1, inner.width, body_h);
    let (max_s, clamped) = if let Some(err) = drawer.error {
        let lines: Vec<Line<'static>> = wrap_plain_width(&err, body_r.width as usize)
            .into_iter()
            .take(body_h as usize)
            .map(|l| Line::from(Span::styled(l, sty(t.accent_red))))
            .collect();
        frame.render_widget(Paragraph::new(lines), body_r);
        (0, 0)
    } else if let Some(ans) = drawer.answer {
        let (ms, cs, _, sb) = render_scrollable_pane(
            frame,
            t,
            area,
            body_r,
            paper,
            drawer.scroll as usize,
            |cw| crate::markdown::render_markdown_with_meta(&ans, cw.max(6), t).0,
        );
        if let Some(r) = sb {
            app.hits.set_panel(PanelZone::BtwScrollbar, r);
        }
        (ms, cs)
    } else {
        let spin = SPINNER[app.global_spinner_frame() % SPINNER.len()];
        let wait = truncate_str(
            &format!("思考中… {:.1}s", app.btw_elapsed_secs()),
            (body_r.width as usize).saturating_sub(2),
        );
        let lines = vec![
            Line::from(vec![
                Span::styled(format!("{spin} "), sty_bold(t.accent_green)),
                Span::styled(wait, sty(t.fg_primary)),
            ]),
            Line::from(Span::styled(
                truncate_str("  不打断主任务 · 不写入主对话", body_r.width as usize),
                sty(t.fg_muted),
            )),
        ];
        frame.render_widget(Paragraph::new(lines), body_r);
        (0, 0)
    };
    if let Some(d) = &mut app.btw_drawer {
        d.scroll = clamped.min(u16::MAX as usize) as u16;
        d.max_scroll = max_s.min(u16::MAX as usize) as u16;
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
    let t = app.theme;
    let vis_h = inner.height as usize;
    let total = app.chat_cache.outline.len();
    let has_sb = total > vis_h && vis_h > 0 && area.width >= 10;
    let cw = if has_sb {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    let hit_w = area.width.saturating_sub(if has_sb { 3 } else { 2 });
    app.hits.set_panel(
        PanelZone::OutlineInner,
        Rect::new(area.x + 1, inner.y, hit_w, inner.height),
    );

    if total == 0 {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("暂无提问轮次", sty(t.fg_muted)))),
            inner,
        );
        return;
    }
    let scroll_act = if app.auto_follow_chat {
        total - 1
    } else {
        app.chat_cache
            .outline
            .iter()
            .rposition(|e| e.line_offset <= app.chat_scroll)
            .unwrap_or(0)
    };
    let active_idx = app
        .selected_outline_idx
        .filter(|&i| i < total)
        .unwrap_or(scroll_act);
    let max_s = total.saturating_sub(vis_h.max(1)) as u16;
    app.outline_scroll = if app.auto_follow_outline {
        max_s
    } else {
        app.outline_scroll.min(max_s)
    };
    apply_aged_paper_scroll_pane(frame, area, paper, app.outline_scroll as usize);

    let start = app.outline_scroll as usize;
    let end = (start + vis_h).min(total);
    let text_r = Rect::new(inner.x, inner.y, cw, inner.height);
    let edit_w = "[编辑]".width();

    let lines: Vec<Line<'static>> = app.chat_cache.outline[start..end]
        .iter()
        .enumerate()
        .map(|(off, entry)| {
            let idx = start + off;
            let is_act = idx == active_idx;
            if is_act && cw as usize >= 18 {
                let lb = (cw as usize).saturating_sub(edit_w + 1);
                let sum = truncate_str(&entry.summary, lb.saturating_sub(2));
                let left = pad_or_truncate(&format!("· {sum}"), lb);
                let btn_r = Rect::new(
                    text_r.x + lb as u16 + 1,
                    text_r.y + off as u16,
                    edit_w as u16,
                    1,
                );
                app.hits
                    .register(HitLayer::Base, btn_r, UiHitAction::OutlineEdit(idx));
                Line::from(vec![
                    spb(left, t.accent_brand, t.bg_highlight),
                    pad_sp(1, t.bg_highlight),
                    spb("[编辑]", t.accent_soft, t.bg_highlight),
                ])
            } else {
                let sum = truncate_str(&entry.summary, (cw as usize).saturating_sub(2));
                let row = pad_or_truncate(&format!("· {sum}"), cw as usize);
                let st = if is_act {
                    sty_bg_bold(t.accent_brand, t.bg_highlight)
                } else {
                    sty(t.fg_primary)
                };
                Line::from(Span::styled(row, st))
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), text_r);
    if has_sb {
        let sb = render_panel_scrollbar(frame, app, area, inner, max_s as usize, start);
        app.hits.set_panel(PanelZone::OutlineScrollbar, sb);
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
    let t = app.theme;
    let vis_h = inner.height as usize;
    let has_sb = app.right_files.len() > vis_h && vis_h > 0 && area.width >= 10;
    let cw = if has_sb {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    let hit_w = area.width.saturating_sub(if has_sb { 3 } else { 2 });
    app.hits.set_panel(
        PanelZone::FilesInner,
        Rect::new(area.x + 1, inner.y, hit_w, inner.height),
    );

    if app.right_files.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "暂无产物或文件改动",
                sty(t.fg_muted),
            ))),
            inner,
        );
        return;
    }
    let max_s = app.right_files.len().saturating_sub(vis_h.max(1)) as u16;
    app.files_scroll = app.files_scroll.min(max_s);
    apply_aged_paper_scroll_pane(frame, area, paper, app.files_scroll as usize);

    let start = app.files_scroll as usize;
    let end = (start + vis_h).min(app.right_files.len());
    let lines: Vec<Line<'static>> = app.right_files[start..end]
        .iter()
        .map(|entry| {
            let badge = entry.kind.badge();
            let col = match entry.kind {
                RightFileKind::Artifact => t.accent_soft,
                RightFileKind::GitAdded | RightFileKind::GitUntracked => t.accent_green,
                RightFileKind::GitModified => t.accent_amber,
            };
            let lbl = truncate_str(
                &entry.label,
                (cw as usize).saturating_sub(badge.width() + 1),
            );
            Line::from(vec![
                Span::styled(badge, sty_bold(col)),
                Span::raw(" "),
                Span::styled(lbl, sty(t.fg_primary)),
            ])
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines),
        Rect::new(inner.x, inner.y, cw, inner.height),
    );
    if has_sb {
        let _ = render_panel_scrollbar(frame, app, area, inner, max_s as usize, start);
    }
}

fn render_token_stats_panel(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    let t = app.theme;
    app.hits.set_panel(PanelZone::TokenStatsPanel, area);
    let outer = base_rounded_block(app, t.bg_panel);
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
    for (r, tab) in tabs_hits
        .into_iter()
        .zip(TokenStatsTab::ALL.iter().copied())
    {
        app.hits
            .register(HitLayer::Base, r, UiHitAction::TokenStatsTab(tab));
    }
    if area.width >= 34 {
        let title = " Token统计 ";
        let tw = title.width() as u16;
        let st = if paper.textured {
            sty_bold(t.accent_brand)
        } else {
            sty_bg_bold(t.accent_brand, t.bg_panel)
        };
        frame.render_widget(
            Paragraph::new(Span::styled(title, st)),
            Rect::new(area.right().saturating_sub(tw + 2), area.y, tw, 1),
        );
    }
    if inner.width < 8 || inner.height == 0 {
        app.token_usage_max_scroll = 0;
        app.token_usage_scroll = 0;
        return;
    }
    match app.token_stats_tab {
        TokenStatsTab::Heatmap => render_token_heatmap_body(frame, app, inner),
        scope => render_token_scope_body(frame, app, area, inner, paper, scope),
    }
}

#[rustfmt::skip]
fn heatmap_level_color(level: u8, t: Theme) -> Color {
    let p = if t.is_light {
        [t.bg_surface, Color::Rgb(155, 214, 165), Color::Rgb(92, 184, 118), Color::Rgb(48, 138, 78), Color::Rgb(22, 92, 50)]
    } else {
        [t.bg_surface, Color::Rgb(26, 74, 47), Color::Rgb(42, 118, 69), Color::Rgb(66, 168, 92), Color::Rgb(98, 218, 122)]
    };
    p[usize::from(level.min(4))]
}

fn render_token_heatmap_body(frame: &mut Frame, app: &mut App, inner: Rect) {
    (app.token_usage_max_scroll, app.token_usage_scroll) = (0, 0);
    let (cw, vis_h, t) = (inner.width as usize, inner.height as usize, app.theme);
    if vis_h == 0 || cw < 14 {
        return;
    }
    let today = today_local_ymd_str();
    let ((year, month), can_prev, can_next) = app.active_heatmap_month_state(&today);
    let grid = month_calendar_grid(year, month, &today);
    let max_day = grid
        .iter()
        .flatten()
        .flatten()
        .filter_map(|ymd| app.token_usage.daily_totals.get(ymd).copied())
        .max()
        .unwrap_or(0);
    let level_for = |val: u64| -> u8 {
        if val == 0 || max_day == 0 {
            return 0;
        }
        let r = (val as f64 / max_day as f64).sqrt();
        if r <= 0.25 {
            1
        } else if r <= 0.50 {
            2
        } else if r <= 0.78 {
            3
        } else {
            4
        }
    };

    let pad_str = " ".repeat(cw.saturating_sub(26) / 2);
    let mut cal_lines = vec![clip_line_to_width(
        &Line::from(vec![
            Span::raw(pad_str.clone()),
            sf("一  二  三  四  五  六  日", t.fg_muted),
        ]),
        cw,
    )];
    if vis_h >= grid.len() + 3 {
        cal_lines.push(Line::default());
    }
    for week in &grid {
        let mut row = vec![Span::raw(pad_str.clone())];
        for (c_idx, day_opt) in week.iter().enumerate() {
            if c_idx > 0 {
                row.push(Span::raw("  "));
            }
            if let Some(ymd) = day_opt {
                let val = app.token_usage.daily_totals.get(ymd).copied().unwrap_or(0);
                row.extend([
                    sf("■", heatmap_level_color(level_for(val), t)),
                    Span::raw(" "),
                ]);
            } else {
                row.push(Span::raw("  "));
            }
        }
        cal_lines.push(clip_line_to_width(&Line::from(row), cw));
    }

    let cal_h = vis_h.saturating_sub(1);
    if cal_h > 0 {
        cal_lines.truncate(cal_h);
        frame.render_widget(
            Paragraph::new(cal_lines),
            Rect::new(inner.x, inner.y, inner.width, cal_h as u16),
        );
    }

    let nav_y = inner.bottom() - 1;
    let month_lbl = format!("{year:04}年{month:02}月");
    let (pw, mw, nw) = (
        "[ ◀ ]".width() as u16,
        month_lbl.width() as u16,
        "[ ▶ ]".width() as u16,
    );
    let nav_x = inner.x + inner.width.saturating_sub(pw + 3 + mw + 3 + nw) / 2;
    let clamp_r = |x: u16, w: u16| Rect::new(x, nav_y, w.min(inner.right().saturating_sub(x)), 1);
    let (prev_r, month_r, next_r) = (
        clamp_r(nav_x, pw),
        clamp_r(nav_x + pw + 3, mw),
        clamp_r(nav_x + pw + 3 + mw + 3, nw),
    );
    if month_r.width > 0 {
        frame.render_widget(Paragraph::new(sfb(month_lbl, t.fg_primary)), month_r);
    }
    for (r, lbl, en, act) in [
        (prev_r, "[ ◀ ]", can_prev, UiHitAction::HeatmapPrevMonth),
        (next_r, "[ ▶ ]", can_next, UiHitAction::HeatmapNextMonth),
    ] {
        if r.width > 0 {
            let st = if en {
                sty_bold(t.accent_brand)
            } else {
                sty(t.fg_secondary)
            };
            frame.render_widget(Paragraph::new(Span::styled(lbl, st)), r);
            app.hits.register(HitLayer::Base, r, act);
        }
    }
}

fn push_cn_breakdown_bar(
    out: &mut Vec<Line<'static>>,
    totals: &TokenBucketTotals,
    cw: usize,
    t: Theme,
) {
    let total = totals.total();
    let bar_w = cw.saturating_sub(9).clamp(6, 22);
    let mut bar = vec![sf("[", t.border_dim)];
    if total > 0 {
        let cell = |v: u64| {
            usize::from(v > 0)
                * (((v as f64 / total as f64) * bar_w as f64).round() as usize).max(1)
        };
        let (mut in_c, mut out_c, mut cache_c) = (
            cell(totals.input_tokens),
            cell(totals.output_tokens),
            cell(totals.cache_read_tokens),
        );
        while in_c + cache_c + out_c > bar_w {
            if cache_c >= in_c && cache_c >= out_c && cache_c > 1 {
                cache_c -= 1;
            } else if in_c >= out_c && in_c > 1 {
                in_c -= 1;
            } else if out_c > 1 {
                out_c -= 1;
            } else if cache_c > 0 {
                cache_c -= 1;
            } else if in_c > 0 {
                in_c -= 1;
            } else {
                out_c = out_c.saturating_sub(1);
            }
        }
        cache_c += bar_w.saturating_sub(in_c + cache_c + out_c);
        for (n, ch, fg) in [
            (in_c, "█", t.accent_amber),
            (cache_c, "▓", t.accent_green),
            (out_c, "▒", t.accent_brand),
        ] {
            if n > 0 {
                bar.push(sf(ch.repeat(n), fg));
            }
        }
        bar.extend([
            sf("] ", t.border_dim),
            sfb(format!("缓{}%", totals.cache_hit_pct()), t.accent_green),
        ]);
    } else {
        bar.extend([
            sf("░".repeat(bar_w), t.border_dim),
            sf("] ", t.border_dim),
            sf("0%", t.fg_muted),
        ]);
    }
    out.push(clip_line_to_width(&Line::from(bar), cw));
    out.push(clip_line_to_width(
        &Line::from(vec![
            sf("入 ", t.fg_muted),
            sf(format_token_cn(totals.input_tokens), t.accent_amber),
            sf(" · 缓 ", t.fg_muted),
            sf(format_token_cn(totals.cache_read_tokens), t.accent_green),
            sf(" · 出 ", t.fg_muted),
            sf(format_token_cn(totals.output_tokens), t.accent_brand),
        ]),
        cw,
    ));
}

fn ranked_line(
    idx: usize,
    raw_name: &str,
    val_str: String,
    cw: usize,
    styles: (Style, Style, Style, Style),
) -> Line<'static> {
    let (name_st, val_st, muted_st, gap_st) = styles;
    let pfx = format!("{}. ", idx + 1);
    let name = truncate_str(
        raw_name,
        cw.saturating_sub(pfx.width() + val_str.width() + 1).max(2),
    );
    let gap = cw
        .saturating_sub(pfx.width() + name.width() + val_str.width())
        .max(1);
    Line::from(vec![
        Span::styled(pfx, muted_st),
        Span::styled(name, name_st),
        Span::styled(" ".repeat(gap), gap_st),
        Span::styled(val_str, val_st),
    ])
}

fn render_token_scope_body(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    inner: Rect,
    paper: &mut PaperRenderContext,
    scope: TokenStatsTab,
) {
    let (t, textured, u) = (app.theme, paper.textured, &app.token_usage);
    let active_sid = app.active_session().map(|s| s.id.as_str());
    #[rustfmt::skip]
    let (scope_lbl, totals, models, ranked_sessions): (&str, &TokenBucketTotals, &[ModelTokenSummary], Option<&[SessionTokenSummary]>) = match scope {
        TokenStatsTab::CurrentSession => ("当前 ", &u.current_session, &u.current_session_by_model, None),
        TokenStatsTab::Today => ("今日 ", &u.today, &u.today_by_model, Some(&u.today_per_session)),
        _ => ("总计 ", &u.all_time, &u.all_time_by_model, Some(&u.per_session)),
    };

    let build_lines = |cw: usize| -> Vec<Line<'static>> {
        let mut out = Vec::with_capacity(6 + models.len() + ranked_sessions.map_or(0, |s| s.len()));
        let (total_s, usd) = (format_token_cn(totals.total()), totals.estimated_cost_usd());
        let usd_s = format_api_cost_usd(usd);
        let mut total_spans = vec![
            sf(scope_lbl, t.fg_secondary),
            sfb(total_s.clone(), t.accent_brand),
            sf(" · ", t.fg_muted),
            sfb(usd_s.clone(), t.accent_green),
        ];
        if app.fx_rates.usd.is_finite() && app.fx_rates.usd > 0.0 {
            let cny = format!(" ({})", format_api_cost_cny(usd / app.fx_rates.usd));
            if scope_lbl.width() + total_s.width() + 3 + usd_s.width() + cny.width() <= cw {
                total_spans.push(sf(cny, t.fg_muted));
            }
        }
        out.push(clip_line_to_width(&Line::from(total_spans), cw));
        push_cn_breakdown_bar(&mut out, totals, cw, t);

        let push_hdr =
            |out: &mut Vec<Line<'static>>, hdr: &'static str, empty_msg: Option<&'static str>| {
                out.push(Line::from(sf(truncate_str(hdr, cw), t.border_dim)));
                if let Some(m) = empty_msg {
                    out.push(clip_line_to_width(&Line::from(sf(m, t.fg_muted)), cw));
                }
            };
        push_hdr(
            &mut out,
            "── 模型消耗 ──",
            models.is_empty().then_some("暂无模型消耗记录"),
        );
        for (i, m) in models.iter().enumerate() {
            out.push(ranked_line(
                i,
                &m.model,
                format_token_cn(m.totals.total()),
                cw,
                (
                    sty(t.fg_primary),
                    sty(t.accent_soft),
                    sty(t.fg_muted),
                    Style::default(),
                ),
            ));
        }

        if let Some(sessions_rank) = ranked_sessions {
            push_hdr(
                &mut out,
                "── 会话排行 ──",
                sessions_rank.is_empty().then_some("暂无历史用量记录"),
            );
            for (i, s_tok) in sessions_rank.iter().enumerate() {
                let is_cur = active_sid == Some(s_tok.session_id.as_str());
                let title = app
                    .sessions
                    .iter()
                    .find(|s| s.id == s_tok.session_id)
                    .map(|s| app.display_session_title(s))
                    .unwrap_or_else(|| truncate_str(&s_tok.session_id, 12));
                let bg_opt = if is_cur {
                    Some(t.bg_highlight)
                } else if textured {
                    None
                } else {
                    Some(t.bg_panel)
                };
                let wbg = |st: Style| bg_opt.map_or(st, |b| st.bg(b));
                let name_st = wbg(if is_cur {
                    sty_bold(t.accent_brand)
                } else {
                    sty(t.fg_primary)
                });
                out.push(ranked_line(
                    i,
                    &title,
                    format_token_cn(s_tok.totals.total()),
                    cw,
                    (
                        name_st,
                        wbg(sty(t.accent_amber)),
                        wbg(sty(t.fg_muted)),
                        wbg(Style::default()),
                    ),
                ));
            }
        }
        out
    };

    let (ms, cs, _, sb) =
        render_scrollable_pane(frame, t, area, inner, paper, app.token_usage_scroll, |cw| {
            build_lines(cw as usize)
        });
    if let Some(r) = sb {
        app.hits.set_panel(PanelZone::TokenStatsScrollbar, r);
    }
    (app.token_usage_max_scroll, app.token_usage_scroll) = (ms, cs);
}
