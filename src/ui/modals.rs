use super::*;

#[inline]
fn hit(app: &mut App, r: Rect, a: UiHitAction) {
    app.hits.register(HitLayer::Modal, r, a);
}

fn fill_row_bg(spans: &mut Vec<Span<'static>>, width: u16, bg: Color) {
    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    if let Some(pad) = (width as usize).checked_sub(used).filter(|&p| p > 0) {
        spans.push(pad_sp(pad, bg));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_header_badge_row(
    frame: &mut Frame,
    r: Rect,
    pfx: (&str, Color),
    val: (&str, Color, bool),
    badge: (&str, Color),
    bg: Color,
) {
    let max_v = (r.width as usize)
        .saturating_sub(pfx.0.width() + badge.0.width() + 2)
        .max(6);
    let disp = truncate_str(val.0, max_v);
    let gap = (r.width as usize)
        .saturating_sub(pfx.0.width() + disp.width() + badge.0.width())
        .max(1);
    let vs = if val.2 {
        spb(disp, val.1, bg)
    } else {
        sp(disp, val.1, bg)
    };
    let hdr = vec![
        spb(pfx.0.to_string(), pfx.1, bg),
        vs,
        pad_sp(gap, bg),
        sp(badge.0.to_string(), badge.1, bg),
    ];
    frame.render_widget(Paragraph::new(Line::from(hdr)), r);
}

fn selector_mark_and_style(cur: bool, act: bool, t: Theme) -> (&'static str, Style) {
    if cur {
        ("▸ ", sty_bg_bold(t.accent_brand, t.bg_highlight))
    } else if act {
        ("* ", sty_bg_bold(t.accent_green, t.bg_panel))
    } else {
        ("  ", sty_bg(t.fg_primary, t.bg_panel))
    }
}

struct ModalBodyFrame {
    header: Rect,
    top_sep: Rect,
    body: Rect,
    bot_sep: Rect,
    footer: Rect,
}

impl ModalBodyFrame {
    fn from_inner(r: Rect) -> Self {
        let bh = r.height.saturating_sub(4);
        Self {
            header: Rect::new(r.x, r.y, r.width, 1),
            top_sep: Rect::new(r.x, r.y + 1, r.width, 1),
            body: Rect::new(r.x, r.y + 2, r.width, bh),
            bot_sep: Rect::new(r.x, r.y + 2 + bh, r.width, 1),
            footer: Rect::new(r.x, r.y + 3 + bh, r.width, 1),
        }
    }
}

pub(super) fn render_modal(frame: &mut Frame, app: &mut App, full: Rect) {
    let blink = app.cursor_blink_visible();
    match app.modal.clone() {
        ModalState::None => {}
        ModalState::PopupMenu(m) => render_popup_menu(frame, app, full, &m),
        ModalState::Prompt(p) => render_prompt_modal(frame, app, full, &p, blink),
        ModalState::Confirm(k) => render_confirm_modal(frame, app, full, &k),
        ModalState::Settings { .. } => render_settings_modal(frame, app, full),
        ModalState::FilePicker { .. } => render_file_picker_modal(frame, app, full, blink),
        ModalState::McpPlaceholder => render_mcp_placeholder_modal(frame, app, full),
        ModalState::Btw => render_btw_modal(frame, app, full),
        ModalState::AgentQuestion { session_key } => {
            render_agent_question_modal(frame, app, full, &session_key, blink);
        }
        ModalState::GlobalConfigDoc { .. } => render_global_config_doc_modal(frame, app, full),
        ModalState::SkillsCatalog { .. } => render_skills_catalog_modal(frame, app, full),
    }
}

fn open_modal_box(
    frame: &mut Frame,
    app: &mut App,
    full: Rect,
    size: (u16, u16),
    title: &str,
    colors: (Color, Color),
    top_close: bool,
) -> (Rect, Rect) {
    let t = app.theme;
    let area = centered_rect(size.0, size.1, full);
    begin_frosted_modal_box(frame.buffer_mut(), &mut app.hits, full, area, t);
    app.hits.set_panel(PanelZone::CenterModal, area);
    let shown = if top_close {
        truncate_str(title, area.width.saturating_sub(10) as usize)
    } else {
        title.to_string()
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(sty(colors.1))
        .title(Span::styled(shown, sty_bold(colors.0)))
        .padding(Padding::horizontal(1))
        .style(Style::new().bg(t.bg_panel));
    if top_close && area.width >= 36 {
        block =
            block.title_top(Line::from(sp(" [×] ", t.fg_secondary, t.bg_panel)).right_aligned());
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    (area, inner)
}

fn dialog_box(
    frame: &mut Frame,
    app: &mut App,
    full: Rect,
    size: (u16, u16),
    title: &str,
) -> (Rect, Rect) {
    let c = (app.theme.accent_brand, app.theme.border_accent);
    open_modal_box(frame, app, full, size, title, c, true)
}

fn render_scrollable_lines<F>(
    frame: &mut Frame,
    app: &mut App,
    modal_area: Rect,
    pane: Rect,
    scroll: usize,
    min_w_and_sb: (u16, bool),
    mut build: F,
) -> (usize, usize)
where
    F: FnMut(u16) -> Vec<Line<'static>>,
{
    let (min_w, register_sb) = min_w_and_sb;
    let mut lines = build(pane.width.max(min_w));
    let has_sb = lines.len() > pane.height as usize && pane.height > 0 && pane.width > 16;
    let cw = if has_sb {
        pane.width.saturating_sub(1).max(min_w)
    } else {
        pane.width
    };
    if has_sb {
        lines = build(cw);
    }
    let max_s = lines.len().saturating_sub(pane.height as usize);
    let clamped = scroll.min(max_s);
    let end = (clamped + pane.height as usize).min(lines.len());
    let bg = Style::new().bg(app.theme.bg_panel);
    let slice_r = Rect::new(pane.x, pane.y, cw, pane.height);
    frame.render_widget(
        Paragraph::new(lines[clamped..end].to_vec()).style(bg),
        slice_r,
    );
    if has_sb {
        let sb = render_panel_scrollbar(frame, app, modal_area, pane, max_s, clamped);
        if register_sb {
            app.hits.set_panel(PanelZone::ModalBodyScrollbar, sb);
        }
    }
    (max_s, clamped)
}

fn render_footer_bar(
    frame: &mut Frame,
    app: &mut App,
    rects: (Rect, Rect),
    left: (&str, Style),
    btns: &[(&str, Style, UiHitAction)],
    sep_gap: &str,
) {
    let (sep, foot) = rects;
    let bg = app.theme.bg_panel;
    render_hdiv(frame, sep, app.theme);
    let sw = sep_gap.width() as u16;
    let bw_sum: u16 = btns.iter().map(|(l, _, _)| l.width() as u16).sum::<u16>()
        + sw * btns.len().saturating_sub(1) as u16;
    let left_s = truncate_str(left.0, foot.width.saturating_sub(bw_sum + 2) as usize);
    let gap = (foot.width as usize)
        .saturating_sub(left_s.width() + bw_sum as usize)
        .max(usize::from(!sep_gap.is_empty()));
    let mut spans = vec![Span::styled(left_s, left.1), pad_sp(gap, bg)];
    for (i, (lbl, st, _)) in btns.iter().enumerate() {
        if i > 0 && !sep_gap.is_empty() {
            spans.push(Span::styled(sep_gap.to_string(), Style::new().bg(bg)));
        }
        spans.push(Span::styled((*lbl).to_string(), *st));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), foot);
    if foot.width >= bw_sum {
        let mut rx = foot.right();
        for (i, (lbl, _, act)) in btns.iter().enumerate().rev() {
            let w = lbl.width() as u16;
            rx = rx.saturating_sub(w);
            hit(app, Rect::new(rx, foot.y, w, 1), *act);
            if i > 0 {
                rx = rx.saturating_sub(sw);
            }
        }
    }
}

fn render_close_footer(frame: &mut Frame, app: &mut App, sep: Rect, foot: Rect, left: &str) {
    let t = app.theme;
    let bg = t.bg_panel;
    render_hdiv(frame, sep, t);
    let cw = "[Esc 关闭]".width() as u16;
    let left_s = pad_or_truncate(left, foot.width.saturating_sub(cw + 2) as usize);
    let line = Line::from(vec![
        spb(left_s, t.accent_soft, bg),
        pad_sp(2, bg),
        sp("[", t.border_dim, bg),
        sp("Esc 关闭", t.fg_secondary, bg),
        sp("]", t.border_dim, bg),
    ]);
    frame.render_widget(Paragraph::new(line), foot);
    if foot.width > cw {
        let r = Rect::new(foot.right().saturating_sub(cw), foot.y, cw, 1);
        hit(app, r, UiHitAction::ModalCancel);
    }
}

fn render_action_footer(
    frame: &mut Frame,
    app: &mut App,
    rects: (Rect, Rect),
    hint: &str,
    primary: &str,
    secondary: &str,
) {
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let btns = [
        (
            primary,
            sty_bg_bold(t.accent_green, bg),
            UiHitAction::ModalPrimary,
        ),
        (
            secondary,
            sty_bg(t.accent_soft, bg),
            UiHitAction::ModalSecondary,
        ),
        (
            "[ 关闭 ]",
            sty_bg(t.fg_secondary, bg),
            UiHitAction::ModalCancel,
        ),
    ];
    render_footer_bar(
        frame,
        app,
        rects,
        (hint, sty_bg(t.fg_muted, bg)),
        &btns,
        " ",
    );
}

fn render_pill_tabs(
    app: &mut App,
    area: Rect,
    tabs: &[(String, bool, UiHitAction)],
) -> (Vec<Span<'static>>, u16) {
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let mut spans = Vec::new();
    let mut cx = area.x;
    for (i, (lbl, active, act)) in tabs.iter().enumerate() {
        if i > 0 {
            spans.push(pad_sp(1, bg));
            cx = cx.saturating_add(1);
        }
        let lw = (lbl.width() + 2) as u16;
        if cx + lw <= area.right() {
            hit(app, Rect::new(cx, area.y, lw, 1), *act);
        }
        cx = cx.saturating_add(lw);
        if *active {
            spans.push(spb(format!("[{lbl}]"), t.bg_base, t.accent_brand));
        } else {
            spans.push(sp("[", t.border_dim, bg));
            spans.push(sp(lbl.clone(), t.fg_secondary, bg));
            spans.push(sp("]", t.border_dim, bg));
        }
    }
    (spans, cx)
}

fn render_file_picker_modal(frame: &mut Frame, app: &mut App, full: Rect, blink: bool) {
    let ModalState::FilePicker {
        all_files,
        filter,
        filtered,
        selected,
        list_scroll,
        ..
    } = app.modal.clone()
    else {
        return;
    };
    let t = app.theme;
    let c = (t.accent_brand, t.border_accent);
    let (area, inner) =
        open_modal_box(frame, app, full, (72, 16), " 引用工作区文件 (@) ", c, false);
    app.hits.set_panel(PanelZone::FilePickerArea, area);
    if inner.height < 3 || inner.width == 0 {
        return;
    }
    let r0 = Rect::new(inner.x, inner.y, inner.width, 1);
    let r1 = Rect::new(inner.x, inner.y + 1, inner.width, 1);
    let list_r = Rect::new(inner.x, inner.y + 2, inner.width, inner.height - 2);

    let cnt = format!(" {}/{} ", filtered.len(), all_files.len());
    let f_disp = truncate_str(
        &filter.text,
        (r0.width as usize).saturating_sub(8 + cnt.width()),
    );
    let f_w = f_disp.width();
    let mut f_spans = vec![
        Span::styled("过滤: ", sty_bold(t.accent_soft)),
        Span::styled(f_disp, sty(t.fg_primary)),
    ];
    if blink {
        f_spans.push(Span::styled("▁", sty_bold(t.accent_brand)));
    }
    let used: usize = f_spans.iter().map(|s| s.content.width()).sum();
    let pad = (r0.width as usize).saturating_sub(used + cnt.width());
    if pad > 0 {
        f_spans.push(Span::raw(" ".repeat(pad)));
    }
    f_spans.push(Span::styled(cnt, sty(t.fg_muted)));
    frame.render_widget(Paragraph::new(Line::from(f_spans)), r0);
    if r0.width > 6 {
        let off = ("过滤: ".width() + filter.cursor_display_width().min(f_w)) as u16;
        frame.set_cursor_position((r0.x.saturating_add(off).min(r0.right() - 1), r0.y));
    }

    render_hdiv(frame, r1, t);
    let hit_r = Rect::new(
        area.x + 1,
        list_r.y,
        area.width.saturating_sub(2),
        list_r.height,
    );
    app.hits.set_panel(PanelZone::FilePickerListInner, hit_r);

    if filtered.is_empty() {
        let msg = Line::from(Span::styled("未找到匹配的工作区文件", sty(t.fg_muted)));
        frame.render_widget(Paragraph::new(msg), list_r);
    } else {
        let end = (list_scroll + list_r.height as usize).min(filtered.len());
        let rows: Vec<Line<'static>> = filtered[list_scroll..end]
            .iter()
            .enumerate()
            .map(|(off, rel)| {
                let sel = list_scroll + off == selected;
                let pfx = if sel { "▸ @" } else { "  @" };
                let st = if sel {
                    sty_bg_bold(t.accent_brand, t.bg_highlight)
                } else {
                    sty(t.fg_primary)
                };
                let txt = pad_or_truncate(&format!("{pfx}{rel}"), list_r.width as usize);
                Line::from(Span::styled(txt, st))
            })
            .collect();
        frame.render_widget(Paragraph::new(rows), list_r);
    }
}

fn render_mcp_placeholder_modal(frame: &mut Frame, app: &mut App, full: Rect) {
    let w = 58u16.min(full.width.saturating_sub(4)).max(32);
    let h = 9u16.min(full.height.saturating_sub(4)).max(7);
    let (_, inner) = dialog_box(frame, app, full, (w, h), " MCP 服务管理 (功能布局预留) ");
    if inner.width < 10 || inner.height < 3 {
        return;
    }
    let (bh, bw, t) = (
        inner.height.saturating_sub(2),
        inner.width as usize,
        app.theme,
    );
    let l1 = truncate_str("· MCP 按钮与弹窗入口已就位，具体管理功能待后续实现", bw);
    let l2 = truncate_str("· 后续将支持查看服务状态、启用/禁用与增删配置", bw);
    let body = vec![
        Line::from(Span::styled(l1, sty(t.fg_primary))),
        Line::from(Span::styled(l2, sty(t.fg_secondary))),
    ];
    frame.render_widget(
        Paragraph::new(body),
        Rect::new(inner.x, inner.y, inner.width, bh),
    );
    let sep = Rect::new(inner.x, inner.y + bh, inner.width, 1);
    let foot = Rect::new(inner.x, inner.y + bh + 1, inner.width, 1);
    render_close_footer(frame, app, sep, foot, "当前：仅界面占位");
}

fn render_btw_modal(frame: &mut Frame, app: &mut App, full: Rect) {
    let Some(drawer) = app.btw_drawer.clone() else {
        return;
    };
    let w = 82u16.min(full.width.saturating_sub(4)).max(36);
    let h = 24u16.min(full.height.saturating_sub(4)).max(12);
    let (area, inner) = dialog_box(frame, app, full, (w, h), " 顺便问一下 (/btw) ");
    if inner.width < 12 || inner.height < 6 {
        return;
    }
    let mf = ModalBodyFrame::from_inner(inner);
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let badge = format!("[{}]", drawer.model_label);
    render_header_badge_row(
        frame,
        mf.header,
        ("Q: ", t.accent_brand),
        (&drawer.question, t.fg_primary, true),
        (&badge, t.accent_amber),
        bg,
    );
    render_hdiv(frame, mf.top_sep, t);

    let has_ans = drawer.answer.is_some();
    let (max_s, clamped) = if let Some(err) = drawer.error {
        let lines: Vec<Line<'static>> = wrap_plain_width(&err, inner.width as usize)
            .into_iter()
            .take(mf.body.height as usize)
            .map(|l| Line::from(sp(l, t.accent_red, bg)))
            .collect();
        frame.render_widget(Paragraph::new(lines), mf.body);
        (0, 0)
    } else if let Some(ans) = drawer.answer {
        render_scrollable_lines(
            frame,
            app,
            area,
            mf.body,
            drawer.scroll as usize,
            (12, false),
            |cw| crate::markdown::render_markdown_with_meta(&ans, cw, t).0,
        )
    } else {
        let spin = SPINNER[app.global_spinner_frame() % SPINNER.len()];
        let wait = format!(
            "正在基于当前会话上下文独立思考（不打断主任务）… {:.1}s",
            app.btw_elapsed_secs()
        );
        let hint = "    答案仅显示在此浮窗，不会写入主对话记录；按 Esc 或 Ctrl+X 可取消";
        let lines = vec![
            Line::default(),
            Line::from(vec![
                spb(format!("  {spin} "), t.accent_green, bg),
                sp(wait, t.fg_primary, bg),
            ]),
            Line::from(sp(hint, t.fg_muted, bg)),
        ];
        frame.render_widget(Paragraph::new(lines).style(Style::new().bg(bg)), mf.body);
        (0, 0)
    };
    if let Some(d) = &mut app.btw_drawer {
        d.scroll = clamped.min(u16::MAX as usize) as u16;
        d.max_scroll = max_s.min(u16::MAX as usize) as u16;
    }
    let mut btns = Vec::with_capacity(2);
    if has_ans {
        btns.push((
            "[ 复制回答 ]",
            sty_bg_bold(t.accent_green, bg),
            UiHitAction::BtwCopy,
        ));
    }
    btns.push((
        "[ 收回 Esc ]",
        sty_bg(t.fg_secondary, bg),
        UiHitAction::ModalCancel,
    ));
    let left = ("独立侧问 · 不写入主对话", sty_bg(t.fg_muted, bg));
    render_footer_bar(frame, app, (mf.bot_sep, mf.footer), left, &btns, " ");
}

fn render_popup_menu(frame: &mut Frame, app: &mut App, full: Rect, menu: &PopupMenuState) {
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let counts = (
        app.working_sessions_count(),
        app.resident_sessions_count(),
        app.unarchived_sessions_count(),
    );
    let (title, tone, bounds, entries) =
        menu.kind
            .display_rows(app.sidebar_filter, counts, &app.archived_session_folders);
    let title_fg = match tone {
        1 => t.accent_amber,
        2 => t.accent_soft,
        _ => t.accent_brand,
    };

    let max_w = entries
        .iter()
        .map(|(l, _)| l.width() + 4)
        .max()
        .unwrap_or(16);
    let w = ((title.width() + 4).max(max_w) as u16)
        .clamp(bounds.0, bounds.1)
        .min(full.width.saturating_sub(2));
    let h = (entries.len() as u16 + 2)
        .max(3)
        .min(full.height.saturating_sub(2));
    let x = menu
        .anchor_x
        .min(full.right().saturating_sub(w))
        .max(full.x);
    let y = menu
        .anchor_y
        .min(full.bottom().saturating_sub(h))
        .max(full.y);
    let area = Rect::new(x, y, w, h);

    prepare_overlay_area(frame.buffer_mut(), area, bg);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(sty(t.border_accent))
        .title(spb(format!(" {title} "), title_fg, bg))
        .padding(Padding::horizontal(1))
        .style(Style::new().bg(bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    app.hits.set_panel(PanelZone::ContextMenuArea, area);
    let hit_r = Rect::new(
        area.x + 1,
        inner.y,
        area.width.saturating_sub(2),
        inner.height,
    );
    app.hits.set_panel(PanelZone::ContextMenuItemsInner, hit_r);
    let rows: Vec<Line<'static>> = entries
        .iter()
        .enumerate()
        .map(|(i, (lbl, danger))| {
            let fg = if *danger {
                t.accent_red
            } else if i == menu.selected {
                t.accent_brand
            } else {
                t.fg_primary
            };
            let st = if i == menu.selected {
                sty_bg_bold(fg, t.bg_highlight)
            } else {
                sty_bg(fg, bg)
            };
            Line::from(Span::styled(
                pad_or_truncate(&format!(" {lbl}"), inner.width as usize),
                st,
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), inner);
}

fn render_prompt_modal(
    frame: &mut Frame,
    app: &mut App,
    full: Rect,
    p: &PromptModalState,
    blink: bool,
) {
    let t = app.theme;
    let (w, title, g_title, hint, ok_lbl, g_ok) = p.kind.ui_meta();
    let tfg = if g_title {
        t.accent_green
    } else {
        t.accent_brand
    };
    let ok_fg = if g_ok { t.accent_green } else { t.accent_brand };
    let (_, inner) = open_modal_box(
        frame,
        app,
        full,
        (w, 8),
        title,
        (tfg, t.border_accent),
        false,
    );
    let r0 = Rect::new(inner.x, inner.y, inner.width, inner.height.min(3));
    let field = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(sty(t.border_dim))
        .padding(Padding::horizontal(1))
        .style(Style::new().bg(t.bg_base));
    let fi = field.inner(r0);
    frame.render_widget(field, r0);

    let has_browse = matches!(p.kind, crate::state::PromptKind::AddWorkspace)
        && fi.width >= 12
        && fi.height >= 1;
    let text_r = if has_browse {
        let btn_r = Rect::new(fi.right().saturating_sub(5), fi.y, 5, 1);
        let btn_st = if app.is_workspace_dir_dialog_open() {
            sty_bg_bold(t.bg_base, t.accent_amber)
        } else {
            sty_bg_bold(t.accent_green, t.bg_surface)
        };
        frame.render_widget(Paragraph::new(Span::styled("[ + ]", btn_st)), btn_r);
        hit(app, btn_r, UiHitAction::BrowseWorkspaceDir);
        Rect::new(fi.x, fi.y, fi.width.saturating_sub(6), fi.height)
    } else {
        fi
    };

    let avail = (text_r.width as usize).saturating_sub(1);
    let cur_col = p.input.cursor_display_width();
    let scroll_col = if avail == 0 {
        0
    } else {
        cur_col.saturating_sub(avail)
    };
    let (mut col, mut vis_start_col, mut vis_started, mut vis_text) =
        (0usize, scroll_col, false, String::new());
    for ch in p.input.text.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if col >= scroll_col && col + cw <= scroll_col + avail.max(1) {
            if !vis_started {
                vis_start_col = col;
                vis_started = true;
            }
            vis_text.push(ch);
        }
        col += cw;
    }
    let mut spans = vec![Span::styled(vis_text, sty(t.fg_primary))];
    if blink && p.input.char_cursor >= p.input.text.chars().count() {
        spans.push(Span::styled("▁", sty_bold(t.accent_brand)));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), text_r);
    if text_r.width > 0 && text_r.height >= 1 {
        let rel = cur_col.saturating_sub(vis_start_col) as u16;
        let cx = text_r
            .x
            .saturating_add(rel)
            .min(text_r.right().saturating_sub(1));
        frame.set_cursor_position((cx, text_r.y));
    }
    if inner.height >= 4 {
        let (msg, fg) = p
            .error
            .as_deref()
            .map_or((hint, t.fg_muted), |e| (e, t.accent_red));
        let line = Line::from(Span::styled(
            truncate_str(msg, inner.width as usize),
            sty(fg),
        ));
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(inner.x, inner.y + 3, inner.width, 1),
        );
    }
    if inner.height >= 5 {
        let row = Rect::new(inner.x, inner.y + 4, inner.width, 1);
        render_modal_buttons(frame, app, row, ok_lbl, ok_fg, " [Esc 取消] ");
    }
}

fn render_confirm_modal(frame: &mut Frame, app: &mut App, full: Rect, kind: &ConfirmKind) {
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let (w, title, close, ok_lbl, msg) = match kind {
        ConfirmKind::DeleteSession { title, .. } => (
            60,
            " 确认删除会话 ",
            false,
            " [Enter 确认删除] ",
            vec![
                Line::from(vec![
                    sf("确认永久删除会话：", t.fg_primary),
                    sfb(format!("「{title}」"), t.accent_amber),
                    sf("？", t.fg_primary),
                ]),
                Line::from(sf(
                    "将同步清理本地对话记录与数据库索引，删除后不可恢复。",
                    t.fg_muted,
                )),
            ],
        ),
        ConfirmKind::Logout => (
            58,
            " 确认退出登录 ",
            false,
            " [Enter 确认登出] ",
            vec![
                Line::from(spb(
                    "确认退出当前 AntiGravity 账号登录吗？",
                    t.fg_primary,
                    bg,
                )),
                Line::from(sp(
                    "将停止在途任务、清除本地登录凭据与配额缓存，需重新执行 agy login 登录。",
                    t.fg_muted,
                    bg,
                )),
            ],
        ),
        ConfirmKind::Quit => (
            52,
            " 确认退出 ",
            true,
            " [Enter 确认退出] ",
            vec![
                Line::from(spb("确认退出 AntiGravity 吗？", t.fg_primary, bg)),
                Line::from(sp("当前窗口尺寸与会话状态已自动保存。", t.fg_muted, bg)),
            ],
        ),
    };
    let (_, inner) = open_modal_box(
        frame,
        app,
        full,
        (w, 7),
        title,
        (t.accent_red, t.accent_red),
        close,
    );
    if inner.width < 10 || inner.height < 3 {
        return;
    }
    frame.render_widget(
        Paragraph::new(msg).wrap(Wrap { trim: true }),
        Rect::new(inner.x, inner.y, inner.width, inner.height.min(3)),
    );
    if inner.height >= 5 {
        render_modal_buttons(
            frame,
            app,
            Rect::new(inner.x, inner.y + 4, inner.width, 1),
            ok_lbl,
            t.accent_red,
            " [Esc 取消] ",
        );
    }
}

#[rustfmt::skip]
fn render_agent_question_modal(frame: &mut Frame, app: &mut App, full: Rect, sk: &str, blink: bool) {
    let Some(pq) = app.pending_agent_questions.get(sk).and_then(|q| q.front()).cloned() else { return; };
    if pq.questions.is_empty() { return; }
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let extra = app.pending_question_count_for_session(sk).saturating_sub(1);
    let total_q = pq.questions.len();
    let qi = pq.current_q.min(total_q - 1);
    let q_item = &pq.questions[qi];
    let opt_n = q_item.options.len();
    let cur_row = pq.cursors.get(qi).copied().unwrap_or(0).min(opt_n);
    let sel_set = pq.selected_options.get(qi).cloned().unwrap_or_default();
    let custom = pq.custom_inputs.get(qi).cloned().unwrap_or_default();

    let w = 76u16.min(full.width.saturating_sub(4)).max(46);
    let q_wrap = wrap_plain_width(&q_item.question, w.saturating_sub(12).max(16) as usize);
    let h = (5 + if total_q > 1 { 2 } else { 0 } + q_wrap.len() as u16 + opt_n as u16 + 3)
        .clamp(15, 24).min(full.height.saturating_sub(4)).max(10);
    let title = match (total_q > 1, extra > 0) {
        (true, true) => format!(" 请选择 · 问题 {}/{} (+{} 待答) ", qi + 1, total_q, extra),
        (true, false) => format!(" 请选择 · 问题 {}/{} ", qi + 1, total_q),
        (false, true) => format!(" 请选择 · 交互提问 (+{} 待答) ", extra),
        (false, false) => " 请选择 · 交互提问 ".into(),
    };
    let (_, inner) = dialog_box(frame, app, full, (w, h), &title);
    if inner.width < 12 || inner.height < 6 { return; }

    let mut y = inner.y;
    if total_q > 1 && y + 2 < inner.bottom() {
        let (mut spans, mut cx) = (Vec::new(), inner.x);
        for idx in 0..total_q {
            let lbl = format!(" 问题 {} ", idx + 1);
            let lw = lbl.width() as u16;
            if cx + lw > inner.right() { break; }
            spans.push(if idx == qi { spb(lbl, t.bg_base, t.accent_brand) } else { sp(lbl, t.fg_secondary, bg) });
            hit(app, Rect::new(cx, y, lw, 1), UiHitAction::AgentQuestionTab(idx));
            cx += lw + 1;
            if idx + 1 < total_q && cx <= inner.right() { spans.push(pad_sp(1, bg)); }
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, y, inner.width, 1));
        render_hdiv(frame, Rect::new(inner.x, y + 1, inner.width, 1), t);
        y += 2;
    }

    let foot_y = inner.bottom().saturating_sub(2);
    let badge = if q_item.is_multi_select { " （多选）" } else { " （单选）" };
    for (i, txt) in q_wrap.iter().enumerate() {
        if y >= foot_y.saturating_sub(2) { break; }
        let mut spans = vec![spb(txt.clone(), t.fg_primary, bg)];
        if i == 0 { spans.push(sp(badge, t.accent_amber, bg)); }
        frame.render_widget(Paragraph::new(Line::from(spans)), Rect::new(inner.x, y, inner.width, 1));
        y += 1;
    }
    if y < foot_y.saturating_sub(1) { y += 1; }

    let avail = foot_y.saturating_sub(y) as usize;
    let total_rows = opt_n + 1;
    let start = if total_rows <= avail || cur_row < avail { 0 } else { (cur_row + 1).saturating_sub(avail) };
    let marker_of = |multi, on| match (multi, on) {
        (true, true) => "☑ ", (true, false) => "☐ ", (false, true) => "● ", (false, false) => "○ ",
    };

    for row_idx in start..(start + avail).min(total_rows) {
        if y >= foot_y { break; }
        let is_cur = row_idx == cur_row;
        let row_r = Rect::new(inner.x, y, inner.width, 1);
        let rbg = if is_cur { t.bg_highlight } else { bg };
        let mut spans = vec![spb(if is_cur { "▸ " } else { "  " }, if is_cur { t.accent_brand } else { t.fg_muted }, rbg)];

        if row_idx < opt_n {
            let on = sel_set.contains(&row_idx);
            let m = marker_of(q_item.is_multi_select, on);
            let num = if row_idx < 9 { format!("{}. ", row_idx + 1) } else { "   ".into() };
            let lbl = truncate_str(&q_item.options[row_idx], (inner.width as usize).saturating_sub(8));
            spans.extend([
                sp(m, if on { t.accent_green } else { t.fg_muted }, rbg),
                sp(num, t.fg_muted, rbg),
                sp(lbl, if is_cur || on { t.fg_primary } else { t.fg_secondary }, rbg),
            ]);
        } else {
            let has_c = !custom.text.trim().is_empty();
            let on = has_c || (is_cur && pq.editing_custom);
            let m = marker_of(q_item.is_multi_select, if q_item.is_multi_select { has_c } else { on });
            let max_in = (inner.width as usize).saturating_sub(12);
            let show_val = pq.editing_custom || has_c;
            let disp = if show_val { truncate_str(&custom.text, max_in) } else { "点击或按 Enter 自定义输入".into() };
            spans.extend([
                sp(m, if on { t.accent_green } else { t.fg_muted }, rbg),
                spb("其他: ", t.accent_amber, rbg),
                sp(disp, if show_val { t.fg_primary } else { t.fg_muted }, rbg),
            ]);
            if pq.editing_custom && blink { spans.push(spb("▁", t.accent_brand, rbg)); }
            if pq.editing_custom && row_r.width > 12 {
                let off = (2 + m.width() + "其他: ".width() + custom.cursor_display_width().min(max_in)) as u16;
                frame.set_cursor_position((row_r.x.saturating_add(off).min(row_r.right() - 1), row_r.y));
            }
        }
        fill_row_bg(&mut spans, inner.width, rbg);
        frame.render_widget(Paragraph::new(Line::from(spans)), row_r);
        hit(app, row_r, UiHitAction::AgentQuestionOption(row_idx));
        y += 1;
    }

    let ok_lbl = if qi + 1 < total_q { " [Enter 下一题] " } else { " [Enter 提交] " };
    let hint = if q_item.is_multi_select { "↑↓/1-9 移动 · Space 勾选 · Enter 确认" } else { "↑↓/1-9 选择 · Enter 确认" };
    let btns = [(ok_lbl, sty_bg_bold(t.accent_green, bg), UiHitAction::ModalConfirm), (" [Esc 跳过] ", sty_bg(t.fg_secondary, bg), UiHitAction::ModalCancel)];
    render_footer_bar(frame, app, (Rect::new(inner.x, foot_y, inner.width, 1), Rect::new(inner.x, foot_y + 1, inner.width, 1)), (hint, sty_bg(t.fg_muted, bg)), &btns, "");
}

fn shorten_home_display_path(path: &std::path::Path) -> String {
    let raw = path.to_string_lossy();
    if let Some(home) = std::env::var_os("HOME") {
        let h = home.to_string_lossy();
        if !h.is_empty() && raw.starts_with(h.as_ref()) {
            return format!("~{}", &raw[h.len()..]);
        }
    }
    raw.to_string()
}

struct SplitPaneCfg<'a> {
    left_bounds: (u16, u16),
    left_header: &'a str,
    left_items: &'a [(String, Color)],
    sel_idx: usize,
    left_scroll: u16,
    right_scroll: usize,
    min_rw: u16,
}

fn render_split_pane_body<F>(
    frame: &mut Frame,
    app: &mut App,
    modal_area: Rect,
    body: Rect,
    cfg: SplitPaneCfg<'_>,
    build_right: F,
) -> (u16, usize, usize)
where
    F: FnMut(u16) -> Vec<Line<'static>>,
{
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let lw = (body.width / 3).clamp(cfg.left_bounds.0, cfg.left_bounds.1);
    let lp = Rect::new(body.x, body.y, lw, body.height);
    let sp_r = Rect::new(body.x + lw + 1, body.y, 1, body.height);
    let rp = Rect::new(
        sp_r.x + 2,
        body.y,
        body.width.saturating_sub(lw + 3),
        body.height,
    );
    app.hits.set_panel(PanelZone::ModalLeftPane, lp);
    app.hits.set_panel(PanelZone::ModalRightPane, rp);

    let sep_lines: Vec<Line<'static>> = (0..sp_r.height)
        .map(|_| Line::from(sp("│", t.border_dim, bg)))
        .collect();
    frame.render_widget(Paragraph::new(sep_lines), sp_r);

    let lh = lp.height.saturating_sub(1) as usize;
    let mut ls = cfg.left_scroll as usize;
    if cfg.sel_idx < ls {
        ls = cfg.sel_idx;
    } else if lh > 0 && cfg.sel_idx >= ls + lh {
        ls = cfg.sel_idx + 1 - lh;
    }
    ls = ls.min(cfg.left_items.len().saturating_sub(lh.max(1)));

    let mut left_lines = Vec::with_capacity(lp.height as usize);
    let hdr = pad_or_truncate(cfg.left_header, lw as usize);
    left_lines.push(Line::from(spb(hdr, t.accent_soft, bg)));
    let end = (ls + lh).min(cfg.left_items.len());
    for (off, (txt, col)) in cfg.left_items[ls..end].iter().enumerate() {
        let idx = ls + off;
        let st = if idx == cfg.sel_idx {
            sty_bg_bold(*col, t.bg_highlight)
        } else {
            sty_bg(t.fg_secondary, bg)
        };
        left_lines.push(Line::from(Span::styled(txt.clone(), st)));
        hit(
            app,
            Rect::new(lp.x, lp.y + 1 + off as u16, lp.width, 1),
            UiHitAction::ModalLeftRow(idx),
        );
    }
    frame.render_widget(Paragraph::new(left_lines).style(Style::new().bg(bg)), lp);
    let (ms, cs) = render_scrollable_lines(
        frame,
        app,
        modal_area,
        rp,
        cfg.right_scroll,
        (cfg.min_rw, true),
        build_right,
    );
    (ls.min(u16::MAX as usize) as u16, ms, cs)
}

fn open_large_modal(
    frame: &mut Frame,
    app: &mut App,
    full: Rect,
    title: &str,
) -> Option<(Rect, ModalBodyFrame)> {
    let w = 108u16.min(full.width.saturating_sub(4)).max(50);
    let h = 30u16.min(full.height.saturating_sub(4)).max(14);
    let (area, inner) = dialog_box(frame, app, full, (w, h), title);
    if inner.width < 16 || inner.height < 6 {
        return None;
    }
    Some((area, ModalBodyFrame::from_inner(inner)))
}

fn render_global_config_doc_modal(frame: &mut Frame, app: &mut App, full: Rect) {
    let ModalState::GlobalConfigDoc {
        item,
        title,
        file_path,
        content,
        sections,
        selected_section,
        outline_scroll,
        scroll,
        ..
    } = app.modal.clone()
    else {
        return;
    };
    let Some((area, mf)) = open_large_modal(frame, app, full, &title) else {
        return;
    };
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let sec_i = if sections.is_empty() {
        0
    } else {
        selected_section.min(sections.len() - 1)
    };
    let badge = if sections.is_empty() {
        "空文件".into()
    } else {
        format!("第 {}/{} 节", sec_i + 1, sections.len())
    };
    let pfx = match item {
        TopConfigItem::Rules => "规则文件: ",
        TopConfigItem::AboutMe => "个人档案: ",
        _ => "路径: ",
    };
    let short_p = shorten_home_display_path(&file_path);
    render_header_badge_row(
        frame,
        mf.header,
        (pfx, t.accent_soft),
        (&short_p, t.fg_secondary, false),
        (&badge, t.fg_muted),
        bg,
    );
    render_hdiv(frame, mf.top_sep, t);

    let (next_ol, max_s, clamped_s) = if content.trim().is_empty() {
        let empty = Line::from(sp(
            "（文件内容为空，点击右下角「编辑」按钮开始编写）",
            t.fg_muted,
            bg,
        ));
        frame.render_widget(
            Paragraph::new(vec![empty]).style(Style::new().bg(bg)),
            mf.body,
        );
        (0, 0, 0)
    } else if !sections.is_empty() && mf.body.width >= 50 && mf.body.height >= 4 {
        let lw = (mf.body.width / 3).clamp(22, 32) as usize;
        let items: Vec<(String, Color)> = sections
            .iter()
            .enumerate()
            .map(|(i, s)| {
                (
                    pad_or_truncate(
                        &format!("{}{}", if i == sec_i { "· " } else { "  " }, s.title),
                        lw,
                    ),
                    t.accent_brand,
                )
            })
            .collect();
        let cfg = SplitPaneCfg {
            left_bounds: (22, 32),
            left_header: "大纲目录",
            left_items: &items,
            sel_idx: sec_i,
            left_scroll: outline_scroll,
            right_scroll: scroll as usize,
            min_rw: 12,
        };
        let md = &sections[sec_i].markdown;
        render_split_pane_body(frame, app, area, mf.body, cfg, |cw| {
            crate::markdown::render_markdown_with_meta(md, cw, t).0
        })
    } else {
        let (ms, cs) = render_scrollable_lines(
            frame,
            app,
            area,
            mf.body,
            scroll as usize,
            (12, true),
            |cw| crate::markdown::render_markdown_with_meta(&content, cw, t).0,
        );
        (0, ms, cs)
    };
    if let ModalState::GlobalConfigDoc {
        selected_section: ss,
        outline_scroll: os,
        scroll: s,
        max_scroll: ms,
        ..
    } = &mut app.modal
    {
        *ss = sec_i;
        *os = next_ol;
        *s = clamped_s.min(u16::MAX as usize) as u16;
        *ms = max_s.min(u16::MAX as usize) as u16;
    }
    let hint = "点击左侧大纲直达 · ←/→ 切章节 · E 编辑";
    render_action_footer(
        frame,
        app,
        (mf.bot_sep, mf.footer),
        hint,
        "[ 编辑 ]",
        "[ 刷新 ]",
    );
}

fn skill_cat_color(cat: SkillCategory, t: Theme) -> Color {
    match cat {
        SkillCategory::Builtin => t.accent_brand,
        SkillCategory::ThirdParty => t.accent_green,
        SkillCategory::Workspace => t.accent_amber,
    }
}

fn skill_cat_loc(cat: SkillCategory, skills_dir: &std::path::Path) -> String {
    match cat {
        SkillCategory::Builtin => "~/.gemini/antigravity-cli/builtin/skills".into(),
        SkillCategory::ThirdParty => shorten_home_display_path(skills_dir),
        SkillCategory::Workspace => "当前工作区 .agents/skills".into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn push_skill_group_block(
    lines: &mut Vec<Line<'static>>,
    title: &str,
    cat: SkillCategory,
    list: &[&CategorizedSkillEntry],
    skills_dir: &std::path::Path,
    cw: usize,
    t: Theme,
    show_empty: bool,
) {
    let bg = t.bg_panel;
    let col = skill_cat_color(cat, t);
    let head = format!("── {title} ({} 项) ", list.len());
    let loc = skill_cat_loc(cat, skills_dir);
    let shown = truncate_str(&loc, cw.saturating_sub(head.width() + 1));
    lines.push(Line::from(vec![
        spb(head, col, bg),
        sp(shown, t.fg_muted, bg),
    ]));
    if list.is_empty() && show_empty {
        let msg = truncate_str(&format!("  当前分类暂无技能（目录：{loc}）"), cw);
        lines.push(Line::from(sp(msg, t.fg_muted, bg)));
        return;
    }
    let desc_w = cw.saturating_sub(4).max(12);
    for sk in list {
        let badge = if sk.is_symlink {
            sk.source_hint
                .as_ref()
                .map_or_else(|| "  [软链]".into(), |h| format!("  [链接: {h}]"))
        } else {
            String::new()
        };
        let nm = truncate_str(&sk.name, cw.saturating_sub(4 + badge.width()).max(8));
        let mut ts = vec![spb("  · ", col, bg), spb(nm, t.fg_primary, bg)];
        if !badge.is_empty() {
            ts.push(sp(badge, t.fg_muted, bg));
        }
        lines.push(Line::from(ts));
        for dl in wrap_plain_width(&sk.description, desc_w)
            .into_iter()
            .take(2)
        {
            lines.push(Line::from(vec![pad_sp(4, bg), sp(dl, t.fg_secondary, bg)]));
        }
    }
}

fn build_skills_catalog_lines(
    entries: &[CategorizedSkillEntry],
    active_tab: SkillsFilterTab,
    skills_dir: &std::path::Path,
    cw: usize,
    t: Theme,
) -> Vec<Line<'static>> {
    let bg = t.bg_panel;
    if active_tab == SkillsFilterTab::All && entries.is_empty() {
        let dir = shorten_home_display_path(skills_dir);
        let hint = format!("  可将技能目录放入 {dir}，点击右下角「打开文件夹」即可直达。");
        return vec![
            Line::default(),
            Line::from(spb("  暂未发现已安装技能", t.fg_primary, bg)),
            Line::from(sp(hint, t.fg_muted, bg)),
        ];
    }
    let cats: &[SkillCategory] = match active_tab {
        SkillsFilterTab::All
            if entries
                .iter()
                .any(|e| e.category == SkillCategory::Workspace) =>
        {
            &[
                SkillCategory::Builtin,
                SkillCategory::ThirdParty,
                SkillCategory::Workspace,
            ]
        }
        SkillsFilterTab::All => &[SkillCategory::Builtin, SkillCategory::ThirdParty],
        SkillsFilterTab::Builtin => &[SkillCategory::Builtin],
        SkillsFilterTab::ThirdParty => &[SkillCategory::ThirdParty],
        SkillsFilterTab::Workspace => &[SkillCategory::Workspace],
    };
    let mut lines = Vec::new();
    for (i, &cat) in cats.iter().enumerate() {
        let grp: Vec<&CategorizedSkillEntry> =
            entries.iter().filter(|e| e.category == cat).collect();
        if active_tab == SkillsFilterTab::All && grp.is_empty() {
            continue;
        }
        if i > 0 && !lines.is_empty() {
            lines.push(Line::from(pad_sp(0, bg)));
        }
        push_skill_group_block(&mut lines, cat.title(), cat, &grp, skills_dir, cw, t, true);
    }
    lines
}

fn render_skills_catalog_modal(frame: &mut Frame, app: &mut App, full: Rect) {
    let ModalState::SkillsCatalog {
        skills_dir,
        entries,
        active_tab,
        selected_group,
        group_scroll,
        scroll,
        ..
    } = app.modal.clone()
    else {
        return;
    };
    let Some((area, mf)) = open_large_modal(frame, app, full, " 技能列表 ") else {
        return;
    };
    let t = app.theme;
    let cnt = |c| entries.iter().filter(|e| e.category == c).count();
    let counts = [
        entries.len(),
        cnt(SkillCategory::Builtin),
        cnt(SkillCategory::ThirdParty),
        cnt(SkillCategory::Workspace),
    ];
    let tabs: Vec<_> = SkillsFilterTab::ALL
        .iter()
        .copied()
        .enumerate()
        .map(|(i, tab)| {
            let lbl = format!("{} {}({})", i + 1, tab.title(), counts[i]);
            (lbl, tab == active_tab, UiHitAction::SkillsTab(tab))
        })
        .collect();
    let (mut t_spans, _) = render_pill_tabs(app, mf.header, &tabs);
    fill_row_bg(&mut t_spans, mf.header.width, t.bg_panel);
    frame.render_widget(Paragraph::new(Line::from(t_spans)), mf.header);
    render_hdiv(frame, mf.top_sep, t);

    let groups = compute_skill_repo_groups(&entries, active_tab);
    let gi = if groups.is_empty() {
        0
    } else {
        selected_group.min(groups.len() - 1)
    };
    let two_pane = matches!(
        active_tab,
        SkillsFilterTab::All | SkillsFilterTab::ThirdParty
    ) && !groups.is_empty()
        && mf.body.width >= 54
        && mf.body.height >= 4;

    let (next_gs, max_s, clamped_s) = if two_pane {
        let lw = (mf.body.width / 3).clamp(26, 36) as usize;
        let left_items: Vec<(String, Color)> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let c = format!(" ({})", g.count);
                let m = if i == gi { "· " } else { "  " };
                let lbl = truncate_str(&g.label, lw.saturating_sub(m.width() + c.width()).max(6));
                let gap = lw.saturating_sub(m.width() + lbl.width() + c.width());
                (
                    format!("{m}{lbl}{}{c}", " ".repeat(gap)),
                    skill_cat_color(g.category, t),
                )
            })
            .collect();
        let sg = &groups[gi];
        let matched: Vec<&CategorizedSkillEntry> = entries
            .iter()
            .filter(|e| {
                e.category == sg.category
                    && sg.repo_key.as_ref().is_none_or(|rk| &e.repo_group == rk)
            })
            .collect();
        let cfg = SplitPaneCfg {
            left_bounds: (26, 36),
            left_header: "来源仓库 / 分类",
            left_items: &left_items,
            sel_idx: gi,
            left_scroll: group_scroll,
            right_scroll: scroll as usize,
            min_rw: 16,
        };
        render_split_pane_body(frame, app, area, mf.body, cfg, |cw| {
            let mut lines = Vec::new();
            push_skill_group_block(
                &mut lines,
                &sg.label,
                sg.category,
                &matched,
                &skills_dir,
                cw as usize,
                t,
                false,
            );
            lines
        })
    } else {
        let (ms, cs) = render_scrollable_lines(
            frame,
            app,
            area,
            mf.body,
            scroll as usize,
            (16, true),
            |cw| build_skills_catalog_lines(&entries, active_tab, &skills_dir, cw as usize, t),
        );
        (0, ms, cs)
    };
    if let ModalState::SkillsCatalog {
        selected_group: sg,
        group_scroll: gs,
        scroll: s,
        max_scroll: ms,
        ..
    } = &mut app.modal
    {
        *sg = gi;
        *gs = next_gs;
        *s = clamped_s.min(u16::MAX as usize) as u16;
        *ms = max_s.min(u16::MAX as usize) as u16;
    }
    let hint = "点击左侧仓库筛选 · 1-4 切分类 · O 打开目录";
    render_action_footer(
        frame,
        app,
        (mf.bot_sep, mf.footer),
        hint,
        "[ 打开文件夹 ]",
        "[ 刷新 ]",
    );
}

fn render_settings_modal(frame: &mut Frame, app: &mut App, full: Rect) {
    let ModalState::Settings {
        tab,
        font_cursor,
        theme_cursor,
        help_scroll,
        catalog,
        family_idx,
        tier_indices,
    } = app.modal.clone()
    else {
        return;
    };
    let w = 82u16.min(full.width.saturating_sub(4)).max(36);
    let h = (catalog.len() as u16 + 12)
        .max(18)
        .min(full.height.saturating_sub(4))
        .max(10);
    let (_, inner) = dialog_box(frame, app, full, (w, h), " 设置 ");
    if inner.width < 12 || inner.height < 6 {
        return;
    }
    let mf = ModalBodyFrame::from_inner(inner);
    render_settings_tab_bar(frame, app, mf.header, tab);
    render_hdiv(frame, mf.top_sep, app.theme);

    let summary = match tab {
        SettingsTab::Font => {
            render_settings_font_tab(frame, app, mf.body, font_cursor);
            let opts = app.resolved_font_options();
            let lbl = opts
                .get(app.font_option_index())
                .map_or("系统默认", |o| o.label.as_str());
            format!(
                "当前：{lbl} · {}pt · ←/→ 或拖动滑块调字号",
                app.ui_settings.font_size
            )
        }
        SettingsTab::Theme => {
            render_settings_theme_tab(frame, app, mf.body, theme_cursor);
            format!(
                "当前：{} · 方向键或点击切换",
                app.ui_settings.theme_preset.name()
            )
        }
        SettingsTab::Help => {
            render_settings_help_tab(frame, app, mf.body, help_scroll);
            format!(
                "窗口: {}×{} · ↑/↓/滚轮 翻页 · Space 开关 Tip",
                app.window_dims.columns, app.window_dims.lines
            )
        }
        SettingsTab::Model => {
            render_settings_model_tab(frame, app, mf.body, &catalog, family_idx, &tier_indices);
            match catalog.get(family_idx) {
                Some(s) if s.family.eq_ignore_ascii_case("Orchestrator") => format!(
                    "规划：{} ｜ 执行：{}",
                    app.orchestrator_config.planner, app.orchestrator_config.executor
                ),
                Some(s) => {
                    let ti = tier_indices.get(family_idx).copied().unwrap_or(0);
                    let desc = crate::sessions::tier_description(s.tier_label(ti));
                    format!("当前：{} · {desc}", s.compose_name(ti))
                }
                None => "↑ / ↓ 选模型 · ← / → 切挡位 · Enter 确认".into(),
            }
        }
    };
    render_close_footer(frame, app, mf.bot_sep, mf.footer, &summary);
}

fn render_settings_tab_bar(frame: &mut Frame, app: &mut App, area: Rect, active_tab: SettingsTab) {
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let tabs: Vec<_> = SettingsTab::ALL
        .iter()
        .copied()
        .enumerate()
        .map(|(i, tab)| {
            (
                format!("{} {}", i + 1, tab.title()),
                tab == active_tab,
                UiHitAction::SettingsTab(tab),
            )
        })
        .collect();
    let (mut spans, cx) = render_pill_tabs(app, area, &tabs);

    let ver = app
        .agy_version
        .as_deref()
        .map_or_else(|| "agy ".into(), |v| format!("agy v{v} "));
    let btn = if app.agy_update_in_flight {
        "[↻ 更新中]"
    } else {
        "[↻ 更新]"
    };
    let (vw, bw) = (ver.width(), btn.width());
    let rem = area.right().saturating_sub(cx) as usize;
    let b_fg = if app.agy_update_in_flight {
        t.accent_amber
    } else {
        t.accent_green
    };
    if rem > bw {
        let show_v = rem > vw + bw;
        spans.push(pad_sp(rem - bw - if show_v { vw } else { 0 }, bg));
        if show_v {
            spans.push(sp(ver, t.fg_muted, bg));
        }
        let br = Rect::new(area.right().saturating_sub(bw as u16), area.y, bw as u16, 1);
        hit(app, br, UiHitAction::SettingsUpdateAgy);
        spans.push(spb(btn, b_fg, t.bg_surface));
    } else if cx < area.right() {
        spans.push(pad_sp(rem, bg));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn selector_row(label: &str, w: usize, cur: bool, act: bool, t: Theme) -> Line<'static> {
    let (m, st) = selector_mark_and_style(cur, act, t);
    let text = pad_or_truncate(label, w.saturating_sub(2));
    clip_line_to_width(
        &Line::from(vec![Span::styled(m, st), Span::styled(text, st)]),
        w,
    )
}

fn render_settings_font_tab(frame: &mut Frame, app: &mut App, body: Rect, font_cursor: usize) {
    if body.height == 0 || body.width < 12 {
        return;
    }
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let opts = app.resolved_font_options();
    let act_i = app.font_option_index();
    let clamped_cursor = font_cursor.min(opts.len().saturating_sub(1));
    let mut lines = Vec::with_capacity(body.height as usize);
    for (i, opt) in opts.iter().enumerate() {
        if lines.len() >= body.height as usize {
            break;
        }
        let r = Rect::new(body.x, body.y + lines.len() as u16, body.width, 1);
        hit(app, r, UiHitAction::SettingsFontRow(i));
        lines.push(selector_row(
            &opt.label,
            body.width as usize,
            i == clamped_cursor,
            i == act_i,
            t,
        ));
    }

    let ci = FONT_SIZE_OPTIONS
        .iter()
        .position(|&s| s == app.ui_settings.font_size)
        .unwrap_or(1);
    let sz = FONT_SIZE_OPTIONS[ci];
    let min_sz = FONT_SIZE_OPTIONS.first().copied().unwrap_or(9);
    let max_sz = FONT_SIZE_OPTIONS.last().copied().unwrap_or(14);
    if body.height >= lines.len() as u16 + 3 {
        lines.push(Line::from(pad_sp(0, bg)));
        let l = Line::from(vec![
            spb("字号大小：", t.fg_secondary, bg),
            spb(format!("{sz}pt"), t.accent_brand, bg),
        ]);
        lines.push(clip_line_to_width(&l, body.width as usize));
    }

    let (ll, rl) = (format!(" {:>2}pt ", min_sz), format!(" {:>2}pt ", max_sz));
    let (lw, rw, tw) = (ll.width() as u16, rl.width() as u16, 6usize);
    let tx = body.x.saturating_add(lw);
    let track_w = body.width.saturating_sub(lw + rw).clamp(tw as u16 + 4, 56);
    let stops = FONT_SIZE_OPTIONS.len();
    let travel = (track_w as usize).saturating_sub(tw);
    let lpad = if stops > 1 {
        (ci * travel + (stops - 1) / 2) / (stops - 1)
    } else {
        0
    };
    let sy = body.y.saturating_add(lines.len() as u16);

    if body.bottom() > sy && body.width >= lw + rw + tw as u16 {
        let bar = Line::from(vec![
            sp(ll, t.fg_secondary, bg),
            spb("━".repeat(lpad), t.accent_brand, bg),
            spb(
                format!("{:^6}", format!("{sz}pt")),
                t.fg_bold,
                t.bg_highlight,
            ),
            sp("─".repeat(travel.saturating_sub(lpad)), t.border_dim, bg),
            sp(rl, t.fg_secondary, bg),
        ]);
        lines.push(clip_line_to_width(&bar, body.width as usize));
        app.hits.set_panel(
            PanelZone::SettingsFontSliderTrack,
            Rect::new(tx, sy, track_w, 1),
        );
        for (i, &s) in FONT_SIZE_OPTIONS.iter().enumerate() {
            let x0 = tx + ((i as u16) * track_w) / (stops as u16);
            let x1 = tx + (((i + 1) as u16) * track_w) / (stops as u16);
            if x1 > x0 {
                hit(
                    app,
                    Rect::new(x0, sy, x1 - x0, 1),
                    UiHitAction::SettingsFontSize(s),
                );
            }
        }
    }
    frame.render_widget(Paragraph::new(lines), body);
}

fn render_settings_theme_tab(frame: &mut Frame, app: &mut App, body: Rect, theme_cursor: usize) {
    const CARD_W: u16 = 18;
    const CARD_H: u16 = 5;
    const COL_GAP: u16 = 2;
    const ROW_GAP: u16 = 1;

    if body.height == 0 || body.width < 18 {
        return;
    }
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let act_i = app.ui_settings.theme_preset.index();
    let count = ThemePreset::ALL.len();
    let cols: usize = if body.width >= 60 { 4 } else { 2 };
    let total_rows = count.div_ceil(cols);
    let grid_w = (cols as u16) * CARD_W + (cols.saturating_sub(1) as u16) * COL_GAP;
    let grid_h = (total_rows as u16) * CARD_H + (total_rows.saturating_sub(1) as u16) * ROW_GAP;
    let start_x = body.x + body.width.saturating_sub(grid_w) / 2;

    let row_stride = CARD_H + ROW_GAP;
    let (vis_row_start, start_y) = if body.height >= grid_h {
        (0usize, body.y + (body.height - grid_h) / 2)
    } else {
        let max_vis_rows = ((body.height + ROW_GAP) / row_stride).max(1) as usize;
        let cur_row = (theme_cursor / cols).min(total_rows.saturating_sub(1));
        let rs = if cur_row >= max_vis_rows {
            cur_row + 1 - max_vis_rows
        } else {
            0
        };
        (rs, body.y)
    };

    for (i, &preset) in ThemePreset::ALL.iter().enumerate() {
        let row = i / cols;
        let col = i % cols;
        if row < vis_row_start {
            continue;
        }
        let rel_row = (row - vis_row_start) as u16;
        let cy = start_y.saturating_add(rel_row.saturating_mul(row_stride));
        if cy >= body.bottom() {
            continue;
        }
        let cx = start_x.saturating_add((col as u16).saturating_mul(CARD_W + COL_GAP));
        if cx >= body.right() {
            continue;
        }
        let vis_w = CARD_W.min(body.right().saturating_sub(cx));
        let vis_h = CARD_H.min(body.bottom().saturating_sub(cy));
        let card_rect = Rect::new(cx, cy, vis_w, vis_h);
        hit(app, card_rect, UiHitAction::SettingsThemeRow(i));

        let selected = i == act_i || i == theme_cursor;
        let pt = preset.theme();
        let border_st = if selected {
            sty_bg_bold(t.accent_brand, bg)
        } else {
            sty_bg(t.border_dim, bg)
        };

        let label_text = if selected {
            format!("✓ {}", preset.name())
        } else {
            preset.name().to_string()
        };
        let lw = label_text.width();
        let lp = (CARD_W as usize).saturating_sub(lw) / 2;
        let rp = (CARD_W as usize).saturating_sub(lp + lw);
        let label_st = if selected {
            sty_bg_bold(t.accent_brand, bg)
        } else {
            sty_bg(t.fg_secondary, bg)
        };

        let card_lines = vec![
            Line::from(Span::styled("╭────────────────╮", border_st)),
            Line::from(vec![
                Span::styled("│", border_st),
                pad_sp(5, pt.bg_base),
                spb("Aa", pt.fg_bold, pt.bg_base),
                pad_sp(2, pt.bg_base),
                sp("文", pt.fg_secondary, pt.bg_base),
                pad_sp(5, pt.bg_base),
                Span::styled("│", border_st),
            ]),
            Line::from(vec![
                Span::styled("│", border_st),
                pad_sp(4, pt.bg_base),
                sp("━━", pt.accent_brand, pt.bg_base),
                pad_sp(1, pt.bg_base),
                sp("━━", pt.accent_green, pt.bg_base),
                pad_sp(1, pt.bg_base),
                sp("━━", pt.accent_amber, pt.bg_base),
                pad_sp(4, pt.bg_base),
                Span::styled("│", border_st),
            ]),
            Line::from(Span::styled("╰────────────────╯", border_st)),
            Line::from(vec![
                pad_sp(lp, bg),
                Span::styled(label_text, label_st),
                pad_sp(rp, bg),
            ]),
        ];
        frame.render_widget(Paragraph::new(card_lines), card_rect);
    }
}

fn render_settings_help_tab(frame: &mut Frame, app: &mut App, body: Rect, help_scroll: u16) {
    if body.height < 3 || body.width < 12 {
        return;
    }
    let t = app.theme;
    let tip_r = Rect::new(body.x, body.y, body.width, 1);
    let help_r = Rect::new(body.x, body.y + 2, body.width, body.height - 2);
    let on = app.ui_settings.show_help_tips;
    let pill = spb(
        if on {
            "[✓ 已开启]"
        } else {
            "[  已关闭]"
        },
        if on { t.bg_base } else { t.fg_muted },
        if on { t.accent_green } else { t.bg_surface },
    );
    let lbl = sp(
        "等待生成时显示思考摘要（点此处或按 Space 切换）： ",
        t.fg_secondary,
        t.bg_panel,
    );
    let tip = clip_line_to_width(&Line::from(vec![lbl, pill]), tip_r.width as usize);
    frame.render_widget(Paragraph::new(tip), tip_r);
    hit(app, tip_r, UiHitAction::SettingsToggleHelpTips);
    render_hdiv(frame, Rect::new(body.x, body.y + 1, body.width, 1), t);

    let all = help_modal_lines(t);
    let vis = help_r.height as usize;
    let max_s = all.len().saturating_sub(vis.max(1)) as u16;
    let clamped = help_scroll.min(max_s);
    if let ModalState::Settings {
        help_scroll: st, ..
    } = &mut app.modal
    {
        *st = clamped;
    }
    let has_sb = all.len() > vis && vis > 0 && help_r.width > 12;
    let tw = if has_sb {
        help_r.width - 1
    } else {
        help_r.width
    } as usize;
    let st = clamped as usize;
    let rows: Vec<Line<'static>> = all[st..(st + vis).min(all.len())]
        .iter()
        .map(|l| clip_line_to_width(l, tw))
        .collect();
    frame.render_widget(
        Paragraph::new(rows),
        Rect::new(help_r.x, help_r.y, tw as u16, help_r.height),
    );
    if has_sb {
        let sb_r = Rect::new(help_r.right() - 1, help_r.y, 1, help_r.height);
        render_vertical_scrollbar(frame, t, sb_r, max_s as usize, st);
    }
}

#[rustfmt::skip]
fn render_orch_role_line(
    app: &mut App,
    catalog: &[crate::sessions::ModelFamilySpec],
    panel: Rect,
    row_y: u16,
    is_planner: bool,
    role: &str,
    active_full: &str,
) -> Line<'static> {
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let (fam, tier_opt) = crate::sessions::split_model_and_tier(active_full);
    let spec = catalog.iter().find(|s| crate::sessions::model_families_match(&s.family, fam));
    let fam = spec.map_or_else(|| crate::sessions::canonicalize_model_family(fam), |s| s.family.as_str());
    let tiers: Vec<String> = spec
        .map(|s| s.tiers.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["Low".into(), "Medium".into(), "High".into()]);

    let pfx = format!(" {role} ");
    let mut cx = panel.x.saturating_add(pfx.width() as u16);
    let mut spans = vec![spb(pfx, t.fg_secondary, bg)];
    let pw = " ◂ ".width() as u16;
    hit(app, Rect::new(cx, row_y, pw, 1), UiHitAction::OrchRoleStep { is_planner, delta: -1 });
    spans.push(spb(" ◂ ", t.accent_amber, t.bg_surface));
    cx += pw;

    let fbw = 19usize.min((panel.width as usize).saturating_sub(38)).max(12);
    let ftxt = format!(" {} ", pad_or_truncate(fam, fbw));
    cx += ftxt.width() as u16;
    spans.push(spb(ftxt, t.fg_primary, t.bg_highlight));

    let nw = " ▸ ".width() as u16;
    hit(app, Rect::new(cx, row_y, nw, 1), UiHitAction::OrchRoleStep { is_planner, delta: 1 });
    spans.extend([spb(" ▸ ", t.accent_amber, t.bg_surface), pad_sp(2, bg)]);
    cx += nw + 2;

    for (ti, tier) in tiers.iter().enumerate() {
        if ti > 0 { spans.push(pad_sp(1, bg)); cx += 1; }
        let on = tier_opt.is_some_and(|x| x.eq_ignore_ascii_case(tier));
        let (pt, ps) = if on {
            (format!("[{tier}]"), sty_bg_bold(t.bg_base, t.accent_brand))
        } else {
            (format!(" {tier} "), sty_bg(t.fg_secondary, t.bg_surface))
        };
        let w = pt.width() as u16;
        if cx + w <= panel.right() {
            app.hits.register_orch_tier_pill(Rect::new(cx, row_y, w, 1), is_planner, format!("{fam} ({tier})"));
            spans.push(Span::styled(pt, ps));
            cx += w;
        }
    }
    fill_row_bg(&mut spans, panel.width, bg);
    Line::from(spans)
}

#[rustfmt::skip]
fn render_settings_model_tab(
    frame: &mut Frame,
    app: &mut App,
    body: Rect,
    catalog: &[crate::sessions::ModelFamilySpec],
    family_idx: usize,
    tier_indices: &[usize],
) {
    if body.height < 2 || body.width < 12 { return; }
    let (t, bg) = (app.theme, app.theme.bg_panel);
    let hint = truncate_str("▸ 切换模型与挡位 ( ↑ / ↓ 选模型 · ← / → 切挡位 · Enter 确认 )", body.width as usize);
    frame.render_widget(Paragraph::new(spb(hint, t.accent_amber, bg)), Rect::new(body.x, body.y, body.width, 1));

    let show_orch = catalog.get(family_idx).is_some_and(|s| s.family.eq_ignore_ascii_case("Orchestrator")) && body.height >= 6;
    let list_h = (catalog.len() as u16).min(body.height.saturating_sub(if show_orch { 4 } else { 1 }));
    let list_r = Rect::new(body.x, body.y + 1, body.width, list_h);
    app.hits.set_panel(PanelZone::ModelFamilyRowsInner, list_r);

    let vis = list_h as usize;
    let start = if vis > 0 && family_idx >= vis { family_idx + 1 - vis } else { 0 };
    app.hits.model_family_scroll = start;
    let active_model = app.model_name.clone();
    let (act_fam, act_tier) = crate::sessions::split_model_and_tier(&active_model);
    let fcol = 26usize.min((body.width as usize).saturating_sub(12)).max(12);

    let mut rows = Vec::with_capacity(vis);
    for (vi, (fi, spec)) in catalog.iter().enumerate().skip(start).take(vis).enumerate() {
        let ry = list_r.y + vi as u16;
        let (sel, act) = (fi == family_idx, crate::sessions::model_families_match(&spec.family, act_fam));
        let cti = tier_indices.get(fi).copied().unwrap_or(0);
        let (m, fst) = selector_mark_and_style(sel, act, t);
        let fam_s = pad_or_truncate(&spec.family, fcol.saturating_sub(2));
        let mut spans = vec![Span::styled(m, fst), Span::styled(fam_s, fst), pad_sp(1, bg)];
        let mut cx = list_r.x + fcol as u16 + 1;
        if spec.has_multi_tiers {
            for (ti, tier) in spec.tiers.iter().enumerate() {
                if ti > 0 { spans.push(pad_sp(1, bg)); cx += 1; }
                let live = act && act_tier.is_some_and(|t| t.eq_ignore_ascii_case(tier));
                let (pt, ps) = match (sel, ti == cti, live) {
                    (true, true, _) => (format!("[{tier}]"), sty_bg_bold(t.bg_base, t.accent_brand)),
                    (true, false, _) => (format!(" {tier} "), sty_bg(t.fg_secondary, t.bg_surface)),
                    (false, _, true) => (format!("[{tier}]"), sty_bg_bold(t.accent_green, bg)),
                    (false, true, false) => (format!("[{tier}]"), sty_bg(t.fg_muted, bg)),
                    (false, false, false) => (format!(" {tier} "), sty_bg(t.border_dim, bg)),
                };
                let pw = pt.width() as u16;
                if cx + pw <= list_r.right() { hit(app, Rect::new(cx, ry, pw, 1), UiHitAction::ModelTierPill(fi, ti)); }
                cx += pw;
                spans.push(Span::styled(pt, ps));
            }
        } else {
            let lbl = format!("{} (固定单挡)", spec.tier_label(0));
            spans.push(if sel { spb(lbl, t.accent_amber, bg) } else { sp(lbl, t.fg_muted, bg) });
        }
        fill_row_bg(&mut spans, list_r.width, bg);
        rows.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(rows), list_r);

    if show_orch {
        let ph = body.bottom().saturating_sub(list_r.bottom()).min(3);
        let pr = Rect::new(body.x, list_r.bottom(), body.width, ph);
        if pr.height >= 3 && pr.width >= 30 {
            let dt = " 编排挡位 (点击模型或挡位即刻生效) ";
            let dashes = "─".repeat((pr.width as usize).saturating_sub(dt.width() + 2));
            let (pf, ef) = (app.orchestrator_config.planner.clone(), app.orchestrator_config.executor.clone());
            let hdr = vec![sp("──", t.border_dim, bg), spb(truncate_str(dt, pr.width.saturating_sub(2) as usize), t.accent_amber, bg), sp(dashes, t.border_dim, bg)];
            let lines = vec![
                Line::from(hdr),
                render_orch_role_line(app, catalog, pr, pr.y + 1, true, "规划", &pf),
                render_orch_role_line(app, catalog, pr, pr.y + 2, false, "执行", &ef),
            ];
            frame.render_widget(Paragraph::new(lines), pr);
        }
    }
}

const HELP_DATA: &str = "\
#窗口尺寸与全局控制
Ctrl + ← / →\t收缩或加宽窗口 (±6 列，同鼠标拖边框实时缩放)
Ctrl + ↑ / ↓\t减小或增加窗口高度 (±3 行，同鼠标拖边框实时缩放)
Ctrl + Alt + 方向键\t整体平移终端窗口位置（松手不越界）
鼠标拖拽窗口边缘\t系统四边/四角自由拉伸，下次按上次尺寸启动
\u{F013} / F1\t打开统一设置面板（字体 / Claude 主题 / Help / 模型）
\u{F06E} / /privacy\t一键切换隐私模式（/privacy [on|off]，遮罩会话名、工作区名与邮箱）
/update / [↻ 更新]\t在线更新底层 agy CLI 并自动同步新模型（设置内按 u）
[ \u{F05AD} ] / Esc\t关闭当前弹窗，或在主界面弹出确认退出框
F5\t立即刷新工作区会话与产物变更状态
Ctrl+C\t复制已选中对话文本或当前输入框内容（不退出程序）
#对话输入、模型与查看
Enter\t发送消息（支持真实 agy 对话续写）
Shift+Enter / ^J\t输入框插入换行（亦支持 Alt+Enter）
方向键 / 鼠标左键\t输入框内四向移动光标，鼠标点哪光标停哪
Insert 键\t切换输入框光标：插入模式(▁) / 改写覆盖模式(█)
@ / 输入框 [ + ]\t引用工作区文件，或点击 [ + ] 弹窗选择并上传本地文件
Ctrl+O / F3 / 点模型\t直接定位到设置面板的「模型切换」子页
Ctrl+P / 点模式胶囊\t切换 Auto / Plan 执行模式
Ctrl+T\t展开或折叠模型思考过程
Ctrl+X / [停止 ^X]\t中断当前回答并把原提问放回输入框
鼠标拖选 / [⧉ ]\t拖选对话自动复制，或点日期旁 [⧉ ] / [复制代码]
PageUp / PageDown\t上下滚动对话内容（亦支持鼠标滚轮）
#左侧工作区与会话树
左键工作区 / F4\t折叠或展开对应工作区下的会话列表
右键工作区标题\t新增会话 / 打开对应目录 / 打开终端 / 添加工作区
Alt + ↑ / ↓ 或左键\t上下或点击切换当前会话与详情
Alt + PgUp / PgDn\t快速跳转上一或下一工作区
右键会话 / F2 / ^D\t重命名(F2) / 📌 置顶 / 删除(^D)
Ctrl+F / [🔍] [+] [\u{F0232}] [\u{F0236}]\t搜索 / 新增工作区 / 会话筛选 / 一键折叠展开工作区
/todo 内容\t切换 TODO / 汇率 标签；添加待办（左键打勾、右键删除）
/ 指令与技能补全\t输入 / 实时匹配本地指令、AGY 指令与已安装技能
#右侧面板与顶部入口
右上角 Token统计\t4 标签切换：GitHub 热力图 / 当前 / 今日 / 总计与模型消耗
点击 对话大纲 / 改动与产物\t在右侧下方标签面板间快速切换大纲定位与产物变更列表
左键 / 右键 改动产物\t左键直接打开，产物右键可重命名或打开所在目录
[ MCP ] 按钮\t顶部栏右侧入口，打开 MCP 服务管理弹窗（预留）";

fn help_modal_lines(t: Theme) -> Vec<Line<'static>> {
    let bg = t.bg_panel;
    let mut lines = Vec::new();
    for raw in HELP_DATA.lines() {
        if let Some(sec) = raw.strip_prefix('#') {
            if !lines.is_empty() {
                lines.push(Line::from(pad_sp(0, bg)));
            }
            lines.push(Line::from(spb(format!("▸ {sec}"), t.accent_brand, bg)));
        } else if let Some((k, desc)) = raw.split_once('\t') {
            let ks = format!("  {}", pad_or_truncate(k, 20));
            lines.push(Line::from(vec![
                spb(ks, t.accent_amber, bg),
                pad_sp(1, bg),
                sp(desc.to_string(), t.fg_primary, bg),
            ]));
        }
    }
    lines
}

fn render_modal_buttons(
    frame: &mut Frame,
    app: &mut App,
    row: Rect,
    ok_lbl: &str,
    ok_fg: Color,
    cancel_lbl: &str,
) {
    let bg = app.theme.bg_panel;
    let (cw, xw) = (ok_lbl.width() as u16, cancel_lbl.width() as u16);
    let line = Line::from(vec![
        spb(ok_lbl.to_string(), ok_fg, bg),
        pad_sp(3, bg),
        sp(cancel_lbl.to_string(), app.theme.fg_secondary, bg),
    ]);
    frame.render_widget(Paragraph::new(line), row);
    if row.width >= cw {
        hit(
            app,
            Rect::new(row.x, row.y, cw, 1),
            UiHitAction::ModalConfirm,
        );
    }
    if row.width >= cw + 3 + xw {
        hit(
            app,
            Rect::new(row.x + cw + 3, row.y, xw, 1),
            UiHitAction::ModalCancel,
        );
    }
}
