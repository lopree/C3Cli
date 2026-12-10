pub mod aged_paper;
mod chat;
mod inspector;
mod modals;
mod sidebar;

use chat::{render_center_column, render_slash_command_popup, wrap_plain_width};
use inspector::render_right_column;
use modals::render_modal;
use sidebar::render_left_column;
use std::borrow::Cow;

use crate::app::{
    App, ArchiveTreeRow, ChatCacheKey, ChatSelection, ConfirmKind, CopyTarget, HitLayer,
    LeftBottomTab, MessageRole, ModalState, OutlineEntry, PanelZone, PinnedTreeRow, PopupMenuKind,
    PopupMenuState, PromptModalState, RightSidebarTab, SettingsTab, SidebarSessionFilter,
    SidebarTreeRow, SkillsFilterTab, SlashCommandSource, SlashPopupState, TodoVisualRowHit,
    TokenStatsTab, TopConfigItem, UiHitAction, compute_skill_repo_groups,
};
use crate::sessions::{
    CategorizedSkillEntry, LiveStepState, ModelTokenSummary, RightFileKind, SessionTokenSummary,
    SkillCategory, TokenBucketTotals, format_api_cost_cny, format_api_cost_usd,
    format_cny_100_amount, format_foreign_100_to_cny, format_token_cn, format_token_speed,
    month_calendar_grid, now_local_gregorian_and_lunar, today_local_ymd_str,
};
use crate::theme::{FONT_SIZE_OPTIONS, Theme, ThemePreset};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, List, ListItem, Padding, Paragraph, Scrollbar,
    ScrollbarOrientation, ScrollbarState, Tabs, Wrap,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

struct PaperRenderContext {
    textured: bool,
    viewport: Rect,
    scroll_regions: Vec<(Rect, usize)>,
    cursor_pos: Option<(u16, u16)>,
}

/// Render the complete Antigravity TUI layout with unified Claude Code CLI theme.
pub fn render(frame: &mut Frame, app: &mut App) {
    app.hits.clear();

    let saved_theme = if app.is_aged_paper_theme() && !app.supports_truecolor() {
        let prev = app.theme;
        app.theme = aged_paper::fallback_static_theme();
        Some(prev)
    } else {
        None
    };

    let area = frame.area();
    let mut paper = PaperRenderContext {
        textured: app.is_aged_paper_textured(),
        viewport: area,
        scroll_regions: Vec::new(),
        cursor_pos: None,
    };

    if paper.textured {
        aged_paper::render_aged_paper_bg(frame.buffer_mut(), area, 0);
    } else {
        let root_block = Block::default().style(Style::default().bg(app.theme.bg_base));
        frame.render_widget(root_block, area);
    }

    let constraints: &[Constraint] = if area.height >= 16 {
        &[
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(1),
        ]
    } else {
        &[Constraint::Length(3), Constraint::Min(10)]
    };
    let rows = Layout::vertical(constraints).split(area);
    render_top_brand_box(frame, app, rows[0]);
    render_body(frame, app, rows[1], &mut paper);
    if rows.len() == 3 {
        render_bottom_date_bar(frame, app, rows[2]);
    }

    if paper.textured {
        aged_paper::restore_blank_paper_fibers(
            frame.buffer_mut(),
            area,
            paper.viewport,
            &paper.scroll_regions,
            paper.cursor_pos,
        );
    }

    render_slash_command_popup(frame, app);
    render_modal(frame, app, area);
    sync_host_modal_overlay(app);

    if let Some(orig) = saved_theme {
        app.theme = orig;
    }
}

#[inline]
fn panel_border_type(app: &App) -> BorderType {
    if app.is_aged_paper_theme() {
        BorderType::Plain
    } else {
        BorderType::Rounded
    }
}
#[inline]
fn optional_panel_style(app: &App, bg: Color) -> Style {
    if app.is_aged_paper_textured() {
        Style::default()
    } else {
        Style::default().bg(bg)
    }
}
#[inline]
fn panel_border_style(app: &App, primary_panel: bool) -> Style {
    if primary_panel && app.is_aged_paper_theme() {
        sty(app.theme.border_accent)
    } else {
        app.theme.border_style()
    }
}

fn render_bottom_date_bar(frame: &mut Frame, app: &mut App, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (t, textured) = (app.theme, app.is_aged_paper_textured());
    let obg = |st| opt_bg(st, t.bg_base, textured);
    let (base_st, sep_st, blank_st) = (
        obg(sty(t.fg_secondary)),
        obg(sty(t.border_dim)),
        obg(Style::default()),
    );
    let thresh_fg = |v: f64, hi: f64, mid: f64| {
        if v >= hi {
            t.accent_red
        } else if v >= mid {
            t.accent_amber
        } else {
            t.fg_secondary
        }
    };
    let (cpu_txt, cpu_fg) = app
        .sys_cpu_pct
        .map_or(("CPU --.-%".into(), t.fg_secondary), |p| {
            (format!("CPU {p:.1}%"), thresh_fg(p, 88.0, 70.0))
        });
    let (mem_txt, mem_fg) = app
        .sys_mem
        .map_or(("内存 --/--G".into(), t.fg_secondary), |m| {
            (
                format!(
                    "内存 {:.1}/{:.1}G ({:.0}%)",
                    m.used_gib, m.total_gib, m.percent
                ),
                thresh_fg(m.percent, 90.0, 75.0),
            )
        });
    let raw_spans = vec![
        Span::styled(now_local_gregorian_and_lunar(), base_st),
        Span::styled(" | ", sep_st),
        Span::styled(cpu_txt, obg(sty(cpu_fg))),
        Span::styled(" | ", sep_st),
        Span::styled(mem_txt, obg(sty(mem_fg))),
    ];

    let total_w = area.width as usize;
    let privacy_lbl = if app.global_privacy {
        " \u{F070} "
    } else {
        " \u{F06E} "
    };
    let settings_lbl = " \u{F013} ";
    let (privacy_w, settings_w) = (privacy_lbl.width(), settings_lbl.width());
    let show_settings = total_w >= settings_w + 3;
    let show_privacy = show_settings && total_w >= settings_w + privacy_w + 3;
    let controls_w =
        if show_privacy { privacy_w } else { 0 } + if show_settings { settings_w } else { 0 };
    let right_acct = app
        .display_account_email()
        .filter(|_| area.width >= 32)
        .map(|a| truncate_str(&a, (total_w / 2).saturating_sub(controls_w + 1).max(12)));
    let right_w = right_acct.as_ref().map_or(0, |a| a.width() + 1)
        + if show_settings { controls_w + 1 } else { 1 };
    let mut clipped = truncate_spans(raw_spans, total_w.saturating_sub(right_w + 2));
    let left_w: usize = clipped.iter().map(|s| s.content.width()).sum();

    let mut spans = vec![Span::styled(" ", blank_st)];
    spans.append(&mut clipped);
    if total_w > 1 + left_w + right_w {
        spans.push(Span::styled(
            " ".repeat(total_w - 1 - left_w - right_w),
            blank_st,
        ));
    }
    if let Some(acct) = right_acct {
        spans.push(Span::styled(acct, base_st));
        if show_settings {
            spans.push(Span::styled(" ", blank_st));
        }
    }
    if show_privacy {
        spans.push(Span::styled(privacy_lbl, base_st));
        app.hits.register(
            HitLayer::Chrome,
            Rect::new(
                area.right()
                    .saturating_sub((settings_w + privacy_w + 1) as u16),
                area.y,
                privacy_w as u16,
                1,
            ),
            UiHitAction::ToggleGlobalPrivacy,
        );
    }
    if show_settings {
        let st = if matches!(app.modal, ModalState::Settings { .. }) {
            sty_bg_bold(t.bg_base, t.accent_brand)
        } else {
            obg(sty_bold(t.accent_amber))
        };
        spans.extend([Span::styled(settings_lbl, st), Span::styled(" ", blank_st)]);
        app.hits.register(
            HitLayer::Chrome,
            Rect::new(
                area.right().saturating_sub((settings_w + 1) as u16),
                area.y,
                settings_w as u16,
                1,
            ),
            UiHitAction::OpenSettings,
        );
    } else if !spans.is_empty() {
        spans.push(Span::styled(" ", blank_st));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(optional_panel_style(app, t.bg_base)),
        area,
    );
}

