use super::*;

pub(super) fn render_center_column(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    bottom_h: u16,
    paper: &mut PaperRenderContext,
) {
    let center_rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(5),           // Conversation stream
            Constraint::Length(bottom_h), // Outer box matching `TODO` height
        ])
        .split(area);

    render_chat(frame, app, center_rows[0], paper);
    render_composer_section(frame, app, center_rows[1], paper);
}

fn render_chat(frame: &mut Frame, app: &mut App, area: Rect, paper: &mut PaperRenderContext) {
    let raw_title = app.active_session_title();
    let (status_text, status_style) = if app
        .active_session()
        .is_some_and(|s| app.has_pending_question_for_session(&s.id))
    {
        (
            "● Waiting".to_string(),
            Style::default()
                .fg(app.theme.accent_amber)
                .add_modifier(Modifier::BOLD),
        )
    } else if app.is_waiting_response() {
        let spin = SIDEBAR_SPINNER[app.global_spinner_frame() % SIDEBAR_SPINNER.len()];
        (
            format!("{spin} Working"),
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (
            "· Idle".to_string(),
            Style::default().fg(app.theme.fg_muted),
        )
    };

    let status_w = status_text.width();
    let avail = (area.width as usize).saturating_sub(4);
    let toast_opt = app
        .active_copy_toast()
        .filter(|t| avail >= status_w + t.width() + 6)
        .map(str::to_string);
    let toast_reserve = toast_opt.as_ref().map_or(0, |t| t.width() + 2);
    let title_line = if avail > status_w + 2 {
        let max_title_w = avail.saturating_sub(status_w + 2 + toast_reserve);
        let shown_title = truncate_str(&raw_title, max_title_w);
        Line::from(vec![
            Span::styled(format!(" {shown_title}"), app.theme.title_style()),
            Span::raw("  "),
            Span::styled(status_text, status_style),
            Span::raw(" "),
        ])
    } else {
        Line::from(Span::styled(
            format!(" {} ", truncate_str(&raw_title, avail)),
            app.theme.title_style(),
        ))
    };

    let mut outer = primary_panel_block(app, title_line, app.theme.bg_base);
    if let Some(toast) = toast_opt {
        outer = outer.title_top(
            Line::from(Span::styled(
                toast,
                Style::default()
                    .fg(app.theme.accent_green)
                    .add_modifier(Modifier::BOLD),
            ))
            .right_aligned(),
        );
    }
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    app.hits.chat_inner = Some(inner);

    let (active_session_id, active_is_private, outline_override_count) = match app.active_session()
    {
        Some(s) => {
            let overrides = app
                .custom_outline_labels
                .get(&s.id)
                .map_or(0, std::collections::HashMap::len);
            (s.id.clone(), app.is_session_private(s), overrides)
        }
        None => (String::new(), false, 0),
    };
    let (last_msg_len, last_thinking_len) = match app.messages.last() {
        Some(last) => (
            last.content.len(),
            last.thinking.as_deref().map_or(0, str::len),
        ),
        None => (0, 0),
    };
    let cache_key = ChatCacheKey {
        session_id: active_session_id,
        chat_revision: app.chat_revision,
        message_count: app.messages.len(),
        last_msg_len,
        last_thinking_len,
        outline_override_count,
        is_private: active_is_private,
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
    let (pending_lines, pending_stop_info) = if app.is_waiting_response() {
        let (anim_lines, stop_info) = build_pending_animation_lines(app, inner.width);
        let mapped = stop_info.map(|loc| (base_len + loc.rel_row, (loc.col_start, loc.col_end)));
        (anim_lines, mapped)
    } else {
        (Vec::new(), None)
    };

    let total_lines = base_len.saturating_add(pending_lines.len());
    let view_h = inner.height as usize;
    let max_scroll = total_lines.saturating_sub(view_h);
    app.chat_max_scroll = max_scroll;
    if app.auto_follow_chat {
        app.chat_scroll = max_scroll;
    } else {
        app.chat_scroll = app.chat_scroll.min(max_scroll);
    }

    // Record screen-space clickable `[⧉ ]`, `[复制代码]`, and `[停止 ^X]` rects for visible lines
    let scroll = app.chat_scroll;
    let view_end = scroll.saturating_add(view_h).min(total_lines);
    for target in &app.chat_cache.copy_targets {
        if target.line_offset >= scroll && target.line_offset < view_end {
            let screen_y = inner.y + (target.line_offset - scroll) as u16;
            let screen_x = inner.x.saturating_add(target.col_start);
            let raw_w = target.col_end.saturating_sub(target.col_start);
            if screen_x < inner.right() && raw_w > 0 {
                let w = raw_w.min(inner.right() - screen_x);
                app.hits.chat_copy_buttons.push((
                    Rect {
                        x: screen_x,
                        y: screen_y,
                        width: w,
                        height: 1,
                    },
                    target.raw_text.clone(),
                    target.toast_label,
                ));
            }
        }
    }
    if let Some((anim_line, (s_start, s_end))) = pending_stop_info
        && anim_line >= scroll
        && anim_line < view_end
    {
        let screen_y = inner.y + (anim_line - scroll) as u16;
        let screen_x = inner.x.saturating_add(s_start);
        let raw_w = s_end.saturating_sub(s_start);
        if screen_x < inner.right() && raw_w > 0 {
            app.hits.stop_turn_btn = Some(Rect {
                x: screen_x,
                y: screen_y,
                width: raw_w.min(inner.right() - screen_x),
                height: 1,
            });
        }
    }

    // Zero-copy O(1) Arc handle update + tiny pending tail for drag selection & copy.
    app.last_rendered_chat_base = std::sync::Arc::clone(&app.chat_cache.lines);
    app.last_rendered_pending_lines = pending_lines;

    if paper.textured {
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
                app.chat_scroll,
            );
            paper.scroll_regions.push((border_inner, app.chat_scroll));
        }
    }

    // Viewport virtualization: only clone/highlight the <= `inner.height` visible rows!
    let mut visible_slice: Vec<Line<'static>> = Vec::with_capacity(view_end.saturating_sub(scroll));
    for doc_idx in scroll..view_end {
        if doc_idx < base_len {
            visible_slice.push(app.last_rendered_chat_base[doc_idx].clone());
        } else if let Some(pending_line) = app.last_rendered_pending_lines.get(doc_idx - base_len) {
            visible_slice.push(pending_line.clone());
        }
    }

    let visible_lines = if let Some(sel) = app.chat_selection.filter(|s| s.is_non_empty()) {
        highlight_selected_lines(&visible_slice, scroll, sel, inner.width, app.theme)
    } else {
        visible_slice
    };

    // All lines are already CJK-aware wrapped to `inner.width` and pre-sliced to viewport!
    let paragraph = Paragraph::new(visible_lines);
    frame.render_widget(paragraph, inner);
}

