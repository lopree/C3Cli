use super::*;

pub(super) fn render_center_column(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    bottom_h: u16,
    paper: &mut PaperRenderContext,
) {
    let rows = Layout::vertical([Constraint::Min(5), Constraint::Length(bottom_h)]).split(area);
    render_chat(frame, app, rows[0], paper);
    render_composer_section(frame, app, rows[1], paper);
}

fn render_chat(frame: &mut Frame, app: &mut App, area: Rect, paper: &mut PaperRenderContext) {
    let (t, raw_title) = (app.theme, app.active_session_title());
    let (status_txt, status_st) = if app
        .active_session()
        .is_some_and(|s| app.has_pending_question_for_session(&s.id))
    {
        ("● Waiting".into(), sty_bold(t.accent_amber))
    } else if app.is_waiting_response() {
        (
            format!(
                "{} Working",
                SPINNER[app.global_spinner_frame() % SPINNER.len()]
            ),
            sty_bold(t.accent_brand),
        )
    } else {
        ("· Idle".into(), sty(t.fg_muted))
    };
    let (sw, avail) = (status_txt.width(), (area.width as usize).saturating_sub(4));
    let toast_opt = app
        .active_copy_toast()
        .filter(|s| avail >= sw + s.width() + 6)
        .map(str::to_string);
    let toast_res = toast_opt.as_ref().map_or(0, |s| s.width() + 2);
    let title_line = if avail > sw + 2 {
        let shown = truncate_str(&raw_title, avail.saturating_sub(sw + 2 + toast_res));
        Line::from(vec![
            Span::styled(format!(" {shown}"), t.title_style()),
            Span::raw("  "),
            Span::styled(status_txt, status_st),
            Span::raw(" "),
        ])
    } else {
        Line::from(Span::styled(
            format!(" {} ", truncate_str(&raw_title, avail)),
            t.title_style(),
        ))
    };
    let mut outer = primary_panel_block(app, title_line, t.bg_base);
    if let Some(toast) = toast_opt {
        outer = outer.title_top(Line::from(sfb(toast, t.accent_green)).right_aligned());
    }
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    app.hits.set_panel(PanelZone::ChatInner, inner);

    let (active_sid, is_private, ov_cnt) =
        app.active_session().map_or((String::new(), false, 0), |s| {
            (
                s.id.clone(),
                app.is_session_private(s),
                app.custom_outline_labels
                    .get(&s.id)
                    .map_or(0, std::collections::HashMap::len),
            )
        });
    let (last_msg_len, last_think_len) = app.messages.last().map_or((0, 0), |m| {
        (m.content.len(), m.thinking.as_deref().map_or(0, str::len))
    });
    let cache_key = ChatCacheKey {
        session_id: active_sid,
        chat_revision: app.chat_revision,
        message_count: app.messages.len(),
        last_msg_len,
        last_thinking_len: last_think_len,
        outline_override_count: ov_cnt,
        is_private,
        show_thinking: app.show_thinking,
        width: inner.width,
        theme_index: app.ui_settings.theme_preset.index(),
        truecolor: app.supports_truecolor(),
    };
    if app.chat_cache.key.as_ref() != Some(&cache_key) {
        let (built, outline, copy_targets) = build_chat_lines(app, inner.width);
        app.chat_cache.wrapped_height = built.len();
        app.chat_cache.lines = std::sync::Arc::from(built);
        app.chat_cache.outline = outline;
        app.chat_cache.copy_targets = copy_targets;
        app.chat_cache.key = Some(cache_key);
    }

    let base_len = app.chat_cache.lines.len();
    let (pending_lines, stop_info) = if app.is_waiting_response() {
        let (anim, stop) = build_pending_animation_lines(app, inner.width);
        (anim, stop.map(|(r, s, e)| (base_len + r, s, e)))
    } else {
        (Vec::new(), None)
    };
    let (total, view_h) = (base_len + pending_lines.len(), inner.height as usize);
    app.chat_max_scroll = total.saturating_sub(view_h);
    app.chat_scroll = if app.auto_follow_chat {
        app.chat_max_scroll
    } else {
        app.chat_scroll.min(app.chat_max_scroll)
    };
    let (scroll, view_end) = (app.chat_scroll, (app.chat_scroll + view_h).min(total));
    let visible_rect = |lo: usize, c0: u16, c1: u16| -> Option<Rect> {
        let sx = inner.x.saturating_add(c0);
        let rw = c1.saturating_sub(c0);
        (lo >= scroll && lo < view_end && sx < inner.right() && rw > 0).then(|| {
            Rect::new(
                sx,
                inner.y + (lo - scroll) as u16,
                rw.min(inner.right() - sx),
                1,
            )
        })
    };
    for tgt in &app.chat_cache.copy_targets {
        if let Some(r) = visible_rect(tgt.line_offset, tgt.col_start, tgt.col_end) {
            app.hits
                .chat_copy_buttons
                .push((r, tgt.raw_text.clone(), tgt.toast_label));
        }
    }
    if let Some((al, s0, s1)) = stop_info
        && let Some(r) = visible_rect(al, s0, s1)
    {
        app.hits
            .register(HitLayer::Chrome, r, UiHitAction::StopActiveTurn);
    }

    app.last_rendered_chat_base = std::sync::Arc::clone(&app.chat_cache.lines);
    app.last_rendered_pending_lines = pending_lines;
    apply_aged_paper_scroll_force(frame, area, paper, scroll);
    let slice: Vec<_> = (scroll..view_end)
        .filter_map(|i| {
            app.last_rendered_chat_base
                .get(i)
                .or_else(|| {
                    app.last_rendered_pending_lines
                        .get(i.saturating_sub(base_len))
                })
                .cloned()
        })
        .collect();
    let visible = app
        .chat_selection
        .filter(|s| s.is_non_empty())
        .map_or(slice.clone(), |sel| {
            highlight_selected_lines(&slice, scroll, sel, inner.width, t)
        });
    frame.render_widget(Paragraph::new(visible), inner);
}

