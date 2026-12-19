use super::*;

pub(super) fn render_left_column(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    bottom_h: u16,
    paper: &mut PaperRenderContext,
) {
    if area.height < 18 {
        return render_sidebar(frame, app, area, paper);
    }
    if area.height < 24 {
        let rows = Layout::vertical([Constraint::Min(8), Constraint::Length(bottom_h)]).split(area);
        render_sidebar(frame, app, rows[0], paper);
        return render_left_bottom_panel(frame, app, rows[1], paper);
    }
    let top_h = 6u16.min(area.height.saturating_sub(bottom_h.saturating_add(6)));
    let pinned_cnt = app.pinned_item_count();
    if pinned_cnt > 0 {
        let mid_total = area.height.saturating_sub(top_h.saturating_add(bottom_h));
        let avail_for_pinned = mid_total.saturating_sub(6);
        let pinned_h = if app.pinned_section_collapsed {
            2u16.min(avail_for_pinned)
        } else {
            let max_h = ((mid_total * 45) / 100).clamp(4, 10).min(avail_for_pinned);
            (app.pinned_tree_rows.len() as u16)
                .saturating_add(2)
                .min(max_h)
                .max(3)
                .min(avail_for_pinned)
        };
        if pinned_h >= 2 {
            let rows = Layout::vertical([
                Constraint::Length(top_h),
                Constraint::Length(pinned_h),
                Constraint::Min(6),
                Constraint::Length(bottom_h),
            ])
            .split(area);
            render_top_config_panel(frame, app, rows[0]);
            render_pinned_panel(frame, app, rows[1], paper.textured);
            render_sidebar(frame, app, rows[2], paper);
            return render_left_bottom_panel(frame, app, rows[3], paper);
        }
    }
    let rows = Layout::vertical([
        Constraint::Length(top_h),
        Constraint::Min(6),
        Constraint::Length(bottom_h),
    ])
    .split(area);
    render_top_config_panel(frame, app, rows[0]);
    render_sidebar(frame, app, rows[1], paper);
    render_left_bottom_panel(frame, app, rows[2], paper);
}

fn render_pinned_panel(frame: &mut Frame, app: &mut App, area: Rect, textured: bool) {
    let t = app.theme;
    let outer = rounded_panel(
        app,
        format!("置顶({})", app.pinned_item_count()),
        t.bg_panel,
    );
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    if area.width >= 16 {
        let lbl = if app.pinned_section_collapsed {
            "[\u{25B8}]"
        } else {
            "[\u{25BE}]"
        };
        let r = Rect::new(area.right().saturating_sub(5), area.y, 3, 1);
        let st = opt_bg(sty_bold(t.accent_amber), t.bg_panel, textured);
        frame.render_widget(Paragraph::new(Span::styled(lbl, st)), r);
        app.hits
            .register(HitLayer::Base, r, UiHitAction::TogglePinnedSection);
    }

    if app.pinned_section_collapsed || inner.height == 0 {
        return;
    }

    app.hits.set_panel(
        PanelZone::PinnedInner,
        Rect::new(
            area.x + 1,
            inner.y,
            area.width.saturating_sub(2),
            inner.height,
        ),
    );
    let total = app.pinned_tree_rows.len();
    app.pinned_scroll_offset = app
        .pinned_scroll_offset
        .min(total.saturating_sub(inner.height as usize));
    let start = app.pinned_scroll_offset;
    let end = (start + inner.height as usize).min(total);
    let row_w = inner.width as usize;

    for (off, row_item) in app.pinned_tree_rows[start..end].iter().enumerate() {
        let rr = Rect::new(inner.x, inner.y + off as u16, inner.width, 1);
        let (line, hl_on) = match row_item {
            PinnedTreeRow::PinnedSession {
                session_idx,
                workspace_badge,
            } => (
                build_sidebar_session_line(app, *session_idx, None, Some((workspace_badge, row_w))),
                *session_idx == app.selected_session,
            ),
            PinnedTreeRow::WorkspaceHeader {
                label,
                count,
                collapsed,
                contains_active,
                ..
            } => (
                collapsible_header_line(
                    "",
                    label,
                    t.accent_amber,
                    *count,
                    *collapsed,
                    *contains_active,
                    t,
                ),
                *collapsed && *contains_active,
            ),
            PinnedTreeRow::WorkspaceSessionLeaf {
                session_idx,
                is_last_in_group,
            } => (
                build_sidebar_session_line(
                    app,
                    *session_idx,
                    Some(if *is_last_in_group {
                        "  └─ "
                    } else {
                        "  ├─ "
                    }),
                    None,
                ),
                *session_idx == app.selected_session,
            ),
        };
        let mut p = Paragraph::new(line);
        if hl_on {
            p = p.style(Style::new().bg(t.bg_highlight));
        }
        frame.render_widget(p, rr);
    }
}