fn highlight_selected_lines(
    lines: &[Line<'static>],
    base_line_offset: usize,
    sel: ChatSelection,
    max_width: u16,
    theme: Theme,
) -> Vec<Line<'static>> {
    let (start, end) = sel.ordered();
    let sel_bg = theme.selection_bg;
    let sel_fg = theme.selection_fg;

    lines
        .iter()
        .enumerate()
        .map(|(rel_idx, line)| {
            let idx = base_line_offset + rel_idx;
            if idx < start.line || idx > end.line {
                return line.clone();
            }
            let c_start = if idx == start.line { start.col } else { 0 };
            let c_end = if idx == end.line { end.col } else { max_width };
            if c_start >= c_end {
                return line.clone();
            }

            let mut out_spans: Vec<Span<'static>> = Vec::new();
            let mut cur_buf = String::new();
            let mut cur_style: Option<Style> = None;
            let mut col = 0u16;

            for span in &line.spans {
                for ch in span.content.chars() {
                    let cw = ch.width().unwrap_or(0) as u16;
                    let char_end = col.saturating_add(cw.max(1));
                    let in_sel = char_end > c_start && col < c_end;
                    let st = if in_sel {
                        span.style.fg(sel_fg).bg(sel_bg)
                    } else {
                        span.style
                    };
                    if cur_style == Some(st) {
                        cur_buf.push(ch);
                    } else {
                        if let Some(prev_st) = cur_style
                            && !cur_buf.is_empty()
                        {
                            out_spans.push(Span::styled(std::mem::take(&mut cur_buf), prev_st));
                        }
                        cur_style = Some(st);
                        cur_buf.push(ch);
                    }
                    col = col.saturating_add(cw);
                }
            }
            if let Some(prev_st) = cur_style
                && !cur_buf.is_empty()
            {
                out_spans.push(Span::styled(cur_buf, prev_st));
            }
            Line::from(out_spans)
        })
        .collect()
}

