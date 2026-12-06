mod app;
mod avatars;
mod markdown;
mod sessions;
mod theme;
mod ui;

use app::{
    App, ArchiveTreeRow, InputBuffer, LeftBottomTab, ModalState, RightSidebarTab, SettingsTab,
    SidebarSessionFilter, SidebarTreeRow, SkillsFilterTab,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::cursor::SetCursorStyle;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::layout::Rect;
use std::io::{self, IsTerminal};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const MACOS_SHELL_PY: &str = include_str!("macos_shell.py");

static TERMINATE_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_termination_signal(_sig: i32) {
    TERMINATE_REQUESTED.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
fn install_termination_signal_handlers() {
    unsafe extern "C" {
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    }
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    TERMINATE_REQUESTED.store(false, Ordering::Relaxed);
    // SAFETY: `handle_termination_signal` only stores to an `AtomicBool`, which is async-signal-safe.
    unsafe {
        let _ = signal(SIGHUP, handle_termination_signal);
        let _ = signal(SIGINT, handle_termination_signal);
        let _ = signal(SIGTERM, handle_termination_signal);
    }
}

#[cfg(not(unix))]
fn install_termination_signal_handlers() {
    TERMINATE_REQUESTED.store(false, Ordering::Relaxed);
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Default to `false` (`window.decorations="Full"` when --alacritty is used):
    // without flags in a Wayland desktop session, launches the frameless Apple squircle shell.
    let mut window_borderless = false;
    let mut smoke_test = false;
    let mut no_respawn = false;
    let mut inline_tty = false;
    let mut force_alacritty = false;

    for arg in &args {
        if arg == "--ask-hook-bridge" {
            return sessions::run_ask_hook_bridge_stdio();
        }
    }

    for arg in &args {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "ratatui-anticli v0.1.6\n\
                     用法: ratatui-anticli [选项]\n\n\
                     选项:\n\
                       --inline            直接在当前终端运行，不弹出独立圆角窗口\n\
                       --alacritty         强制使用 Alacritty 宿主窗口运行\n\
                       --window-borderless (Alacritty) 完全禁用窗口装饰\n\
                       --window-bordered   (Alacritty) 启用系统四边/四角拖拽拉伸\n\
                       --smoke-test        使用 TestBackend 渲染一帧并退出（适合无 TTY 自检）\n\
                       --no-respawn        禁止无 TTY 时自动拉起新窗口\n\
                       --ask-hook-bridge   内部 PreToolUse hook 桥接模式\n\
                       -h, --help          显示帮助信息"
                );
                return Ok(());
            }
            "--inline" => inline_tty = true,
            "--alacritty" => force_alacritty = true,
            "--window-borderless" => window_borderless = true,
            "--window-bordered" => window_borderless = false,
            "--smoke-test" => smoke_test = true,
            "--no-respawn" => no_respawn = true,
            other => {
                eprintln!("未知参数: {other}（使用 --help 查看帮助）");
                std::process::exit(2);
            }
        }
    }

    avatars::ensure_default_avatars();

    if smoke_test {
        return run_smoke_test();
    }

    let in_rounded_host = std::env::var_os("RATATUI_ANTICLI_ROUNDED_HOST").is_some();
    if !no_respawn && !inline_tty && !in_rounded_host && has_graphical_session() {
        if !force_alacritty && spawn_in_rounded_shell(&args)? {
            return Ok(());
        }
        if (!io::stdin().is_terminal() || !io::stdout().is_terminal() || force_alacritty)
            && spawn_in_terminal(&args, window_borderless)?
        {
            return Ok(());
        }
    }

    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!(
            "错误：当前未检测到交互式终端 (TTY)，且无法自动打开终端窗口。请在终端中运行此程序。"
        );
        std::process::exit(1);
    }

    let mut app = App::new();
    app.request_live_quota_refresh();
    run_tui(&mut app)
}