fn render_top_config_panel(frame: &mut Frame, app: &mut App, area: Rect) {
    let t = app.theme;
    let outer = rounded_panel(app, "全局配置".into(), t.bg_panel);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let w = inner.width as usize;
    let s_hint = format!(
        "{} 项",
        if !app.categorized_skills.is_empty() {
            app.categorized_skills.len()
        } else {
            app.installed_skills.len()
        }
    );
    #[rustfmt::skip]
    let rows = [
        ("规则", "GEMINI.md", t.accent_amber, TopConfigItem::Rules),
        ("技能", s_hint.as_str(), t.accent_green, TopConfigItem::Skills),
        ("MCP", "服务管理", t.accent_soft, TopConfigItem::Mcp),
        ("About Me", "HUMAN.md", t.accent_brand, TopConfigItem::AboutMe),
    ];
    let mut lines = Vec::with_capacity(4);
    for (idx, (label, hint, dot_fg, item)) in
        rows.into_iter().take(inner.height as usize).enumerate()
    {
        let (lw, hw) = (2 + label.width(), hint.width());
        let line = if w > lw + hw + 1 {
            Line::from(vec![
                sf("· ", dot_fg),
                sf(label, t.fg_primary),
                Span::raw(" ".repeat(w - lw - hw)),
                sf(hint.to_string(), t.fg_muted),
            ])
        } else {
            clip_line_to_width(
                &Line::from(vec![sf("· ", dot_fg), sf(label, t.fg_primary)]),
                w,
            )
        };
        lines.push(line);
        app.hits.register(
            HitLayer::Base,
            Rect::new(inner.x, inner.y + idx as u16, inner.width, 1),
            UiHitAction::TopConfig(item),
        );
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_schedules_tab_body(frame: &mut Frame, app: &App, inner: Rect) {
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let (w, t) = (inner.width as usize, app.theme);
    let lines = vec![
        Line::from(Span::styled(
            truncate_str("· 暂无定时任务", w),
            sty(t.fg_secondary),
        )),
        Line::from(Span::styled(
            truncate_str("  输入 /schedule 创建定时任务", w),
            sty(t.fg_muted),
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
    let t = app.theme;
    let refresh_lbl = if app.fx_refresh_in_flight {
        "[…]"
    } else {
        "[↻]"
    };
    let header_base = if app.fx_inverted { "100=¥" } else { "¥100" };
    let (inv_w, ref_w, hdr_w) = ("[⇄ ]".width(), refresh_lbl.width(), header_base.width());

    let build_fx_lines = |w: usize| -> Vec<Line<'static>> {
        let both = w > hdr_w + inv_w + 1 + ref_w;
        let ref_only = !both && w > hdr_w + ref_w;
        let h_st = sty_bold(t.accent_amber);
        let inv_st = if app.fx_inverted {
            sty_bold(t.accent_brand)
        } else {
            sty(t.fg_secondary)
        };
        let ref_st = if app.fx_refresh_in_flight {
            sty_bold(t.accent_brand)
        } else {
            sty(t.fg_secondary)
        };

        let hdr_line = if both {
            Line::from(vec![
                Span::styled(header_base, h_st),
                Span::raw(" ".repeat(w - hdr_w - inv_w - 1 - ref_w)),
                Span::styled("[⇄ ]", inv_st),
                Span::raw(" "),
                Span::styled(refresh_lbl, ref_st),
            ])
        } else if ref_only {
            Line::from(vec![
                Span::styled(header_base, h_st),
                Span::raw(" ".repeat(w - hdr_w - ref_w)),
                Span::styled(refresh_lbl, ref_st),
            ])
        } else {
            clip_line_to_width(&Line::from(Span::styled(header_base, h_st)), w)
        };

        let entries = [
            ("US $", app.fx_rates.usd),
            ("JP ¥", app.fx_rates.jpy),
            ("AU $", app.fx_rates.aud),
            ("TR ₺", app.fx_rates.try_rate),
            ("AR $", app.fx_rates.ars),
        ];
        let mut lines = Vec::with_capacity(entries.len() + 1);
        lines.push(hdr_line);
        for (tag, rate) in entries {
            let val = if app.fx_inverted {
                format_foreign_100_to_cny(rate)
            } else {
                format_cny_100_amount(rate)
            };
            let lbl = truncate_str(tag, w.saturating_sub(val.width() + 1).max(2));
            let gap = w.saturating_sub(lbl.width() + val.width()).max(1);
            let row = Line::from(vec![
                Span::styled(lbl, sty(t.fg_secondary)),
                Span::raw(" ".repeat(gap)),
                Span::styled(val, sty_bold(t.fg_primary)),
            ]);
            lines.push(clip_line_to_width(&row, w));
        }
        lines
    };

    let (max_s, start, cw, sb) =
        render_scrollable_pane(frame, t, area, inner, paper, app.fx_scroll as usize, |w| {
            build_fx_lines(w as usize)
        });
    if let Some(r) = sb {
        app.hits.set_panel(PanelZone::TodoScrollbar, r);
    }
    app.fx_max_scroll = max_s as u16;
    app.fx_scroll = start as u16;

    let content_r = Rect::new(inner.x, inner.y, cw, inner.height);
    let both = (cw as usize) > hdr_w + inv_w + 1 + ref_w;
    let ref_only = !both && (cw as usize) > hdr_w + ref_w;
    if start == 0 && (both || ref_only) {
        let rw = ref_w as u16;
        let rx = content_r.right().saturating_sub(rw);
        app.hits.register(
            HitLayer::Base,
            Rect::new(rx, content_r.y, rw, 1),
            UiHitAction::FxRefresh,
        );
        if both {
            let iw = inv_w as u16;
            app.hits.register(
                HitLayer::Base,
                Rect::new(rx.saturating_sub(1 + iw), content_r.y, iw, 1),
                UiHitAction::FxInvert,
            );
        }
    }
}

fn collapsible_header_line(
    indent: &str,
    label: &str,
    label_fg: Color,
    count: usize,
    collapsed: bool,
    contains_active: bool,
    t: Theme,
) -> Line<'static> {
    let mut spans = Vec::with_capacity(5);
    if !indent.is_empty() {
        spans.push(Span::raw(indent.to_string()));
    }
    spans.push(Span::styled(
        if collapsed { "▸ " } else { "▾ " },
        sty_bold(t.accent_brand),
    ));
    spans.push(Span::styled(label.to_string(), sty_bold(label_fg)));
    spans.push(Span::styled(format!(" ({count})"), sty(t.fg_muted)));
    if collapsed && contains_active {
        spans.push(Span::styled(" ●", sty_bold(t.accent_brand)));
    }
    Line::from(spans)
}

fn render_sidebar_top_pills(frame: &mut Frame, app: &mut App, area: Rect, textured: bool) {
    if area.width < 30 {
        return;
    }
    let t = app.theme;
    let obg = |st| opt_bg(st, t.bg_panel, textured);
    let search_on = app.sidebar_search_active || !app.sidebar_search_query.text.is_empty();
    let filter_on = app.sidebar_filter != SidebarSessionFilter::All
        || matches!(&app.modal, ModalState::PopupMenu(p) if matches!(p.kind, PopupMenuKind::SidebarFilter));
    let on_st = |on| {
        if on {
            sty_bg_bold(t.bg_base, t.accent_brand)
        } else {
            obg(sty(t.fg_secondary))
        }
    };
    #[rustfmt::skip]
    let pills = [
        ("[🔍]", on_st(search_on), UiHitAction::ToggleSidebarSearch),
        ("[+]", obg(sty_bold(t.accent_green)), UiHitAction::OpenAddWorkspace),
        ("[\u{F0232}]", on_st(filter_on), UiHitAction::OpenSidebarFilterMenu),
        ("[\u{F0236}]", obg(if app.sidebar_filter == SidebarSessionFilter::All { sty_bold(t.accent_amber) } else { sty(t.fg_muted) }), UiHitAction::ToggleAllWorkspaces),
    ];
    let total_w: u16 = pills.iter().map(|(l, _, _)| l.width() as u16).sum::<u16>() + 3;
    let mut rx = area.right().saturating_sub(2);
    if rx < area.x + 11 + total_w {
        return;
    }
    for (idx, (lbl, st, act)) in pills.into_iter().enumerate().rev() {
        let w = lbl.width() as u16;
        rx -= w;
        let r = Rect::new(rx, area.y, w, 1);
        frame.render_widget(Paragraph::new(Span::styled(lbl, st)), r);
        app.hits.register(HitLayer::Base, r, act);
        if idx > 0 {
            rx = rx.saturating_sub(1);
        }
    }
}

fn render_sidebar(frame: &mut Frame, app: &mut App, area: Rect, paper: &mut PaperRenderContext) {
    let t = app.theme;
    let outer = rounded_panel(app, format!("会话({})", app.sessions.len()), t.bg_panel);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    render_sidebar_top_pills(frame, app, area, paper.textured);

    let mut cur_area = inner;
    let pop_top_row = |r: &mut Rect| {
        let top = Rect::new(r.x, r.y, r.width, 1);
        *r = Rect::new(r.x, r.y + 1, r.width, r.height - 1);
        top
    };
    if (app.sidebar_search_active || !app.sidebar_search_query.text.is_empty())
        && cur_area.height >= 2
    {
        let sr = pop_top_row(&mut cur_area);
        let q_disp = truncate_str(
            &app.sidebar_search_query.text,
            (sr.width as usize).saturating_sub(8),
        );
        let q_w = q_disp.width();
        let mut s_spans = vec![sfb("过滤: ", t.accent_brand), sf(q_disp, t.fg_primary)];
        if app.sidebar_search_active && app.cursor_blink_visible() {
            s_spans.push(sfb("▁", t.accent_brand));
        }
        frame.render_widget(
            Paragraph::new(Line::from(s_spans)).style(Style::new().bg(t.bg_surface)),
            sr,
        );
        let pfx_w = "过滤: ".width();
        if app.sidebar_search_active
            && matches!(app.modal, ModalState::None)
            && sr.width > pfx_w as u16
        {
            let off = (pfx_w + app.sidebar_search_query.cursor_display_width().min(q_w)) as u16;
            let pos = (sr.x.saturating_add(off).min(sr.right() - 1), sr.y);
            frame.set_cursor_position(pos);
            paper.cursor_pos = Some(pos);
        }
    }

    if app.sidebar_filter != SidebarSessionFilter::All && cur_area.height >= 2 {
        let fr = pop_top_row(&mut cur_area);
        let (cw, pfx) = ("[×]".width(), "筛选: ");
        let mode = format!(
            "{} ({})",
            app.sidebar_filter.label(),
            app.sidebar_tree_rows.len()
        );
        let shown = truncate_str(
            &mode,
            (fr.width as usize).saturating_sub(pfx.width() + cw + 1),
        );
        let gap = (fr.width as usize)
            .saturating_sub(pfx.width() + shown.width() + cw)
            .max(1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                sfb(pfx, t.accent_brand),
                sfb(shown, t.fg_primary),
                Span::raw(" ".repeat(gap)),
                sfb("[×]", t.fg_secondary),
            ]))
            .style(Style::new().bg(t.bg_surface)),
            fr,
        );
        if fr.width >= cw as u16 {
            app.hits.register(
                HitLayer::Base,
                Rect::new(fr.right() - cw as u16, fr.y, cw as u16, 1),
                UiHitAction::ClearSidebarFilter,
            );
        }
    }

    let searching = !app.sidebar_search_query.text.trim().is_empty();
    let archive_expanded =
        !app.archive_collapsed || (searching && !app.archive_tree_rows.is_empty());
    let archive_row_count = app.archive_tree_rows.len();
    let (tree_area, dock_area) = if cur_area.height >= 2 {
        let has_div = cur_area.height >= 4;
        let body_h = if !archive_expanded {
            0
        } else if archive_row_count == 0 {
            1
        } else {
            (archive_row_count as u16)
                .min((cur_area.height.saturating_sub(if has_div { 3 } else { 2 }) / 2).max(2))
        };
        let total_h = (u16::from(has_div) + 1 + body_h).min(cur_area.height - 1);
        let s = Layout::vertical([Constraint::Min(1), Constraint::Length(total_h)]).split(cur_area);
        (s[0], Some(s[1]))
    } else {
        (cur_area, None)
    };

    app.hits.set_panel(
        PanelZone::SidebarInner,
        Rect::new(
            area.x + 1,
            tree_area.y,
            area.width.saturating_sub(2),
            tree_area.height,
        ),
    );

    if app.sidebar_tree_rows.is_empty()
        && !searching
        && matches!(
            app.sidebar_filter,
            SidebarSessionFilter::Working | SidebarSessionFilter::Resident
        )
    {
        app.sidebar_scroll_offset = 0;
        let mid_y = tree_area.y + tree_area.height.saturating_sub(2) / 2;
        let msg = if app.sidebar_filter == SidebarSessionFilter::Resident {
            "暂无常驻内存的会话"
        } else {
            "暂无正在工作的会话"
        };
        let center_r = |txt: &str, y: u16| {
            let w = (txt.width() as u16).min(tree_area.width);
            Rect::new(tree_area.x + tree_area.width.saturating_sub(w) / 2, y, w, 1)
        };
        frame.render_widget(
            Paragraph::new(Line::from(sf(msg, t.fg_muted))),
            center_r(msg, mid_y),
        );
        if tree_area.height >= 2 && mid_y + 1 < tree_area.bottom() {
            let br = center_r("[显示全部]", mid_y + 1);
            frame.render_widget(
                Paragraph::new(Line::from(sfb("[显示全部]", t.accent_brand))),
                br,
            );
            app.hits
                .register(HitLayer::Base, br, UiHitAction::ClearSidebarFilter);
        }
    } else if app.sidebar_tree_rows.is_empty() && (searching || !app.sessions.is_empty()) {
        app.sidebar_scroll_offset = 0;
        let msg = if searching {
            "  无匹配会话"
        } else if app.pinned_item_count() > 0 && app.unarchived_sessions_count() > 0 {
            "  所有会话均已置顶"
        } else {
            "  所有会话已归档"
        };
        frame.render_widget(Paragraph::new(Line::from(sf(msg, t.fg_muted))), tree_area);
    } else {
        let row_w = tree_area.width as usize;
        let hl = |it: ListItem<'static>, on: bool| {
            if on {
                it.style(Style::new().bg(t.bg_highlight))
            } else {
                it
            }
        };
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
                } => hl(
                    ListItem::new(collapsible_header_line(
                        "",
                        label,
                        t.accent_amber,
                        *count,
                        *collapsed,
                        *contains_active,
                        t,
                    )),
                    *collapsed && *contains_active,
                ),
                SidebarTreeRow::SessionLeaf {
                    session_idx,
                    is_last_in_group,
                } => hl(
                    ListItem::new(build_sidebar_session_line(
                        app,
                        *session_idx,
                        Some(if *is_last_in_group {
                            "  └─ "
                        } else {
                            "  ├─ "
                        }),
                        None,
                    )),
                    *session_idx == app.selected_session,
                ),
                SidebarTreeRow::FlatSession {
                    session_idx,
                    workspace_badge,
                } => hl(
                    ListItem::new(build_sidebar_session_line(
                        app,
                        *session_idx,
                        None,
                        Some((workspace_badge, row_w)),
                    )),
                    *session_idx == app.selected_session,
                ),
            })
            .collect();
        frame.render_stateful_widget(
            List::new(items).highlight_style(Style::new().bg(t.bg_highlight)),
            tree_area,
            &mut app.session_list_state,
        );
        app.sidebar_scroll_offset = app.session_list_state.offset();
    }

    if let Some(dock) = dock_area {
        render_archive_dock(
            frame,
            app,
            area,
            dock,
            cur_area.height >= 4,
            archive_expanded,
            paper.textured,
        );
    }
}