/// Single card housing the input editor above a thin divider and compact status strip
/// (no double-box gray backing plate, aligned row-for-row with `TODO`).
fn render_composer_section(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    paper: &mut PaperRenderContext,
) {
    app.hits.composer_rect = Some(area);
    let focused = matches!(app.modal, ModalState::None) && !app.sidebar_search_active;
    let card = Block::default()
        .borders(Borders::ALL)
        .border_type(panel_border_type(app))
        .border_style(if focused || app.is_aged_paper_theme() {
            app.theme.input_border_style()
        } else {
            app.theme.border_style()
        })
        .padding(Padding::horizontal(1))
        .style(optional_panel_style(app, app.theme.bg_panel));

    let inner = card.inner(area);
    frame.render_widget(card, area);

    if inner.width < 4 || inner.height == 0 {
        return;
    }

    if inner.height < 3 {
        render_input_editor(frame, app, inner, paper);
        return;
    }

    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),    // Input editor on unified canvas
            Constraint::Length(1), // Subtle hairline divider
            Constraint::Length(1), // Compact quota / speed / model / mode strip
        ])
        .split(inner);

    render_input_editor(frame, app, parts[0], paper);
    let mut div_st = Style::default().fg(app.theme.border_dim);
    if !paper.textured {
        div_st = div_st.bg(app.theme.bg_panel);
    }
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
    let prompt_style = Style::default()
        .fg(app.theme.accent_brand)
        .add_modifier(Modifier::BOLD);
    let focused = matches!(app.modal, ModalState::None) && !app.sidebar_search_active;
    let blink_on = focused && app.cursor_blink_visible();
    let cursor_glyph_style = Style::default()
        .fg(app.theme.accent_brand)
        .add_modifier(Modifier::BOLD);

    let editor_rect = if input_inner.width >= 14 && input_inner.height >= 1 {
        let plus_lbl = "[ + ]";
        let plus_w = plus_lbl.width() as u16;
        let plus_rect = Rect {
            x: input_inner.right().saturating_sub(plus_w),
            y: input_inner.y,
            width: plus_w,
            height: 1,
        };
        app.hits.upload_file_btn = Some(plus_rect);
        let active = app.is_file_dialog_open();
        let mut bracket_st = Style::default().fg(if active {
            app.theme.accent_amber
        } else {
            app.theme.border_dim
        });
        let mut plus_st = Style::default()
            .fg(if active {
                app.theme.accent_amber
            } else {
                app.theme.accent_brand
            })
            .add_modifier(Modifier::BOLD);
        if !paper.textured {
            bracket_st = bracket_st.bg(app.theme.bg_panel);
            plus_st = plus_st.bg(app.theme.bg_panel);
        }
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled("[", bracket_st),
                Span::styled(" + ", plus_st),
                Span::styled("]", bracket_st),
            ])),
            plus_rect,
        );
        Rect {
            x: input_inner.x,
            y: input_inner.y,
            width: input_inner.width.saturating_sub(plus_w + 1).max(4),
            height: input_inner.height,
        }
    } else {
        input_inner
    };

    let wrap_w = editor_rect.width.saturating_sub(3).max(1) as usize;
    app.composer_wrap_width = wrap_w;
    app.hits.composer_editor_rect = Some(editor_rect);

    if app.input.text.is_empty() {
        app.composer_scroll_y = 0;
        app.hits.composer_scroll_y = 0;
        let cursor_glyph = if blink_on {
            if app.overwrite_mode { "█" } else { "▁" }
        } else {
            " "
        };
        let hint_text = truncate_str(
            " 输入消息、键入 / 唤出指令提醒（如 /todo）或点 [+] 上传 · Shift+Enter 换行",
            editor_rect.width.saturating_sub(3) as usize,
        );
        let placeholder = Line::from(vec![
            Span::styled("❯ ", prompt_style),
            Span::styled(cursor_glyph, cursor_glyph_style),
            Span::styled(hint_text, Style::default().fg(app.theme.fg_muted)),
        ]);
        frame.render_widget(Paragraph::new(placeholder), editor_rect);
        if focused && editor_rect.width > 2 && editor_rect.height >= 1 {
            let pos = (editor_rect.x + 2, editor_rect.y);
            frame.set_cursor_position(pos);
            paper.cursor_pos = Some(pos);
        }
        return;
    }

    let layout = app.input.visual_layout(wrap_w);
    let visible_h = editor_rect.height.max(1) as usize;
    let max_scroll = layout.rows.len().saturating_sub(visible_h);
    let mut scroll_y = app.composer_scroll_y.min(max_scroll);
    if layout.cursor_row < scroll_y {
        scroll_y = layout.cursor_row;
    } else if layout.cursor_row >= scroll_y + visible_h {
        scroll_y = layout.cursor_row + 1 - visible_h;
    }
    app.composer_scroll_y = scroll_y;
    app.hits.composer_scroll_y = scroll_y;

    let mut rendered_lines = Vec::with_capacity(visible_h);
    let base_style = Style::default().fg(app.theme.fg_primary);
    let sel_range = app.composer_selected_range();
    let sel_style = Style::default()
        .fg(app.theme.selection_fg)
        .bg(app.theme.selection_bg);

    for (idx, vrow) in layout
        .rows
        .iter()
        .enumerate()
        .skip(scroll_y)
        .take(visible_h)
    {
        let prefix = if idx == 0 {
            Span::styled("❯ ", prompt_style)
        } else {
            Span::raw("  ")
        };

        let mut line_spans = vec![prefix];
        let mut cursor_on_char = false;
        let mut run_text = String::new();
        let mut run_style: Option<Style> = None;

        for vc in &vrow.chars {
            let is_selected = sel_range.is_some_and(|(s, e)| vc.char_idx >= s && vc.char_idx < e);
            let is_cursor_char = sel_range.is_none()
                && focused
                && idx == layout.cursor_row
                && vc.char_idx == app.input.char_cursor;
            if is_cursor_char {
                cursor_on_char = true;
            }
            let ch_style = if is_selected {
                sel_style
            } else if is_cursor_char {
                if blink_on {
                    if app.overwrite_mode {
                        Style::default()
                            .fg(app.theme.bg_panel)
                            .bg(app.theme.accent_brand)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                            .fg(app.theme.accent_brand)
                            .add_modifier(Modifier::UNDERLINED | Modifier::BOLD)
                    }
                } else {
                    base_style
                }
            } else {
                base_style
            };
            if run_style == Some(ch_style) {
                run_text.push(vc.ch);
            } else {
                if let Some(prev_st) = run_style.take()
                    && !run_text.is_empty()
                {
                    line_spans.push(Span::styled(std::mem::take(&mut run_text), prev_st));
                }
                run_text.push(vc.ch);
                run_style = Some(ch_style);
            }
        }
        if let Some(prev_st) = run_style
            && !run_text.is_empty()
        {
            line_spans.push(Span::styled(run_text, prev_st));
        }

        if let Some((s, e)) = sel_range {
            if !vrow.soft_wrapped
                && vrow.end_char_idx >= s
                && vrow.end_char_idx < e
                && 2 + vrow.width < editor_rect.width as usize
            {
                line_spans.push(Span::styled(" ", sel_style));
            }
        } else if focused
            && idx == layout.cursor_row
            && !cursor_on_char
            && blink_on
            && 2 + vrow.width < editor_rect.width as usize
        {
            let cursor_glyph = if app.overwrite_mode { "█" } else { "▁" };
            line_spans.push(Span::styled(cursor_glyph, cursor_glyph_style));
        }

        rendered_lines.push(Line::from(line_spans));
    }
    frame.render_widget(Paragraph::new(rendered_lines), editor_rect);

    if focused && editor_rect.width > 2 && editor_rect.height >= 1 {
        let cx = editor_rect
            .x
            .saturating_add(2)
            .saturating_add(layout.cursor_col as u16)
            .min(editor_rect.right().saturating_sub(1));
        let cy = editor_rect
            .y
            .saturating_add((layout.cursor_row.saturating_sub(scroll_y)) as u16)
            .min(editor_rect.bottom().saturating_sub(1));
        frame.set_cursor_position((cx, cy));
        paper.cursor_pos = Some((cx, cy));
    }
}

