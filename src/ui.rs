pub mod aged_paper;

use crate::app::{
    App, ArchiveFolderMenuAction, ArchiveMoveTarget, ArchiveTreeRow, ChatCacheKey, ChatSelection,
    CopyTarget, InputBuffer, LeftBottomTab, MessageRole, ModalState, OutlineEntry,
    OutlineMenuAction, RightSidebarTab, SessionMenuAction, SettingsTab, SidebarSessionFilter,
    SidebarTreeRow, SkillRepoGroup, SkillsFilterTab, SlashCommandSource, SlashPopupState,
    TodoMenuAction, TodoVisualRowHit, TokenStatsTab, TopConfigItem, compute_skill_repo_groups,
};
use crate::sessions::{
    CategorizedSkillEntry, LiveStepState, ModelTokenSummary, RightFileKind, SessionTokenSummary,
    SkillCategory, TokenBucketTotals, format_api_cost_cny, format_api_cost_usd,
    format_cny_100_amount, format_foreign_100_to_cny, format_token_cn, format_token_speed,
    month_calendar_grid, now_local_gregorian_and_lunar, today_local_ymd_str,
};
use crate::theme::{FONT_OPTIONS, FONT_SIZE_OPTIONS, Theme, ThemePreset};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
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

    if area.height >= 16 {
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // Top box with "AntiGravity"
                Constraint::Min(10),   // Main 3-column body
                Constraint::Length(1), // Bottom footer row with Gregorian + Lunar date
            ])
            .split(area);

        render_top_brand_box(frame, app, vertical[0]);
        render_body(frame, app, vertical[1], &mut paper);
        render_bottom_date_bar(frame, app, vertical[2]);
    } else {
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3), // Top box with "AntiGravity"
                Constraint::Min(10),   // Main 3-column body
            ])
            .split(area);

        render_top_brand_box(frame, app, vertical[0]);
        render_body(frame, app, vertical[1], &mut paper);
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
        Style::default().fg(app.theme.border_accent)
    } else {
        app.theme.border_style()
    }
}

fn render_bottom_date_bar(frame: &mut Frame, app: &mut App, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let textured = app.is_aged_paper_textured();
    let bg = app.theme.bg_base;
    let apply_bg = |st: Style| if textured { st } else { st.bg(bg) };
    let base_style = apply_bg(Style::default().fg(app.theme.fg_secondary));
    let sep_style = apply_bg(Style::default().fg(app.theme.border_dim));

    let full_date = now_local_gregorian_and_lunar();
    let (cpu_text, cpu_color) = match app.sys_cpu_pct {
        Some(pct) => {
            let fg = if pct >= 88.0 {
                app.theme.accent_red
            } else if pct >= 70.0 {
                app.theme.accent_amber
            } else {
                app.theme.fg_secondary
            };
            (format!("CPU {pct:.1}%"), fg)
        }
        None => ("CPU --.-%".to_string(), app.theme.fg_secondary),
    };
    let (mem_text, mem_color) = match app.sys_mem {
        Some(m) => {
            let fg = if m.percent >= 90.0 {
                app.theme.accent_red
            } else if m.percent >= 75.0 {
                app.theme.accent_amber
            } else {
                app.theme.fg_secondary
            };
            (
                format!(
                    "内存 {:.1}/{:.1}G ({:.0}%)",
                    m.used_gib, m.total_gib, m.percent
                ),
                fg,
            )
        }
        None => ("内存 --/--G".to_string(), app.theme.fg_secondary),
    };

    let raw_spans = vec![
        Span::styled(full_date, base_style),
        Span::styled(" | ", sep_style),
        Span::styled(cpu_text, apply_bg(Style::default().fg(cpu_color))),
        Span::styled(" | ", sep_style),
        Span::styled(mem_text, apply_bg(Style::default().fg(mem_color))),
    ];

    let total_w = area.width as usize;
    let settings_lbl = " \u{F013} ";
    let settings_w = settings_lbl.width();
    let show_settings = total_w >= settings_w + 3;
    let right_account = app
        .logged_in_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && area.width >= 32)
        .map(|acct| {
            let max_acct_w = (total_w / 2).saturating_sub(settings_w + 1).max(12);
            truncate_str(acct, max_acct_w)
        });

    let acct_part_w = right_account.as_ref().map_or(0, |a| a.width() + 1);
    let right_block_w = if show_settings {
        acct_part_w + settings_w + 1
    } else {
        acct_part_w + 1
    };
    let max_left_w = total_w.saturating_sub(right_block_w + 2);
    let mut clipped_spans = truncate_spans(raw_spans, max_left_w);
    let left_w: usize = clipped_spans.iter().map(|s| s.content.width()).sum();

    let mut spans = Vec::with_capacity(clipped_spans.len() + 8);
    spans.push(Span::styled(" ", apply_bg(Style::default())));
    spans.append(&mut clipped_spans);

    let used = 1 + left_w + right_block_w;
    if total_w >= used {
        let gap = total_w - used;
        if gap > 0 {
            spans.push(Span::styled(" ".repeat(gap), apply_bg(Style::default())));
        }
    }
    if let Some(acct) = right_account {
        spans.push(Span::styled(acct, base_style));
        if show_settings {
            spans.push(Span::styled(" ", apply_bg(Style::default())));
        }
    }
    if show_settings {
        let settings_active = matches!(app.modal, ModalState::Settings { .. });
        if settings_active {
            let st = Style::default()
                .fg(app.theme.bg_base)
                .bg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD);
            spans.push(Span::styled(settings_lbl, st));
        } else {
            let label_st = apply_bg(
                Style::default()
                    .fg(app.theme.accent_amber)
                    .add_modifier(Modifier::BOLD),
            );
            spans.push(Span::styled(settings_lbl, label_st));
        }
        spans.push(Span::styled(" ", apply_bg(Style::default())));
        let settings_x = area.right().saturating_sub((settings_w + 1) as u16);
        app.hits.settings_btn = Some(Rect {
            x: settings_x,
            y: area.y,
            width: settings_w as u16,
            height: 1,
        });
    } else if !spans.is_empty() {
        spans.push(Span::styled(" ", apply_bg(Style::default())));
    }

    frame.render_widget(
        Paragraph::new(Line::from(spans)).style(optional_panel_style(app, bg)),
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

const SIDEBAR_SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn render_border_tabs(
    frame: &mut Frame,
    area: Rect,
    titles: &[&str],
    selected: usize,
    app: &App,
    textured: bool,
) -> Vec<Rect> {
    let widths: Vec<u16> = titles.iter().map(|t| t.width() as u16).collect();
    let div_w = 1u16;
    let max_tabs_w = area.width.saturating_sub(4);
    let natural_w: u16 =
        widths.iter().sum::<u16>() + (titles.len().saturating_sub(1) as u16) * div_w;
    let total_tabs_w = natural_w.min(max_tabs_w);
    if area.width < 12 || total_tabs_w == 0 {
        return Vec::new();
    }

    let tabs_x = area.x + 2;
    let tabs_rect = Rect {
        x: tabs_x,
        y: area.y,
        width: total_tabs_w,
        height: 1,
    };
    let mut div_st = Style::default().fg(app.theme.border_dim);
    let mut tab_st = Style::default().fg(app.theme.fg_secondary);
    if !textured {
        div_st = div_st.bg(app.theme.bg_panel);
        tab_st = tab_st.bg(app.theme.bg_surface);
    }
    let lines: Vec<Line<'static>> = titles
        .iter()
        .map(|t| Line::from((*t).to_string()))
        .collect();
    let tabs = Tabs::new(lines)
        .select(selected.min(titles.len().saturating_sub(1)))
        .padding("", "")
        .divider(Span::styled("│", div_st))
        .style(tab_st)
        .highlight_style(
            Style::default()
                .fg(app.theme.bg_panel)
                .bg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        );
    frame.render_widget(tabs, tabs_rect);

    let right_limit = tabs_x + total_tabs_w;
    let mut hit_rects = Vec::with_capacity(titles.len());
    let mut cur_x = tabs_x;
    for (idx, &w) in widths.iter().enumerate() {
        if cur_x >= right_limit {
            break;
        }
        let clipped_w = w.min(right_limit - cur_x);
        hit_rects.push(Rect {
            x: cur_x,
            y: area.y,
            width: clipped_w,
            height: 1,
        });
        cur_x = cur_x.saturating_add(clipped_w + if idx + 1 < widths.len() { div_w } else { 0 });
    }
    hit_rects
}

fn apply_aged_paper_scroll_pane(
    frame: &mut Frame,
    area: Rect,
    paper: &mut PaperRenderContext,
    scroll: usize,
) {
    if paper.textured && scroll > 0 {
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
                scroll,
            );
            paper.scroll_regions.push((border_inner, scroll));
        }
    }
}

fn render_panel_scrollbar(
    frame: &mut Frame,
    app: &App,
    area: Rect,
    inner: Rect,
    max_s: usize,
    pos: usize,
) -> Rect {
    let sb_area = Rect {
        x: area.right().saturating_sub(2),
        y: inner.y,
        width: 1,
        height: inner.height,
    };
    let mut sb_state = ScrollbarState::new(max_s + 1).position(pos);
    let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .track_style(Style::default().fg(app.theme.border_dim))
        .thumb_symbol("┃")
        .thumb_style(Style::default().fg(app.theme.accent_brand));
    frame.render_stateful_widget(sb, sb_area, &mut sb_state);
    sb_area
}

/// Top box with `AntiGravity` on the left and `[ CLI ]` `[ 󰖰 ]` `[ 󰖯 ]`/`[ 󰖲 ]` `[ 󰖭 ]` buttons on the right.
fn render_top_brand_box(frame: &mut Frame, app: &mut App, area: Rect) {
    let textured = app.is_aged_paper_textured();
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(panel_border_type(app))
        .border_style(panel_border_style(app, true))
        .padding(Padding::horizontal(1))
        .style(optional_panel_style(app, app.theme.bg_panel));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width > 0 && inner.height > 0 {
        let brand = "AntiGravity";
        let brand_w = (brand.width() as u16).min(inner.width);
        let brand_rect = Rect {
            x: inner.x,
            y: inner.y,
            width: brand_w,
            height: 1,
        };
        let title = Line::from(Span::styled(
            truncate_str(brand, inner.width as usize),
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        ));
        frame.render_widget(Paragraph::new(title), brand_rect);

        let cli_lbl = "[ CLI ]";
        let min_inner = " \u{F05B0} ";
        let min_lbl = "[ \u{F05B0} ]";
        let max_inner = if app.window_maximized {
            " \u{F05B2} "
        } else {
            " \u{F05AF} "
        };
        let max_lbl = format!("[{max_inner}]");
        let quit_inner = " \u{F05AD} ";
        let quit_lbl = "[ \u{F05AD} ]";
        let cli_w = cli_lbl.width() as u16;
        let min_w = min_lbl.width() as u16;
        let max_w = max_lbl.width() as u16;
        let quit_w = quit_lbl.width() as u16;
        if inner.width >= brand_w + cli_w + min_w + max_w + quit_w + 6 {
            let quit_x = inner.right().saturating_sub(quit_w);
            let max_x = quit_x.saturating_sub(1 + max_w);
            let min_x = max_x.saturating_sub(1 + min_w);
            let cli_x = min_x.saturating_sub(2 + cli_w);
            let cli_rect = Rect {
                x: cli_x,
                y: inner.y,
                width: cli_w,
                height: 1,
            };
            let min_rect = Rect {
                x: min_x,
                y: inner.y,
                width: min_w,
                height: 1,
            };
            let max_rect = Rect {
                x: max_x,
                y: inner.y,
                width: max_w,
                height: 1,
            };
            let quit_rect = Rect {
                x: quit_x,
                y: inner.y,
                width: quit_w,
                height: 1,
            };

            let quit_active = matches!(app.modal, ModalState::ConfirmQuit);
            let make_pill = |inner_label: &str,
                             accent_fg: Color,
                             active_bg: Color,
                             active: bool|
             -> Line<'static> {
                if active {
                    let st = Style::default()
                        .fg(app.theme.bg_base)
                        .bg(active_bg)
                        .add_modifier(Modifier::BOLD);
                    Line::from(Span::styled(format!("[{inner_label}]"), st))
                } else {
                    let mut bracket_st = Style::default().fg(app.theme.border_dim);
                    let mut label_st = Style::default().fg(accent_fg).add_modifier(Modifier::BOLD);
                    if !textured {
                        bracket_st = bracket_st.bg(app.theme.bg_panel);
                        label_st = label_st.bg(app.theme.bg_panel);
                    }
                    Line::from(vec![
                        Span::styled("[", bracket_st),
                        Span::styled(inner_label.to_string(), label_st),
                        Span::styled("]", bracket_st),
                    ])
                }
            };

            frame.render_widget(
                Paragraph::new(make_pill(
                    " CLI ",
                    app.theme.accent_amber,
                    app.theme.accent_brand,
                    false,
                )),
                cli_rect,
            );
            frame.render_widget(
                Paragraph::new(make_pill(
                    min_inner,
                    app.theme.accent_soft,
                    app.theme.accent_soft,
                    false,
                )),
                min_rect,
            );
            frame.render_widget(
                Paragraph::new(make_pill(
                    max_inner,
                    app.theme.accent_soft,
                    app.theme.accent_soft,
                    false,
                )),
                max_rect,
            );
            frame.render_widget(
                Paragraph::new(make_pill(
                    quit_inner,
                    app.theme.accent_soft,
                    app.theme.accent_red,
                    quit_active,
                )),
                quit_rect,
            );
            app.hits.cli_btn = Some(cli_rect);
            app.hits.minimize_btn = Some(min_rect);
            app.hits.maximize_btn = Some(max_rect);
            app.hits.quit_btn = Some(quit_rect);
        }
    }
}

const LEFT_SIDEBAR_WIDTH: u16 = 38;
const RIGHT_SIDEBAR_WIDTH: u16 = 40;

/// Renders the 3-column body with fixed-width sidebars so widening the window expands only the center column.
fn render_body(frame: &mut Frame, app: &mut App, area: Rect, paper: &mut PaperRenderContext) {
    if area.width < 70 {
        let bottom_h = bottom_panel_height(app, area.width, area.height);
        render_center_column(frame, app, area, bottom_h, paper);
        return;
    }

    if area.width < 105 {
        let left_w = 34u16.min(area.width / 3);
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(left_w), Constraint::Min(30)])
            .split(area);
        let bottom_h = bottom_panel_height(app, cols[0].width, area.height);
        render_left_column(frame, app, cols[0], bottom_h, paper);
        render_center_column(frame, app, cols[1], bottom_h, paper);
        return;
    }

    let (left_w, right_w) = if area.width < 120 {
        (34u16, 36u16)
    } else {
        (LEFT_SIDEBAR_WIDTH, RIGHT_SIDEBAR_WIDTH)
    };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(left_w),
            Constraint::Min(35),
            Constraint::Length(right_w),
        ])
        .split(area);

    let bottom_h = bottom_panel_height(app, cols[0].width, area.height);
    render_left_column(frame, app, cols[0], bottom_h, paper);
    render_center_column(frame, app, cols[1], bottom_h, paper);
    render_right_column(frame, app, cols[2], paper);
}

/// Shared height for the left-bottom `TODO` card and center-bottom composer box so
/// their horizontal borders align cleanly across columns.
fn bottom_panel_height(_app: &App, _left_col_width: u16, column_height: u16) -> u16 {
    if column_height < 18 {
        6
    } else if column_height < 26 {
        7
    } else {
        9
    }
}