fn render_archive_dock(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    dock: Rect,
    allow_div: bool,
    archive_expanded: bool,
    textured: bool,
) {
    let t = app.theme;
    let show_div = dock.height >= 2 && allow_div;
    if show_div {
        let div = Line::from(Span::styled(
            "─".repeat(dock.width as usize),
            sty(t.border_dim),
        ));
        frame.render_widget(
            Paragraph::new(div),
            Rect::new(dock.x, dock.y, dock.width, 1),
        );
    }
    let header_y = dock.y + u16::from(show_div);
    let add_w = "[+]".width() as u16;
    let hdr_w = dock
        .width
        .saturating_sub(if dock.width >= 14 { add_w + 1 } else { 0 });
    app.hits.set_panel(
        PanelZone::SidebarArchiveHeader,
        Rect::new(area.x + 1, header_y, area.width.saturating_sub(2), 1),
    );
    let contains_active = app
        .active_session()
        .is_some_and(|s| app.is_session_archived(&s.id));
    let hdr_line = collapsible_header_line(
        "",
        "归档",
        t.accent_soft,
        app.archived_tree_indices.len(),
        !archive_expanded,
        contains_active,
        t,
    );
    frame.render_widget(
        Paragraph::new(hdr_line),
        Rect::new(dock.x, header_y, hdr_w, 1),
    );

    if dock.width >= 14 {
        let ar = Rect::new(dock.right() - add_w, header_y, add_w, 1);
        let st = if textured {
            sty_bold(t.accent_green)
        } else {
            sty_bg_bold(t.accent_green, t.bg_panel)
        };
        frame.render_widget(Paragraph::new(Span::styled("[+]", st)), ar);
        app.hits
            .register(HitLayer::Base, ar, UiHitAction::ArchiveAddFolder);
    }

    let body_y = header_y + 1;
    let body_h = dock.bottom().saturating_sub(body_y);
    if !archive_expanded || body_h == 0 {
        return;
    }
    app.hits.set_panel(
        PanelZone::SidebarArchiveList,
        Rect::new(area.x + 1, body_y, area.width.saturating_sub(2), body_h),
    );
    if app.archive_tree_rows.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled("  暂无归档会话", sty(t.fg_muted)))),
            Rect::new(dock.x, body_y, dock.width, 1),
        );
        return;
    }
    let total = app.archive_tree_rows.len();
    app.archive_scroll_offset = app
        .archive_scroll_offset
        .min(total.saturating_sub(body_h as usize));
    let start = app.archive_scroll_offset;
    let end = (start + body_h as usize).min(total);
    for (off, row_item) in app.archive_tree_rows[start..end].iter().enumerate() {
        let rr = Rect::new(dock.x, body_y + off as u16, dock.width, 1);
        match row_item {
            ArchiveTreeRow::FolderHeader {
                folder_name,
                count,
                collapsed,
                contains_active,
            } => {
                let disp = app.display_archive_folder_name(folder_name);
                let line = collapsible_header_line(
                    "  ",
                    &disp,
                    t.accent_amber,
                    *count,
                    *collapsed,
                    *contains_active,
                    t,
                );
                frame.render_widget(Paragraph::new(line), rr);
            }
            ArchiveTreeRow::SessionLeaf {
                session_idx,
                folder_name,
                is_last_in_group,
            } => {
                let pfx = match (folder_name.is_some(), *is_last_in_group) {
                    (true, true) => "    └─ ",
                    (true, false) => "    ├─ ",
                    (false, true) => "  └─ ",
                    (false, false) => "  ├─ ",
                };
                let line = build_sidebar_session_line(app, *session_idx, Some(pfx), None);
                let mut p = Paragraph::new(line);
                if *session_idx == app.selected_session {
                    p = p.style(Style::new().bg(t.bg_highlight));
                }
                frame.render_widget(p, rr);
            }
        }
    }
}