fn truncate_spans(spans: Vec<Span<'static>>, max_w: usize) -> Vec<Span<'static>> {
    if max_w == 0 {
        return Vec::new();
    }
    let total_w: usize = spans.iter().map(|s| s.content.width()).sum();
    if total_w <= max_w {
        return spans;
    }

    let keep = max_w.saturating_sub(1);
    let mut out = Vec::new();
    let mut cur = 0usize;
    let mut last_style = spans.last().map(|s| s.style).unwrap_or_default();

    for span in spans {
        let style = span.style;
        let mut piece = String::new();
        for ch in span.content.chars() {
            let cw = ch.width().unwrap_or(0);
            if cur + cw > keep {
                if !piece.is_empty() {
                    out.push(Span::styled(piece, style));
                }
                out.push(Span::styled("…", style));
                return out;
            }
            piece.push(ch);
            cur += cw;
        }
        if !piece.is_empty() {
            out.push(Span::styled(piece, style));
            last_style = style;
        }
    }
    out.push(Span::styled("…", last_style));
    out
}

fn panel_block<'a>(app: &App, bg: Color, primary_panel: bool) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(panel_border_type(app))
        .border_style(panel_border_style(app, primary_panel))
        .padding(Padding::horizontal(1))
        .style(optional_panel_style(app, bg))
}

fn base_rounded_block<'a>(app: &App, bg: Color) -> Block<'a> {
    panel_block(app, bg, false)
}

fn rounded_panel<'a>(app: &App, title: String, bg: Color) -> Block<'a> {
    base_rounded_block(app, bg).title(Span::styled(format!(" {title} "), app.theme.title_style()))
}

fn primary_panel_block<'a>(app: &App, title_line: Line<'a>, bg: Color) -> Block<'a> {
    panel_block(app, bg, true).title(title_line)
}

fn render_border_tabs(
    frame: &mut Frame,
    area: Rect,
    titles: &[&str],
    selected: usize,
    app: &App,
    textured: bool,
) -> Vec<Rect> {
    let widths: Vec<u16> = titles.iter().map(|t| t.width() as u16).collect();
    let natural_w: u16 = widths.iter().sum::<u16>() + titles.len().saturating_sub(1) as u16;
    let total_w = natural_w.min(area.width.saturating_sub(4));
    if area.width < 12 || total_w == 0 {
        return Vec::new();
    }
    let t = app.theme;
    let (div_st, tab_st) = if textured {
        (sty(t.border_dim), sty(t.fg_secondary))
    } else {
        (
            sty_bg(t.border_dim, t.bg_panel),
            sty_bg(t.fg_secondary, t.bg_surface),
        )
    };
    let lines: Vec<Line<'static>> = titles
        .iter()
        .map(|s| Line::from((*s).to_string()))
        .collect();
    let tabs = Tabs::new(lines)
        .select(selected.min(titles.len().saturating_sub(1)))
        .padding("", "")
        .divider(Span::styled("│", div_st))
        .style(tab_st)
        .highlight_style(sty_bg_bold(t.bg_panel, t.accent_brand));
    let tabs_x = area.x + 2;
    frame.render_widget(tabs, Rect::new(tabs_x, area.y, total_w, 1));

    let limit = tabs_x + total_w;
    let mut rects = Vec::with_capacity(titles.len());
    let mut cx = tabs_x;
    for (i, &w) in widths.iter().enumerate() {
        if cx >= limit {
            break;
        }
        let cw = w.min(limit - cx);
        rects.push(Rect::new(cx, area.y, cw, 1));
        cx = cx.saturating_add(cw + u16::from(i + 1 < widths.len()));
    }
    rects
}

fn apply_aged_paper_scroll_pane(
    frame: &mut Frame,
    area: Rect,
    paper: &mut PaperRenderContext,
    scroll: usize,
) {
    if paper.textured && scroll > 0 {
        apply_aged_paper_scroll_force(frame, area, paper, scroll);
    }
}

fn apply_aged_paper_scroll_force(
    frame: &mut Frame,
    area: Rect,
    paper: &mut PaperRenderContext,
    scroll: usize,
) {
    if !paper.textured {
        return;
    }
    let inner = Rect::new(
        area.x.saturating_add(1),
        area.y.saturating_add(1),
        area.width.saturating_sub(2),
        area.height.saturating_sub(2),
    );
    if inner.width > 0 && inner.height > 0 {
        aged_paper::render_aged_paper_pane_scroll(
            frame.buffer_mut(),
            inner,
            paper.viewport,
            scroll,
        );
        paper.scroll_regions.push((inner, scroll));
    }
}

pub(super) const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