fn highlight_selected_lines(
    lines: &[Line<'static>],
    base_off: usize,
    sel: ChatSelection,
    max_w: u16,
    t: Theme,
) -> Vec<Line<'static>> {
    let (start, end) = sel.ordered();
    lines
        .iter()
        .enumerate()
        .map(|(rel, line)| {
            let idx = base_off + rel;
            if idx < start.line || idx > end.line {
                return line.clone();
            }
            let c0 = if idx == start.line { start.col } else { 0 };
            let c1 = if idx == end.line { end.col } else { max_w };
            if c0 >= c1 {
                return line.clone();
            }
            let (mut run, mut col) = (SpanRun::new(Vec::new()), 0u16);
            for span in &line.spans {
                for ch in span.content.chars() {
                    let cw = ch.width().unwrap_or(0) as u16;
                    let in_sel = col.saturating_add(cw.max(1)) > c0 && col < c1;
                    let st = if in_sel {
                        span.style.fg(t.selection_fg).bg(t.selection_bg)
                    } else {
                        span.style
                    };
                    run.push(ch, st);
                    col = col.saturating_add(cw);
                }
            }
            Line::from(run.finish())
        })
        .collect()
}

fn render_composer_section(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    app.hits.set_panel(PanelZone::Composer, area);
    let t = app.theme;
    let focused = matches!(app.modal, ModalState::None) && !app.sidebar_search_active;
    let card = Block::default()
        .borders(Borders::ALL)
        .border_type(panel_border_type(app))
        .border_style(if focused || app.is_aged_paper_theme() {
            t.input_border_style()
        } else {
            t.border_style()
        })
        .padding(Padding::horizontal(1))
        .style(optional_panel_style(app, t.bg_panel));
    let inner = card.inner(area);
    frame.render_widget(card, area);
    if inner.width < 4 || inner.height == 0 {
        return;
    }
    if inner.height < 3 {
        return render_input_editor(frame, app, inner, paper);
    }

    let parts = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .split(inner);
    render_input_editor(frame, app, parts[0], paper);
    let div_st = if paper.textured {
        sty(t.border_dim)
    } else {
        sty_bg(t.border_dim, t.bg_panel)
    };
    frame.render_widget(
        Paragraph::new(Span::styled("─".repeat(parts[1].width as usize), div_st)),
        parts[1],
    );
    render_composer_status_line(frame, app, parts[2]);
}