fn build_sidebar_session_line(
    app: &App,
    session_idx: usize,
    tree_prefix: Option<&str>,
    flat_badge: Option<(&str, usize)>,
) -> Line<'static> {
    let t = app.theme;
    let is_active = session_idx == app.selected_session;
    let sess = app.sessions.get(session_idx);
    let is_pinned = sess.is_some_and(|s| app.is_session_pinned(&s.id));
    let is_running = sess.is_some_and(|s| app.is_session_running_turn(&s.id));
    let has_q = sess.is_some_and(|s| app.has_pending_question_for_session(&s.id));
    let in_pool = sess.is_some_and(|s| app.is_session_in_memory_pool(&s.id));
    let title = sess
        .map(|s| app.display_session_title(s))
        .unwrap_or_default();

    let mut spans = Vec::with_capacity(9);
    if let Some(conn) = tree_prefix {
        spans.push(Span::styled(conn.to_string(), sty(t.border_dim)));
    }
    spans.push(if is_active {
        Span::styled("▸ ", sty_bold(t.accent_brand))
    } else {
        Span::raw("  ")
    });
    if is_pinned {
        spans.push(Span::styled("📌 ", sty(t.accent_amber)));
    }
    if is_running {
        let spin = SPINNER[app.global_spinner_frame() % SPINNER.len()];
        spans.push(Span::styled(format!("{spin} "), sty_bold(t.accent_green)));
    }
    if has_q {
        spans.push(Span::styled("[?] ", sty_bold(t.accent_amber)));
    }
    if !is_running && !has_q && in_pool {
        spans.push(Span::styled("\u{F035B} ", sty(t.accent_soft)));
    }
    let title_st = if is_active {
        sty_bold(t.accent_brand)
    } else {
        sty(t.fg_primary)
    };

    if let Some((ws_badge, row_w)) = flat_badge {
        let pfx_w: usize = spans.iter().map(|s| s.content.width()).sum();
        let cap = 11.min(row_w.saturating_sub(pfx_w + 8));
        let badge = if cap >= 2 && !ws_badge.is_empty() {
            truncate_str(ws_badge, cap)
        } else {
            String::new()
        };
        if !badge.is_empty() {
            let bw = badge.width();
            let shown = truncate_str(&title, row_w.saturating_sub(pfx_w + 1 + bw));
            let gap = row_w.saturating_sub(pfx_w + shown.width() + bw).max(1);
            spans.push(Span::styled(shown, title_st));
            spans.push(Span::raw(" ".repeat(gap)));
            spans.push(Span::styled(badge, sty(t.fg_muted)));
        } else {
            spans.push(Span::styled(
                truncate_str(&title, row_w.saturating_sub(pfx_w)),
                title_st,
            ));
        }
    } else {
        spans.push(Span::styled(title, title_st));
    }
    Line::from(spans)
}