/// Left column: Top = Global config (`规则` / `技能` / `About Me`), Middle = Workspace-grouped session tree (`会话(N)`), Bottom = `TODO │ 汇率 │ 定时任务`.
fn render_left_column(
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

/// Right column: Top standalone 4-tab `Token统计` card (`热力│当前│今日│总计`),
/// middle tabbed `对话大纲 │ 改动与产物(N)` panel, and optional pull-out `/btw` card at the bottom.
fn render_right_column(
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
                || matches!(app.modal, ModalState::SidebarFilterMenu { .. });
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

fn render_center_column(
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

fn wrap_plain_width(text: &str, max_w: usize) -> Vec<String> {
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

fn render_slash_command_popup(frame: &mut Frame, app: &mut App) {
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

fn render_modal(frame: &mut Frame, app: &mut App, full_area: Rect) {
    let blink_on = app.cursor_blink_visible();
    match &app.modal {
        ModalState::None => {}
        ModalState::RenameSession { input, .. } => {
            let input = input.clone();
            let area = centered_rect(58, 7, full_area);
            begin_frosted_modal_box(
                frame.buffer_mut(),
                &mut app.hits,
                full_area,
                area,
                app.theme,
            );

            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.border_accent))
                .title(Span::styled(
                    " 编辑会话名称 ",
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD),
                ))
                .padding(Padding::horizontal(1))
                .style(Style::default().bg(app.theme.bg_panel));
            let inner = block.inner(area);
            frame.render_widget(block, area);

            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let field_block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.border_dim))
                .padding(Padding::horizontal(1))
                .style(Style::default().bg(app.theme.bg_base));
            let field_inner = field_block.inner(rows[0]);
            frame.render_widget(field_block, rows[0]);

            let mut spans = vec![Span::styled(
                input.text.clone(),
                Style::default().fg(app.theme.fg_primary),
            )];
            if blink_on && input.char_cursor >= input.text.chars().count() {
                spans.push(Span::styled(
                    "▁",
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), field_inner);

            if field_inner.width > 1 && field_inner.height >= 1 {
                let cx = field_inner
                    .x
                    .saturating_add(input.cursor_display_width() as u16)
                    .min(field_inner.right().saturating_sub(1));
                frame.set_cursor_position((cx, field_inner.y));
            }

            if rows.len() > 2 && rows[2].height >= 1 {
                render_modal_buttons(
                    frame,
                    app,
                    rows[2],
                    " [Enter 保存] ",
                    app.theme.accent_green,
                    " [Esc 取消] ",
                );
            }
        }
        ModalState::ConfirmDeleteSession { title, .. } => {
            let title = title.clone();
            let area = centered_rect(60, 7, full_area);
            begin_frosted_modal_box(
                frame.buffer_mut(),
                &mut app.hits,
                full_area,
                area,
                app.theme,
            );

            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.accent_red))
                .title(Span::styled(
                    " 确认删除会话 ",
                    Style::default()
                        .fg(app.theme.accent_red)
                        .add_modifier(Modifier::BOLD),
                ))
                .padding(Padding::horizontal(1))
                .style(Style::default().bg(app.theme.bg_panel));
            let inner = block.inner(area);
            frame.render_widget(block, area);

            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let msg = vec![
                Line::from(vec![
                    Span::styled(
                        "确认永久删除会话：",
                        Style::default().fg(app.theme.fg_primary),
                    ),
                    Span::styled(
                        format!("「{title}」"),
                        Style::default()
                            .fg(app.theme.accent_amber)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled("？", Style::default().fg(app.theme.fg_primary)),
                ]),
                Line::from(Span::styled(
                    "将同步清理本地对话记录与数据库索引，删除后不可恢复。",
                    Style::default().fg(app.theme.fg_muted),
                )),
            ];
            frame.render_widget(Paragraph::new(msg).wrap(Wrap { trim: true }), rows[0]);

            if rows.len() > 2 && rows[2].height >= 1 {
                render_modal_buttons(
                    frame,
                    app,
                    rows[2],
                    " [Enter 确认删除] ",
                    app.theme.accent_red,
                    " [Esc 取消] ",
                );
            }
        }
        ModalState::Settings {
            tab,
            font_cursor,
            theme_cursor,
            help_scroll,
            catalog,
            family_idx,
            tier_indices,
        } => {
            render_settings_modal(
                frame,
                app,
                full_area,
                *tab,
                *font_cursor,
                *theme_cursor,
                *help_scroll,
                &catalog.clone(),
                *family_idx,
                &tier_indices.clone(),
            );
        }
        ModalState::WorkspaceContextMenu {
            workspace_label,
            anchor_x,
            anchor_y,
            items,
            selected,
            ..
        } => {
            let entries: Vec<(&str, bool)> = items.iter().map(|it| (it.label(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(workspace_label, 22),
                app.theme.accent_amber,
                (*anchor_x, *anchor_y),
                (22, 38),
                &entries,
                *selected,
            );
        }
        ModalState::SessionContextMenu {
            session_title,
            anchor_x,
            anchor_y,
            items,
            selected,
            ..
        } => {
            let entries: Vec<(&str, bool)> = items
                .iter()
                .map(|it| (it.label(), matches!(it, SessionMenuAction::Delete)))
                .collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(session_title, 20),
                app.theme.accent_soft,
                (*anchor_x, *anchor_y),
                (20, 34),
                &entries,
                *selected,
            );
        }
        ModalState::ArchiveHeaderContextMenu {
            anchor_x,
            anchor_y,
            items,
            selected,
        } => {
            let entries: Vec<(&str, bool)> = items.iter().map(|it| (it.label(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                "归档",
                app.theme.accent_soft,
                (*anchor_x, *anchor_y),
                (20, 32),
                &entries,
                *selected,
            );
        }
        ModalState::ArchiveFolderContextMenu {
            folder_name,
            anchor_x,
            anchor_y,
            items,
            selected,
        } => {
            let entries: Vec<(&str, bool)> = items
                .iter()
                .map(|it| (it.label(), matches!(it, ArchiveFolderMenuAction::Delete)))
                .collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(folder_name, 20),
                app.theme.accent_amber,
                (*anchor_x, *anchor_y),
                (20, 32),
                &entries,
                *selected,
            );
        }
        ModalState::MoveArchiveSessionMenu {
            session_id,
            anchor_x,
            anchor_y,
            items,
            selected,
            ..
        } => {
            let cur_folder = app.archived_session_folders.get(session_id).cloned();
            let owned_labels: Vec<String> = items
                .iter()
                .map(|t| match t {
                    ArchiveMoveTarget::ArchiveRoot => "归档根目录".to_string(),
                    ArchiveMoveTarget::ExistingFolder(name) => {
                        if cur_folder.as_deref() == Some(name.as_str()) {
                            format!("✓ {name}")
                        } else {
                            name.clone()
                        }
                    }
                    ArchiveMoveTarget::CreateNewFolder => "+ 新建虚拟文件夹...".to_string(),
                })
                .collect();
            let entries: Vec<(&str, bool)> =
                owned_labels.iter().map(|s| (s.as_str(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                "移动到...",
                app.theme.accent_brand,
                (*anchor_x, *anchor_y),
                (22, 36),
                &entries,
                *selected,
            );
        }
        ModalState::CreateArchiveFolder {
            move_session_id,
            input,
            error,
        } => {
            let input = input.clone();
            let error = error.clone();
            let hint = if move_session_id.is_some() {
                "输入虚拟文件夹名称，创建后将立即移入当前会话"
            } else {
                "输入新建归档虚拟文件夹名称，按 Enter 确认创建"
            };
            render_text_input_modal(
                frame,
                app,
                full_area,
                blink_on,
                TextInputModalSpec {
                    width: 60,
                    title: " 新建归档虚拟文件夹 ",
                    title_color: app.theme.accent_green,
                    hint,
                    confirm_label: " [Enter 创建] ",
                    confirm_color: app.theme.accent_green,
                },
                &input,
                error.as_deref(),
            );
        }
        ModalState::RenameArchiveFolder { input, error, .. } => {
            let input = input.clone();
            let error = error.clone();
            render_text_input_modal(
                frame,
                app,
                full_area,
                blink_on,
                TextInputModalSpec {
                    width: 60,
                    title: " 重命名归档文件夹 ",
                    title_color: app.theme.accent_brand,
                    hint: "输入新的虚拟文件夹名称，按 Enter 确认保存",
                    confirm_label: " [Enter 保存] ",
                    confirm_color: app.theme.accent_brand,
                },
                &input,
                error.as_deref(),
            );
        }
        ModalState::RightFileContextMenu {
            title,
            anchor_x,
            anchor_y,
            items,
            selected,
            ..
        } => {
            let entries: Vec<(&str, bool)> = items.iter().map(|it| (it.label(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(title, 20),
                app.theme.accent_soft,
                (*anchor_x, *anchor_y),
                (20, 34),
                &entries,
                *selected,
            );
        }
        ModalState::TodoContextMenu {
            todo_title,
            anchor_x,
            anchor_y,
            items,
            selected,
            ..
        } => {
            let entries: Vec<(&str, bool)> = items
                .iter()
                .map(|it| (it.label(), matches!(it, TodoMenuAction::Delete)))
                .collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(todo_title, 20),
                app.theme.accent_soft,
                (*anchor_x, *anchor_y),
                (18, 30),
                &entries,
                *selected,
            );
        }
        ModalState::ComposerContextMenu {
            anchor_x,
            anchor_y,
            items,
            selected,
        } => {
            let entries: Vec<(&str, bool)> = items.iter().map(|it| (it.label(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                "输入框",
                app.theme.accent_brand,
                (*anchor_x, *anchor_y),
                (14, 24),
                &entries,
                *selected,
            );
        }
        ModalState::AddWorkspace { input, error } => {
            let input = input.clone();
            let error = error.clone();
            render_text_input_modal(
                frame,
                app,
                full_area,
                blink_on,
                TextInputModalSpec {
                    width: 64,
                    title: " 添加工作区（挂载本地文件夹） ",
                    title_color: app.theme.accent_green,
                    hint: "输入绝对路径或 ~/ 路径，确认后将自动新建首条会话",
                    confirm_label: " [Enter 添加] ",
                    confirm_color: app.theme.accent_green,
                },
                &input,
                error.as_deref(),
            );
        }
        ModalState::RenameArtifact { input, error, .. } => {
            let input = input.clone();
            let error = error.clone();
            render_text_input_modal(
                frame,
                app,
                full_area,
                blink_on,
                TextInputModalSpec {
                    width: 60,
                    title: " 重命名产物 ",
                    title_color: app.theme.accent_brand,
                    hint: "直接修改文件名（含扩展名），按 Enter 确认保存",
                    confirm_label: " [Enter 重命名] ",
                    confirm_color: app.theme.accent_brand,
                },
                &input,
                error.as_deref(),
            );
        }
        ModalState::FilePicker {
            all_files,
            filter,
            filtered,
            selected,
            list_scroll,
            ..
        } => {
            let filter = filter.clone();
            let filtered = filtered.clone();
            let all_count = all_files.len();
            let selected = *selected;
            let list_scroll = *list_scroll;

            let area = centered_rect(72, 16, full_area);
            begin_frosted_modal_box(
                frame.buffer_mut(),
                &mut app.hits,
                full_area,
                area,
                app.theme,
            );

            let block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.border_accent))
                .title(Span::styled(
                    " 引用工作区文件 (@) ",
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD),
                ))
                .padding(Padding::horizontal(1))
                .style(Style::default().bg(app.theme.bg_panel));
            let inner = block.inner(area);
            frame.render_widget(block, area);
            app.hits.file_picker_area = Some(area);

            if inner.height < 3 || inner.width == 0 {
                return;
            }

            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(1),
                ])
                .split(inner);

            let count_lbl = format!(" {}/{} ", filtered.len(), all_count);
            let count_w = count_lbl.width();
            let filter_max = (rows[0].width as usize).saturating_sub(8 + count_w);
            let filter_disp = truncate_str(&filter.text, filter_max);
            let filter_disp_w = filter_disp.width();
            let mut f_spans = vec![
                Span::styled(
                    "过滤: ",
                    Style::default()
                        .fg(app.theme.accent_soft)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(filter_disp, Style::default().fg(app.theme.fg_primary)),
            ];
            if blink_on {
                f_spans.push(Span::styled(
                    "▁",
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            let used_w: usize = f_spans.iter().map(|s| s.content.width()).sum();
            let pad = (rows[0].width as usize).saturating_sub(used_w + count_w);
            if pad > 0 {
                f_spans.push(Span::raw(" ".repeat(pad)));
            }
            f_spans.push(Span::styled(
                count_lbl,
                Style::default().fg(app.theme.fg_muted),
            ));
            frame.render_widget(Paragraph::new(Line::from(f_spans)), rows[0]);
            if rows[0].width > 6 && rows[0].height >= 1 {
                let cx = rows[0]
                    .x
                    .saturating_add(
                        ("过滤: ".width() + filter.cursor_display_width().min(filter_disp_w))
                            as u16,
                    )
                    .min(rows[0].right().saturating_sub(1));
                frame.set_cursor_position((cx, rows[0].y));
            }

            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(rows[1].width as usize),
                    Style::default().fg(app.theme.border_dim),
                )),
                rows[1],
            );

            let list_area = rows[2];
            app.hits.file_picker_list_inner = Some(Rect {
                x: area.x.saturating_add(1),
                y: list_area.y,
                width: area.width.saturating_sub(2),
                height: list_area.height,
            });

            if filtered.is_empty() {
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        "未找到匹配的工作区文件",
                        Style::default().fg(app.theme.fg_muted),
                    ))),
                    list_area,
                );
            } else {
                let win = list_area.height as usize;
                let end = (list_scroll + win).min(filtered.len());
                let file_lines: Vec<Line<'static>> = filtered[list_scroll..end]
                    .iter()
                    .enumerate()
                    .map(|(offset, rel)| {
                        let idx = list_scroll + offset;
                        let is_sel = idx == selected;
                        let pfx = if is_sel { "▸ @" } else { "  @" };
                        let st = if is_sel {
                            Style::default()
                                .fg(app.theme.accent_brand)
                                .bg(app.theme.bg_highlight)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(app.theme.fg_primary)
                        };
                        Line::from(Span::styled(
                            pad_or_truncate(&format!("{pfx}{rel}"), list_area.width as usize),
                            st,
                        ))
                    })
                    .collect();
                frame.render_widget(Paragraph::new(file_lines), list_area);
            }
        }
        ModalState::McpPlaceholder => {
            let w = 58u16.min(full_area.width.saturating_sub(4)).max(32);
            let h = 9u16.min(full_area.height.saturating_sub(4)).max(7);
            let (area, inner) = render_centered_dialog_box(
                frame,
                app,
                full_area,
                w,
                h,
                " MCP 服务管理 (功能布局预留) ",
            );
            app.hits.center_modal_area = Some(area);

            if inner.width < 10 || inner.height < 3 {
                return;
            }
            let body_h = inner.height.saturating_sub(2);
            let body_rect = Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: body_h,
            };
            let bw = body_rect.width as usize;
            let info_lines = vec![
                Line::from(Span::styled(
                    truncate_str("· MCP 按钮与弹窗入口已就位，具体管理功能待后续实现", bw),
                    Style::default().fg(app.theme.fg_primary),
                )),
                Line::from(Span::styled(
                    truncate_str("· 后续将支持查看服务状态、启用/禁用与增删配置", bw),
                    Style::default().fg(app.theme.fg_secondary),
                )),
            ];
            frame.render_widget(Paragraph::new(info_lines), body_rect);

            let sep_rect = Rect {
                x: inner.x,
                y: inner.y + body_h,
                width: inner.width,
                height: 1,
            };
            let foot_rect = Rect {
                x: inner.x,
                y: inner.y + body_h + 1,
                width: inner.width,
                height: 1,
            };
            render_centered_dialog_footer(frame, app, sep_rect, foot_rect, "当前：仅界面占位");
        }
        ModalState::Btw => {
            let Some(drawer) = app.btw_drawer.clone() else {
                return;
            };
            let q = drawer.question;
            let model_badge = drawer.model_label;
            let ans_opt = drawer.answer;
            let has_ans = ans_opt.is_some();
            let err_opt = drawer.error;
            let cur_scroll = drawer.scroll as usize;

            let w = 82u16.min(full_area.width.saturating_sub(4)).max(36);
            let h = 24u16.min(full_area.height.saturating_sub(4)).max(12);
            let (area, inner) =
                render_centered_dialog_box(frame, app, full_area, w, h, " 顺便问一下 (/btw) ");
            app.hits.center_modal_area = Some(area);

            if inner.width < 12 || inner.height < 6 {
                return;
            }

            // Row 0: Question + active model badge
            let q_rect = Rect {
                x: inner.x,
                y: inner.y,
                width: inner.width,
                height: 1,
            };
            let badge_txt = format!("[{model_badge}]");
            let badge_w = badge_txt.width();
            let q_prefix = "Q: ";
            let max_q_w = (inner.width as usize)
                .saturating_sub(q_prefix.width() + badge_w + 2)
                .max(6);
            let q_disp = truncate_str(&q, max_q_w);
            let q_gap = (inner.width as usize)
                .saturating_sub(q_prefix.width() + q_disp.width() + badge_w)
                .max(1);
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        q_prefix,
                        Style::default()
                            .fg(app.theme.accent_brand)
                            .bg(app.theme.bg_panel)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        q_disp,
                        Style::default()
                            .fg(app.theme.fg_primary)
                            .bg(app.theme.bg_panel)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(" ".repeat(q_gap), Style::default().bg(app.theme.bg_panel)),
                    Span::styled(
                        badge_txt,
                        Style::default()
                            .fg(app.theme.accent_amber)
                            .bg(app.theme.bg_panel),
                    ),
                ])),
                q_rect,
            );

            // Row 1: top divider
            let top_sep = Rect {
                x: inner.x,
                y: inner.y + 1,
                width: inner.width,
                height: 1,
            };
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(top_sep.width as usize),
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                )),
                top_sep,
            );

            // Middle body (Markdown answer / error / live spinner)
            let body_h = inner.height.saturating_sub(4);
            let body_rect = Rect {
                x: inner.x,
                y: inner.y + 2,
                width: inner.width,
                height: body_h,
            };

            let mut max_s_out = 0usize;
            let mut clamped_scroll_out = 0usize;

            if let Some(err) = err_opt {
                let err_lines: Vec<Line<'static>> = wrap_plain_width(&err, inner.width as usize)
                    .into_iter()
                    .take(body_h as usize)
                    .map(|l| {
                        Line::from(Span::styled(
                            l,
                            Style::default()
                                .fg(app.theme.accent_red)
                                .bg(app.theme.bg_panel),
                        ))
                    })
                    .collect();
                frame.render_widget(Paragraph::new(err_lines), body_rect);
            } else if let Some(ans) = ans_opt {
                let mut md_lines = crate::markdown::render_markdown_with_meta(
                    &ans,
                    inner.width.max(12),
                    app.theme,
                )
                .0;
                let has_sb = md_lines.len() > body_h as usize && body_h > 0 && inner.width > 16;
                let content_w = if has_sb {
                    inner.width.saturating_sub(1).max(12)
                } else {
                    inner.width
                };
                if has_sb {
                    md_lines =
                        crate::markdown::render_markdown_with_meta(&ans, content_w, app.theme).0;
                }
                max_s_out = md_lines.len().saturating_sub(body_h as usize);
                clamped_scroll_out = cur_scroll.min(max_s_out);
                let end = (clamped_scroll_out + body_h as usize).min(md_lines.len());
                let slice_rect = Rect {
                    x: body_rect.x,
                    y: body_rect.y,
                    width: content_w,
                    height: body_rect.height,
                };
                frame.render_widget(
                    Paragraph::new(md_lines[clamped_scroll_out..end].to_vec())
                        .style(Style::default().bg(app.theme.bg_panel)),
                    slice_rect,
                );
                if has_sb {
                    let _ = render_panel_scrollbar(
                        frame,
                        app,
                        area,
                        body_rect,
                        max_s_out,
                        clamped_scroll_out,
                    );
                }
            } else {
                const BTW_SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let spin = BTW_SPINNER[app.global_spinner_frame() % BTW_SPINNER.len()];
                let elapsed = app.btw_elapsed_secs();
                let wait_lines = vec![
                    Line::default(),
                    Line::from(vec![
                        Span::styled(
                            format!("  {spin} "),
                            Style::default()
                                .fg(app.theme.accent_green)
                                .bg(app.theme.bg_panel)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!(
                                "正在基于当前会话上下文独立思考（不打断主任务）… {elapsed:.1}s"
                            ),
                            Style::default()
                                .fg(app.theme.fg_primary)
                                .bg(app.theme.bg_panel),
                        ),
                    ]),
                    Line::from(Span::styled(
                        "    答案仅显示在此浮窗，不会写入主对话记录；按 Esc 或 Ctrl+X 可取消",
                        Style::default()
                            .fg(app.theme.fg_muted)
                            .bg(app.theme.bg_panel),
                    )),
                ];
                frame.render_widget(
                    Paragraph::new(wait_lines).style(Style::default().bg(app.theme.bg_panel)),
                    body_rect,
                );
            }

            if let Some(d_mut) = &mut app.btw_drawer {
                d_mut.scroll = clamped_scroll_out.min(u16::MAX as usize) as u16;
                d_mut.max_scroll = max_s_out.min(u16::MAX as usize) as u16;
            }

            // Bottom separator & footer action row
            let sep_rect = Rect {
                x: inner.x,
                y: inner.y + 2 + body_h,
                width: inner.width,
                height: 1,
            };
            let foot_rect = Rect {
                x: inner.x,
                y: inner.y + 3 + body_h,
                width: inner.width,
                height: 1,
            };
            frame.render_widget(
                Paragraph::new(Span::styled(
                    "─".repeat(sep_rect.width as usize),
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                )),
                sep_rect,
            );

            let copy_lbl = "[ 复制回答 ]";
            let close_lbl = "[ 收回 Esc ]";
            let copy_w = if has_ans { copy_lbl.width() as u16 } else { 0 };
            let close_w = close_lbl.width() as u16;
            let btns_w = if has_ans {
                copy_w + 1 + close_w
            } else {
                close_w
            };
            let left_hint = "独立侧问 · 不写入主对话";
            let max_left_w = (foot_rect.width.saturating_sub(btns_w + 2)) as usize;
            let left_shown = truncate_str(left_hint, max_left_w);
            let gap = (foot_rect.width as usize)
                .saturating_sub(left_shown.width() + btns_w as usize)
                .max(1);

            let mut foot_spans = vec![
                Span::styled(
                    left_shown,
                    Style::default()
                        .fg(app.theme.fg_muted)
                        .bg(app.theme.bg_panel),
                ),
                Span::styled(" ".repeat(gap), Style::default().bg(app.theme.bg_panel)),
            ];
            if has_ans {
                foot_spans.push(Span::styled(
                    copy_lbl,
                    Style::default()
                        .fg(app.theme.accent_green)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ));
                foot_spans.push(Span::styled(" ", Style::default().bg(app.theme.bg_panel)));
            }
            foot_spans.push(Span::styled(
                close_lbl,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ));
            frame.render_widget(Paragraph::new(Line::from(foot_spans)), foot_rect);

            let close_x = foot_rect.right().saturating_sub(close_w);
            app.hits.modal_cancel_btn = Some(Rect {
                x: close_x,
                y: foot_rect.y,
                width: close_w,
                height: 1,
            });
            if has_ans {
                app.hits.btw_copy_btn = Some(Rect {
                    x: close_x.saturating_sub(1 + copy_w),
                    y: foot_rect.y,
                    width: copy_w,
                    height: 1,
                });
            }
        }
        ModalState::SidebarFilterMenu {
            anchor_x,
            anchor_y,
            selected,
        } => {
            let working_cnt = app.working_sessions_count();
            let resident_cnt = app.resident_sessions_count();
            let recent_cnt = app.unarchived_sessions_count();
            let owned = [
                format!(
                    "{}全部",
                    if app.sidebar_filter == SidebarSessionFilter::All {
                        "✓ "
                    } else {
                        "  "
                    }
                ),
                format!(
                    "{}正在工作 ({working_cnt})",
                    if app.sidebar_filter == SidebarSessionFilter::Working {
                        "✓ "
                    } else {
                        "  "
                    }
                ),
                format!(
                    "{}内存常驻 ({resident_cnt})",
                    if app.sidebar_filter == SidebarSessionFilter::Resident {
                        "✓ "
                    } else {
                        "  "
                    }
                ),
                format!(
                    "{}最近活跃 ({recent_cnt})",
                    if app.sidebar_filter == SidebarSessionFilter::RecentlyActive {
                        "✓ "
                    } else {
                        "  "
                    }
                ),
            ];
            let entries: Vec<(&str, bool)> = owned.iter().map(|s| (s.as_str(), false)).collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                "会话筛选",
                app.theme.accent_brand,
                (*anchor_x, *anchor_y),
                (20, 26),
                &entries,
                *selected,
            );
        }
        ModalState::OutlineContextMenu {
            title,
            anchor_x,
            anchor_y,
            items,
            selected,
            ..
        } => {
            let entries: Vec<(&str, bool)> = items
                .iter()
                .map(|it| (it.label(), matches!(it, OutlineMenuAction::Reset)))
                .collect();
            render_flat_context_menu(
                frame,
                app,
                full_area,
                &truncate_str(title, 18),
                app.theme.accent_brand,
                (*anchor_x, *anchor_y),
                (18, 28),
                &entries,
                *selected,
            );
        }
        ModalState::EditOutlineItem { input, .. } => {
            let input = input.clone();
            render_text_input_modal(
                frame,
                app,
                full_area,
                blink_on,
                TextInputModalSpec {
                    width: 60,
                    title: " 编辑大纲内容 ",
                    title_color: app.theme.accent_brand,
                    hint: "输入自定义大纲标题（留空保存可恢复默认自动摘要）",
                    confirm_label: " [Enter 保存] ",
                    confirm_color: app.theme.accent_green,
                },
                &input,
                None,
            );
        }
        ModalState::AgentQuestion { session_key } => {
            let sk = session_key.clone();
            render_agent_question_modal(frame, app, full_area, &sk, blink_on);
        }
        ModalState::GlobalConfigDoc { .. } => {
            render_global_config_doc_modal(frame, app, full_area);
        }
        ModalState::SkillsCatalog { .. } => {
            render_skills_catalog_modal(frame, app, full_area);
        }
        ModalState::ConfirmQuit => {
            let area = centered_rect(52, 7, full_area);
            begin_frosted_modal_box(
                frame.buffer_mut(),
                &mut app.hits,
                full_area,
                area,
                app.theme,
            );
            app.hits.center_modal_area = Some(area);

            let mut block = Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(app.theme.accent_red))
                .title(Span::styled(
                    " 确认退出 ",
                    Style::default()
                        .fg(app.theme.accent_red)
                        .add_modifier(Modifier::BOLD),
                ))
                .padding(Padding::horizontal(1))
                .style(Style::default().bg(app.theme.bg_panel));
            if area.width >= 36 {
                block = block.title_top(
                    Line::from(Span::styled(
                        " [×] ",
                        Style::default()
                            .fg(app.theme.fg_secondary)
                            .bg(app.theme.bg_panel),
                    ))
                    .right_aligned(),
                );
            }
            let inner = block.inner(area);
            frame.render_widget(block, area);

            if inner.width < 10 || inner.height < 3 {
                return;
            }
            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(3),
                    Constraint::Length(1),
                    Constraint::Length(1),
                ])
                .split(inner);

            let msg = vec![
                Line::from(Span::styled(
                    "确认退出 AntiGravity 吗？",
                    Style::default()
                        .fg(app.theme.fg_primary)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    "当前窗口尺寸与会话状态已自动保存。",
                    Style::default()
                        .fg(app.theme.fg_muted)
                        .bg(app.theme.bg_panel),
                )),
            ];
            frame.render_widget(Paragraph::new(msg).wrap(Wrap { trim: true }), rows[0]);

            if rows.len() > 2 && rows[2].height >= 1 {
                render_modal_buttons(
                    frame,
                    app,
                    rows[2],
                    " [Enter 确认退出] ",
                    app.theme.accent_red,
                    " [Esc 取消] ",
                );
            }
        }
    }
}