#[inline]
pub(super) const fn sty(fg: Color) -> Style {
    Style::new().fg(fg)
}
#[inline]
pub(super) const fn sty_bg(fg: Color, bg: Color) -> Style {
    Style::new().fg(fg).bg(bg)
}
#[inline]
pub(super) const fn sty_bold(fg: Color) -> Style {
    Style::new().fg(fg).add_modifier(Modifier::BOLD)
}
#[inline]
pub(super) const fn sty_bg_bold(fg: Color, bg: Color) -> Style {
    Style::new().fg(fg).bg(bg).add_modifier(Modifier::BOLD)
}
#[inline]
pub(super) fn sf(s: impl Into<Cow<'static, str>>, fg: Color) -> Span<'static> {
    Span::styled(s.into(), sty(fg))
}
#[inline]
pub(super) fn sfb(s: impl Into<Cow<'static, str>>, fg: Color) -> Span<'static> {
    Span::styled(s.into(), sty_bold(fg))
}
#[inline]
pub(super) fn sp(s: impl Into<Cow<'static, str>>, fg: Color, bg: Color) -> Span<'static> {
    Span::styled(s.into(), sty_bg(fg, bg))
}
#[inline]
pub(super) fn spb(s: impl Into<Cow<'static, str>>, fg: Color, bg: Color) -> Span<'static> {
    Span::styled(s.into(), sty_bg_bold(fg, bg))
}
#[inline]
pub(super) fn pad_sp(n: usize, bg: Color) -> Span<'static> {
    Span::styled(" ".repeat(n), Style::new().bg(bg))
}

pub(super) fn clip_line_to_width(line: &Line<'static>, max_w: usize) -> Line<'static> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for span in &line.spans {
        if used >= max_w {
            break;
        }
        let rem = max_w - used;
        let sw = span.content.width();
        if sw <= rem {
            out.push(span.clone());
            used += sw;
        } else {
            out.push(Span::styled(truncate_str(&span.content, rem), span.style));
            break;
        }
    }
    Line::from(out)
}

pub(super) fn begin_frosted_modal_box(
    buf: &mut Buffer,
    hits: &mut crate::app::HitZones,
    full_area: Rect,
    area: Rect,
    theme: Theme,
) {
    render_frosted_backdrop(buf, full_area, theme);
    prepare_overlay_area(buf, area, theme.bg_panel);
    hits.set_panel(PanelZone::ActiveFrostedModal, area);
}

pub(super) fn render_frosted_backdrop(buf: &mut Buffer, full_area: Rect, theme: Theme) {
    let (bg_a, fg_a) = if theme.is_light { (70, 68) } else { (82, 78) };
    let (x0, y0) = (full_area.x.max(buf.area.x), full_area.y.max(buf.area.y));
    let (x1, y1) = (
        full_area.right().min(buf.area.right()),
        full_area.bottom().min(buf.area.bottom()),
    );
    for y in y0..y1 {
        for x in x0..x1 {
            let cell = &mut buf[(x, y)];
            cell.set_bg(blend_rgb(
                color_to_rgb(cell.bg, theme.bg_base),
                theme.scrim_rgb,
                bg_a,
            ));
            cell.set_fg(blend_rgb(
                color_to_rgb(cell.fg, theme.fg_secondary),
                theme.scrim_fg_rgb,
                fg_a,
            ));
            cell.modifier.remove(
                Modifier::BOLD
                    | Modifier::UNDERLINED
                    | Modifier::SLOW_BLINK
                    | Modifier::RAPID_BLINK
                    | Modifier::REVERSED,
            );
            cell.modifier.insert(Modifier::DIM);
        }
    }
}

pub(super) fn prepare_overlay_area(buf: &mut Buffer, area: Rect, bg: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (y0, y1) = (area.y.max(buf.area.y), area.bottom().min(buf.area.bottom()));
    let (x0, x1) = (area.x.max(buf.area.x), area.right().min(buf.area.right()));
    for y in y0..y1 {
        if x0 > buf.area.x && buf[(x0 - 1, y)].symbol().width() > 1 {
            let st = buf[(x0 - 1, y)].style();
            buf[(x0 - 1, y)].reset();
            buf[(x0 - 1, y)].set_style(st);
            buf[(x0 - 1, y)].set_symbol(" ");
        }
        if x1 > buf.area.x && x1 < buf.area.right() && buf[(x1 - 1, y)].symbol().width() > 1 {
            let mut st = buf[(x1, y)].style();
            let (r, g, b) = color_to_rgb(st.fg.unwrap_or(Color::Reset), bg);
            st.fg = Some(Color::Rgb(r ^ 1, g, b));
            buf[(x1, y)].reset();
            buf[(x1, y)].set_style(st);
            buf[(x1, y)].set_symbol(" ");
        }
        for x in x0..x1 {
            let cell = &mut buf[(x, y)];
            cell.reset();
            cell.set_symbol(" ");
            cell.set_bg(bg);
        }
    }
}

pub(super) fn render_hdiv(frame: &mut Frame, rect: Rect, theme: Theme) {
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(rect.width as usize),
            sty_bg(theme.border_dim, theme.bg_panel),
        )),
        rect,
    );
}

pub(super) fn render_vertical_scrollbar(
    frame: &mut Frame,
    theme: Theme,
    sb_area: Rect,
    max_s: usize,
    pos: usize,
) {
    let mut sb_state = ScrollbarState::new(max_s + 1).position(pos);
    let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .track_style(sty(theme.border_dim))
        .thumb_symbol("┃")
        .thumb_style(sty(theme.accent_brand));
    frame.render_stateful_widget(sb, sb_area, &mut sb_state);
}

#[inline]
pub(super) const fn opt_bg(st: Style, bg: Color, textured: bool) -> Style {
    if textured { st } else { st.bg(bg) }
}

pub(super) struct SpanRun {
    spans: Vec<Span<'static>>,
    buf: String,
    cur: Option<Style>,
}
impl SpanRun {
    pub(super) fn new(prefix: Vec<Span<'static>>) -> Self {
        Self {
            spans: prefix,
            buf: String::new(),
            cur: None,
        }
    }
    pub(super) fn push(&mut self, ch: char, st: Style) {
        if self.cur != Some(st) {
            if let Some(prev) = self.cur.take()
                && !self.buf.is_empty()
            {
                self.spans
                    .push(Span::styled(std::mem::take(&mut self.buf), prev));
            }
            self.cur = Some(st);
        }
        self.buf.push(ch);
    }
    pub(super) fn finish(mut self) -> Vec<Span<'static>> {
        if let Some(prev) = self.cur
            && !self.buf.is_empty()
        {
            self.spans.push(Span::styled(self.buf, prev));
        }
        self.spans
    }
}

#[allow(clippy::too_many_arguments)]
fn render_scrollable_pane<F>(
    frame: &mut Frame,
    theme: Theme,
    area: Rect,
    inner: Rect,
    paper: &mut PaperRenderContext,
    scroll: usize,
    mut build: F,
) -> (usize, usize, u16, Option<Rect>)
where
    F: FnMut(u16) -> Vec<Line<'static>>,
{
    let vis_h = inner.height as usize;
    let mut lines = build(inner.width);
    let has_sb = lines.len() > vis_h && vis_h > 0 && area.width >= 10;
    let cw = if has_sb {
        inner.width.saturating_sub(1).max(6)
    } else {
        inner.width
    };
    if has_sb {
        lines = build(cw);
    }
    let max_s = lines.len().saturating_sub(vis_h);
    let clamped = scroll.min(max_s);
    apply_aged_paper_scroll_pane(frame, area, paper, clamped.min(u16::MAX as usize));
    let end = (clamped + vis_h).min(lines.len());
    frame.render_widget(
        Paragraph::new(lines[clamped..end].to_vec()),
        Rect::new(inner.x, inner.y, cw, inner.height),
    );
    let sb = has_sb.then(|| {
        let r = Rect::new(area.right().saturating_sub(2), inner.y, 1, inner.height);
        render_vertical_scrollbar(frame, theme, r, max_s, clamped);
        r
    });
    (max_s, clamped, cw, sb)
}