/// Renders the status text inside the composer bottom bar, strictly without `AntigravityCli` or `Token`:
/// ` [ctx bar pct] XX tok/s | 5h余：... | 周余: ... | <选中会话使用的模型>  [模式: Auto]`
fn render_composer_status_line(frame: &mut Frame, app: &mut App, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }

    let full_mode_lbl = format!("[模式: {}]", app.exec_mode.label());
    let compact_mode_lbl = format!("[{}]", app.exec_mode.label());
    let model_full_w = app.model_name.width() as u16;
    let speed_val = format_token_speed(app.token_speed_tps);
    let speed_color = if app.token_speed_tps.is_some() {
        app.theme.accent_amber
    } else {
        app.theme.fg_muted
    };

    let (ctx_ratio, _) = app.context_window_progress();
    let ctx_pct = (ctx_ratio * 100.0).clamp(0.0, 100.0).round() as u64;
    let ctx_pct_str = format!("{ctx_pct}%");
    let ctx_bar_color = if ctx_pct >= 85 {
        app.theme.accent_red
    } else if ctx_pct >= 65 {
        app.theme.accent_amber
    } else {
        app.theme.accent_brand
    };

    let build_prefix =
        |bar_len: usize, ctx_gap: &str, sep: &str, include_ctx_label: bool, include_reset: bool| {
            let mut filled = (ctx_ratio * bar_len as f64).round() as usize;
            if app.context_tokens > 0 && filled == 0 {
                filled = 1;
            }
            filled = filled.min(bar_len);
            let empty = bar_len.saturating_sub(filled);

            let quota_5h = app.quota.format_5h(&app.model_name, include_reset);
            let quota_weekly = app.quota.format_weekly(&app.model_name, include_reset);
            let color_5h = quota_text_color(&quota_5h, &app.theme);
            let color_weekly = quota_text_color(&quota_weekly, &app.theme);

            let mut spans = vec![Span::raw(" ")];
            if include_ctx_label {
                spans.push(Span::styled(
                    "上下文 ",
                    Style::default().fg(app.theme.fg_muted),
                ));
            }
            if filled > 0 {
                spans.push(Span::styled(
                    "█".repeat(filled),
                    Style::default().fg(ctx_bar_color),
                ));
            }
            if empty > 0 {
                spans.push(Span::styled(
                    "░".repeat(empty),
                    Style::default().fg(app.theme.border_dim),
                ));
            }
            if !ctx_gap.is_empty() {
                spans.push(Span::raw(ctx_gap.to_string()));
            }
            spans.push(Span::styled(
                ctx_pct_str.clone(),
                Style::default().fg(app.theme.fg_secondary),
            ));
            spans.push(Span::raw(" "));
            spans.push(Span::styled(
                speed_val.clone(),
                Style::default().fg(speed_color),
            ));
            spans.push(Span::styled(
                sep.to_string(),
                Style::default().fg(app.theme.border_dim),
            ));
            spans.extend([
                Span::styled("5h余：", Style::default().fg(app.theme.fg_muted)),
                Span::styled(quota_5h, Style::default().fg(color_5h)),
                Span::styled(sep.to_string(), Style::default().fg(app.theme.border_dim)),
                Span::styled("周余: ", Style::default().fg(app.theme.fg_muted)),
                Span::styled(quota_weekly, Style::default().fg(color_weekly)),
                Span::styled(sep.to_string(), Style::default().fg(app.theme.border_dim)),
            ]);
            spans
        };

    struct StatusTier {
        bar_len: usize,
        ctx_gap: &'static str,
        sep: &'static str,
        inc_ctx_lbl: bool,
        inc_reset: bool,
        compact_mode: bool,
        min_model_cols: usize,
    }
    let tiers: [StatusTier; 8] = [
        StatusTier {
            bar_len: 6,
            ctx_gap: " ",
            sep: " | ",
            inc_ctx_lbl: true,
            inc_reset: true,
            compact_mode: false,
            min_model_cols: usize::MAX,
        },
        StatusTier {
            bar_len: 6,
            ctx_gap: " ",
            sep: " | ",
            inc_ctx_lbl: false,
            inc_reset: true,
            compact_mode: false,
            min_model_cols: usize::MAX,
        },
        StatusTier {
            bar_len: 5,
            ctx_gap: " ",
            sep: " | ",
            inc_ctx_lbl: false,
            inc_reset: true,
            compact_mode: false,
            min_model_cols: usize::MAX,
        },
        StatusTier {
            bar_len: 4,
            ctx_gap: " ",
            sep: "│",
            inc_ctx_lbl: false,
            inc_reset: true,
            compact_mode: true,
            min_model_cols: usize::MAX,
        },
        StatusTier {
            bar_len: 3,
            ctx_gap: "",
            sep: "│",
            inc_ctx_lbl: false,
            inc_reset: true,
            compact_mode: true,
            min_model_cols: usize::MAX,
        },
        StatusTier {
            bar_len: 3,
            ctx_gap: "",
            sep: "│",
            inc_ctx_lbl: false,
            inc_reset: true,
            compact_mode: true,
            min_model_cols: 12,
        },
        StatusTier {
            bar_len: 4,
            ctx_gap: " ",
            sep: "│",
            inc_ctx_lbl: false,
            inc_reset: false,
            compact_mode: true,
            min_model_cols: 12,
        },
        StatusTier {
            bar_len: 3,
            ctx_gap: "",
            sep: "│",
            inc_ctx_lbl: false,
            inc_reset: false,
            compact_mode: true,
            min_model_cols: 8,
        },
    ];

    let mut chosen = Vec::new();
    let mut prefix_w = 0u16;
    let mut chosen_mode_lbl = full_mode_lbl.clone();
    let mut mode_gap = "  ";
    for (idx, tier) in tiers.iter().enumerate() {
        let cur_mode_lbl = if tier.compact_mode {
            &compact_mode_lbl
        } else {
            &full_mode_lbl
        };
        let cur_gap = if tier.compact_mode { " " } else { "  " };
        let cur_mode_w = cur_mode_lbl.width() as u16;
        let cur_gap_w = cur_gap.len() as u16;
        let req_model_w = (model_full_w as usize).min(tier.min_model_cols) as u16;

        let candidate = build_prefix(
            tier.bar_len,
            tier.ctx_gap,
            tier.sep,
            tier.inc_ctx_lbl,
            tier.inc_reset,
        );
        let cw: u16 = candidate.iter().map(|s| s.content.width() as u16).sum();
        if cw + req_model_w + cur_gap_w + cur_mode_w <= area.width || idx + 1 == tiers.len() {
            chosen = candidate;
            prefix_w = cw;
            chosen_mode_lbl = cur_mode_lbl.clone();
            mode_gap = cur_gap;
            break;
        }
    }
    let prefix_spans = chosen;
    let mode_w = chosen_mode_lbl.width() as u16;
    let mode_gap_w = mode_gap.len() as u16;

    let avail_after_prefix = area.width.saturating_sub(prefix_w);
    let show_mode = avail_after_prefix >= mode_w + mode_gap_w + 4;
    let avail_for_model = if show_mode {
        avail_after_prefix.saturating_sub(mode_w + mode_gap_w)
    } else {
        avail_after_prefix
    };
    let model_disp = if crate::sessions::is_orchestrator_model(&app.model_name)
        && let (_, Some(tier)) =
            crate::sessions::split_model_and_tier(&app.orchestrator_config.planner)
    {
        let with_tier = format!("{} · {tier}", app.model_name);
        if with_tier.width() <= avail_for_model as usize {
            with_tier
        } else {
            truncate_str(&app.model_name, avail_for_model as usize)
        }
    } else {
        truncate_str(&app.model_name, avail_for_model as usize)
    };
    let model_w = model_disp.width() as u16;

    if avail_for_model > 0 && model_w > 0 {
        app.hits.model_btn = Some(Rect {
            x: area.x + prefix_w,
            y: area.y,
            width: model_w,
            height: 1,
        });
    }

    let mut spans = prefix_spans;
    spans.push(Span::styled(
        model_disp,
        Style::default()
            .fg(app.theme.accent_soft)
            .add_modifier(Modifier::BOLD),
    ));

    if show_mode {
        let mode_x = area.x + prefix_w + model_w + mode_gap_w;
        if mode_x + mode_w <= area.right() {
            let mode_color = match app.exec_mode {
                crate::sessions::ExecutionMode::Auto => app.theme.accent_green,
                crate::sessions::ExecutionMode::Plan => app.theme.accent_amber,
            };
            spans.push(Span::raw(mode_gap));
            spans.push(Span::styled(
                chosen_mode_lbl,
                Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
            ));
            app.hits.mode_btn = Some(Rect {
                x: mode_x,
                y: area.y,
                width: mode_w,
                height: 1,
            });
        }
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn build_chat_lines(
    app: &App,
    width: u16,
) -> (Vec<Line<'static>>, Vec<OutlineEntry>, Vec<CopyTarget>) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut outline: Vec<OutlineEntry> = Vec::new();
    let mut copy_targets: Vec<CopyTarget> = Vec::new();

    let mut turn_idx = 0usize;
    for (idx, msg) in app.messages.iter().enumerate() {
        let msg_start = lines.len();
        if matches!(msg.role, MessageRole::User) {
            let assistant_reply = app.messages[idx + 1..]
                .iter()
                .take_while(|m| !matches!(m.role, MessageRole::User))
                .find(|m| matches!(m.role, MessageRole::Assistant))
                .map(|m| m.content.as_str());
            let summary = app
                .custom_outline_label_for_active(turn_idx)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    crate::markdown::summarize_turn_for_outline(&msg.content, assistant_reply, 20)
                });
            turn_idx += 1;
            outline.push(OutlineEntry {
                summary,
                line_offset: msg_start,
            });
        }

        let avatar = crate::avatars::role_pixel_avatar_centered_on(
            msg.role,
            app.theme.bg_base,
            app.is_aged_paper_textured(),
        );
        let header_line_offset = lines.len();
        let center_line_offset = header_line_offset + 1;
        let mut center_spans = avatar[1].clone();
        center_spans.push(Span::raw("  "));
        center_spans.push(Span::styled(
            msg.timestamp.clone(),
            Style::default().fg(app.theme.fg_muted),
        ));

        const MSG_COPY_ICON_BTN: &str = "[⧉ ]";
        if matches!(msg.role, MessageRole::User | MessageRole::Assistant)
            && !msg.content.trim().is_empty()
        {
            let header_w: usize = center_spans.iter().map(|s| s.content.width()).sum();
            let btn_w = MSG_COPY_ICON_BTN.width();
            if header_w + 2 + btn_w <= width as usize {
                center_spans.push(Span::raw("  "));
                center_spans.push(Span::styled(
                    MSG_COPY_ICON_BTN,
                    Style::default().fg(app.theme.accent_soft),
                ));
                let (plain_text, toast_label) = match msg.role {
                    MessageRole::User => (
                        crate::markdown::markdown_to_plain_text(&msg.content),
                        "已复制提问内容",
                    ),
                    _ => (
                        crate::markdown::markdown_to_plain_text(&msg.content),
                        "已复制纯文本全文",
                    ),
                };
                copy_targets.push(CopyTarget {
                    line_offset: center_line_offset,
                    col_start: (header_w + 2) as u16,
                    col_end: (header_w + 2 + btn_w) as u16,
                    raw_text: plain_text,
                    toast_label,
                });
            }
        }
        lines.push(Line::from(avatar[0].clone()));
        lines.push(Line::from(center_spans));
        lines.push(Line::from(avatar[2].clone()));

        if app.show_thinking
            && let Some(thinking) = &msg.thinking
        {
            let mut t_lines = vec![Line::from(Span::styled(
                "  ▾ 思考过程 (Ctrl+T 隐藏)".to_string(),
                Style::default()
                    .fg(app.theme.fg_muted)
                    .add_modifier(Modifier::ITALIC),
            ))];
            for t_line in thinking.lines() {
                t_lines.push(Line::from(Span::styled(
                    format!("    │ {t_line}"),
                    Style::default().fg(app.theme.fg_muted),
                )));
            }
            lines.extend(crate::markdown::wrap_styled_lines(
                t_lines,
                width.max(1) as usize,
            ));
        }

        if !msg.content.trim().is_empty() {
            let md_base = lines.len();
            let (md_lines, code_blocks) =
                crate::markdown::render_markdown_with_meta(&msg.content, width, app.theme);
            for cb in code_blocks {
                copy_targets.push(CopyTarget {
                    line_offset: md_base + cb.line_offset,
                    col_start: cb.col_start,
                    col_end: cb.col_end,
                    raw_text: cb.raw_code,
                    toast_label: "已复制纯代码",
                });
            }
            lines.extend(md_lines);
        }
        lines.push(Line::default());
    }

    (lines, outline, copy_targets)
}