fn render_centered_dialog_box(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    w: u16,
    h: u16,
    title: &str,
) -> (Rect, Rect) {
    let area = centered_rect(w, h, full_area);
    begin_frosted_modal_box(
        frame.buffer_mut(),
        &mut app.hits,
        full_area,
        area,
        app.theme,
    );

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.border_accent))
        .title(Span::styled(
            truncate_str(title, area.width.saturating_sub(10) as usize),
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_panel));
    if area.width >= 36 {
        block = block.title_top(
            Line::from(Span::styled(
                " [×] ",
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ))
            .right_aligned(),
        );
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    (area, inner)
}

fn render_agent_question_modal(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    session_key: &str,
    blink_on: bool,
) {
    let Some(pq) = app
        .pending_agent_questions
        .get(session_key)
        .and_then(|q| q.front())
        .cloned()
    else {
        return;
    };
    if pq.questions.is_empty() {
        return;
    }
    let extra_queued = app
        .pending_question_count_for_session(session_key)
        .saturating_sub(1);
    let total_q = pq.questions.len();
    let q_idx = pq.current_q.min(total_q - 1);
    let q_item = &pq.questions[q_idx];
    let opt_count = q_item.options.len();
    let cur_row = pq.cursors.get(q_idx).copied().unwrap_or(0).min(opt_count);
    let selected_set = pq.selected_options.get(q_idx).cloned().unwrap_or_default();
    let custom_buf = pq.custom_inputs.get(q_idx).cloned().unwrap_or_default();

    let w = 76u16.min(full_area.width.saturating_sub(4)).max(46);
    let inner_w = w.saturating_sub(4).max(20) as usize;
    let q_wrapped = wrap_plain_width(&q_item.question, inner_w.saturating_sub(8).max(16));
    let tab_rows = if total_q > 1 { 2u16 } else { 0u16 };
    let desired_h = (5 + tab_rows + q_wrapped.len() as u16 + (opt_count as u16 + 1) + 2)
        .clamp(15, 24)
        .min(full_area.height.saturating_sub(4))
        .max(10);

    let title = match (total_q > 1, extra_queued > 0) {
        (true, true) => format!(
            " 请选择 · 问题 {}/{} (+{} 待答) ",
            q_idx + 1,
            total_q,
            extra_queued
        ),
        (true, false) => format!(" 请选择 · 问题 {}/{} ", q_idx + 1, total_q),
        (false, true) => format!(" 请选择 · 交互提问 (+{} 待答) ", extra_queued),
        (false, false) => " 请选择 · 交互提问 ".to_string(),
    };
    let (area, inner) = render_centered_dialog_box(frame, app, full_area, w, desired_h, &title);
    app.hits.center_modal_area = Some(area);
    app.hits.agent_question_tab_btns.clear();
    app.hits.agent_question_option_rows.clear();

    if inner.width < 12 || inner.height < 6 {
        return;
    }

    let mut y = inner.y;
    if total_q > 1 && y + 2 < inner.bottom() {
        let mut tab_spans: Vec<Span<'static>> = Vec::new();
        let mut tab_rects: Vec<(Rect, usize)> = Vec::new();
        let mut cx = inner.x;
        for idx in 0..total_q {
            let lbl = format!(" 问题 {} ", idx + 1);
            let lw = lbl.width() as u16;
            if cx + lw > inner.right() {
                break;
            }
            let is_cur = idx == q_idx;
            let st = if is_cur {
                Style::default()
                    .fg(app.theme.bg_base)
                    .bg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel)
            };
            tab_spans.push(Span::styled(lbl, st));
            tab_rects.push((
                Rect {
                    x: cx,
                    y,
                    width: lw,
                    height: 1,
                },
                idx,
            ));
            cx += lw + 1;
            if idx + 1 < total_q && cx <= inner.right() {
                tab_spans.push(Span::styled(" ", Style::default().bg(app.theme.bg_panel)));
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(tab_spans)),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
        app.hits.agent_question_tab_btns = tab_rects;
        y += 1;
        frame.render_widget(
            Paragraph::new(Span::styled(
                "─".repeat(inner.width as usize),
                Style::default().fg(app.theme.border_dim),
            )),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
        y += 1;
    }

    let footer_start_y = inner.bottom().saturating_sub(2);
    let mode_badge = if q_item.is_multi_select {
        "（多选）"
    } else {
        "（单选）"
    };
    for (line_i, line_txt) in q_wrapped.iter().enumerate() {
        if y >= footer_start_y.saturating_sub(2) {
            break;
        }
        let mut spans = vec![Span::styled(
            line_txt.clone(),
            Style::default()
                .fg(app.theme.fg_primary)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        )];
        if line_i == 0 {
            spans.push(Span::styled(
                format!(" {mode_badge}"),
                Style::default()
                    .fg(app.theme.accent_amber)
                    .bg(app.theme.bg_panel),
            ));
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: inner.x,
                y,
                width: inner.width,
                height: 1,
            },
        );
        y += 1;
    }
    if y < footer_start_y.saturating_sub(1) {
        y += 1;
    }

    let options_avail_h = footer_start_y.saturating_sub(y) as usize;
    let total_rows = opt_count + 1;
    let scroll_start = if total_rows <= options_avail_h || cur_row < options_avail_h {
        0
    } else {
        (cur_row + 1).saturating_sub(options_avail_h)
    };
    let visible_end = (scroll_start + options_avail_h).min(total_rows);

    for row_idx in scroll_start..visible_end {
        if y >= footer_start_y {
            break;
        }
        let is_cur = row_idx == cur_row;
        let row_rect = Rect {
            x: inner.x,
            y,
            width: inner.width,
            height: 1,
        };
        let row_bg = if is_cur {
            app.theme.bg_highlight
        } else {
            app.theme.bg_panel
        };
        let pfx = if is_cur { "▸ " } else { "  " };
        let pfx_st = Style::default()
            .fg(if is_cur {
                app.theme.accent_brand
            } else {
                app.theme.fg_muted
            })
            .bg(row_bg)
            .add_modifier(Modifier::BOLD);

        if row_idx < opt_count {
            let is_checked = selected_set.contains(&row_idx);
            let marker = if q_item.is_multi_select {
                if is_checked { "☑ " } else { "☐ " }
            } else if is_checked {
                "● "
            } else {
                "○ "
            };
            let marker_fg = if is_checked {
                app.theme.accent_green
            } else {
                app.theme.fg_muted
            };
            let num_hint = if row_idx < 9 {
                format!("{}. ", row_idx + 1)
            } else {
                "   ".to_string()
            };
            let label_max = (inner.width as usize).saturating_sub(8);
            let label_disp = truncate_str(&q_item.options[row_idx], label_max);
            let text_fg = if is_cur || is_checked {
                app.theme.fg_primary
            } else {
                app.theme.fg_secondary
            };
            let used = 2 + marker.width() + num_hint.width() + label_disp.width();
            let pad = (inner.width as usize).saturating_sub(used);
            let line = Line::from(vec![
                Span::styled(pfx, pfx_st),
                Span::styled(marker, Style::default().fg(marker_fg).bg(row_bg)),
                Span::styled(num_hint, Style::default().fg(app.theme.fg_muted).bg(row_bg)),
                Span::styled(label_disp, Style::default().fg(text_fg).bg(row_bg)),
                Span::styled(" ".repeat(pad), Style::default().bg(row_bg)),
            ]);
            frame.render_widget(Paragraph::new(line), row_rect);
        } else {
            let has_custom = !custom_buf.text.trim().is_empty();
            let marker = if q_item.is_multi_select {
                if has_custom { "☑ " } else { "☐ " }
            } else if is_cur && (pq.editing_custom || has_custom) {
                "● "
            } else {
                "○ "
            };
            let marker_fg = if has_custom || (is_cur && pq.editing_custom) {
                app.theme.accent_green
            } else {
                app.theme.fg_muted
            };
            let prefix_txt = "其他: ";
            let input_max = (inner.width as usize).saturating_sub(12);
            let disp_input = if pq.editing_custom || has_custom {
                truncate_str(&custom_buf.text, input_max)
            } else {
                "点击或按 Enter 自定义输入".to_string()
            };
            let input_fg = if pq.editing_custom || has_custom {
                app.theme.fg_primary
            } else {
                app.theme.fg_muted
            };
            let mut spans = vec![
                Span::styled(pfx, pfx_st),
                Span::styled(marker, Style::default().fg(marker_fg).bg(row_bg)),
                Span::styled(
                    prefix_txt,
                    Style::default()
                        .fg(app.theme.accent_amber)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(disp_input.clone(), Style::default().fg(input_fg).bg(row_bg)),
            ];
            let mut extra_blink = 0usize;
            if pq.editing_custom && blink_on {
                spans.push(Span::styled(
                    "▁",
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .bg(row_bg)
                        .add_modifier(Modifier::BOLD),
                ));
                extra_blink = 1;
            }
            let used = 2 + marker.width() + prefix_txt.width() + disp_input.width() + extra_blink;
            let pad = (inner.width as usize).saturating_sub(used);
            if pad > 0 {
                spans.push(Span::styled(" ".repeat(pad), Style::default().bg(row_bg)));
            }
            frame.render_widget(Paragraph::new(Line::from(spans)), row_rect);
            if pq.editing_custom && row_rect.width > 12 {
                let caret_x = row_rect
                    .x
                    .saturating_add(
                        (2 + marker.width()
                            + prefix_txt.width()
                            + custom_buf.cursor_display_width().min(input_max))
                            as u16,
                    )
                    .min(row_rect.right().saturating_sub(1));
                frame.set_cursor_position((caret_x, row_rect.y));
            }
        }
        app.hits
            .agent_question_option_rows
            .push((row_rect, row_idx));
        y += 1;
    }

    let sep_rect = Rect {
        x: inner.x,
        y: footer_start_y,
        width: inner.width,
        height: 1,
    };
    let foot_rect = Rect {
        x: inner.x,
        y: footer_start_y.saturating_add(1),
        width: inner.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(sep_rect.width as usize),
            Style::default().fg(app.theme.border_dim),
        )),
        sep_rect,
    );

    let confirm_lbl = if q_idx + 1 < total_q {
        " [Enter 下一题] "
    } else {
        " [Enter 提交] "
    };
    let cancel_lbl = " [Esc 跳过] ";
    let confirm_w = confirm_lbl.width() as u16;
    let cancel_w = cancel_lbl.width() as u16;
    let hint_txt = if q_item.is_multi_select {
        "↑↓/1-9 移动 · Space 勾选 · Enter 确认"
    } else {
        "↑↓/1-9 选择 · Enter 确认"
    };
    let max_hint_w = (foot_rect.width as usize).saturating_sub((confirm_w + cancel_w + 2) as usize);
    let shown_hint = truncate_str(hint_txt, max_hint_w);
    let gap = (foot_rect.width as usize)
        .saturating_sub(shown_hint.width() + confirm_w as usize + cancel_w as usize);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                shown_hint,
                Style::default()
                    .fg(app.theme.fg_muted)
                    .bg(app.theme.bg_panel),
            ),
            Span::styled(" ".repeat(gap), Style::default().bg(app.theme.bg_panel)),
            Span::styled(
                confirm_lbl,
                Style::default()
                    .fg(app.theme.accent_green)
                    .bg(app.theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                cancel_lbl,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ),
        ])),
        foot_rect,
    );
    app.hits.modal_confirm_btn = Some(Rect {
        x: foot_rect.right().saturating_sub(confirm_w + cancel_w),
        y: foot_rect.y,
        width: confirm_w,
        height: 1,
    });
    app.hits.modal_cancel_btn = Some(Rect {
        x: foot_rect.right().saturating_sub(cancel_w),
        y: foot_rect.y,
        width: cancel_w,
        height: 1,
    });
}