fn render_input_editor(
    frame: &mut Frame,
    app: &mut App,
    input_inner: Rect,
    paper: &mut PaperRenderContext,
) {
    let t = app.theme;
    let prompt_st = sty_bold(t.accent_brand);
    let focused = matches!(app.modal, ModalState::None) && !app.sidebar_search_active;
    let blink = focused && app.cursor_blink_visible();

    let editor_rect = if input_inner.width >= 14 && input_inner.height >= 1 {
        let pw = "[ + ]".width() as u16;
        let pr = Rect::new(input_inner.right().saturating_sub(pw), input_inner.y, pw, 1);
        app.hits
            .register(HitLayer::Base, pr, UiHitAction::UploadFile);
        let active = app.is_file_dialog_open();
        let br_st = opt_bg(
            sty(if active { t.accent_amber } else { t.border_dim }),
            t.bg_panel,
            paper.textured,
        );
        let pl_st = opt_bg(
            sty_bold(if active {
                t.accent_amber
            } else {
                t.accent_brand
            }),
            t.bg_panel,
            paper.textured,
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("[", br_st),
                Span::styled(" + ", pl_st),
                Span::styled("]", br_st),
            ])),
            pr,
        );
        Rect::new(
            input_inner.x,
            input_inner.y,
            input_inner.width.saturating_sub(pw + 1).max(4),
            input_inner.height,
        )
    } else {
        input_inner
    };

    let wrap_w = editor_rect.width.saturating_sub(3).max(1) as usize;
    app.composer_wrap_width = wrap_w;
    app.hits.set_panel(PanelZone::ComposerEditor, editor_rect);

    if app.input.text.is_empty() {
        app.composer_scroll_y = 0;
        app.hits.composer_scroll_y = 0;
        let cg = if !blink {
            " "
        } else if app.overwrite_mode {
            "█"
        } else {
            "▁"
        };
        let hint = truncate_str(
            " 输入消息、键入 / 唤出指令提醒（如 /todo）或点 [+] 上传 · Shift+Enter 换行",
            editor_rect.width.saturating_sub(3) as usize,
        );
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("❯ ", prompt_st),
                Span::styled(cg, prompt_st),
                sf(hint, t.fg_muted),
            ])),
            editor_rect,
        );
        if focused && editor_rect.width > 2 && editor_rect.height >= 1 {
            let pos = (editor_rect.x + 2, editor_rect.y);
            frame.set_cursor_position(pos);
            paper.cursor_pos = Some(pos);
        }
        return;
    }

    let layout = app.input.visual_layout(wrap_w);
    let vis_h = editor_rect.height.max(1) as usize;
    let mut scroll_y = app
        .composer_scroll_y
        .min(layout.rows.len().saturating_sub(vis_h));
    if layout.cursor_row < scroll_y {
        scroll_y = layout.cursor_row;
    } else if layout.cursor_row >= scroll_y + vis_h {
        scroll_y = layout.cursor_row + 1 - vis_h;
    }
    app.composer_scroll_y = scroll_y;
    app.hits.composer_scroll_y = scroll_y;

    let (base_st, sel_st) = (sty(t.fg_primary), sty_bg(t.selection_fg, t.selection_bg));
    let sel_range = app.composer_selected_range();
    let mut rendered = Vec::with_capacity(vis_h);

    for (idx, vrow) in layout.rows.iter().enumerate().skip(scroll_y).take(vis_h) {
        let pfx = if idx == 0 {
            Span::styled("❯ ", prompt_st)
        } else {
            Span::raw("  ")
        };
        let (mut run, mut cur_on_ch) = (SpanRun::new(vec![pfx]), false);
        for vc in &vrow.chars {
            let is_sel = sel_range.is_some_and(|(s, e)| vc.char_idx >= s && vc.char_idx < e);
            let is_cur = sel_range.is_none()
                && focused
                && idx == layout.cursor_row
                && vc.char_idx == app.input.char_cursor;
            cur_on_ch |= is_cur;
            let st = if is_sel {
                sel_st
            } else if is_cur && blink {
                if app.overwrite_mode {
                    sty_bg_bold(t.bg_panel, t.accent_brand)
                } else {
                    sty_bold(t.accent_brand).add_modifier(Modifier::UNDERLINED)
                }
            } else {
                base_st
            };
            run.push(vc.ch, st);
        }
        let mut spans = run.finish();

        if let Some((s, e)) = sel_range {
            if !vrow.soft_wrapped
                && vrow.end_char_idx >= s
                && vrow.end_char_idx < e
                && 2 + vrow.width < editor_rect.width as usize
            {
                spans.push(Span::styled(" ", sel_st));
            }
        } else if focused
            && idx == layout.cursor_row
            && !cur_on_ch
            && blink
            && 2 + vrow.width < editor_rect.width as usize
        {
            spans.push(Span::styled(
                if app.overwrite_mode { "█" } else { "▁" },
                prompt_st,
            ));
        }
        rendered.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(rendered), editor_rect);

    if focused && editor_rect.width > 2 && editor_rect.height >= 1 {
        let cx = editor_rect
            .x
            .saturating_add(2 + layout.cursor_col as u16)
            .min(editor_rect.right().saturating_sub(1));
        let cy = editor_rect
            .y
            .saturating_add(layout.cursor_row.saturating_sub(scroll_y) as u16)
            .min(editor_rect.bottom().saturating_sub(1));
        frame.set_cursor_position((cx, cy));
        paper.cursor_pos = Some((cx, cy));
    }
}