fn render_left_bottom_panel(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    app.hits.set_panel(PanelZone::TodoPanel, area);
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
    for (r, tab) in tabs_hits.into_iter().zip([
        LeftBottomTab::Todo,
        LeftBottomTab::FxRates,
        LeftBottomTab::Schedules,
    ]) {
        app.hits
            .register(HitLayer::Base, r, UiHitAction::LeftBottomTab(tab));
    }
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
    let t = app.theme;
    let vis_h = inner.height as usize;
    if app.todos.is_empty() {
        app.todo_max_scroll = 0;
        app.todo_scroll = 0;
        app.hits.set_panel(PanelZone::TodoListInner, inner);
        let hint = vec![
            Line::from(Span::styled(
                truncate_str("暂无今日待办", inner.width as usize),
                sty(t.fg_muted),
            )),
            Line::from(Span::styled(
                truncate_str("中间输入 /todo 内容 添加", inner.width as usize),
                sty(t.fg_muted),
            )),
        ];
        frame.render_widget(Paragraph::new(hint), inner);
        return;
    }

    let build_rows = |cw: usize| -> Vec<(Line<'static>, u64, u16)> {
        let text_w = cw.saturating_sub(6).max(2);
        let mut out = Vec::new();
        for item in &app.todos {
            let txt_st = if item.done {
                sty(t.fg_muted).add_modifier(Modifier::CROSSED_OUT)
            } else {
                sty(t.fg_primary)
            };
            let cb_st = if item.done {
                sty_bold(t.accent_green)
            } else {
                sty(t.accent_brand)
            };
            let ld_st = sty(if item.done {
                t.accent_green
            } else {
                t.accent_amber
            });
            for (i, chunk) in wrap_plain_width(&item.text, text_w).into_iter().enumerate() {
                if i == 0 {
                    let pad = cw.saturating_sub(5 + chunk.width()).max(1);
                    let line = Line::from(vec![
                        Span::styled("· ", ld_st),
                        Span::styled(chunk, txt_st),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(if item.done { "[✓]" } else { "[ ]" }, cb_st),
                    ]);
                    out.push((line, item.id, 3));
                } else {
                    out.push((
                        Line::from(vec![Span::raw("  "), Span::styled(chunk, txt_st)]),
                        item.id,
                        0,
                    ));
                }
            }
        }
        out
    };

    let mut rows = build_rows(inner.width as usize);
    let has_sb = rows.len() > vis_h && vis_h > 0 && area.width >= 10;
    let cw = if has_sb {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    if has_sb {
        rows = build_rows(cw as usize);
    }

    let content_r = Rect::new(inner.x, inner.y, cw, inner.height);
    app.hits.set_panel(PanelZone::TodoListInner, content_r);
    app.todo_max_scroll = rows.len().saturating_sub(vis_h);
    app.todo_scroll = app.todo_scroll.min(app.todo_max_scroll);
    apply_aged_paper_scroll_pane(frame, area, paper, app.todo_scroll.min(u16::MAX as usize));

    let mut visible = Vec::with_capacity(vis_h);
    for (slot, (line, todo_id, cb_w)) in rows
        .into_iter()
        .skip(app.todo_scroll)
        .take(vis_h)
        .enumerate()
    {
        let y = content_r.y + slot as u16;
        let row_rect = Rect::new(content_r.x, y, content_r.width, 1);
        let checkbox_rect =
            (cb_w > 0).then(|| Rect::new(content_r.right().saturating_sub(cb_w), y, cb_w, 1));
        app.hits.todo_row_hits.push(TodoVisualRowHit {
            row_rect,
            checkbox_rect,
            todo_id,
        });
        visible.push(line);
    }
    frame.render_widget(Paragraph::new(visible), content_r);
    if has_sb {
        let sb = render_panel_scrollbar(
            frame,
            app,
            area,
            inner,
            app.todo_max_scroll,
            app.todo_scroll,
        );
        app.hits.set_panel(PanelZone::TodoScrollbar, sb);
    }
}