fn render_centered_dialog_footer(
    frame: &mut Frame,
    app: &mut App,
    sep_rect: Rect,
    foot_rect: Rect,
    left_label: &str,
) {
    let row_bg = Style::default().bg(app.theme.bg_panel);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(sep_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        sep_rect,
    );

    let close_lbl = "[Esc 关闭]";
    let close_w = close_lbl.width() as u16;
    let max_left_w = (foot_rect.width.saturating_sub(close_w + 2)) as usize;
    let bracket_st = Style::default()
        .fg(app.theme.border_dim)
        .bg(app.theme.bg_panel);
    let close_text_st = Style::default()
        .fg(app.theme.fg_secondary)
        .bg(app.theme.bg_panel);
    let foot_line = Line::from(vec![
        Span::styled(
            pad_or_truncate(left_label, max_left_w),
            Style::default()
                .fg(app.theme.accent_soft)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  ", row_bg),
        Span::styled("[", bracket_st),
        Span::styled("Esc 关闭", close_text_st),
        Span::styled("]", bracket_st),
    ]);
    frame.render_widget(Paragraph::new(foot_line), foot_rect);
    if foot_rect.width > close_w {
        app.hits.modal_cancel_btn = Some(Rect {
            x: foot_rect.right().saturating_sub(close_w),
            y: foot_rect.y,
            width: close_w,
            height: 1,
        });
    }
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

fn render_action_dialog_footer(
    frame: &mut Frame,
    app: &mut App,
    sep_rect: Rect,
    foot_rect: Rect,
    left_hint: &str,
    primary_label: &str,
    secondary_label: &str,
) {
    let row_bg = Style::default().bg(app.theme.bg_panel);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(sep_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        sep_rect,
    );

    let close_lbl = "[ 关闭 ]";
    let prim_w = primary_label.width() as u16;
    let sec_w = secondary_label.width() as u16;
    let close_w = close_lbl.width() as u16;
    let btns_w = prim_w + 1 + sec_w + 1 + close_w;

    let max_left_w = foot_rect.width.saturating_sub(btns_w + 2) as usize;
    let left_shown = truncate_str(left_hint, max_left_w);
    let gap = (foot_rect.width as usize)
        .saturating_sub(left_shown.width() + btns_w as usize)
        .max(1);

    let foot_line = Line::from(vec![
        Span::styled(
            left_shown,
            Style::default()
                .fg(app.theme.fg_muted)
                .bg(app.theme.bg_panel),
        ),
        Span::styled(" ".repeat(gap), row_bg),
        Span::styled(
            primary_label.to_string(),
            Style::default()
                .fg(app.theme.accent_green)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", row_bg),
        Span::styled(
            secondary_label.to_string(),
            Style::default()
                .fg(app.theme.accent_soft)
                .bg(app.theme.bg_panel),
        ),
        Span::styled(" ", row_bg),
        Span::styled(
            close_lbl,
            Style::default()
                .fg(app.theme.fg_secondary)
                .bg(app.theme.bg_panel),
        ),
    ]);
    frame.render_widget(Paragraph::new(foot_line), foot_rect);

    if foot_rect.width >= btns_w {
        let close_x = foot_rect.right().saturating_sub(close_w);
        let sec_x = close_x.saturating_sub(1 + sec_w);
        let prim_x = sec_x.saturating_sub(1 + prim_w);
        app.hits.modal_cancel_btn = Some(Rect {
            x: close_x,
            y: foot_rect.y,
            width: close_w,
            height: 1,
        });
        app.hits.modal_secondary_btn = Some(Rect {
            x: sec_x,
            y: foot_rect.y,
            width: sec_w,
            height: 1,
        });
        app.hits.modal_primary_btn = Some(Rect {
            x: prim_x,
            y: foot_rect.y,
            width: prim_w,
            height: 1,
        });
    }
}

fn render_global_config_doc_modal(frame: &mut Frame, app: &mut App, full_area: Rect) {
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

    let w = 108u16.min(full_area.width.saturating_sub(4)).max(50);
    let h = 30u16.min(full_area.height.saturating_sub(4)).max(14);
    let (area, inner) = render_centered_dialog_box(frame, app, full_area, w, h, &title);
    app.hits.center_modal_area = Some(area);

    if inner.width < 16 || inner.height < 6 {
        return;
    }

    let header_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: 1,
    };
    let top_sep_rect = Rect {
        x: inner.x,
        y: inner.y + 1,
        width: inner.width,
        height: 1,
    };
    let body_h = inner.height.saturating_sub(4);
    let body_rect = Rect {
        x: inner.x,
        y: inner.y + 2,
        width: inner.width,
        height: body_h,
    };
    let bot_sep_rect = Rect {
        x: inner.x,
        y: inner.y + 2 + body_h,
        width: inner.width,
        height: 1,
    };
    let foot_rect = Rect {
        x: inner.x,
        y: inner.y + 3 + body_h,
        width: inner.width,
        height: 1,
    };

    let clamped_sec = if sections.is_empty() {
        0
    } else {
        selected_section.min(sections.len() - 1)
    };
    let count_badge = if sections.is_empty() {
        "空文件".to_string()
    } else {
        format!("第 {}/{} 节", clamped_sec + 1, sections.len())
    };
    let path_disp = shorten_home_display_path(&file_path);
    let prefix_lbl = match item {
        TopConfigItem::Rules => "规则文件: ",
        TopConfigItem::AboutMe => "个人档案: ",
        TopConfigItem::Skills | TopConfigItem::Mcp => "路径: ",
    };
    let max_path_w = (inner.width as usize)
        .saturating_sub(prefix_lbl.width() + count_badge.width() + 2)
        .max(6);
    let shown_path = truncate_str(&path_disp, max_path_w);
    let header_gap = (inner.width as usize)
        .saturating_sub(prefix_lbl.width() + shown_path.width() + count_badge.width())
        .max(1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                prefix_lbl,
                Style::default()
                    .fg(app.theme.accent_soft)
                    .bg(app.theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                shown_path,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ),
            Span::styled(
                " ".repeat(header_gap),
                Style::default().bg(app.theme.bg_panel),
            ),
            Span::styled(
                count_badge,
                Style::default()
                    .fg(app.theme.fg_muted)
                    .bg(app.theme.bg_panel),
            ),
        ])),
        header_rect,
    );

    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(top_sep_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        top_sep_rect,
    );

    let two_pane = !sections.is_empty() && body_rect.width >= 50 && body_rect.height >= 4;
    let (next_outline_scroll, max_s_out, clamped_scroll_out) = if content.trim().is_empty() {
        frame.render_widget(
            Paragraph::new(vec![Line::from(Span::styled(
                "（文件内容为空，点击右下角「编辑」按钮开始编写）",
                Style::default()
                    .fg(app.theme.fg_muted)
                    .bg(app.theme.bg_panel),
            ))])
            .style(Style::default().bg(app.theme.bg_panel)),
            body_rect,
        );
        (0u16, 0usize, 0usize)
    } else if two_pane {
        let left_w = (body_rect.width / 3).clamp(22, 32);
        let left_pane = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: left_w,
            height: body_rect.height,
        };
        let sep_pane = Rect {
            x: body_rect.x + left_w + 1,
            y: body_rect.y,
            width: 1,
            height: body_rect.height,
        };
        let right_pane = Rect {
            x: sep_pane.x + 2,
            y: body_rect.y,
            width: body_rect.width.saturating_sub(left_w + 3),
            height: body_rect.height,
        };
        app.hits.modal_left_pane_rect = Some(left_pane);
        app.hits.modal_right_pane_rect = Some(right_pane);

        // Vertical divider
        let sep_lines: Vec<Line<'static>> = (0..sep_pane.height)
            .map(|_| {
                Line::from(Span::styled(
                    "│",
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                ))
            })
            .collect();
        frame.render_widget(Paragraph::new(sep_lines), sep_pane);

        // Left outline pane (row 0 = header, rows 1.. = clickable section list)
        let list_h = left_pane.height.saturating_sub(1) as usize;
        let mut ol_scroll = outline_scroll as usize;
        if clamped_sec < ol_scroll {
            ol_scroll = clamped_sec;
        } else if list_h > 0 && clamped_sec >= ol_scroll + list_h {
            ol_scroll = clamped_sec + 1 - list_h;
        }
        ol_scroll = ol_scroll.min(sections.len().saturating_sub(list_h.max(1)));

        let mut left_lines: Vec<Line<'static>> = Vec::with_capacity(left_pane.height as usize);
        left_lines.push(Line::from(Span::styled(
            pad_or_truncate("大纲目录", left_w as usize),
            Style::default()
                .fg(app.theme.accent_soft)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        )));
        let end_sec = (ol_scroll + list_h).min(sections.len());
        for (offset, sec) in sections[ol_scroll..end_sec].iter().enumerate() {
            let sec_idx = ol_scroll + offset;
            let is_sel = sec_idx == clamped_sec;
            let marker = if is_sel { "· " } else { "  " };
            let txt = pad_or_truncate(&format!("{marker}{}", sec.title), left_w as usize);
            let st = if is_sel {
                Style::default()
                    .fg(app.theme.accent_brand)
                    .bg(app.theme.bg_highlight)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel)
            };
            left_lines.push(Line::from(Span::styled(txt, st)));
            app.hits.modal_left_rows.push((
                Rect {
                    x: left_pane.x,
                    y: left_pane.y + 1 + offset as u16,
                    width: left_pane.width,
                    height: 1,
                },
                sec_idx,
            ));
        }
        frame.render_widget(
            Paragraph::new(left_lines).style(Style::default().bg(app.theme.bg_panel)),
            left_pane,
        );

        // Right Markdown content pane for selected section
        let sec_md = &sections[clamped_sec].markdown;
        let mut md_lines =
            crate::markdown::render_markdown_with_meta(sec_md, right_pane.width.max(12), app.theme)
                .0;
        let has_sb = md_lines.len() > right_pane.height as usize
            && right_pane.height > 0
            && right_pane.width > 16;
        let content_w = if has_sb {
            right_pane.width.saturating_sub(1).max(12)
        } else {
            right_pane.width
        };
        if has_sb {
            md_lines = crate::markdown::render_markdown_with_meta(sec_md, content_w, app.theme).0;
        }
        let max_s = md_lines.len().saturating_sub(right_pane.height as usize);
        let clamped = (scroll as usize).min(max_s);
        let end = (clamped + right_pane.height as usize).min(md_lines.len());
        let slice_rect = Rect {
            x: right_pane.x,
            y: right_pane.y,
            width: content_w,
            height: right_pane.height,
        };
        frame.render_widget(
            Paragraph::new(md_lines[clamped..end].to_vec())
                .style(Style::default().bg(app.theme.bg_panel)),
            slice_rect,
        );
        if has_sb {
            let sb_rect = render_panel_scrollbar(frame, app, area, right_pane, max_s, clamped);
            app.hits.modal_body_scrollbar = Some(sb_rect);
        }
        (ol_scroll.min(u16::MAX as usize) as u16, max_s, clamped)
    } else {
        app.hits.modal_right_pane_rect = Some(body_rect);
        let mut md_lines =
            crate::markdown::render_markdown_with_meta(&content, inner.width.max(12), app.theme).0;
        let has_sb = md_lines.len() > body_h as usize && body_h > 0 && inner.width > 16;
        let content_w = if has_sb {
            inner.width.saturating_sub(1).max(12)
        } else {
            inner.width
        };
        if has_sb {
            md_lines = crate::markdown::render_markdown_with_meta(&content, content_w, app.theme).0;
        }
        let max_s = md_lines.len().saturating_sub(body_h as usize);
        let clamped = (scroll as usize).min(max_s);
        let end = (clamped + body_h as usize).min(md_lines.len());
        let slice_rect = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: content_w,
            height: body_rect.height,
        };
        frame.render_widget(
            Paragraph::new(md_lines[clamped..end].to_vec())
                .style(Style::default().bg(app.theme.bg_panel)),
            slice_rect,
        );
        if has_sb {
            let sb_rect = render_panel_scrollbar(frame, app, area, body_rect, max_s, clamped);
            app.hits.modal_body_scrollbar = Some(sb_rect);
        }
        (0u16, max_s, clamped)
    };

    if let ModalState::GlobalConfigDoc {
        selected_section: ss_mut,
        outline_scroll: os_mut,
        scroll: s_mut,
        max_scroll: ms_mut,
        ..
    } = &mut app.modal
    {
        *ss_mut = clamped_sec;
        *os_mut = next_outline_scroll;
        *s_mut = clamped_scroll_out.min(u16::MAX as usize) as u16;
        *ms_mut = max_s_out.min(u16::MAX as usize) as u16;
    }

    render_action_dialog_footer(
        frame,
        app,
        bot_sep_rect,
        foot_rect,
        "点击左侧大纲直达 · ←/→ 切章节 · E 编辑",
        "[ 编辑 ]",
        "[ 刷新 ]",
    );
}

fn skill_category_accent(cat: SkillCategory, theme: Theme) -> Color {
    match cat {
        SkillCategory::Builtin => theme.accent_brand,
        SkillCategory::ThirdParty => theme.accent_green,
        SkillCategory::Workspace => theme.accent_amber,
    }
}

fn skill_category_location_hint(cat: SkillCategory, skills_dir: &std::path::Path) -> String {
    match cat {
        SkillCategory::Builtin => "~/.gemini/antigravity-cli/builtin/skills".to_string(),
        SkillCategory::ThirdParty => shorten_home_display_path(skills_dir),
        SkillCategory::Workspace => "当前工作区 .agents/skills".to_string(),
    }
}

fn append_skill_entry_lines(
    sk: &CategorizedSkillEntry,
    cat_color: Color,
    content_w: usize,
    desc_w: usize,
    theme: Theme,
    lines: &mut Vec<Line<'static>>,
) {
    let bg = Style::default().bg(theme.bg_panel);
    let mut badge = String::new();
    if sk.is_symlink {
        if let Some(hint) = &sk.source_hint {
            badge = format!("  [链接: {hint}]");
        } else {
            badge = "  [软链]".to_string();
        }
    }
    let max_name_w = content_w.saturating_sub(4 + badge.width()).max(8);
    let name_disp = truncate_str(&sk.name, max_name_w);
    let mut title_spans = vec![
        Span::styled(
            "  · ",
            Style::default()
                .fg(cat_color)
                .bg(theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            name_disp,
            Style::default()
                .fg(theme.fg_primary)
                .bg(theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if !badge.is_empty() {
        title_spans.push(Span::styled(
            badge,
            Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
        ));
    }
    lines.push(Line::from(title_spans));

    for dline in wrap_plain_width(&sk.description, desc_w)
        .into_iter()
        .take(2)
    {
        lines.push(Line::from(vec![
            Span::styled("    ", bg),
            Span::styled(
                dline,
                Style::default().fg(theme.fg_secondary).bg(theme.bg_panel),
            ),
        ]));
    }
}

fn build_skills_group_lines(
    entries: &[CategorizedSkillEntry],
    group: &SkillRepoGroup,
    skills_dir: &std::path::Path,
    content_w: usize,
    theme: Theme,
) -> Vec<Line<'static>> {
    let cat_color = skill_category_accent(group.category, theme);
    let matching: Vec<&CategorizedSkillEntry> = entries
        .iter()
        .filter(|e| {
            e.category == group.category
                && group.repo_key.as_ref().is_none_or(|rk| &e.repo_group == rk)
        })
        .collect();

    let head_title = format!("── {} ({} 项) ", group.label, matching.len());
    let loc_hint = skill_category_location_hint(group.category, skills_dir);
    let remain_w = content_w.saturating_sub(head_title.width() + 1);
    let shown_loc = truncate_str(&loc_hint, remain_w);
    let mut lines = vec![Line::from(vec![
        Span::styled(
            head_title,
            Style::default()
                .fg(cat_color)
                .bg(theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            shown_loc,
            Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
        ),
    ])];

    let desc_w = content_w.saturating_sub(4).max(12);
    for sk in matching {
        append_skill_entry_lines(sk, cat_color, content_w, desc_w, theme, &mut lines);
    }
    lines
}

fn build_skills_catalog_lines(
    entries: &[CategorizedSkillEntry],
    active_tab: SkillsFilterTab,
    skills_dir: &std::path::Path,
    content_w: usize,
    theme: Theme,
) -> Vec<Line<'static>> {
    let bg = Style::default().bg(theme.bg_panel);
    let categories: Vec<SkillCategory> = match active_tab {
        SkillsFilterTab::All => {
            let has_ws = entries
                .iter()
                .any(|e| e.category == SkillCategory::Workspace);
            if has_ws {
                vec![
                    SkillCategory::Builtin,
                    SkillCategory::ThirdParty,
                    SkillCategory::Workspace,
                ]
            } else {
                vec![SkillCategory::Builtin, SkillCategory::ThirdParty]
            }
        }
        SkillsFilterTab::Builtin => vec![SkillCategory::Builtin],
        SkillsFilterTab::ThirdParty => vec![SkillCategory::ThirdParty],
        SkillsFilterTab::Workspace => vec![SkillCategory::Workspace],
    };

    if active_tab == SkillsFilterTab::All && entries.is_empty() {
        return vec![
            Line::default(),
            Line::from(Span::styled(
                "  暂未发现已安装技能",
                Style::default()
                    .fg(theme.fg_primary)
                    .bg(theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!(
                    "  可将技能目录放入 {}，点击右下角「打开文件夹」即可直达。",
                    shorten_home_display_path(skills_dir)
                ),
                Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
            )),
        ];
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let desc_w = content_w.saturating_sub(4).max(12);

    for (sec_idx, cat) in categories.iter().copied().enumerate() {
        let group: Vec<&CategorizedSkillEntry> =
            entries.iter().filter(|e| e.category == cat).collect();
        if active_tab == SkillsFilterTab::All && group.is_empty() {
            continue;
        }
        if sec_idx > 0 && !lines.is_empty() {
            lines.push(Line::from(Span::styled("", bg)));
        }

        let cat_color = skill_category_accent(cat, theme);
        let head_title = format!("── {} ({} 项) ", cat.title(), group.len());
        let loc_hint = skill_category_location_hint(cat, skills_dir);
        let remain_w = content_w.saturating_sub(head_title.width() + 1);
        let shown_loc = truncate_str(&loc_hint, remain_w);
        lines.push(Line::from(vec![
            Span::styled(
                head_title,
                Style::default()
                    .fg(cat_color)
                    .bg(theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                shown_loc,
                Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
            ),
        ]));

        if group.is_empty() {
            lines.push(Line::from(Span::styled(
                truncate_str(
                    &format!("  当前分类暂无技能（目录：{}）", loc_hint),
                    content_w,
                ),
                Style::default().fg(theme.fg_muted).bg(theme.bg_panel),
            )));
            continue;
        }

        for sk in group {
            append_skill_entry_lines(sk, cat_color, content_w, desc_w, theme, &mut lines);
        }
    }

    lines
}

fn render_skills_filter_tab_bar(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    active_tab: SkillsFilterTab,
    counts: [usize; 4],
) {
    let row_bg = Style::default().bg(app.theme.bg_panel);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_x = area.x;
    for (idx, tab) in SkillsFilterTab::ALL.iter().copied().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" ", row_bg));
            cur_x = cur_x.saturating_add(1);
        }
        let is_active = tab == active_tab;
        let label = format!("{} {}({})", idx + 1, tab.title(), counts[idx]);
        let lw = (label.width() + 2) as u16;
        if cur_x + lw <= area.right() {
            app.hits.skills_tab_btns.push((
                Rect {
                    x: cur_x,
                    y: area.y,
                    width: lw,
                    height: 1,
                },
                tab,
            ));
        }
        cur_x = cur_x.saturating_add(lw);
        if is_active {
            spans.push(Span::styled(
                format!("[{label}]"),
                Style::default()
                    .fg(app.theme.bg_base)
                    .bg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                "[",
                Style::default()
                    .fg(app.theme.border_dim)
                    .bg(app.theme.bg_panel),
            ));
            spans.push(Span::styled(
                label,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ));
            spans.push(Span::styled(
                "]",
                Style::default()
                    .fg(app.theme.border_dim)
                    .bg(app.theme.bg_panel),
            ));
        }
    }
    let used_w: usize = spans.iter().map(|s| s.content.width()).sum();
    let pad = (area.width as usize).saturating_sub(used_w);
    if pad > 0 {
        spans.push(Span::styled(" ".repeat(pad), row_bg));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_skills_catalog_modal(frame: &mut Frame, app: &mut App, full_area: Rect) {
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

    let w = 108u16.min(full_area.width.saturating_sub(4)).max(50);
    let h = 30u16.min(full_area.height.saturating_sub(4)).max(14);
    let (area, inner) = render_centered_dialog_box(frame, app, full_area, w, h, " 技能列表 ");
    app.hits.center_modal_area = Some(area);

    if inner.width < 16 || inner.height < 6 {
        return;
    }

    let tab_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: 1,
    };
    let top_sep_rect = Rect {
        x: inner.x,
        y: inner.y + 1,
        width: inner.width,
        height: 1,
    };
    let body_h = inner.height.saturating_sub(4);
    let body_rect = Rect {
        x: inner.x,
        y: inner.y + 2,
        width: inner.width,
        height: body_h,
    };
    let bot_sep_rect = Rect {
        x: inner.x,
        y: inner.y + 2 + body_h,
        width: inner.width,
        height: 1,
    };
    let foot_rect = Rect {
        x: inner.x,
        y: inner.y + 3 + body_h,
        width: inner.width,
        height: 1,
    };

    let builtin_n = entries
        .iter()
        .filter(|e| e.category == SkillCategory::Builtin)
        .count();
    let third_n = entries
        .iter()
        .filter(|e| e.category == SkillCategory::ThirdParty)
        .count();
    let ws_n = entries
        .iter()
        .filter(|e| e.category == SkillCategory::Workspace)
        .count();
    render_skills_filter_tab_bar(
        frame,
        app,
        tab_rect,
        active_tab,
        [entries.len(), builtin_n, third_n, ws_n],
    );

    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(top_sep_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        top_sep_rect,
    );

    let groups = compute_skill_repo_groups(&entries, active_tab);
    let clamped_group = if groups.is_empty() {
        0
    } else {
        selected_group.min(groups.len() - 1)
    };
    let two_pane = matches!(
        active_tab,
        SkillsFilterTab::All | SkillsFilterTab::ThirdParty
    ) && !groups.is_empty()
        && body_rect.width >= 54
        && body_rect.height >= 4;

    let (next_group_scroll, max_s_out, clamped_scroll_out) = if two_pane {
        let left_w = (body_rect.width / 3).clamp(26, 36);
        let left_pane = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: left_w,
            height: body_rect.height,
        };
        let sep_pane = Rect {
            x: body_rect.x + left_w + 1,
            y: body_rect.y,
            width: 1,
            height: body_rect.height,
        };
        let right_pane = Rect {
            x: sep_pane.x + 2,
            y: body_rect.y,
            width: body_rect.width.saturating_sub(left_w + 3),
            height: body_rect.height,
        };
        app.hits.modal_left_pane_rect = Some(left_pane);
        app.hits.modal_right_pane_rect = Some(right_pane);

        let sep_lines: Vec<Line<'static>> = (0..sep_pane.height)
            .map(|_| {
                Line::from(Span::styled(
                    "│",
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                ))
            })
            .collect();
        frame.render_widget(Paragraph::new(sep_lines), sep_pane);

        let list_h = left_pane.height.saturating_sub(1) as usize;
        let mut g_scroll = group_scroll as usize;
        if clamped_group < g_scroll {
            g_scroll = clamped_group;
        } else if list_h > 0 && clamped_group >= g_scroll + list_h {
            g_scroll = clamped_group + 1 - list_h;
        }
        g_scroll = g_scroll.min(groups.len().saturating_sub(list_h.max(1)));

        let mut left_lines: Vec<Line<'static>> = Vec::with_capacity(left_pane.height as usize);
        left_lines.push(Line::from(Span::styled(
            pad_or_truncate("来源仓库 / 分类", left_w as usize),
            Style::default()
                .fg(app.theme.accent_soft)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        )));
        let end_g = (g_scroll + list_h).min(groups.len());
        for (offset, grp) in groups[g_scroll..end_g].iter().enumerate() {
            let g_idx = g_scroll + offset;
            let is_sel = g_idx == clamped_group;
            let cnt_str = format!(" ({})", grp.count);
            let marker = if is_sel { "· " } else { "  " };
            let name_budget = (left_w as usize)
                .saturating_sub(marker.width() + cnt_str.width())
                .max(6);
            let label_shown = truncate_str(&grp.label, name_budget);
            let gap = (left_w as usize)
                .saturating_sub(marker.width() + label_shown.width() + cnt_str.width());
            let row_txt = format!("{marker}{label_shown}{}{cnt_str}", " ".repeat(gap));
            let cat_color = skill_category_accent(grp.category, app.theme);
            let st = if is_sel {
                Style::default()
                    .fg(cat_color)
                    .bg(app.theme.bg_highlight)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel)
            };
            left_lines.push(Line::from(Span::styled(row_txt, st)));
            app.hits.modal_left_rows.push((
                Rect {
                    x: left_pane.x,
                    y: left_pane.y + 1 + offset as u16,
                    width: left_pane.width,
                    height: 1,
                },
                g_idx,
            ));
        }
        frame.render_widget(
            Paragraph::new(left_lines).style(Style::default().bg(app.theme.bg_panel)),
            left_pane,
        );

        let sel_group = &groups[clamped_group];
        let mut lines = build_skills_group_lines(
            &entries,
            sel_group,
            &skills_dir,
            right_pane.width.max(16) as usize,
            app.theme,
        );
        let has_sb = lines.len() > right_pane.height as usize
            && right_pane.height > 0
            && right_pane.width > 16;
        let content_w = if has_sb {
            right_pane.width.saturating_sub(1).max(16)
        } else {
            right_pane.width
        };
        if has_sb {
            lines = build_skills_group_lines(
                &entries,
                sel_group,
                &skills_dir,
                content_w as usize,
                app.theme,
            );
        }
        let max_s = lines.len().saturating_sub(right_pane.height as usize);
        let clamped = (scroll as usize).min(max_s);
        let end = (clamped + right_pane.height as usize).min(lines.len());
        let slice_rect = Rect {
            x: right_pane.x,
            y: right_pane.y,
            width: content_w,
            height: right_pane.height,
        };
        frame.render_widget(
            Paragraph::new(lines[clamped..end].to_vec())
                .style(Style::default().bg(app.theme.bg_panel)),
            slice_rect,
        );
        if has_sb {
            let sb_rect = render_panel_scrollbar(frame, app, area, right_pane, max_s, clamped);
            app.hits.modal_body_scrollbar = Some(sb_rect);
        }
        (g_scroll.min(u16::MAX as usize) as u16, max_s, clamped)
    } else {
        app.hits.modal_right_pane_rect = Some(body_rect);
        let mut lines = build_skills_catalog_lines(
            &entries,
            active_tab,
            &skills_dir,
            inner.width.max(16) as usize,
            app.theme,
        );
        let has_sb = lines.len() > body_h as usize && body_h > 0 && inner.width > 16;
        let content_w = if has_sb {
            inner.width.saturating_sub(1).max(16)
        } else {
            inner.width
        };
        if has_sb {
            lines = build_skills_catalog_lines(
                &entries,
                active_tab,
                &skills_dir,
                content_w as usize,
                app.theme,
            );
        }

        let max_s = lines.len().saturating_sub(body_h as usize);
        let clamped = (scroll as usize).min(max_s);
        let end = (clamped + body_h as usize).min(lines.len());
        let slice_rect = Rect {
            x: body_rect.x,
            y: body_rect.y,
            width: content_w,
            height: body_rect.height,
        };
        frame.render_widget(
            Paragraph::new(lines[clamped..end].to_vec())
                .style(Style::default().bg(app.theme.bg_panel)),
            slice_rect,
        );
        if has_sb {
            let sb_rect = render_panel_scrollbar(frame, app, area, body_rect, max_s, clamped);
            app.hits.modal_body_scrollbar = Some(sb_rect);
        }
        (0u16, max_s, clamped)
    };

    if let ModalState::SkillsCatalog {
        selected_group: sg_mut,
        group_scroll: gs_mut,
        scroll: s_mut,
        max_scroll: ms_mut,
        ..
    } = &mut app.modal
    {
        *sg_mut = clamped_group;
        *gs_mut = next_group_scroll;
        *s_mut = clamped_scroll_out.min(u16::MAX as usize) as u16;
        *ms_mut = max_s_out.min(u16::MAX as usize) as u16;
    }

    render_action_dialog_footer(
        frame,
        app,
        bot_sep_rect,
        foot_rect,
        "点击左侧仓库筛选 · 1-4 切分类 · O 打开目录",
        "[ 打开文件夹 ]",
        "[ 刷新 ]",
    );
}

#[allow(clippy::too_many_arguments)]
fn render_settings_modal(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    tab: SettingsTab,
    font_cursor: usize,
    theme_cursor: usize,
    help_scroll: u16,
    catalog: &[crate::sessions::ModelFamilySpec],
    family_idx: usize,
    tier_indices: &[usize],
) {
    let w = 82u16.min(full_area.width.saturating_sub(4)).max(36);
    let desired_h = (catalog.len() as u16 + 12).max(18);
    let h = desired_h.min(full_area.height.saturating_sub(4)).max(10);
    let (area, inner) = render_centered_dialog_box(frame, app, full_area, w, h, " 设置 ");
    app.hits.center_modal_area = Some(area);

    if inner.width < 12 || inner.height < 6 {
        return;
    }

    let tab_bar_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: 1,
    };
    let top_div_rect = Rect {
        x: inner.x,
        y: inner.y + 1,
        width: inner.width,
        height: 1,
    };
    let body_h = inner.height.saturating_sub(4);
    let body_rect = Rect {
        x: inner.x,
        y: inner.y + 2,
        width: inner.width,
        height: body_h,
    };
    let sep_rect = Rect {
        x: inner.x,
        y: inner.y + 2 + body_h,
        width: inner.width,
        height: 1,
    };
    let foot_rect = Rect {
        x: inner.x,
        y: inner.y + 3 + body_h,
        width: inner.width,
        height: 1,
    };

    render_settings_tab_bar(frame, app, tab_bar_rect, tab);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(top_div_rect.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        top_div_rect,
    );

    let foot_summary = match tab {
        SettingsTab::Font => {
            render_settings_font_tab(frame, app, body_rect, font_cursor);
            let font_label = FONT_OPTIONS
                .get(app.font_option_index())
                .map(|o| o.label)
                .unwrap_or("霞鹜文楷等宽");
            format!(
                "当前：{font_label} · {}pt · ←/→ 或拖动滑块调字号",
                app.ui_settings.font_size
            )
        }
        SettingsTab::Theme => {
            render_settings_theme_tab(frame, app, body_rect, theme_cursor);
            let preset = app.ui_settings.theme_preset;
            format!("当前：{} · ↑/↓ 或点击切换", preset.name())
        }
        SettingsTab::Help => {
            render_settings_help_tab(frame, app, body_rect, help_scroll);
            format!(
                "窗口: {}×{} · ↑/↓/滚轮 翻页 · Space 开关 Tip",
                app.window_dims.columns, app.window_dims.lines
            )
        }
        SettingsTab::Model => {
            render_settings_model_tab(frame, app, body_rect, catalog, family_idx, tier_indices);
            if let Some(sel_spec) = catalog.get(family_idx) {
                if sel_spec.family.eq_ignore_ascii_case("Orchestrator") {
                    format!(
                        "规划：{} ｜ 执行：{}",
                        app.orchestrator_config.planner, app.orchestrator_config.executor
                    )
                } else {
                    let sel_t_idx = tier_indices.get(family_idx).copied().unwrap_or(0);
                    let composed = sel_spec.compose_name(sel_t_idx);
                    let desc = crate::sessions::tier_description(sel_spec.tier_label(sel_t_idx));
                    format!("当前：{composed} · {desc}")
                }
            } else {
                "↑ / ↓ 选模型 · ← / → 切挡位 · Enter 确认".to_string()
            }
        }
    };

    render_centered_dialog_footer(frame, app, sep_rect, foot_rect, &foot_summary);
}