/// Renders the composer bottom status strip (strictly without `AntigravityCli` or uppercase `Token`).
fn render_composer_status_line(frame: &mut Frame, app: &mut App, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let t = app.theme;
    let (full_mode, short_mode) = (
        format!("[模式: {}]", app.exec_mode.label()),
        format!("[{}]", app.exec_mode.label()),
    );
    let model_full_w = app.model_name.width() as u16;
    let speed_val = format_token_speed(app.token_speed_tps);
    let speed_fg = if app.token_speed_tps.is_some() {
        t.accent_amber
    } else {
        t.fg_muted
    };
    let (ctx_ratio, _) = app.context_window_progress();
    let ctx_pct = (ctx_ratio * 100.0).clamp(0.0, 100.0).round() as u64;
    let ctx_pct_str = format!("{ctx_pct}%");
    let ctx_fg = if ctx_pct >= 85 {
        t.accent_red
    } else if ctx_pct >= 65 {
        t.accent_amber
    } else {
        t.accent_brand
    };

    let build_prefix = |bar_len: usize, ctx_gap: &str, sep: &str, inc_ctx: bool, inc_rst: bool| {
        let filled = ((ctx_ratio * bar_len as f64).round() as usize)
            .max(usize::from(app.context_tokens > 0))
            .min(bar_len);
        let (q5, qw) = (
            app.quota.format_5h(&app.model_name, inc_rst),
            app.quota.format_weekly(&app.model_name, inc_rst),
        );
        let (c5, cw) = (quota_text_color(&q5, &t), quota_text_color(&qw, &t));
        let mut s = vec![Span::raw(" ")];
        if inc_ctx {
            s.push(sf("上下文 ", t.fg_muted));
        }
        if filled > 0 {
            s.push(sf("█".repeat(filled), ctx_fg));
        }
        if bar_len > filled {
            s.push(sf("░".repeat(bar_len - filled), t.border_dim));
        }
        if !ctx_gap.is_empty() {
            s.push(Span::raw(ctx_gap.to_string()));
        }
        s.extend([
            sf(ctx_pct_str.clone(), t.fg_secondary),
            Span::raw(" "),
            sf(speed_val.clone(), speed_fg),
            sf(sep.to_string(), t.border_dim),
            sf("5h余：", t.fg_muted),
            sf(q5, c5),
            sf(sep.to_string(), t.border_dim),
            sf("周余: ", t.fg_muted),
            sf(qw, cw),
            sf(sep.to_string(), t.border_dim),
        ]);
        s
    };

    #[rustfmt::skip]
    const TIERS: &[(usize, &str, &str, bool, bool, bool, usize)] = &[
        (6, " ", " | ", true, true, false, usize::MAX), (6, " ", " | ", false, true, false, usize::MAX),
        (5, " ", " | ", false, true, false, usize::MAX), (4, " ", "│", false, true, true, usize::MAX),
        (3, "", "│", false, true, true, usize::MAX), (3, "", "│", false, true, true, 12),
        (4, " ", "│", false, false, true, 12), (3, "", "│", false, false, true, 8),
    ];
    let (mut spans, mut prefix_w, mut mode_lbl, mut mode_gap) =
        (Vec::new(), 0u16, full_mode.clone(), "  ");
    for (idx, &(bar_len, ctx_gap, sep, inc_ctx, inc_rst, compact, min_mc)) in
        TIERS.iter().enumerate()
    {
        let (ml, mg) = if compact {
            (&short_mode, " ")
        } else {
            (&full_mode, "  ")
        };
        let req_mw = (model_full_w as usize).min(min_mc) as u16;
        let cand = build_prefix(bar_len, ctx_gap, sep, inc_ctx, inc_rst);
        let cw: u16 = cand.iter().map(|s| s.content.width() as u16).sum();
        if cw + req_mw + mg.len() as u16 + ml.width() as u16 <= area.width || idx + 1 == TIERS.len()
        {
            (spans, prefix_w, mode_lbl, mode_gap) = (cand, cw, ml.clone(), mg);
            break;
        }
    }

    let (mode_w, gap_w, rem) = (
        mode_lbl.width() as u16,
        mode_gap.len() as u16,
        area.width.saturating_sub(prefix_w),
    );
    let show_mode = rem >= mode_w + gap_w + 4;
    let avail_m = if show_mode { rem - mode_w - gap_w } else { rem };
    let model_disp = if crate::sessions::is_orchestrator_model(&app.model_name)
        && let (_, Some(tier)) =
            crate::sessions::split_model_and_tier(&app.orchestrator_config.planner)
        && (app.model_name.width() + 3 + tier.width()) <= avail_m as usize
    {
        format!("{} · {tier}", app.model_name)
    } else {
        truncate_str(&app.model_name, avail_m as usize)
    };
    let model_w = model_disp.width() as u16;
    if avail_m > 0 && model_w > 0 {
        app.hits.register(
            HitLayer::Base,
            Rect::new(area.x + prefix_w, area.y, model_w, 1),
            UiHitAction::OpenModelPicker,
        );
    }
    spans.push(sfb(model_disp, t.accent_soft));
    if show_mode && area.x + prefix_w + model_w + gap_w + mode_w <= area.right() {
        let fg = match app.exec_mode {
            crate::sessions::ExecutionMode::Auto => t.accent_green,
            crate::sessions::ExecutionMode::AcceptEdits => t.accent_brand,
            crate::sessions::ExecutionMode::Plan => t.accent_amber,
        };
        spans.extend([Span::raw(mode_gap), sfb(mode_lbl, fg)]);
        app.hits.register(
            HitLayer::Base,
            Rect::new(area.x + prefix_w + model_w + gap_w, area.y, mode_w, 1),
            UiHitAction::ToggleExecMode,
        );
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn build_chat_lines(
    app: &App,
    width: u16,
) -> (Vec<Line<'static>>, Vec<OutlineEntry>, Vec<CopyTarget>) {
    let (t, mut lines, mut outline, mut copies) = (app.theme, Vec::new(), Vec::new(), Vec::new());
    let mut turn_idx = 0usize;
    for (idx, msg) in app.messages.iter().enumerate() {
        let msg_start = lines.len();
        if matches!(msg.role, MessageRole::User) {
            let reply = app.messages[idx + 1..]
                .iter()
                .take_while(|m| !matches!(m.role, MessageRole::User))
                .find(|m| matches!(m.role, MessageRole::Assistant))
                .map(|m| m.content.as_str());
            let summary = app
                .custom_outline_label_for_active(turn_idx)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    crate::markdown::summarize_turn_for_outline(&msg.content, reply, 20)
                });
            turn_idx += 1;
            outline.push(OutlineEntry {
                summary,
                line_offset: msg_start,
            });
        }

        let avatar = crate::avatars::role_pixel_avatar_centered_on(
            msg.role,
            t.bg_base,
            app.is_aged_paper_textured(),
        );
        let center_off = lines.len() + 1;
        let mut center = avatar[1].clone();
        center.push(Span::raw("  "));
        center.push(sf(msg.timestamp.clone(), t.fg_muted));

        const COPY_BTN: &str = "[⧉ ]";
        if matches!(msg.role, MessageRole::User | MessageRole::Assistant)
            && !msg.content.trim().is_empty()
        {
            let hw: usize = center.iter().map(|s| s.content.width()).sum();
            let bw = COPY_BTN.width();
            if hw + 2 + bw <= width as usize {
                center.push(Span::raw("  "));
                center.push(sf(COPY_BTN, t.accent_soft));
                let toast_label = if matches!(msg.role, MessageRole::User) {
                    "已复制提问内容"
                } else {
                    "已复制纯文本全文"
                };
                copies.push(CopyTarget {
                    line_offset: center_off,
                    col_start: (hw + 2) as u16,
                    col_end: (hw + 2 + bw) as u16,
                    raw_text: crate::markdown::markdown_to_plain_text(&msg.content),
                    toast_label,
                });
            }
        }
        lines.extend([
            Line::from(avatar[0].clone()),
            Line::from(center),
            Line::from(avatar[2].clone()),
        ]);

        if app.show_thinking
            && let Some(thinking) = &msg.thinking
        {
            let mut tl = vec![Line::from(Span::styled(
                "  ▾ 思考过程 (Ctrl+T 隐藏)",
                sty(t.fg_muted).add_modifier(Modifier::ITALIC),
            ))];
            tl.extend(
                thinking
                    .lines()
                    .map(|l| Line::from(sf(format!("    │ {l}"), t.fg_muted))),
            );
            lines.extend(crate::markdown::wrap_styled_lines(
                tl,
                width.max(1) as usize,
            ));
        }

        if !msg.content.trim().is_empty() {
            let base = lines.len();
            let (md_lines, cbs) =
                crate::markdown::render_markdown_with_meta(&msg.content, width, t);
            copies.extend(cbs.into_iter().map(|cb| CopyTarget {
                line_offset: base + cb.line_offset,
                col_start: cb.col_start,
                col_end: cb.col_end,
                raw_text: cb.raw_code,
                toast_label: "已复制纯代码",
            }));
            lines.extend(md_lines);
        }
        lines.push(Line::default());
    }
    (lines, outline, copies)
}