struct StopBtnLocation {
    rel_row: usize,
    col_start: u16,
    col_end: u16,
}

/// Dynamic Anti-Gravity Orbital Wave animation + CLI-native live execution steps shown while in progress.
fn build_pending_animation_lines(
    app: &App,
    width: u16,
) -> (Vec<Line<'static>>, Option<StopBtnLocation>) {
    const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

    // Wall-clock 10 FPS frame index (never speeds up or slows down when moving mouse!)
    let tick = app.anim_frame();
    let spin_glyph = SPINNER[tick % SPINNER.len()];

    let track_len: isize = 16;
    let cycle = (track_len - 1) * 2;
    let phase = (tick as isize) % cycle;
    let head = if phase < track_len {
        phase
    } else {
        cycle - phase
    };

    let mut orbit_spans = vec![Span::styled(
        " [",
        Style::default().fg(app.theme.border_dim),
    )];
    for i in 0..track_len {
        let dist = (i - head).abs();
        let (sym, st) = if dist == 0 {
            (
                "✦",
                Style::default()
                    .fg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            )
        } else if dist == 1 {
            ("═", Style::default().fg(app.theme.accent_amber))
        } else if dist == 2 {
            ("─", Style::default().fg(app.theme.accent_soft))
        } else {
            ("·", Style::default().fg(app.theme.border_dim))
        };
        orbit_spans.push(Span::styled(sym, st));
    }
    orbit_spans.push(Span::styled(
        "] ",
        Style::default().fg(app.theme.border_dim),
    ));

    let avatar = crate::avatars::role_pixel_avatar_centered_on(
        MessageRole::Assistant,
        app.theme.bg_base,
        app.is_aged_paper_textured(),
    );
    let elapsed = app.waiting_elapsed_secs();
    let mut center_spans = avatar[1].clone();
    center_spans.push(Span::raw("  "));
    center_spans.push(Span::styled(
        spin_glyph.to_string(),
        Style::default()
            .fg(app.theme.accent_brand)
            .add_modifier(Modifier::BOLD),
    ));
    center_spans.extend(orbit_spans);
    center_spans.push(Span::styled(
        format!("{elapsed}s"),
        Style::default().fg(app.theme.fg_muted),
    ));

    let stop_lbl = "[停止 ^X]";
    let prefix_w: usize = center_spans.iter().map(|s| s.content.width()).sum();
    let stop_w = stop_lbl.width();
    let stop_info = if prefix_w + 2 + stop_w <= width as usize {
        center_spans.push(Span::raw("  "));
        center_spans.push(Span::styled(
            stop_lbl,
            Style::default()
                .fg(app.theme.accent_red)
                .add_modifier(Modifier::BOLD),
        ));
        Some(StopBtnLocation {
            rel_row: 1,
            col_start: (prefix_w + 2) as u16,
            col_end: (prefix_w + 2 + stop_w) as u16,
        })
    } else {
        None
    };

    let act = &app.live_turn_activity;
    let box_w = (width as usize)
        .saturating_sub(2)
        .clamp(24, 72)
        .min(width.max(1) as usize);
    let full_top_prefix = if act.total_tool_count > 0 {
        format!("╭─ ✦ 执行步骤 · 共 {} 步 ", act.total_tool_count)
    } else {
        "╭─ ✦ 执行步骤 · 实时轨迹 ".to_string()
    };
    let short_top_prefix = "╭─ ✦ 执行步骤 ".to_string();
    let top_prefix = if box_w >= full_top_prefix.width() + 2 {
        full_top_prefix
    } else {
        short_top_prefix
    };
    let top_fill = box_w.saturating_sub(top_prefix.width() + 1);
    let top_bar = format!("  {top_prefix}{}╮", "─".repeat(top_fill));
    let bot_fill = box_w.saturating_sub(2);
    let bottom_bar = format!("  ╰{}╯", "─".repeat(bot_fill));
    let inner_w = box_w.saturating_sub(4).max(8);

    let mut raw_anim = vec![
        Line::from(avatar[0].clone()),
        Line::from(center_spans),
        Line::from(avatar[2].clone()),
        Line::from(Span::styled(
            top_bar,
            Style::default().fg(app.theme.border_dim),
        )),
    ];

    let push_boxed_spans =
        |rows: &mut Vec<Line<'static>>, cont_indent: usize, segs: &[(String, Style)]| {
            let indent = cont_indent.min(inner_w.saturating_sub(4));
            let mut current_spans: Vec<Span<'static>> = Vec::new();
            let mut cur_w = 0usize;
            let mut line_idx = 0usize;

            let flush_line =
                |rows: &mut Vec<Line<'static>>, spans: &mut Vec<Span<'static>>, used_w: usize| {
                    let mut full_line = vec![Span::styled(
                        "  │ ",
                        Style::default().fg(app.theme.border_dim),
                    )];
                    full_line.append(spans);
                    let pad = inner_w.saturating_sub(used_w);
                    if pad > 0 {
                        full_line.push(Span::raw(" ".repeat(pad)));
                    }
                    full_line.push(Span::styled(
                        " │",
                        Style::default().fg(app.theme.border_dim),
                    ));
                    rows.push(Line::from(full_line));
                };

            for (seg_text, seg_style) in segs {
                let mut buf = String::new();
                for ch in seg_text.chars() {
                    if ch == '\n' {
                        if !buf.is_empty() {
                            current_spans.push(Span::styled(std::mem::take(&mut buf), *seg_style));
                        }
                        flush_line(rows, &mut current_spans, cur_w);
                        line_idx += 1;
                        cur_w = indent;
                        if indent > 0 {
                            current_spans.push(Span::raw(" ".repeat(indent)));
                        }
                        continue;
                    }
                    let cw = ch.width().unwrap_or(0);
                    let limit_reached =
                        cur_w + cw > inner_w && (cur_w > indent || line_idx == 0 && cur_w > 0);
                    if limit_reached {
                        if !buf.is_empty() {
                            current_spans.push(Span::styled(std::mem::take(&mut buf), *seg_style));
                        }
                        flush_line(rows, &mut current_spans, cur_w);
                        line_idx += 1;
                        cur_w = indent;
                        if indent > 0 {
                            current_spans.push(Span::raw(" ".repeat(indent)));
                        }
                    }
                    buf.push(ch);
                    cur_w += cw;
                }
                if !buf.is_empty() {
                    current_spans.push(Span::styled(buf, *seg_style));
                }
            }

            if !current_spans.is_empty() || line_idx == 0 {
                flush_line(rows, &mut current_spans, cur_w);
            }
        };

    let state_icon_and_style = |state: LiveStepState, running_color: Color| -> (String, Style) {
        match state {
            LiveStepState::Done => (
                "✓ ".to_string(),
                Style::default()
                    .fg(app.theme.accent_green)
                    .add_modifier(Modifier::BOLD),
            ),
            LiveStepState::Running => (
                format!("{spin_glyph} "),
                Style::default()
                    .fg(running_color)
                    .add_modifier(Modifier::BOLD),
            ),
            LiveStepState::Pending => ("○ ".to_string(), Style::default().fg(app.theme.fg_muted)),
            LiveStepState::Failed => (
                "✗ ".to_string(),
                Style::default()
                    .fg(app.theme.accent_red)
                    .add_modifier(Modifier::BOLD),
            ),
            LiveStepState::Skipped => ("– ".to_string(), Style::default().fg(app.theme.fg_muted)),
        }
    };

    if !act.checklist.is_empty() {
        for item in &act.checklist {
            let (icon, icon_st) = state_icon_and_style(item.state, app.theme.accent_brand);
            let title_st = match item.state {
                LiveStepState::Done | LiveStepState::Skipped => {
                    Style::default().fg(app.theme.fg_muted)
                }
                LiveStepState::Running => Style::default()
                    .fg(app.theme.fg_primary)
                    .add_modifier(Modifier::BOLD),
                LiveStepState::Failed => Style::default().fg(app.theme.accent_red),
                LiveStepState::Pending => Style::default().fg(app.theme.fg_secondary),
            };
            push_boxed_spans(
                &mut raw_anim,
                2,
                &[(icon, icon_st), (item.title.clone(), title_st)],
            );
        }
        if !act.tool_steps.is_empty() {
            push_boxed_spans(
                &mut raw_anim,
                0,
                &[(
                    "─".repeat(inner_w),
                    Style::default().fg(app.theme.border_dim),
                )],
            );
        }
    }

    if !act.tool_steps.is_empty() {
        if act.total_tool_count > act.tool_steps.len() {
            let hidden = act.total_tool_count - act.tool_steps.len();
            push_boxed_spans(
                &mut raw_anim,
                2,
                &[(
                    format!("… 已折叠更早的 {hidden} 个步骤"),
                    Style::default().fg(app.theme.fg_muted),
                )],
            );
        }
        for step in &act.tool_steps {
            let (icon, icon_st) = state_icon_and_style(step.state, app.theme.accent_amber);
            let mut segs = vec![
                (icon, icon_st),
                (
                    step.tool_label.clone(),
                    Style::default()
                        .fg(app.theme.accent_amber)
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if !step.detail.is_empty() {
                segs.push((" ".to_string(), Style::default()));
                segs.push((
                    step.detail.clone(),
                    Style::default().fg(app.theme.fg_primary),
                ));
            }
            if let Some(note) = &step.result_note {
                let note_st = if step.state == LiveStepState::Failed {
                    Style::default().fg(app.theme.accent_red)
                } else {
                    Style::default().fg(app.theme.fg_muted)
                };
                segs.push((format!(" · {note}"), note_st));
            }
            push_boxed_spans(&mut raw_anim, 2, &segs);
        }
    }

    if !act.subagent_notes.is_empty() {
        push_boxed_spans(
            &mut raw_anim,
            10,
            &[
                (
                    "子智能体：".to_string(),
                    Style::default()
                        .fg(app.theme.accent_soft)
                        .add_modifier(Modifier::BOLD),
                ),
                (
                    act.subagent_notes.join("、"),
                    Style::default().fg(app.theme.fg_secondary),
                ),
            ],
        );
    }

    if !act.latest_commentary.is_empty() {
        push_boxed_spans(
            &mut raw_anim,
            6,
            &[
                (
                    "进展：".to_string(),
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD),
                ),
                (
                    act.latest_commentary.clone(),
                    Style::default().fg(app.theme.fg_primary),
                ),
            ],
        );
    }

    if act.checklist.is_empty() && act.tool_steps.is_empty() && act.latest_commentary.is_empty() {
        push_boxed_spans(
            &mut raw_anim,
            6,
            &[
                (
                    "状态：".to_string(),
                    Style::default()
                        .fg(app.theme.accent_amber)
                        .add_modifier(Modifier::BOLD),
                ),
                (
                    app.current_waiting_status(),
                    Style::default().fg(app.theme.fg_primary),
                ),
            ],
        );
    }

    if app.ui_settings.show_help_tips && !act.latest_thinking.is_empty() {
        push_boxed_spans(
            &mut raw_anim,
            6,
            &[
                (
                    "思考：".to_string(),
                    Style::default()
                        .fg(app.theme.fg_muted)
                        .add_modifier(Modifier::BOLD),
                ),
                (
                    act.latest_thinking.clone(),
                    Style::default().fg(app.theme.fg_secondary),
                ),
            ],
        );
    }

    raw_anim.push(Line::from(Span::styled(
        bottom_bar,
        Style::default().fg(app.theme.border_dim),
    )));
    raw_anim.push(Line::default());
    let wrapped = crate::markdown::wrap_styled_lines(raw_anim, width.max(1) as usize);
    (wrapped, stop_info)
}