fn render_settings_tab_bar(frame: &mut Frame, app: &mut App, area: Rect, active_tab: SettingsTab) {
    let row_bg = Style::default().bg(app.theme.bg_panel);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut cur_x = area.x;
    for (idx, tab) in SettingsTab::ALL.iter().copied().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" ", row_bg));
            cur_x = cur_x.saturating_add(1);
        }
        let is_active = tab == active_tab;
        let label = format!("{} {}", idx + 1, tab.title());
        let lw = (label.width() + 2) as u16;
        if cur_x + lw <= area.right() {
            app.hits.settings_tab_btns.push((
                Rect {
                    x: cur_x,
                    y: area.y,
                    width: lw,
                    height: 1,
                },
                tab,
            ));
        }
        cur_x = cur_x.saturating_add(lw);
        if is_active {
            spans.push(Span::styled(
                format!("[{label}]"),
                Style::default()
                    .fg(app.theme.bg_base)
                    .bg(app.theme.accent_brand)
                    .add_modifier(Modifier::BOLD),
            ));
        } else {
            spans.push(Span::styled(
                "[",
                Style::default()
                    .fg(app.theme.border_dim)
                    .bg(app.theme.bg_panel),
            ));
            spans.push(Span::styled(
                label,
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ));
            spans.push(Span::styled(
                "]",
                Style::default()
                    .fg(app.theme.border_dim)
                    .bg(app.theme.bg_panel),
            ));
        }
    }

    let ver_str = app
        .agy_version
        .as_deref()
        .map(|v| format!("agy v{v} "))
        .unwrap_or_else(|| "agy ".to_string());
    let btn_str = if app.agy_update_in_flight {
        "[↻ 更新中]"
    } else {
        "[↻ 更新]"
    };
    let ver_w = ver_str.width();
    let btn_w = btn_str.width();
    let rem = area.right().saturating_sub(cur_x) as usize;
    let btn_style = Style::default()
        .fg(if app.agy_update_in_flight {
            app.theme.accent_amber
        } else {
            app.theme.accent_green
        })
        .bg(app.theme.bg_surface)
        .add_modifier(Modifier::BOLD);

    if rem > ver_w + btn_w {
        let gap = rem - ver_w - btn_w;
        spans.push(Span::styled(" ".repeat(gap), row_bg));
        spans.push(Span::styled(
            ver_str,
            Style::default()
                .fg(app.theme.fg_muted)
                .bg(app.theme.bg_panel),
        ));
        let btn_x = area.right().saturating_sub(btn_w as u16);
        app.hits.settings_update_agy_btn = Some(Rect {
            x: btn_x,
            y: area.y,
            width: btn_w as u16,
            height: 1,
        });
        spans.push(Span::styled(btn_str, btn_style));
    } else if rem > btn_w {
        let gap = rem - btn_w;
        spans.push(Span::styled(" ".repeat(gap), row_bg));
        let btn_x = area.right().saturating_sub(btn_w as u16);
        app.hits.settings_update_agy_btn = Some(Rect {
            x: btn_x,
            y: area.y,
            width: btn_w as u16,
            height: 1,
        });
        spans.push(Span::styled(btn_str, btn_style));
    } else if cur_x < area.right() {
        spans.push(Span::styled(" ".repeat(rem), row_bg));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_settings_font_tab(frame: &mut Frame, app: &mut App, body: Rect, font_cursor: usize) {
    if body.height == 0 || body.width < 12 {
        return;
    }
    let row_bg = Style::default().bg(app.theme.bg_panel);
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(body.height as usize);
    let active_font_idx = app.font_option_index();

    // Row 0..: Single active font row (only Chinese name, no English family or description)
    let name_col = (body.width as usize).saturating_sub(2);
    for (idx, opt) in FONT_OPTIONS.iter().enumerate() {
        if lines.len() >= body.height as usize {
            break;
        }
        let row_y = body.y + lines.len() as u16;
        let is_cursor = idx == font_cursor;
        let is_active = idx == active_font_idx;
        let marker = if is_cursor {
            "▸ "
        } else if is_active {
            "* "
        } else {
            "  "
        };
        let row_st = if is_cursor {
            Style::default()
                .fg(app.theme.accent_brand)
                .bg(app.theme.bg_highlight)
                .add_modifier(Modifier::BOLD)
        } else if is_active {
            Style::default()
                .fg(app.theme.accent_green)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(app.theme.fg_primary)
                .bg(app.theme.bg_panel)
        };
        app.hits.settings_font_rows.push((
            Rect {
                x: body.x,
                y: row_y,
                width: body.width,
                height: 1,
            },
            idx,
        ));
        lines.push(clip_line_to_width(
            &Line::from(vec![
                Span::styled(marker, row_st),
                Span::styled(pad_or_truncate(opt.label, name_col), row_st),
            ]),
            body.width as usize,
        ));
    }

    let cur_idx = FONT_SIZE_OPTIONS
        .iter()
        .position(|&s| s == app.ui_settings.font_size)
        .unwrap_or(1);
    let cur_sz = FONT_SIZE_OPTIONS[cur_idx];
    let min_sz = FONT_SIZE_OPTIONS.first().copied().unwrap_or(9);
    let max_sz = FONT_SIZE_OPTIONS.last().copied().unwrap_or(14);

    if body.height >= lines.len() as u16 + 3 {
        lines.push(Line::from(Span::styled("", row_bg)));
        lines.push(clip_line_to_width(
            &Line::from(vec![
                Span::styled(
                    "字号大小：",
                    Style::default()
                        .fg(app.theme.fg_secondary)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{cur_sz}pt"),
                    Style::default()
                        .fg(app.theme.accent_brand)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            body.width as usize,
        ));
    }

    let left_lbl = format!(" {:>2}pt ", min_sz);
    let right_lbl = format!(" {:>2}pt ", max_sz);
    let left_w = left_lbl.width() as u16;
    let right_w = right_lbl.width() as u16;
    let thumb_w = 6usize;
    let track_x = body.x.saturating_add(left_w);
    let track_w = body
        .width
        .saturating_sub(left_w + right_w)
        .clamp(thumb_w as u16 + 4, 56);
    let stops = FONT_SIZE_OPTIONS.len();
    let max_travel = (track_w as usize).saturating_sub(thumb_w);
    let left_pad = if stops > 1 {
        (cur_idx * max_travel + (stops - 1) / 2) / (stops - 1)
    } else {
        0
    };
    let right_pad = max_travel.saturating_sub(left_pad);

    let thumb_text_st = Style::default()
        .fg(app.theme.fg_bold)
        .bg(app.theme.bg_highlight)
        .add_modifier(Modifier::BOLD);
    let bound_st = Style::default()
        .fg(app.theme.fg_secondary)
        .bg(app.theme.bg_panel);
    let filled_rail_st = Style::default()
        .fg(app.theme.accent_brand)
        .bg(app.theme.bg_panel)
        .add_modifier(Modifier::BOLD);
    let unfilled_rail_st = Style::default()
        .fg(app.theme.border_dim)
        .bg(app.theme.bg_panel);

    let slider_y = body.y.saturating_add(lines.len() as u16);
    if body.bottom() > slider_y && body.width >= left_w + right_w + thumb_w as u16 {
        let filled = "━".repeat(left_pad);
        let unfilled = "─".repeat(right_pad);
        let thumb_lbl = format!("{:^6}", format!("{cur_sz}pt"));
        lines.push(clip_line_to_width(
            &Line::from(vec![
                Span::styled(left_lbl, bound_st),
                Span::styled(filled, filled_rail_st),
                Span::styled(thumb_lbl, thumb_text_st),
                Span::styled(unfilled, unfilled_rail_st),
                Span::styled(right_lbl, bound_st),
            ]),
            body.width as usize,
        ));
        app.hits.settings_font_slider_track = Some(Rect {
            x: track_x,
            y: slider_y,
            width: track_w,
            height: 1,
        });
        for (i, &sz) in FONT_SIZE_OPTIONS.iter().enumerate() {
            let x0 = track_x + ((i as u16) * track_w) / (stops as u16);
            let x1 = track_x + (((i + 1) as u16) * track_w) / (stops as u16);
            if x1 > x0 {
                app.hits.settings_font_size_pills.push((
                    Rect {
                        x: x0,
                        y: slider_y,
                        width: x1 - x0,
                        height: 1,
                    },
                    sz,
                ));
            }
        }
    }

    frame.render_widget(Paragraph::new(lines), body);
}

fn render_settings_theme_tab(frame: &mut Frame, app: &mut App, body: Rect, theme_cursor: usize) {
    if body.height == 0 || body.width < 12 {
        return;
    }
    let active_idx = app.ui_settings.theme_preset.index();
    let max_rows = (body.height as usize).min(ThemePreset::ALL.len());
    let scroll_start = if max_rows > 0 && theme_cursor >= max_rows {
        theme_cursor + 1 - max_rows
    } else {
        0
    };
    let name_col = (body.width as usize).saturating_sub(2);
    let mut lines: Vec<Line<'static>> = Vec::with_capacity(max_rows);

    for (vis_idx, (idx, preset)) in ThemePreset::ALL
        .iter()
        .copied()
        .enumerate()
        .skip(scroll_start)
        .take(max_rows)
        .enumerate()
    {
        let row_y = body.y + vis_idx as u16;
        let is_cursor = idx == theme_cursor;
        let is_active = idx == active_idx;
        let marker = if is_cursor {
            "▸ "
        } else if is_active {
            "* "
        } else {
            "  "
        };
        let row_bg_cur = if is_cursor {
            app.theme.bg_highlight
        } else {
            app.theme.bg_panel
        };
        let name_st = if is_cursor {
            Style::default()
                .fg(app.theme.accent_brand)
                .bg(row_bg_cur)
                .add_modifier(Modifier::BOLD)
        } else if is_active {
            Style::default()
                .fg(app.theme.accent_green)
                .bg(row_bg_cur)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(app.theme.fg_primary).bg(row_bg_cur)
        };

        app.hits.settings_theme_rows.push((
            Rect {
                x: body.x,
                y: row_y,
                width: body.width,
                height: 1,
            },
            idx,
        ));
        lines.push(clip_line_to_width(
            &Line::from(vec![
                Span::styled(marker, name_st),
                Span::styled(pad_or_truncate(preset.name(), name_col), name_st),
            ]),
            body.width as usize,
        ));
    }

    frame.render_widget(Paragraph::new(lines), body);
}

fn render_settings_help_tab(frame: &mut Frame, app: &mut App, body: Rect, help_scroll: u16) {
    if body.height < 3 || body.width < 12 {
        return;
    }
    let tip_row = Rect {
        x: body.x,
        y: body.y,
        width: body.width,
        height: 1,
    };
    let div_row = Rect {
        x: body.x,
        y: body.y + 1,
        width: body.width,
        height: 1,
    };
    let help_rect = Rect {
        x: body.x,
        y: body.y + 2,
        width: body.width,
        height: body.height.saturating_sub(2),
    };

    let enabled = app.ui_settings.show_help_tips;
    let toggle_pill = if enabled {
        "[✓ 已开启]"
    } else {
        "[  已关闭]"
    };
    let tip_line = clip_line_to_width(
        &Line::from(vec![
            Span::styled(
                "等待生成时显示思考摘要（点此处或按 Space 切换）： ",
                Style::default()
                    .fg(app.theme.fg_secondary)
                    .bg(app.theme.bg_panel),
            ),
            Span::styled(
                toggle_pill,
                Style::default()
                    .fg(if enabled {
                        app.theme.bg_base
                    } else {
                        app.theme.fg_muted
                    })
                    .bg(if enabled {
                        app.theme.accent_green
                    } else {
                        app.theme.bg_surface
                    })
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        tip_row.width as usize,
    );
    frame.render_widget(Paragraph::new(tip_line), tip_row);
    app.hits.settings_help_tips_toggle = Some(tip_row);
    frame.render_widget(
        Paragraph::new(Span::styled(
            "─".repeat(div_row.width as usize),
            Style::default()
                .fg(app.theme.border_dim)
                .bg(app.theme.bg_panel),
        )),
        div_row,
    );

    let all_lines = help_modal_lines(app.theme);
    let total = all_lines.len();
    let vis = help_rect.height as usize;
    let max_s = total.saturating_sub(vis.max(1)) as u16;
    let clamped_scroll = help_scroll.min(max_s);
    if let ModalState::Settings {
        help_scroll: st, ..
    } = &mut app.modal
    {
        *st = clamped_scroll;
    }

    let has_sb = total > vis && vis > 0 && help_rect.width > 12;
    let text_w = if has_sb {
        help_rect.width.saturating_sub(1)
    } else {
        help_rect.width
    } as usize;

    let start = clamped_scroll as usize;
    let end = (start + vis).min(total);
    let visible_lines: Vec<Line<'static>> = all_lines[start..end]
        .iter()
        .map(|line| clip_line_to_width(line, text_w))
        .collect();
    let text_rect = Rect {
        x: help_rect.x,
        y: help_rect.y,
        width: text_w as u16,
        height: help_rect.height,
    };
    frame.render_widget(Paragraph::new(visible_lines), text_rect);

    if has_sb {
        let sb_area = Rect {
            x: help_rect.right().saturating_sub(1),
            y: help_rect.y,
            width: 1,
            height: help_rect.height,
        };
        let mut sb_state = ScrollbarState::new(max_s as usize + 1).position(start);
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

fn render_settings_model_tab(
    frame: &mut Frame,
    app: &mut App,
    body: Rect,
    catalog: &[crate::sessions::ModelFamilySpec],
    family_idx: usize,
    tier_indices: &[usize],
) {
    if body.height < 2 || body.width < 12 {
        return;
    }
    let hint_rect = Rect {
        x: body.x,
        y: body.y,
        width: body.width,
        height: 1,
    };
    frame.render_widget(
        Paragraph::new(Span::styled(
            truncate_str(
                "▸ 切换模型与挡位 ( ↑ / ↓ 选模型 · ← / → 切挡位 · Enter 确认 )",
                body.width as usize,
            ),
            Style::default()
                .fg(app.theme.accent_amber)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        )),
        hint_rect,
    );

    let orch_selected = catalog
        .get(family_idx)
        .is_some_and(|s| s.family.eq_ignore_ascii_case("Orchestrator"));
    let show_orch_panel = orch_selected && body.height >= 6;
    let orch_panel_h: u16 = if show_orch_panel { 3 } else { 0 };
    let list_avail_h = body.height.saturating_sub(1 + orch_panel_h);
    let list_h = (catalog.len() as u16).min(list_avail_h);
    let list_rect = Rect {
        x: body.x,
        y: body.y + 1,
        width: body.width,
        height: list_h,
    };
    app.hits.model_family_rows_inner = Some(Rect {
        x: body.x,
        y: list_rect.y,
        width: body.width,
        height: list_rect.height,
    });
    let vis_count = list_h as usize;
    let scroll_start = if vis_count > 0 && family_idx >= vis_count {
        family_idx + 1 - vis_count
    } else {
        0
    };
    app.hits.model_family_scroll = scroll_start;

    let (active_fam, active_tier_opt) = crate::sessions::split_model_and_tier(&app.model_name);
    let fam_col_w = 26usize
        .min((body.width as usize).saturating_sub(12))
        .max(12);
    let row_bg_default = Style::default().bg(app.theme.bg_panel);

    let mut rendered_rows: Vec<Line<'static>> = Vec::with_capacity(vis_count);
    for (vis_idx, (f_idx, spec)) in catalog
        .iter()
        .enumerate()
        .skip(scroll_start)
        .take(vis_count)
        .enumerate()
    {
        let row_y = list_rect.y + vis_idx as u16;
        let is_selected_row = f_idx == family_idx;
        let is_active_family = spec.family == active_fam;
        let cur_t_idx = tier_indices.get(f_idx).copied().unwrap_or(0);

        let marker = if is_selected_row {
            "▸ "
        } else if is_active_family {
            "* "
        } else {
            "  "
        };

        let fam_display = pad_or_truncate(&spec.family, fam_col_w.saturating_sub(2));
        let fam_style = if is_selected_row {
            Style::default()
                .fg(app.theme.accent_brand)
                .bg(app.theme.bg_highlight)
                .add_modifier(Modifier::BOLD)
        } else if is_active_family {
            Style::default()
                .fg(app.theme.accent_green)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(app.theme.fg_primary)
                .bg(app.theme.bg_panel)
        };

        let mut spans: Vec<Span<'static>> = vec![
            Span::styled(marker, fam_style),
            Span::styled(fam_display, fam_style),
            Span::styled(" ", row_bg_default),
        ];
        let mut cur_x = list_rect.x + (fam_col_w as u16) + 1;

        if spec.has_multi_tiers {
            for (t_idx, tier) in spec.tiers.iter().enumerate() {
                if t_idx > 0 {
                    spans.push(Span::styled(" ", row_bg_default));
                    cur_x = cur_x.saturating_add(1);
                }
                let is_picked_tier = t_idx == cur_t_idx;
                let is_live_combo = is_active_family && active_tier_opt == Some(tier.as_str());

                let (pill_txt, pill_style) = if is_selected_row && is_picked_tier {
                    (
                        format!("[{tier}]"),
                        Style::default()
                            .fg(app.theme.bg_base)
                            .bg(app.theme.accent_brand)
                            .add_modifier(Modifier::BOLD),
                    )
                } else if is_selected_row {
                    (
                        format!(" {tier} "),
                        Style::default()
                            .fg(app.theme.fg_secondary)
                            .bg(app.theme.bg_surface),
                    )
                } else if is_live_combo {
                    (
                        format!("[{tier}]"),
                        Style::default()
                            .fg(app.theme.accent_green)
                            .bg(app.theme.bg_panel)
                            .add_modifier(Modifier::BOLD),
                    )
                } else if is_picked_tier {
                    (
                        format!("[{tier}]"),
                        Style::default()
                            .fg(app.theme.fg_muted)
                            .bg(app.theme.bg_panel),
                    )
                } else {
                    (
                        format!(" {tier} "),
                        Style::default()
                            .fg(app.theme.border_dim)
                            .bg(app.theme.bg_panel),
                    )
                };

                let pw = pill_txt.width() as u16;
                if cur_x + pw <= list_rect.right() {
                    app.hits.model_tier_pills.push((
                        Rect {
                            x: cur_x,
                            y: row_y,
                            width: pw,
                            height: 1,
                        },
                        f_idx,
                        t_idx,
                    ));
                }
                cur_x = cur_x.saturating_add(pw);
                spans.push(Span::styled(pill_txt, pill_style));
            }
        } else {
            let fixed_label = format!("{} (固定单挡)", spec.tier_label(0));
            let fw = fixed_label.width() as u16;
            let st = if is_selected_row {
                Style::default()
                    .fg(app.theme.accent_amber)
                    .bg(app.theme.bg_panel)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(app.theme.fg_muted)
                    .bg(app.theme.bg_panel)
            };
            cur_x = cur_x.saturating_add(fw);
            spans.push(Span::styled(fixed_label, st));
        }

        if cur_x < list_rect.right() {
            let rem = (list_rect.right() - cur_x) as usize;
            spans.push(Span::styled(" ".repeat(rem), row_bg_default));
        }

        rendered_rows.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(rendered_rows), list_rect);

    if show_orch_panel {
        let panel_y = list_rect.bottom();
        let panel_rect = Rect {
            x: body.x,
            y: panel_y,
            width: body.width,
            height: body.bottom().saturating_sub(panel_y).min(3),
        };
        if panel_rect.height >= 3 && panel_rect.width >= 30 {
            let mut orch_lines: Vec<Line<'static>> = Vec::with_capacity(3);
            let div_title = " 编排挡位 (点击模型或挡位即刻生效) ";
            let div_w = div_title.width();
            let rem_dashes = (panel_rect.width as usize).saturating_sub(div_w + 2);
            orch_lines.push(Line::from(vec![
                Span::styled(
                    "──",
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                ),
                Span::styled(
                    truncate_str(div_title, panel_rect.width.saturating_sub(2) as usize),
                    Style::default()
                        .fg(app.theme.accent_amber)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    "─".repeat(rem_dashes),
                    Style::default()
                        .fg(app.theme.border_dim)
                        .bg(app.theme.bg_panel),
                ),
            ]));

            let render_role_line = |role_label: &str,
                                    active_full: &str,
                                    row_y: u16,
                                    prev_slot: &mut Option<Rect>,
                                    next_slot: &mut Option<Rect>,
                                    pills_out: &mut Vec<(Rect, String)>|
             -> Line<'static> {
                let (cur_fam, cur_tier_opt) = crate::sessions::split_model_and_tier(active_full);
                let matched_spec = catalog
                    .iter()
                    .find(|s| s.family.eq_ignore_ascii_case(cur_fam));
                let tiers: Vec<String> = matched_spec
                    .map(|s| s.tiers.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| vec!["Low".into(), "Medium".into(), "High".into()]);

                let mut spans: Vec<Span<'static>> = Vec::new();
                let mut cx = panel_rect.x;
                let prefix = format!(" {role_label} ");
                spans.push(Span::styled(
                    prefix.clone(),
                    Style::default()
                        .fg(app.theme.fg_secondary)
                        .bg(app.theme.bg_panel)
                        .add_modifier(Modifier::BOLD),
                ));
                cx = cx.saturating_add(prefix.width() as u16);

                let arrow_st = Style::default()
                    .fg(app.theme.accent_amber)
                    .bg(app.theme.bg_surface)
                    .add_modifier(Modifier::BOLD);
                let prev_lbl = " ◂ ";
                let prev_w = prev_lbl.width() as u16;
                *prev_slot = Some(Rect {
                    x: cx,
                    y: row_y,
                    width: prev_w,
                    height: 1,
                });
                spans.push(Span::styled(prev_lbl, arrow_st));
                cx = cx.saturating_add(prev_w);

                let fam_box_w = 19usize
                    .min((panel_rect.width as usize).saturating_sub(38))
                    .max(12);
                let fam_txt = format!(" {} ", pad_or_truncate(cur_fam, fam_box_w));
                let fam_w = fam_txt.width() as u16;
                spans.push(Span::styled(
                    fam_txt,
                    Style::default()
                        .fg(app.theme.fg_primary)
                        .bg(app.theme.bg_highlight)
                        .add_modifier(Modifier::BOLD),
                ));
                cx = cx.saturating_add(fam_w);

                let next_lbl = " ▸ ";
                let next_w = next_lbl.width() as u16;
                *next_slot = Some(Rect {
                    x: cx,
                    y: row_y,
                    width: next_w,
                    height: 1,
                });
                spans.push(Span::styled(next_lbl, arrow_st));
                cx = cx.saturating_add(next_w);

                spans.push(Span::styled("  ", row_bg_default));
                cx = cx.saturating_add(2);

                for (ti, tier) in tiers.iter().enumerate() {
                    if ti > 0 {
                        spans.push(Span::styled(" ", row_bg_default));
                        cx = cx.saturating_add(1);
                    }
                    let is_active_tier = cur_tier_opt.is_some_and(|t| t.eq_ignore_ascii_case(tier));
                    let (pill_txt, pill_st) = if is_active_tier {
                        (
                            format!("[{tier}]"),
                            Style::default()
                                .fg(app.theme.bg_base)
                                .bg(app.theme.accent_brand)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        (
                            format!(" {tier} "),
                            Style::default()
                                .fg(app.theme.fg_secondary)
                                .bg(app.theme.bg_surface),
                        )
                    };
                    let pw = pill_txt.width() as u16;
                    if cx + pw <= panel_rect.right() {
                        pills_out.push((
                            Rect {
                                x: cx,
                                y: row_y,
                                width: pw,
                                height: 1,
                            },
                            format!("{cur_fam} ({tier})"),
                        ));
                        spans.push(Span::styled(pill_txt, pill_st));
                        cx = cx.saturating_add(pw);
                    }
                }
                if cx < panel_rect.right() {
                    spans.push(Span::styled(
                        " ".repeat((panel_rect.right() - cx) as usize),
                        row_bg_default,
                    ));
                }
                Line::from(spans)
            };

            let planner_full = app.orchestrator_config.planner.clone();
            let executor_full = app.orchestrator_config.executor.clone();
            let mut p_prev = None;
            let mut p_next = None;
            let mut p_pills = Vec::new();
            let mut e_prev = None;
            let mut e_next = None;
            let mut e_pills = Vec::new();

            orch_lines.push(render_role_line(
                "规划",
                &planner_full,
                panel_rect.y + 1,
                &mut p_prev,
                &mut p_next,
                &mut p_pills,
            ));
            orch_lines.push(render_role_line(
                "执行",
                &executor_full,
                panel_rect.y + 2,
                &mut e_prev,
                &mut e_next,
                &mut e_pills,
            ));

            app.hits.orch_planner_prev_btn = p_prev;
            app.hits.orch_planner_next_btn = p_next;
            app.hits.orch_planner_tier_pills = p_pills;
            app.hits.orch_executor_prev_btn = e_prev;
            app.hits.orch_executor_next_btn = e_next;
            app.hits.orch_executor_tier_pills = e_pills;

            frame.render_widget(Paragraph::new(orch_lines), panel_rect);
        }
    }
}

fn help_modal_lines(theme: Theme) -> Vec<Line<'static>> {
    let sec = |title: &str| {
        Line::from(Span::styled(
            format!("▸ {title}"),
            Style::default()
                .fg(theme.accent_brand)
                .bg(theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ))
    };
    let row = |key: &str, desc: &str| {
        Line::from(vec![
            Span::styled(
                format!("  {}", pad_or_truncate(key, 20)),
                Style::default()
                    .fg(theme.accent_amber)
                    .bg(theme.bg_panel)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(theme.bg_panel)),
            Span::styled(
                desc.to_string(),
                Style::default().fg(theme.fg_primary).bg(theme.bg_panel),
            ),
        ])
    };
    let blank = || Line::from(Span::styled("", Style::default().bg(theme.bg_panel)));

    vec![
        sec("窗口尺寸与全局控制"),
        row(
            "Ctrl + ← / →",
            "收缩或加宽窗口 (±6 列，同鼠标拖边框实时缩放)",
        ),
        row(
            "Ctrl + ↑ / ↓",
            "减小或增加窗口高度 (±3 行，同鼠标拖边框实时缩放)",
        ),
        row("Ctrl + Alt + 方向键", "整体平移终端窗口位置（松手不越界）"),
        row(
            "鼠标拖拽窗口边缘",
            "系统四边/四角自由拉伸，下次按上次尺寸启动",
        ),
        row(
            "\u{F013} / F1",
            "打开统一设置面板（字体 / Claude 主题 / Help / 模型）",
        ),
        row(
            "/update / [↻ 更新]",
            "在线更新底层 agy CLI 并自动同步新模型（设置内按 u）",
        ),
        row(
            "[ \u{F05AD} ] / Esc",
            "关闭当前弹窗，或在主界面弹出确认退出框",
        ),
        row("F5", "立即刷新工作区会话与产物变更状态"),
        row("Ctrl+C", "复制已选中对话文本或当前输入框内容（不退出程序）"),
        blank(),
        sec("对话输入、模型与查看"),
        row("Enter", "发送消息（支持真实 agy 对话续写）"),
        row("Shift+Enter / ^J", "输入框插入换行（亦支持 Alt+Enter）"),
        row(
            "方向键 / 鼠标左键",
            "输入框内四向移动光标，鼠标点哪光标停哪",
        ),
        row("Insert 键", "切换输入框光标：插入模式(▁) / 改写覆盖模式(█)"),
        row(
            "@ / 输入框 [ + ]",
            "引用工作区文件，或点击 [ + ] 弹窗选择并上传本地文件",
        ),
        row(
            "Ctrl+O / F3 / 点模型",
            "直接定位到设置面板的「模型切换」子页",
        ),
        row("Ctrl+P / 点模式胶囊", "切换 Auto / Plan 执行模式"),
        row("Ctrl+T", "展开或折叠模型思考过程"),
        row("Ctrl+X / [停止 ^X]", "中断当前回答并把原提问放回输入框"),
        row(
            "鼠标拖选 / [⧉ ]",
            "拖选对话自动复制，或点日期旁 [⧉ ] / [复制代码]",
        ),
        row("PageUp / PageDown", "上下滚动对话内容（亦支持鼠标滚轮）"),
        blank(),
        sec("左侧工作区与会话树"),
        row("左键工作区 / F4", "折叠或展开对应工作区下的会话列表"),
        row(
            "右键工作区标题",
            "新增会话 / 打开对应目录 / 打开终端 / 添加工作区",
        ),
        row("Alt + ↑ / ↓ 或左键", "上下或点击切换当前会话与详情"),
        row("Alt + PgUp / PgDn", "快速跳转上一或下一工作区"),
        row("右键会话 / F2 / ^D", "重命名(F2) / 📌 置顶 / 删除(^D)"),
        row(
            "Ctrl+F / [🔍] [+] [\u{F0232}] [\u{F0236}]",
            "搜索 / 新增工作区 / 会话筛选 / 一键折叠展开工作区",
        ),
        row(
            "/todo 内容",
            "切换 TODO / 汇率 标签；添加待办（左键打勾、右键删除）",
        ),
        row(
            "/ 指令与技能补全",
            "输入 / 实时匹配本地指令、AGY 指令与已安装技能",
        ),
        blank(),
        sec("右侧面板与顶部入口"),
        row(
            "右上角 Token统计",
            "4 标签切换：GitHub 热力图 / 当前 / 今日 / 总计与模型消耗",
        ),
        row(
            "点击 对话大纲 / 改动与产物",
            "在右侧下方标签面板间快速切换大纲定位与产物变更列表",
        ),
        row(
            "左键 / 右键 改动产物",
            "左键直接打开，产物右键可重命名或打开所在目录",
        ),
        row(
            "[ MCP ] 按钮",
            "顶部栏右侧入口，打开 MCP 服务管理弹窗（预留）",
        ),
    ]
}

fn clip_line_to_width(line: &Line<'static>, max_w: usize) -> Line<'static> {
    let mut out: Vec<Span<'static>> = Vec::new();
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
            let cut = truncate_str(&span.content, rem);
            out.push(Span::styled(cut, span.style));
            break;
        }
    }
    Line::from(out)
}

/// Renders a flat (shadow-free) rounded context menu anchored near `(anchor_x, anchor_y)`.
#[allow(clippy::too_many_arguments)]
fn render_flat_context_menu(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    title: &str,
    title_color: Color,
    anchor: (u16, u16),
    width_bounds: (u16, u16),
    entries: &[(&str, bool)],
    selected: usize,
) {
    let title_w = title.width() + 4;
    let max_item_w = entries
        .iter()
        .map(|(lbl, _)| lbl.width() + 4)
        .max()
        .unwrap_or(16);
    let w = (title_w.max(max_item_w) as u16)
        .clamp(width_bounds.0, width_bounds.1)
        .min(full_area.width.saturating_sub(2));
    let h = (entries.len() as u16 + 2)
        .max(3)
        .min(full_area.height.saturating_sub(2));

    let x = anchor
        .0
        .min(full_area.right().saturating_sub(w))
        .max(full_area.x);
    let y = anchor
        .1
        .min(full_area.bottom().saturating_sub(h))
        .max(full_area.y);
    let area = Rect {
        x,
        y,
        width: w,
        height: h,
    };

    prepare_overlay_area(frame.buffer_mut(), area, app.theme.bg_panel);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.border_accent))
        .title(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(title_color)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_panel));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    app.hits.context_menu_area = Some(area);
    app.hits.context_menu_items_inner = Some(Rect {
        x: area.x.saturating_add(1),
        y: inner.y,
        width: area.width.saturating_sub(2),
        height: inner.height,
    });

    let rows: Vec<Line<'static>> = entries
        .iter()
        .enumerate()
        .map(|(idx, (lbl, is_danger))| {
            let is_sel = idx == selected;
            let st = if is_sel {
                Style::default()
                    .fg(if *is_danger {
                        app.theme.accent_red
                    } else {
                        app.theme.accent_brand
                    })
                    .bg(app.theme.bg_highlight)
                    .add_modifier(Modifier::BOLD)
            } else if *is_danger {
                Style::default()
                    .fg(app.theme.accent_red)
                    .bg(app.theme.bg_panel)
            } else {
                Style::default()
                    .fg(app.theme.fg_primary)
                    .bg(app.theme.bg_panel)
            };
            Line::from(Span::styled(
                pad_or_truncate(&format!(" {lbl}"), inner.width as usize),
                st,
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), inner);
}

struct TextInputModalSpec<'a> {
    width: u16,
    title: &'a str,
    title_color: Color,
    hint: &'a str,
    confirm_label: &'a str,
    confirm_color: Color,
}

fn render_text_input_modal(
    frame: &mut Frame,
    app: &mut App,
    full_area: Rect,
    blink_on: bool,
    spec: TextInputModalSpec<'_>,
    input: &InputBuffer,
    error: Option<&str>,
) {
    let area = centered_rect(spec.width, 8, full_area);
    begin_frosted_modal_box(
        frame.buffer_mut(),
        &mut app.hits,
        full_area,
        area,
        app.theme,
    );

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.border_accent))
        .title(Span::styled(
            spec.title,
            Style::default()
                .fg(spec.title_color)
                .add_modifier(Modifier::BOLD),
        ))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_panel));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(inner);

    let field_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.border_dim))
        .padding(Padding::horizontal(1))
        .style(Style::default().bg(app.theme.bg_base));
    let field_inner = field_block.inner(rows[0]);
    frame.render_widget(field_block, rows[0]);

    let mut spans = vec![Span::styled(
        input.text.clone(),
        Style::default().fg(app.theme.fg_primary),
    )];
    if blink_on && input.char_cursor >= input.text.chars().count() {
        spans.push(Span::styled(
            "▁",
            Style::default()
                .fg(app.theme.accent_brand)
                .add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), field_inner);

    if field_inner.width > 1 && field_inner.height >= 1 {
        let cx = field_inner
            .x
            .saturating_add(input.cursor_display_width() as u16)
            .min(field_inner.right().saturating_sub(1));
        frame.set_cursor_position((cx, field_inner.y));
    }

    if rows.len() > 1 && rows[1].height >= 1 {
        let msg_line = if let Some(err) = error {
            Line::from(Span::styled(
                truncate_str(err, rows[1].width as usize),
                Style::default().fg(app.theme.accent_red),
            ))
        } else {
            Line::from(Span::styled(
                truncate_str(spec.hint, rows[1].width as usize),
                Style::default().fg(app.theme.fg_muted),
            ))
        };
        frame.render_widget(Paragraph::new(msg_line), rows[1]);
    }

    if rows.len() > 2 && rows[2].height >= 1 {
        render_modal_buttons(
            frame,
            app,
            rows[2],
            spec.confirm_label,
            spec.confirm_color,
            " [Esc 取消] ",
        );
    }
}