fn has_graphical_session() -> bool {
    std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn spawn_in_rounded_shell(original_args: &[String]) -> io::Result<bool> {
    let exe = std::env::current_exe()?;
    let dims = sessions::load_window_dimensions_or_default();
    let script_path = match std::env::var_os("HOME").map(std::path::PathBuf::from) {
        Some(home) => home
            .join(".gemini")
            .join("antigravity-cli")
            .join("ratatui_macos_shell.py"),
        None => std::env::temp_dir().join("ratatui_anticli_macos_shell.py"),
    };
    if let Some(parent) = script_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existing = std::fs::read_to_string(&script_path).ok();
    if existing.as_deref() != Some(MACOS_SHELL_PY) {
        sessions::atomic_write_bytes(&script_path, MACOS_SHELL_PY.as_bytes())?;
    }

    let mut cmd = Command::new("python3");
    cmd.env("GTK_MODULES", "")
        .env("GDK_BACKEND", "wayland,x11")
        .arg(&script_path)
        .args([
            "--cols",
            &dims.columns.to_string(),
            "--rows",
            &dims.lines.to_string(),
            "--",
            &exe.to_string_lossy(),
            "--no-respawn",
        ])
        .args(original_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    Ok(cmd.spawn().is_ok())
}

fn spawn_in_terminal(original_args: &[String], window_borderless: bool) -> io::Result<bool> {
    let exe = std::env::current_exe()?;
    let mut child_args = vec![exe.to_string_lossy().into_owned(), "--no-respawn".into()];
    child_args.extend(original_args.iter().cloned());

    let dims = sessions::load_window_dimensions_or_default();
    let ui_cfg = sessions::load_ui_settings();
    let theme = ui_cfg.theme_preset.theme();
    let cols_opt = format!("window.dimensions.columns={}", dims.columns);
    let lines_opt = format!("window.dimensions.lines={}", dims.lines);
    let decorations = if window_borderless { "None" } else { "Full" };
    let dec_opt = format!("window.decorations=\"{decorations}\"");
    let variant_opt = format!(
        "window.decorations_theme_variant=\"{}\"",
        if theme.is_light { "Light" } else { "Dark" }
    );
    let bg_opt = format!("colors.primary.background=\"{}\"", theme.bg_hex());
    let fg_opt = format!("colors.primary.foreground=\"{}\"", theme.fg_hex());
    let font_fam = &ui_cfg.font_family;
    let font_norm_opt = format!("font.normal={{family=\"{font_fam}\"}}");
    let font_bold_opt = format!("font.bold={{family=\"{font_fam}\"}}");
    let font_ital_opt = format!("font.italic={{family=\"{font_fam}\"}}");
    let font_bital_opt = format!("font.bold_italic={{family=\"{font_fam}\"}}");
    let font_size_opt = format!("font.size={}.0", ui_cfg.font_size);
    let mut alacritty_cmd = Command::new("alacritty");
    alacritty_cmd
        .args([
            "--class",
            "RatatuiAntiCli,RatatuiAntiCli",
            "-T",
            "AntiGravity",
            "-o",
            &dec_opt,
            "-o",
            &variant_opt,
            "-o",
            &cols_opt,
            "-o",
            &lines_opt,
            "-o",
            &bg_opt,
            "-o",
            &fg_opt,
            "-o",
            "cursor.style={shape=\"Underline\",blinking=\"Off\"}",
            "-o",
            "cursor.thickness=0.22",
            "-o",
            &font_norm_opt,
            "-o",
            &font_bold_opt,
            "-o",
            &font_ital_opt,
            "-o",
            &font_bital_opt,
            "-o",
            &font_size_opt,
            "-e",
        ])
        .args(&child_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if alacritty_cmd.spawn().is_ok() {
        return Ok(true);
    }

    let geom_val = format!("{}x{}", dims.columns, dims.lines);
    let gnome_geom = format!("--geometry={geom_val}");
    let fallbacks: Vec<(&str, Vec<&str>)> = vec![
        ("konsole", vec!["--hide-menubar", "--hide-tabbar", "-e"]),
        ("kitty", vec!["-e"]),
        ("wezterm", vec!["start", "--"]),
        ("gnome-terminal", vec![gnome_geom.as_str(), "--"]),
        ("xterm", vec!["-geometry", geom_val.as_str(), "-e"]),
    ];

    for (term, prefix_args) in fallbacks {
        let mut cmd = Command::new(term);
        cmd.args(&prefix_args)
            .args(&child_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if cmd.spawn().is_ok() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn run_smoke_test() -> io::Result<()> {
    let backend = TestBackend::new(160, 42);
    let Ok(mut terminal) = Terminal::new(backend);
    let mut app = App::new();

    let Ok(_) = terminal.draw(|frame| ui::render(frame, &mut app));

    let buffer = terminal.backend().buffer();
    println!(
        "Smoke test OK: rendered {}x{} frame in [Claude Code CLI] theme with {} sessions ({} tree rows), model [{}].",
        buffer.area.width,
        buffer.area.height,
        app.sessions.len(),
        app.sidebar_tree_rows.len(),
        app.model_name
    );
    Ok(())
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = execute!(
            io::stdout(),
            SetCursorStyle::DefaultUserShape,
            DisableBracketedPaste,
            DisableMouseCapture
        );
        ratatui::restore();
    }
}

fn run_tui(app: &mut App) -> io::Result<()> {
    let mut terminal = ratatui::init();
    execute!(
        io::stdout(),
        EnableMouseCapture,
        EnableBracketedPaste,
        SetCursorStyle::SteadyUnderScore
    )?;
    let _guard = TerminalGuard;

    let cur_size = terminal.size().ok();
    let in_rounded_host = std::env::var_os("RATATUI_ANTICLI_ROUNDED_HOST").is_some();
    if let Some(saved) = sessions::load_window_dimensions() {
        app.window_dims = saved;
        if !in_rounded_host
            && cur_size.is_some_and(|s| (s.width, s.height) != (saved.columns, saved.lines))
        {
            sessions::enqueue_host_window_resize(saved);
        }
    } else if let Some(s) = cur_size {
        app.window_dims = sessions::WindowDimensions::clamped(s.width, s.height);
    }

    app.persist_active_session_if(true);
    let _ = sessions::save_ui_settings(&app.ui_settings);
    let _ask_bridge_server = match sessions::AskQuestionBridgeServer::start_default() {
        Ok((srv, rx)) => {
            app.attach_ask_question_rx(rx);
            let _ = sessions::ensure_ask_question_hook_registered();
            Some(srv)
        }
        Err(_) => None,
    };

    install_termination_signal_handlers();

    let loop_result: io::Result<()> = (|| {
        let mut dirty = true;
        let mut last_blink = app.cursor_blink_visible();
        let mut last_anim_draw = std::time::Instant::now();
        while !app.should_quit {
            if TERMINATE_REQUESTED.load(Ordering::Relaxed) {
                app.should_quit = true;
                break;
            }
            if app.on_tick() {
                dirty = true;
            }
            let anim_running = app.has_any_running_animation();
            if anim_running && last_anim_draw.elapsed() >= Duration::from_millis(80) {
                dirty = true;
            }
            let cur_blink = app.cursor_blink_visible();
            if app.has_blinking_cursor() && cur_blink != last_blink {
                last_blink = cur_blink;
                dirty = true;
            }
            if dirty {
                terminal.draw(|frame| ui::render(frame, app))?;
                dirty = false;
                last_anim_draw = std::time::Instant::now();
                last_blink = app.cursor_blink_visible();
            }

            if app.take_bg_wakeup() {
                dirty = true;
                continue;
            }

            let timeout = if anim_running {
                Duration::from_millis(80)
            } else if app.has_blinking_cursor() {
                Duration::from_millis(120)
            } else {
                Duration::from_millis(250)
            };

            let has_event = match event::poll(timeout) {
                Ok(ready) => ready,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            };
            if has_event {
                loop {
                    if TERMINATE_REQUESTED.load(Ordering::Relaxed) {
                        app.should_quit = true;
                        break;
                    }
                    let ev = match event::read() {
                        Ok(ev) => ev,
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => break,
                        Err(err) => return Err(err),
                    };
                    match ev {
                        Event::Key(key) if key.kind == KeyEventKind::Press => {
                            handle_key(app, key);
                            dirty = true;
                        }
                        Event::Mouse(mouse) => {
                            if !matches!(mouse.kind, MouseEventKind::Moved) {
                                handle_mouse(app, mouse);
                                dirty = true;
                            }
                        }
                        Event::Paste(pasted) => {
                            handle_paste(app, &pasted);
                            dirty = true;
                        }
                        Event::Resize(cols, rows) => {
                            app.on_terminal_resized(cols, rows, true);
                            dirty = true;
                        }
                        Event::FocusGained | Event::FocusLost => {
                            dirty = true;
                        }
                        _ => {}
                    }
                    if app.should_quit {
                        break;
                    }
                    match event::poll(Duration::ZERO) {
                        Ok(true) => continue,
                        Ok(false) => break,
                        Err(err) if err.kind() == io::ErrorKind::Interrupted => break,
                        Err(err) => return Err(err),
                    }
                }
            }
        }
        Ok(())
    })();

    app.cancel_all_active_turns();

    if let Ok(s) = terminal.size() {
        app.on_terminal_resized(s.width, s.height, true);
    }
    let _ = sessions::save_window_dimensions(app.window_dims);
    app.persist_active_session_if(true);
    if TERMINATE_REQUESTED.load(Ordering::Relaxed) {
        return Ok(());
    }
    loop_result
}

fn handle_paste(app: &mut App, pasted: &str) {
    match &mut app.modal {
        ModalState::RenameSession { input, .. } | ModalState::EditOutlineItem { input, .. } => {
            for ch in pasted.chars().filter(|c| *c != '\r' && *c != '\n') {
                input.insert_char(ch);
            }
            app.note_user_input();
        }
        ModalState::AddWorkspace { input, error }
        | ModalState::RenameArtifact { input, error, .. }
        | ModalState::CreateArchiveFolder { input, error, .. }
        | ModalState::RenameArchiveFolder { input, error, .. } => {
            for ch in pasted.chars().filter(|c| *c != '\r' && *c != '\n') {
                input.insert_char(ch);
            }
            *error = None;
            app.note_user_input();
        }
        ModalState::FilePicker { filter, .. } => {
            for ch in pasted.chars().filter(|c| *c != '\r' && *c != '\n') {
                filter.insert_char(ch);
            }
            app.update_file_picker_filter();
            app.note_user_input();
        }
        ModalState::AgentQuestion { .. } => {
            if let Some(pq) = app.active_agent_question_mut()
                && pq.editing_custom
                && let Some(buf) = pq.custom_inputs.get_mut(pq.current_q)
            {
                for ch in pasted.chars().filter(|c| *c != '\r' && *c != '\n') {
                    buf.insert_char(ch);
                }
                app.note_user_input();
            }
        }
        ModalState::None if app.sidebar_search_active => {
            for ch in pasted.chars().filter(|c| *c != '\r' && *c != '\n') {
                app.sidebar_search_query.insert_char(ch);
            }
            app.rebuild_sidebar_tree();
            app.note_user_input();
        }
        ModalState::None => {
            app.paste_into_composer(pasted);
        }
        _ => {}
    }
}

fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    handle_mouse_with_persistence(app, mouse, true);
}

fn handle_mouse_with_persistence(app: &mut App, mouse: MouseEvent, persist: bool) {
    match mouse.kind {
        // Mouse wheel scrolls hovered panel when no modal is open;
        // inside Settings / FilePicker it steps selection while background stays inert.
        MouseEventKind::ScrollUp => {
            if matches!(app.modal, ModalState::None) {
                if rect_contains(app.hits.slash_popup_area, mouse.column, mouse.row) {
                    let _ = app.step_slash_selection(-1);
                } else if rect_contains(app.hits.token_stats_panel_rect, mouse.column, mouse.row) {
                    if app.token_stats_tab == crate::app::TokenStatsTab::Heatmap {
                        app.step_heatmap_month(-1);
                    } else {
                        app.scroll_token_stats_up(2);
                    }
                } else if rect_contains(app.hits.btw_drawer_rect, mouse.column, mouse.row) {
                    app.scroll_btw(-2);
                } else if rect_contains(app.hits.outline_inner, mouse.column, mouse.row) {
                    app.scroll_outline_up(2);
                } else if rect_contains(app.hits.files_inner, mouse.column, mouse.row) {
                    app.scroll_files_up(2);
                } else if rect_contains(app.hits.todo_panel_rect, mouse.column, mouse.row) {
                    app.scroll_todo_up(2);
                } else if rect_contains(app.hits.sidebar_archive_list, mouse.column, mouse.row) {
                    app.scroll_archive_up(2);
                } else if rect_contains(app.hits.sidebar_inner, mouse.column, mouse.row) {
                    app.scroll_sidebar_up(2);
                } else {
                    app.scroll_chat_up(3);
                }
            } else if let ModalState::Settings { tab, .. } = &app.modal
                && rect_contains(app.hits.center_modal_area, mouse.column, mouse.row)
            {
                match tab {
                    SettingsTab::Font => app.step_settings_font_family(-1, persist),
                    SettingsTab::Theme => app.step_settings_theme(-1, persist),
                    SettingsTab::Help => app.scroll_help(-2),
                    SettingsTab::Model => {}
                }
            } else if matches!(app.modal, ModalState::GlobalConfigDoc { .. })
                && rect_contains(app.hits.center_modal_area, mouse.column, mouse.row)
            {
                if rect_contains(app.hits.modal_left_pane_rect, mouse.column, mouse.row) {
                    app.step_doc_outline_section(-1);
                } else {
                    app.scroll_active_modal(-2);
                }
            } else if matches!(app.modal, ModalState::SkillsCatalog { .. })
                && rect_contains(app.hits.center_modal_area, mouse.column, mouse.row)
            {
                if rect_contains(app.hits.modal_left_pane_rect, mouse.column, mouse.row) {
                    app.step_skills_group(-1);
                } else {
                    app.scroll_active_modal(-2);
                }
            } else if matches!(app.modal, ModalState::Btw)
                && rect_contains(app.hits.center_modal_area, mouse.column, mouse.row)
            {
                app.scroll_btw(-2);
            } else if matches!(app.modal, ModalState::FilePicker { .. })
                && rect_contains(app.hits.file_picker_area, mouse.column, mouse.row)
            {
                let vis_h = app
                    .hits
                    .file_picker_list_inner
                    .map(|r| r.height as usize)
                    .unwrap_or(10);
                app.step_file_picker(-1, vis_h);
            }
        }
        MouseEventKind::ScrollDown => {
            if matches!(app.modal, ModalState::None) {
                if rect_contains(app.hits.slash_popup_area, mouse.column, mouse.row) {
                    let _ = app.step_slash_selection(1);
                } else if rect_contains(app.hits.token_stats_panel_rect, mouse.column, mouse.row) {
                    if app.token_stats_tab == crate::app::TokenStatsTab::Heatmap {
                        app.step_heatmap_month(1);
                    } else {
                        app.scroll_token_stats_down(2);
                    }
                } else if rect_contains(app.hits.btw_drawer_rect, mouse.column, mouse.row) {
                    app.scroll_btw(2);
                } else if let Some(r) = app.hits.outline_inner
                    && rect_contains(Some(r), mouse.column, mouse.row)
                {
                    app.scroll_outline_down(2, r.height as usize);
                } else if let Some(r) = app.hits.files_inner
                    && rect_contains(Some(r), mouse.column, mouse.row)
                {
                    app.scroll_files_down(2, r.height as usize);
                } else if rect_contains(app.hits.todo_panel_rect, mouse.column, mouse.row) {
                    app.scroll_todo_down(2);
                } else if let Some(r) = app.hits.sidebar_archive_list
                    && rect_contains(Some(r), mouse.column, mouse.row)
                {
                    app.scroll_archive_down(2, r.height as usize);
                } else if let Some(sb) = app.hits.sidebar_inner
                    && rect_contains(Some(sb), mouse.column, mouse.row)
                {
                    app.scroll_sidebar_down(2, sb.height as usize);
                } else {
                    app.scroll_chat_down(3);
                }
            } else if let ModalState::Settings { tab, .. } = &app.modal
                && rect_contains(app.hits.center_modal_area, mouse.column, mouse.row)
            {
                match tab {
                    SettingsTab::Font => app.step_settings_font_family(1, persist),
                    SettingsTab::Theme => app.step_settings_theme(1, persist),
                    SettingsTab::Help => app.scroll_help(2),
                    SettingsTab::Model => {}
                }
            } else if matches!(app.modal, ModalState::GlobalConfigDoc { .. })
                && rect_contains(app.hits.center_modal_area, mouse.column, mouse.row)
            {
                if rect_contains(app.hits.modal_left_pane_rect, mouse.column, mouse.row) {
                    app.step_doc_outline_section(1);
                } else {
                    app.scroll_active_modal(2);
                }
            } else if matches!(app.modal, ModalState::SkillsCatalog { .. })
                && rect_contains(app.hits.center_modal_area, mouse.column, mouse.row)
            {
                if rect_contains(app.hits.modal_left_pane_rect, mouse.column, mouse.row) {
                    app.step_skills_group(1);
                } else {
                    app.scroll_active_modal(2);
                }
            } else if matches!(app.modal, ModalState::Btw)
                && rect_contains(app.hits.center_modal_area, mouse.column, mouse.row)
            {
                app.scroll_btw(2);
            } else if matches!(app.modal, ModalState::FilePicker { .. })
                && rect_contains(app.hits.file_picker_area, mouse.column, mouse.row)
            {
                let vis_h = app
                    .hits
                    .file_picker_list_inner
                    .map(|r| r.height as usize)
                    .unwrap_or(10);
                app.step_file_picker(1, vis_h);
            }
        }
        // Right-click:
        // - on Right Files panel -> opens RightFileContextMenu (Rename for artifacts / OpenDirectory)
        // - on WorkspaceHeader   -> opens WorkspaceContextMenu
        // - on SessionLeaf       -> opens SessionContextMenu
        MouseEventKind::Down(MouseButton::Right) => {
            let x = mouse.column;
            let y = mouse.row;
            let can_open_context = matches!(
                app.modal,
                ModalState::None
                    | ModalState::RightFileContextMenu { .. }
                    | ModalState::WorkspaceContextMenu { .. }
                    | ModalState::SidebarFilterMenu { .. }
                    | ModalState::SessionContextMenu { .. }
                    | ModalState::ArchiveHeaderContextMenu { .. }
                    | ModalState::ArchiveFolderContextMenu { .. }
                    | ModalState::MoveArchiveSessionMenu { .. }
                    | ModalState::TodoContextMenu { .. }
                    | ModalState::ComposerContextMenu { .. }
                    | ModalState::OutlineContextMenu { .. }
            );
            if can_open_context && rect_contains(app.hits.composer_editor_rect, x, y) {
                app.open_composer_context_menu(x, y);
                return;
            }
            if can_open_context
                && let Some(outline_rect) = app.hits.outline_inner
                && rect_contains(Some(outline_rect), x, y)
            {
                let row_idx = (y - outline_rect.y) as usize;
                let _ = app.open_outline_context_menu(row_idx, x, y);
                return;
            }
            if can_open_context
                && let Some(files_rect) = app.hits.files_inner
                && rect_contains(Some(files_rect), x, y)
            {
                let row_idx = (y - files_rect.y) as usize;
                let _ = app.open_right_file_context_menu(row_idx, x, y);
                return;
            }
            if matches!(app.left_bottom_tab, LeftBottomTab::Todo)
                && can_open_context
                && let Some(hit) = app
                    .hits
                    .todo_row_hits
                    .iter()
                    .find(|hit| rect_contains(Some(hit.row_rect), x, y))
                    .copied()
            {
                let _ = app.open_todo_context_menu(hit.todo_id, x, y);
                return;
            }
            if can_open_context {
                if let Some(sb) = app.hits.sidebar_inner
                    && rect_contains(Some(sb), x, y)
                {
                    let row_idx = app.sidebar_scroll_offset + (y - sb.y) as usize;
                    match app.sidebar_tree_rows.get(row_idx).cloned() {
                        Some(SidebarTreeRow::WorkspaceHeader {
                            workspace, label, ..
                        }) => {
                            app.open_workspace_context_menu(workspace, label, x, y);
                        }
                        Some(
                            SidebarTreeRow::SessionLeaf { session_idx, .. }
                            | SidebarTreeRow::FlatSession { session_idx, .. },
                        ) => {
                            app.open_session_context_menu(session_idx, x, y);
                        }
                        None => {}
                    }
                } else if rect_contains(app.hits.sidebar_archive_header, x, y) {
                    app.open_archive_header_context_menu(x, y);
                } else if let Some(arch_rect) = app.hits.sidebar_archive_list
                    && rect_contains(Some(arch_rect), x, y)
                {
                    let idx_in_arch = app.archive_scroll_offset + (y - arch_rect.y) as usize;
                    match app.archive_tree_rows.get(idx_in_arch).cloned() {
                        Some(ArchiveTreeRow::FolderHeader { folder_name, .. }) => {
                            app.open_archive_folder_context_menu(folder_name, x, y);
                        }
                        Some(ArchiveTreeRow::SessionLeaf { session_idx, .. }) => {
                            app.open_session_context_menu(session_idx, x, y);
                        }
                        None => {}
                    }
                }
            }
        }
        // Dragging on font size slider, outline/TODO scrollbar, or inside center conversation!
        MouseEventKind::Drag(MouseButton::Left) => {
            if matches!(
                app.modal,
                ModalState::Settings {
                    tab: SettingsTab::Font,
                    ..
                }
            ) && app.font_slider_dragging
            {
                if let Some(track) = app.hits.settings_font_slider_track {
                    app.set_font_size_from_slider_x(track, mouse.column, persist);
                }
            } else if matches!(
                app.modal,
                ModalState::GlobalConfigDoc { .. } | ModalState::SkillsCatalog { .. }
            ) && app.modal_scrollbar_dragging
            {
                if let Some(sb_rect) = app.hits.modal_body_scrollbar {
                    app.set_active_modal_scroll_from_scrollbar(sb_rect, mouse.row);
                }
            } else if matches!(app.modal, ModalState::None) {
                if app.token_stats_scrollbar_dragging
                    && let Some(sb_rect) = app.hits.token_stats_scrollbar
                {
                    app.set_token_stats_scroll_from_scrollbar(sb_rect, mouse.row);
                } else if app.outline_scrollbar_dragging
                    && let Some(sb_rect) = app.hits.outline_scrollbar
                {
                    app.set_outline_scroll_from_scrollbar(
                        sb_rect,
                        mouse.row,
                        sb_rect.height as usize,
                    );
                } else if app.todo_scrollbar_dragging
                    && let Some(sb_rect) = app.hits.todo_scrollbar
                {
                    app.set_todo_scroll_from_scrollbar(sb_rect, mouse.row);
                } else if app.btw_scrollbar_dragging
                    && let Some(sb_rect) = app.hits.btw_drawer_scrollbar
                {
                    app.set_btw_scroll_from_scrollbar(sb_rect, mouse.row);
                } else if app.composer_selection.is_some_and(|s| s.dragging)
                    && let Some(ed_rect) = app.hits.composer_editor_rect
                {
                    app.update_composer_selection_at(ed_rect, mouse.column, mouse.row);
                } else if let Some(chat_rect) = app.hits.chat_inner {
                    app.update_chat_selection(chat_rect, mouse.column, mouse.row);
                }
            }
        }
        // Releasing left mouse button finishes font slider / scrollbar drag or chat/composer text selection!
        MouseEventKind::Up(MouseButton::Left) => {
            app.font_slider_dragging = false;
            app.modal_scrollbar_dragging = false;
            app.token_stats_scrollbar_dragging = false;
            app.outline_scrollbar_dragging = false;
            app.todo_scrollbar_dragging = false;
            app.btw_scrollbar_dragging = false;
            if matches!(app.modal, ModalState::None)
                && app.composer_selection.is_some_and(|s| s.dragging)
            {
                app.finish_composer_selection();
            }
            if matches!(app.modal, ModalState::None)
                && app.chat_selection.is_some_and(|s| s.dragging)
            {
                let _ = app.finish_chat_selection(persist);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            let x = mouse.column;
            let y = mouse.row;

            match &app.modal {
                ModalState::RenameSession { .. } => {
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        app.confirm_rename_modal();
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::ConfirmDeleteSession { .. } => {
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        app.confirm_delete_modal(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::AddWorkspace { .. } => {
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        let _ = app.confirm_add_workspace_modal(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::RenameArtifact { .. } => {
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        let _ = app.confirm_rename_artifact_modal(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::CreateArchiveFolder { .. } => {
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        let _ = app.confirm_create_archive_folder_modal(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::RenameArchiveFolder { .. } => {
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        let _ = app.confirm_rename_archive_folder_modal(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::FilePicker { .. } => {
                    if let Some(list_rect) = app.hits.file_picker_list_inner
                        && rect_contains(Some(list_rect), x, y)
                    {
                        let row = (y - list_rect.y) as usize;
                        let _ = app.confirm_file_picker_visual_row(row);
                    } else if !rect_contains(app.hits.file_picker_area, x, y) {
                        app.cancel_file_picker();
                    }
                }
                ModalState::Settings {
                    tab,
                    catalog,
                    family_idx,
                    tier_indices,
                    ..
                } => {
                    if rect_contains(app.hits.settings_update_agy_btn, x, y) {
                        let _ = app.trigger_agy_update();
                        return;
                    }
                    if let Some((_, target_tab)) = app
                        .hits
                        .settings_tab_btns
                        .iter()
                        .copied()
                        .find(|(r, _)| rect_contains(Some(*r), x, y))
                    {
                        app.switch_settings_tab(target_tab);
                        return;
                    }

                    match *tab {
                        SettingsTab::Font => {
                            if let Some(track) = app.hits.settings_font_slider_track
                                && rect_contains(Some(track), x, y)
                            {
                                app.font_slider_dragging = true;
                                app.set_font_size_from_slider_x(track, x, persist);
                                return;
                            }
                            if let Some((_, sz)) = app
                                .hits
                                .settings_font_size_pills
                                .iter()
                                .copied()
                                .find(|(r, _)| rect_contains(Some(*r), x, y))
                            {
                                app.select_font_size(sz, persist);
                                return;
                            }
                            if let Some((_, idx)) = app
                                .hits
                                .settings_font_rows
                                .iter()
                                .copied()
                                .find(|(r, _)| rect_contains(Some(*r), x, y))
                            {
                                app.select_font_index(idx, persist);
                                return;
                            }
                        }
                        SettingsTab::Theme => {
                            if let Some((_, idx)) = app
                                .hits
                                .settings_theme_rows
                                .iter()
                                .copied()
                                .find(|(r, _)| rect_contains(Some(*r), x, y))
                            {
                                app.select_theme_index(idx, persist);
                                return;
                            }
                        }
                        SettingsTab::Help => {
                            if rect_contains(app.hits.settings_help_tips_toggle, x, y) {
                                app.toggle_help_tips(persist);
                                return;
                            }
                        }
                        SettingsTab::Model => {
                            if rect_contains(app.hits.orch_planner_prev_btn, x, y) {
                                let cat = catalog.clone();
                                app.step_orchestrator_role_family(true, -1, &cat, persist);
                                return;
                            }
                            if rect_contains(app.hits.orch_planner_next_btn, x, y) {
                                let cat = catalog.clone();
                                app.step_orchestrator_role_family(true, 1, &cat, persist);
                                return;
                            }
                            if let Some((_, full_model)) = app
                                .hits
                                .orch_planner_tier_pills
                                .iter()
                                .find(|(r, _)| rect_contains(Some(*r), x, y))
                                .cloned()
                            {
                                app.set_orchestrator_planner_model(full_model, persist);
                                return;
                            }
                            if rect_contains(app.hits.orch_executor_prev_btn, x, y) {
                                let cat = catalog.clone();
                                app.step_orchestrator_role_family(false, -1, &cat, persist);
                                return;
                            }
                            if rect_contains(app.hits.orch_executor_next_btn, x, y) {
                                let cat = catalog.clone();
                                app.step_orchestrator_role_family(false, 1, &cat, persist);
                                return;
                            }
                            if let Some((_, full_model)) = app
                                .hits
                                .orch_executor_tier_pills
                                .iter()
                                .find(|(r, _)| rect_contains(Some(*r), x, y))
                                .cloned()
                            {
                                app.set_orchestrator_executor_model(full_model, persist);
                                return;
                            }
                            if let Some((_, f_idx, t_idx)) = app
                                .hits
                                .model_tier_pills
                                .iter()
                                .copied()
                                .find(|(r, _, _)| rect_contains(Some(*r), x, y))
                            {
                                let is_orch = catalog
                                    .get(f_idx)
                                    .is_some_and(|s| s.family.eq_ignore_ascii_case("Orchestrator"));
                                if is_orch {
                                    let variant = catalog[f_idx].tier_label(t_idx).to_string();
                                    let chosen = catalog[f_idx].compose_name(t_idx);
                                    let cat = catalog.clone();
                                    if let ModalState::Settings {
                                        family_idx,
                                        tier_indices,
                                        ..
                                    } = &mut app.modal
                                    {
                                        *family_idx = f_idx;
                                        if let Some(slot) = tier_indices.get_mut(f_idx) {
                                            *slot = t_idx;
                                        }
                                    }
                                    app.sync_orchestrator_planner_from_variant(
                                        &variant, &cat, persist,
                                    );
                                    app.apply_model(chosen, persist);
                                } else if let Some(chosen) =
                                    catalog.get(f_idx).map(|s| s.compose_name(t_idx))
                                {
                                    app.apply_model(chosen, persist);
                                    app.close_modal();
                                }
                                return;
                            }
                            if let Some(rows_rect) = app.hits.model_family_rows_inner
                                && rect_contains(Some(rows_rect), x, y)
                            {
                                let clicked_fam =
                                    app.hits.model_family_scroll + (y - rows_rect.y) as usize;
                                if let Some(spec) = catalog.get(clicked_fam) {
                                    let is_orch = spec.family.eq_ignore_ascii_case("Orchestrator");
                                    if (!spec.has_multi_tiers || clicked_fam == *family_idx)
                                        && !is_orch
                                    {
                                        let t_idx =
                                            tier_indices.get(clicked_fam).copied().unwrap_or(0);
                                        let chosen = spec.compose_name(t_idx);
                                        app.apply_model(chosen, persist);
                                        app.close_modal();
                                    } else if let ModalState::Settings { family_idx, .. } =
                                        &mut app.modal
                                    {
                                        *family_idx = clicked_fam;
                                    }
                                }
                                return;
                            }
                        }
                    }

                    let clicked_top_close =
                        clicked_modal_top_close(app.hits.center_modal_area, 36, x, y);
                    if rect_contains(app.hits.modal_cancel_btn, x, y) || clicked_top_close {
                        app.close_modal();
                    }
                }
                ModalState::McpPlaceholder => {
                    let clicked_top_close =
                        clicked_modal_top_close(app.hits.center_modal_area, 36, x, y);
                    if rect_contains(app.hits.modal_cancel_btn, x, y) || clicked_top_close {
                        app.close_modal();
                    }
                }
                ModalState::Btw => {
                    let clicked_top_close =
                        clicked_modal_top_close(app.hits.center_modal_area, 36, x, y);
                    if rect_contains(app.hits.btw_copy_btn, x, y) {
                        let _ = app.copy_btw_answer(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) || clicked_top_close {
                        app.close_btw_modal();
                    }
                }
                ModalState::GlobalConfigDoc { .. } => {
                    let clicked_top_close =
                        clicked_modal_top_close(app.hits.center_modal_area, 36, x, y);
                    if let Some((_, sec_idx)) = app
                        .hits
                        .modal_left_rows
                        .iter()
                        .copied()
                        .find(|(r, _)| rect_contains(Some(*r), x, y))
                    {
                        app.select_doc_outline_section(sec_idx);
                    } else if let Some(sb_rect) = app.hits.modal_body_scrollbar
                        && rect_contains(Some(sb_rect), x, y)
                    {
                        app.modal_scrollbar_dragging = true;
                        app.set_active_modal_scroll_from_scrollbar(sb_rect, y);
                    } else if rect_contains(app.hits.modal_primary_btn, x, y) {
                        let _ = app.open_global_config_doc_in_editor(persist);
                    } else if rect_contains(app.hits.modal_secondary_btn, x, y) {
                        let _ = app.reload_global_config_doc(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) || clicked_top_close {
                        app.close_modal();
                    }
                }
                ModalState::SkillsCatalog { .. } => {
                    let clicked_top_close =
                        clicked_modal_top_close(app.hits.center_modal_area, 36, x, y);
                    if let Some((_, tab)) = app
                        .hits
                        .skills_tab_btns
                        .iter()
                        .copied()
                        .find(|(r, _)| rect_contains(Some(*r), x, y))
                    {
                        app.switch_skills_filter_tab(tab);
                    } else if let Some((_, group_idx)) = app
                        .hits
                        .modal_left_rows
                        .iter()
                        .copied()
                        .find(|(r, _)| rect_contains(Some(*r), x, y))
                    {
                        app.select_skills_group(group_idx);
                    } else if let Some(sb_rect) = app.hits.modal_body_scrollbar
                        && rect_contains(Some(sb_rect), x, y)
                    {
                        app.modal_scrollbar_dragging = true;
                        app.set_active_modal_scroll_from_scrollbar(sb_rect, y);
                    } else if rect_contains(app.hits.modal_primary_btn, x, y) {
                        let _ = app.open_skills_dir_from_modal(persist);
                    } else if rect_contains(app.hits.modal_secondary_btn, x, y) {
                        let _ = app.reload_skills_catalog_modal(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) || clicked_top_close {
                        app.close_modal();
                    }
                }
                ModalState::ConfirmQuit => {
                    let clicked_top_close =
                        clicked_modal_top_close(app.hits.center_modal_area, 36, x, y);
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        app.should_quit = true;
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) || clicked_top_close {
                        app.close_modal();
                    }
                }
                ModalState::WorkspaceContextMenu {
                    workspace, items, ..
                } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(action) = items.get(idx).copied() {
                            let ws = workspace.clone();
                            app.close_modal();
                            app.execute_workspace_menu_action(&ws, action, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::SessionContextMenu {
                    session_id,
                    session_title,
                    anchor_x,
                    anchor_y,
                    items,
                    ..
                } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(action) = items.get(idx).copied() {
                            let sid = session_id.clone();
                            let stitle = session_title.clone();
                            let anchor = (*anchor_x, *anchor_y);
                            app.close_modal();
                            app.execute_session_menu_action(sid, stitle, action, anchor, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::ArchiveHeaderContextMenu { items, .. } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(action) = items.get(idx).copied() {
                            app.close_modal();
                            app.execute_archive_header_menu_action(action);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::ArchiveFolderContextMenu {
                    folder_name, items, ..
                } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(action) = items.get(idx).copied() {
                            let fname = folder_name.clone();
                            app.close_modal();
                            app.execute_archive_folder_menu_action(fname, action, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::MoveArchiveSessionMenu {
                    session_id, items, ..
                } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(target) = items.get(idx).cloned() {
                            let sid = session_id.clone();
                            app.close_modal();
                            app.execute_move_archive_session_target(sid, target, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::RightFileContextMenu {
                    file_idx, items, ..
                } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(action) = items.get(idx).copied() {
                            let f_idx = *file_idx;
                            app.close_modal();
                            let _ = app.execute_right_file_menu_action(f_idx, action, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::TodoContextMenu { todo_id, items, .. } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(action) = items.get(idx).copied() {
                            let id = *todo_id;
                            app.close_modal();
                            app.execute_todo_menu_action(id, action, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::ComposerContextMenu { items, .. } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(action) = items.get(idx).copied() {
                            app.close_modal();
                            app.execute_composer_menu_action(action, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::SidebarFilterMenu { .. } => {
                    if rect_contains(app.hits.sidebar_filter_btn, x, y) {
                        app.close_modal();
                    } else if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(&filter) = SidebarSessionFilter::ALL_ITEMS.get(idx) {
                            app.close_modal();
                            app.set_sidebar_filter(filter);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::OutlineContextMenu {
                    turn_idx, items, ..
                } => {
                    if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if let Some(action) = items.get(idx).copied() {
                            let t_idx = *turn_idx;
                            app.close_modal();
                            app.execute_outline_menu_action(t_idx, action, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::EditOutlineItem { .. } => {
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        let _ = app.confirm_edit_outline_modal(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::AgentQuestion { .. } => {
                    let clicked_top_close =
                        clicked_modal_top_close(app.hits.center_modal_area, 36, x, y);
                    if let Some((_, q_idx)) = app
                        .hits
                        .agent_question_tab_btns
                        .iter()
                        .copied()
                        .find(|(r, _)| rect_contains(Some(*r), x, y))
                    {
                        app.agent_question_switch_tab(q_idx);
                    } else if let Some((_, row_idx)) = app
                        .hits
                        .agent_question_option_rows
                        .iter()
                        .copied()
                        .find(|(r, _)| rect_contains(Some(*r), x, y))
                    {
                        app.agent_question_toggle_or_select_row(row_idx);
                    } else if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        let _ = app.agent_question_confirm_or_advance();
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) || clicked_top_close {
                        app.agent_question_cancel();
                    }
                }
                ModalState::None => {
                    if !rect_contains(app.hits.composer_rect, x, y) {
                        app.clear_composer_selection();
                    }
                    if let Some((_, idx)) = app
                        .hits
                        .slash_suggestion_rows
                        .iter()
                        .find(|(r, _)| rect_contains(Some(*r), x, y))
                        .copied()
                    {
                        app.chat_selection = None;
                        app.click_slash_suggestion(idx, persist);
                    } else if rect_contains(app.hits.slash_popup_area, x, y) {
                        app.chat_selection = None;
                    } else if rect_contains(app.hits.quit_btn, x, y) {
                        app.open_quit_confirm();
                    } else if rect_contains(app.hits.maximize_btn, x, y) {
                        app.trigger_window_toggle_maximize(persist);
                    } else if rect_contains(app.hits.minimize_btn, x, y) {
                        app.trigger_window_minimize(persist);
                    } else if rect_contains(app.hits.settings_btn, x, y) {
                        app.open_settings_modal();
                    } else if rect_contains(app.hits.cli_btn, x, y) {
                        app.chat_selection = None;
                        let _ = app.open_active_session_in_cli(persist);
                    } else if rect_contains(app.hits.stop_turn_btn, x, y) {
                        app.chat_selection = None;
                        let _ = app.cancel_active_turn(true);
                    } else if let Some((_, raw_text, label)) = app
                        .hits
                        .chat_copy_buttons
                        .iter()
                        .find(|(r, _, _)| rect_contains(Some(*r), x, y))
                        .cloned()
                    {
                        app.chat_selection = None;
                        app.copy_snippet(&raw_text, label, persist);
                    } else if let Some(chat_rect) = app.hits.chat_inner
                        && rect_contains(Some(chat_rect), x, y)
                    {
                        app.sidebar_search_active = false;
                        app.begin_chat_selection(chat_rect, x, y);
                    } else {
                        app.chat_selection = None;
                        if rect_contains(app.hits.sidebar_search_btn, x, y) {
                            app.toggle_sidebar_search();
                        } else if rect_contains(app.hits.add_workspace_btn, x, y) {
                            app.sidebar_search_active = false;
                            app.open_add_workspace_modal();
                        } else if let Some(fbtn) = app.hits.sidebar_filter_btn
                            && rect_contains(Some(fbtn), x, y)
                        {
                            app.open_sidebar_filter_menu(
                                fbtn.right().saturating_sub(21),
                                fbtn.y.saturating_add(1),
                            );
                        } else if rect_contains(app.hits.sidebar_filter_clear_btn, x, y)
                            || rect_contains(app.hits.sidebar_filter_show_all_btn, x, y)
                        {
                            app.set_sidebar_filter(SidebarSessionFilter::All);
                        } else if rect_contains(app.hits.toggle_all_workspaces_btn, x, y) {
                            app.sidebar_search_active = false;
                            app.toggle_all_workspaces_collapse();
                        } else if rect_contains(app.hits.left_bottom_todo_tab, x, y) {
                            app.switch_left_bottom_tab(LeftBottomTab::Todo);
                        } else if rect_contains(app.hits.left_bottom_fx_tab, x, y) {
                            app.switch_left_bottom_tab(LeftBottomTab::FxRates);
                        } else if rect_contains(app.hits.left_bottom_schedules_tab, x, y) {
                            app.switch_left_bottom_tab(LeftBottomTab::Schedules);
                        } else if rect_contains(app.hits.top_config_rules_row, x, y) {
                            let _ =
                                app.open_top_config_item(crate::app::TopConfigItem::Rules, persist);
                        } else if rect_contains(app.hits.top_config_skills_row, x, y) {
                            let _ = app
                                .open_top_config_item(crate::app::TopConfigItem::Skills, persist);
                        } else if rect_contains(app.hits.top_config_mcp_row, x, y) {
                            let _ =
                                app.open_top_config_item(crate::app::TopConfigItem::Mcp, persist);
                        } else if rect_contains(app.hits.top_config_about_me_row, x, y) {
                            let _ = app
                                .open_top_config_item(crate::app::TopConfigItem::AboutMe, persist);
                        } else if let Some((_, stats_tab)) = app
                            .hits
                            .token_stats_tab_btns
                            .iter()
                            .copied()
                            .find(|(r, _)| rect_contains(Some(*r), x, y))
                        {
                            app.switch_token_stats_tab(stats_tab);
                        } else if rect_contains(app.hits.heatmap_prev_month_btn, x, y) {
                            app.step_heatmap_month(-1);
                        } else if rect_contains(app.hits.heatmap_next_month_btn, x, y) {
                            app.step_heatmap_month(1);
                        } else if let Some(sb_rect) = app.hits.token_stats_scrollbar
                            && rect_contains(Some(sb_rect), x, y)
                        {
                            app.token_stats_scrollbar_dragging = true;
                            app.set_token_stats_scroll_from_scrollbar(sb_rect, y);
                        } else if rect_contains(app.hits.btw_close_btn, x, y) {
                            app.close_btw_drawer();
                        } else if rect_contains(app.hits.btw_expand_btn, x, y) {
                            app.expand_btw_drawer();
                        } else if rect_contains(app.hits.btw_copy_btn, x, y) {
                            let _ = app.copy_btw_answer(persist);
                        } else if let Some(sb_rect) = app.hits.btw_drawer_scrollbar
                            && rect_contains(Some(sb_rect), x, y)
                        {
                            app.btw_scrollbar_dragging = true;
                            app.set_btw_scroll_from_scrollbar(sb_rect, y);
                        } else if rect_contains(app.hits.right_outline_tab, x, y) {
                            app.switch_right_sidebar_tab(RightSidebarTab::Outline);
                        } else if rect_contains(app.hits.right_files_tab, x, y) {
                            app.switch_right_sidebar_tab(RightSidebarTab::Files);
                        } else if let Some(sb_rect) = app.hits.todo_scrollbar
                            && rect_contains(Some(sb_rect), x, y)
                        {
                            app.todo_scrollbar_dragging = true;
                            app.set_todo_scroll_from_scrollbar(sb_rect, y);
                        } else if let Some(hit) = app
                            .hits
                            .todo_row_hits
                            .iter()
                            .find(|hit| rect_contains(Some(hit.row_rect), x, y))
                            .copied()
                        {
                            if rect_contains(hit.checkbox_rect, x, y) {
                                let _ = app.toggle_todo_done(hit.todo_id, persist);
                            } else {
                                let _ = app.copy_todo_by_id(hit.todo_id, persist);
                            }
                        } else if let Some(sb) = app.hits.sidebar_inner
                            && rect_contains(Some(sb), x, y)
                        {
                            let row_idx = app.sidebar_scroll_offset + (y - sb.y) as usize;
                            if let Some(tree_row) = app.sidebar_tree_rows.get(row_idx).cloned() {
                                match tree_row {
                                    SidebarTreeRow::WorkspaceHeader { workspace, .. } => {
                                        app.toggle_workspace_collapse(&workspace);
                                    }
                                    SidebarTreeRow::SessionLeaf { session_idx, .. }
                                    | SidebarTreeRow::FlatSession { session_idx, .. } => {
                                        app.select_session_index(session_idx);
                                        app.persist_active_session_if(persist);
                                    }
                                }
                            }
                        } else if rect_contains(app.hits.sidebar_archive_add_folder_btn, x, y) {
                            app.open_create_archive_folder_modal(None);
                        } else if rect_contains(app.hits.sidebar_archive_header, x, y) {
                            app.toggle_archive_collapse();
                        } else if let Some(arch_rect) = app.hits.sidebar_archive_list
                            && rect_contains(Some(arch_rect), x, y)
                        {
                            let idx_in_arch =
                                app.archive_scroll_offset + (y - arch_rect.y) as usize;
                            match app.archive_tree_rows.get(idx_in_arch).cloned() {
                                Some(ArchiveTreeRow::FolderHeader { folder_name, .. }) => {
                                    app.toggle_archive_folder_collapse(&folder_name);
                                }
                                Some(ArchiveTreeRow::SessionLeaf { session_idx, .. }) => {
                                    app.select_session_index(session_idx);
                                    app.persist_active_session_if(persist);
                                }
                                None => {}
                            }
                        } else if let Some(sb_rect) = app.hits.outline_scrollbar
                            && rect_contains(Some(sb_rect), x, y)
                        {
                            app.outline_scrollbar_dragging = true;
                            app.set_outline_scroll_from_scrollbar(
                                sb_rect,
                                y,
                                sb_rect.height as usize,
                            );
                        } else if let Some((btn_rect, turn_idx)) = app.hits.outline_edit_btn
                            && rect_contains(Some(btn_rect), x, y)
                        {
                            let _ = app.open_edit_outline_modal(turn_idx);
                        } else if let Some(outline_rect) = app.hits.outline_inner
                            && rect_contains(Some(outline_rect), x, y)
                        {
                            let row = (y - outline_rect.y) as usize;
                            let _ = app.click_outline_row(row);
                        } else if rect_contains(app.hits.fx_invert_btn, x, y) {
                            app.toggle_fx_inverted();
                        } else if rect_contains(app.hits.fx_refresh_btn, x, y) {
                            app.request_live_fx_refresh(true);
                        } else if let Some(files_rect) = app.hits.files_inner
                            && rect_contains(Some(files_rect), x, y)
                        {
                            let row = (y - files_rect.y) as usize;
                            let _ = app.open_right_file_row(row, persist);
                        } else if rect_contains(app.hits.mode_btn, x, y) {
                            app.toggle_exec_mode();
                        } else if rect_contains(app.hits.model_btn, x, y) {
                            app.open_model_picker();
                        } else if rect_contains(app.hits.upload_file_btn, x, y) {
                            app.open_local_file_upload(persist);
                        } else if rect_contains(app.hits.composer_rect, x, y) {
                            app.sidebar_search_active = false;
                            if let Some(ed_rect) = app.hits.composer_editor_rect
                                && y >= ed_rect.y
                                && y < ed_rect.bottom()
                            {
                                let target_row =
                                    app.hits.composer_scroll_y + (y - ed_rect.y) as usize;
                                let text_start_x = ed_rect.x.saturating_add(2);
                                let rel_col = x.saturating_sub(text_start_x) as usize;
                                app.start_composer_selection_at(target_row, rel_col);
                            } else {
                                app.clear_composer_selection();
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn rect_contains(rect: Option<Rect>, x: u16, y: u16) -> bool {
    rect.is_some_and(|r| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
}

fn clicked_modal_top_close(area_opt: Option<Rect>, min_width: u16, x: u16, y: u16) -> bool {
    area_opt.is_some_and(|area| {
        area.width >= min_width
            && y == area.y
            && x >= area.right().saturating_sub(7)
            && x < area.right().saturating_sub(1)
    })
}

fn edit_single_line_buffer(buf: &mut InputBuffer, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Backspace => {
            buf.backspace();
            true
        }
        KeyCode::Delete => {
            buf.delete();
            true
        }
        KeyCode::Left => {
            buf.move_left();
            true
        }
        KeyCode::Right => {
            buf.move_right();
            true
        }
        KeyCode::Home => {
            buf.home();
            true
        }
        KeyCode::End => {
            buf.end();
            true
        }
        KeyCode::Char(c)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            buf.insert_char(c);
            true
        }
        _ => false,
    }
}

fn handle_key(app: &mut App, key: KeyEvent) {
    handle_key_with_persistence(app, key, true);
}

fn handle_key_with_persistence(app: &mut App, key: KeyEvent, persist: bool) {
    if matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
    {
        app.handle_ctrl_c_copy(persist);
        return;
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) && key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Right => {
                app.move_window_by(48, 0, persist);
                return;
            }
            KeyCode::Left => {
                app.move_window_by(-48, 0, persist);
                return;
            }
            KeyCode::Down => {
                app.move_window_by(0, 36, persist);
                return;
            }
            KeyCode::Up => {
                app.move_window_by(0, -36, persist);
                return;
            }
            _ => {}
        }
    }

    if key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT) {
        match key.code {
            KeyCode::Right => {
                app.adjust_window_dimensions(6, 0, persist);
                return;
            }
            KeyCode::Left => {
                app.adjust_window_dimensions(-6, 0, persist);
                return;
            }
            KeyCode::Down => {
                app.adjust_window_dimensions(0, 3, persist);
                return;
            }
            KeyCode::Up => {
                app.adjust_window_dimensions(0, -3, persist);
                return;
            }
            _ => {}
        }
    }

    match &mut app.modal {
        ModalState::RenameSession { input, .. } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter => app.confirm_rename_modal(),
                _ => {
                    if edit_single_line_buffer(input, key) {
                        app.note_user_input();
                    }
                }
            }
            return;
        }
        ModalState::EditOutlineItem { input, .. } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter => {
                    let _ = app.confirm_edit_outline_modal(persist);
                }
                _ => {
                    if edit_single_line_buffer(input, key) {
                        app.note_user_input();
                    }
                }
            }
            return;
        }
        ModalState::ConfirmDeleteSession { .. } => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => app.close_modal(),
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    app.confirm_delete_modal(persist);
                }
                _ => {}
            }
            return;
        }
        ModalState::AddWorkspace { input, error } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter => {
                    let _ = app.confirm_add_workspace_modal(persist);
                }
                _ => {
                    if edit_single_line_buffer(input, key) {
                        *error = None;
                        app.note_user_input();
                    }
                }
            }
            return;
        }
        ModalState::RenameArtifact { input, error, .. } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter => {
                    let _ = app.confirm_rename_artifact_modal(persist);
                }
                _ => {
                    if edit_single_line_buffer(input, key) {
                        *error = None;
                        app.note_user_input();
                    }
                }
            }
            return;
        }
        ModalState::CreateArchiveFolder { input, error, .. } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter => {
                    let _ = app.confirm_create_archive_folder_modal(persist);
                }
                _ => {
                    if edit_single_line_buffer(input, key) {
                        *error = None;
                        app.note_user_input();
                    }
                }
            }
            return;
        }
        ModalState::RenameArchiveFolder { input, error, .. } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter => {
                    let _ = app.confirm_rename_archive_folder_modal(persist);
                }
                _ => {
                    if edit_single_line_buffer(input, key) {
                        *error = None;
                        app.note_user_input();
                    }
                }
            }
            return;
        }
        ModalState::FilePicker { filter, .. } => {
            let vis_h = app
                .hits
                .file_picker_list_inner
                .map(|r| r.height as usize)
                .unwrap_or(10);
            match key.code {
                KeyCode::Esc => app.cancel_file_picker(),
                KeyCode::Enter | KeyCode::Tab => {
                    let _ = app.confirm_file_picker_selected();
                }
                KeyCode::Up => app.step_file_picker(-1, vis_h),
                KeyCode::Down => app.step_file_picker(1, vis_h),
                KeyCode::PageUp => app.step_file_picker(-(vis_h as isize), vis_h),
                KeyCode::PageDown => app.step_file_picker(vis_h as isize, vis_h),
                _ => {
                    if edit_single_line_buffer(filter, key) {
                        app.update_file_picker_filter();
                        app.note_user_input();
                    }
                }
            }
            return;
        }
        ModalState::Settings { tab, .. } => {
            let active_tab = *tab;
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::F(1) => {
                    if active_tab == SettingsTab::Help {
                        app.close_modal();
                    } else {
                        app.switch_settings_tab(SettingsTab::Help);
                    }
                }
                KeyCode::Tab => app.step_settings_tab(1),
                KeyCode::BackTab => app.step_settings_tab(-1),
                KeyCode::Char('1') => app.switch_settings_tab(SettingsTab::Font),
                KeyCode::Char('2') => app.switch_settings_tab(SettingsTab::Theme),
                KeyCode::Char('3') => app.switch_settings_tab(SettingsTab::Help),
                KeyCode::Char('4') => app.switch_settings_tab(SettingsTab::Model),
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    let _ = app.trigger_agy_update();
                }
                _ => match active_tab {
                    SettingsTab::Font => match key.code {
                        KeyCode::Up | KeyCode::Char('k') => {
                            app.step_settings_font_family(-1, persist)
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            app.step_settings_font_family(1, persist)
                        }
                        KeyCode::Left | KeyCode::Char('h') => {
                            app.step_settings_font_size(-1, persist)
                        }
                        KeyCode::Right | KeyCode::Char('l') => {
                            app.step_settings_font_size(1, persist)
                        }
                        KeyCode::Enter => app.close_modal(),
                        _ => {}
                    },
                    SettingsTab::Theme => match key.code {
                        KeyCode::Up | KeyCode::Char('k') => app.step_settings_theme(-1, persist),
                        KeyCode::Down | KeyCode::Char('j') => app.step_settings_theme(1, persist),
                        KeyCode::Enter => app.close_modal(),
                        _ => {}
                    },
                    SettingsTab::Help => match key.code {
                        KeyCode::Up | KeyCode::Char('k') => app.scroll_help(-1),
                        KeyCode::Down | KeyCode::Char('j') => app.scroll_help(1),
                        KeyCode::PageUp => app.scroll_help(-8),
                        KeyCode::PageDown => app.scroll_help(8),
                        KeyCode::Char(' ') => app.toggle_help_tips(persist),
                        KeyCode::Enter | KeyCode::Char('q') => app.close_modal(),
                        _ => {}
                    },
                    SettingsTab::Model => match key.code {
                        KeyCode::Up | KeyCode::Char('k') => app.step_model_picker_family(-1),
                        KeyCode::Down | KeyCode::Char('j') => app.step_model_picker_family(1),
                        KeyCode::Left | KeyCode::Char('h') => app.step_model_picker_tier(-1, false),
                        KeyCode::Right | KeyCode::Char('l') => app.step_model_picker_tier(1, false),
                        KeyCode::Enter => app.confirm_model_picker(persist),
                        _ => {}
                    },
                },
            }
            return;
        }
        ModalState::WorkspaceContextMenu {
            workspace,
            items,
            selected,
            ..
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = items.get(*selected).copied() {
                        let ws = workspace.clone();
                        app.close_modal();
                        app.execute_workspace_menu_action(&ws, act, persist);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::SessionContextMenu {
            session_id,
            session_title,
            anchor_x,
            anchor_y,
            items,
            selected,
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = items.get(*selected).copied() {
                        let sid = session_id.clone();
                        let stitle = session_title.clone();
                        let anchor = (*anchor_x, *anchor_y);
                        app.close_modal();
                        app.execute_session_menu_action(sid, stitle, act, anchor, persist);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::ArchiveHeaderContextMenu {
            items, selected, ..
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = items.get(*selected).copied() {
                        app.close_modal();
                        app.execute_archive_header_menu_action(act);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::ArchiveFolderContextMenu {
            folder_name,
            items,
            selected,
            ..
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = items.get(*selected).copied() {
                        let fname = folder_name.clone();
                        app.close_modal();
                        app.execute_archive_folder_menu_action(fname, act, persist);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::MoveArchiveSessionMenu {
            session_id,
            items,
            selected,
            ..
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(target) = items.get(*selected).cloned() {
                        let sid = session_id.clone();
                        app.close_modal();
                        app.execute_move_archive_session_target(sid, target, persist);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::RightFileContextMenu {
            file_idx,
            items,
            selected,
            ..
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = items.get(*selected).copied() {
                        let f_idx = *file_idx;
                        app.close_modal();
                        let _ = app.execute_right_file_menu_action(f_idx, act, persist);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::TodoContextMenu {
            todo_id,
            items,
            selected,
            ..
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = items.get(*selected).copied() {
                        let id = *todo_id;
                        app.close_modal();
                        app.execute_todo_menu_action(id, act, persist);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::ComposerContextMenu {
            items, selected, ..
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = items.get(*selected).copied() {
                        app.close_modal();
                        app.execute_composer_menu_action(act, persist);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::McpPlaceholder => {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                app.close_modal();
            }
            return;
        }
        ModalState::AgentQuestion { .. } => {
            let is_editing_custom = app
                .active_agent_question()
                .is_some_and(|pq| pq.editing_custom);
            if is_editing_custom {
                match key.code {
                    KeyCode::Esc => app.agent_question_cancel(),
                    KeyCode::Enter => {
                        let _ = app.agent_question_confirm_or_advance();
                    }
                    KeyCode::Up => app.agent_question_step_cursor(-1),
                    _ => {
                        let mut edited = false;
                        if let Some(pq) = app.active_agent_question_mut() {
                            let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
                            if let Some(buf) = pq.custom_inputs.get_mut(q) {
                                edited = edit_single_line_buffer(buf, key);
                            }
                        }
                        if edited {
                            app.note_user_input();
                        }
                    }
                }
            } else {
                match key.code {
                    KeyCode::Esc => app.agent_question_cancel(),
                    KeyCode::Up | KeyCode::Char('k') => app.agent_question_step_cursor(-1),
                    KeyCode::Down | KeyCode::Char('j') => app.agent_question_step_cursor(1),
                    KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                        app.agent_question_step_tab(1);
                    }
                    KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                        app.agent_question_step_tab(-1);
                    }
                    KeyCode::Char(' ') => {
                        if let Some(cur_row) = app.active_agent_question().map(|pq| {
                            let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
                            pq.cursors[q]
                        }) {
                            app.agent_question_toggle_or_select_row(cur_row);
                        }
                    }
                    KeyCode::Char(c @ '1'..='9') => {
                        let idx = (c as usize) - ('1' as usize);
                        let valid = app.active_agent_question().is_some_and(|pq| {
                            let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
                            idx < pq.questions[q].options.len()
                        });
                        if valid {
                            app.agent_question_toggle_or_select_row(idx);
                        }
                    }
                    KeyCode::Enter => {
                        let _ = app.agent_question_confirm_or_advance();
                    }
                    _ => {}
                }
            }
            return;
        }
        ModalState::Btw => {
            match (key.code, key.modifiers) {
                (KeyCode::Esc, _) | (KeyCode::Char('q'), _) => app.close_btw_modal(),
                (KeyCode::Char('x'), KeyModifiers::CONTROL) => app.cancel_active_btw_turn(),
                (KeyCode::Char('c'), KeyModifiers::CONTROL)
                | (KeyCode::Char('c'), KeyModifiers::NONE)
                | (KeyCode::Char('y'), KeyModifiers::NONE) => {
                    let _ = app.copy_btw_answer(persist);
                }
                (KeyCode::Up, _) | (KeyCode::Char('k'), _) => app.scroll_btw(-1),
                (KeyCode::Down, _) | (KeyCode::Char('j'), _) => app.scroll_btw(1),
                (KeyCode::PageUp, _) => app.scroll_btw(-6),
                (KeyCode::PageDown, _) => app.scroll_btw(6),
                _ => {}
            }
            return;
        }
        ModalState::GlobalConfigDoc { .. } => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => app.close_modal(),
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    let _ = app.open_global_config_doc_in_editor(persist);
                }
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    let _ = app.reload_global_config_doc(persist);
                }
                KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab | KeyCode::Char('[') => {
                    app.step_doc_outline_section(-1);
                }
                KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab | KeyCode::Char(']') => {
                    app.step_doc_outline_section(1);
                }
                KeyCode::Char(c @ '1'..='9') => {
                    app.select_doc_outline_section((c as usize) - ('1' as usize));
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if app.modal_has_right_overflow() {
                        app.scroll_active_modal(-1);
                    } else {
                        app.step_doc_outline_section(-1);
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if app.modal_has_right_overflow() {
                        app.scroll_active_modal(1);
                    } else {
                        app.step_doc_outline_section(1);
                    }
                }
                KeyCode::PageUp => app.scroll_active_modal(-8),
                KeyCode::PageDown => app.scroll_active_modal(8),
                KeyCode::Home | KeyCode::Char('g') => app.jump_active_modal_scroll(false),
                KeyCode::End | KeyCode::Char('G') => app.jump_active_modal_scroll(true),
                _ => {}
            }
            return;
        }
        ModalState::SkillsCatalog { .. } => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => app.close_modal(),
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    let _ = app.open_skills_dir_from_modal(persist);
                }
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    let _ = app.reload_skills_catalog_modal(persist);
                }
                KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                    app.step_skills_filter_tab(1);
                }
                KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                    app.step_skills_filter_tab(-1);
                }
                KeyCode::Char('[') => app.step_skills_group(-1),
                KeyCode::Char(']') => app.step_skills_group(1),
                KeyCode::Char('1') => app.switch_skills_filter_tab(SkillsFilterTab::All),
                KeyCode::Char('2') => app.switch_skills_filter_tab(SkillsFilterTab::Builtin),
                KeyCode::Char('3') => app.switch_skills_filter_tab(SkillsFilterTab::ThirdParty),
                KeyCode::Char('4') => app.switch_skills_filter_tab(SkillsFilterTab::Workspace),
                KeyCode::Up | KeyCode::Char('k') => {
                    if app.modal_has_right_overflow() {
                        app.scroll_active_modal(-1);
                    } else {
                        app.step_skills_group(-1);
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if app.modal_has_right_overflow() {
                        app.scroll_active_modal(1);
                    } else {
                        app.step_skills_group(1);
                    }
                }
                KeyCode::PageUp => app.scroll_active_modal(-8),
                KeyCode::PageDown => app.scroll_active_modal(8),
                KeyCode::Home | KeyCode::Char('g') => app.jump_active_modal_scroll(false),
                KeyCode::End | KeyCode::Char('G') => app.jump_active_modal_scroll(true),
                _ => {}
            }
            return;
        }
        ModalState::SidebarFilterMenu { selected, .. } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < SidebarSessionFilter::ALL_ITEMS.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    let f = SidebarSessionFilter::ALL_ITEMS
                        .get(*selected)
                        .copied()
                        .unwrap_or_default();
                    app.close_modal();
                    app.set_sidebar_filter(f);
                }
                _ => {}
            }
            return;
        }
        ModalState::OutlineContextMenu {
            turn_idx,
            items,
            selected,
            ..
        } => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => {
                    if *selected > 0 {
                        *selected -= 1;
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if *selected + 1 < items.len() {
                        *selected += 1;
                    }
                }
                KeyCode::Enter => {
                    if let Some(act) = items.get(*selected).copied() {
                        let t_idx = *turn_idx;
                        app.close_modal();
                        app.execute_outline_menu_action(t_idx, act, persist);
                    }
                }
                _ => {}
            }
            return;
        }
        ModalState::ConfirmQuit => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => app.close_modal(),
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    app.should_quit = true;
                }
                _ => {}
            }
            return;
        }
        ModalState::None => {}
    }

    // Global shortcuts even while sidebar search is focused
    match (key.code, key.modifiers) {
        (KeyCode::F(1), _) => {
            app.open_help_modal();
            return;
        }
        (KeyCode::Char('x'), KeyModifiers::CONTROL) => {
            if app.is_waiting_response() {
                let _ = app.cancel_active_turn(true);
            } else if !app.sidebar_search_active && app.cut_composer_selection(persist) {
            } else {
                let _ = app.cancel_active_turn(true);
            }
            return;
        }
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => {
            app.toggle_sidebar_search();
            return;
        }
        (KeyCode::Char('p'), KeyModifiers::CONTROL) => {
            app.toggle_exec_mode();
            return;
        }
        _ => {}
    }

    if app.sidebar_search_active {
        match key.code {
            KeyCode::Esc => app.clear_sidebar_search(),
            KeyCode::Enter => app.sidebar_search_active = false,
            KeyCode::Up => {
                app.select_prev_session();
                app.persist_active_session_if(persist);
            }
            KeyCode::Down => {
                app.select_next_session();
                app.persist_active_session_if(persist);
            }
            _ => {
                if edit_single_line_buffer(&mut app.sidebar_search_query, key) {
                    app.note_user_input();
                    app.rebuild_sidebar_tree();
                }
            }
        }
        return;
    }

    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) => {
            if app.dismiss_slash_popup() {
                app.note_user_input();
            } else if !app.sidebar_search_query.text.is_empty() {
                app.clear_sidebar_search();
            } else if app.composer_selection.is_some() {
                app.clear_composer_selection();
            } else if app.chat_selection.is_some() {
                app.chat_selection = None;
            } else {
                app.open_quit_confirm();
            }
        }
        (KeyCode::Char('a') | KeyCode::Char('A'), mods)
            if mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::ALT) =>
        {
            app.select_all_composer();
            app.note_user_input();
        }
        (KeyCode::Char('v') | KeyCode::Char('V'), mods)
            if mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::ALT) =>
        {
            let _ = app.paste_from_clipboard(persist);
        }
        (KeyCode::Tab, _) => {
            if app.complete_slash_on_tab() {
                app.note_user_input();
            }
        }
        (KeyCode::F(2), _) => app.open_rename_modal(),
        (KeyCode::F(3), _) | (KeyCode::Char('o'), KeyModifiers::CONTROL) => app.open_model_picker(),
        (KeyCode::F(4), _) => app.toggle_active_workspace_collapse(),
        (KeyCode::F(5), _) => {
            app.refresh_sessions();
            app.persist_active_session_if(persist);
        }
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => app.open_delete_modal(),
        (KeyCode::Char('t'), KeyModifiers::CONTROL) => app.toggle_thinking(),
        (KeyCode::PageUp, mods) if mods.contains(KeyModifiers::ALT) => {
            app.select_prev_workspace();
            app.persist_active_session_if(persist);
        }
        (KeyCode::PageDown, mods) if mods.contains(KeyModifiers::ALT) => {
            app.select_next_workspace();
            app.persist_active_session_if(persist);
        }
        (KeyCode::PageUp, _) => app.scroll_chat_up(6),
        (KeyCode::PageDown, _) => app.scroll_chat_down(6),
        (KeyCode::Up, mods) if mods.contains(KeyModifiers::ALT) => {
            app.select_prev_session();
            app.persist_active_session_if(persist);
        }
        (KeyCode::Down, mods) if mods.contains(KeyModifiers::ALT) => {
            app.select_next_session();
            app.persist_active_session_if(persist);
        }
        (KeyCode::Up, _) => {
            if app.step_slash_selection(-1) {
                app.note_user_input();
            } else {
                app.clear_composer_selection();
                let wrap_w = app.effective_composer_wrap_width();
                app.input.move_up(wrap_w);
                app.note_user_input();
            }
        }
        (KeyCode::Down, _) => {
            if app.step_slash_selection(1) {
                app.note_user_input();
            } else {
                app.clear_composer_selection();
                let wrap_w = app.effective_composer_wrap_width();
                app.input.move_down(wrap_w);
                app.note_user_input();
            }
        }
        (KeyCode::Enter, mods)
            if mods.contains(KeyModifiers::SHIFT) || mods.contains(KeyModifiers::ALT) =>
        {
            let _ = app.delete_composer_selection();
            app.input.insert_char('\n');
            app.on_composer_text_edited();
            app.note_user_input();
        }
        (KeyCode::Char('j'), KeyModifiers::CONTROL) => {
            let _ = app.delete_composer_selection();
            app.input.insert_char('\n');
            app.on_composer_text_edited();
            app.note_user_input();
        }
        (KeyCode::Enter, _) => {
            if !app.handle_slash_enter(persist) {
                app.submit_input_with_persistence(persist);
            }
            app.note_user_input();
        }
        (KeyCode::Backspace, _) => {
            if !app.delete_composer_selection() {
                app.input.backspace();
                app.on_composer_text_edited();
            }
            app.note_user_input();
        }
        (KeyCode::Delete, _) => {
            if !app.delete_composer_selection() {
                app.input.delete();
                app.on_composer_text_edited();
            }
            app.note_user_input();
        }
        (KeyCode::Insert, _) => app.toggle_overwrite_mode(),
        (KeyCode::Left, mods) if mods.contains(KeyModifiers::SHIFT) => {
            app.extend_composer_selection_with(|buf| buf.move_left());
        }
        (KeyCode::Right, mods) if mods.contains(KeyModifiers::SHIFT) => {
            app.extend_composer_selection_with(|buf| buf.move_right());
        }
        (KeyCode::Home, mods) if mods.contains(KeyModifiers::SHIFT) => {
            let wrap_w = app.effective_composer_wrap_width();
            app.extend_composer_selection_with(|buf| buf.move_line_home(wrap_w));
        }
        (KeyCode::End, mods) if mods.contains(KeyModifiers::SHIFT) => {
            let wrap_w = app.effective_composer_wrap_width();
            app.extend_composer_selection_with(|buf| buf.move_line_end(wrap_w));
        }
        (KeyCode::Left, _) => {
            if let Some((s, _)) = app.composer_selected_range() {
                app.input.char_cursor = s;
                app.input.preferred_visual_col = None;
                app.clear_composer_selection();
            } else {
                app.input.move_left();
            }
            app.note_user_input();
        }
        (KeyCode::Right, _) => {
            if let Some((_, e)) = app.composer_selected_range() {
                app.input.char_cursor = e;
                app.input.preferred_visual_col = None;
                app.clear_composer_selection();
            } else {
                app.input.move_right();
            }
            app.note_user_input();
        }
        (KeyCode::Home, mods) if mods.contains(KeyModifiers::CONTROL) => {
            app.clear_composer_selection();
            app.input.home();
            app.note_user_input();
        }
        (KeyCode::End, mods) if mods.contains(KeyModifiers::CONTROL) => {
            app.clear_composer_selection();
            app.input.end();
            app.note_user_input();
        }
        (KeyCode::Home, _) => {
            app.clear_composer_selection();
            let wrap_w = app.effective_composer_wrap_width();
            app.input.move_line_home(wrap_w);
            app.note_user_input();
        }
        (KeyCode::End, _) => {
            app.clear_composer_selection();
            let wrap_w = app.effective_composer_wrap_width();
            app.input.move_line_end(wrap_w);
            app.note_user_input();
        }
        (KeyCode::Char('@'), mods)
            if !mods.contains(KeyModifiers::CONTROL)
                && !mods.contains(KeyModifiers::ALT)
                && app.should_trigger_at_file_picker() =>
        {
            let _ = app.delete_composer_selection();
            app.open_file_picker();
        }
        (KeyCode::Char(c), mods)
            if !mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::ALT) =>
        {
            let _ = app.delete_composer_selection();
            app.input.type_char(c, app.overwrite_mode);
            app.on_composer_text_edited();
            app.note_user_input();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{SessionItem, group_sessions_by_workspace};

    #[test]
    fn mouse_click_on_sidebar_session_switches_center_chat_and_details() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();

        app.sessions = group_sessions_by_workspace(vec![
            SessionItem {
                id: "sess-a".into(),
                title: "第一个会话".into(),
                preview: "第一个会话的内容预览".into(),
                workspace: "/mnt/mydata/Antigravity".into(),
                updated_at: "2026-11-13 19:00:00".into(),
            },
            SessionItem {
                id: "sess-b".into(),
                title: "第二个被点击的会话".into(),
                preview: "第二个会话的专属内容".into(),
                workspace: "/workspace/图形引擎".into(),
                updated_at: "2026-11-13 20:00:00".into(),
            },
        ]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("first draw");

        // Tree rows:
        // row 0: WorkspaceHeader ("Antigravity")
        // row 1: SessionLeaf (session_idx = 0, "第一个会话")
        // row 2: WorkspaceHeader ("图形引擎")
        // row 3: SessionLeaf (session_idx = 1, "第二个被点击的会话")
        let sb = app.hits.sidebar_inner.expect("sidebar hit rect");
        let click_event = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: sb.x + 2,
            row: sb.y + 3,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse(&mut app, click_event);

        assert_eq!(app.selected_session, 1);
        assert_eq!(app.active_session_title(), "第二个被点击的会话");
        assert_eq!(app.workspace_path, "/workspace/图形引擎");
        assert!(
            app.messages
                .iter()
                .any(|m| m.content.contains("第二个会话的专属内容"))
        );

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("second draw");
    }

    #[test]
    fn right_click_workspace_header_opens_menu_and_creates_new_session() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();

        app.sessions = group_sessions_by_workspace(vec![
            SessionItem {
                id: "sess-a".into(),
                title: "已有会话A".into(),
                preview: "A".into(),
                workspace: "/mnt/mydata/Antigravity".into(),
                updated_at: "2026-11-13 19:00:00".into(),
            },
            SessionItem {
                id: "sess-b".into(),
                title: "已有会话B".into(),
                preview: "B".into(),
                workspace: "/workspace/图形引擎".into(),
                updated_at: "2026-11-13 20:00:00".into(),
            },
        ]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("initial draw");

        // Row 2 in tree is WorkspaceHeader("图形引擎")
        let sb = app.hits.sidebar_inner.expect("sidebar rect");
        let right_click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: sb.x + 4,
            row: sb.y + 2,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_with_persistence(&mut app, right_click, false);
        assert!(matches!(app.modal, ModalState::WorkspaceContextMenu { .. }));

        // Draw menu so hit zones are populated, then left-click "＋ 新增会话"
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("context menu draw");
        let menu_inner = app.hits.context_menu_items_inner.expect("menu items rect");
        let click_new = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: menu_inner.x + 2,
            row: menu_inner.y,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_with_persistence(&mut app, click_new, false);

        assert!(matches!(app.modal, ModalState::None));
        assert_eq!(app.sessions.len(), 3);
        assert_eq!(app.active_session_title(), "新会话");
        assert_eq!(app.workspace_path, "/workspace/图形引擎");
    }

    #[test]
    fn model_picker_one_click_tier_pill_selects_model_and_tier() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();

        app.apply_model("Gemini 4 Carbon (Medium)".into(), false);
        app.open_model_picker();

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("model picker draw");

        // Find the pill for family "Gemini 4 Hydrogen" (f_idx = 0) and tier "XHigh" (t_idx = 3)
        let (pill_rect, _, _) = app
            .hits
            .model_tier_pills
            .iter()
            .copied()
            .find(|(_, f_idx, t_idx)| *f_idx == 0 && *t_idx == 3)
            .expect("Hydrogen XHigh pill must exist");

        let click_pill = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: pill_rect.x + 1,
            row: pill_rect.y,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_with_persistence(&mut app, click_pill, false);

        assert!(matches!(app.modal, ModalState::None));
        assert_eq!(app.model_name, "Gemini 4 Hydrogen (XHigh)");

        // Selecting Orchestrator exposes Planner & Executor effort tiers (Low/Medium/High/XHigh)
        app.apply_model("Orchestrator (Neon)".into(), false);
        app.open_model_picker();
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("orchestrator model picker draw");

        assert!(
            app.hits
                .orch_planner_tier_pills
                .iter()
                .any(|(_, m)| m == "Gemini 4 Neon (XHigh)"),
            "expected XHigh planner tier pill: {:?}",
            app.hits.orch_planner_tier_pills
        );
        let (xhigh_rect, _) = app
            .hits
            .orch_planner_tier_pills
            .iter()
            .find(|(_, m)| m == "Gemini 4 Neon (XHigh)")
            .cloned()
            .unwrap();
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: xhigh_rect.x + 1,
                row: xhigh_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.orchestrator_config.planner, "Gemini 4 Neon (XHigh)");
        assert_eq!(app.model_name, "Orchestrator (Neon)");
        assert!(matches!(app.modal, ModalState::Settings { .. }));

        let (exec_med_rect, _) = app
            .hits
            .orch_executor_tier_pills
            .iter()
            .find(|(_, m)| m.ends_with("(Medium)"))
            .cloned()
            .expect("expected Medium executor tier pill");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: exec_med_rect.x + 1,
                row: exec_med_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.orchestrator_config.executor.ends_with("(Medium)"));

        // `/effort medium` in Orchestrator updates planner effort cleanly
        app.close_modal();
        app.input = crate::app::InputBuffer::from_text("/effort medium");
        app.submit_input_with_persistence(false);
        assert_eq!(app.orchestrator_config.planner, "Gemini 4 Neon (Medium)");
    }

    #[test]
    fn right_click_session_opens_rename_delete_menu_and_chat_drag_selects_text() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();

        app.sessions = group_sessions_by_workspace(vec![SessionItem {
            id: "sess-1".into(),
            title: "右键测试会话".into(),
            preview: "可复制的中间会话内容测试".into(),
            workspace: "/mnt/mydata/Antigravity".into(),
            updated_at: "2026-11-13 20:30:00".into(),
        }]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("initial draw");

        // 1. Right-click on SessionLeaf (tree row 1) -> opens SessionContextMenu with Rename & Delete
        let sb = app.hits.sidebar_inner.expect("sidebar rect");
        let right_click_session = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Right),
            column: sb.x + 5,
            row: sb.y + 1,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_with_persistence(&mut app, right_click_session, false);
        assert!(matches!(app.modal, ModalState::SessionContextMenu { .. }));

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("session menu draw");
        let menu_inner = app.hits.context_menu_items_inner.expect("menu items");
        // Click row 0 ("重命名会话") -> transitions to RenameSession modal
        let click_rename = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: menu_inner.x + 2,
            row: menu_inner.y,
            modifiers: KeyModifiers::NONE,
        };
        handle_mouse_with_persistence(&mut app, click_rename, false);
        assert!(matches!(app.modal, ModalState::RenameSession { .. }));
        app.close_modal();

        // 2. Drag-select text inside center chat panel -> extracts selected text & shows copy toast
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("chat draw");
        let chat_rect = app.hits.chat_inner.expect("chat inner rect");
        let target_row = app
            .iter_rendered_chat_lines()
            .position(|l| l.to_string().contains("可复制的中间会话内容测试"))
            .expect("preview line") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: chat_rect.x + 2,
                row: chat_rect.y + target_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: chat_rect.x + 36,
                row: chat_rect.y + target_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: chat_rect.x + 36,
                row: chat_rect.y + target_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let copied = app.extract_selected_chat_text().expect("selected text");
        assert!(copied.contains("可复制的中间会话内容测试"), "got: {copied}");
        assert!(app.active_copy_toast().is_some());
    }

    #[test]
    fn model_picker_blocks_underlying_ui_and_workspace_menu_opens_directory() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();

        let existing_ws = env!("CARGO_MANIFEST_DIR").to_string();
        app.sessions = group_sessions_by_workspace(vec![
            SessionItem {
                id: "sess-1".into(),
                title: "会话一".into(),
                preview: "内容一".into(),
                workspace: existing_ws.clone(),
                updated_at: "2026-11-13 21:00:00".into(),
            },
            SessionItem {
                id: "sess-2".into(),
                title: "会话二".into(),
                preview: "内容二".into(),
                workspace: existing_ws.clone(),
                updated_at: "2026-11-13 21:05:00".into(),
            },
        ]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        // 1. Open centered ModelPicker and verify underlying sidebar & chat cannot be interacted with
        app.open_model_picker();
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw with model picker");

        let sb = app.hits.sidebar_inner.expect("sidebar rect");
        // Left-clicking session 2 in left tree while ModelPicker is open MUST NOT switch session or close modal
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: sb.x + 4,
                row: sb.y + 2,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::Settings {
                tab: SettingsTab::Model,
                ..
            }
        ));
        assert_eq!(app.selected_session, 0);

        // Right-clicking left tree while Settings -> Model is open MUST NOT open context menu
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 4,
                row: sb.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::Settings {
                tab: SettingsTab::Model,
                ..
            }
        ));

        // Clicking `[Esc 关闭]` button closes ModelPicker cleanly
        let cancel_btn = app.hits.modal_cancel_btn.expect("Esc close button");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: cancel_btn.x + 1,
                row: cancel_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));

        // 2. Right-click WorkspaceHeader (row 0) and click item 1 ("↗ 打开对应目录")
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw normal");
        let sb = app.hits.sidebar_inner.expect("sidebar rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 3,
                row: sb.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::WorkspaceContextMenu { .. }));

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw workspace menu");
        let menu_inner = app.hits.context_menu_items_inner.expect("menu items");
        assert!(menu_inner.height >= 2);
        // Click row 1 (`↗ 打开对应目录`)
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 2,
                row: menu_inner.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));
        assert!(
            app.active_copy_toast()
                .is_some_and(|msg| msg.contains("已打开目录")),
            "expected directory open toast, got {:?}",
            app.active_copy_toast()
        );
    }

    #[test]
    fn outline_click_jumps_chat_scroll_and_files_panel_renders() {
        use crate::app::{ChatMessage, MessageRole};
        use crate::sessions::{RightFileKind, parse_git_porcelain_output};
        use std::collections::HashSet;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;

        let long_body = "第一段测试回复内容用于填充足够的垂直高度，确保对话窗口产生滚动条，大纲跳转可真实改变 chat_scroll。\n\n"
            .repeat(12);
        app.messages = vec![
            ChatMessage {
                role: MessageRole::User,
                timestamp: "2026-11-14 09:01:00".into(),
                thinking: None,
                content: "第一轮提问：概览".into(),
            },
            ChatMessage {
                role: MessageRole::Assistant,
                timestamp: "2026-11-14 09:01:10".into(),
                thinking: None,
                content: long_body.clone(),
            },
            ChatMessage {
                role: MessageRole::User,
                timestamp: "2026-11-14 09:05:00".into(),
                thinking: None,
                content: "第二轮提问：深入细节".into(),
            },
            ChatMessage {
                role: MessageRole::Assistant,
                timestamp: "2026-11-14 09:05:20".into(),
                thinking: None,
                content: long_body,
            },
        ];
        app.chat_cache.key = None;

        let mut seen = HashSet::new();
        let mut parsed_files = Vec::new();
        parse_git_porcelain_output(
            "/tmp/fake_ws",
            " M src/main.rs\n?? src/new_mod.rs\n",
            &mut seen,
            &mut parsed_files,
            32,
        );
        assert_eq!(parsed_files.len(), 2);
        assert_eq!(parsed_files[0].kind, RightFileKind::GitModified);
        assert_eq!(parsed_files[1].kind, RightFileKind::GitUntracked);
        app.right_files = parsed_files;

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw with outline and files");

        assert_eq!(app.chat_cache.outline.len(), 2);
        assert!(app.chat_max_scroll > 5);
        assert_eq!(app.chat_scroll, app.chat_max_scroll);

        // Buffer shows both right-panel headers and badges
        let buf = terminal.backend().buffer();
        let mut screen_txt = String::new();
        for y in 0..42 {
            let mut skip_next = false;
            for x in 0..160 {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                let sym = buf[(x, y)].symbol();
                screen_txt.push_str(sym);
                if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                    skip_next = true;
                }
            }
        }
        assert!(screen_txt.contains("对话大纲"));
        assert!(!screen_txt.contains("对话大纲("));
        assert!(screen_txt.contains("改动与产物(2)"));

        // Click row 0 in 对话大纲 -> jumps chat_scroll cleanly to turn 1 (offset 0)
        let outline_rect = app.hits.outline_inner.expect("outline hit rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: outline_rect.x + 2,
                row: outline_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.auto_follow_chat);
        assert_eq!(app.chat_scroll, 0);

        // Switch right-sidebar tab to `改动与产物(2)` -> renders `[变更]` & `[新增]`
        let files_tab = app.hits.right_files_tab.expect("right_files_tab rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: files_tab.x + 2,
                row: files_tab.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.right_sidebar_tab, RightSidebarTab::Files);
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw files tab");
        let files_buf = terminal.backend().buffer();
        let files_panel = app.hits.right_panel_rect.expect("right_panel_rect");
        let mut files_txt = String::new();
        for y in files_panel.y..files_panel.bottom() {
            let mut skip = false;
            for x in files_panel.x..files_panel.right() {
                if skip {
                    skip = false;
                    continue;
                }
                let sym = files_buf[(x, y)].symbol();
                files_txt.push_str(sym);
                if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                    skip = true;
                }
            }
        }
        assert!(files_txt.contains("[变更]") && files_txt.contains("[新增]"));
    }

    #[test]
    fn one_click_copy_code_block_and_full_reply_extracts_pure_text() {
        use crate::app::{ChatMessage, MessageRole};

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;

        let user_prompt = "请帮我写一个 Rust 示例";
        let raw_md = "## 示例代码\n\n```rust\nfn pure_demo() {\n    println!(\"ok\");\n}\n```";
        app.messages = vec![
            ChatMessage {
                role: MessageRole::User,
                timestamp: "2026-11-14 09:09:50".into(),
                thinking: None,
                content: user_prompt.into(),
            },
            ChatMessage {
                role: MessageRole::Assistant,
                timestamp: "2026-11-14 09:10:00".into(),
                thinking: None,
                content: raw_md.into(),
            },
        ];
        app.chat_cache.key = None;

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw with copy buttons");

        assert!(
            app.hits.chat_copy_buttons.len() >= 3,
            "expected user [⧉ ], assistant [⧉ ], and [复制代码] buttons, got {:?}",
            app.hits.chat_copy_buttons
        );

        let user_btn = app
            .hits
            .chat_copy_buttons
            .iter()
            .find(|(_, _, lbl)| *lbl == "已复制提问内容")
            .map(|(r, _, _)| *r)
            .expect("user copy icon button");
        let full_btn = app
            .hits
            .chat_copy_buttons
            .iter()
            .find(|(_, _, lbl)| *lbl == "已复制纯文本全文")
            .map(|(r, _, _)| *r)
            .expect("assistant copy icon button");
        let code_btn = app
            .hits
            .chat_copy_buttons
            .iter()
            .find(|(_, _, lbl)| *lbl == "已复制纯代码")
            .map(|(r, _, _)| *r)
            .expect("code block copy button");

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: user_btn.x + 1,
                row: user_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.last_copied_text.as_deref(), Some(user_prompt));

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: code_btn.x + 1,
                row: code_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(
            app.last_copied_text.as_deref(),
            Some("fn pure_demo() {\n    println!(\"ok\");\n}")
        );

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: full_btn.x + 1,
                row: full_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(
            app.last_copied_text.as_deref(),
            Some("示例代码\n\nfn pure_demo() {\n    println!(\"ok\");\n}")
        );
    }

    #[test]
    fn stop_button_and_ctrl_x_cancel_waiting_turn_and_restore_draft() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.messages.clear();

        for ch in "请帮我核查并发逻辑".chars() {
            app.input.insert_char(ch);
        }
        app.submit_input();
        assert!(app.is_waiting_response());
        assert!(app.input.text.is_empty());

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw pending turn with stop button");
        let stop_btn = app.hits.stop_turn_btn.expect("stop_turn_btn rect");

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: stop_btn.x + 1,
                row: stop_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.is_waiting_response());
        assert_eq!(app.input.text, "请帮我核查并发逻辑");

        // Now test Ctrl+X shortcut
        app.submit_input();
        assert!(app.is_waiting_response());
        assert!(app.input.text.is_empty());

        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
            false,
        );
        assert!(!app.is_waiting_response());
        assert_eq!(app.input.text, "请帮我核查并发逻辑");
    }

    #[test]
    fn at_file_picker_inserts_path_and_mode_pill_toggles_auto_plan() {
        use crate::sessions::ExecutionMode;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = group_sessions_by_workspace(vec![SessionItem {
            id: "ws-repo".into(),
            title: "当前仓库".into(),
            preview: "".into(),
            workspace: env!("CARGO_MANIFEST_DIR").to_string(),
            updated_at: "2026-11-14 09:00:00".into(),
        }]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        // Typing `@` opens FilePicker, filtering `Cargo.toml` and pressing Enter inserts `@Cargo.toml `
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char('@')), false);
        assert!(matches!(app.modal, ModalState::FilePicker { .. }));
        for ch in "Cargo.toml".chars() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw file picker");
        assert!(app.hits.file_picker_area.is_some());

        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert!(matches!(app.modal, ModalState::None));
        assert!(
            app.input.text.contains("@Cargo.toml "),
            "expected @Cargo.toml reference, got {:?}",
            app.input.text
        );

        // Execution mode toggle via pill click and Ctrl+P
        assert_eq!(app.exec_mode, ExecutionMode::Auto);
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw mode pill");
        let mode_btn = app.hits.mode_btn.expect("mode_btn rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: mode_btn.x + 1,
                row: mode_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.exec_mode, ExecutionMode::Plan);

        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(app.exec_mode, ExecutionMode::Auto);
    }

    #[test]
    fn sidebar_search_pin_export_and_add_workspace_work() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.pinned_ids.clear();
        app.sessions = group_sessions_by_workspace(vec![
            SessionItem {
                id: "s-first".into(),
                title: "普通会话A".into(),
                preview: "常规预览".into(),
                workspace: "/tmp".into(),
                updated_at: "2026-11-14 08:00:00".into(),
            },
            SessionItem {
                id: "s-second".into(),
                title: "量子力学推演".into(),
                preview: "核心笔记".into(),
                workspace: "/tmp".into(),
                updated_at: "2026-11-14 07:50:00".into(),
            },
        ]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        // L3 Pin: pinning s-second moves it ahead of s-first inside `/tmp`
        assert!(app.toggle_pin_session("s-second", false));
        assert_eq!(app.sessions[0].id, "s-second");

        // L1 Search: Ctrl+F -> "量子" filters to 1 header + 1 leaf
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            false,
        );
        assert!(app.sidebar_search_active);
        for ch in "量子".chars() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        assert_eq!(app.sidebar_tree_rows.len(), 2);

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw filtered tree with pin badge");
        let pin_buf = terminal.backend().buffer();
        let mut sb_text = String::new();
        for y in 0..42 {
            for x in 0..38 {
                sb_text.push_str(pin_buf[(x, y)].symbol());
            }
        }
        assert!(
            sb_text.contains("📌"),
            "pinned session should show pushpin: {sb_text}"
        );
        assert!(!sb_text.contains("[顶]"), "old [顶] badge must be removed");

        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(!app.sidebar_search_active);
        assert_eq!(app.sidebar_tree_rows.len(), 3);

        // Sidebar header exposes compact icons ([🔍] [+] [󰈲] [󰈶]) with static 3-bar fold glyph
        let toggle_btn = app
            .hits
            .toggle_all_workspaces_btn
            .expect("toggle_all_workspaces_btn");
        assert_eq!(toggle_btn.width, 3, "compact bracket style: {toggle_btn:?}");
        let hdr_line = row_line(terminal.backend().buffer(), toggle_btn.y, 38);
        assert!(
            hdr_line.contains("[🔍]")
                && hdr_line.contains("[+]")
                && hdr_line.contains("[\u{F0232}]")
                && hdr_line.contains("[\u{F0236}]"),
            "expected sidebar header icons: {hdr_line}"
        );
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: toggle_btn.x + 1,
                row: toggle_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.all_workspaces_collapsed());
        assert_eq!(app.sidebar_tree_rows.len(), 1); // workspace header only
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        let collapsed_hdr = row_line(terminal.backend().buffer(), toggle_btn.y, 38);
        assert!(
            collapsed_hdr.contains("[\u{F0236}]"),
            "fold icon must remain static after toggle: {collapsed_hdr}"
        );
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: toggle_btn.x + 1,
                row: toggle_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.all_workspaces_collapsed());
        assert_eq!(app.sidebar_tree_rows.len(), 3);

        // L3 Right-click context menu no longer exposes ExportMarkdown
        app.open_session_context_menu(1, 10, 10);
        match &app.modal {
            ModalState::SessionContextMenu { items, .. } => {
                assert_eq!(items.len(), 5);
                assert!(
                    !items
                        .iter()
                        .any(|it| it.label().contains("Markdown") || it.label().contains("导出"))
                );
            }
            other => panic!("expected SessionContextMenu, got {other:?}"),
        }
        app.close_modal();

        // L2 AddWorkspace modal using real CARGO_MANIFEST_DIR without persisting
        let add_btn = app.hits.add_workspace_btn.expect("add_workspace_btn rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: add_btn.x + 1,
                row: add_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::AddWorkspace { .. }));

        for ch in env!("CARGO_MANIFEST_DIR").chars() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert!(matches!(app.modal, ModalState::None));
        assert_eq!(app.workspace_path, env!("CARGO_MANIFEST_DIR"));
    }

    #[test]
    fn status_line_displays_orchestrator_quota_and_token_speed_without_token_word() {
        use crate::sessions::parse_quota_from_json_str;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.model_name = "Orchestrator (Carbon)".into();
        app.quota = parse_quota_from_json_str(
            r#"{
                "quota": {
                    "gemini-5h": {"remaining_fraction": 0.942, "reset_in_seconds": 7200},
                    "gemini-weekly": {"remaining_fraction": 0.983, "reset_in_seconds": 86400},
                    "3p-5h": {"remaining_fraction": 1.0, "reset_in_seconds": 3600},
                    "3p-weekly": {"remaining_fraction": 1.0, "reset_in_seconds": 172800}
                }
            }"#,
        );
        app.token_speed_tps = Some(48.2);

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw orchestrator status line");

        let buf = terminal.backend().buffer();
        let mut status_row = String::new();
        let mut skip_next = false;
        for x in 0..160 {
            if skip_next {
                skip_next = false;
                continue;
            }
            let sym = buf[(x, 39)].symbol();
            status_row.push_str(sym);
            if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                skip_next = true;
            }
        }
        let pct_pos = status_row.find('%').expect("context percentage in status");
        let speed_pos = status_row.find("48 tok/s").expect("status={status_row}");
        let h5_pos = status_row
            .find("5h余：94.2%(2h)")
            .expect("status={status_row}");
        assert!(
            pct_pos < speed_pos && speed_pos < h5_pos,
            "tok/s speed must sit right after context % and before 5h quota: {status_row}"
        );
        assert!(status_row.contains('█') || status_row.contains('░'));
        assert!(
            status_row.contains("周余: 98.3%(1d)"),
            "status={status_row}"
        );
        assert!(
            status_row.contains("Orchestrator (Carbon)"),
            "status={status_row}"
        );
        assert!(
            !status_row.contains("Token"),
            "status row must not contain 'Token': {status_row}"
        );

        // Also verify 187x51 (user's live window geometry) keeps % + tok/s together before 5h余 / 周余
        let wide_backend = TestBackend::new(187, 51);
        let mut wide_term = Terminal::new(wide_backend).expect("wide test terminal");
        wide_term
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw 187x51 status line");
        let wide_row = row_line(wide_term.backend().buffer(), 48, 187);
        let w_pct = wide_row.find('%').expect("wide context %");
        let w_spd = wide_row.find("48 tok/s").expect("wide={wide_row}");
        let w_h5 = wide_row.find("5h余：94.2%(2h)").expect("wide={wide_row}");
        assert!(w_pct < w_spd && w_spd < w_h5, "wide={wide_row}");
        assert!(wide_row.contains("周余: 98.3%(1d)"), "wide={wide_row}");
        assert!(wide_row.contains("[模式: Auto]"), "wide={wide_row}");
    }

    #[test]
    fn compact_outline_hides_numbers_and_timestamps_and_renders_scrollbar_on_overflow() {
        use crate::app::{ChatMessage, MessageRole};

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;

        app.messages = (1..=45)
            .flat_map(|i| {
                let prompt = if i == 1 {
                    "简短提问一".to_string()
                } else {
                    format!("用户第{i}轮主题内容超过面板宽度限制需要显示省略号截断")
                };
                [
                    ChatMessage {
                        role: MessageRole::User,
                        timestamp: format!("2026-11-14 09:{:02}:00", i % 60),
                        thinking: None,
                        content: prompt,
                    },
                    ChatMessage {
                        role: MessageRole::Assistant,
                        timestamp: format!("2026-11-14 09:{:02}:15", i % 60),
                        thinking: None,
                        content: format!("助手回复第{i}轮"),
                    },
                ]
            })
            .collect();
        app.chat_cache.key = None;

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw compact outline with scrollbar");

        let outline_rect = app.hits.outline_inner.expect("outline_inner");
        let sb_rect = app.hits.outline_scrollbar.expect("outline_scrollbar");
        assert_eq!(sb_rect.width, 1);
        assert_eq!(sb_rect.height, outline_rect.height);

        let read_outline_text = |buf: &ratatui::buffer::Buffer| -> String {
            let mut text = String::new();
            for y in outline_rect.y..outline_rect.bottom() {
                let mut skip_next = false;
                for x in outline_rect.x..outline_rect.right() {
                    if skip_next {
                        skip_next = false;
                        continue;
                    }
                    let sym = buf[(x, y)].symbol();
                    text.push_str(sym);
                    if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                        skip_next = true;
                    }
                }
                text.push('\n');
            }
            text
        };

        // 1. Default auto-follow keeps scrollbar at bottom, showing the most recent turn!
        assert!(
            app.outline_scroll > 0,
            "expected outline_scroll at bottom when overflowing: {}",
            app.outline_scroll
        );
        let latest_outline = read_outline_text(terminal.backend().buffer());
        assert!(
            latest_outline.contains("第45轮"),
            "default bottom-pinned outline must show latest turn: {latest_outline}"
        );
        assert!(
            !latest_outline.contains("· 简短提问一"),
            "default bottom-pinned view should scroll past oldest turns: {latest_outline}"
        );

        // Scrollbar displays thumb/track symbols
        let sb_glyphs: String = (sb_rect.y..sb_rect.bottom())
            .map(|y| terminal.backend().buffer()[(sb_rect.x, y)].symbol())
            .collect();
        assert!(
            sb_glyphs.contains('┃') || sb_glyphs.contains('│'),
            "sb={sb_glyphs}"
        );

        // 2. Click top of scrollbar -> scrolls outline_scroll to 0 and reveals earliest turns cleanly
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: sb_rect.x,
                row: sb_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.outline_scroll, 0);
        assert!(!app.auto_follow_outline);

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("redraw outline scrolled to top");
        let top_outline = read_outline_text(terminal.backend().buffer());
        assert!(
            top_outline.contains("· 简短提问一"),
            "short prompt should keep middle-dot prefix without ellipsis: {top_outline}"
        );
        assert!(
            !top_outline.contains("简短提问一…"),
            "short prompt (<=7 chars) must not have ellipsis: {top_outline}"
        );
        assert!(
            top_outline.contains("· 用户第2轮主题") && top_outline.contains('…'),
            "long prompt must truncate cleanly with ellipsis: {top_outline}"
        );
        assert!(
            !top_outline.contains("截断"),
            "long prompt overflow suffix must be truncated: {top_outline}"
        );
        assert!(
            !top_outline.contains("01 09:01"),
            "unexpected index/ts: {top_outline}"
        );
        assert!(
            !top_outline.contains("09:01"),
            "unexpected timestamp: {top_outline}"
        );
    }

    #[test]
    fn right_files_artifact_context_menu_renames_while_left_click_opens_file() {
        use crate::sessions::{RightFileEntry, RightFileKind};
        use std::time::{SystemTime, UNIX_EPOCH};

        let tmp_dir = std::env::temp_dir().join(format!(
            "ratatui_anticli_ui_artifact_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&tmp_dir).expect("create temp artifact dir");
        let existing_artifact = tmp_dir.join("notes.md");
        std::fs::write(&existing_artifact, "content").expect("write temp artifact");

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.switch_right_sidebar_tab(RightSidebarTab::Files);
        app.right_files = vec![RightFileEntry {
            kind: RightFileKind::Artifact,
            label: "notes.md".into(),
            full_path: existing_artifact.clone(),
        }];

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw right files panel");
        let files_rect = app.hits.files_inner.expect("files_inner rect");

        // 1. Left-click opens the artifact file directly (unchanged behavior)
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: files_rect.x + 1,
                row: files_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("已打开：notes.md"))
        );

        // 2. Right-click on the artifact row opens flat context menu with Rename + OpenDirectory
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: files_rect.x + 2,
                row: files_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::RightFileContextMenu { .. }));

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw right file context menu");
        let menu_items = app
            .hits
            .context_menu_items_inner
            .expect("context_menu_items_inner");
        assert_eq!(menu_items.height, 2);

        // 3. Click row 0 ("重命名产物") -> opens centered RenameArtifact modal pre-filled with "notes.md"
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_items.x + 1,
                row: menu_items.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::RenameArtifact { .. }));

        // Clear existing text via Backspace and type new filename, then Enter to confirm
        for _ in 0.."notes.md".chars().count() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Backspace), false);
        }
        for ch in "renamed_spec.md".chars() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);

        assert!(matches!(app.modal, ModalState::None));
        assert_eq!(app.right_files[0].label, "renamed_spec.md");
        assert_eq!(
            app.right_files[0].full_path,
            tmp_dir.join("renamed_spec.md")
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn layout_placeholders_no_bottom_hints_help_mcp_modals_and_ctrl_arrow_resize() {
        use ratatui::style::Modifier;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;
        app.window_dims = sessions::WindowDimensions {
            columns: 160,
            lines: 42,
        };

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw layout");

        let buf = terminal.backend().buffer();
        let mut screen = String::new();
        for y in 0..42 {
            let mut skip_next = false;
            for x in 0..160 {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                let sym = buf[(x, y)].symbol();
                screen.push_str(sym);
                if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                    skip_next = true;
                }
            }
            screen.push('\n');
        }

        // 1. Placeholders and top buttons appear (left-bottom has 汇率 tab, right panel has combined tabs)
        assert!(screen.contains("定时任务"), "missing 定时任务 placeholder");
        assert!(screen.contains("汇率"), "missing 汇率 tab");
        assert!(screen.contains("对话大纲"), "missing 对话大纲");
        assert!(
            !screen.contains("对话大纲("),
            "对话大纲 should not display parentheses item count"
        );
        assert!(screen.contains("改动与产物("), "missing 改动与产物");
        assert!(screen.contains("[ CLI ]"), "missing [ CLI ] button");
        assert!(
            screen.contains("[ \u{F05B0} ]"),
            "missing minimize icon button"
        );
        assert!(
            screen.contains("[ \u{F05AF} ]"),
            "missing maximize icon button"
        );
        assert!(
            screen.contains("[ \u{F05AD} ]"),
            "missing close icon button"
        );
        assert!(
            screen.contains(" \u{F013} "),
            "missing gear settings button"
        );
        assert!(
            !screen.contains("[ \u{F013} ]"),
            "gear button must not have brackets"
        );
        assert!(
            !screen.contains("[ MCP ]"),
            "[ MCP ] should move out of top bar"
        );
        assert!(
            !screen.contains("[ 设置 ]"),
            "[ 设置 ] should become footer gear icon"
        );
        assert!(
            !screen.contains("[ 最小化 ]"),
            "[ 最小化 ] should become icon"
        );
        assert!(
            !screen.contains("[ 最大化 ]"),
            "[ 最大化 ] should become icon"
        );
        assert!(!screen.contains("[ 关闭 ]"), "[ 关闭 ] should become icon");

        // Top-bar & footer buttons must NOT have a gray `bg_surface` backing plate when inactive
        let min_hit = app.hits.minimize_btn.expect("minimize_btn hit rect");
        let max_hit = app.hits.maximize_btn.expect("maximize_btn hit rect");
        let settings_hit = app.hits.settings_btn.expect("settings_btn hit rect");
        assert_eq!(buf[(min_hit.x + 1, min_hit.y)].bg, app.theme.bg_panel);
        assert_ne!(buf[(min_hit.x + 1, min_hit.y)].bg, app.theme.bg_surface);
        assert_eq!(buf[(max_hit.x + 1, max_hit.y)].bg, app.theme.bg_panel);
        assert_ne!(buf[(max_hit.x + 1, max_hit.y)].bg, app.theme.bg_surface);
        assert_eq!(
            buf[(settings_hit.x + 1, settings_hit.y)].bg,
            app.theme.bg_base
        );
        assert_ne!(
            buf[(settings_hit.x + 1, settings_hit.y)].bg,
            app.theme.bg_surface
        );

        // 2. All bottom-right hints removed
        for removed_hint in [
            "点击轮次跳转",
            "左键打开 · 右键菜单",
            "左键选/折",
            "^O 切换模型",
        ] {
            assert!(
                !screen.contains(removed_hint),
                "removed bottom-right hint still rendered: {removed_hint}"
            );
        }

        let read_row_slice = |b: &ratatui::buffer::Buffer, x0: u16, x1: u16, y: u16| -> String {
            let mut row_s = String::new();
            let mut skip_next = false;
            for x in x0..x1 {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                let sym = b[(x, y)].symbol();
                row_s.push_str(sym);
                if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                    skip_next = true;
                }
            }
            row_s
        };

        // 3. Left-top `全局配置` (规则 / 技能 / About Me) sits strictly above `会话(`,
        //    while `定时任务` lives in the left-bottom tab bar alongside `TODO` and `汇率`.
        let config_y = (3..42u16)
            .find(|&y| read_row_slice(buf, 0, 38, y).contains("全局配置"))
            .expect("全局配置 row");
        let sessions_y = (3..42u16)
            .find(|&y| read_row_slice(buf, 0, 38, y).contains("会话("))
            .expect("会话 row");
        assert!(config_y < sessions_y);
        let top_config_text: String = (config_y..sessions_y)
            .map(|y| read_row_slice(buf, 0, 38, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            top_config_text.contains("规则")
                && top_config_text.contains("技能")
                && top_config_text.contains("MCP")
                && top_config_text.contains("About Me"),
            "top_config_text={top_config_text}"
        );
        let sched_tab = app
            .hits
            .left_bottom_schedules_tab
            .expect("left_bottom_schedules_tab");
        assert!(sched_tab.y > sessions_y);
        let bottom_tab_row = read_row_slice(buf, 0, 38, sched_tab.y);
        assert!(
            bottom_tab_row.contains("TODO")
                && bottom_tab_row.contains("汇率")
                && bottom_tab_row.contains("定时任务"),
            "bottom_tab_row={bottom_tab_row}"
        );

        // Clicking `About Me` in left-top config opens Markdown preview modal (without launching OS editor);
        // clicking `[ 编辑 ]` triggers editor launch toast, and after closing, `定时任务` tab works cleanly.
        let about_row = app
            .hits
            .top_config_about_me_row
            .expect("top_config_about_me_row");
        let rp_rect = app.hits.right_panel_rect.expect("right_panel_rect");
        assert_eq!(rp_rect.y, 15);
        let stats_top_txt = read_row_slice(buf, 120, 160, 3);
        assert!(
            stats_top_txt.contains("热力") && stats_top_txt.contains("Token统计"),
            "expected Token统计 on y=3: {stats_top_txt}"
        );
        let right_row_txt = read_row_slice(buf, rp_rect.x, rp_rect.right(), rp_rect.y);
        let outline_pos = right_row_txt
            .find("对话大纲")
            .expect("对话大纲 on right_panel_rect.y");
        let files_pos = right_row_txt
            .find("改动与产物(")
            .expect("改动与产物 on right_panel_rect.y");
        assert!(outline_pos < files_pos);
        assert!(
            !right_row_txt.contains("快捷功能"),
            "unexpected 快捷功能: {right_row_txt}"
        );
        assert!(app.hits.left_bottom_fx_tab.is_some());

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: about_row.x + 2,
                row: about_row.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::GlobalConfigDoc {
                item: crate::app::TopConfigItem::AboutMe,
                ..
            }
        ));
        assert!(app.active_copy_toast().is_none());
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let edit_btn = app
            .hits
            .modal_primary_btn
            .expect("modal_primary_btn ([ 编辑 ])");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: edit_btn.x + 1,
                row: edit_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("HUMAN.md"))
        );
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: sched_tab.x + 2,
                row: sched_tab.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.left_bottom_tab, LeftBottomTab::Schedules);
        app.switch_left_bottom_tab(LeftBottomTab::Todo);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        // 4. Re-check Settings modal (already verified right column layout above)

        // 5. Clicking `[ 设置 ]` opens centered frosted Settings modal and blocks underlying UI
        let settings_btn = app.hits.settings_btn.expect("settings_btn hit rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: settings_btn.x + 1,
                row: settings_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::Settings { .. }));
        app.switch_settings_tab(SettingsTab::Help);
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw settings help tab");
        let help_buf = terminal.backend().buffer();
        let modal_area = app.hits.center_modal_area.expect("center_modal_area");
        assert_eq!(modal_area.x, (160 - modal_area.width) / 2);
        assert_eq!(modal_area.y, (42 - modal_area.height) / 2);
        assert!(help_buf[(2, 5)].modifier.contains(Modifier::DIM));

        let mut help_txt = String::new();
        for y in modal_area.y..modal_area.bottom() {
            let mut skip_next = false;
            for x in modal_area.x..modal_area.right() {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                let sym = help_buf[(x, y)].symbol();
                help_txt.push_str(sym);
                if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                    skip_next = true;
                }
            }
            help_txt.push('\n');
        }
        assert!(
            help_txt.contains("Ctrl + ← / →"),
            "help missing resize shortcut: {help_txt}"
        );
        // Fixed modal height scrolls Help cleanly via PageDown to reveal conversation shortcuts
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::PageDown), false);
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw settings help tab page 2");
        let help_buf2 = terminal.backend().buffer();
        let mut help_txt2 = String::new();
        for y in modal_area.y..modal_area.bottom() {
            let mut skip_next = false;
            for x in modal_area.x..modal_area.right() {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                let sym = help_buf2[(x, y)].symbol();
                help_txt2.push_str(sym);
                if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                    skip_next = true;
                }
            }
            help_txt2.push('\n');
        }
        assert!(
            help_txt2.contains("Shift+Enter"),
            "help missing newline shortcut: {help_txt2}"
        );

        // Underlying sidebar click is blocked while Settings modal is open
        let prev_sel = app.selected_session;
        let sb = app.hits.sidebar_inner.expect("sidebar_inner");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: sb.x + 2,
                row: sb.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::Settings {
                tab: SettingsTab::Help,
                ..
            }
        ));
        assert_eq!(app.selected_session, prev_sel);

        // Close via `[Esc 关闭]` (also verify footer close button has NO gray `bg_surface`)
        let close_btn = app.hits.modal_cancel_btn.expect("modal_cancel_btn");
        let close_bg = terminal.backend().buffer()[(close_btn.x + 1, close_btn.y)].bg;
        assert_eq!(close_bg, app.theme.bg_panel);
        assert_ne!(close_bg, app.theme.bg_surface);
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: close_btn.x + 1,
                row: close_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));

        // 6. Clicking `MCP` inside left-top `全局配置` opens centered McpPlaceholder modal and Esc closes it
        let mcp_row = app
            .hits
            .top_config_mcp_row
            .expect("top_config_mcp_row hit rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: mcp_row.x + 2,
                row: mcp_row.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::McpPlaceholder));
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw mcp placeholder modal");
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));

        // 7. Ctrl+Arrow adjusts window dimensions (+6/-6 cols, +3/-3 lines) cleanly without editing input
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(app.window_dims.columns, 166);
        assert_eq!(app.window_dims.lines, 42);

        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Down, KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(app.window_dims.columns, 166);
        assert_eq!(app.window_dims.lines, 45);

        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
            false,
        );
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(app.window_dims.columns, 160);
        assert_eq!(app.window_dims.lines, 42);
        assert!(app.input.text.is_empty());
    }

    #[test]
    fn fixed_sidebars_window_move_quit_confirm_and_pixel_avatars_work() {
        use crate::app::{ChatMessage, MessageRole};

        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;
        app.messages = vec![
            ChatMessage {
                role: MessageRole::User,
                timestamp: "2026-11-14 13:45:00".into(),
                thinking: None,
                content: "测试像素头像发送消息".into(),
            },
            ChatMessage {
                role: MessageRole::Assistant,
                timestamp: "2026-11-14 13:45:05".into(),
                thinking: None,
                content: "## 回复\n像素机器人角色已就位".into(),
            },
        ];
        app.chat_cache.key = None;

        // 1. Widening terminal from 160x42 to 240x42 keeps left (38) and right (40) fixed; center absorbs all +80 cols
        let term160 = TestBackend::new(160, 42);
        let mut t160 = Terminal::new(term160).expect("t160");
        t160.draw(|frame| ui::render(frame, &mut app))
            .expect("draw 160x42");
        let left_w_160 = app.hits.sidebar_inner.expect("sidebar 160").width + 2;
        let right_w_160 = app.hits.right_panel_rect.expect("right 160").width;
        let center_w_160 = app.hits.chat_inner.expect("chat 160").width;
        assert_eq!(left_w_160, 38);
        assert_eq!(right_w_160, 40);

        let term240 = TestBackend::new(240, 42);
        let mut t240 = Terminal::new(term240).expect("t240");
        t240.draw(|frame| ui::render(frame, &mut app))
            .expect("draw 240x42");
        let left_w_240 = app.hits.sidebar_inner.expect("sidebar 240").width + 2;
        let right_w_240 = app.hits.right_panel_rect.expect("right 240").width;
        let center_w_240 = app.hits.chat_inner.expect("chat 240").width;
        assert_eq!(left_w_240, 38);
        assert_eq!(right_w_240, 40);
        assert_eq!(center_w_240, center_w_160 + 80);

        // 2. Chat renders half-block pixel avatars without YOU / ANTIGRAVITY text badges, keeping `[⧉ ]` icon copy working
        let buf = t160.backend().buffer();
        let chat_r = Rect {
            x: 38,
            y: 3,
            width: 82,
            height: 30,
        };
        let mut chat_txt = String::new();
        for y in chat_r.y..chat_r.bottom() {
            let mut skip_next = false;
            for x in chat_r.x..chat_r.right() {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                let sym = buf[(x, y)].symbol();
                chat_txt.push_str(sym);
                if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                    skip_next = true;
                }
            }
            chat_txt.push('\n');
        }
        assert!(chat_txt.contains('▀') || chat_txt.contains('▄') || chat_txt.contains('█'));
        assert!(!chat_txt.contains("YOU"));
        assert!(!chat_txt.contains("ANTIGRAVITY"));

        t160.draw(|frame| ui::render(frame, &mut app))
            .expect("refresh hits 160x42");
        let copy_rect = app
            .hits
            .chat_copy_buttons
            .iter()
            .find(|(_, _, lbl)| *lbl == "已复制纯文本全文")
            .map(|(r, _, _)| *r)
            .expect("copy full reply button");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: copy_rect.x + 1,
                row: copy_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(
            app.last_copied_text.as_deref(),
            Some("回复\n\n像素机器人角色已就位")
        );

        // 3. Ctrl+Alt+Arrow tracks whole-window movement without editing input or window_dims
        let initial_dims = app.window_dims;
        let mut mods_ca = KeyModifiers::CONTROL;
        mods_ca.insert(KeyModifiers::ALT);
        handle_key_with_persistence(&mut app, KeyEvent::new(KeyCode::Right, mods_ca), false);
        assert_eq!(app.window_move_offset, (48, 0));
        handle_key_with_persistence(&mut app, KeyEvent::new(KeyCode::Down, mods_ca), false);
        assert_eq!(app.window_move_offset, (48, 36));
        handle_key_with_persistence(&mut app, KeyEvent::new(KeyCode::Left, mods_ca), false);
        handle_key_with_persistence(&mut app, KeyEvent::new(KeyCode::Up, mods_ca), false);
        assert_eq!(app.window_move_offset, (0, 0));
        assert_eq!(app.window_dims, initial_dims);
        assert!(app.input.text.is_empty());

        // 4. `[×]` sits at top-right (above footer `[ ⚙ ]`) with bg == bg_panel, opens ConfirmQuit modal
        let settings_btn = app.hits.settings_btn.expect("settings_btn");
        let quit_btn = app.hits.quit_btn.expect("quit_btn");
        assert!(quit_btn.y < settings_btn.y);
        assert_eq!(
            t160.backend().buffer()[(quit_btn.x + 1, quit_btn.y)].bg,
            app.theme.bg_panel
        );
        assert_ne!(
            t160.backend().buffer()[(quit_btn.x + 1, quit_btn.y)].bg,
            app.theme.bg_surface
        );

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: quit_btn.x + 1,
                row: quit_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::ConfirmQuit));
        t160.draw(|frame| ui::render(frame, &mut app))
            .expect("draw ConfirmQuit modal");

        // Cancel button dismisses without quitting
        let cancel_btn = app.hits.modal_cancel_btn.expect("confirm quit cancel_btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: cancel_btn.x + 1,
                row: cancel_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));
        assert!(!app.should_quit);

        // Re-open via `[ 关闭 ]` and confirm via Enter -> should_quit becomes true
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: quit_btn.x + 1,
                row: quit_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::ConfirmQuit));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert!(app.should_quit);
    }

    #[test]
    fn esc_opens_confirm_quit_and_settings_modal_unifies_font_theme_help_model() {
        let backend = TestBackend::new(160, 46);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.select_theme_index(0, false);

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("initial draw");

        // 1. Pressing Esc on main view opens ConfirmQuit rather than quitting immediately
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::ConfirmQuit));
        assert!(!app.should_quit);

        // Esc inside ConfirmQuit cancels back to None without quitting
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));
        assert!(!app.should_quit);

        // Esc -> 'y' exits cleanly
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::ConfirmQuit));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char('y')), false);
        assert!(app.should_quit);
        app.should_quit = false;
        app.close_modal();

        // 2. Clicking bottom model button jumps directly to SettingsTab::Model
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("redraw");
        let model_btn = app.hits.model_btn.expect("model_btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: model_btn.x + 1,
                row: model_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::Settings {
                tab: SettingsTab::Model,
                ..
            }
        ));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));

        // 3. Clicking `[ 设置 ]` opens Settings, switching tabs & theme/font/tips updates in memory
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("redraw 2");
        let settings_btn = app.hits.settings_btn.expect("settings_btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: settings_btn.x + 1,
                row: settings_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::Settings { .. }));
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("settings draw");

        // Switch via keyboard `'2'` to Theme tab and step theme down -> updates palette & bg_hex
        let prev_bg = app.theme.bg_hex();
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char('2')), false);
        assert!(matches!(
            app.modal,
            ModalState::Settings {
                tab: SettingsTab::Theme,
                ..
            }
        ));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Down), false);
        assert_ne!(app.theme.bg_hex(), prev_bg);

        // Switch via Tab to Help tab and press Space to toggle Tip reminder
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Tab), false);
        assert!(matches!(
            app.modal,
            ModalState::Settings {
                tab: SettingsTab::Help,
                ..
            }
        ));
        let prev_tips = app.ui_settings.show_help_tips;
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(' ')), false);
        assert_eq!(app.ui_settings.show_help_tips, !prev_tips);
    }

    fn row_line(buf: &ratatui::buffer::Buffer, y: u16, x_end: u16) -> String {
        let mut s = String::new();
        let mut skip = false;
        for x in 0..x_end {
            if skip {
                skip = false;
                continue;
            }
            let sym = buf[(x, y)].symbol();
            s.push_str(sym);
            if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                skip = true;
            }
        }
        s
    }

    #[test]
    fn todo_panel_closed_thinking_box_and_lunar_footer_work() {
        let backend = TestBackend::new(160, 46);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;
        app.local_pending_reply = None;
        app.todos.clear();

        // 1. `/todo` and `/TODO:` in center composer work case-insensitively with zero backend turn (0 token cost)
        let msg_before = app.messages.len();
        for ch in "/todo 完成验收测试以及超长文本自动换行显示检查看看能不能顺利折行到第二行".chars()
        {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert_eq!(app.todos.len(), 1);
        assert!(
            !app.is_waiting_response(),
            "/todo must stay purely local with 0 backend call"
        );
        assert_eq!(
            app.messages.len(),
            msg_before,
            "/todo must not append chat turn"
        );

        for ch in "/TODO: 整理实验记录".chars() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        for extra in 3..=9 {
            let cmd = format!("/ToDo 今日检查第 {extra} 项");
            for ch in cmd.chars() {
                handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
            }
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        }
        assert_eq!(app.todos.len(), 9);
        assert!(!app.is_waiting_response());

        // Scroll back to top so item 1 (wrapped multi-line) and scrollbar are both inspectable
        app.todo_scroll = 0;
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw wrapped overflowing todo panel");

        // 2. Overflowing TODO items auto-show scrollbar and scroll on mouse wheel
        let sb_rect = app
            .hits
            .todo_scrollbar
            .expect("overflowing TODO list should show scrollbar");
        let todo_panel = app.hits.todo_panel_rect.expect("todo_panel_rect");
        let hit0 = app.hits.todo_row_hits[0];
        let first_text = row_line(terminal.backend().buffer(), hit0.row_rect.y, 38);
        assert!(first_text.contains("[ ]"));
        let wrapped_block: String = (0..3)
            .map(|dy| row_line(terminal.backend().buffer(), hit0.row_rect.y + dy, 38))
            .collect();
        assert!(
            wrapped_block.contains("折行到第二行"),
            "wrapped={wrapped_block}"
        );

        // Mouse wheel scrolls down inside TODO panel
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: todo_panel.x + 2,
                row: todo_panel.y + 2,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.todo_scroll > 0);
        // Drag/click bottom of scrollbar jumps to max scroll
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: sb_rect.x,
                row: sb_rect.bottom().saturating_sub(1),
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: sb_rect.x,
                row: sb_rect.bottom().saturating_sub(1),
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.todo_scroll, app.todo_max_scroll);

        // Reset scroll to top for click & right-click delete tests
        app.todo_scroll = 0;
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("redraw from top");
        let top_hit = app.hits.todo_row_hits[0];
        let target_id = top_hit.todo_id;
        let target_cb = top_hit.checkbox_rect.expect("line 0 has checkbox");

        // 3a. Left-click on TODO text copies text WITHOUT toggling completion state
        app.last_copied_text = None;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: top_hit.row_rect.x + 3,
                row: top_hit.row_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(
            !app.todos.iter().find(|t| t.id == target_id).unwrap().done,
            "clicking TODO text must copy text, not toggle completion"
        );
        assert!(
            app.last_copied_text
                .as_deref()
                .is_some_and(|s| s.contains("完成验收测试")),
            "expected copied TODO text, got {:?}",
            app.last_copied_text
        );

        // 3b. Left-click trailing checkbox toggles done == true and renders [✓]
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: target_cb.x + 1,
                row: target_cb.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.todos.iter().find(|t| t.id == target_id).unwrap().done);

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw checked todo & footer");
        let buf = terminal.backend().buffer();
        let checked_row = row_line(buf, target_cb.y, 38);
        assert!(checked_row.contains("[✓]"));

        // 4. Bottom-left footer row renders Gregorian + Chinese Lunar date
        let footer = row_line(buf, 45, 60);
        assert!(
            footer.contains("农历") && footer.contains("周"),
            "footer={footer}"
        );

        // 5. Right-click TODO item opens TodoContextMenu and clicking "删除待办" deletes it
        let before_count = app.todos.len();
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: top_hit.row_rect.x + 2,
                row: top_hit.row_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::TodoContextMenu { todo_id, .. } if todo_id == target_id
        ));
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw TodoContextMenu");
        let menu_inner = app.hits.context_menu_items_inner.expect("todo menu items");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 1,
                row: menu_inner.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));
        assert_eq!(app.todos.len(), before_count - 1);
        assert!(!app.todos.iter().any(|t| t.id == target_id));

        // 6. Rolling over calendar date prunes previous day's TODO items automatically
        app.last_todo_date = "1999-01-01".into();
        for t in &mut app.todos {
            t.created_date = "1999-01-01".into();
        }
        app.on_tick();
        assert!(app.todos.is_empty());
    }

    #[test]
    fn locked_session_preserves_input_and_warns_without_spawning_agy() {
        let mut app = App::new();
        app.demo_anim = false;
        app.transcript_pending = false;
        app.live_backend = true;
        app.sessions = vec![sessions::SessionItem {
            id: "locked-conv-1".into(),
            title: "被占用会话".into(),
            preview: "".into(),
            workspace: "/tmp".into(),
            updated_at: "2026-11-14 18:10:00".into(),
        }];
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();
        app.simulated_locked_sessions.insert("locked-conv-1".into());

        app.input = InputBuffer::from_text("你觉得还有什么功能可以加入的");
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);

        assert!(!app.is_waiting_response());
        assert_eq!(app.input.text, "你觉得还有什么功能可以加入的");
        assert!(app.messages.last().is_some_and(|m| {
            m.role == app::MessageRole::System && m.content.contains("会话锁占用中")
        }));
    }

    #[test]
    fn parallel_multi_session_turns_and_steady_ime_cursor_anchor_work() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;
        app.sessions = vec![
            sessions::SessionItem {
                id: "sess-a".into(),
                title: "并行任务A".into(),
                preview: "".into(),
                workspace: "/mnt/mydata/Antigravity".into(),
                updated_at: "2026-11-14 19:00:00".into(),
            },
            sessions::SessionItem {
                id: "sess-b".into(),
                title: "并行任务B".into(),
                preview: "".into(),
                workspace: "/mnt/mydata/Antigravity".into(),
                updated_at: "2026-11-14 18:59:00".into(),
            },
        ];
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        // 1. Start active turn on sess-a
        let tx_a = app.inject_mock_active_turn("sess-a", "分析模块A");
        assert!(app.is_waiting_response());
        assert!(app.is_session_running_turn("sess-a"));

        // 2. Switch to sess-b: sess-b itself is idle, while sess-a keeps running in background
        app.select_session_index(1);
        assert_eq!(app.selected_session, 1);
        assert!(!app.is_waiting_response());
        assert!(app.is_session_running_turn("sess-a"));
        assert!(app.has_any_running_animation());

        // Left sidebar renders a live spinner next to "并行任务A"
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw sidebar spinner");
        let buf = terminal.backend().buffer();
        let spin_chars = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        let found_spinner = (0..42u16).any(|y| {
            let line = row_line(buf, y, 42);
            line.contains("并行任务A") && spin_chars.iter().any(|ch| line.contains(*ch))
        });
        assert!(
            found_spinner,
            "expected running spinner on 并行任务A in sidebar"
        );

        // 3. Start a second concurrent turn on sess-b simultaneously
        let _tx_b = app.inject_mock_active_turn("sess-b", "编写测试B");
        assert_eq!(app.active_turn_count(), 2);
        assert!(app.is_waiting_response());
        assert!(app.is_session_running_turn("sess-b"));

        // 4. Ctrl+X cancels ONLY the viewed session (sess-b), leaving sess-a running
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
            false,
        );
        assert!(!app.is_session_running_turn("sess-b"));
        assert!(app.is_session_running_turn("sess-a"));
        assert_eq!(app.active_turn_count(), 1);

        // 5. Complete sess-a in background while still viewing sess-b
        tx_a.send(sessions::AgyTurnOutcome {
            requested_session_id: "sess-a".into(),
            real_conversation_id: None,
            response_text: Some("模块A分析完毕".into()),
            error_message: None,
            custom_title: None,
            cancelled: false,
        })
        .expect("send mock outcome");
        app.on_tick();
        assert_eq!(app.selected_session, 1);
        assert_eq!(app.active_turn_count(), 0);
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("后台任务已完成") && t.contains("并行任务A"))
        );

        // Switch back to sess-a and verify buffered reply arrived cleanly
        app.select_session_index(0);
        assert!(
            app.messages
                .iter()
                .any(|m| m.content.contains("模块A分析完毕"))
        );

        // 6. Verify IME hardware cursor stays anchored in composer even during blink-off phase
        app.input = InputBuffer::from_text("你好世界");
        for _ in 0..20 {
            if !app.cursor_blink_visible() {
                break;
            }
            std::thread::sleep(Duration::from_millis(45));
        }
        assert!(
            !app.cursor_blink_visible(),
            "expected blink-off phase for steady cursor anchor test"
        );
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw composer during blink-off");
        let comp = app.hits.composer_rect.expect("composer_rect");
        let cursor = terminal
            .get_cursor_position()
            .expect("cursor position stays anchored");
        assert_eq!(cursor.x, comp.x + 2 + 2 + 8);
        assert_eq!(cursor.y, comp.y + 1);
    }

    #[test]
    fn bottom_footer_renders_pipe_separated_cpu_and_memory_and_session_switch_never_persists_in_test_mode()
     {
        let backend = TestBackend::new(160, 46);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.sys_cpu_pct = Some(23.5);
        app.sys_mem = Some(sessions::MemUsageSnapshot {
            used_gib: 12.8,
            total_gib: 30.7,
            percent: 41.7,
        });
        app.logged_in_account = Some("tester.account@gmail.com".to_string());

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw footer");
        let buf = terminal.backend().buffer();
        let footer = row_line(buf, 45, 160);
        assert!(footer.contains("农历"), "footer={footer}");
        assert!(
            footer.contains(" | CPU 23.5% | 内存 12.8/30.7G (42%)"),
            "footer={footer}"
        );
        assert!(
            footer
                .trim_end()
                .ends_with("tester.account@gmail.com  \u{F013}"),
            "expected right-aligned logged-in account followed by bracketless gear in bottom-right corner: {footer}"
        );
        let settings_hit = app.hits.settings_btn.expect("footer settings_btn hit zone");
        assert_eq!(settings_hit.y, 45);
        assert_eq!(settings_hit.width, 3);
        assert!(footer.find("tester.account@gmail.com").unwrap() < settings_hit.x as usize);

        // Verify persist == false guard compiles and executes safely without touching real user state
        app.persist_active_session_if(false);
    }

    #[test]
    fn right_click_does_not_jump_and_private_mode_masks_titles_and_blocks_search() {
        use crate::app::{ChatMessage, MessageRole, SidebarTreeRow};

        let backend = TestBackend::new(160, 44);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;

        let ws_path = "/tmp/ws_private_demo".to_string();
        app.sessions = vec![
            SessionItem {
                id: "sess-a".into(),
                title: "公开会话Alpha".into(),
                preview: "公开会话Alpha专属消息".into(),
                workspace: ws_path.clone(),
                updated_at: "2026-11-14 19:00:00".into(),
            },
            SessionItem {
                id: "sess-b".into(),
                title: "机密项目Beta".into(),
                preview: "机密项目Beta秘密摘要".into(),
                workspace: ws_path.clone(),
                updated_at: "2026-11-14 19:05:00".into(),
            },
        ];
        app.selected_session = 0;
        app.messages = vec![ChatMessage {
            role: MessageRole::Assistant,
            timestamp: "2026-11-14 19:00:01".into(),
            thinking: None,
            content: "当前活跃对话是公开会话Alpha专属消息".into(),
        }];
        app.chat_cache.key = None;
        app.rebuild_sidebar_tree();

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("initial draw");

        // 1. Right-click sess-b (tree row 2) -> opens SessionContextMenu for sess-b WITHOUT switching away from sess-a!
        let sb = app.hits.sidebar_inner.expect("sidebar_inner");
        let row_b = app
            .sidebar_tree_rows
            .iter()
            .position(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
            .expect("sess-b tree row");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 5,
                row: sb.y + row_b as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(
            app.selected_session, 0,
            "right click must not change active session"
        );
        assert_eq!(app.active_session_title(), "公开会话Alpha");
        assert!(
            app.messages
                .iter()
                .any(|m| m.content.contains("公开会话Alpha专属消息"))
        );
        match &app.modal {
            ModalState::SessionContextMenu {
                session_id,
                session_title,
                items,
                ..
            } => {
                assert_eq!(session_id, "sess-b");
                assert_eq!(session_title, "机密项目Beta");
                assert!(items.contains(&app::SessionMenuAction::TogglePrivate(false)));
            }
            other => panic!("expected SessionContextMenu for sess-b, got {other:?}"),
        }

        // 2. Click "开启私密模式" in SessionContextMenu -> sess-b title becomes "********" while sess-a stays active
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw session context menu");
        let menu_inner = app.hits.context_menu_items_inner.expect("menu items");
        let priv_row_idx = match &app.modal {
            ModalState::SessionContextMenu { items, .. } => items
                .iter()
                .position(|it| *it == app::SessionMenuAction::TogglePrivate(false))
                .expect("TogglePrivate item index"),
            _ => unreachable!(),
        };
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 2,
                row: menu_inner.y + priv_row_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));
        assert_eq!(app.selected_session, 0);

        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw after enabling session private mode");
        let buf_priv = terminal.backend().buffer();
        let sb_text_priv = (sb.y..sb.bottom())
            .map(|r| row_line(buf_priv, r, sb.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            sb_text_priv.contains("********"),
            "private session should render as asterisks: {sb_text_priv}"
        );
        assert!(
            !sb_text_priv.contains("机密项目Beta"),
            "original private title must not appear in sidebar: {sb_text_priv}"
        );
        assert!(sb_text_priv.contains("公开会话Alpha"));
        assert!(
            sb_text_priv.contains("ws_private_demo"),
            "session-only private mode must not hide workspace folder name: {sb_text_priv}"
        );

        // 3. Searching private session title / preview / asterisks cannot match sess-b
        app.sidebar_search_active = true;
        for query in ["机密", "Beta", "秘密摘要", "***"] {
            app.sidebar_search_query = InputBuffer::from_text(query);
            app.rebuild_sidebar_tree();
            assert!(
                !app.sidebar_tree_rows
                    .iter()
                    .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. })),
                "private session must not match search query {query:?}"
            );
        }
        app.sidebar_search_query = InputBuffer::from_text("公开");
        app.rebuild_sidebar_tree();
        assert!(
            app.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 0, .. }))
        );
        app.clear_sidebar_search();

        // 4. Right-clicking private sess-b shows masked header "********" and clicking "关闭私密模式" restores original title
        let row_b2 = app
            .sidebar_tree_rows
            .iter()
            .position(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
            .expect("sess-b row 2");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 5,
                row: sb.y + row_b2 as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        match &app.modal {
            ModalState::SessionContextMenu {
                session_title,
                items,
                ..
            } => {
                assert_eq!(session_title, "********");
                assert!(items.contains(&app::SessionMenuAction::TogglePrivate(true)));
            }
            other => panic!("expected SessionContextMenu for private sess-b, got {other:?}"),
        }
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw menu for private session");
        let menu_inner2 = app.hits.context_menu_items_inner.expect("menu items 2");
        let unpriv_row_idx = match &app.modal {
            ModalState::SessionContextMenu { items, .. } => items
                .iter()
                .position(|it| *it == app::SessionMenuAction::TogglePrivate(true))
                .expect("TogglePrivate(true) item index"),
            _ => unreachable!(),
        };
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner2.x + 2,
                row: menu_inner2.y + unpriv_row_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw after disabling session private mode");
        let sb_text_restored = (sb.y..sb.bottom())
            .map(|r| row_line(terminal.backend().buffer(), r, sb.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            sb_text_restored.contains("机密项目Beta"),
            "original title must be restored after turning off private mode: {sb_text_restored}"
        );
        app.sidebar_search_active = true;
        app.sidebar_search_query = InputBuffer::from_text("Beta");
        app.rebuild_sidebar_tree();
        assert!(
            app.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
        );
        app.clear_sidebar_search();

        // 5. Right-clicking workspace header toggles workspace-level Private Mode on ALL sessions inside it
        let ws_row = app
            .sidebar_tree_rows
            .iter()
            .position(|r| matches!(r, SidebarTreeRow::WorkspaceHeader { .. }))
            .expect("workspace header row");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 3,
                row: sb.y + ws_row as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::WorkspaceContextMenu { .. }));
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw workspace menu");
        let ws_menu_inner = app.hits.context_menu_items_inner.expect("ws menu items");
        let ws_priv_idx = match &app.modal {
            ModalState::WorkspaceContextMenu { items, .. } => items
                .iter()
                .position(|it| *it == app::WorkspaceMenuAction::TogglePrivate(false))
                .expect("workspace TogglePrivate(false)"),
            _ => unreachable!(),
        };
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ws_menu_inner.x + 2,
                row: ws_menu_inner.y + ws_priv_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.active_session_title(), "*********");
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw workspace private active");
        let sb_text_ws_priv = (sb.y..sb.bottom())
            .map(|r| row_line(terminal.backend().buffer(), r, sb.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !sb_text_ws_priv.contains("ws_private_demo"),
            "workspace folder name must be masked in folder private mode: {sb_text_ws_priv}"
        );
        assert!(
            sb_text_ws_priv.contains("***************"),
            "workspace folder name should render as 15 asterisks: {sb_text_ws_priv}"
        );
        assert!(!sb_text_ws_priv.contains("公开会话Alpha"));
        assert!(!sb_text_ws_priv.contains("机密项目Beta"));

        // Neither folder name nor session titles/asterisks can be searched while folder is private
        app.sidebar_search_active = true;
        for query in ["ws_private_demo", "private_demo", "公开", "机密", "*"] {
            app.sidebar_search_query = InputBuffer::from_text(query);
            app.rebuild_sidebar_tree();
            assert!(
                app.sidebar_tree_rows.is_empty(),
                "private workspace & child sessions must not match search query {query:?}"
            );
        }
        app.clear_sidebar_search();

        // Turn off workspace private mode via right-click menu -> folder header shows masked title,
        // and clicking "关闭私密模式" restores folder name + both session titles!
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 3,
                row: sb.y + ws_row as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        match &app.modal {
            ModalState::WorkspaceContextMenu {
                workspace_label,
                items,
                ..
            } => {
                assert_eq!(workspace_label, "***************");
                assert!(items.contains(&app::WorkspaceMenuAction::TogglePrivate(true)));
            }
            other => panic!("expected WorkspaceContextMenu for private folder, got {other:?}"),
        }
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw workspace menu off");
        let ws_menu_inner2 = app.hits.context_menu_items_inner.expect("ws menu items 2");
        let ws_unpriv_idx = match &app.modal {
            ModalState::WorkspaceContextMenu { items, .. } => items
                .iter()
                .position(|it| *it == app::WorkspaceMenuAction::TogglePrivate(true))
                .expect("workspace TogglePrivate(true)"),
            _ => unreachable!(),
        };
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ws_menu_inner2.x + 2,
                row: ws_menu_inner2.y + ws_unpriv_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("draw workspace restored");
        let sb_text_ws_restored = (sb.y..sb.bottom())
            .map(|r| row_line(terminal.backend().buffer(), r, sb.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            sb_text_ws_restored.contains("ws_private_demo"),
            "workspace folder name should return after turning off folder private mode: {sb_text_ws_restored}"
        );
        assert_eq!(app.active_session_title(), "公开会话Alpha");
        assert!(app.sessions.iter().any(|s| s.title == "机密项目Beta"));
    }

    #[test]
    fn context_menus_have_no_leading_symbols_and_composer_plus_button_uploads_files() {
        use crate::sessions::{RightFileEntry, RightFileKind};
        use std::path::PathBuf;

        let backend = TestBackend::new(160, 44);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        let ws = env!("CARGO_MANIFEST_DIR").to_string();
        app.sessions = vec![SessionItem {
            id: "sess-ui-check".into(),
            title: "右键与上传验证".into(),
            preview: "测试内容".into(),
            workspace: ws.clone(),
            updated_at: "2026-11-14 20:30:00".into(),
        }];
        app.selected_session = 0;
        app.right_files = vec![RightFileEntry {
            full_path: PathBuf::from(&ws).join("Cargo.toml"),
            label: "Cargo.toml".into(),
            kind: RightFileKind::GitModified,
        }];
        app.todos = vec![crate::sessions::TodoItem {
            id: 1,
            text: "检查右键无符号".into(),
            done: false,
            created_date: app.last_todo_date.clone(),
        }];
        app.rebuild_sidebar_tree();

        // 1. All 4 right-click context menus render pure event names with zero leading symbols (no ＋, ↗, >_, ▸)
        let forbidden = ['＋', '↗', '>', '▸'];
        let assert_menu_pure = |term: &Terminal<TestBackend>, a: &App, expected: &[&str]| {
            let menu_r = a.hits.context_menu_items_inner.expect("menu items inner");
            let buf = term.backend().buffer();
            let txt = (menu_r.y..menu_r.bottom())
                .map(|r| row_line(buf, r, menu_r.right()))
                .collect::<Vec<_>>()
                .join("\n");
            for sym in forbidden {
                assert!(
                    !txt.contains(sym),
                    "context menu leaked symbol {sym:?}:\n{txt}"
                );
            }
            for item in expected {
                assert!(txt.contains(item), "missing menu item {item:?}:\n{txt}");
            }
        };

        app.open_workspace_context_menu(ws.clone(), "ws".into(), 6, 5);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert_menu_pure(
            &terminal,
            &app,
            &[
                "新增会话",
                "打开对应目录",
                "在此打开终端",
                "开启私密模式",
                "添加新工作区",
            ],
        );
        app.close_modal();

        app.open_session_context_menu(0, 6, 6);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert_menu_pure(
            &terminal,
            &app,
            &["重命名会话", "置顶会话", "开启私密模式", "删除会话"],
        );
        app.close_modal();

        app.open_right_file_context_menu(0, 130, 20);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert_menu_pure(&terminal, &app, &["打开所在目录"]);
        app.close_modal();

        app.open_todo_context_menu(1, 10, 35);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert_menu_pure(&terminal, &app, &["删除待办", "复制待办"]);
        app.close_modal();

        // 2. Composer renders `[ + ]` on the top-right of input editor without gray bg_surface
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let plus_btn = app.hits.upload_file_btn.expect("upload_file_btn hit zone");
        let buf = terminal.backend().buffer();
        let plus_txt = row_line(buf, plus_btn.y, plus_btn.right());
        assert!(plus_txt.ends_with("[ + ]"), "plus_txt={plus_txt:?}");
        assert_eq!(buf[(plus_btn.x + 2, plus_btn.y)].bg, app.theme.bg_panel);
        assert_ne!(buf[(plus_btn.x + 2, plus_btn.y)].bg, app.theme.bg_surface);

        // 3. Clicking `[ + ]` in test mode opens non-GUI file picker safely, and attach_uploaded_files inserts @refs
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: plus_btn.x + 2,
                row: plus_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::FilePicker { .. }));
        app.close_modal();

        let uploaded = vec![
            PathBuf::from(&ws).join("Cargo.toml"),
            PathBuf::from("/tmp/demo pic.png"),
        ];
        assert_eq!(app.attach_uploaded_files(&uploaded), 2);
        assert_eq!(app.input.text, "@Cargo.toml @\"/tmp/demo pic.png\" ");
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("已添加 2 个本地文件"))
        );
    }

    #[test]
    fn composer_four_way_arrows_mouse_click_insert_toggle_and_alt_session_switch_work() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = group_sessions_by_workspace(vec![
            SessionItem {
                id: "s1".into(),
                title: "会话一".into(),
                preview: "".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-11-15 10:00:00".into(),
            },
            SessionItem {
                id: "s2".into(),
                title: "会话二".into(),
                preview: "".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-11-15 09:50:00".into(),
            },
            SessionItem {
                id: "s3".into(),
                title: "会话三".into(),
                preview: "".into(),
                workspace: "/tmp/ws-beta".into(),
                updated_at: "2026-11-15 09:40:00".into(),
            },
        ]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        app.input = InputBuffer::from_text("第一行你好\n第二行XY\n第三行末尾abcd");
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let ed_rect = app
            .hits
            .composer_editor_rect
            .expect("composer_editor_rect populated");
        assert!(ed_rect.height >= 3);

        // 1. Plain Up / Down / Left / Right navigate composer cursor and NEVER switch sessions
        let start_cursor = app.input.char_cursor;
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Up), false);
        assert_eq!(app.selected_session, 0);
        assert!(app.input.char_cursor < start_cursor);
        let row1_cursor = app.input.char_cursor;
        assert_eq!(app.input.text.chars().nth(row1_cursor), Some('\n'));

        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Up), false);
        assert_eq!(app.selected_session, 0);
        assert_eq!(
            app.input.text.chars().nth(app.input.char_cursor),
            Some('\n')
        ); // end of row 0

        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Left), false);
        assert_eq!(
            app.input.text.chars().nth(app.input.char_cursor),
            Some('好')
        );
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Down), false);
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Down), false);
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Right), false);
        assert_eq!(app.selected_session, 0);

        // 2. Alt+Down / Alt+Up switch sessions; Alt+PageDown / Alt+PageUp switch workspaces
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Down, KeyModifiers::ALT),
            false,
        );
        assert_eq!(app.selected_session, 1);
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Up, KeyModifiers::ALT),
            false,
        );
        assert_eq!(app.selected_session, 0);
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::PageDown, KeyModifiers::ALT),
            false,
        );
        assert_eq!(app.selected_session, 2);
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::PageUp, KeyModifiers::ALT),
            false,
        );
        assert_eq!(app.selected_session, 0);

        // 3. Mouse left-click inside composer places cursor accurately and clears sidebar search focus
        app.sidebar_search_active = true;
        // Row 0 text: "第一行你好" -> cols: '第'(0..2), '一'(2..4), '行'(4..6), '你'(6..8), '好'(8..10)
        // Clicking rel_col = 6 (left cell of '你', index 3)
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ed_rect.x + 2 + 6,
                row: ed_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.sidebar_search_active);
        assert_eq!(app.input.char_cursor, 3);
        assert_eq!(
            app.input.text.chars().nth(app.input.char_cursor),
            Some('你')
        );

        // Clicking right half of '你' (rel_col = 7) in Insert mode moves after '你' (index 4 = '好')
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ed_rect.x + 2 + 7,
                row: ed_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.input.char_cursor, 4);
        assert_eq!(
            app.input.text.chars().nth(app.input.char_cursor),
            Some('好')
        );

        // Clicking past end of row 1 places cursor right before second '\n' (index 11)
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ed_rect.x + 2 + 25,
                row: ed_rect.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.input.char_cursor, 11);
        assert_eq!(
            app.input.text.chars().nth(app.input.char_cursor),
            Some('\n')
        );

        // 4. Insert key toggles Overwrite (OVR) vs Insert (INS) mode + block cursor rendering
        assert!(!app.overwrite_mode);
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Insert), false);
        assert!(app.overwrite_mode);
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("OVR") || t.contains("改写"))
        );

        // Clicking right half of '你' (rel_col = 7) in Overwrite mode targets '你' itself (index 3)
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ed_rect.x + 2 + 7,
                row: ed_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.input.char_cursor, 3);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let ni_cell = &buf[(ed_rect.x + 2 + 6, ed_rect.y)];
        assert_eq!(ni_cell.bg, app.theme.accent_brand);
        assert_eq!(ni_cell.fg, app.theme.bg_panel);

        // Typing '他' in Overwrite mode replaces '你' -> "第一行他好..."
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char('他')), false);
        assert!(app.input.text.starts_with("第一行他好\n"));

        // Pressing Insert again returns to Insert mode and inserts '们' before '好'
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Insert), false);
        assert!(!app.overwrite_mode);
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char('们')), false);
        assert!(app.input.text.starts_with("第一行他们好\n"));

        // Empty composer in Overwrite mode renders block glyph '█'
        app.overwrite_mode = true;
        app.input.take();
        app.note_user_input();
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let empty_row = row_line(terminal.backend().buffer(), ed_rect.y, ed_rect.right());
        assert!(empty_row.contains("❯ █"), "empty_row={empty_row:?}");
    }

    #[test]
    fn ctrl_c_copies_without_quitting() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.messages = vec![crate::app::ChatMessage {
            role: crate::app::MessageRole::Assistant,
            timestamp: "2026-11-16 13:30:00".into(),
            thinking: None,
            content: "测试复制内容 Ctrl+C 不退出".into(),
        }];
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        // 1. Ctrl+C when nothing selected and input empty -> never quits, shows hint toast
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            false,
        );
        assert!(!app.should_quit);
        assert!(app.active_copy_toast().is_some());

        // 2. Ctrl+C with non-empty composer input -> copies input text without quitting or clearing
        app.input = InputBuffer::from_text("待复制的草稿内容");
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            false,
        );
        assert!(!app.should_quit);
        assert_eq!(app.last_copied_text.as_deref(), Some("待复制的草稿内容"));
        assert_eq!(app.input.text, "待复制的草稿内容");

        // 3. Ctrl+C / Ctrl+Shift+C with active chat selection -> copies selected chat text without quitting
        let target_line = app
            .iter_rendered_chat_lines()
            .position(|l| {
                let txt: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
                txt.contains("测试复制内容")
            })
            .expect("rendered chat line");
        app.chat_selection = Some(crate::app::ChatSelection {
            anchor: crate::app::TextPos {
                line: target_line,
                col: 0,
            },
            focus: crate::app::TextPos {
                line: target_line,
                col: 120,
            },
            dragging: false,
        });
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(
                KeyCode::Char('C'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT,
            ),
            false,
        );
        assert!(!app.should_quit);
        assert!(
            app.last_copied_text
                .as_deref()
                .is_some_and(|t| t.contains("测试复制内容 Ctrl+C 不退出"))
        );
    }

    #[test]
    fn left_bottom_tabs_switch_between_todo_and_token_usage_and_outline_pins_latest() {
        use crate::app::{LeftBottomTab, TokenStatsTab};
        use crate::sessions::{
            ModelTokenSummary, SessionTokenSummary, TokenBucketTotals, TokenUsageSummary,
            today_local_ymd_str,
        };

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = group_sessions_by_workspace(vec![
            SessionItem {
                id: "s-pub".into(),
                title: "公开会话".into(),
                preview: String::new(),
                workspace: "/tmp/ws1".into(),
                updated_at: "2026-11-17 12:00:00".into(),
            },
            SessionItem {
                id: "s-priv".into(),
                title: "私密项目".into(),
                preview: String::new(),
                workspace: "/tmp/ws1".into(),
                updated_at: "2026-11-17 11:00:00".into(),
            },
        ]);
        app.private_session_ids.insert("s-priv".into());
        app.selected_session = 0;
        app.rebuild_sidebar_tree();

        let today_ymd = today_local_ymd_str();
        let (cur_y, cur_m, _, _) = crate::sessions::now_local_ymd();
        let (prev_y, prev_m) = if cur_m == 1 {
            (cur_y - 1, 12)
        } else {
            (cur_y, cur_m - 1)
        };
        let prev_month_ymd = format!("{prev_y:04}-{prev_m:02}-15");
        let mut daily_totals = std::collections::BTreeMap::new();
        daily_totals.insert(prev_month_ymd, 4_200_000);
        daily_totals.insert(today_ymd, 10_300_000);
        app.token_usage = TokenUsageSummary {
            all_time: TokenBucketTotals {
                input_tokens: 56_500_000,
                cache_read_tokens: 489_200_000,
                output_tokens: 4_450_000,
                step_count: 4244,
                ..Default::default()
            },
            today: TokenBucketTotals {
                input_tokens: 1_200_000,
                cache_read_tokens: 8_800_000,
                output_tokens: 300_000,
                step_count: 42,
                ..Default::default()
            },
            last_7d: TokenBucketTotals {
                input_tokens: 20_000_000,
                cache_read_tokens: 180_000_000,
                output_tokens: 2_000_000,
                step_count: 888,
                ..Default::default()
            },
            current_session: TokenBucketTotals {
                input_tokens: 30_000_000,
                cache_read_tokens: 250_000_000,
                output_tokens: 2_500_000,
                step_count: 1500,
                ..Default::default()
            },
            session_count: 2,
            per_session: vec![
                SessionTokenSummary {
                    session_id: "s-pub".into(),
                    totals: TokenBucketTotals {
                        input_tokens: 30_000_000,
                        cache_read_tokens: 250_000_000,
                        output_tokens: 2_500_000,
                        step_count: 1500,
                        ..Default::default()
                    },
                    last_active_ymd: "2026-11-17".into(),
                },
                SessionTokenSummary {
                    session_id: "s-priv".into(),
                    totals: TokenBucketTotals {
                        input_tokens: 26_500_000,
                        cache_read_tokens: 239_200_000,
                        output_tokens: 1_950_000,
                        step_count: 2744,
                        ..Default::default()
                    },
                    last_active_ymd: "2026-11-16".into(),
                },
                SessionTokenSummary {
                    session_id: "s-extra-1".into(),
                    totals: TokenBucketTotals {
                        input_tokens: 1_000_000,
                        cache_read_tokens: 9_000_000,
                        output_tokens: 200_000,
                        step_count: 50,
                        ..Default::default()
                    },
                    last_active_ymd: "2026-11-15".into(),
                },
                SessionTokenSummary {
                    session_id: "s-extra-2".into(),
                    totals: TokenBucketTotals {
                        input_tokens: 500_000,
                        cache_read_tokens: 4_500_000,
                        output_tokens: 100_000,
                        step_count: 25,
                        ..Default::default()
                    },
                    last_active_ymd: "2026-11-14".into(),
                },
            ],
            today_per_session: vec![SessionTokenSummary {
                session_id: "s-pub".into(),
                totals: TokenBucketTotals {
                    input_tokens: 1_200_000,
                    cache_read_tokens: 8_800_000,
                    output_tokens: 300_000,
                    step_count: 42,
                    ..Default::default()
                },
                last_active_ymd: "2026-11-26".into(),
            }],
            all_time_by_model: vec![
                ModelTokenSummary {
                    model: "Gemini 4 Neon".into(),
                    totals: TokenBucketTotals {
                        input_tokens: 40_000_000,
                        cache_read_tokens: 360_000_000,
                        output_tokens: 3_000_000,
                        step_count: 3000,
                        ..Default::default()
                    },
                },
                ModelTokenSummary {
                    model: "Gemini 4 Hydrogen".into(),
                    totals: TokenBucketTotals {
                        input_tokens: 16_500_000,
                        cache_read_tokens: 129_200_000,
                        output_tokens: 1_450_000,
                        step_count: 1244,
                        ..Default::default()
                    },
                },
            ],
            today_by_model: vec![ModelTokenSummary {
                model: "Gemini 4 Neon".into(),
                totals: TokenBucketTotals {
                    input_tokens: 1_200_000,
                    cache_read_tokens: 8_800_000,
                    output_tokens: 300_000,
                    step_count: 42,
                    ..Default::default()
                },
            }],
            current_session_by_model: vec![ModelTokenSummary {
                model: "Gemini 4 Neon".into(),
                totals: TokenBucketTotals {
                    input_tokens: 30_000_000,
                    cache_read_tokens: 250_000_000,
                    output_tokens: 2_500_000,
                    step_count: 1500,
                    ..Default::default()
                },
            }],
            daily_totals,
        };

        // Populate 40 summarized conversation turns to verify bottom-pinned outline below TokenStats
        app.messages = (1..=40)
            .flat_map(|i| {
                [
                    crate::app::ChatMessage {
                        role: crate::app::MessageRole::User,
                        timestamp: format!("2026-11-17 10:{:02}:00", i % 60),
                        thinking: None,
                        content: "评估一下吧".into(),
                    },
                    crate::app::ChatMessage {
                        role: crate::app::MessageRole::Assistant,
                        timestamp: format!("2026-11-17 10:{:02}:10", i % 60),
                        thinking: None,
                        content: format!("### 议题第{i}号方案\n\n详情如下。"),
                    },
                ]
            })
            .collect();
        app.chat_cache.key = None;

        // 1. Left-bottom starts on TODO and shows only `TODO` and `汇率`;
        //    Right-top standalone `Token统计` starts on `热力` (GitHub contribution grid)
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert_eq!(app.left_bottom_tab, LeftBottomTab::Todo);
        assert_eq!(app.token_stats_tab, TokenStatsTab::Heatmap);
        let tab_border_y = app.hits.left_bottom_todo_tab.expect("todo tab rect").y;
        let tab_border = row_line(terminal.backend().buffer(), tab_border_y, 38);
        assert!(tab_border.contains("TODO"), "border={tab_border}");
        assert!(tab_border.contains("汇率"), "border={tab_border}");
        assert!(!tab_border.contains("Token记录"), "border={tab_border}");

        let stats_panel = app
            .hits
            .token_stats_panel_rect
            .expect("token_stats_panel_rect");
        let stats_hdr = row_line(
            terminal.backend().buffer(),
            stats_panel.y,
            stats_panel.right(),
        );
        assert!(
            stats_hdr.contains("热力")
                && stats_hdr.contains("当前")
                && stats_hdr.contains("今日")
                && stats_hdr.contains("总计")
                && stats_hdr.contains("Token统计"),
            "stats_hdr={stats_hdr}"
        );
        let heatmap_body: String = (stats_panel.y + 1..stats_panel.bottom().saturating_sub(1))
            .map(|y| row_line(terminal.backend().buffer(), y, stats_panel.right()))
            .collect::<Vec<_>>()
            .join("\n");
        let cur_ym_label = format!("{cur_y:04}年{cur_m:02}月");
        let prev_ym_label = format!("{prev_y:04}年{prev_m:02}月");
        assert!(
            heatmap_body.contains("一  二  三  四  五  六  日"),
            "heatmap={heatmap_body}"
        );
        assert!(heatmap_body.contains("■"), "heatmap={heatmap_body}");
        assert!(
            heatmap_body.contains(&cur_ym_label),
            "heatmap={heatmap_body}"
        );
        assert!(
            !heatmap_body.contains("少"),
            "legend must be removed: {heatmap_body}"
        );
        assert!(
            !heatmap_body.contains("峰值"),
            "peak must be removed: {heatmap_body}"
        );
        assert!(
            !heatmap_body.contains("累计"),
            "cumulative must be removed: {heatmap_body}"
        );

        // Clicking `[ ◂ ]` switches to the earliest recorded month and clamps there; `[ ▸ ]` returns
        let prev_btn = app
            .hits
            .heatmap_prev_month_btn
            .expect("heatmap_prev_month_btn");
        let next_btn = app
            .hits
            .heatmap_next_month_btn
            .expect("heatmap_next_month_btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: prev_btn.x + 1,
                row: prev_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let prev_body: String = (stats_panel.y + 1..stats_panel.bottom().saturating_sub(1))
            .map(|y| row_line(terminal.backend().buffer(), y, stats_panel.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(prev_body.contains(&prev_ym_label), "prev_body={prev_body}");

        // Clicking prev again stays clamped at earliest recorded month and shows clear boundary feedback
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: prev_btn.x + 1,
                row: prev_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.heatmap_month, Some((prev_y, prev_m)));
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("已是最早有记录的月份"))
        );

        // Clicking next returns to current month; clicking next again shows latest-month boundary feedback
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: next_btn.x + 1,
                row: next_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.heatmap_month, Some((cur_y, cur_m)));
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: next_btn.x + 1,
                row: next_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("已是当前最新月份"))
        );

        // Latest turn summarized cleanly and shown at bottom of outline
        assert!(app.auto_follow_outline);
        assert!(app.outline_scroll > 0);
        let ol_rect = app.hits.outline_inner.expect("outline_inner");
        let ol_rows: Vec<String> = (ol_rect.y..ol_rect.bottom())
            .map(|y| row_line(terminal.backend().buffer(), y, ol_rect.right()))
            .collect();
        assert!(
            ol_rows.iter().any(|r| r.contains("议题第40号方案")),
            "expected summarized latest turn in outline: {ol_rows:?}"
        );

        // Scrolling outline up disables auto-follow; submitting a new message re-pins to bottom
        app.scroll_outline_up(2);
        assert!(!app.auto_follow_outline);
        app.input = InputBuffer::from_text("新提问测试");
        app.submit_input_with_persistence(false);
        assert!(app.auto_follow_outline);

        // Keyboard Tab must NOT switch left-bottom tab
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Tab), false);
        assert_eq!(app.left_bottom_tab, LeftBottomTab::Todo);

        // 2. Click `当前`, `今日`, and `总计` tabs in right-top `Token统计` panel
        let cur_tab_rect = app
            .hits
            .token_stats_tab_btns
            .iter()
            .find(|(_, t)| *t == TokenStatsTab::CurrentSession)
            .map(|(r, _)| *r)
            .expect("current tab rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: cur_tab_rect.x + 1,
                row: cur_tab_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.token_stats_tab, TokenStatsTab::CurrentSession);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let cur_body: String = (stats_panel.y + 1..stats_panel.bottom().saturating_sub(1))
            .map(|y| row_line(terminal.backend().buffer(), y, stats_panel.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(cur_body.contains("2.83亿"), "cur_body={cur_body}");
        assert!(cur_body.contains("模型消耗"), "cur_body={cur_body}");
        assert!(cur_body.contains("Gemini 4 Neon"), "cur_body={cur_body}");

        let today_tab_rect = app
            .hits
            .token_stats_tab_btns
            .iter()
            .find(|(_, t)| *t == TokenStatsTab::Today)
            .map(|(r, _)| *r)
            .expect("today tab rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: today_tab_rect.x + 1,
                row: today_tab_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.token_stats_tab, TokenStatsTab::Today);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let today_body: String = (stats_panel.y + 1..stats_panel.bottom().saturating_sub(1))
            .map(|y| row_line(terminal.backend().buffer(), y, stats_panel.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(today_body.contains("1030万"), "today_body={today_body}");
        assert!(today_body.contains("模型消耗"), "today_body={today_body}");
        assert!(today_body.contains("会话排行"), "today_body={today_body}");

        let all_tab_rect = app
            .hits
            .token_stats_tab_btns
            .iter()
            .find(|(_, t)| *t == TokenStatsTab::AllTime)
            .map(|(r, _)| *r)
            .expect("all time tab rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: all_tab_rect.x + 1,
                row: all_tab_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.token_stats_tab, TokenStatsTab::AllTime);

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let body_lines: Vec<String> = (stats_panel.y + 1..stats_panel.bottom().saturating_sub(1))
            .map(|y| row_line(buf, y, stats_panel.right()))
            .collect();
        let body_joined = body_lines.join("\n");
        assert!(body_joined.contains("总计"), "body={body_joined}");
        assert!(body_joined.contains("5.50亿"), "body={body_joined}");
        assert!(body_joined.contains("$206.42"), "body={body_joined}");
        assert!(body_joined.contains("¥1379"), "body={body_joined}");
        assert!(body_joined.contains("缓90%"), "body={body_joined}");
        assert!(body_joined.contains("模型消耗"), "body={body_joined}");
        assert!(body_joined.contains("Gemini 4 Neon"), "body={body_joined}");
        assert!(!body_joined.contains("Token"), "body={body_joined}");

        // Scroll down reveals ranked sessions with private title masked (`****`)
        assert!(app.token_usage_max_scroll > 0);
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: stats_panel.x + 3,
                row: stats_panel.y + 2,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.token_usage_scroll > 0);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let scrolled_joined: String = (stats_panel.y + 1..stats_panel.bottom().saturating_sub(1))
            .map(|y| row_line(terminal.backend().buffer(), y, stats_panel.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            scrolled_joined.contains("公开会话"),
            "scrolled={scrolled_joined}"
        );
        assert!(
            scrolled_joined.contains("****"),
            "private session must be masked: {scrolled_joined}"
        );
        assert!(
            !scrolled_joined.contains("私密项目"),
            "private session leaked: {scrolled_joined}"
        );

        // 3. Click `TODO` tab -> switches cleanly back
        let todo_tab = app.hits.left_bottom_todo_tab.expect("todo tab rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: todo_tab.x + 2,
                row: todo_tab.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.left_bottom_tab, LeftBottomTab::Todo);
    }

    #[test]
    fn slash_command_sync_live_autocomplete_subargs_and_agy_passthrough_work() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;
        app.local_pending_reply = None;
        app.messages.clear();
        app.installed_skills = vec![crate::sessions::InstalledSkillInfo {
            name: "story-studio".into(),
            description: "历史与真实人物故事中文内容制作".into(),
        }];

        let type_str = |app: &mut App, s: &str| {
            for ch in s.chars() {
                handle_key_with_persistence(app, KeyEvent::from(KeyCode::Char(ch)), false);
            }
        };

        // 1. Typing `/` opens floating popup strictly above composer without disturbing status row y = 39
        type_str(&mut app, "/");
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let comp_rect = app.hits.composer_rect.expect("composer rect");
        let popup_rect = app.hits.slash_popup_area.expect("slash popup rect");
        assert!(
            popup_rect.bottom() <= comp_rect.y,
            "popup must anchor above composer: popup={popup_rect:?} comp={comp_rect:?}"
        );
        let status_row: String = (0..160u16)
            .map(|x| terminal.backend().buffer()[(x, 39)].symbol())
            .collect();
        assert!(!status_row.contains("Token"), "status_row={status_row}");

        let all_count = match app.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, is_subarg } => {
                assert!(!is_subarg);
                items.len()
            }
            other => panic!("expected CandidateList, got {other:?}"),
        };

        // 2. Typing letters (`c`, then `o`) progressively narrows candidates (`/compact`, `/config`, ...)
        type_str(&mut app, "c");
        let c_items = match app.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => items,
            other => panic!("expected /c CandidateList, got {other:?}"),
        };
        assert!(c_items.len() < all_count && c_items.len() >= 2);
        type_str(&mut app, "o");
        let co_items = match app.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => items,
            other => panic!("expected /co CandidateList, got {other:?}"),
        };
        assert!(co_items.len() <= c_items.len());
        assert!(co_items.iter().any(|i| i.display_cmd == "/compact"));

        // 3. Down/Up steps highlight; Esc dismisses popup instead of ConfirmQuit; typing re-opens
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Down), false);
        assert_eq!(app.slash_selected, 1);
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));
        assert!(matches!(
            app.slash_popup_state(),
            crate::app::SlashPopupState::Hidden
        ));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Backspace), false);
        assert!(matches!(
            app.slash_popup_state(),
            crate::app::SlashPopupState::CandidateList { .. }
        ));

        // 4. `/mode` + Tab fills `/mode ` and adapts sub-arg options (`/mode auto`, `/mode plan`)
        app.input.take();
        app.on_composer_text_edited();
        type_str(&mut app, "/mo");
        let mo_items = match app.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => items,
            other => panic!("expected /mo CandidateList, got {other:?}"),
        };
        let mode_idx = mo_items
            .iter()
            .position(|i| i.display_cmd == "/mode")
            .expect("/mode present");
        app.slash_selected = mode_idx;
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Tab), false);
        assert_eq!(app.input.text, "/mode ");
        let sub_items = match app.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, is_subarg } => {
                assert!(is_subarg);
                items
            }
            other => panic!("expected /mode subarg CandidateList, got {other:?}"),
        };
        let plan_idx = sub_items
            .iter()
            .position(|i| i.fill_text == "/mode plan")
            .expect("/mode plan present");
        app.slash_selected = plan_idx;
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert_eq!(app.exec_mode, crate::sessions::ExecutionMode::Plan);

        // 5. `/tok` + Enter completes & executes `/tokens` -> switches right-top `Token统计` tab to AllTime
        type_str(&mut app, "/tok");
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert_eq!(app.token_stats_tab, crate::app::TokenStatsTab::AllTime);

        // 6. `/compact` + Enter passes through to `agy` turn pipeline (NOT `"未知命令"`)
        let before_len = app.messages.len();
        type_str(&mut app, "/compact");
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert_eq!(app.messages.len(), before_len + 1);
        let compact_msg = app.messages.last().unwrap();
        assert_eq!(compact_msg.role, crate::app::MessageRole::User);
        assert_eq!(compact_msg.content, "/compact");
        assert!(app.is_waiting_response());
        app.local_pending_reply = None;

        // 7. Installed skill `/story-studio` shows up on `/sto`, Tabs cleanly, and forwards prompt
        type_str(&mut app, "/sto");
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Tab), false);
        assert_eq!(app.input.text, "/story-studio ");
        assert!(matches!(
            app.slash_popup_state(),
            crate::app::SlashPopupState::UsageHint { .. }
        ));
        type_str(&mut app, "人物传记");
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        let skill_msg = app.messages.last().unwrap();
        assert_eq!(skill_msg.role, crate::app::MessageRole::User);
        assert_eq!(skill_msg.content, "/story-studio 人物传记");
        app.local_pending_reply = None;

        // 8. Left-clicking a suggestion row triggers it (`/theme` -> opens Settings Theme tab)
        type_str(&mut app, "/theme");
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let (row_rect, _) = *app
            .hits
            .slash_suggestion_rows
            .first()
            .expect("slash suggestion row hit rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: row_rect.x + 2,
                row: row_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::Settings {
                tab: crate::app::SettingsTab::Theme,
                ..
            }
        ));
    }

    #[test]
    fn quick_tools_panel_renders_cny_100_fx_rates_and_refreshes() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let fx_tab = app
            .hits
            .left_bottom_fx_tab
            .expect("left_bottom_fx_tab hit rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: fx_tab.x + 1,
                row: fx_tab.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.left_bottom_tab, LeftBottomTab::FxRates);

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let qt_area = app.hits.todo_panel_rect.expect("todo_panel_rect hit rect");
        let buf = terminal.backend().buffer();
        let read_qt_row = |y: u16| -> String {
            let mut s = String::new();
            let mut skip = false;
            for col in qt_area.x..qt_area.right() {
                if skip {
                    skip = false;
                    continue;
                }
                let sym = buf[(col, y)].symbol();
                s.push_str(sym);
                if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                    skip = true;
                }
            }
            s
        };
        let panel_text: String = (qt_area.y..qt_area.bottom())
            .map(read_qt_row)
            .collect::<Vec<_>>()
            .join("\n");

        for expected in [
            "汇率", "¥100", "[⇄ ]", "[↻]", "US $", "14.97", "JP ¥", "2,390", "AU $", "22.22",
            "TR ₺", "751.9", "AR $", "23,201",
        ] {
            assert!(
                panel_text.contains(expected),
                "missing '{expected}' in FX tab panel:\n{panel_text}"
            );
        }

        // Interior FX rows must contain ZERO Chinese characters (only country abbr, currency symbol & rate)
        let interior_fx: String = (qt_area.y + 1..qt_area.bottom().saturating_sub(1))
            .map(read_qt_row)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !interior_fx
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "FX panel interior must not contain Chinese characters:\n{interior_fx}"
        );

        // Clicking `[⇄ ]` flips to 100 foreign currency -> CNY(¥) mode with zero Chinese inside
        let inv_btn = app.hits.fx_invert_btn.expect("fx_invert_btn hit rect");
        assert_eq!(inv_btn.width, 4);
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: inv_btn.x + 1,
                row: inv_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.fx_inverted);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let inv_buf = terminal.backend().buffer();
        let inv_interior: String = (qt_area.y + 1..qt_area.bottom().saturating_sub(1))
            .map(|y| {
                let mut s = String::new();
                for col in qt_area.x..qt_area.right() {
                    s.push_str(inv_buf[(col, y)].symbol());
                }
                s
            })
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "100=¥", "[⇄ ]", "[↻]", "¥667.9", "¥4.18", "¥450.1", "¥13.30", "¥0.431",
        ] {
            assert!(
                inv_interior.contains(expected),
                "missing inverted '{expected}':\n{inv_interior}"
            );
        }
        assert!(
            !inv_interior
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "inverted FX interior must not contain Chinese characters:\n{inv_interior}"
        );

        // Clicking `[⇄ ]` again toggles cleanly back to CNY ¥100 base mode
        let inv_btn2 = app.hits.fx_invert_btn.expect("fx_invert_btn hit rect 2");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: inv_btn2.x + 1,
                row: inv_btn2.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.fx_inverted);

        // Clicking `[↻]` in non-live test mode never performs network I/O and surfaces clean refresh toast
        let btn = app.hits.fx_refresh_btn.expect("fx_refresh_btn hit rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: btn.x + 1,
                row: btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let toast_msg = app
            .copy_toast
            .as_ref()
            .map(|(_, s)| s.as_str())
            .unwrap_or("");
        assert!(
            toast_msg.contains("已刷新 ¥100 基准汇率"),
            "toast={toast_msg}"
        );
    }

    #[test]
    fn slash_update_and_settings_agy_update_button_work_end_to_end() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;

        // 1. `/upd` surfaces `/update` in autocomplete popup
        app.input = InputBuffer::from_text("/upd");
        match app.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => {
                assert!(
                    items.iter().any(|it| it.display_cmd == "/update"),
                    "expected /update in candidates"
                );
            }
            other => panic!("expected CandidateList, got {other:?}"),
        }
        app.input = InputBuffer::default();

        let read_row =
            |buf: &ratatui::buffer::Buffer, y: u16, x_start: u16, x_end: u16| -> String {
                let mut s = String::new();
                let mut skip_next = false;
                for x in x_start..x_end {
                    if skip_next {
                        skip_next = false;
                        continue;
                    }
                    let sym = buf[(x, y)].symbol();
                    s.push_str(sym);
                    if unicode_width::UnicodeWidthStr::width(sym) > 1 {
                        skip_next = true;
                    }
                }
                s
            };

        // 2. Settings modal displays local `agy v1.5.13` badge and clickable `[↻ 更新]` button across tabs
        app.open_settings_modal();
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("settings modal draw");
        let picker = app.hits.center_modal_area.expect("center_modal_area");
        assert_eq!(picker.width, 82);
        let tab_row = read_row(
            terminal.backend().buffer(),
            picker.y + 1,
            picker.x,
            picker.right(),
        );
        assert!(
            tab_row.contains("agy v1.5.13") && tab_row.contains("[↻ 更新]"),
            "expected agy version + update button in settings tab row: {tab_row}"
        );
        let update_btn = app
            .hits
            .settings_update_agy_btn
            .expect("settings_update_agy_btn hit zone");

        // 3. Clicking `[↻ 更新]` in offline test mode triggers deterministic update check feedback
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: update_btn.x + 1,
                row: update_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let toast_msg = app
            .copy_toast
            .as_ref()
            .map(|(_, s)| s.as_str())
            .unwrap_or("");
        assert!(
            toast_msg.contains("已触发 agy 更新检查"),
            "unexpected toast: {toast_msg}"
        );

        // 4. In-flight state renders `[↻ 更新中]` and outcome updates version + appends System report
        app.agy_update_in_flight = true;
        terminal
            .draw(|frame| ui::render(frame, &mut app))
            .expect("settings modal in-flight draw");
        let busy_row = read_row(
            terminal.backend().buffer(),
            picker.y + 1,
            picker.x,
            picker.right(),
        );
        assert!(
            busy_row.contains("[↻ 更新中]"),
            "expected in-flight label: {busy_row}"
        );

        app.apply_agy_update_outcome(crate::sessions::AgyUpdateOutcome {
            ok: true,
            old_version: Some("1.5.13".into()),
            new_version: Some("1.5.14".into()),
            models_synced: 27,
            toast_text: " ✓ agy 已更新至 v1.5.14（同步 27 款模型） ".into(),
            detail_message: "**`agy CLI` 更新结果**：已从 `v1.5.13` 升级至 **`v1.5.14`**".into(),
        });
        assert!(!app.agy_update_in_flight);
        assert_eq!(app.agy_version.as_deref(), Some("1.5.14"));
        assert!(app.messages.last().is_some_and(
            |m| m.role == crate::app::MessageRole::System && m.content.contains("v1.5.14")
        ));
    }

    #[test]
    fn settings_fixed_model_size_short_title_and_no_wheel_model_switch() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;

        // Open Settings across all 4 tabs and assert identical modal dimensions + `" 设置 "` title
        app.open_settings_tab(SettingsTab::Model);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let model_area = app.hits.center_modal_area.expect("model settings area");
        let title_row = row_line(
            terminal.backend().buffer(),
            model_area.y,
            model_area.right(),
        );
        assert!(title_row.contains(" 设置 "), "title={title_row}");
        assert!(
            !title_row.contains("字体 / Claude 主题"),
            "title should only contain 设置: {title_row}"
        );

        for tab in [SettingsTab::Font, SettingsTab::Theme, SettingsTab::Help] {
            app.switch_settings_tab(tab);
            terminal.draw(|f| ui::render(f, &mut app)).unwrap();
            let cur_area = app.hits.center_modal_area.expect("settings area");
            assert_eq!(
                (cur_area.width, cur_area.height),
                (model_area.width, model_area.height),
                "tab {tab:?} must match fixed Model tab size"
            );
        }

        // Mouse wheel inside SettingsTab::Model must NOT change family_idx
        app.switch_settings_tab(SettingsTab::Model);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let before_idx = match &app.modal {
            ModalState::Settings { family_idx, .. } => *family_idx,
            _ => panic!("expected Settings modal"),
        };
        for kind in [MouseEventKind::ScrollDown, MouseEventKind::ScrollUp] {
            handle_mouse_with_persistence(
                &mut app,
                MouseEvent {
                    kind,
                    column: model_area.x + 10,
                    row: model_area.y + 4,
                    modifiers: KeyModifiers::NONE,
                },
                false,
            );
            let cur_idx = match &app.modal {
                ModalState::Settings { family_idx, .. } => *family_idx,
                _ => panic!("expected Settings modal"),
            };
            assert_eq!(cur_idx, before_idx, "wheel {kind:?} must not switch models");
        }

        // Top-right `[ CLI ]`, `[−]`, `[□ ]`, `[×]` and bottom-right `[ ⚙ ]` ordering and colors
        app.close_modal();
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let header_buf = terminal.backend().buffer();
        let cli_btn = app.hits.cli_btn.expect("cli_btn");
        let min_btn = app.hits.minimize_btn.expect("minimize_btn");
        let max_btn = app.hits.maximize_btn.expect("maximize_btn");
        let quit_btn = app.hits.quit_btn.expect("quit_btn");
        let settings_btn = app.hits.settings_btn.expect("settings_btn");
        assert!(
            cli_btn.x < min_btn.x
                && min_btn.x < max_btn.x
                && max_btn.x < quit_btn.x
                && cli_btn.y == quit_btn.y
        );
        assert!(settings_btn.y > quit_btn.y);
        assert_eq!(
            header_buf[(cli_btn.x + 2, cli_btn.y)].fg,
            header_buf[(settings_btn.x + 1, settings_btn.y)].fg,
            "[ CLI ] and \u{F013} gear must share the same foreground color"
        );
        assert_eq!(
            header_buf[(min_btn.x + 2, min_btn.y)].fg,
            header_buf[(max_btn.x + 2, max_btn.y)].fg,
            "minimize and maximize buttons must share the same foreground color"
        );
        assert_eq!(
            header_buf[(max_btn.x + 2, max_btn.y)].fg,
            header_buf[(quit_btn.x + 2, quit_btn.y)].fg,
            "maximize and close buttons must share the same foreground color"
        );

        // Clicking `[ CLI ]` opens current session in default terminal (offline check with persist=false)
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: cli_btn.x + 2,
                row: cli_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let cli_toast = app
            .copy_toast
            .as_ref()
            .map(|(_, s)| s.as_str())
            .unwrap_or("");
        assert!(
            cli_toast.contains("已在默认终端打开 CLI"),
            "expected CLI launch toast, got: {cli_toast}"
        );

        // Font slider drag moves flat thumb from 9pt to 14pt in memory without red frame border
        app.open_settings_tab(SettingsTab::Font);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let track = app
            .hits
            .settings_font_slider_track
            .expect("settings_font_slider_track");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: track.x,
                row: track.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.font_slider_dragging);
        assert_eq!(app.ui_settings.font_size, 9);

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: track.right() - 1,
                row: track.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.ui_settings.font_size, 14);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let slider_mid = row_line(terminal.backend().buffer(), track.y, track.right() + 6);
        assert!(
            slider_mid.contains("14pt"),
            "expected 14pt thumb: {slider_mid}"
        );

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: track.right() - 1,
                row: track.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.font_slider_dragging);
    }

    #[test]
    fn per_session_model_persists_across_session_switches() {
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = group_sessions_by_workspace(vec![
            SessionItem {
                id: "sess-orch".into(),
                title: "私密协调会话".into(),
                preview: String::new(),
                workspace: "/tmp/ws-a".into(),
                updated_at: "2026-11-26 20:00:00".into(),
            },
            SessionItem {
                id: "sess-neon".into(),
                title: "Neon 调试会话".into(),
                preview: String::new(),
                workspace: "/tmp/ws-b".into(),
                updated_at: "2026-11-26 21:00:00".into(),
            },
        ]);
        app.rebuild_sidebar_tree();

        let orch_idx = app
            .sessions
            .iter()
            .position(|s| s.id == "sess-orch")
            .expect("orch session");
        let neon_idx = app
            .sessions
            .iter()
            .position(|s| s.id == "sess-neon")
            .expect("neon session");

        // Assign distinct models to each session
        app.select_session_index(orch_idx);
        app.apply_model("Orchestrator (Neon)".into(), false);
        assert_eq!(app.model_name, "Orchestrator (Neon)");

        app.select_session_index(neon_idx);
        app.apply_model("Gemini 4 Neon (High)".into(), false);
        assert_eq!(app.model_name, "Gemini 4 Neon (High)");

        // Switching back to the Orchestrator session must restore its own saved model!
        app.select_session_index(orch_idx);
        assert_eq!(app.model_name, "Orchestrator (Neon)");

        // Switching again restores the Neon session's saved model
        app.select_session_index(neon_idx);
        assert_eq!(app.model_name, "Gemini 4 Neon (High)");
    }

    #[test]
    fn btw_side_question_works_mid_turn_without_polluting_chat_and_new_cli_commands_work() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;

        // 1. Newly synced agy 1.5.18 slash commands appear in `/` autocomplete
        app.input = InputBuffer::from_text("/bt");
        match app.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => {
                assert!(
                    items.iter().any(|it| it.display_cmd == "/btw"),
                    "expected /btw in autocomplete"
                );
            }
            other => panic!("expected CandidateList for /bt, got {other:?}"),
        }
        for (prefix, expected) in [
            ("/con", "/context"),
            ("/thi", "/thinking"),
            ("/cop", "/copy"),
            ("/dif", "/diff"),
            ("/cod", "/codesearch"),
            ("/for", "/fork"),
            ("/swa", "/swarm"),
            ("/rem", "/remote-control"),
        ] {
            app.input = InputBuffer::from_text(prefix);
            match app.slash_popup_state() {
                crate::app::SlashPopupState::CandidateList { items, .. } => {
                    assert!(
                        items.iter().any(|it| it.display_cmd == expected),
                        "expected {expected} for prefix {prefix}"
                    );
                }
                other => panic!("expected CandidateList for {prefix}, got {other:?}"),
            }
        }
        app.input = InputBuffer::default();

        // 2. Start a mock running main turn, then ask `/btw` mid-turn without interrupting or mutating chat
        let sid = app
            .active_session()
            .map(|s| s.id.clone())
            .unwrap_or_default();
        let _tx = app.inject_mock_active_turn(&sid, "正在运行的主任务");
        assert!(app.is_waiting_response());
        let msg_count_before = app.messages.len();

        app.input = InputBuffer::from_text("/btw 这段并发逻辑安全吗？");
        app.submit_input_with_persistence(false);

        // Main turn must stay running, modal stays None, and `/btw` pulls out at the right bottom!
        assert!(app.is_waiting_response());
        assert_eq!(app.messages.len(), msg_count_before);
        assert!(matches!(app.modal, ModalState::None));
        assert!(app.btw_drawer.is_some());

        terminal
            .draw(|f| ui::render(f, &mut app))
            .expect("render /btw right-bottom pull-out card");
        let full_right_panel = app.hits.right_panel_rect.expect("right_panel_rect");
        let drawer_rect = app.hits.btw_drawer_rect.expect("btw_drawer_rect");
        assert!(
            drawer_rect.x >= 120,
            "drawer must be in right column: {drawer_rect:?}"
        );
        assert!(
            drawer_rect.y >= full_right_panel.bottom(),
            "drawer must sit below outline/files card: {drawer_rect:?} vs {full_right_panel:?}"
        );
        let drawer_txt: String = (drawer_rect.y..drawer_rect.bottom())
            .map(|y| row_line(terminal.backend().buffer(), y, drawer_rect.right()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(drawer_txt.contains("顺便问一下"), "drawer={drawer_txt}");
        assert!(
            drawer_txt.contains("[□ ]")
                && drawer_txt.contains("[⧉ ]")
                && drawer_txt.contains("[×]"),
            "expected non-overlapping border icon pills: {drawer_txt}"
        );
        assert!(
            drawer_txt.contains("这段并发逻辑安全吗？"),
            "drawer={drawer_txt}"
        );

        let copy_btn = app.hits.btw_copy_btn.expect("btw_copy_btn rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: copy_btn.x + 1,
                row: copy_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(
            app.last_copied_text
                .as_deref()
                .is_some_and(|t| t.contains("这段并发逻辑安全吗？"))
        );

        // `[↗]` expands into wide view; `Esc` collapses back to right-bottom drawer cleanly
        let expand_btn = app.hits.btw_expand_btn.expect("btw_expand_btn rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: expand_btn.x + 1,
                row: expand_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::Btw));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));
        assert!(app.btw_drawer.is_some());

        // `[×]` retracts the right-bottom drawer and restores full outline height; `/copy btw` still works
        let close_btn = app.hits.btw_close_btn.expect("btw_close_btn rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: close_btn.x + 1,
                row: close_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.btw_drawer.is_none());
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert!(app.hits.btw_drawer_rect.is_none());
        let restored_right_panel = app
            .hits
            .right_panel_rect
            .expect("restored right_panel_rect");
        assert!(restored_right_panel.height > full_right_panel.height);

        app.last_copied_text = None;
        app.input = InputBuffer::from_text("/copy btw");
        app.submit_input_with_persistence(false);
        assert!(
            app.last_copied_text
                .as_deref()
                .is_some_and(|t| t.contains("独立侧问回复"))
        );

        // 3. `/thinking on/off`, `/context`, `/tasks`, `/mcp` work natively
        app.input = InputBuffer::from_text("/thinking on");
        app.submit_input_with_persistence(false);
        assert!(app.show_thinking);
        app.input = InputBuffer::from_text("/thinking off");
        app.submit_input_with_persistence(false);
        assert!(!app.show_thinking);

        let before_ctx = app.messages.len();
        app.input = InputBuffer::from_text("/context");
        app.submit_input_with_persistence(false);
        assert_eq!(app.messages.len(), before_ctx + 1);
        assert!(
            app.messages
                .last()
                .is_some_and(|m| m.content.contains("当前会话上下文窗口明细"))
        );

        app.input = InputBuffer::from_text("/tasks");
        app.submit_input_with_persistence(false);
        assert_eq!(app.left_bottom_tab, crate::app::LeftBottomTab::Schedules);

        app.input = InputBuffer::from_text("/mcp");
        app.submit_input_with_persistence(false);
        assert!(matches!(app.modal, ModalState::McpPlaceholder));
    }

    #[test]
    fn sidebar_archive_virtual_folder_docks_at_bottom_and_right_click_archives_and_unarchives() {
        use crate::app::{ChatMessage, MessageRole, SessionMenuAction, SidebarTreeRow};
        use crate::sessions::SessionItem;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = vec![
            SessionItem {
                id: "sess-a".into(),
                title: "主工作会话A".into(),
                preview: "pa".into(),
                workspace: "/tmp/ws_arch_alpha".into(),
                updated_at: "2026-11-29 16:00:00".into(),
            },
            SessionItem {
                id: "sess-b".into(),
                title: "待归档会话B".into(),
                preview: "pb".into(),
                workspace: "/tmp/ws_arch_alpha".into(),
                updated_at: "2026-11-29 15:00:00".into(),
            },
        ];
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.messages = vec![ChatMessage {
            role: MessageRole::Assistant,
            timestamp: "16:00:00".into(),
            thinking: None,
            content: "主工作会话A内容".into(),
        }];

        let read_row = |b: &ratatui::buffer::Buffer, rect: ratatui::layout::Rect| -> String {
            use unicode_width::UnicodeWidthStr;
            let mut out = String::new();
            let mut cx = rect.x;
            while cx < rect.right() {
                let sym = b[(cx, rect.y)].symbol();
                out.push_str(sym);
                cx += sym.width().max(1) as u16;
            }
            out
        };

        // 1. Default state: virtual `归档 (0)` is docked at bottom of left session area and collapsed by default
        assert!(app.archive_collapsed);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let sb = app.hits.sidebar_inner.expect("sidebar_inner");
        let arch_hdr = app
            .hits
            .sidebar_archive_header
            .expect("sidebar_archive_header");
        assert!(arch_hdr.y >= sb.bottom());
        assert!(app.hits.sidebar_archive_list.is_none());
        let buf = terminal.backend().buffer().clone();
        let hdr_line = read_row(&buf, arch_hdr);
        assert!(hdr_line.contains("▸ 归档 (0)"), "hdr_line={hdr_line:?}");

        // 2. Right-click sess-b -> SessionContextMenu includes `归档会话` with no leading symbols; click archives it
        let leaf_b_row = app
            .sidebar_tree_rows
            .iter()
            .position(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
            .expect("sess-b leaf row") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 4,
                row: sb.y + leaf_b_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let archive_item_idx = match &app.modal {
            ModalState::SessionContextMenu {
                session_id, items, ..
            } => {
                assert_eq!(session_id, "sess-b");
                assert!(items.contains(&SessionMenuAction::ToggleArchive(false)));
                assert_eq!(SessionMenuAction::ToggleArchive(false).label(), "归档会话");
                items
                    .iter()
                    .position(|it| *it == SessionMenuAction::ToggleArchive(false))
                    .unwrap()
            }
            other => panic!("expected SessionContextMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_inner = app.hits.context_menu_items_inner.expect("menu items");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 2,
                row: menu_inner.y + archive_item_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));
        assert!(app.is_session_archived("sess-b"));
        assert_eq!(app.archived_tree_indices, vec![1]);
        assert!(app.archive_collapsed);
        assert!(
            !app.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
        );

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_hdr = app
            .hits
            .sidebar_archive_header
            .expect("sidebar_archive_header after archive");
        let buf = terminal.backend().buffer().clone();
        let hdr_line = read_row(&buf, arch_hdr);
        assert!(hdr_line.contains("▸ 归档 (1)"), "hdr_line={hdr_line:?}");

        // 3. Left-click bottom virtual archive header -> expands archive list; left-click sess-b selects it cleanly
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: arch_hdr.x + 2,
                row: arch_hdr.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.archive_collapsed);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_list = app
            .hits
            .sidebar_archive_list
            .expect("expanded archive list");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: arch_list.x + 4,
                row: arch_list.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.selected_session, 1);
        assert_eq!(app.session_list_state.selected(), None);

        // 4. Right-click sess-b inside archive list -> opens menu with `取消归档`, click restores to original workspace
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_list = app.hits.sidebar_archive_list.expect("archive list");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: arch_list.x + 4,
                row: arch_list.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let unarchive_item_idx = match &app.modal {
            ModalState::SessionContextMenu {
                session_id, items, ..
            } => {
                assert_eq!(session_id, "sess-b");
                assert!(items.contains(&SessionMenuAction::ToggleArchive(true)));
                assert_eq!(SessionMenuAction::ToggleArchive(true).label(), "取消归档");
                items
                    .iter()
                    .position(|it| *it == SessionMenuAction::ToggleArchive(true))
                    .unwrap()
            }
            other => panic!("expected SessionContextMenu for archived leaf, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_inner = app.hits.context_menu_items_inner.expect("menu items");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 2,
                row: menu_inner.y + unarchive_item_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.is_session_archived("sess-b"));
        assert!(app.archived_tree_indices.is_empty());
        assert!(
            app.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_hdr = app
            .hits
            .sidebar_archive_header
            .expect("sidebar_archive_header after unarchive");
        let buf = terminal.backend().buffer().clone();
        let hdr_line = read_row(&buf, arch_hdr);
        assert!(hdr_line.contains("▾ 归档 (0)"), "hdr_line={hdr_line:?}");
    }

    #[test]
    fn composer_mouse_drag_selection_copy_cut_paste_and_heatmap_alignment_work() {
        use crate::app::ComposerMenuAction;
        use crate::sessions::SessionItem;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;
        app.local_pending_reply = None;
        app.sessions = vec![SessionItem {
            id: "comp-sel-1".into(),
            title: "输入选区与热力图对齐测试".into(),
            preview: String::new(),
            workspace: "/tmp/ws_comp_sel".into(),
            updated_at: "2026-11-29 18:30:00".into(),
        }];
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        app.sync_active_session();

        // 1. Mouse drag-select inside composer_editor_rect (CJK + ASCII across multi-line)
        app.input = InputBuffer::from_text("你好World\n第二行XY");
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let ed_rect = app.hits.composer_editor_rect.expect("composer_editor_rect");
        // Row 0: "你好World": '你'(0..2), '好'(2..4), 'W'(4..5), 'o'(5..6), 'r'(6..7), 'l'(7..8), 'd'(8..9)
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ed_rect.x + 2 + 2, // start of '好'
                row: ed_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: ed_rect.x + 2 + 7, // after 'r' -> selects "好Wor"
                row: ed_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        app.last_copied_text = Some("外部剪贴板文本".into());
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                column: ed_rect.x + 2 + 7,
                row: ed_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.composer_selected_text().as_deref(), Some("好Wor"));
        // Releasing mouse button must NOT clobber clipboard so user can paste-replace immediately
        assert_eq!(app.last_copied_text.as_deref(), Some("外部剪贴板文本"));

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        assert_eq!(
            buf[(ed_rect.x + 2 + 2, ed_rect.y)].bg,
            app.theme.selection_bg
        );
        assert_eq!(
            buf[(ed_rect.x + 2 + 6, ed_rect.y)].bg,
            app.theme.selection_bg
        );
        assert_ne!(buf[(ed_rect.x + 2, ed_rect.y)].bg, app.theme.selection_bg);

        // 2. Ctrl+C copies ONLY the selected substring; Event::Paste replaces selection
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(app.last_copied_text.as_deref(), Some("好Wor"));
        handle_paste(&mut app, "XYZ");
        assert_eq!(app.input.text, "你XYZld\n第二行XY");
        assert!(app.composer_selection.is_none());

        // 3. Ctrl+A selects all, Ctrl+V pastes from clipboard, Ctrl+X cuts selected when idle
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(
            app.composer_selected_text().as_deref(),
            Some("你XYZld\n第二行XY")
        );
        app.last_copied_text = Some("全新粘贴".into());
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(app.input.text, "全新粘贴");

        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
            false,
        );
        handle_key_with_persistence(
            &mut app,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
            false,
        );
        assert_eq!(app.last_copied_text.as_deref(), Some("全新粘贴"));
        assert!(app.input.text.is_empty());

        // 4. Right-click inside composer opens ComposerContextMenu (pure labels, no leading symbols)
        app.input = InputBuffer::from_text("待右键复制");
        app.select_all_composer();
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let ed_rect = app.hits.composer_editor_rect.expect("ed_rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: ed_rect.x + 4,
                row: ed_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let copy_idx = match &app.modal {
            ModalState::ComposerContextMenu { items, .. } => {
                assert_eq!(
                    items,
                    &vec![
                        ComposerMenuAction::Copy,
                        ComposerMenuAction::Cut,
                        ComposerMenuAction::Paste,
                        ComposerMenuAction::SelectAll,
                    ]
                );
                for it in items {
                    assert!(
                        !it.label().starts_with(['▸', '•', '●', '📌', '📋']),
                        "unexpected symbol in {}",
                        it.label()
                    );
                }
                0usize
            }
            other => panic!("expected ComposerContextMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_inner = app.hits.context_menu_items_inner.expect("menu items");
        app.last_copied_text = None;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 2,
                row: menu_inner.y + copy_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.last_copied_text.as_deref(), Some("待右键复制"));

        // Backspace deletes active selection cleanly
        app.select_all_composer();
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Backspace), false);
        assert!(app.input.text.is_empty());

        // 5. Heatmap weekday headers (`一..日`) and every `■` square share exact x columns!
        // Pin a completed historical month (`2026-01`) so the assertion is deterministic on days 1..=27 of any month.
        app.token_usage
            .daily_totals
            .insert("2026-01-15".to_string(), 120_000);
        app.heatmap_month = Some((2026, 1));
        app.token_stats_tab = crate::app::TokenStatsTab::Heatmap;
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let stats_panel = app
            .hits
            .token_stats_panel_rect
            .expect("token_stats_panel_rect");
        let buf = terminal.backend().buffer();
        let mut weekday_cols: Vec<u16> = Vec::new();
        let mut header_y = 0u16;
        for y in (stats_panel.y + 1)..stats_panel.bottom().saturating_sub(1) {
            for x in (stats_panel.x + 1)..stats_panel.right().saturating_sub(1) {
                if buf[(x, y)].symbol() == "一" {
                    header_y = y;
                    break;
                }
            }
            if header_y != 0 {
                break;
            }
        }
        assert_ne!(header_y, 0, "expected weekday header row");
        for wk in ["一", "二", "三", "四", "五", "六", "日"] {
            let col = ((stats_panel.x + 1)..stats_panel.right().saturating_sub(1))
                .find(|&x| buf[(x, header_y)].symbol() == wk)
                .unwrap_or_else(|| panic!("missing weekday {wk}"));
            weekday_cols.push(col);
        }
        let mut square_count = 0usize;
        for y in (header_y + 1)..stats_panel.bottom().saturating_sub(2) {
            for x in (stats_panel.x + 1)..stats_panel.right().saturating_sub(1) {
                if buf[(x, y)].symbol() == "■" {
                    square_count += 1;
                    assert!(
                        weekday_cols.contains(&x),
                        "heatmap square at ({x}, {y}) is misaligned from weekday columns {weekday_cols:?}"
                    );
                }
            }
        }
        assert!(
            square_count >= 28,
            "expected full month of squares, got {square_count}"
        );
    }

    #[test]
    fn global_config_markdown_doc_modals_and_categorized_skills_modal_work() {
        let base = std::env::temp_dir().join(format!(
            "ratatui-anticli-global-config-modals-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let cfg_dir = base.join("config");
        let builtin_dir = base.join("builtin/skills");
        let third_skills_dir = cfg_dir.join("skills");
        let ext_repo = base.join("external/blender-skills");
        let ext_repo_skill = ext_repo.join("skills/blender-core");
        let ws_dir = base.join("workspace");
        let ws_skills_dir = ws_dir.join(".agents/skills");

        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(builtin_dir.join("run-workflow")).unwrap();
        std::fs::create_dir_all(third_skills_dir.join("story-studio/.git")).unwrap();
        std::fs::create_dir_all(ext_repo.join(".git")).unwrap();
        std::fs::create_dir_all(&ext_repo_skill).unwrap();
        std::fs::create_dir_all(ws_skills_dir.join("repo-helper")).unwrap();

        std::fs::write(
            ext_repo.join(".git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/EL4CTEO/blender-skills.git\n",
        )
        .unwrap();
        std::fs::write(
            third_skills_dir.join("story-studio/.git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/konlu/story-studio.git\n",
        )
        .unwrap();

        let mut rules_md = String::from(
            "# Global Rules\n\n## 规范一：音频转写\n- **第一条规范**：禁止硬编码密钥。\n\n",
        );
        for i in 1..=35 {
            rules_md.push_str(&format!(
                "- 扩展规则条目 #{i}：确保单节长文档也支持滚动。\n"
            ));
        }
        rules_md.push_str("\n## 规范二：工程归档\n- KDENLIVE_UNIQUE_MARKER 工程归档路径。\n\n## 规范三：字体规范\n- 霞鹜文楷等宽。\n");
        std::fs::write(cfg_dir.join("GEMINI.md"), &rules_md).unwrap();
        std::fs::write(
            cfg_dir.join("HUMAN.md"),
            "# About Me\n\n> 简介说明。\n\n## 语言偏好\n- 简体中文\n- 喜欢清晰排版\n",
        )
        .unwrap();
        std::fs::write(
            builtin_dir.join("run-workflow/SKILL.md"),
            "---\nname: run-workflow\ndescription: 官方工作流编排技能，支持多智能体并行。\n---\n",
        )
        .unwrap();
        std::fs::write(
            third_skills_dir.join("story-studio/SKILL.md"),
            "---\nname: story-studio\ndescription: 历史与真实人物故事的中文内容制作。\n---\n",
        )
        .unwrap();
        std::fs::write(
            ext_repo_skill.join("SKILL.md"),
            "---\nname: blender-core\ndescription: Foundation for Blender 5.x bpy workflows.\n---\n",
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&ext_repo_skill, third_skills_dir.join("blender-core")).unwrap();
        std::fs::write(
            ws_skills_dir.join("repo-helper/SKILL.md"),
            "---\nname: repo-helper\ndescription: 当前工作区专属验证技能。\n---\n",
        )
        .unwrap();

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;
        app.local_pending_reply = None;
        app.config_dir_override = Some(cfg_dir.clone());
        app.builtin_skills_dir_override = Some(builtin_dir.clone());
        app.workspace_path = ws_dir.to_string_lossy().to_string();

        let read_all_rows = |buf: &ratatui::buffer::Buffer| -> String {
            (0..42u16)
                .map(|y| {
                    let mut out = String::new();
                    let mut x = 0u16;
                    while x < 160 {
                        let sym = buf[(x, y)].symbol();
                        let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                        out.push_str(sym);
                        x += w;
                    }
                    out
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        // 1. Clicking `规则` opens two-pane GEMINI.md modal (left outline + right section content)
        let rules_row = app.hits.top_config_rules_row.expect("top_config_rules_row");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: rules_row.x + 2,
                row: rules_row.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::GlobalConfigDoc {
                item: crate::app::TopConfigItem::Rules,
                ..
            }
        ));
        assert!(app.active_copy_toast().is_none());

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let right_pane = app
            .hits
            .modal_right_pane_rect
            .expect("rules right pane rect");
        let screen_txt = read_all_rows(terminal.backend().buffer());
        assert!(screen_txt.contains("全局规则 · GEMINI.md"));
        assert!(screen_txt.contains("大纲目录"));
        assert!(screen_txt.contains("规范一：音频转写"));
        assert!(screen_txt.contains("规范二：工程归档"));
        assert!(screen_txt.contains("规范三：字体规范"));
        assert!(screen_txt.contains("第一条规范"));
        assert!(!screen_txt.contains("**第一条规范**"));
        assert!(!screen_txt.contains("KDENLIVE_UNIQUE_MARKER"));
        assert!(screen_txt.contains("[ 编辑 ]"));

        // Wheel over right pane scrolls section 1 content
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: right_pane.x + 4,
                row: right_pane.y + 4,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        if let ModalState::GlobalConfigDoc { scroll, .. } = &app.modal {
            assert!(*scroll > 0, "expected mouse wheel to scroll right pane");
        } else {
            panic!("expected GlobalConfigDoc");
        }

        // Clicking section 2 in left outline immediately shows section 2 content (`KDENLIVE_UNIQUE_MARKER`) without manual scrolling
        let sec2_rect = app
            .hits
            .modal_left_rows
            .iter()
            .find(|(_, idx)| *idx == 1)
            .map(|(r, _)| *r)
            .expect("sec 2 rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: sec2_rect.x + 2,
                row: sec2_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let sec2_txt = read_all_rows(terminal.backend().buffer());
        assert!(sec2_txt.contains("第 2/3 节"));
        assert!(sec2_txt.contains("KDENLIVE_UNIQUE_MARKER"));

        // Clicking `[ 编辑 ]` sets edit toast, `[ 刷新 ]` reloads updated disk content
        let edit_btn = app.hits.modal_primary_btn.expect("edit btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: edit_btn.x + 1,
                row: edit_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("GEMINI.md"))
        );

        std::fs::write(
            cfg_dir.join("GEMINI.md"),
            "# Rules\n\n## 刷新后章节\n- 全新条款已生效。\n",
        )
        .unwrap();
        let refresh_btn = app.hits.modal_secondary_btn.expect("refresh btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: refresh_btn.x + 1,
                row: refresh_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let refreshed_txt = read_all_rows(terminal.backend().buffer());
        assert!(refreshed_txt.contains("刷新后章节"));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));

        // 2. Clicking `About Me` opens two-pane HUMAN.md modal -> click `语言偏好` jumps to right pane
        let about_row = app
            .hits
            .top_config_about_me_row
            .expect("top_config_about_me_row");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: about_row.x + 2,
                row: about_row.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let lang_sec_rect = app
            .hits
            .modal_left_rows
            .iter()
            .find(|(_, idx)| *idx == 1)
            .map(|(r, _)| *r)
            .expect("HUMAN.md section 2 rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: lang_sec_rect.x + 1,
                row: lang_sec_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let about_txt = read_all_rows(terminal.backend().buffer());
        assert!(about_txt.contains("About Me · HUMAN.md"));
        assert!(about_txt.contains("喜欢清晰排版"));
        assert!(about_txt.contains("[ 编辑 ]"));
        let cancel_btn = app.hits.modal_cancel_btn.expect("close btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: cancel_btn.x + 1,
                row: cancel_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::None));

        // 3. Clicking `技能` opens two-pane GitHub-repo-grouped SkillsCatalog modal
        app.copy_toast = None;
        let skills_row = app
            .hits
            .top_config_skills_row
            .expect("top_config_skills_row");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: skills_row.x + 2,
                row: skills_row.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::SkillsCatalog { .. }));
        assert!(app.active_copy_toast().is_none());

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let skills_txt = read_all_rows(terminal.backend().buffer());
        assert!(skills_txt.contains("来源仓库 / 分类"));
        assert!(skills_txt.contains("konlu/story-studio"));
        #[cfg(unix)]
        assert!(skills_txt.contains("EL4CTEO/blender-skills"));
        assert!(skills_txt.contains("[ 打开文件夹 ]"));

        // Switch to `第三方` tab and select `konlu/story-studio` in left repo pane -> right pane shows only `story-studio`
        let third_tab_rect = app
            .hits
            .skills_tab_btns
            .iter()
            .find(|(_, tab)| *tab == SkillsFilterTab::ThirdParty)
            .map(|(r, _)| *r)
            .expect("第三方 tab rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: third_tab_rect.x + 1,
                row: third_tab_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        let ModalState::SkillsCatalog {
            ref entries,
            active_tab,
            ..
        } = app.modal
        else {
            panic!("expected SkillsCatalog");
        };
        let repo_groups = crate::app::compute_skill_repo_groups(entries, active_tab);
        let story_group_idx = repo_groups
            .iter()
            .position(|g| g.label == "konlu/story-studio")
            .expect("konlu/story-studio group");
        let story_group_rect = app
            .hits
            .modal_left_rows
            .iter()
            .find(|(_, gidx)| *gidx == story_group_idx)
            .map(|(r, _)| *r)
            .expect("story-studio left row rect");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: story_group_rect.x + 1,
                row: story_group_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let right_only_txt = read_all_rows(terminal.backend().buffer());
        assert!(right_only_txt.contains("story-studio"));
        #[cfg(unix)]
        {
            // Right pane header & list show only `konlu/story-studio`, not `blender-core`
            assert!(!right_only_txt.contains("blender-core"));
        }

        // Clicking `[ 打开文件夹 ]` triggers folder open action toast
        let open_dir_btn = app
            .hits
            .modal_primary_btn
            .expect("modal_primary_btn ([ 打开文件夹 ])");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: open_dir_btn.x + 1,
                row: open_dir_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("skills"))
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn outline_click_jumps_accurately_and_supports_editing_and_resetting_labels() {
        use crate::app::{ChatMessage, MessageRole};

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.demo_anim = false;
        app.transcript_pending = false;

        let long_body = "对话回复文本用于制造充足的可滚动高度。\n\n".repeat(14);
        app.messages = vec![
            ChatMessage {
                role: MessageRole::User,
                timestamp: "2026-11-30 10:00:00".into(),
                thinking: None,
                content: "原始第一轮提问".into(),
            },
            ChatMessage {
                role: MessageRole::Assistant,
                timestamp: "2026-11-30 10:00:10".into(),
                thinking: None,
                content: long_body.clone(),
            },
            ChatMessage {
                role: MessageRole::User,
                timestamp: "2026-11-30 10:05:00".into(),
                thinking: None,
                content: "原始第二轮提问".into(),
            },
            ChatMessage {
                role: MessageRole::Assistant,
                timestamp: "2026-11-30 10:05:10".into(),
                thinking: None,
                content: "简短回复".into(),
            },
        ];
        app.chat_cache.key = None;
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        // 1. Click row 0 -> jumps to offset 0, highlights row 0, and exposes `[编辑]` button
        let ol_rect = app.hits.outline_inner.expect("outline_inner");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ol_rect.x + 2,
                row: ol_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.chat_scroll, 0);
        assert_eq!(app.selected_outline_idx, Some(0));

        // 2. Click row 1 (even if clamped to chat_max_scroll) -> highlights row 1 cleanly!
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ol_rect.x + 2,
                row: ol_rect.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.selected_outline_idx, Some(1));
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let (edit_btn, edit_turn_idx) = app.hits.outline_edit_btn.expect("outline_edit_btn");
        assert_eq!(edit_turn_idx, 1);

        // 3. Click inline `[编辑]` button -> opens EditOutlineItem modal, replace text, Enter saves
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: edit_btn.x + 1,
                row: edit_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::EditOutlineItem { turn_idx: 1, .. }
        ));
        if let ModalState::EditOutlineItem { input, .. } = &mut app.modal {
            input.text = "自定义大纲标题A".into();
            input.char_cursor = input.text.chars().count();
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert!(matches!(app.modal, ModalState::None));

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let ol_txt: String = (ol_rect.y..ol_rect.y + 2)
            .map(|y| {
                let mut s = String::new();
                let mut x = ol_rect.x;
                while x < ol_rect.right() {
                    let sym = terminal.backend().buffer()[(x, y)].symbol();
                    let w = unicode_width::UnicodeWidthStr::width(sym).max(1) as u16;
                    s.push_str(sym);
                    x += w;
                }
                s
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(ol_txt.contains("自定义大纲标题A"), "ol_txt={ol_txt}");

        // 4. Right-click row 1 -> opens OutlineContextMenu with `恢复默认摘要`, selecting it restores auto summary
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: ol_rect.x + 2,
                row: ol_rect.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::OutlineContextMenu { turn_idx: 1, ref items, .. }
            if items.contains(&crate::app::OutlineMenuAction::Reset)
        ));
        if let ModalState::OutlineContextMenu { ref items, .. } = app.modal {
            let reset_pos = items
                .iter()
                .position(|a| *a == crate::app::OutlineMenuAction::Reset)
                .unwrap();
            let menu_inner = app.hits.context_menu_items_inner;
            assert!(menu_inner.is_none()); // Not rendered yet, press Down to select Reset
            for _ in 0..reset_pos {
                handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Down), false);
            }
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert_eq!(app.custom_outline_label_for_active(1), None);
        assert_eq!(app.chat_cache.outline[1].summary, "原始第二轮提问");
    }

    #[test]
    fn top_bar_window_controls_minimize_and_toggle_maximize_and_mcp_in_global_config() {
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let cli_btn = app.hits.cli_btn.expect("cli_btn");
        let min_btn = app.hits.minimize_btn.expect("minimize_btn");
        let max_btn = app.hits.maximize_btn.expect("maximize_btn");
        let quit_btn = app.hits.quit_btn.expect("quit_btn");
        let settings_btn = app.hits.settings_btn.expect("settings_btn");
        assert!(
            cli_btn.x < min_btn.x
                && min_btn.x < max_btn.x
                && max_btn.x < quit_btn.x
                && cli_btn.y == quit_btn.y
        );
        assert_eq!(settings_btn.y, 41);

        let read_row = |b: &ratatui::buffer::Buffer, y: u16| -> String {
            use unicode_width::UnicodeWidthStr;
            let mut out = String::new();
            let mut x = 0u16;
            while x < b.area.width {
                let sym = b[(x, y)].symbol();
                out.push_str(sym);
                x += sym.width().max(1) as u16;
            }
            out
        };
        let top_row = read_row(terminal.backend().buffer(), min_btn.y);
        assert!(top_row.contains("[ CLI ]"));
        assert!(top_row.contains("[ \u{F05B0} ]"));
        assert!(top_row.contains("[ \u{F05AF} ]"));
        assert!(top_row.contains("[ \u{F05AD} ]"));
        assert!(!top_row.contains("[ MCP ]"));
        assert!(!top_row.contains("[ 设置 ]"));
        assert!(!top_row.contains("[ 最小化 ]"));
        assert!(!top_row.contains("[ 最大化 ]"));
        assert!(!top_row.contains("[ 关闭 ]"));

        let top_buf = terminal.backend().buffer();
        assert_eq!(
            top_buf[(min_btn.x + 2, min_btn.y)].fg,
            top_buf[(max_btn.x + 2, max_btn.y)].fg,
            "minimize and maximize buttons must share unified color"
        );
        assert_eq!(
            top_buf[(max_btn.x + 2, max_btn.y)].fg,
            top_buf[(quit_btn.x + 2, quit_btn.y)].fg,
            "maximize and close buttons must share unified color"
        );

        let footer_row = read_row(terminal.backend().buffer(), settings_btn.y);
        assert!(footer_row.trim_end().ends_with("\u{F013}"));
        assert!(!footer_row.contains("[ \u{F013} ]"));
        assert_eq!(settings_btn.width, 3);

        // Click minimize icon button
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: min_btn.x + 2,
                row: min_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.last_window_action, Some("minimize"));
        assert_eq!(app.window_action_seq, 1);

        // Click maximize icon button -> toggles maximized and updates label to restore icon
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: max_btn.x + 2,
                row: max_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.window_maximized);
        assert_eq!(app.last_window_action, Some("toggle_maximize"));
        assert_eq!(app.window_action_seq, 2);

        app.on_terminal_resized(220, 60, false);
        assert_eq!(app.window_dims.columns, 220);
        assert_eq!(app.window_dims.lines, 60);

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let top_row_max = read_row(terminal.backend().buffer(), max_btn.y);
        assert!(top_row_max.contains("[ \u{F05B2} ]"));
        assert!(!top_row_max.contains("[ \u{F05AF} ]"));

        let restore_btn = app.hits.maximize_btn.expect("restore maximize_btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: restore_btn.x + 2,
                row: restore_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.window_maximized);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let top_row_restored = read_row(terminal.backend().buffer(), restore_btn.y);
        assert!(top_row_restored.contains("[ \u{F05AF} ]"));

        // Clicking bracketless ` ⚙ ` gear button in bottom-right footer opens Settings modal
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: settings_btn.x + 1,
                row: settings_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::Settings { .. }));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));

        // Clicking `MCP` in left-top `全局配置` opens McpPlaceholder modal
        let mcp_row = app.hits.top_config_mcp_row.expect("top_config_mcp_row");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: mcp_row.x + 2,
                row: mcp_row.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::McpPlaceholder));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));
    }

    #[test]
    fn archive_virtual_folders_create_move_to_existing_or_new_rename_and_delete() {
        use crate::app::{
            ArchiveFolderMenuAction, ArchiveHeaderMenuAction, ArchiveMoveTarget, ArchiveTreeRow,
            ChatMessage, MessageRole, SessionMenuAction, SidebarTreeRow,
        };
        use crate::sessions::SessionItem;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = vec![
            SessionItem {
                id: "sess-a".into(),
                title: "活跃主会话".into(),
                preview: "".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-11-30 12:00:00".into(),
            },
            SessionItem {
                id: "sess-b".into(),
                title: "待归档会话B".into(),
                preview: "".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-11-30 11:00:00".into(),
            },
            SessionItem {
                id: "sess-c".into(),
                title: "待归档会话C".into(),
                preview: "".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-11-30 10:00:00".into(),
            },
        ];
        app.selected_session = 0;
        app.archived_ids.clear();
        app.archive_folders.clear();
        app.archived_session_folders.clear();
        app.collapsed_workspaces.clear();
        app.archive_collapsed = true;
        app.rebuild_sidebar_tree();
        app.messages = vec![ChatMessage {
            role: MessageRole::User,
            timestamp: "12:00".into(),
            thinking: None,
            content: "hi".into(),
        }];

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let sb = app.hits.sidebar_inner.expect("sidebar_inner");

        // 1. Unarchived session right-click does NOT include `移动到...`
        let leaf_b_row = app
            .sidebar_tree_rows
            .iter()
            .position(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
            .expect("sess-b leaf") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 4,
                row: sb.y + leaf_b_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        match &app.modal {
            ModalState::SessionContextMenu { items, .. } => {
                assert!(!items.contains(&SessionMenuAction::MoveToArchiveFolder));
            }
            other => panic!("expected SessionContextMenu, got {other:?}"),
        }
        app.close_modal();

        // 2. Click `[+]` on archive header -> opens CreateArchiveFolder -> create `"项目归档"`
        let add_folder_btn = app
            .hits
            .sidebar_archive_add_folder_btn
            .expect("sidebar_archive_add_folder_btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: add_folder_btn.x + 1,
                row: add_folder_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::CreateArchiveFolder {
                move_session_id: None,
                ..
            }
        ));
        for ch in "项目归档".chars() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert!(matches!(app.modal, ModalState::None));
        assert_eq!(app.archive_folders, vec!["项目归档".to_string()]);
        assert!(!app.archive_collapsed);
        assert!(app.archive_tree_rows.iter().any(|r| matches!(
            r,
            ArchiveTreeRow::FolderHeader {
                folder_name,
                count: 0,
                ..
            } if folder_name == "项目归档"
        )));

        // 3. Right-click archive header -> opens ArchiveHeaderContextMenu
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_hdr = app
            .hits
            .sidebar_archive_header
            .expect("sidebar_archive_header");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: arch_hdr.x + 2,
                row: arch_hdr.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        match &app.modal {
            ModalState::ArchiveHeaderContextMenu { items, .. } => {
                assert!(items.contains(&ArchiveHeaderMenuAction::CreateFolder));
            }
            other => panic!("expected ArchiveHeaderContextMenu, got {other:?}"),
        }
        app.close_modal();

        // 4. Archive sess-b and sess-c, then right-click sess-b -> `移动到...` -> `"项目归档"`
        assert!(app.toggle_archive_session("sess-b", false));
        assert!(app.toggle_archive_session("sess-c", false));
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        let arch_list = app.hits.sidebar_archive_list.expect("sidebar_archive_list");
        let b_arch_row = app
            .archive_tree_rows
            .iter()
            .position(|r| matches!(r, ArchiveTreeRow::SessionLeaf { session_idx: 1, .. }))
            .expect("sess-b in archive") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: arch_list.x + 4,
                row: arch_list.y + b_arch_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let move_idx = match &app.modal {
            ModalState::SessionContextMenu { items, .. } => items
                .iter()
                .position(|it| *it == SessionMenuAction::MoveToArchiveFolder)
                .expect("MoveToArchiveFolder in archived session context menu"),
            other => panic!("expected SessionContextMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_inner = app.hits.context_menu_items_inner.expect("menu items");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 2,
                row: menu_inner.y + move_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let existing_idx = match &app.modal {
            ModalState::MoveArchiveSessionMenu {
                session_id, items, ..
            } => {
                assert_eq!(session_id, "sess-b");
                assert!(items.contains(&ArchiveMoveTarget::CreateNewFolder));
                items
                    .iter()
                    .position(
                        |t| matches!(t, ArchiveMoveTarget::ExistingFolder(f) if f == "项目归档"),
                    )
                    .expect("ExistingFolder 项目归档")
            }
            other => panic!("expected MoveArchiveSessionMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let move_menu_inner = app.hits.context_menu_items_inner.expect("move menu items");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: move_menu_inner.x + 2,
                row: move_menu_inner.y + existing_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(
            app.archived_session_folders
                .get("sess-b")
                .map(String::as_str),
            Some("项目归档")
        );

        // 5. Collapse and re-expand `项目归档` folder by left-clicking its header
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_list = app.hits.sidebar_archive_list.expect("archive list");
        let folder_row = app
            .archive_tree_rows
            .iter()
            .position(|r| matches!(r, ArchiveTreeRow::FolderHeader { folder_name, .. } if folder_name == "项目归档"))
            .expect("folder row") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: arch_list.x + 3,
                row: arch_list.y + folder_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.collapsed_archive_folders.contains("项目归档"));
        assert!(
            !app.archive_tree_rows
                .iter()
                .any(|r| { matches!(r, ArchiveTreeRow::SessionLeaf { session_idx: 1, .. }) })
        );
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: arch_list.x + 3,
                row: arch_list.y + folder_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.collapsed_archive_folders.contains("项目归档"));
        assert!(app.archive_tree_rows.iter().any(|r| {
            matches!(
                r,
                ArchiveTreeRow::SessionLeaf {
                    session_idx: 1,
                    folder_name: Some(f),
                    ..
                } if f == "项目归档"
            )
        }));

        // 6. Move sess-c into a brand-new virtual folder `"重要客户"` via `+ 新建虚拟文件夹...`
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_list = app.hits.sidebar_archive_list.expect("archive list");
        let c_arch_row = app
            .archive_tree_rows
            .iter()
            .position(|r| matches!(r, ArchiveTreeRow::SessionLeaf { session_idx: 2, .. }))
            .expect("sess-c in archive") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: arch_list.x + 4,
                row: arch_list.y + c_arch_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let move_idx_c = match &app.modal {
            ModalState::SessionContextMenu { items, .. } => items
                .iter()
                .position(|it| *it == SessionMenuAction::MoveToArchiveFolder)
                .unwrap(),
            other => panic!("expected SessionContextMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_inner_c = app.hits.context_menu_items_inner.expect("menu items");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner_c.x + 2,
                row: menu_inner_c.y + move_idx_c as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let create_new_idx = match &app.modal {
            ModalState::MoveArchiveSessionMenu { items, .. } => items
                .iter()
                .position(|t| *t == ArchiveMoveTarget::CreateNewFolder)
                .expect("CreateNewFolder"),
            other => panic!("expected MoveArchiveSessionMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let move_inner_c = app.hits.context_menu_items_inner.expect("move menu");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: move_inner_c.x + 2,
                row: move_inner_c.y + create_new_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::CreateArchiveFolder {
                move_session_id: Some(ref sid),
                ..
            } if sid == "sess-c"
        ));
        for ch in "重要客户".chars() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert_eq!(
            app.archived_session_folders
                .get("sess-c")
                .map(String::as_str),
            Some("重要客户")
        );

        // 7. Move sess-b back to `归档根目录`
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_list = app.hits.sidebar_archive_list.expect("archive list");
        let b_arch_row2 = app
            .archive_tree_rows
            .iter()
            .position(|r| matches!(r, ArchiveTreeRow::SessionLeaf { session_idx: 1, .. }))
            .expect("sess-b row") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: arch_list.x + 4,
                row: arch_list.y + b_arch_row2,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let move_idx_b2 = match &app.modal {
            ModalState::SessionContextMenu { items, .. } => items
                .iter()
                .position(|it| *it == SessionMenuAction::MoveToArchiveFolder)
                .unwrap(),
            other => panic!("expected SessionContextMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_inner_b2 = app.hits.context_menu_items_inner.expect("menu items");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner_b2.x + 2,
                row: menu_inner_b2.y + move_idx_b2 as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let root_idx = match &app.modal {
            ModalState::MoveArchiveSessionMenu { items, .. } => items
                .iter()
                .position(|t| *t == ArchiveMoveTarget::ArchiveRoot)
                .expect("ArchiveRoot"),
            other => panic!("expected MoveArchiveSessionMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let move_inner_b2 = app.hits.context_menu_items_inner.expect("move menu");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: move_inner_b2.x + 2,
                row: move_inner_b2.y + root_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.archived_session_folders.contains_key("sess-b"));

        // 8. Right-click `重要客户` -> rename to `VIP客户`, then delete folder -> sess-c remains archived in root
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_list = app.hits.sidebar_archive_list.expect("archive list");
        let vip_src_row = app
            .archive_tree_rows
            .iter()
            .position(|r| matches!(r, ArchiveTreeRow::FolderHeader { folder_name, .. } if folder_name == "重要客户"))
            .expect("重要客户 header") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: arch_list.x + 3,
                row: arch_list.y + vip_src_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let rename_idx = match &app.modal {
            ModalState::ArchiveFolderContextMenu {
                folder_name, items, ..
            } => {
                assert_eq!(folder_name, "重要客户");
                items
                    .iter()
                    .position(|a| *a == ArchiveFolderMenuAction::Rename)
                    .unwrap()
            }
            other => panic!("expected ArchiveFolderContextMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let fmenu = app.hits.context_menu_items_inner.expect("folder menu");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: fmenu.x + 2,
                row: fmenu.y + rename_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        if let ModalState::RenameArchiveFolder { input, .. } = &mut app.modal {
            *input = InputBuffer::from_text("VIP客户");
        } else {
            panic!("expected RenameArchiveFolder");
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert!(app.archive_folders.contains(&"VIP客户".to_string()));
        assert!(!app.archive_folders.contains(&"重要客户".to_string()));
        assert_eq!(
            app.archived_session_folders
                .get("sess-c")
                .map(String::as_str),
            Some("VIP客户")
        );

        // Delete `VIP客户` -> sess-c remains archived at root
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let arch_list = app.hits.sidebar_archive_list.expect("archive list");
        let vip_row = app
            .archive_tree_rows
            .iter()
            .position(|r| matches!(r, ArchiveTreeRow::FolderHeader { folder_name, .. } if folder_name == "VIP客户"))
            .expect("VIP客户 header") as u16;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: arch_list.x + 3,
                row: arch_list.y + vip_row,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let del_idx = match &app.modal {
            ModalState::ArchiveFolderContextMenu { items, .. } => items
                .iter()
                .position(|a| *a == ArchiveFolderMenuAction::Delete)
                .unwrap(),
            other => panic!("expected ArchiveFolderContextMenu, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let fmenu2 = app.hits.context_menu_items_inner.expect("folder menu");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: fmenu2.x + 2,
                row: fmenu2.y + del_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.archive_folders.contains(&"VIP客户".to_string()));
        assert!(app.is_session_archived("sess-c"));
        assert!(!app.archived_session_folders.contains_key("sess-c"));

        // 9. Moving into folder then unarchiving cleans up folder mapping
        assert!(app.move_archived_session_to_folder("sess-c", Some("项目归档"), false));
        assert_eq!(
            app.archived_session_folders
                .get("sess-c")
                .map(String::as_str),
            Some("项目归档")
        );
        assert!(!app.toggle_archive_session("sess-c", false));
        assert!(!app.is_session_archived("sess-c"));
        assert!(!app.archived_session_folders.contains_key("sess-c"));
    }

    #[test]
    fn agent_ask_question_modal_supports_single_multi_custom_background_queue_and_cancel() {
        use crate::sessions::{
            AgentQuestionAnswer, AgentQuestionItem, AskBridgeRequest, AskBridgeResponse,
            IncomingAgentQuestion, SessionItem,
        };
        use std::sync::mpsc;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = vec![
            SessionItem {
                id: "sess-fg".into(),
                title: "前台主会话".into(),
                preview: "".into(),
                workspace: "/tmp/ws-ask".into(),
                updated_at: "2026-12-02 15:00:00".into(),
            },
            SessionItem {
                id: "sess-bg".into(),
                title: "后台并行会话".into(),
                preview: "".into(),
                workspace: "/tmp/ws-ask".into(),
                updated_at: "2026-12-02 14:00:00".into(),
            },
        ];
        app.selected_session = 0;
        app.archived_ids.clear();
        app.collapsed_workspaces.clear();
        app.rebuild_sidebar_tree();

        let (ask_tx, ask_rx) = mpsc::channel::<IncomingAgentQuestion>();
        app.attach_ask_question_rx(ask_rx);

        // 1. Background session question queues without interrupting foreground UI and shows `[?]` badge
        let (bg_reply_tx, bg_reply_rx) = mpsc::channel::<AskBridgeResponse>();
        ask_tx
            .send(IncomingAgentQuestion {
                request: AskBridgeRequest {
                    request_id: "req-bg".into(),
                    session_id: "sess-bg".into(),
                    conversation_id: "sess-bg".into(),
                    questions: vec![AgentQuestionItem {
                        question: "后台任务是否覆盖输出目录？".into(),
                        options: vec!["覆盖".into(), "保留".into()],
                        is_multi_select: false,
                    }],
                },
                reply_tx: bg_reply_tx,
            })
            .unwrap();
        app.poll_incoming_agent_questions();
        assert!(matches!(app.modal, ModalState::None));
        assert!(app.has_pending_question_for_session("sess-bg"));

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let sb = app.hits.sidebar_inner.expect("sidebar_inner");
        let mut bg_row_txt = String::new();
        for x in sb.x..sb.right() {
            bg_row_txt.push_str(terminal.backend().buffer()[(x, sb.y + 2)].symbol());
        }
        assert!(
            bg_row_txt.contains("[?]"),
            "expected [?] badge on background row: {bg_row_txt:?}"
        );

        // 2. Foreground multi-question (single-select + multi-select with custom input) opens modal immediately
        let (fg_reply_tx, fg_reply_rx) = mpsc::channel::<AskBridgeResponse>();
        ask_tx
            .send(IncomingAgentQuestion {
                request: AskBridgeRequest {
                    request_id: "req-fg".into(),
                    session_id: "sess-fg".into(),
                    conversation_id: "sess-fg".into(),
                    questions: vec![
                        AgentQuestionItem {
                            question: "请选择数据库引擎".into(),
                            options: vec!["SQLite".into(), "PostgreSQL".into()],
                            is_multi_select: false,
                        },
                        AgentQuestionItem {
                            question: "需要启用哪些特性？".into(),
                            options: vec!["全文检索".into(), "审计日志".into()],
                            is_multi_select: true,
                        },
                    ],
                },
                reply_tx: fg_reply_tx,
            })
            .unwrap();
        app.poll_incoming_agent_questions();
        assert!(matches!(
            app.modal,
            ModalState::AgentQuestion { ref session_key } if session_key == "sess-fg"
        ));

        // Render modal & click option 2 ("PostgreSQL") on question 1, then press Enter to advance to question 2
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let opt2_rect = app.hits.agent_question_option_rows[1].0;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: opt2_rect.x + 3,
                row: opt2_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert_eq!(app.active_agent_question().unwrap().current_q, 1);

        // On question 2 (multi-select): toggle option 1 ("全文检索"), then click "其他" and type "限流熔断"
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char('1')), false);
        let custom_rect = app
            .hits
            .agent_question_option_rows
            .last()
            .expect("custom row")
            .0;
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: custom_rect.x + 3,
                row: custom_rect.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.active_agent_question().unwrap().editing_custom);
        for ch in "限流熔断".chars() {
            handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Char(ch)), false);
        }
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);

        assert!(matches!(app.modal, ModalState::None));
        assert!(!app.has_pending_question_for_session("sess-fg"));
        let fg_resp = fg_reply_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(!fg_resp.cancelled);
        assert_eq!(
            fg_resp.answers,
            vec![
                AgentQuestionAnswer {
                    question: "请选择数据库引擎".into(),
                    selected: vec!["PostgreSQL".into()],
                },
                AgentQuestionAnswer {
                    question: "需要启用哪些特性？".into(),
                    selected: vec!["全文检索".into(), "限流熔断".into()],
                },
            ]
        );

        // 3. Switching to background session auto-opens its queued question; Esc cancels cleanly
        app.select_session_index(1);
        assert!(matches!(
            app.modal,
            ModalState::AgentQuestion { ref session_key } if session_key == "sess-bg"
        ));
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));
        assert!(!app.has_pending_question_for_session("sess-bg"));
        let bg_resp = bg_reply_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(bg_resp.cancelled);
    }

    #[test]
    fn footer_bracketless_gear_settings_button_width_click_and_active_invert_work() {
        let mut app = App::new();
        app.live_backend = false;
        app.logged_in_account = Some("dev@example.com".into());

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        let settings_btn = app.hits.settings_btn.expect("settings_btn hit rect");
        assert_eq!(settings_btn.width, 3);
        assert_eq!(settings_btn.height, 1);

        let buf = terminal.backend().buffer();
        let footer = row_line(buf, settings_btn.y, 160);
        assert!(footer.contains(" \u{F013} "), "footer={footer}");
        assert!(!footer.contains("[ \u{F013} ]"), "footer={footer}");
        assert_eq!(buf[(settings_btn.x, settings_btn.y)].symbol(), " ");
        assert_eq!(
            buf[(settings_btn.x + 1, settings_btn.y)].symbol(),
            "\u{F013}"
        );
        assert_eq!(buf[(settings_btn.x + 2, settings_btn.y)].symbol(), " ");
        assert_eq!(
            buf[(settings_btn.x + 1, settings_btn.y)].fg,
            app.theme.accent_amber
        );
        assert_eq!(
            buf[(settings_btn.x + 1, settings_btn.y)].bg,
            app.theme.bg_base
        );

        // Click opens Settings modal and active state inverts all 3 columns as one pill
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: settings_btn.x + 1,
                row: settings_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(app.modal, ModalState::Settings { .. }));

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let active_buf = terminal.backend().buffer();
        let adj_bg = active_buf[(settings_btn.x.saturating_sub(1), settings_btn.y)].bg;
        let active_fg = active_buf[(settings_btn.x, settings_btn.y)].fg;
        let active_bg = active_buf[(settings_btn.x, settings_btn.y)].bg;
        assert_ne!(
            active_bg, adj_bg,
            "active gear pill must invert bg relative to adjacent footer cell"
        );
        for dx in 0..3u16 {
            let cell = &active_buf[(settings_btn.x + dx, settings_btn.y)];
            assert_eq!(
                cell.fg, active_fg,
                "active gear cell dx={dx} must share uniform inverted fg"
            );
            assert_eq!(
                cell.bg, active_bg,
                "active gear cell dx={dx} must share uniform inverted bg"
            );
        }
    }

    #[test]
    fn sidebar_session_filter_menu_working_empty_recent_flat_wheel_and_search_work() {
        use crate::sessions::{
            AgentQuestionItem, AskBridgeRequest, IncomingAgentQuestion, SessionItem,
        };
        use std::sync::mpsc;

        let mut app = App::new();
        app.live_backend = false;
        app.archived_ids.clear();
        app.collapsed_workspaces.clear();
        app.private_workspaces.clear();
        app.private_session_ids.clear();
        app.sessions = vec![
            SessionItem {
                id: "s-ws1-old".into(),
                title: "旧任务日志".into(),
                preview: "old log".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-12-01 10:00:00".into(),
            },
            SessionItem {
                id: "s-ws1-run".into(),
                title: "修复流式抖动".into(),
                preview: "stream fix".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-12-05 18:00:00".into(),
            },
            SessionItem {
                id: "s-ws2-ask".into(),
                title: "架构方案确认".into(),
                preview: "ask question".into(),
                workspace: "/tmp/ws-secret".into(),
                updated_at: "2026-12-04 12:00:00".into(),
            },
            SessionItem {
                id: "s-ws2-ext".into(),
                title: "外部终端会话".into(),
                preview: "locked elsewhere".into(),
                workspace: "/tmp/ws-secret".into(),
                updated_at: "2026-12-06 09:00:00".into(),
            },
            SessionItem {
                id: "s-ws3-arch".into(),
                title: "已归档会话".into(),
                preview: "archived".into(),
                workspace: "/tmp/ws-gamma".into(),
                updated_at: "2026-12-06 09:30:00".into(),
            },
        ];
        app.archived_ids.insert("s-ws3-arch".into());
        app.private_workspaces.insert("/tmp/ws-secret".into());
        app.simulated_locked_sessions.insert("s-ws2-ext".into());
        app.selected_session = 0;
        app.rebuild_sidebar_tree();

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();

        // 1. All 4 top-border buttons exist in order without overlapping
        let s_btn = app.hits.sidebar_search_btn.expect("search btn");
        let a_btn = app.hits.add_workspace_btn.expect("add btn");
        let f_btn = app.hits.sidebar_filter_btn.expect("filter btn");
        let fold_btn = app.hits.toggle_all_workspaces_btn.expect("fold btn");
        assert_eq!(s_btn.y, a_btn.y);
        assert_eq!(a_btn.y, f_btn.y);
        assert_eq!(f_btn.y, fold_btn.y);
        assert!(s_btn.right() <= a_btn.x);
        assert!(a_btn.right() <= f_btn.x);
        assert!(f_btn.right() <= fold_btn.x);
        let hdr = row_line(terminal.backend().buffer(), f_btn.y, 38);
        assert!(
            hdr.contains("[🔍]")
                && hdr.contains("[+]")
                && hdr.contains("[\u{F0232}]")
                && hdr.contains("[\u{F0236}]"),
            "hdr={hdr}"
        );

        // 2. Click `[󰈲]` opens dropdown menu with live counts; Esc closes cleanly
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: f_btn.x + 1,
                row: f_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::SidebarFilterMenu { selected: 0, .. }
        ));
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_screen: String = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(menu_screen.contains("会话筛选"));
        assert!(menu_screen.contains("✓ 全部"));
        assert!(menu_screen.contains("正在工作 (0)"));
        assert!(menu_screen.contains("最近活跃 (4)"));

        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Esc), false);
        assert!(matches!(app.modal, ModalState::None));

        // 3. Re-open & choose `正在工作` via keyboard -> empty state with `[显示全部]` button
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: f_btn.x + 1,
                row: f_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Down), false);
        handle_key_with_persistence(&mut app, KeyEvent::from(KeyCode::Enter), false);
        assert_eq!(app.sidebar_filter, SidebarSessionFilter::Working);
        assert!(app.sidebar_tree_rows.is_empty());

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let empty_screen: String = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(empty_screen.contains("暂无正在工作的会话"));
        assert!(empty_screen.contains("[显示全部]"));
        let show_all_btn = app
            .hits
            .sidebar_filter_show_all_btn
            .expect("show_all_btn in empty Working state");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: show_all_btn.x + 2,
                row: show_all_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.sidebar_filter, SidebarSessionFilter::All);

        // 4. Inject 1 local running turn + 1 local pending ask_question -> Working shows ONLY those 2 (never external lock)
        let _turn_tx = app.inject_mock_active_turn("s-ws1-run", "fix streaming");
        let (ask_tx, ask_rx) = mpsc::channel();
        app.attach_ask_question_rx(ask_rx);
        let (q_reply_tx, _q_reply_rx) = mpsc::channel();
        ask_tx
            .send(IncomingAgentQuestion {
                request: AskBridgeRequest {
                    request_id: "req-filter".into(),
                    session_id: "s-ws2-ask".into(),
                    conversation_id: "s-ws2-ask".into(),
                    questions: vec![AgentQuestionItem {
                        question: "选择方案".into(),
                        options: vec!["A".into(), "B".into()],
                        is_multi_select: false,
                    }],
                },
                reply_tx: q_reply_tx,
            })
            .unwrap();
        app.poll_incoming_agent_questions();

        // Open filter dropdown and click `正在工作 (2)` via mouse
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let f_btn = app.hits.sidebar_filter_btn.unwrap();
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: f_btn.x + 1,
                row: f_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_inner = app.hits.context_menu_items_inner.expect("menu inner");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 2,
                row: menu_inner.y + 1, // item 1: Working
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.sidebar_filter, SidebarSessionFilter::Working);
        assert_eq!(app.sidebar_tree_rows.len(), 2);
        assert!(matches!(
            app.sidebar_tree_rows[0],
            SidebarTreeRow::FlatSession { session_idx: 2, .. }
        ));
        assert!(matches!(
            app.sidebar_tree_rows[1],
            SidebarTreeRow::FlatSession { session_idx: 1, .. }
        ));

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let work_buf = terminal.backend().buffer();
        let f_btn = app.hits.sidebar_filter_btn.unwrap();
        assert_eq!(work_buf[(f_btn.x + 1, f_btn.y)].bg, app.theme.accent_brand);
        let fold_btn = app.hits.toggle_all_workspaces_btn.unwrap();
        assert_eq!(
            work_buf[(fold_btn.x + 1, fold_btn.y)].fg,
            app.theme.fg_muted
        );
        let clear_btn = app.hits.sidebar_filter_clear_btn.expect("filter clear [×]");
        let banner = row_line(work_buf, clear_btn.y, 38);
        assert!(
            banner.contains("筛选: 正在工作 (2)") && banner.contains("[×]"),
            "banner={banner}"
        );

        // 5. Switch to `最近活跃`: unarchived sorted by updated_at desc, flat rows with right-aligned workspace badge (private masked), `[󰈶]` disabled
        app.set_sidebar_filter(SidebarSessionFilter::RecentlyActive);
        assert_eq!(app.sidebar_tree_rows.len(), 4);
        let flat_ids: Vec<&str> = app
            .sidebar_tree_rows
            .iter()
            .map(|r| match r {
                SidebarTreeRow::FlatSession { session_idx, .. } => {
                    app.sessions[*session_idx].id.as_str()
                }
                other => panic!("expected FlatSession, got {other:?}"),
            })
            .collect();
        assert_eq!(
            flat_ids,
            vec!["s-ws2-ext", "s-ws1-run", "s-ws2-ask", "s-ws1-old"]
        );
        // Private workspace badge is masked as asterisks (9 chars for "ws-secret")
        if let SidebarTreeRow::FlatSession {
            workspace_badge, ..
        } = &app.sidebar_tree_rows[0]
        {
            assert_eq!(workspace_badge, "*********");
        }
        if let SidebarTreeRow::FlatSession {
            workspace_badge, ..
        } = &app.sidebar_tree_rows[1]
        {
            assert_eq!(workspace_badge, "ws-alpha");
        }

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let fold_btn = app.hits.toggle_all_workspaces_btn.unwrap();
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: fold_btn.x + 1,
                row: fold_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(
            app.collapsed_workspaces.is_empty(),
            "fold button must be disabled in flat mode"
        );

        // Left-click flat row 1 (`s-ws1-run`) switches active session; right-click opens SessionContextMenu
        let sb = app.hits.sidebar_inner.expect("sidebar_inner");
        let row1_txt = row_line(terminal.backend().buffer(), sb.y + 1, 38);
        assert!(row1_txt.contains("ws-alpha"), "row1_txt={row1_txt}");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: sb.x + 4,
                row: sb.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.active_session().unwrap().id, "s-ws1-run");

        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 4,
                row: sb.y + 3,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(matches!(
            app.modal,
            ModalState::SessionContextMenu { ref session_id, .. } if session_id == "s-ws1-old"
        ));
        app.close_modal();

        // Up/Down navigation follows flat visual order (`s-ws1-run` -> `s-ws2-ask` -> `s-ws1-old`)
        app.select_next_session();
        assert_eq!(app.active_session().unwrap().id, "s-ws2-ask");
        app.close_modal(); // close auto-opened AgentQuestion for s-ws2-ask
        app.select_next_session();
        assert_eq!(app.active_session().unwrap().id, "s-ws1-old");

        // 6. AND stacking with `[🔍]` keyword search + `[×]` one-click clear
        app.sidebar_search_query = InputBuffer::from_text("流式");
        app.rebuild_sidebar_tree();
        assert_eq!(app.sidebar_tree_rows.len(), 1);
        assert!(matches!(
            app.sidebar_tree_rows[0],
            SidebarTreeRow::FlatSession { session_idx: 1, .. }
        ));
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let clear_btn = app.hits.sidebar_filter_clear_btn.expect("clear btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: clear_btn.x + 1,
                row: clear_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.sidebar_filter, SidebarSessionFilter::All);
        assert_eq!(app.sidebar_search_query.text, "流式");

        // 7. Mouse wheel scrolls flat list when rows exceed viewport height
        app.clear_sidebar_search();
        for i in 0..30 {
            app.sessions.push(SessionItem {
                id: format!("s-extra-{i:02}"),
                title: format!("额外会话 {i:02}"),
                preview: String::new(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: format!("2026-11-{:02} 10:00:00", (i % 28) + 1),
            });
        }
        app.set_sidebar_filter(SidebarSessionFilter::RecentlyActive);
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let sb = app.hits.sidebar_inner.expect("sidebar_inner");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: sb.x + 4,
                row: sb.y + 1,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert!(
            app.sidebar_scroll_offset > 0,
            "mouse wheel must scroll flat sidebar list"
        );
    }

    #[test]
    fn center_chat_top_border_renders_waiting_working_idle_status_and_truncates_long_title_with_toast()
     {
        use crate::sessions::{
            AgentQuestionItem, AskBridgeRequest, IncomingAgentQuestion, SessionItem,
        };
        use ratatui::style::Modifier;
        use std::sync::mpsc;

        let mut app = App::new();
        app.live_backend = false;
        app.transcript_pending = false;
        app.demo_anim = false;
        app.local_pending_reply = None;
        app.sessions = vec![SessionItem {
            id: "s-chat-status".into(),
            title: "常规会话".into(),
            preview: String::new(),
            workspace: "/tmp/ws-chat".into(),
            updated_at: "2026-12-06 09:00:00".into(),
        }];
        app.selected_session = 0;
        app.rebuild_sidebar_tree();

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("terminal");

        // 1. Idle state: `· Idle` in `fg_muted`
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let chat_inner = app.hits.chat_inner.expect("chat_inner");
        let top_y = chat_inner.y.saturating_sub(1);
        let buf = terminal.backend().buffer();
        let top_row = row_line(buf, top_y, 160);
        assert!(
            top_row.contains("常规会话  · Idle "),
            "expected idle status badge: {top_row}"
        );
        let idle_x = (chat_inner.x..chat_inner.right())
            .find(|&x| buf[(x, top_y)].symbol() == "·")
            .expect("middle dot cell");
        assert_eq!(buf[(idle_x, top_y)].fg, app.theme.fg_muted);

        // 2. Working state: `<spinner> Working` in `accent_brand` + BOLD
        let _turn_tx = app.inject_mock_active_turn("s-chat-status", "run work");
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let top_row = row_line(buf, top_y, 160);
        assert!(
            top_row.contains("Working "),
            "expected Working status badge: {top_row}"
        );
        assert!(!top_row.contains("· Idle"));
        let w_x = (chat_inner.x..chat_inner.right())
            .find(|&x| buf[(x, top_y)].symbol() == "W")
            .expect("W cell in Working");
        assert_eq!(buf[(w_x, top_y)].fg, app.theme.accent_brand);
        assert!(buf[(w_x, top_y)].modifier.contains(Modifier::BOLD));

        // 3. Waiting state takes priority over Working when ask_question is pending: `● Waiting` in `accent_amber` + BOLD
        let (ask_tx, ask_rx) = mpsc::channel();
        app.attach_ask_question_rx(ask_rx);
        let (reply_tx, _reply_rx) = mpsc::channel();
        ask_tx
            .send(IncomingAgentQuestion {
                request: AskBridgeRequest {
                    request_id: "req-status".into(),
                    session_id: "s-chat-status".into(),
                    conversation_id: "s-chat-status".into(),
                    questions: vec![AgentQuestionItem {
                        question: "确认部署？".into(),
                        options: vec!["是".into(), "否".into()],
                        is_multi_select: false,
                    }],
                },
                reply_tx,
            })
            .unwrap();
        app.poll_incoming_agent_questions();
        app.modal = ModalState::None; // inspect un-scrimmed center panel border directly

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let top_row = row_line(buf, top_y, 160);
        assert!(
            top_row.contains("● Waiting "),
            "expected Waiting status badge taking priority over Working: {top_row}"
        );
        assert!(!top_row.contains("Working"));
        let dot_x = (chat_inner.x..chat_inner.right())
            .find(|&x| buf[(x, top_y)].symbol() == "●")
            .expect("● cell in Waiting");
        assert_eq!(buf[(dot_x, top_y)].fg, app.theme.accent_amber);
        assert!(buf[(dot_x, top_y)].modifier.contains(Modifier::BOLD));

        // 4. Ultra-long title + active copy Toast: title truncates with `…`, status badge & Toast stay completely intact
        app.sessions[0].title =
            "这是一个非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常长的会话标题用来验证防碰撞截断".into();
        let toast_str = " ✓ 复制全文（256 字符） ";
        app.copy_toast = Some((
            std::time::Instant::now() + Duration::from_secs(5),
            toast_str.into(),
        ));
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        let top_row = row_line(buf, top_y, 160);
        assert!(
            top_row.contains("…  ● Waiting "),
            "long title must truncate with ellipsis before intact status badge: {top_row}"
        );
        assert!(
            top_row.contains(toast_str),
            "copy toast must remain intact alongside truncated title & status badge: {top_row}"
        );
    }

    #[test]
    fn warm_pool_chip_icon_resident_filter_and_release_worker_context_menu_work() {
        use crate::app::SessionMenuAction;
        use crate::sessions::{
            AgentQuestionItem, AskBridgeRequest, IncomingAgentQuestion, SessionItem,
        };
        use std::sync::mpsc;

        let mut app = App::new();
        app.live_backend = false;
        app.transcript_pending = false;
        app.demo_anim = false;
        app.local_pending_reply = None;
        app.archived_ids.clear();
        app.collapsed_workspaces.clear();
        app.private_workspaces.clear();
        app.private_session_ids.clear();
        app.resident_pool_session_ids.clear();
        app.sessions = vec![
            SessionItem {
                id: "s-cold".into(),
                title: "冷历史会话".into(),
                preview: "cold".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-12-06 08:00:00".into(),
            },
            SessionItem {
                id: "s-pool-old".into(),
                title: "旧热池会话".into(),
                preview: "pool old".into(),
                workspace: "/tmp/ws-alpha".into(),
                updated_at: "2026-12-03 10:00:00".into(),
            },
            SessionItem {
                id: "s-pool-new".into(),
                title: "新热池超长标题检验右对齐".into(),
                preview: "pool new".into(),
                workspace: "/tmp/ws-beta".into(),
                updated_at: "2026-12-05 10:00:00".into(),
            },
            SessionItem {
                id: "s-running".into(),
                title: "运行中任务".into(),
                preview: "running".into(),
                workspace: "/tmp/ws-beta".into(),
                updated_at: "2026-12-01 10:00:00".into(),
            },
            SessionItem {
                id: "s-question".into(),
                title: "待确认提问".into(),
                preview: "ask".into(),
                workspace: "/tmp/ws-gamma".into(),
                updated_at: "2026-12-02 10:00:00".into(),
            },
            SessionItem {
                id: "s-archived".into(),
                title: "已归档热池".into(),
                preview: "archived".into(),
                workspace: "/tmp/ws-gamma".into(),
                updated_at: "2026-12-06 09:00:00".into(),
            },
        ];
        app.archived_ids.insert("s-archived".into());
        app.selected_session = 0;

        // Inject warm pool snapshot including running/question IDs to prove same-slot non-stacking
        app.resident_pool_session_ids.insert("s-pool-old".into());
        app.resident_pool_session_ids.insert("s-pool-new".into());
        app.resident_pool_session_ids.insert("s-running".into());
        app.resident_pool_session_ids.insert("s-question".into());
        let _turn_tx = app.inject_mock_active_turn("s-running", "do work");
        let (ask_tx, ask_rx) = mpsc::channel();
        app.attach_ask_question_rx(ask_rx);
        let (q_reply_tx, _q_reply_rx) = mpsc::channel();
        ask_tx
            .send(IncomingAgentQuestion {
                request: AskBridgeRequest {
                    request_id: "req-res".into(),
                    session_id: "s-question".into(),
                    conversation_id: "s-question".into(),
                    questions: vec![AgentQuestionItem {
                        question: "是否继续".into(),
                        options: vec!["是".into(), "否".into()],
                        is_multi_select: false,
                    }],
                },
                reply_tx: q_reply_tx,
            })
            .unwrap();
        app.poll_incoming_agent_questions();
        app.rebuild_sidebar_tree();

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).expect("terminal");

        // 1. Tree view (`All`): idle pooled sessions render `\u{F035B}` in `accent_soft`; cold/running/question do not stack `\u{F035B}`
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let sb = app.hits.sidebar_inner.expect("sidebar_inner");
        let buf = terminal.backend().buffer();
        let find_tree_row_y = |app: &App, target_idx: usize| -> u16 {
            let pos = app
                .sidebar_tree_rows
                .iter()
                .position(|r| {
                    matches!(
                        r,
                        SidebarTreeRow::SessionLeaf { session_idx, .. }
                            | SidebarTreeRow::FlatSession { session_idx, .. }
                            if *session_idx == target_idx
                    )
                })
                .expect("target row in sidebar");
            sb.y + (pos - app.sidebar_scroll_offset) as u16
        };

        let cold_row = row_line(buf, find_tree_row_y(&app, 0), 38);
        assert!(!cold_row.contains('\u{F035B}'), "cold_row={cold_row}");

        let pool_old_y = find_tree_row_y(&app, 1);
        let pool_old_row = row_line(buf, pool_old_y, 38);
        assert!(
            pool_old_row.contains("\u{F035B} "),
            "pool_old_row={pool_old_row}"
        );
        let chip_x = (sb.x..sb.right())
            .find(|&x| buf[(x, pool_old_y)].symbol() == "\u{F035B}")
            .expect("chip icon cell");
        assert_eq!(buf[(chip_x, pool_old_y)].fg, app.theme.accent_soft);

        let running_row = row_line(buf, find_tree_row_y(&app, 3), 38);
        assert!(
            !running_row.contains('\u{F035B}'),
            "running must not stack chip: {running_row}"
        );
        let question_row = row_line(buf, find_tree_row_y(&app, 4), 38);
        assert!(question_row.contains("[?] "), "question_row={question_row}");
        assert!(
            !question_row.contains('\u{F035B}'),
            "question must not stack chip: {question_row}"
        );

        // 2. Click `[󰈲]` -> 4-item dropdown menu with accurate live counts (`内存常驻 (4)`)
        let f_btn = app.hits.sidebar_filter_btn.expect("filter btn");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: f_btn.x + 1,
                row: f_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let menu_screen: String = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(menu_screen.contains("✓ 全部"));
        assert!(menu_screen.contains("正在工作 (2)"));
        assert!(menu_screen.contains("内存常驻 (4)"));
        assert!(menu_screen.contains("最近活跃 (5)"));

        // Click item 2 (`内存常驻`)
        let menu_inner = app.hits.context_menu_items_inner.expect("menu inner");
        assert_eq!(
            menu_inner.height, 4,
            "dropdown must show all 4 filter items"
        );
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: menu_inner.x + 2,
                row: menu_inner.y + 2,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.sidebar_filter, SidebarSessionFilter::Resident);

        // 3. Resident flat view: strict order `[?] > running > pool(updated_at desc)`, chip + right-aligned badge, `[󰈶]` disabled
        let res_ids: Vec<&str> = app
            .sidebar_tree_rows
            .iter()
            .map(|r| match r {
                SidebarTreeRow::FlatSession { session_idx, .. } => {
                    app.sessions[*session_idx].id.as_str()
                }
                other => panic!("expected FlatSession, got {other:?}"),
            })
            .collect();
        assert_eq!(
            res_ids,
            vec!["s-question", "s-running", "s-pool-new", "s-pool-old"]
        );

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let res_buf = terminal.backend().buffer();
        let clear_btn = app.hits.sidebar_filter_clear_btn.expect("filter clear btn");
        let banner = row_line(res_buf, clear_btn.y, 38);
        assert!(
            banner.contains("筛选: 内存常驻 (4)") && banner.contains("[×]"),
            "banner={banner}"
        );
        let fold_btn = app.hits.toggle_all_workspaces_btn.expect("fold btn");
        assert_eq!(res_buf[(fold_btn.x + 1, fold_btn.y)].fg, app.theme.fg_muted);
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: fold_btn.x + 1,
                row: fold_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(app.collapsed_workspaces.is_empty());

        let sb = app.hits.sidebar_inner.expect("sidebar_inner in Resident");
        let pool_new_flat_row = row_line(res_buf, sb.y + 2, 38);
        assert!(
            pool_new_flat_row.contains("\u{F035B} ") && pool_new_flat_row.contains("ws-beta"),
            "flat row with chip must preserve right-aligned workspace badge: {pool_new_flat_row}"
        );
        assert!(
            pool_new_flat_row.ends_with('│'),
            "flat row with chip must not overflow sidebar border: {pool_new_flat_row}"
        );

        // 4. Right-click `ReleaseWorker` visibility & action
        app.open_session_context_menu(0, 6, 6); // cold
        match &app.modal {
            ModalState::SessionContextMenu { items, .. } => {
                assert!(!items.contains(&SessionMenuAction::ReleaseWorker));
            }
            other => panic!("expected SessionContextMenu for cold, got {other:?}"),
        }
        app.close_modal();

        app.open_session_context_menu(3, 6, 6); // running
        match &app.modal {
            ModalState::SessionContextMenu { items, .. } => {
                assert!(!items.contains(&SessionMenuAction::ReleaseWorker));
            }
            other => panic!("expected SessionContextMenu for running, got {other:?}"),
        }
        app.close_modal();

        // Right-click row 2 (`s-pool-new`) in Resident flat list -> contains `释放内存进程`
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Right),
                column: sb.x + 4,
                row: sb.y + 2,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        let rel_idx = match &app.modal {
            ModalState::SessionContextMenu {
                session_id, items, ..
            } => {
                assert_eq!(session_id, "s-pool-new");
                assert_eq!(SessionMenuAction::ReleaseWorker.label(), "释放内存进程");
                items
                    .iter()
                    .position(|&it| it == SessionMenuAction::ReleaseWorker)
                    .expect("ReleaseWorker must appear for idle pooled session")
            }
            other => panic!("expected SessionContextMenu for pooled session, got {other:?}"),
        };
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let ctx_inner = app.hits.context_menu_items_inner.expect("ctx inner");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: ctx_inner.x + 2,
                row: ctx_inner.y + rel_idx as u16,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert!(!app.is_session_in_memory_pool("s-pool-new"));
        assert_eq!(app.sidebar_tree_rows.len(), 3);
        assert!(app.sessions.iter().any(|s| s.id == "s-pool-new"));
        assert!(
            app.active_copy_toast()
                .is_some_and(|t| t.contains("已释放内存进程"))
        );

        // Archiving an idle pooled session also evicts it from resident_pool_session_ids
        assert!(app.is_session_in_memory_pool("s-pool-old"));
        app.toggle_archive_session("s-pool-old", false);
        assert!(!app.is_session_in_memory_pool("s-pool-old"));

        // 5. Resident empty state shows `"暂无常驻内存的会话"` + clickable `[显示全部]`
        app.cancel_all_active_turns();
        app.cancel_pending_question_for_session("s-question");
        app.set_sidebar_filter(SidebarSessionFilter::Resident);
        assert!(app.sidebar_tree_rows.is_empty());

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let empty_screen: String = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(empty_screen.contains("暂无常驻内存的会话"));
        assert!(empty_screen.contains("[显示全部]"));
        let show_all_btn = app
            .hits
            .sidebar_filter_show_all_btn
            .expect("show_all_btn in empty Resident state");
        handle_mouse_with_persistence(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: show_all_btn.x + 2,
                row: show_all_btn.y,
                modifiers: KeyModifiers::NONE,
            },
            false,
        );
        assert_eq!(app.sidebar_filter, SidebarSessionFilter::All);
    }

    fn collect_rs_files_recursively(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                if path.is_dir() {
                    collect_rs_files_recursively(&path, out);
                } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(path);
                }
            }
        }
    }

    fn prod_lines_before_mod_tests(content: &str) -> Vec<(usize, &str)> {
        let mut out = Vec::new();
        for (idx, line) in content.lines().enumerate() {
            if line.trim_start().starts_with("mod tests") {
                break;
            }
            out.push((idx + 1, line));
        }
        out
    }

    #[test]
    fn chat_render_cache_invalidates_across_same_index_sessions_and_streaming_edits() {
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = vec![
            sessions::SessionItem {
                id: "sess-alpha".into(),
                title: "Alpha".into(),
                workspace: "/tmp/ws".into(),
                updated_at: "2026-12-06 12:00".into(),
                preview: "hello alpha".into(),
            },
            sessions::SessionItem {
                id: "sess-beta".into(),
                title: "Beta".into(),
                workspace: "/tmp/ws".into(),
                updated_at: "2026-12-06 11:00".into(),
                preview: "hello beta".into(),
            },
        ];
        app.selected_session = 0;
        app.messages = vec![app::ChatMessage {
            role: app::MessageRole::Assistant,
            timestamp: "2026-12-06 12:00".into(),
            thinking: None,
            content: "UNIQUE_ALPHA_BODY".into(),
        }];
        app.invalidate_chat_cache();

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let frame1 = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(frame1.contains("UNIQUE_ALPHA_BODY"));

        // Swap index 0 to a different session_id with identical message count WITHOUT calling invalidate_chat_cache()
        app.sessions.swap(0, 1);
        app.messages = vec![app::ChatMessage {
            role: app::MessageRole::Assistant,
            timestamp: "2026-12-06 11:00".into(),
            thinking: None,
            content: "UNIQUE_BETA_BODY".into(),
        }];
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let frame2 = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(
            frame2.contains("UNIQUE_BETA_BODY") && !frame2.contains("UNIQUE_ALPHA_BODY"),
            "ChatRenderCache must auto-invalidate when session_id changes at same index"
        );

        // Mutate last message content length in place WITHOUT invalidating cache manually
        app.messages[0].content.push_str(" STREAM_DELTA_42");
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let frame3 = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(
            frame3.contains("STREAM_DELTA_42"),
            "ChatRenderCache must auto-invalidate when last message length grows"
        );

        // Toggling private mode must also invalidate cached key automatically
        let prev_key = app.chat_cache.key.clone();
        app.private_session_ids.insert("sess-beta".into());
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert_ne!(app.chat_cache.key, prev_key);
    }

    #[test]
    fn concurrent_same_session_ask_questions_queue_fifo_and_cancel_drains_all() {
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = vec![sessions::SessionItem {
            id: "sess-ask-fifo".into(),
            title: "Ask FIFO".into(),
            workspace: "/tmp/ws".into(),
            updated_at: "2026-12-06 12:00".into(),
            preview: String::new(),
        }];
        app.selected_session = 0;
        app.rebuild_sidebar_tree();
        let sid = app.active_session().unwrap().id.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        app.attach_ask_question_rx(rx);

        let (reply_tx1, reply_rx1) = std::sync::mpsc::channel();
        let (reply_tx2, reply_rx2) = std::sync::mpsc::channel();
        tx.send(sessions::IncomingAgentQuestion {
            request: sessions::AskBridgeRequest {
                request_id: "req-1".into(),
                session_id: sid.clone(),
                conversation_id: sid.clone(),
                questions: vec![sessions::AgentQuestionItem {
                    question: "问题一：选择方案？".into(),
                    options: vec!["方案 A".into(), "方案 B".into()],
                    is_multi_select: false,
                }],
            },
            reply_tx: reply_tx1,
        })
        .unwrap();
        tx.send(sessions::IncomingAgentQuestion {
            request: sessions::AskBridgeRequest {
                request_id: "req-2".into(),
                session_id: sid.clone(),
                conversation_id: sid.clone(),
                questions: vec![sessions::AgentQuestionItem {
                    question: "问题二：确认发布？".into(),
                    options: vec!["立刻发布".into(), "稍后".into()],
                    is_multi_select: false,
                }],
            },
            reply_tx: reply_tx2,
        })
        .unwrap();

        app.poll_incoming_agent_questions();
        assert_eq!(app.pending_question_count_for_session(&sid), 2);
        // Q1 must NOT have been cancelled by Q2 arriving
        assert!(reply_rx1.try_recv().is_err());
        assert!(matches!(
            &app.modal,
            app::ModalState::AgentQuestion { session_key } if session_key == &sid
        ));

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let screen_q1 = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(screen_q1.contains("(+1 待答)"));
        assert!(screen_q1.contains("问题一：选择方案？"));

        // Confirm Q1 -> delivers Q1 answer and seamlessly shows Q2
        assert!(app.agent_question_confirm_or_advance());
        let resp1 = reply_rx1.try_recv().expect("Q1 reply delivered");
        assert!(!resp1.cancelled);
        assert_eq!(resp1.answers[0].selected, vec!["方案 A".to_string()]);
        assert_eq!(app.pending_question_count_for_session(&sid), 1);
        assert!(matches!(
            &app.modal,
            app::ModalState::AgentQuestion { session_key } if session_key == &sid
        ));

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let screen_q2 = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(screen_q2.contains("问题二：确认发布？"));

        // Confirm Q2 -> delivers Q2 answer and closes modal
        assert!(app.agent_question_confirm_or_advance());
        let resp2 = reply_rx2.try_recv().expect("Q2 reply delivered");
        assert!(!resp2.cancelled);
        assert_eq!(resp2.answers[0].selected, vec!["立刻发布".to_string()]);
        assert_eq!(app.pending_question_count_for_session(&sid), 0);
        assert!(matches!(app.modal, app::ModalState::None));

        // Enqueue 2 more questions and verify cancel_pending_question_for_session cancels ALL
        let (c_tx1, c_rx1) = std::sync::mpsc::channel();
        let (c_tx2, c_rx2) = std::sync::mpsc::channel();
        for (req_id, rtx) in [("req-3", c_tx1), ("req-4", c_tx2)] {
            tx.send(sessions::IncomingAgentQuestion {
                request: sessions::AskBridgeRequest {
                    request_id: req_id.into(),
                    session_id: sid.clone(),
                    conversation_id: sid.clone(),
                    questions: vec![sessions::AgentQuestionItem {
                        question: format!("问题 {req_id}"),
                        options: vec!["是".into()],
                        is_multi_select: false,
                    }],
                },
                reply_tx: rtx,
            })
            .unwrap();
        }
        app.poll_incoming_agent_questions();
        assert_eq!(app.pending_question_count_for_session(&sid), 2);
        app.cancel_pending_question_for_session(&sid);
        assert_eq!(app.pending_question_count_for_session(&sid), 0);
        assert!(matches!(app.modal, app::ModalState::None));
        assert!(c_rx1.try_recv().expect("req-3 cancelled").cancelled);
        assert!(c_rx2.try_recv().expect("req-4 cancelled").cancelled);
    }

    #[test]
    fn lint_no_unpadded_ambiguous_glyphs_in_brackets() {
        const AMBIG_GLYPHS: &[char] = &['□', '⧉', '⇄', '↗', '▼', '▶', '◀', '■', '●', '◆'];
        let src_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut rs_files = Vec::new();
        collect_rs_files_recursively(&src_root, &mut rs_files);
        assert!(!rs_files.is_empty());

        let mut violations = Vec::new();
        for file in &rs_files {
            let content = std::fs::read_to_string(file).unwrap();
            for (line_no, line) in prod_lines_before_mod_tests(&content) {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                for &g in AMBIG_GLYPHS {
                    let needle = format!("{g}]");
                    if line.contains(&needle) {
                        violations.push(format!(
                            "{}:{}: unpadded ambiguous glyph `{needle}` in `{}`",
                            file.display(),
                            line_no,
                            trimmed
                        ));
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "East Asian ambiguous glyphs in brackets must have trailing space:\n{}",
            violations.join("\n")
        );

        // Also scan rendered 160x42 main frame + `/btw` drawer frame for `[<glyph>]`
        let mut app = App::new();
        app.live_backend = false;
        app.btw_drawer = Some(app::BtwDrawerState {
            question: "测试".into(),
            model_label: "Gemini".into(),
            answer: Some("回答正文".into()),
            error: None,
            opened_at: std::time::Instant::now(),
            scroll: 0,
            max_scroll: 0,
        });
        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let buf = terminal.backend().buffer();
        for y in 0..buf.area.height {
            let line = row_line(buf, y, buf.area.width);
            for &g in AMBIG_GLYPHS {
                let bad = format!("[{g}]");
                assert!(
                    !line.contains(&bad),
                    "rendered row {y} contains unpadded `{bad}`: {line}"
                );
            }
        }
    }

    #[test]
    fn lint_ui_copy_invariants_across_views() {
        let mut app = App::new();
        app.live_backend = false;
        app.left_bottom_tab = app::LeftBottomTab::FxRates;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();

        for inverted in [false, true] {
            app.fx_inverted = inverted;
            terminal.draw(|f| ui::render(f, &mut app)).unwrap();
            let buf = terminal.backend().buffer();

            // 1. ExchangeRates panel body rows must contain zero CJK ideographs
            let fx_rect = app.hits.todo_panel_rect.expect("left bottom panel rect");
            for y in (fx_rect.y + 1)..fx_rect.bottom().saturating_sub(1) {
                let mut text = String::new();
                for x in (fx_rect.x + 1)..fx_rect.right().saturating_sub(1) {
                    text.push_str(buf[(x, y)].symbol());
                }
                assert!(
                    !text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                    "FX panel row {y} (inverted={inverted}) must not contain Chinese characters: `{text}`"
                );
            }

            // 2. Bottom status bar and composer status rows must not contain uppercase `"Token"`
            let bottom_row = row_line(buf, buf.area.height - 1, buf.area.width);
            assert!(
                !bottom_row.contains("Token"),
                "bottom status bar must not contain uppercase `Token`: `{bottom_row}`"
            );
            if let Some(comp) = app.hits.composer_rect {
                for y in comp.y..comp.bottom() {
                    let mut row_txt = String::new();
                    for x in comp.x..comp.right() {
                        row_txt.push_str(buf[(x, y)].symbol());
                    }
                    assert!(
                        !row_txt.contains("Token"),
                        "composer row {y} must not contain uppercase `Token`: `{row_txt}`"
                    );
                }
            }
        }
    }

    #[test]
    fn lint_agy_protocol_invariants() {
        let src_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut rs_files = Vec::new();
        collect_rs_files_recursively(&src_root, &mut rs_files);

        let mut all_prod = String::new();
        for file in &rs_files {
            let content = std::fs::read_to_string(file).unwrap();
            for (line_no, line) in prod_lines_before_mod_tests(&content) {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                assert!(
                    !line.contains("\"acp\"") && !line.contains("agy acp"),
                    "{}:{}: forbidden `agy acp` protocol usage detected: {}",
                    file.display(),
                    line_no,
                    trimmed
                );
                all_prod.push_str(line);
                all_prod.push('\n');
            }
        }

        let btw_start = all_prod
            .find("fn run_btw_side_question_with_options")
            .expect("run_btw_side_question_with_options must exist");
        let btw_slice = &all_prod[btw_start..(btw_start + 2200).min(all_prod.len())];
        assert!(
            btw_slice.contains("\"--dangerously-skip-permissions\""),
            "/btw command must pass --dangerously-skip-permissions"
        );
        assert!(
            btw_slice.contains("\"plan\""),
            "/btw command must pass --mode plan"
        );
        assert!(
            !btw_slice.contains("\"--disable-slash-commands\""),
            "/btw command must NOT pass --disable-slash-commands"
        );
    }

    #[test]
    fn lint_no_raw_non_atomic_fs_write_in_prod() {
        let src_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut rs_files = Vec::new();
        collect_rs_files_recursively(&src_root, &mut rs_files);

        let mut violations = Vec::new();
        for file in &rs_files {
            let content = std::fs::read_to_string(file).unwrap();
            let mut in_atomic_fn = false;
            let mut brace_depth: i32 = 0;
            for (line_no, line) in prod_lines_before_mod_tests(&content) {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                if trimmed.starts_with("pub fn atomic_write_bytes(") {
                    in_atomic_fn = true;
                    brace_depth = 0;
                }
                if in_atomic_fn {
                    brace_depth += line.chars().filter(|&c| c == '{').count() as i32;
                    brace_depth -= line.chars().filter(|&c| c == '}').count() as i32;
                    if brace_depth <= 0 && line.contains('}') {
                        in_atomic_fn = false;
                    }
                    continue;
                }
                if line.contains("fs::write(") {
                    violations.push(format!("{}:{}: {}", file.display(), line_no, trimmed));
                }
            }
        }
        assert!(
            violations.is_empty(),
            "production code must use atomic_write_bytes / save_json_atomic instead of raw fs::write:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    fn chat_viewport_virtualization_scrolls_past_u16_max_70k_lines_cleanly() {
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = vec![sessions::SessionItem {
            id: "sess-70k".into(),
            title: "Long Chat 70k".into(),
            workspace: "/tmp/ws-70k".into(),
            updated_at: "2026-12-06 12:00".into(),
            preview: String::new(),
        }];
        app.selected_session = 0;
        app.messages = vec![app::ChatMessage {
            role: app::MessageRole::Assistant,
            timestamp: "2026-12-06 12:00".into(),
            thinking: None,
            content: "placeholder".into(),
        }];
        app.auto_follow_chat = true;

        let backend = TestBackend::new(160, 42);
        let mut terminal = Terminal::new(backend).unwrap();
        // First draw captures exact inner width & ChatCacheKey
        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        let key = app.chat_cache.key.clone().expect("cache key populated");

        // Inject 70,000 pre-wrapped lines directly into the cache to test > u16::MAX virtualization
        let mut lines: Vec<ratatui::text::Line<'static>> = Vec::with_capacity(70_000);
        for i in 0..70_000usize {
            if i == 69_995 {
                lines.push(ratatui::text::Line::from("DEEP_LINE_70000_SENTINEL"));
            } else {
                lines.push(ratatui::text::Line::from("row"));
            }
        }
        app.chat_cache.lines = std::sync::Arc::from(lines);
        app.chat_cache.wrapped_height = 70_000;
        app.chat_cache.key = Some(key);

        terminal.draw(|f| ui::render(f, &mut app)).unwrap();
        assert!(
            app.chat_max_scroll > u16::MAX as usize,
            "expected chat_max_scroll > u16::MAX, got {}",
            app.chat_max_scroll
        );
        assert_eq!(app.chat_scroll, app.chat_max_scroll);

        let screen = {
            let b = terminal.backend().buffer();
            (0..b.area.height)
                .map(|y| row_line(b, y, b.area.width))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert!(
            screen.contains("DEEP_LINE_70000_SENTINEL"),
            "virtualized viewport must render lines beyond 65,535"
        );
    }
}