fn render_panel_scrollbar(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    inner: Rect,
    max_s: usize,
    pos: usize,
) -> Rect {
    let sb_area = Rect::new(area.right().saturating_sub(2), inner.y, 1, inner.height);
    render_vertical_scrollbar(frame, app.theme, sb_area, max_s, pos);
    sb_area
}

/// Top box with `AntiGravity` on the left and `[ CLI ]` `[ 󰖰 ]` `[ 󰖯 ]`/`[ 󰖲 ]` `[ 󰖭 ]` buttons on the right.
fn render_top_brand_box(frame: &mut Frame, app: &mut App, area: Rect) {
    let (t, textured) = (app.theme, app.is_aged_paper_textured());
    let block = panel_block(app, t.bg_panel, true);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let brand = "AntiGravity";
    let brand_w = (brand.width() as u16).min(inner.width);
    frame.render_widget(
        Paragraph::new(Line::from(sfb(
            truncate_str(brand, inner.width as usize),
            t.accent_brand,
        ))),
        Rect::new(inner.x, inner.y, brand_w, 1),
    );

    let max_lbl = if app.window_maximized {
        " \u{F05B2} "
    } else {
        " \u{F05AF} "
    };
    let quit_on = matches!(app.modal, ModalState::Confirm(ConfirmKind::Quit));
    #[rustfmt::skip]
    let buttons = [
        (" CLI ", t.accent_amber, t.accent_brand, false, 2u16, UiHitAction::OpenCli),
        (" \u{F05B0} ", t.accent_soft, t.accent_soft, false, 1, UiHitAction::WindowMinimize),
        (max_lbl, t.accent_soft, t.accent_soft, false, 1, UiHitAction::WindowToggleMaximize),
        (" \u{F05AD} ", t.accent_soft, t.accent_red, quit_on, 0, UiHitAction::OpenQuitConfirm),
    ];
    let total_w: u16 = buttons
        .iter()
        .map(|(l, .., gap, _)| l.width() as u16 + 2 + gap)
        .sum();
    if inner.width < brand_w + total_w + 2 {
        return;
    }
    let mut rx = inner.right();
    for (lbl, fg, act_bg, active, gap_after, act) in buttons.into_iter().rev() {
        let w = lbl.width() as u16 + 2;
        rx -= w;
        let r = Rect::new(rx, inner.y, w, 1);
        let line = if active {
            Line::from(spb(format!("[{lbl}]"), t.bg_base, act_bg))
        } else {
            let br = opt_bg(sty(t.border_dim), t.bg_panel, textured);
            Line::from(vec![
                Span::styled("[", br),
                Span::styled(lbl.to_string(), opt_bg(sty_bold(fg), t.bg_panel, textured)),
                Span::styled("]", br),
            ])
        };
        frame.render_widget(Paragraph::new(line), r);
        app.hits.register(HitLayer::Chrome, r, act);
        rx = rx.saturating_sub(gap_after);
    }
}

const LEFT_SIDEBAR_WIDTH: u16 = 38;
const RIGHT_SIDEBAR_WIDTH: u16 = 40;

fn render_body(frame: &mut Frame, app: &mut App, area: Rect, paper: &mut PaperRenderContext) {
    let bh = if area.height < 18 {
        6
    } else if area.height < 26 {
        7
    } else {
        9
    };
    if area.width < 70 {
        return render_center_column(frame, app, area, bh, paper);
    }
    if area.width < 105 {
        let cols = Layout::horizontal([
            Constraint::Length(34u16.min(area.width / 3)),
            Constraint::Min(30),
        ])
        .split(area);
        render_left_column(frame, app, cols[0], bh, paper);
        return render_center_column(frame, app, cols[1], bh, paper);
    }
    let (lw, rw) = if area.width < 120 {
        (34, 36)
    } else {
        (LEFT_SIDEBAR_WIDTH, RIGHT_SIDEBAR_WIDTH)
    };
    let cols = Layout::horizontal([
        Constraint::Length(lw),
        Constraint::Min(35),
        Constraint::Length(rw),
    ])
    .split(area);
    render_left_column(frame, app, cols[0], bh, paper);
    render_center_column(frame, app, cols[1], bh, paper);
    render_right_column(frame, app, cols[2], paper);
}

fn rgb_to_hex(rgb: (u8, u8, u8)) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2)
}

fn sync_host_modal_overlay(app: &mut App) {
    let legacy_path =
        std::env::var_os("RATATUI_ANTICLI_MODAL_STATE_FILE").filter(|v| !v.is_empty());
    if app.host_ipc.is_none() && legacy_path.is_none() {
        return;
    }
    let val = if let Some(area) = app.hits.panel(PanelZone::ActiveFrostedModal) {
        let t = app.theme;
        let base_rgb = color_to_rgb(t.bg_base, t.bg_base);
        let scrim_canvas = color_to_rgb(
            blend_rgb(base_rgb, t.scrim_rgb, if t.is_light { 70 } else { 82 }),
            t.bg_base,
        );
        serde_json::json!({
            "active": true, "col": area.x, "row": area.y, "cols": area.width, "rows": area.height,
            "panel_hex": rgb_to_hex(color_to_rgb(t.bg_panel, t.bg_base)),
            "scrim_hex": rgb_to_hex(scrim_canvas),
            "border_hex": rgb_to_hex(color_to_rgb(t.border_dim, t.bg_base)),
            "is_light": t.is_light,
        })
    } else {
        serde_json::json!({"active": false})
    };
    let payload = val.to_string();
    if app.last_synced_modal_overlay == payload {
        return;
    }
    if app
        .host_ipc
        .as_ref()
        .is_some_and(|ipc| ipc.send_modal_overlay_json(&val))
    {
        app.last_synced_modal_overlay = payload;
    } else if let Some(p) = legacy_path
        && crate::sessions::atomic_write_bytes(&std::path::PathBuf::from(p), payload.as_bytes())
            .is_ok()
    {
        app.last_synced_modal_overlay = payload;
    }
}

fn color_to_rgb(c: Color, fallback: Color) -> (u8, u8, u8) {
    match (c, fallback) {
        (Color::Rgb(r, g, b), _) | (_, Color::Rgb(r, g, b)) => (r, g, b),
        _ => (18, 19, 24),
    }
}

fn blend_rgb(src: (u8, u8, u8), dst: (u8, u8, u8), dst_weight_pct: u16) -> Color {
    let w = dst_weight_pct.min(100);
    let mix = |s: u8, d: u8| ((u16::from(s) * (100 - w) + u16::from(d) * w) / 100) as u8;
    Color::Rgb(mix(src.0, dst.0), mix(src.1, dst.1), mix(src.2, dst.2))
}