pub(super) fn wrap_plain_width(text: &str, max_w: usize) -> Vec<String> {
    if max_w == 0 {
        return vec![String::new()];
    }
    let mut rows = Vec::new();
    let mut current = String::new();
    let mut cur_w = 0usize;
    for ch in text.chars() {
        if ch == '\n' {
            rows.push(std::mem::take(&mut current));
            cur_w = 0;
            continue;
        }
        let cw = ch.width().unwrap_or(0);
        if cur_w + cw > max_w && !current.is_empty() {
            rows.push(std::mem::take(&mut current));
            cur_w = 0;
        }
        current.push(ch);
        cur_w += cw;
    }
    if !current.is_empty() || rows.is_empty() {
        rows.push(current);
    }
    rows
}

pub(super) fn render_slash_command_popup(frame: &mut Frame, app: &mut App) {
    let Some(comp) = app.hits.composer_rect else {
        return;
    };

    match app.slash_popup_state() {
        SlashPopupState::Hidden => {}
        SlashPopupState::UsageHint {
            cmd_usage,
            badge,
            summary,
        } => {
            if comp.y < 4 || comp.width < 20 {
                return;
            }
            let area = Rect {
                x: comp.x,
                y: comp.y - 3,
                width: comp.width,
                height: 3,
            };
            prepare_overlay_area(frame.buffer_mut(), area, app.theme.bg_panel);

            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.border_accent))
                .title(Span::styled(
                    " / 参数提示 (Enter执行 · Esc收起) ",
                    Style::default()
                        .fg(app.theme.accent_amber)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ))
                .padding(Padding::horizontal(1))
                .style(Style::default().bg(app.theme.bg_panel));
            let inner = block.inner(area);
            frame.render_widget(block, area);
            app.hits.slash_popup_area = Some(area);

            if inner.width > 0 && inner.height > 0 {
                let line = clip_line_to_width(
                    &Line::from(vec![
                        Span::styled(
                            "💡 ",
                            Style::default()
                                .fg(app.theme.accent_amber)
                                .bg(app.theme.bg_panel),
                        ),
                        Span::styled(
                            cmd_usage,
                            Style::default()
                                .fg(app.theme.accent_brand)
                                .bg(app.theme.bg_panel)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("  {badge}  "),
                            Style::default()
                                .fg(app.theme.accent_amber)
                                .bg(app.theme.bg_panel),
                        ),
                        Span::styled(
                            summary,
                            Style::default()
                                .fg(app.theme.fg_secondary)
                                .bg(app.theme.bg_panel),
                        ),
                    ]),
                    inner.width as usize,
                );
                frame.render_widget(Paragraph::new(line), inner);
            }
        }
        SlashPopupState::CandidateList { items, is_subarg } => {
            if items.is_empty() || comp.y < 5 || comp.width < 24 {
                return;
            }
            let max_vis = 8usize.min(comp.y.saturating_sub(4) as usize).max(1);
            let vis_rows = items.len().min(max_vis);
            app.slash_selected = app.slash_selected.min(items.len() - 1);
            if app.slash_selected < app.slash_scroll {
                app.slash_scroll = app.slash_selected;
            }
            if app.slash_selected >= app.slash_scroll + vis_rows {
                app.slash_scroll = app.slash_selected + 1 - vis_rows;
            }
            app.slash_scroll = app.slash_scroll.min(items.len().saturating_sub(vis_rows));

            let h = vis_rows as u16 + 2;
            let area = Rect {
                x: comp.x,
                y: comp.y - h,
                width: comp.width,
                height: h,
            };
            prepare_overlay_area(frame.buffer_mut(), area, app.theme.bg_panel);

            let title = if is_subarg {
                format!(
                    " / 后续参数 ({}/{})  ↑↓选择 · Tab/Enter确认 · Esc收起 ",
                    app.slash_selected + 1,
                    items.len()
                )
            } else {
                format!(
                    " / 指令与技能 ({}/{})  ↑↓选择 · Tab补全 · Enter执行 · Esc收起 ",
                    app.slash_selected + 1,
                    items.len()
                )
            };
            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.border_accent))
                .title(Span::styled(
                    truncate_str(&title, comp.width.saturating_sub(2) as usize),
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ))
                .padding(Padding::horizontal(1))
                .style(Style::default().bg(app.theme.bg_panel));
            let inner = block.inner(area);
            frame.render_widget(block, area);
            app.hits.slash_popup_area = Some(area);

            if inner.width == 0 || inner.height == 0 {
                return;
            }

            let has_scrollbar = items.len() > vis_rows && inner.width > 4;
            let list_w = if has_scrollbar {
                inner.width.saturating_sub(1)
            } else {
                inner.width
            };
            let row_w = list_w as usize;
            let cmd_col_w = 26usize.clamp(16, (row_w / 2).max(16));
            let badge_w = 7usize;

            let end = (app.slash_scroll + vis_rows).min(items.len());
            let mut rendered_rows: Vec<Line<'static>> = Vec::with_capacity(vis_rows);
            for (offset, item) in items[app.slash_scroll..end].iter().enumerate() {
                let idx = app.slash_scroll + offset;
                let is_sel = idx == app.slash_selected;
                let row_bg = if is_sel {
                    app.theme.bg_highlight
                } else {
                    app.theme.bg_panel
                };

                let row_y = inner.y.saturating_add(offset as u16);
                if row_y < inner.bottom() {
                    app.hits.slash_suggestion_rows.push((
                        Rect {
                            x: area.x.saturating_add(1),
                            y: row_y,
                            width: list_w.saturating_add(2).min(area.width.saturating_sub(2)),
                            height: 1,
                        },
                        idx,
                    ));
                }

                let pfx = if is_sel { "▸ " } else { "  " };
                let mut left_parts = vec![item.display_cmd.as_str()];
                if !item.alias_hint.is_empty() {
                    left_parts.push(item.alias_hint.as_str());
                }
                if !item.arg_hint.is_empty() {
                    left_parts.push(item.arg_hint.as_str());
                }
                let left_text =
                    pad_or_truncate(&format!("{pfx}{}", left_parts.join(" ")), cmd_col_w);
                let left_style = if is_sel {
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(app.theme.fg_primary).bg(row_bg)
                };

                let badge_color = match item.source {
                    SlashCommandSource::Local => app.theme.accent_green,
                    SlashCommandSource::Agy => app.theme.accent_soft,
                    SlashCommandSource::Skill => app.theme.accent_amber,
                };
                let badge_text = pad_or_truncate(item.source.badge(), badge_w);

                let rem_w = row_w.saturating_sub(cmd_col_w + badge_w + 1);
                let desc_text = if rem_w > 0 {
                    pad_or_truncate(&item.summary, rem_w)
                } else {
                    String::new()
                };
                let desc_style = if is_sel {
                    Style::default().fg(app.theme.fg_primary).bg(row_bg)
                } else {
                    Style::default().fg(app.theme.fg_secondary).bg(row_bg)
                };

                let line = clip_line_to_width(
                    &Line::from(vec![
                        Span::styled(left_text, left_style),
                        Span::styled(" ", Style::default().bg(row_bg)),
                        Span::styled(badge_text, Style::default().fg(badge_color).bg(row_bg)),
                        Span::styled(desc_text, desc_style),
                    ]),
                    row_w,
                );
                rendered_rows.push(line);
            }

            let list_rect = Rect {
                x: inner.x,
                y: inner.y,
                width: list_w,
                height: vis_rows as u16,
            };
            frame.render_widget(Paragraph::new(rendered_rows), list_rect);

            if has_scrollbar {
                let sb_area = Rect {
                    x: inner.right().saturating_sub(1),
                    y: inner.y,
                    width: 1,
                    height: inner.height,
                };
                let max_scroll = items.len().saturating_sub(vis_rows);
                let mut sb_state = ScrollbarState::new(max_scroll + 1).position(app.slash_scroll);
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
    }
}