fn build_pending_animation_lines(
    app: &App,
    width: u16,
) -> (Vec<Line<'static>>, Option<(usize, u16, u16)>) {
    let (t, tick) = (app.theme, app.anim_frame());
    let spin = SPINNER[tick % SPINNER.len()];
    let (track, cycle) = (16isize, 30isize);
    let phase = (tick as isize) % cycle;
    let head = if phase < track { phase } else { cycle - phase };

    let mut orbit = vec![sf(" [", t.border_dim)];
    orbit.extend((0..track).map(|i| match (i - head).abs() {
        0 => sfb("✦", t.accent_brand),
        1 => sf("═", t.accent_amber),
        2 => sf("─", t.accent_soft),
        _ => sf("·", t.border_dim),
    }));
    orbit.push(sf("] ", t.border_dim));

    let avatar = crate::avatars::role_pixel_avatar_centered_on(
        MessageRole::Assistant,
        t.bg_base,
        app.is_aged_paper_textured(),
    );
    let mut center = avatar[1].clone();
    center.extend([Span::raw("  "), sfb(spin, t.accent_brand)]);
    center.extend(orbit);
    center.push(sf(format!("{}s", app.waiting_elapsed_secs()), t.fg_muted));

    const STOP_LBL: &str = "[停止 ^X]";
    let (pw, sw) = (
        center.iter().map(|s| s.content.width()).sum::<usize>(),
        STOP_LBL.width(),
    );
    let stop_info = (pw + 2 + sw <= width as usize).then(|| {
        center.extend([Span::raw("  "), sfb(STOP_LBL, t.accent_red)]);
        (1, (pw + 2) as u16, (pw + 2 + sw) as u16)
    });

    let act = &app.live_turn_activity;
    let box_w = (width as usize)
        .saturating_sub(2)
        .clamp(24, 72)
        .min(width.max(1) as usize);
    let full_pfx = if act.total_tool_count > 0 {
        format!("╭─ ✦ 执行步骤 · 共 {} 步 ", act.total_tool_count)
    } else {
        "╭─ ✦ 执行步骤 · 实时轨迹 ".into()
    };
    let top_pfx = if box_w >= full_pfx.width() + 2 {
        full_pfx
    } else {
        "╭─ ✦ 执行步骤 ".into()
    };
    let top_bar = format!(
        "  {top_pfx}{}╮",
        "─".repeat(box_w.saturating_sub(top_pfx.width() + 1))
    );
    let bot_bar = format!("  ╰{}╯", "─".repeat(box_w.saturating_sub(2)));
    let inner_w = box_w.saturating_sub(4).max(8);

    let mut raw = vec![
        Line::from(avatar[0].clone()),
        Line::from(center),
        Line::from(avatar[2].clone()),
        Line::from(sf(top_bar, t.border_dim)),
    ];

    let push_boxed = |rows: &mut Vec<Line<'static>>,
                      cont_indent: usize,
                      segs: &[(String, Style)]| {
        let ind = cont_indent.min(inner_w.saturating_sub(4));
        let (mut cur, mut cw, mut lidx) = (Vec::new(), 0usize, 0usize);
        let flush = |rows: &mut Vec<Line<'static>>, spans: &mut Vec<Span<'static>>, used: usize| {
            let mut full = vec![sf("  │ ", t.border_dim)];
            full.append(spans);
            if inner_w > used {
                full.push(Span::raw(" ".repeat(inner_w - used)));
            }
            full.push(sf(" │", t.border_dim));
            rows.push(Line::from(full));
        };
        let next_row = |rows: &mut Vec<Line<'static>>,
                        cur: &mut Vec<Span<'static>>,
                        cw: &mut usize,
                        lidx: &mut usize| {
            flush(rows, cur, *cw);
            *lidx += 1;
            *cw = ind;
            if ind > 0 {
                cur.push(Span::raw(" ".repeat(ind)));
            }
        };
        for (txt, st) in segs {
            let mut buf = String::new();
            for ch in txt.chars() {
                let w = ch.width().unwrap_or(0);
                if ch == '\n' || (cw + w > inner_w && (cw > ind || (lidx == 0 && cw > 0))) {
                    if !buf.is_empty() {
                        cur.push(Span::styled(std::mem::take(&mut buf), *st));
                    }
                    next_row(rows, &mut cur, &mut cw, &mut lidx);
                    if ch == '\n' {
                        continue;
                    }
                }
                buf.push(ch);
                cw += w;
            }
            if !buf.is_empty() {
                cur.push(Span::styled(buf, *st));
            }
        }
        if !cur.is_empty() || lidx == 0 {
            flush(rows, &mut cur, cw);
        }
    };

    #[rustfmt::skip]
    let state_icon = |st: LiveStepState, run_fg: Color| -> (String, Style) {
        match st {
            LiveStepState::Done => ("✓ ".into(), sty_bold(t.accent_green)),
            LiveStepState::Running => (format!("{spin} "), sty_bold(run_fg)),
            LiveStepState::Pending => ("○ ".into(), sty(t.fg_muted)),
            LiveStepState::Failed => ("✗ ".into(), sty_bold(t.accent_red)),
            LiveStepState::Skipped => ("– ".into(), sty(t.fg_muted)),
        }
    };

    if !act.checklist.is_empty() {
        for item in &act.checklist {
            let (ic, ic_st) = state_icon(item.state, t.accent_brand);
            let ttl_st = match item.state {
                LiveStepState::Done | LiveStepState::Skipped => sty(t.fg_muted),
                LiveStepState::Running => sty_bold(t.fg_primary),
                LiveStepState::Failed => sty(t.accent_red),
                LiveStepState::Pending => sty(t.fg_secondary),
            };
            push_boxed(&mut raw, 2, &[(ic, ic_st), (item.title.clone(), ttl_st)]);
        }
        if !act.tool_steps.is_empty() {
            push_boxed(&mut raw, 0, &[("─".repeat(inner_w), sty(t.border_dim))]);
        }
    }
    if !act.tool_steps.is_empty() {
        if act.total_tool_count > act.tool_steps.len() {
            let hidden = act.total_tool_count - act.tool_steps.len();
            push_boxed(
                &mut raw,
                2,
                &[(format!("… 已折叠更早的 {hidden} 个步骤"), sty(t.fg_muted))],
            );
        }
        for step in &act.tool_steps {
            let (ic, ic_st) = state_icon(step.state, t.accent_amber);
            let mut segs = vec![
                (ic, ic_st),
                (step.tool_label.clone(), sty_bold(t.accent_amber)),
            ];
            if !step.detail.is_empty() {
                segs.extend([
                    (" ".into(), Style::default()),
                    (step.detail.clone(), sty(t.fg_primary)),
                ]);
            }
            if let Some(note) = &step.result_note {
                let fg = if step.state == LiveStepState::Failed {
                    t.accent_red
                } else {
                    t.fg_muted
                };
                segs.push((format!(" · {note}"), sty(fg)));
            }
            push_boxed(&mut raw, 2, &segs);
        }
    }
    let mut push_kv = |ind: usize, k: &str, kf: Color, v: String, vf: Color| {
        push_boxed(&mut raw, ind, &[(k.into(), sty_bold(kf)), (v, sty(vf))]);
    };
    if !act.subagent_notes.is_empty() {
        push_kv(
            10,
            "子智能体：",
            t.accent_soft,
            act.subagent_notes.join("、"),
            t.fg_secondary,
        );
    }
    if !act.latest_commentary.is_empty() {
        push_kv(
            6,
            "进展：",
            t.accent_brand,
            act.latest_commentary.clone(),
            t.fg_primary,
        );
    }
    if act.checklist.is_empty() && act.tool_steps.is_empty() && act.latest_commentary.is_empty() {
        push_kv(
            6,
            "状态：",
            t.accent_amber,
            app.current_waiting_status(),
            t.fg_primary,
        );
    }
    if app.ui_settings.show_help_tips && !act.latest_thinking.is_empty() {
        push_kv(
            6,
            "思考：",
            t.fg_muted,
            act.latest_thinking.clone(),
            t.fg_secondary,
        );
    }

    raw.extend([Line::from(sf(bot_bar, t.border_dim)), Line::default()]);
    (
        crate::markdown::wrap_styled_lines(raw, width.max(1) as usize),
        stop_info,
    )
}