fn rgb_to_hex(rgb: (u8, u8, u8)) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2)
}

fn begin_frosted_modal_box(
    buf: &mut Buffer,
    hits: &mut crate::app::HitZones,
    full_area: Rect,
    area: Rect,
    theme: Theme,
) {
    render_frosted_backdrop(buf, full_area, theme);
    prepare_overlay_area(buf, area, theme.bg_panel);
    hits.active_frosted_modal_rect = Some(area);
}

/// Syncs active frosted modal bounds & panel/scrim colors to the Wayland GTK host (`macos_shell.py`)
/// so Cairo masks the 90°-cornered VTE `bg_panel` plate into a smooth anti-aliased rounded card.
fn sync_host_modal_overlay(app: &mut App) {
    let legacy_path =
        std::env::var_os("RATATUI_ANTICLI_MODAL_STATE_FILE").filter(|v| !v.is_empty());
    if app.host_ipc.is_none() && legacy_path.is_none() {
        return;
    }
    let val = if let Some(area) = app.hits.active_frosted_modal_rect {
        let base_rgb = color_to_rgb(app.theme.bg_base, app.theme.bg_base);
        let scrim_alpha = if app.theme.is_light { 70 } else { 82 };
        let scrim_canvas = color_to_rgb(
            blend_rgb(base_rgb, app.theme.scrim_rgb, scrim_alpha),
            app.theme.bg_base,
        );
        let panel_rgb = color_to_rgb(app.theme.bg_panel, app.theme.bg_base);
        let border_rgb = color_to_rgb(app.theme.border_dim, app.theme.bg_base);
        serde_json::json!({
            "active": true,
            "col": area.x,
            "row": area.y,
            "cols": area.width,
            "rows": area.height,
            "panel_hex": rgb_to_hex(panel_rgb),
            "scrim_hex": rgb_to_hex(scrim_canvas),
            "border_hex": rgb_to_hex(border_rgb),
            "is_light": app.theme.is_light,
        })
    } else {
        serde_json::json!({"active": false})
    };
    let payload = val.to_string();

    if app.last_synced_modal_overlay == payload {
        return;
    }
    if let Some(ipc) = &app.host_ipc
        && ipc.send_modal_overlay_json(&val)
    {
        app.last_synced_modal_overlay = payload;
        return;
    }
    if let Some(path) = legacy_path {
        let target = std::path::PathBuf::from(path);
        if crate::sessions::atomic_write_bytes(&target, payload.as_bytes()).is_ok() {
            app.last_synced_modal_overlay = payload;
        }
    }
}