fn truncate_str(s: &str, max_w: usize) -> String {
    crate::text::truncate_to_display_width(s, max_w)
}
fn pad_or_truncate(s: &str, target_w: usize) -> String {
    crate::text::pad_or_truncate_width(s, target_w)
}
fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let (w, h) = (
        width.min(area.width.saturating_sub(2)).max(20),
        height.min(area.height.saturating_sub(2)).max(5),
    );
    Rect::new(
        area.x + area.width.saturating_sub(w) / 2,
        area.y + area.height.saturating_sub(h) / 2,
        w,
        h,
    )
}
fn quota_text_color(formatted: &str, t: &crate::theme::Theme) -> Color {
    match formatted
        .split('%')
        .next()
        .and_then(|s| s.trim().parse::<f64>().ok())
    {
        Some(p) if p >= 50.0 => t.accent_green,
        Some(p) if p >= 20.0 => t.accent_amber,
        Some(_) => t.accent_red,
        None => t.fg_muted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ChatMessage, SettingsTab};
    use crate::theme::ThemePreset;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    struct MiniUiRig {
        term: Terminal<TestBackend>,
        app: App,
    }

    impl MiniUiRig {
        fn sized(w: u16, h: u16) -> Self {
            Self {
                term: Terminal::new(TestBackend::new(w, h)).expect("test terminal"),
                app: App::new_hermetic(),
            }
        }
        fn draw(&mut self) {
            self.term
                .draw(|f| render(f, &mut self.app))
                .expect("draw succeeds");
        }
        fn buf(&self) -> &ratatui::buffer::Buffer {
            self.term.backend().buffer()
        }
        fn row(&self, y: u16) -> String {
            row_text(self.buf(), y)
        }
        fn text(&self) -> String {
            buffer_text(self.buf())
        }
        fn panel(&self, zone: PanelZone) -> Rect {
            self.app.hits.panel(zone).expect("panel zone")
        }
        fn rect_for(&self, action: UiHitAction) -> Rect {
            self.app.hits.rect_for(action).expect("hit action")
        }
    }

    fn ui_msg(role: MessageRole, ts: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            timestamp: ts.into(),
            thinking: None,
            content: content.into(),
        }
    }

    fn row_slice(buf: &ratatui::buffer::Buffer, x0: u16, x1: u16, y: u16) -> String {
        let mut out = String::new();
        let mut skip = false;
        for x in x0..x1.min(buf.area.width) {
            if skip {
                skip = false;
                continue;
            }
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            if sym.width() > 1 {
                skip = true;
            }
        }
        out
    }

    fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
        row_slice(buf, 0, buf.area.width, y)
    }

    fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
        (0..buf.area.height)
            .map(|y| row_text(buf, y))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_workspace_tree_no_gray_input_bg_and_blinking_underline() {
        let mut rig = MiniUiRig::sized(160, 42);
        rig.app.messages.clear();
        rig.app.workspace_path = "/tmp/demo-ws".to_string();
        rig.app.note_user_input();
        rig.draw();

        let full_text = rig.text();
        assert!(full_text.contains("▾ ") && (full_text.contains("├─") || full_text.contains("└─")));

        let buf = rig.buf();
        let todo_top_y = (3..41u16)
            .find(|&y| buf[(0, y)].symbol() == "╭" && rig.row(y).contains("TODO"))
            .expect("TODO top border");
        assert_eq!(todo_top_y, 32);
        assert_eq!(
            (
                buf[(38, todo_top_y)].symbol(),
                buf[(0, 40)].symbol(),
                buf[(38, 40)].symbol()
            ),
            ("╭", "╰", "╰")
        );

        let input_y = todo_top_y + 1;
        assert_eq!(buf[(50, input_y)].bg, rig.app.theme.bg_panel);
        assert_ne!(buf[(50, input_y)].bg, rig.app.theme.bg_surface);
        assert_eq!(buf[(50, 39)].bg, rig.app.theme.bg_panel);
        assert!(rig.row(input_y).contains("❯ ▁"));

        let status_row = rig.row(39);
        assert!(status_row.find('%').unwrap() < status_row.find("5h余：").unwrap());
        assert!(status_row.contains("周余:") && !status_row.contains("Token"));
        assert!(status_row.contains('█') || status_row.contains('░'));
        assert!(rig.row(41).contains("农历") && rig.row(41).contains("周"));
    }

    #[test]
    fn renders_full_date_and_time_after_you_and_antigravity_badges() {
        let mut rig = MiniUiRig::sized(160, 42);
        rig.app.messages = vec![
            ui_msg(MessageRole::User, "2026-11-13 20:05:10", "测试用户消息"),
            ui_msg(
                MessageRole::Assistant,
                "2026-11-13 20:05:18",
                "测试助手回复",
            ),
        ];
        rig.draw();

        let full_text = rig.text();
        assert!(full_text.contains('▀') || full_text.contains('▄') || full_text.contains('█'));
        assert!(!full_text.contains("YOU") && !full_text.contains("ANTIGRAVITY"));
        assert!(
            full_text.contains("2026-11-13 20:05:10") && full_text.contains("2026-11-13 20:05:18")
        );
        assert!(!full_text.contains("复制全文") && full_text.matches("[⧉ ]").count() >= 2);
    }

    #[test]
    fn renders_modals_and_narrow_terminal_gracefully() {
        let mut rig = MiniUiRig::sized(140, 36);
        rig.app.open_model_picker();
        rig.draw();
        let picker_txt = rig.text();
        assert!(picker_txt.contains("切换模型与挡位"));
        assert!(picker_txt.contains("[High]") || picker_txt.contains("[Medium]"));
        assert!(
            rig.app
                .hits
                .registry
                .iter()
                .any(|e| matches!(e.action, UiHitAction::ModelTierPill(_, _)))
        );

        rig.app.open_workspace_context_menu(
            "/mnt/mydata/Antigravity".into(),
            "Antigravity".into(),
            6,
            5,
        );
        rig.draw();
        let ws_menu_txt = rig.text();
        assert!(ws_menu_txt.contains("新增会话") && ws_menu_txt.contains("打开对应目录"));

        let mut narrow = MiniUiRig::sized(50, 18);
        narrow.draw();
    }

    #[test]
    fn renders_todo_in_left_bottom_closed_wait_box_and_lunar_footer() {
        use crate::sessions::{
            LiveChecklistItem, LiveStepState, LiveToolStep, LiveTurnActivity, TodoItem,
        };
        let mut rig = MiniUiRig::sized(220, 42);
        rig.app.messages.clear();
        rig.app.demo_anim = true;
        rig.app.live_turn_activity = LiveTurnActivity {
            signature: (4, 0),
            local_progress: "正在检查代码".into(),
            latest_thinking: "先核查等待区渲染对齐与测试覆盖情况".into(),
            latest_commentary: String::new(),
            checklist: vec![
                LiveChecklistItem {
                    title: "解析 transcript 步骤".into(),
                    state: LiveStepState::Done,
                },
                LiveChecklistItem {
                    title: "渲染执行步骤卡片".into(),
                    state: LiveStepState::Running,
                },
            ],
            tool_steps: vec![
                LiveToolStep {
                    tool_label: "Read".into(),
                    detail: "src/ui.rs (L2610-L2735)".into(),
                    state: LiveStepState::Done,
                    result_note: None,
                },
                LiveToolStep {
                    tool_label: "Bash".into(),
                    detail: "Run unit tests".into(),
                    state: LiveStepState::Done,
                    result_note: Some("exit 0".into()),
                },
            ],
            subagent_notes: Vec::new(),
            total_tool_count: 2,
        };
        rig.draw();

        let buf = rig.buf();
        let full_text = rig.text();
        for gone in ["[F2 重命名]", "[^D 删除]", "会话详情", "] 0.0s"] {
            assert!(!full_text.contains(gone));
        }
        assert!(full_text.contains("] 0s") || full_text.contains("] 1s"));
        assert!((20..41).any(|y| {
            rig.row(y)
                .find("TODO")
                .is_some_and(|p| rig.row(y)[..p].width() < 38)
        }));
        assert_eq!(
            (
                buf[(180, 3)].symbol(),
                buf[(219, 3)].symbol(),
                buf[(180, 40)].symbol(),
                buf[(219, 40)].symbol()
            ),
            ("╭", "╮", "╰", "╯")
        );

        let chat = rig.panel(PanelZone::ChatInner);
        let chat_row = |y: u16| row_slice(buf, chat.x, chat.right(), y);
        let (ty, top_line) = (chat.y..chat.bottom())
            .map(|y| (y, chat_row(y)))
            .find(|(_, l)| l.contains("╭─ ✦ 执行步骤"))
            .expect("closed wait box top row");
        let (by, bot_line) = (chat.y..chat.bottom())
            .map(|y| (y, chat_row(y)))
            .find(|(_, l)| l.contains("╰─"))
            .expect("closed wait box bottom row");
        assert!(top_line.trim_end().ends_with('╮') && bot_line.trim_end().ends_with('╯'));
        assert_eq!(top_line.trim_end().width(), bot_line.trim_end().width());
        assert!(top_line.trim_end().width() <= 74);
        let mut box_inner_rows = Vec::new();
        for y in (ty + 1)..by {
            let mid_line = chat_row(y);
            assert!(
                mid_line.trim_end().ends_with('│')
                    && mid_line.trim_end().width() == top_line.trim_end().width()
            );
            box_inner_rows.push(mid_line);
        }
        let box_body = box_inner_rows.join("\n");
        for expected in [
            "解析 transcript 步骤",
            "渲染执行步骤卡片",
            "Read src/ui.rs (L2610-L2735)",
            "Bash Run unit tests · exit 0",
            "思考：",
        ] {
            assert!(box_body.contains(expected), "missing {expected}");
        }
        assert!(!box_body.contains("吐槽：") && !box_body.contains("Tip ："));
        let wait_chat_text: String = (chat.y..chat.bottom()).map(&chat_row).collect();
        assert!(
            !wait_chat_text
                .chars()
                .any(|c| ['⠁', '⠂', '⠄', '⡀', '⢀', '⠠', '⠐', '⠈'].contains(&c))
        );

        rig.app.todos = (1..=8)
            .map(|i| TodoItem {
                id: i,
                text: if i == 1 {
                    "这是一条特别长的待办事项内容用于测试多行自动换行显示不会截断末尾字符".into()
                } else {
                    format!("今日待办第 {i} 项")
                },
                done: i == 2,
                created_date: rig.app.last_todo_date.clone(),
            })
            .collect();
        rig.app.todo_scroll = 0;
        rig.draw();
        let sb_rect = rig.panel(PanelZone::TodoScrollbar);
        let sb_syms: String = (sb_rect.y..sb_rect.bottom())
            .map(|y| rig.buf()[(sb_rect.x, y)].symbol())
            .collect();
        assert!(sb_syms.contains('┃') || sb_syms.contains('│'));
        let list_rect = rig.panel(PanelZone::TodoListInner);
        let first_lines: String = (list_rect.y..list_rect.y + 3).map(|y| rig.row(y)).collect();
        assert!(first_lines.contains("末尾字符"));
    }

    #[test]
    fn centered_model_picker_applies_frosted_backdrop_and_never_bleeds_cjk_borders() {
        let mut rig = MiniUiRig::sized(160, 42);
        let fill = "这是一整行铺满中间窗口的宽字符中文测试内容用于验证中心模型选择框绝不会被底层文字遮挡破坏边框".repeat(2);
        rig.app.messages = (0..18)
            .map(|_| ui_msg(MessageRole::Assistant, "2026-11-13 21:00:00", &fill))
            .collect();
        rig.app.open_model_picker();
        rig.draw();

        let buf = rig.buf();
        let picker = rig.panel(PanelZone::CenterModal);
        assert_eq!(picker.width, 82);
        assert_eq!(
            (picker.x, picker.y),
            ((160 - picker.width) / 2, (42 - picker.height) / 2)
        );
        assert!(
            rig.row(picker.y + 1).contains("字体设置")
                && rig.row(picker.y + 1).contains("模型切换")
        );
        assert!(rig.row(picker.y + 3).contains("↑ / ↓") && rig.row(picker.y + 3).contains("← / →"));
        assert!(buf[(2, 1)].modifier.contains(Modifier::DIM));
        assert_eq!(
            (
                buf[(picker.x, picker.y)].symbol(),
                buf[(picker.right() - 1, picker.y)].symbol(),
                buf[(picker.x, picker.bottom() - 1)].symbol(),
                buf[(picker.right() - 1, picker.bottom() - 1)].symbol(),
            ),
            ("╭", "╮", "╰", "╯")
        );
        for y in (picker.y + 1)..(picker.bottom() - 1) {
            assert!(buf[(picker.x - 1, y)].symbol().width() <= 1);
            assert_eq!(
                (
                    buf[(picker.x, y)].symbol(),
                    buf[(picker.right() - 1, y)].symbol()
                ),
                ("│", "│")
            );
            assert!(!buf[(picker.x, y)].modifier.contains(Modifier::DIM));
        }
    }

    #[test]
    fn avatar_center_row_aligns_with_timestamp_and_copy_button() {
        let mut rig = MiniUiRig::sized(140, 36);
        rig.app.messages = vec![ui_msg(
            MessageRole::User,
            "2026-11-14 16:40:12",
            "测试头像中心与日期垂直对齐",
        )];
        rig.draw();
        let buf = rig.buf();
        let chat = rig.panel(PanelZone::ChatInner);
        let y = (chat.y..chat.bottom())
            .find(|&ry| {
                let line = rig.row(ry);
                line.contains("2026-11-14 16:40:12") && {
                    assert!(line.contains("[⧉ ]"));
                    true
                }
            })
            .expect("timestamp row must render in chat");
        assert!(y > chat.y && y + 1 < chat.bottom());
        let band =
            |ry: u16| -> String { (0..5).map(|dx| buf[(chat.x + dx, ry)].symbol()).collect() };
        assert!(
            band(y - 1).contains('▄') && !band(y).trim().is_empty() && band(y + 1).contains('▀')
        );
    }

    #[test]
    fn settings_modal_renders_all_tabs_and_claude_light_theme() {
        let mut rig = MiniUiRig::sized(140, 40);
        rig.draw();
        let (cli_btn, min_btn, max_btn, quit_btn, settings_btn) = (
            rig.rect_for(UiHitAction::OpenCli),
            rig.rect_for(UiHitAction::WindowMinimize),
            rig.rect_for(UiHitAction::WindowToggleMaximize),
            rig.rect_for(UiHitAction::OpenQuitConfirm),
            rig.rect_for(UiHitAction::OpenSettings),
        );
        assert!(
            cli_btn.x < min_btn.x
                && min_btn.x < max_btn.x
                && max_btn.x < quit_btn.x
                && cli_btn.y == quit_btn.y
        );
        assert!(settings_btn.y > quit_btn.y);
        assert!(
            rig.app
                .hits
                .rect_for(UiHitAction::TopConfig(TopConfigItem::Mcp))
                .is_some()
        );
        let normal_buf = rig.buf();
        assert_eq!(
            normal_buf[(cli_btn.x + 2, cli_btn.y)].fg,
            normal_buf[(settings_btn.x + 1, settings_btn.y)].fg
        );
        assert_eq!(
            normal_buf[(min_btn.x + 2, min_btn.y)].fg,
            normal_buf[(max_btn.x + 2, max_btn.y)].fg
        );
        assert_eq!(
            normal_buf[(max_btn.x + 2, max_btn.y)].fg,
            normal_buf[(quit_btn.x + 2, quit_btn.y)].fg
        );

        rig.app.open_settings_modal();
        rig.draw();
        let txt = rig.text();
        assert!(txt.contains(" \u{F013} ") && !txt.contains("[ \u{F013} ]"));
        assert!(txt.contains("系统默认") && txt.contains("9pt") && txt.contains("14pt"));
        for gone in [
            "LXGW WenKai Mono",
            "霞鹜文楷等宽",
            "文泉驿",
            "系统默认推荐",
            "╭──────╮",
            "╰──────╯",
        ] {
            assert!(
                !txt.contains(gone),
                "unexpected '{gone}' in default font tab"
            );
        }
        let reg = &rig.app.hits.registry;
        assert!(
            reg.iter()
                .any(|e| matches!(e.action, UiHitAction::SettingsTab(_)))
        );
        assert_eq!(
            reg.iter()
                .filter(|e| matches!(e.action, UiHitAction::SettingsFontRow(_)))
                .count(),
            1
        );
        assert!(
            rig.app
                .hits
                .panel(PanelZone::SettingsFontSliderTrack)
                .is_some()
        );
        assert_eq!(
            reg.iter()
                .filter(|e| matches!(e.action, UiHitAction::SettingsFontSize(_)))
                .count(),
            FONT_SIZE_OPTIONS.len()
        );

        rig.app.switch_settings_tab(SettingsTab::Theme);
        rig.app
            .select_theme_index(ThemePreset::ClaudeParchment.index());
        rig.draw();
        let theme_txt = rig.text();
        for present in [
            "经典暗曜",
            "德化白瓷",
            "暖棕深咖",
            "杏粉莓红",
            "汝窑天青",
            "纯黑极夜",
            "护眼宣纸",
            "做旧宣纸",
            "✓ 德化白瓷",
            "Aa  文",
            "━━ ━━ ━━",
            "方向键或点击切换",
        ] {
            assert!(
                theme_txt.contains(present),
                "missing '{present}' in theme grid"
            );
        }
        for gone in [
            "Claude 经典暗曜",
            "传统色 ·",
            "古籍 ·",
            "#F3E7CC",
            "#E7CEC3",
            "色板联动预览",
            "温润护眼",
        ] {
            assert!(
                !theme_txt.contains(gone),
                "unexpected '{gone}' in theme grid"
            );
        }
        let theme_rects: Vec<(usize, Rect)> = rig
            .app
            .hits
            .registry
            .iter()
            .filter_map(|e| match e.action {
                UiHitAction::SettingsThemeRow(i) => Some((i, e.rect)),
                _ => None,
            })
            .collect();
        assert_eq!(theme_rects.len(), 8);
        for (_, r) in &theme_rects {
            assert_eq!((r.width, r.height), (18, 5));
        }
        // Row 0 (0..4) share y, Row 1 (4..8) share y = row0 + 6 (5 card + 1 gap), col stride = 20 (18 + 2)
        assert_eq!(theme_rects[0].1.y, theme_rects[3].1.y);
        assert_eq!(theme_rects[4].1.y, theme_rects[0].1.y + 6);
        assert_eq!(theme_rects[1].1.x, theme_rects[0].1.x + 20);

        // 2D grid keyboard navigation: index 1 (德化白瓷) -> Down -> 5 (纯黑极夜) -> Down clamps at 5
        // -> Right -> 6 (护眼宣纸) -> Up -> 2 (暖棕深咖) -> Up clamps at 2 -> Left -> 1 (德化白瓷)
        use ratatui::crossterm::event::KeyCode;
        rig.app
            .handle_settings_key(SettingsTab::Theme, KeyCode::Down);
        assert_eq!(rig.app.ui_settings.theme_preset, ThemePreset::ClaudePitch);
        rig.app
            .handle_settings_key(SettingsTab::Theme, KeyCode::Down);
        assert_eq!(rig.app.ui_settings.theme_preset, ThemePreset::ClaudePitch);
        rig.app
            .handle_settings_key(SettingsTab::Theme, KeyCode::Right);
        assert_eq!(rig.app.ui_settings.theme_preset, ThemePreset::ClaudePaper);
        rig.app.handle_settings_key(SettingsTab::Theme, KeyCode::Up);
        assert_eq!(
            rig.app.ui_settings.theme_preset,
            ThemePreset::ClaudeEspresso
        );
        rig.app.handle_settings_key(SettingsTab::Theme, KeyCode::Up);
        assert_eq!(
            rig.app.ui_settings.theme_preset,
            ThemePreset::ClaudeEspresso
        );
        rig.app
            .handle_settings_key(SettingsTab::Theme, KeyCode::Left);
        assert_eq!(
            rig.app.ui_settings.theme_preset,
            ThemePreset::ClaudeParchment
        );
        rig.draw();
        assert_ne!(rig.buf()[(0, 0)].bg, Color::Rgb(24, 23, 22));
        rig.app.close_modal();
        rig.draw();
        assert_eq!(rig.buf()[(0, 0)].bg, Color::Rgb(243, 231, 204));

        for (preset, bg_hex, fg_hex, expected_rgb) in [
            (
                ThemePreset::ClaudeSand,
                "#E7CEC3",
                "#2B1216",
                Color::Rgb(231, 206, 195),
            ),
            (
                ThemePreset::ClaudeMidnight,
                "#C3D8DC",
                "#182638",
                Color::Rgb(195, 216, 220),
            ),
            (
                ThemePreset::ClaudePaper,
                "#DED6C1",
                "#24201A",
                Color::Rgb(222, 214, 193),
            ),
        ] {
            rig.app.open_settings_modal();
            rig.app.switch_settings_tab(SettingsTab::Theme);
            rig.app.select_theme_index(preset.index());
            assert!(rig.app.theme.is_light);
            assert_eq!(
                (
                    rig.app.theme.bg_hex().as_str(),
                    rig.app.theme.fg_hex().as_str()
                ),
                (bg_hex, fg_hex)
            );
            rig.app.close_modal();
            rig.draw();
            assert_eq!(rig.buf()[(0, 0)].bg, expected_rgb);
        }
    }

    #[test]
    fn settings_font_tab_deduplicates_and_hides_lxgw_and_narrow_theme_grid_uses_2x4() {
        // 1) System mono IS LXGW WenKai Mono (installed) -> deduplicated to 1 row
        let mut rig = MiniUiRig::sized(160, 42);
        rig.app.font_env_override = Some(("LXGW WenKai Mono".into(), true));
        rig.app.ui_settings.font_family = "LXGW WenKai Mono".into();
        rig.app.open_settings_tab(SettingsTab::Font);
        rig.draw();
        let txt1 = rig.text();
        assert!(txt1.contains("系统默认（LXGW WenKai Mono）"));
        assert!(!txt1.contains("霞鹜文楷等宽"));
        assert_eq!(rig.app.font_option_index(), 0);
        assert_eq!(
            rig.app
                .hits
                .registry
                .iter()
                .filter(|e| matches!(e.action, UiHitAction::SettingsFontRow(_)))
                .count(),
            1
        );

        // 2) System mono is NOT LXGW, and LXGW IS installed -> 2 rows
        rig.app.font_env_override = Some(("JetBrains Mono".into(), true));
        rig.app.ui_settings.font_family = "system".into();
        rig.app.open_settings_tab(SettingsTab::Font);
        rig.draw();
        let txt2 = rig.text();
        assert!(txt2.contains("系统默认（JetBrains Mono）"));
        assert!(txt2.contains("霞鹜文楷等宽"));
        assert_eq!(
            rig.app
                .hits
                .registry
                .iter()
                .filter(|e| matches!(e.action, UiHitAction::SettingsFontRow(_)))
                .count(),
            2
        );
        rig.app.select_font_index(1);
        assert_eq!(rig.app.ui_settings.font_family, "LXGW WenKai Mono");
        assert_eq!(rig.app.font_option_index(), 1);
        rig.app.select_font_index(0);
        assert_eq!(rig.app.ui_settings.font_family, "system");
        assert_eq!(rig.app.font_option_index(), 0);

        // 3) LXGW NOT installed -> automatically hidden (1 row), legacy saved LXGW folds to index 0
        rig.app.font_env_override = Some(("DejaVu Sans Mono".into(), false));
        rig.app.ui_settings.font_family = "LXGW WenKai Mono".into();
        rig.app.open_settings_tab(SettingsTab::Font);
        rig.draw();
        let txt3 = rig.text();
        assert!(txt3.contains("系统默认（DejaVu Sans Mono）"));
        assert!(!txt3.contains("霞鹜文楷等宽"));
        assert_eq!(rig.app.font_option_index(), 0);

        // 4) Narrow terminal (width 56 -> body.width < 60) degrades Theme grid to 2 columns
        let mut narrow = MiniUiRig::sized(56, 36);
        narrow.app.open_settings_tab(SettingsTab::Theme);
        narrow.draw();
        let rects: Vec<(usize, Rect)> = narrow
            .app
            .hits
            .registry
            .iter()
            .filter_map(|e| match e.action {
                UiHitAction::SettingsThemeRow(i) => Some((i, e.rect)),
                _ => None,
            })
            .collect();
        assert!(rects.len() >= 4);
        assert_eq!(rects[0].1.y, rects[1].1.y);
        assert_eq!(rects[2].1.x, rects[0].1.x);
        assert_eq!(rects[2].1.y, rects[0].1.y + 6);
    }

    #[test]
    fn aged_parchment_theme_renders_procedural_texture_scroll_and_fallback() {
        let mut rig = MiniUiRig::sized(160, 42);
        rig.app.truecolor_override = Some(true);
        rig.app.messages = (0..16)
            .map(|i| {
                ui_msg(
                    if i % 2 == 0 {
                        MessageRole::User
                    } else {
                        MessageRole::Assistant
                    },
                    &format!("2026-11-17 19:{i:02}:00"),
                    &format!("第 {i} 卷 · 史记本纪选读与松烟墨竹纸排版校验。"),
                )
            })
            .collect();

        rig.app
            .select_theme_index(ThemePreset::AgedParchment.index());
        assert_eq!(
            ThemePreset::AgedParchment.index(),
            ThemePreset::ALL.len() - 1
        );
        assert!(rig.app.theme.is_light);
        assert_eq!(
            (
                rig.app.theme.bg_hex().as_str(),
                rig.app.theme.fg_hex().as_str()
            ),
            ("#E0CFAE", "#2C2620")
        );

        rig.app.auto_follow_chat = false;
        rig.app.chat_scroll = 0;
        rig.draw();

        let buf0 = rig.buf().clone();
        assert_eq!((buf0[(0, 0)].symbol(), buf0[(159, 0)].symbol()), ("┌", "┐"));
        assert_eq!(buf0[(0, 0)].fg, Color::Rgb(165, 58, 48));
        let rgb_sum = |c: Color| match c {
            Color::Rgb(r, g, b) => u16::from(r) + u16::from(g) + u16::from(b),
            other => panic!("expected TrueColor, got {other:?}"),
        };
        let chat = rig.panel(PanelZone::ChatInner);
        let (sample_x, sample_y) = (chat.x + 52, chat.y + chat.height / 2);
        let exp0 =
            aged_paper::sample_aged_paper_rgb(sample_x, sample_y, Rect::new(0, 0, 160, 42), 0);
        assert_eq!(
            buf0[(sample_x, sample_y)].bg,
            Color::Rgb(exp0.0, exp0.1, exp0.2)
        );
        assert!(rgb_sum(buf0[(0, 0)].bg) + 15 < rgb_sum(buf0[(sample_x, sample_y)].bg));

        let (ix, iy) = (chat.y..chat.bottom())
            .flat_map(|y| (chat.x..chat.right()).map(move |x| (x, y)))
            .find(|&(x, y)| buf0[(x, y)].symbol() == "史")
            .expect("pine-soot ink char");
        assert_eq!(buf0[(ix, iy)].fg, Color::Rgb(44, 38, 32));
        assert!(matches!(buf0[(ix, iy)].bg, Color::Rgb(_, _, _)));
        assert!(
            (chat.y..chat.bottom())
                .flat_map(|y| (chat.x..chat.right()).map(move |x| (x, y)))
                .any(|(x, y)| aged_paper::FIBER_GLYPHS.contains(&buf0[(x, y)].symbol()))
        );

        rig.app.chat_scroll = 8;
        rig.draw();
        let exp8 =
            aged_paper::sample_aged_paper_rgb(sample_x, sample_y, Rect::new(0, 0, 160, 42), 8);
        assert_eq!(
            rig.buf()[(sample_x, sample_y)].bg,
            Color::Rgb(exp8.0, exp8.1, exp8.2)
        );

        rig.app.truecolor_override = Some(false);
        rig.draw();
        assert_eq!(
            (rig.buf()[(0, 0)].bg, rig.buf()[(0, 0)].fg),
            (Color::Indexed(223), Color::Indexed(124))
        );
    }
}