pub(super) fn wrap_plain_width(text: &str, max_w: usize) -> Vec<String> {
    if max_w == 0 {
        return vec![String::new()];
    }
    let (mut rows, mut cur, mut cw) = (Vec::new(), String::new(), 0usize);
    for ch in text.chars() {
        if ch == '\n' {
            rows.push(std::mem::take(&mut cur));
            cw = 0;
            continue;
        }
        let w = ch.width().unwrap_or(0);
        if cw + w > max_w && !cur.is_empty() {
            rows.push(std::mem::take(&mut cur));
            cw = 0;
        }
        cur.push(ch);
        cw += w;
    }
    if !cur.is_empty() || rows.is_empty() {
        rows.push(cur);
    }
    rows
}

#[rustfmt::skip]
pub(super) fn render_slash_command_popup(frame: &mut Frame, app: &mut App) {
    let Some(comp) = app.hits.panel(PanelZone::Composer) else { return; };
    let t = app.theme;
    let make_block = |title: String, title_fg: Color| {
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(sty(t.border_accent))
            .title(spb(title, title_fg, t.bg_panel))
            .padding(Padding::horizontal(1))
            .style(Style::new().bg(t.bg_panel))
    };

    match app.slash_popup_state() {
        SlashPopupState::Hidden => {}
        SlashPopupState::UsageHint { cmd_usage, badge, summary } => {
            if comp.y < 4 || comp.width < 20 { return; }
            let area = Rect::new(comp.x, comp.y - 3, comp.width, 3);
            prepare_overlay_area(frame.buffer_mut(), area, t.bg_panel);
            let blk = make_block(" / 参数提示 (Enter执行 · Esc收起) ".into(), t.accent_amber);
            let inner = blk.inner(area);
            frame.render_widget(blk, area);
            app.hits.set_panel(PanelZone::SlashPopup, area);
            if inner.width > 0 && inner.height > 0 {
                let line = clip_line_to_width(&Line::from(vec![
                    sp("💡 ", t.accent_amber, t.bg_panel),
                    spb(cmd_usage, t.accent_brand, t.bg_panel),
                    sp(format!("  {badge}  "), t.accent_amber, t.bg_panel),
                    sp(summary, t.fg_secondary, t.bg_panel),
                ]), inner.width as usize);
                frame.render_widget(Paragraph::new(line), inner);
            }
        }
        SlashPopupState::CandidateList { items, is_subarg } => {
            if items.is_empty() || comp.y < 5 || comp.width < 24 { return; }
            let vis = items.len().min(8usize.min(comp.y.saturating_sub(4) as usize).max(1));
            app.slash_selected = app.slash_selected.min(items.len() - 1);
            if app.slash_selected < app.slash_scroll {
                app.slash_scroll = app.slash_selected;
            } else if app.slash_selected >= app.slash_scroll + vis {
                app.slash_scroll = app.slash_selected + 1 - vis;
            }
            app.slash_scroll = app.slash_scroll.min(items.len().saturating_sub(vis));

            let h = vis as u16 + 2;
            let area = Rect::new(comp.x, comp.y - h, comp.width, h);
            prepare_overlay_area(frame.buffer_mut(), area, t.bg_panel);
            let (hdr, hint) = if is_subarg {
                ("后续参数", "↑↓选择 · Tab/Enter确认 · Esc收起")
            } else {
                ("指令与技能", "↑↓选择 · Tab补全 · Enter执行 · Esc收起")
            };
            let title = format!(" / {hdr} ({}/{})  {hint} ", app.slash_selected + 1, items.len());
            let blk = make_block(truncate_str(&title, comp.width.saturating_sub(2) as usize), t.accent_brand);
            let inner = blk.inner(area);
            frame.render_widget(blk, area);
            app.hits.set_panel(PanelZone::SlashPopup, area);
            if inner.width == 0 || inner.height == 0 { return; }

            let has_sb = items.len() > vis && inner.width > 4;
            let list_w = if has_sb { inner.width.saturating_sub(1) } else { inner.width };
            let (row_w, cmd_w, badge_w) = (list_w as usize, 26usize.clamp(16, ((list_w as usize) / 2).max(16)), 7usize);
            let end = (app.slash_scroll + vis).min(items.len());

            let mut rows = Vec::with_capacity(vis);
            for (off, item) in items[app.slash_scroll..end].iter().enumerate() {
                let idx = app.slash_scroll + off;
                let sel = idx == app.slash_selected;
                let bg = if sel { t.bg_highlight } else { t.bg_panel };
                let ry = inner.y.saturating_add(off as u16);
                if ry < inner.bottom() {
                    let hr = Rect::new(area.x + 1, ry, list_w.saturating_add(2).min(area.width.saturating_sub(2)), 1);
                    app.hits.register(HitLayer::Chrome, hr, UiHitAction::SlashSuggestion(idx));
                }
                let mut parts = vec![item.display_cmd.as_str()];
                if !item.alias_hint.is_empty() { parts.push(item.alias_hint.as_str()); }
                if !item.arg_hint.is_empty() { parts.push(item.arg_hint.as_str()); }
                let left = pad_or_truncate(&format!("{}{}", if sel { "▸ " } else { "  " }, parts.join(" ")), cmd_w);
                let left_st = if sel { sty_bg_bold(t.accent_brand, bg) } else { sty_bg(t.fg_primary, bg) };
                let badge_fg = match item.source {
                    SlashCommandSource::Local => t.accent_green,
                    SlashCommandSource::Agy => t.accent_soft,
                    SlashCommandSource::Skill => t.accent_amber,
                };
                let rem = row_w.saturating_sub(cmd_w + badge_w + 1);
                let desc = if rem > 0 { pad_or_truncate(&item.summary, rem) } else { String::new() };
                rows.push(clip_line_to_width(&Line::from(vec![
                    Span::styled(left, left_st),
                    pad_sp(1, bg),
                    sp(pad_or_truncate(item.source.badge(), badge_w), badge_fg, bg),
                    sp(desc, if sel { t.fg_primary } else { t.fg_secondary }, bg),
                ]), row_w));
            }
            frame.render_widget(Paragraph::new(rows), Rect::new(inner.x, inner.y, list_w, vis as u16));
            if has_sb {
                render_vertical_scrollbar(frame, t, Rect::new(inner.right() - 1, inner.y, 1, vis as u16), items.len() - vis, app.slash_scroll);
            }
        }
    }
}
