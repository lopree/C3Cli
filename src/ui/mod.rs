pub mod aged_paper;
mod chat;
mod inspector;
mod modals;
mod sidebar;

use chat::{render_center_column, render_slash_command_popup, wrap_plain_width};
use inspector::render_right_column;
use modals::{clip_line_to_width, prepare_overlay_area, render_modal};
use sidebar::render_left_column;

use crate::app::{
    App, ArchiveFolderMenuAction, ArchiveMoveTarget, ArchiveTreeRow, ChatCacheKey, ChatSelection,
    ConfirmKind, CopyTarget, InputBuffer, LeftBottomTab, MessageRole, ModalState, OutlineEntry,
    OutlineMenuAction, PopupMenuKind, PopupMenuState, PromptKind, PromptModalState,
    RightSidebarTab, SessionMenuAction, SettingsTab, SidebarSessionFilter, SidebarTreeRow,
    SkillRepoGroup, SkillsFilterTab, SlashCommandSource, SlashPopupState, TodoMenuAction,
    TodoVisualRowHit, TokenStatsTab, TopConfigItem, compute_skill_repo_groups,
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
    app.hits.rebuild_registry();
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

            let quit_active = matches!(app.modal, ModalState::Confirm(ConfirmKind::Quit));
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

fn rgb_to_hex(rgb: (u8, u8, u8)) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb.0, rgb.1, rgb.2)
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

fn truncate_str(s: &str, max_w: usize) -> String {
    crate::text::truncate_to_display_width(s, max_w)
}

fn pad_or_truncate(s: &str, target_w: usize) -> String {
    crate::text::pad_or_truncate_width(s, target_w)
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