/// Applies a full-screen frosted dark-glass scrim ("模糊面板") over `full_area` so the underlying
/// 3-column UI visibly recedes into a soft, low-contrast muted layer when a centered modal opens.
fn render_frosted_backdrop(buf: &mut Buffer, full_area: Rect, theme: Theme) {
    let scrim_bg = theme.scrim_rgb;
    let scrim_fg = theme.scrim_fg_rgb;
    let bg_alpha = if theme.is_light { 70 } else { 82 };
    let fg_alpha = if theme.is_light { 68 } else { 78 };
    let x_start = full_area.x.max(buf.area.x);
    let y_start = full_area.y.max(buf.area.y);
    let x_end = full_area.right().min(buf.area.right());
    let y_end = full_area.bottom().min(buf.area.bottom());

    for y in y_start..y_end {
        for x in x_start..x_end {
            let cell = &mut buf[(x, y)];
            let orig_bg = color_to_rgb(cell.bg, theme.bg_base);
            let orig_fg = color_to_rgb(cell.fg, theme.fg_secondary);
            cell.set_bg(blend_rgb(orig_bg, scrim_bg, bg_alpha));
            cell.set_fg(blend_rgb(orig_fg, scrim_fg, fg_alpha));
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

/// Prepares `area` for an opaque popup/menu (strictly flat, no drop shadow) while preventing
/// 2-column CJK characters on the underlying layer from straddling `area.x` or `area.right()`.
fn prepare_overlay_area(buf: &mut Buffer, area: Rect, bg: Color) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let y_start = area.y.max(buf.area.y);
    let y_end = area.bottom().min(buf.area.bottom());
    let x_start = area.x.max(buf.area.x);
    let x_end = area.right().min(buf.area.right());

    for y in y_start..y_end {
        // 1. If a 2-column CJK glyph started at `area.x - 1`, its right half sat at `area.x`.
        //    Neutralize `area.x - 1` to a 1-column space so `Buffer::diff` never skips `area.x`!
        if x_start > buf.area.x {
            let left_x = x_start - 1;
            if buf[(left_x, y)].symbol().width() > 1 {
                let st = buf[(left_x, y)].style();
                buf[(left_x, y)].reset();
                buf[(left_x, y)].set_style(st);
                buf[(left_x, y)].set_symbol(" ");
            }
        }

        // 2. If a 2-column CJK glyph started at `area.right() - 1`, its trailing half sat at `area.right()`.
        //    Clear `area.right()` AND nudge 1 LSB of `fg` on that space cell so Ratatui's `Buffer::diff`
        //    is guaranteed to emit `" "` at `area.right()` and wipe any orphaned half-glyph in the terminal!
        if x_end > buf.area.x && x_end < buf.area.right() {
            let last_in = x_end - 1;
            if buf[(last_in, y)].symbol().width() > 1 {
                let mut st = buf[(x_end, y)].style();
                let (r, g, b) = color_to_rgb(st.fg.unwrap_or(Color::Reset), bg);
                st.fg = Some(Color::Rgb(r ^ 1, g, b));
                buf[(x_end, y)].reset();
                buf[(x_end, y)].set_style(st);
                buf[(x_end, y)].set_symbol(" ");
            }
        }

        // 3. Fill every cell inside `area` with an opaque 1-column space.
        for x in x_start..x_end {
            let cell = &mut buf[(x, y)];
            cell.reset();
            cell.set_symbol(" ");
            cell.set_bg(bg);
        }
    }
}

fn color_to_rgb(c: Color, fallback: Color) -> (u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => match fallback {
            Color::Rgb(r, g, b) => (r, g, b),
            _ => (18, 19, 24),
        },
    }
}

fn blend_rgb(src: (u8, u8, u8), dst: (u8, u8, u8), dst_weight_pct: u16) -> Color {
    let w = dst_weight_pct.min(100);
    let inv = 100 - w;
    let r = ((u16::from(src.0) * inv + u16::from(dst.0) * w) / 100) as u8;
    let g = ((u16::from(src.1) * inv + u16::from(dst.1) * w) / 100) as u8;
    let b = ((u16::from(src.2) * inv + u16::from(dst.2) * w) / 100) as u8;
    Color::Rgb(r, g, b)
}

fn render_modal_buttons(
    frame: &mut Frame,
    app: &mut App,
    row: Rect,
    confirm_label: &str,
    confirm_fg: Color,
    cancel_label: &str,
) {
    let cw = confirm_label.width() as u16;
    let xw = cancel_label.width() as u16;
    let line = Line::from(vec![
        Span::styled(
            confirm_label,
            Style::default()
                .fg(confirm_fg)
                .bg(app.theme.bg_panel)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("   ", Style::default().bg(app.theme.bg_panel)),
        Span::styled(
            cancel_label,
            Style::default()
                .fg(app.theme.fg_secondary)
                .bg(app.theme.bg_panel),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), row);

    if row.width >= cw {
        app.hits.modal_confirm_btn = Some(Rect {
            x: row.x,
            y: row.y,
            width: cw,
            height: 1,
        });
    }
    if row.width >= cw + 3 + xw {
        app.hits.modal_cancel_btn = Some(Rect {
            x: row.x + cw + 3,
            y: row.y,
            width: xw,
            height: 1,
        });
    }
}

fn truncate_str(s: &str, max_w: usize) -> String {
    crate::markdown::truncate_display_width(s, max_w)
}

fn pad_or_truncate(s: &str, target_w: usize) -> String {
    let w = s.width();
    if w <= target_w {
        return format!("{s}{}", " ".repeat(target_w - w));
    }
    let keep = target_w.saturating_sub(1);
    let mut out = String::new();
    let mut cur = 0usize;
    for ch in s.chars() {
        let cw = ch.width().unwrap_or(0);
        if cur + cw > keep {
            break;
        }
        out.push(ch);
        cur += cw;
    }
    out.push('…');
    if cur + 1 < target_w {
        out.push_str(&" ".repeat(target_w - cur - 1));
    }
    out
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width.saturating_sub(2)).max(20);
    let h = height.min(area.height.saturating_sub(2)).max(5);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

fn quota_text_color(formatted: &str, theme: &crate::theme::Theme) -> Color {
    let Some(pct_str) = formatted.split('%').next() else {
        return theme.fg_muted;
    };
    let Ok(pct) = pct_str.trim().parse::<f64>() else {
        return theme.fg_muted;
    };
    if pct >= 50.0 {
        theme.accent_green
    } else if pct >= 20.0 {
        theme.accent_amber
    } else {
        theme.accent_red
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
        let mut out = String::new();
        let mut skip_next = false;
        for cell in buf.content() {
            if skip_next {
                skip_next = false;
                continue;
            }
            let sym = cell.symbol();
            out.push_str(sym);
            if sym.width() > 1 {
                skip_next = true;
            }
        }
        out
    }

    fn row_text(buf: &ratatui::buffer::Buffer, y: u16) -> String {
        let mut out = String::new();
        let mut skip_next = false;
        for x in 0..buf.area.width {
            if skip_next {
                skip_next = false;
                continue;
            }
            let sym = buf[(x, y)].symbol();
            out.push_str(sym);
            if sym.width() > 1 {
                skip_next = true;
            }
        }
        out
    }

    #[test]
    fn renders_workspace_tree_no_gray_input_bg_and_blinking_underline() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.messages.clear();
        app.workspace_path = "/tmp/demo-ws".to_string();
        app.note_user_input(); // Force blink phase visible

        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("draw succeeds");

        let buf = terminal.backend().buffer();
        let full_text = buffer_text(buf);

        // 1. Workspace tree connectors & workspace group header appear in left sidebar
        assert!(full_text.contains("▾ "));
        assert!(full_text.contains("├─") || full_text.contains("└─"));

        // 2. Left-bottom `TODO` and center-bottom composer outer box align at the same top & bottom y above bottom date row
        let todo_top_y = (3..41u16)
            .find(|&y| buf[(0, y)].symbol() == "╭" && row_text(buf, y).contains("TODO"))
            .expect("TODO top border");
        assert_eq!(todo_top_y, 32);
        assert_eq!(buf[(38, todo_top_y)].symbol(), "╭");
        assert_eq!(buf[(0, 40)].symbol(), "╰");
        assert_eq!(buf[(38, 40)].symbol(), "╰");

        // 3. Single-card input editor & status row sit on unified bg_panel (NO gray bg_surface fill)
        let input_y = todo_top_y + 1;
        assert_eq!(buf[(50, input_y)].bg, app.theme.bg_panel);
        assert_ne!(buf[(50, input_y)].bg, app.theme.bg_surface);
        assert_eq!(buf[(50, 39)].bg, app.theme.bg_panel);

        // 4. Visible blinking underline glyph '▁' appears in empty input box right after '❯ '
        assert!(row_text(buf, input_y).contains("❯ ▁"));

        // 5. Status row has context bar before 5h余 / 周余 and NO Token
        let status_row = row_text(buf, 39);
        let pct_idx = status_row.find("%").expect("context percentage before 5h");
        let h5_idx = status_row.find("5h余：").expect("5h quota");
        assert!(pct_idx < h5_idx && status_row.contains("周余:"));
        assert!(status_row.contains('█') || status_row.contains('░'));
        assert!(!status_row.contains("Token"));

        // 6. Bottom-left footer row (y = 41) displays Gregorian + Chinese Lunar date
        let footer = row_text(buf, 41);
        assert!(
            footer.contains("农历") && footer.contains("周"),
            "footer={footer}"
        );
    }

    #[test]
    fn renders_full_date_and_time_after_you_and_antigravity_badges() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.demo_anim = false;
        app.transcript_pending = false;
        app.messages = vec![
            crate::app::ChatMessage {
                role: MessageRole::User,
                timestamp: "2026-11-13 20:05:10".into(),
                thinking: None,
                content: "测试用户消息".into(),
            },
            crate::app::ChatMessage {
                role: MessageRole::Assistant,
                timestamp: "2026-11-13 20:05:18".into(),
                thinking: None,
                content: "测试助手回复".into(),
            },
        ];

        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("draw succeeds");

        let full_text = buffer_text(terminal.backend().buffer());
        assert!(
            full_text.contains('▀') || full_text.contains('▄') || full_text.contains('█'),
            "expected half-block pixel avatar glyphs in chat headers"
        );
        assert!(
            !full_text.contains("YOU") && !full_text.contains("ANTIGRAVITY"),
            "chat headers should replace YOU/ANTIGRAVITY text badges with pixel avatars"
        );
        assert!(
            full_text.contains("2026-11-13 20:05:10"),
            "missing user YYYY-MM-DD HH:MM:SS timestamp beside pixel avatar"
        );
        assert!(
            full_text.contains("2026-11-13 20:05:18"),
            "missing assistant YYYY-MM-DD HH:MM:SS timestamp beside pixel avatar"
        );
        assert!(!full_text.contains("复制全文"));
        assert!(
            full_text.matches("[⧉ ]").count() >= 2,
            "expected icon-only copy button [⧉ ] after both user and assistant timestamps: {full_text}"
        );
    }

    #[test]
    fn renders_modals_and_narrow_terminal_gracefully() {
        let backend = TestBackend::new(140, 36);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();

        app.open_model_picker();
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("model picker draw");
        let picker_txt = buffer_text(terminal.backend().buffer());
        assert!(picker_txt.contains("切换模型与挡位"));
        assert!(picker_txt.contains("[High]") || picker_txt.contains("[Medium]"));
        assert!(!app.hits.model_tier_pills.is_empty());

        app.open_workspace_context_menu(
            "/mnt/mydata/Antigravity".into(),
            "Antigravity".into(),
            6,
            5,
        );
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("workspace context menu draw");
        let ws_menu_txt = buffer_text(terminal.backend().buffer());
        assert!(ws_menu_txt.contains("新增会话"));
        assert!(ws_menu_txt.contains("打开对应目录"));

        let narrow = TestBackend::new(50, 18);
        let mut narrow_term = Terminal::new(narrow).expect("narrow terminal");
        app.close_modal();
        narrow_term
            .draw(|frame| render(frame, &mut app))
            .expect("narrow draw succeeds");
    }

    #[test]
    fn renders_todo_in_left_bottom_closed_wait_box_and_lunar_footer() {
        let backend = TestBackend::new(220, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.messages.clear();
        app.demo_anim = true;
        app.live_turn_activity = crate::sessions::LiveTurnActivity {
            signature: (4, 0),
            local_progress: "正在检查代码".into(),
            latest_thinking: "先核查等待区渲染对齐与测试覆盖情况".into(),
            latest_commentary: String::new(),
            checklist: vec![
                crate::sessions::LiveChecklistItem {
                    title: "解析 transcript 步骤".into(),
                    state: crate::sessions::LiveStepState::Done,
                },
                crate::sessions::LiveChecklistItem {
                    title: "渲染执行步骤卡片".into(),
                    state: crate::sessions::LiveStepState::Running,
                },
            ],
            tool_steps: vec![
                crate::sessions::LiveToolStep {
                    tool_label: "Read".into(),
                    detail: "src/ui.rs (L2610-L2735)".into(),
                    state: crate::sessions::LiveStepState::Done,
                    result_note: None,
                },
                crate::sessions::LiveToolStep {
                    tool_label: "Bash".into(),
                    detail: "Run unit tests".into(),
                    state: crate::sessions::LiveStepState::Done,
                    result_note: Some("exit 0".into()),
                },
            ],
            subagent_notes: Vec::new(),
            total_tool_count: 2,
        };

        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("draw succeeds");

        let buf = terminal.backend().buffer();
        let full_text = buffer_text(buf);

        // 1. Old 会话详情 removed cleanly
        assert!(!full_text.contains("[F2 重命名]"));
        assert!(!full_text.contains("[^D 删除]"));
        assert!(!full_text.contains("会话详情"));

        // 2. TODO panel appears in the left-bottom region (y > 20, x < 38)
        let mut found_left_bottom_todo = false;
        for y in 20..41 {
            let full_row = row_text(buf, y);
            if let Some(byte_pos) = full_row.find("TODO")
                && full_row[..byte_pos].width() < 38
            {
                found_left_bottom_todo = true;
                break;
            }
        }
        assert!(found_left_bottom_todo, "TODO must sit in left-bottom");

        // 3. Right column on wide 220x42 has rounded placeholder above footer row 41
        assert_eq!(buf[(180, 3)].symbol(), "╭");
        assert_eq!(buf[(219, 3)].symbol(), "╮");
        assert_eq!(buf[(180, 40)].symbol(), "╰");
        assert_eq!(buf[(219, 40)].symbol(), "╯");

        // 4. Waiting animation timer uses integer seconds and closed rounded box capped <= 72 cols
        assert!(full_text.contains("] 0s") || full_text.contains("] 1s"));
        assert!(!full_text.contains("] 0.0s"));

        let chat = app.hits.chat_inner.expect("chat inner");
        let chat_row = |y: u16| -> String {
            let mut s = String::new();
            let mut skip = false;
            for x in chat.x..chat.right() {
                if skip {
                    skip = false;
                    continue;
                }
                let sym = buf[(x, y)].symbol();
                s.push_str(sym);
                if sym.width() > 1 {
                    skip = true;
                }
            }
            s
        };
        let mut top_row = None;
        let mut bot_row = None;
        for y in chat.y..chat.bottom() {
            let line = chat_row(y);
            if line.contains("╭─ ✦ 执行步骤") {
                top_row = Some((y, line));
            } else if line.contains("╰─") {
                bot_row = Some((y, line));
            }
        }
        let (ty, top_line) = top_row.expect("closed wait box top row");
        let (by, bot_line) = bot_row.expect("closed wait box bottom row");
        assert!(
            top_line.trim_end().ends_with('╮'),
            "top edge closed: {top_line}"
        );
        assert!(
            bot_line.trim_end().ends_with('╯'),
            "bottom edge closed: {bot_line}"
        );
        assert_eq!(top_line.trim_end().width(), bot_line.trim_end().width());
        assert!(
            top_line.trim_end().width() <= 74,
            "capped box width: {}",
            top_line.trim_end().width()
        );
        let mut box_inner_rows = Vec::new();
        for y in (ty + 1)..by {
            let mid_line = chat_row(y);
            assert!(
                mid_line.trim_end().ends_with('│'),
                "row {y} closed with │: {mid_line}"
            );
            assert_eq!(mid_line.trim_end().width(), top_line.trim_end().width());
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
            assert!(
                box_body.contains(expected),
                "missing '{expected}' in wait box:\n{box_body}"
            );
        }
        assert!(
            !box_body.contains("吐槽："),
            "must remove roast:\n{box_body}"
        );
        assert!(!box_body.contains("Tip ："), "must remove tip:\n{box_body}");
        // Waiting animation line must NOT contain the removed middle Braille sine wave
        let wait_chat_text: String = (chat.y..chat.bottom())
            .map(&chat_row)
            .collect::<Vec<_>>()
            .join("\n");
        for wave_ch in ['⠁', '⠂', '⠄', '⡀', '⢀', '⠠', '⠐', '⠈'] {
            assert!(
                !wait_chat_text.contains(wave_ch),
                "unexpected Braille wave glyph '{wave_ch}' in wait animation:\n{wait_chat_text}"
            );
        }

        // 5. TODO panel wraps multi-line items cleanly and displays scrollbar on overflow
        app.todos = (1..=8)
            .map(|i| crate::sessions::TodoItem {
                id: i,
                text: if i == 1 {
                    "这是一条特别长的待办事项内容用于测试多行自动换行显示不会截断末尾字符".into()
                } else {
                    format!("今日待办第 {i} 项")
                },
                done: i == 2,
                created_date: app.last_todo_date.clone(),
            })
            .collect();
        app.todo_scroll = 0;
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("draw overflowing wrapped todos");
        let todo_buf = terminal.backend().buffer();
        let sb_rect = app
            .hits
            .todo_scrollbar
            .expect("overflowing TODO items should render scrollbar");
        let sb_syms: String = (sb_rect.y..sb_rect.bottom())
            .map(|y| todo_buf[(sb_rect.x, y)].symbol())
            .collect();
        assert!(sb_syms.contains('┃') || sb_syms.contains('│'));
        let list_rect = app.hits.todo_list_inner.expect("todo list inner");
        let first_lines: String = (list_rect.y..list_rect.y + 3)
            .map(|y| row_text(todo_buf, y))
            .collect();
        assert!(
            first_lines.contains("末尾字符"),
            "long TODO item must wrap onto multiple lines without truncating: {first_lines}"
        );
    }

    #[test]
    fn centered_model_picker_applies_frosted_backdrop_and_never_bleeds_cjk_borders() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.demo_anim = false;
        app.transcript_pending = false;
        // Fill center chat with dense wall-to-wall 2-column Chinese characters to stress-test CJK boundary overlap
        app.messages = (0..18)
            .map(|_| crate::app::ChatMessage {
                role: MessageRole::Assistant,
                timestamp: "2026-11-13 21:00:00".into(),
                thinking: None,
                content: "这是一整行铺满中间窗口的宽字符中文测试内容用于验证中心模型选择框绝不会被底层文字遮挡破坏边框".repeat(2),
            })
            .collect();
        app.open_model_picker();

        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("centered model picker draw");

        let buf = terminal.backend().buffer();
        let picker = app.hits.center_modal_area.expect("settings modal area");

        // 1. Centered horizontally & vertically on 160x42 and widened to 82 cols with spaced arrows
        assert_eq!(picker.width, 82);
        assert_eq!(picker.x, (160 - picker.width) / 2);
        assert_eq!(picker.y, (42 - picker.height) / 2);
        let top_tab_row = row_text(buf, picker.y + 1);
        assert!(top_tab_row.contains("字体设置") && top_tab_row.contains("模型切换"));
        let model_hint_row = row_text(buf, picker.y + 3);
        assert!(
            model_hint_row.contains("↑ / ↓"),
            "expected spaced vertical arrows: {model_hint_row}"
        );
        assert!(
            model_hint_row.contains("← / →"),
            "expected spaced horizontal arrows: {model_hint_row}"
        );

        // 2. Background outside picker has frosted DIM modifier applied
        assert!(buf[(2, 1)].modifier.contains(Modifier::DIM));

        // 3. Every row of the picker has intact borders and NO 2-width CJK char straddling `picker.x - 1`
        assert_eq!(buf[(picker.x, picker.y)].symbol(), "╭");
        assert_eq!(buf[(picker.right() - 1, picker.y)].symbol(), "╮");
        assert_eq!(buf[(picker.x, picker.bottom() - 1)].symbol(), "╰");
        assert_eq!(buf[(picker.right() - 1, picker.bottom() - 1)].symbol(), "╯");
        for y in (picker.y + 1)..(picker.bottom() - 1) {
            assert!(
                buf[(picker.x - 1, y)].symbol().width() <= 1,
                "row {y} has wide CJK glyph bleeding into left border"
            );
            assert_eq!(buf[(picker.x, y)].symbol(), "│");
            assert_eq!(buf[(picker.right() - 1, y)].symbol(), "│");
            assert!(!buf[(picker.x, y)].modifier.contains(Modifier::DIM));
        }
    }

    #[test]
    fn avatar_center_row_aligns_with_timestamp_and_copy_button() {
        let backend = TestBackend::new(140, 36);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.demo_anim = false;
        app.transcript_pending = false;
        app.messages = vec![crate::app::ChatMessage {
            role: MessageRole::User,
            timestamp: "2026-11-14 16:40:12".into(),
            thinking: None,
            content: "测试头像中心与日期垂直对齐".into(),
        }];

        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("chat render");
        let buf = terminal.backend().buffer();
        let chat = app.hits.chat_inner.expect("chat inner");
        let mut ts_row = None;
        for y in chat.y..chat.bottom() {
            let line = row_text(buf, y);
            if line.contains("2026-11-14 16:40:12") {
                ts_row = Some(y);
                assert!(
                    line.contains("[⧉ ]"),
                    "copy button should share timestamp row: {line}"
                );
                break;
            }
        }
        let y = ts_row.expect("timestamp row must render in chat");
        assert!(y > chat.y && y + 1 < chat.bottom());
        // Top half-row uses `▄` only, middle row has avatar center sprite, bottom row uses `▀` only
        let top_avatar: String = (0..5)
            .map(|dx| buf[(chat.x + dx, y - 1)].symbol())
            .collect();
        let mid_avatar: String = (0..5).map(|dx| buf[(chat.x + dx, y)].symbol()).collect();
        let bot_avatar: String = (0..5)
            .map(|dx| buf[(chat.x + dx, y + 1)].symbol())
            .collect();
        assert!(
            top_avatar.contains('▄'),
            "expected top edge band `▄`: {top_avatar:?}"
        );
        assert!(
            !mid_avatar.trim().is_empty(),
            "expected center sprite row on timestamp line"
        );
        assert!(
            bot_avatar.contains('▀'),
            "expected bottom edge band `▀`: {bot_avatar:?}"
        );
    }

    #[test]
    fn settings_modal_renders_all_tabs_and_claude_light_theme() {
        let backend = TestBackend::new(140, 40);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();

        let mut app_normal = App::new();
        terminal
            .draw(|frame| render(frame, &mut app_normal))
            .expect("normal header render");
        let cli_btn = app_normal.hits.cli_btn.expect("cli_btn hit zone");
        let min_btn = app_normal.hits.minimize_btn.expect("minimize_btn hit zone");
        let max_btn = app_normal.hits.maximize_btn.expect("maximize_btn hit zone");
        let quit_btn = app_normal.hits.quit_btn.expect("quit_btn hit zone");
        let settings_btn = app_normal.hits.settings_btn.expect("settings_btn hit zone");
        assert!(
            cli_btn.x < min_btn.x
                && min_btn.x < max_btn.x
                && max_btn.x < quit_btn.x
                && cli_btn.y == quit_btn.y
        );
        assert!(settings_btn.y > quit_btn.y);
        assert!(app_normal.hits.top_config_mcp_row.is_some());
        let normal_buf = terminal.backend().buffer();
        assert_eq!(
            normal_buf[(cli_btn.x + 2, cli_btn.y)].fg,
            normal_buf[(settings_btn.x + 1, settings_btn.y)].fg,
            "[ CLI ] and \u{F013} gear must share identical foreground color"
        );
        assert_eq!(
            normal_buf[(min_btn.x + 2, min_btn.y)].fg,
            normal_buf[(max_btn.x + 2, max_btn.y)].fg,
            "[ \u{F05B0} ] and [ \u{F05AF} ] labels must share identical foreground color"
        );
        assert_eq!(
            normal_buf[(max_btn.x + 2, max_btn.y)].fg,
            normal_buf[(quit_btn.x + 2, quit_btn.y)].fg,
            "[ \u{F05AF} ] and [ \u{F05AD} ] labels must share identical foreground color"
        );

        app.open_settings_modal();
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("font tab render again");
        let txt = buffer_text(terminal.backend().buffer());
        assert!(txt.contains(" \u{F013} "));
        assert!(!txt.contains("[ \u{F013} ]"));
        assert!(txt.contains("霞鹜文楷等宽"));
        assert!(!txt.contains("LXGW WenKai Mono"));
        assert!(!txt.contains("文泉驿"));
        assert!(!txt.contains("系统默认推荐"));
        assert!(!txt.contains("╭──────╮"));
        assert!(!txt.contains("╰──────╯"));
        assert!(txt.contains("9pt") && txt.contains("14pt"));
        assert!(!app.hits.settings_tab_btns.is_empty());
        assert_eq!(app.hits.settings_font_rows.len(), 1);
        assert!(app.hits.settings_font_slider_track.is_some());
        assert_eq!(
            app.hits.settings_font_size_pills.len(),
            FONT_SIZE_OPTIONS.len()
        );

        app.switch_settings_tab(crate::app::SettingsTab::Theme);
        app.select_theme_index(crate::theme::ThemePreset::ClaudeParchment.index(), false);
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("theme tab render");
        let theme_txt = buffer_text(terminal.backend().buffer());
        assert!(theme_txt.contains("Claude 经典暗曜"));
        assert!(theme_txt.contains("传统色 · 德化白瓷"));
        assert!(theme_txt.contains("传统色 · 杏粉莓红"));
        assert!(theme_txt.contains("传统色 · 汝窑天青"));
        assert!(theme_txt.contains("传统色 · 护眼宣纸"));
        assert!(theme_txt.contains("古籍 · 做旧宣纸"));
        assert!(!theme_txt.contains("#F3E7CC"));
        assert!(!theme_txt.contains("#E7CEC3"));
        assert!(!theme_txt.contains("色板联动预览"));
        assert!(!theme_txt.contains("Aa "));
        assert!(!theme_txt.contains("温润护眼"));
        assert!(!app.hits.settings_theme_rows.is_empty());
        // With Settings modal open, light scrim blends root border subtly; closing restores #F3E7CC
        assert_ne!(
            terminal.backend().buffer()[(0, 0)].bg,
            Color::Rgb(24, 23, 22)
        );
        app.close_modal();
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("light canvas draw");
        assert_eq!(
            terminal.backend().buffer()[(0, 0)].bg,
            Color::Rgb(243, 231, 204)
        );

        // Switch to 4th theme (传统色 · 杏粉莓红) and verify 沉稳杏粉 + 李紫 apply cleanly
        app.open_settings_modal();
        app.switch_settings_tab(crate::app::SettingsTab::Theme);
        app.select_theme_index(crate::theme::ThemePreset::ClaudeSand.index(), false);
        assert!(app.theme.is_light);
        assert_eq!(app.theme.bg_hex(), "#E7CEC3");
        assert_eq!(app.theme.fg_hex(), "#2B1216");
        app.close_modal();
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("xingfen light canvas draw");
        assert_eq!(
            terminal.backend().buffer()[(0, 0)].bg,
            Color::Rgb(231, 206, 195)
        );

        // Switch to 5th theme (传统色 · 汝窑天青) and verify celadon-blue + 靛青 apply cleanly
        app.open_settings_modal();
        app.switch_settings_tab(crate::app::SettingsTab::Theme);
        app.select_theme_index(crate::theme::ThemePreset::ClaudeMidnight.index(), false);
        assert!(app.theme.is_light);
        assert_eq!(app.theme.bg_hex(), "#C3D8DC");
        assert_eq!(app.theme.fg_hex(), "#182638");
        app.close_modal();
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("celadon light canvas draw");
        assert_eq!(
            terminal.backend().buffer()[(0, 0)].bg,
            Color::Rgb(195, 216, 220)
        );

        // Switch to 7th theme (传统色 · 护眼宣纸) and verify eye-care bamboo paper applies cleanly
        app.open_settings_modal();
        app.switch_settings_tab(crate::app::SettingsTab::Theme);
        app.select_theme_index(crate::theme::ThemePreset::ClaudePaper.index(), false);
        assert!(app.theme.is_light);
        assert_eq!(app.theme.bg_hex(), "#DED6C1");
        assert_eq!(app.theme.fg_hex(), "#24201A");
        app.close_modal();
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("paper light canvas draw");
        assert_eq!(
            terminal.backend().buffer()[(0, 0)].bg,
            Color::Rgb(222, 214, 193)
        );
    }

    #[test]
    fn aged_parchment_theme_renders_procedural_texture_scroll_and_fallback() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.demo_anim = false;
        app.transcript_pending = false;
        app.truecolor_override = Some(true);
        app.messages = (0..16)
            .map(|i| crate::app::ChatMessage {
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                timestamp: format!("2026-11-17 19:{i:02}:00"),
                thinking: None,
                content: format!("第 {i} 卷 · 史记本纪选读与松烟墨竹纸排版校验。"),
            })
            .collect();

        app.select_theme_index(crate::theme::ThemePreset::AgedParchment.index(), false);
        assert_eq!(
            crate::theme::ThemePreset::AgedParchment.index(),
            crate::theme::ThemePreset::ALL.len() - 1
        );
        assert!(app.theme.is_light);
        assert_eq!(app.theme.bg_hex(), "#E0CFAE");
        assert_eq!(app.theme.fg_hex(), "#2C2620");

        app.auto_follow_chat = false;
        app.chat_scroll = 0;
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("aged parchment draw 0");

        let buf0 = terminal.backend().buffer().clone();
        // 1. Plain Vermilion Border (朱丝栏) on top brand bar & composer box
        assert_eq!(buf0[(0, 0)].symbol(), "┌");
        assert_eq!(buf0[(159, 0)].symbol(), "┐");
        assert_eq!(buf0[(0, 0)].fg, Color::Rgb(165, 58, 48));
        // 2. Vignette darkens corners compared to center parchment background
        let corner_bg = match buf0[(0, 0)].bg {
            Color::Rgb(r, g, b) => u16::from(r) + u16::from(g) + u16::from(b),
            other => panic!("expected TrueColor bg at corner, got {other:?}"),
        };
        let chat = app.hits.chat_inner.expect("chat inner");
        // Sample blank parchment area to the right of message text so TestBackend never hits
        // the skipped trailing column of a 2-cell CJK glyph.
        let sample_x = chat.x + 52;
        let sample_y = chat.y + chat.height / 2;
        let expected_rgb_0 =
            aged_paper::sample_aged_paper_rgb(sample_x, sample_y, Rect::new(0, 0, 160, 42), 0);
        assert_eq!(
            buf0[(sample_x, sample_y)].bg,
            Color::Rgb(expected_rgb_0.0, expected_rgb_0.1, expected_rgb_0.2)
        );
        let center_bg = match buf0[(sample_x, sample_y)].bg {
            Color::Rgb(r, g, b) => u16::from(r) + u16::from(g) + u16::from(b),
            other => panic!("expected TrueColor bg at center sample, got {other:?}"),
        };
        assert!(corner_bg + 15 < center_bg);

        // Verify CJK pine-soot ink text floats directly on parchment TrueColor background
        let mut ink_cell_pos = None;
        for y in chat.y..chat.bottom() {
            for x in chat.x..chat.right() {
                if buf0[(x, y)].symbol() == "史" {
                    ink_cell_pos = Some((x, y));
                    break;
                }
            }
        }
        let (ix, iy) = ink_cell_pos.expect("expected pine-soot ink character inside chat");
        assert_eq!(buf0[(ix, iy)].fg, Color::Rgb(44, 38, 32));
        assert!(matches!(buf0[(ix, iy)].bg, Color::Rgb(_, _, _)));

        // 3. Textured paper fiber dots appear across blank canvas areas
        let mut fiber_count = 0usize;
        for y in chat.y..chat.bottom() {
            for x in chat.x..chat.right() {
                if aged_paper::FIBER_GLYPHS.contains(&buf0[(x, y)].symbol()) {
                    fiber_count += 1;
                }
            }
        }
        assert!(fiber_count > 0, "expected paper fiber specks inside chat");

        // 4. Scrolling chat moves underlying stains & fiber map cleanly with `chat_scroll`
        app.chat_scroll = 8;
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("aged parchment scrolled draw");
        let buf8 = terminal.backend().buffer();
        let expected_scrolled_rgb =
            aged_paper::sample_aged_paper_rgb(sample_x, sample_y, Rect::new(0, 0, 160, 42), 8);
        assert_eq!(
            buf8[(sample_x, sample_y)].bg,
            Color::Rgb(
                expected_scrolled_rgb.0,
                expected_scrolled_rgb.1,
                expected_scrolled_rgb.2
            )
        );

        // 5. Disabling TrueColor automatically falls back to safe static ANSI-256 palette
        app.truecolor_override = Some(false);
        terminal
            .draw(|frame| render(frame, &mut app))
            .expect("aged parchment static fallback draw");
        let fb_buf = terminal.backend().buffer();
        assert_eq!(fb_buf[(0, 0)].bg, Color::Indexed(223));
        assert_eq!(fb_buf[(0, 0)].fg, Color::Indexed(124));
    }
}
