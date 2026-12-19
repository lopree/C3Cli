mod avatars;
mod domain;
mod markdown;
mod runtime;
mod state;
mod text;
mod theme;
mod ui;

pub(crate) use state as app;

pub(crate) mod sessions {
    #[allow(unused_imports)]
    pub use crate::domain::*;
    #[allow(unused_imports)]
    pub use crate::runtime::*;
}

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::cursor::SetCursorStyle;
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyEventKind, MouseEventKind,
};
use ratatui::crossterm::execute;
use state::{App, handle_key, handle_mouse, handle_paste};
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
    TERMINATE_REQUESTED.store(false, Ordering::Relaxed);
    for sig in [1, 2, 15] {
        // SAFETY: `handle_termination_signal` only stores to an `AtomicBool`.
        unsafe {
            let _ = signal(sig, handle_termination_signal);
        }
    }
}

#[cfg(not(unix))]
fn install_termination_signal_handlers() {
    TERMINATE_REQUESTED.store(false, Ordering::Relaxed);
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--ask-hook-bridge") {
        return sessions::run_ask_hook_bridge_stdio();
    }
    let (
        mut window_borderless,
        mut smoke_test,
        mut no_respawn,
        mut inline_tty,
        mut force_alacritty,
    ) = (false, false, false, false, false);
    for arg in &args {
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "ratatui-anticli v0.1.6\n用法: ratatui-anticli [选项]\n\n选项:\n\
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
    let has_gui =
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
    let is_tty = io::stdin().is_terminal() && io::stdout().is_terminal();
    if !no_respawn && !inline_tty && !in_rounded_host && has_gui {
        if !force_alacritty && spawn_in_rounded_shell(&args)? {
            return Ok(());
        }
        if (!is_tty || force_alacritty) && spawn_in_terminal(&args, window_borderless)? {
            return Ok(());
        }
    }
    if !is_tty {
        eprintln!(
            "错误：当前未检测到交互式终端 (TTY)，且无法自动打开终端窗口。请在终端中运行此程序。"
        );
        std::process::exit(1);
    }

    #[cfg(not(test))]
    let mut app = App::new();
    #[cfg(test)]
    let mut app = App::new_hermetic();
    app.request_live_quota_refresh();
    run_tui(&mut app)
}

fn spawn_detached(cmd: &mut Command) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

fn spawn_in_rounded_shell(original_args: &[String]) -> io::Result<bool> {
    let exe = std::env::current_exe()?;
    let dims = sessions::WINDOW_SIZE_STORE.load().unwrap_or_default();
    let script_path = std::env::var_os("HOME")
        .map(|h| std::path::PathBuf::from(h).join(".gemini/antigravity-cli/ratatui_macos_shell.py"))
        .unwrap_or_else(|| std::env::temp_dir().join("ratatui_anticli_macos_shell.py"));
    if let Some(p) = script_path.parent() {
        std::fs::create_dir_all(p)?;
    }
    if std::fs::read_to_string(&script_path).ok().as_deref() != Some(MACOS_SHELL_PY) {
        sessions::atomic_write_bytes(&script_path, MACOS_SHELL_PY.as_bytes())?;
    }
    Ok(spawn_detached(
        Command::new("python3")
            .env("GTK_MODULES", "")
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
            .args(original_args),
    ))
}

fn spawn_in_terminal(original_args: &[String], window_borderless: bool) -> io::Result<bool> {
    let exe = std::env::current_exe()?;
    let mut child_args = vec![exe.to_string_lossy().into_owned(), "--no-respawn".into()];
    child_args.extend_from_slice(original_args);

    let dims = sessions::WINDOW_SIZE_STORE.load().unwrap_or_default();
    let cfg = sessions::UI_SETTINGS_STORE.load();
    let theme = cfg.theme_preset.theme();
    let ff = &cfg.font_family;
    let mut opts = vec![
        format!(
            "window.decorations=\"{}\"",
            if window_borderless { "None" } else { "Full" }
        ),
        format!(
            "window.decorations_theme_variant=\"{}\"",
            if theme.is_light { "Light" } else { "Dark" }
        ),
        format!("window.dimensions.columns={}", dims.columns),
        format!("window.dimensions.lines={}", dims.lines),
        format!("colors.primary.background=\"{}\"", theme.bg_hex()),
        format!("colors.primary.foreground=\"{}\"", theme.fg_hex()),
        "cursor.style={shape=\"Underline\",blinking=\"Off\"}".into(),
        "cursor.thickness=0.22".into(),
    ];
    if !crate::theme::is_system_font_family(ff) {
        opts.extend([
            format!("font.normal={{family=\"{ff}\"}}"),
            format!("font.bold={{family=\"{ff}\"}}"),
            format!("font.italic={{family=\"{ff}\"}}"),
            format!("font.bold_italic={{family=\"{ff}\"}}"),
        ]);
    }
    opts.push(format!("font.size={}.0", cfg.font_size));
    let mut alac = Command::new("alacritty");
    alac.args([
        "--class",
        "RatatuiAntiCli,RatatuiAntiCli",
        "-T",
        "AntiGravity",
    ]);
    opts.iter().for_each(|o| {
        alac.args(["-o", o]);
    });
    if spawn_detached(alac.arg("-e").args(&child_args)) {
        return Ok(true);
    }

    let geom = format!("{}x{}", dims.columns, dims.lines);
    let gnome_geom = format!("--geometry={geom}");
    #[rustfmt::skip]
    let fallbacks: [(&str, &[&str]); 5] = [
        ("konsole", &["--hide-menubar", "--hide-tabbar", "-e"]), ("kitty", &["-e"]),
        ("wezterm", &["start", "--"]), ("gnome-terminal", &[gnome_geom.as_str(), "--"]),
        ("xterm", &["-geometry", geom.as_str(), "-e"]),
    ];
    Ok(fallbacks
        .into_iter()
        .any(|(term, pfx)| spawn_detached(Command::new(term).args(pfx).args(&child_args))))
}

fn run_smoke_test() -> io::Result<()> {
    let Ok(mut terminal) = Terminal::new(TestBackend::new(160, 42));
    let mut app = App::new_hermetic();
    let Ok(_) = terminal.draw(|frame| ui::render(frame, &mut app));
    let a = terminal.backend().buffer().area;
    println!(
        "Smoke test OK: rendered {}x{} frame in [Claude Code CLI] theme with {} sessions ({} tree rows), model [{}].",
        a.width,
        a.height,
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
    if let Some(saved) = sessions::WINDOW_SIZE_STORE.load() {
        app.window_dims = saved;
        if !in_rounded_host
            && cur_size.is_some_and(|s| (s.width, s.height) != (saved.columns, saved.lines))
        {
            sessions::enqueue_host_window_resize(saved);
        }
    } else if let Some(s) = cur_size {
        app.window_dims = sessions::WindowDimensions::clamped(s.width, s.height);
    }

    app.persist_active_session();
    let _ = sessions::UI_SETTINGS_STORE.save(&app.ui_settings);
    let _ask_bridge_server =
        sessions::AskQuestionBridgeServer::start_default()
            .ok()
            .map(|(srv, rx)| {
                app.attach_ask_question_rx(rx);
                let _ = sessions::ensure_ask_question_hook_registered();
                srv
            });
    install_termination_signal_handlers();

    let loop_result: io::Result<()> = (|| {
        let (mut dirty, mut last_blink, mut last_anim_draw) =
            (true, app.cursor_blink_visible(), std::time::Instant::now());
        while !app.should_quit {
            if TERMINATE_REQUESTED.load(Ordering::Relaxed) {
                app.should_quit = true;
                break;
            }
            dirty |= app.on_tick();
            let anim_running = app.has_any_running_animation();
            dirty |= anim_running && last_anim_draw.elapsed() >= Duration::from_millis(80);
            let cur_blink = app.cursor_blink_visible();
            if app.has_blinking_cursor() && cur_blink != last_blink {
                (last_blink, dirty) = (cur_blink, true);
            }
            if dirty {
                terminal.draw(|frame| ui::render(frame, app))?;
                (dirty, last_anim_draw, last_blink) =
                    (false, std::time::Instant::now(), app.cursor_blink_visible());
            }
            if app.take_bg_wakeup() {
                dirty = true;
                continue;
            }
            let timeout = Duration::from_millis(if anim_running {
                80
            } else if app.has_blinking_cursor() {
                120
            } else {
                250
            });
            match event::poll(timeout) {
                Ok(false) => continue,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
                Ok(true) => {}
            }
            loop {
                if TERMINATE_REQUESTED.load(Ordering::Relaxed) {
                    app.should_quit = true;
                    break;
                }
                let ev = match event::read() {
                    Ok(ev) => ev,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                    Err(e) => return Err(e),
                };
                match ev {
                    Event::Key(k) if k.kind == KeyEventKind::Press => {
                        handle_key(app, k);
                        dirty = true;
                    }
                    Event::Mouse(m) if !matches!(m.kind, MouseEventKind::Moved) => {
                        handle_mouse(app, m);
                        dirty = true;
                    }
                    Event::Paste(p) => {
                        handle_paste(app, &p);
                        dirty = true;
                    }
                    Event::Resize(c, r) => {
                        app.on_terminal_resized(c, r);
                        dirty = true;
                    }
                    Event::FocusGained | Event::FocusLost => dirty = true,
                    _ => {}
                }
                if app.should_quit {
                    break;
                }
                match event::poll(Duration::ZERO) {
                    Ok(true) => continue,
                    Ok(false) => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    })();

    app.cancel_all_active_turns();
    if let Ok(s) = terminal.size() {
        app.on_terminal_resized(s.width, s.height);
    }
    let _ = sessions::WINDOW_SIZE_STORE.save(&app.window_dims);
    app.persist_active_session();
    if TERMINATE_REQUESTED.load(Ordering::Relaxed) {
        Ok(())
    } else {
        loop_result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{
        ChatMessage, ConfirmKind, HitLayer, InputBuffer, LeftBottomTab, MessageRole, ModalState,
        PanelZone, PopupMenuKind, PopupMenuState, PromptKind, PromptModalState, RightSidebarTab,
        SettingsTab, SidebarSessionFilter, SidebarTreeRow, SkillsFilterTab, TopConfigItem,
        UiHitAction,
    };
    use crate::sessions::{SessionItem, group_sessions_by_workspace};
    use ratatui::crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use ratatui::layout::Rect;
    use std::ops::{Deref, DerefMut};

    fn test_term(w: u16, h: u16) -> Terminal<TestBackend> {
        Terminal::new(TestBackend::new(w, h)).expect("test terminal")
    }

    fn draw_ui(term: &mut Terminal<TestBackend>, app: &mut App) {
        term.draw(|f| ui::render(f, app)).expect("draw ui");
    }

    fn sess_item(id: &str, title: &str, preview: &str, ws: &str, updated: &str) -> SessionItem {
        SessionItem {
            id: id.into(),
            title: title.into(),
            preview: preview.into(),
            workspace: ws.into(),
            updated_at: updated.into(),
        }
    }

    fn test_msg(role: MessageRole, ts: &str, thinking: Option<&str>, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            timestamp: ts.into(),
            thinking: thinking.map(Into::into),
            content: content.into(),
        }
    }

    fn hit_rect(app: &App, action: UiHitAction) -> Rect {
        app.hits
            .rect_for(action)
            .unwrap_or_else(|| panic!("missing hit rect {action:?}"))
    }

    fn hit_panel(app: &App, zone: PanelZone) -> Rect {
        app.hits
            .panel(zone)
            .unwrap_or_else(|| panic!("missing panel {zone:?}"))
    }

    fn mouse_ev(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn lclick(app: &mut App, col: u16, row: u16) {
        handle_mouse(
            app,
            mouse_ev(MouseEventKind::Down(MouseButton::Left), col, row),
        );
    }

    fn rclick(app: &mut App, col: u16, row: u16) {
        handle_mouse(
            app,
            mouse_ev(MouseEventKind::Down(MouseButton::Right), col, row),
        );
    }

    fn mdrag(app: &mut App, col: u16, row: u16) {
        handle_mouse(
            app,
            mouse_ev(MouseEventKind::Drag(MouseButton::Left), col, row),
        );
    }

    fn mup(app: &mut App, col: u16, row: u16) {
        handle_mouse(
            app,
            mouse_ev(MouseEventKind::Up(MouseButton::Left), col, row),
        );
    }

    fn mscroll(app: &mut App, up: bool, col: u16, row: u16) {
        let k = if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        };
        handle_mouse(app, mouse_ev(k, col, row));
    }

    fn press_key(app: &mut App, code: KeyCode) {
        handle_key(app, KeyEvent::from(code));
    }

    fn press_mod(app: &mut App, code: KeyCode, mods: KeyModifiers) {
        handle_key(app, KeyEvent::new(code, mods));
    }

    fn press_ctrl(app: &mut App, ch: char) {
        press_mod(app, KeyCode::Char(ch), KeyModifiers::CONTROL);
    }

    fn type_chars(app: &mut App, text: &str) {
        for ch in text.chars() {
            press_key(app, KeyCode::Char(ch));
        }
    }

    fn row_slice(buf: &ratatui::buffer::Buffer, x0: u16, x1: u16, y: u16) -> String {
        let mut s = String::new();
        let mut skip = false;
        for x in x0..x1.min(buf.area.width) {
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

    fn row_line(buf: &ratatui::buffer::Buffer, y: u16, x_end: u16) -> String {
        row_slice(buf, 0, x_end, y)
    }

    fn rect_str(buf: &ratatui::buffer::Buffer, r: Rect) -> String {
        (r.y..r.bottom())
            .map(|y| row_slice(buf, r.x, r.right(), y))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn screen_str(buf: &ratatui::buffer::Buffer) -> String {
        rect_str(buf, buf.area)
    }

    /// Compact hermetic UI test rig wrapping a `TestBackend` terminal and `App`.
    struct UiTestRig {
        app: App,
        terminal: Terminal<TestBackend>,
    }

    impl Deref for UiTestRig {
        type Target = App;
        fn deref(&self) -> &App {
            &self.app
        }
    }

    impl DerefMut for UiTestRig {
        fn deref_mut(&mut self) -> &mut App {
            &mut self.app
        }
    }

    #[allow(dead_code)]
    impl UiTestRig {
        fn new() -> Self {
            Self::sized(160, 42)
        }

        fn sized(w: u16, h: u16) -> Self {
            Self {
                app: App::new_hermetic(),
                terminal: test_term(w, h),
            }
        }

        fn with_session_items(mut self, sessions: Vec<SessionItem>) -> Self {
            self.app.sessions = group_sessions_by_workspace(sessions);
            self.app.selected_session = 0;
            self.app.rebuild_sidebar_tree();
            self.app.sync_active_session();
            self
        }

        fn with_raw_sessions(mut self, sessions: Vec<SessionItem>) -> Self {
            self.app.archived_ids.clear();
            self.app.archive_folders.clear();
            self.app.archived_session_folders.clear();
            self.app.collapsed_workspaces.clear();
            self.app.private_workspaces.clear();
            self.app.private_session_ids.clear();
            self.app.resident_pool_session_ids.clear();
            self.app.sessions = sessions;
            self.app.selected_session = 0;
            self.app.rebuild_sidebar_tree();
            self.app.sync_active_session();
            self
        }

        fn with_sessions(self, specs: &[(&str, &str, &str)]) -> Self {
            let items = specs
                .iter()
                .map(|(id, title, ws)| sess_item(id, title, "", ws, "2026-12-01 12:00:00"))
                .collect();
            self.with_session_items(items)
        }

        fn resize(&mut self, w: u16, h: u16) {
            self.terminal = test_term(w, h);
        }

        fn draw(&mut self) {
            draw_ui(&mut self.terminal, &mut self.app);
        }

        fn buf(&self) -> &ratatui::buffer::Buffer {
            self.terminal.backend().buffer()
        }

        fn row_text(&self, y: u16) -> String {
            row_slice(self.buf(), 0, self.buf().area.width, y)
        }

        fn row(&self, y: u16) -> String {
            self.row_text(y)
        }

        fn row_slice(&self, x0: u16, x1: u16, y: u16) -> String {
            row_slice(self.buf(), x0, x1, y)
        }

        fn rect_text(&self, r: Rect) -> String {
            rect_str(self.buf(), r)
        }

        fn screen_text(&self) -> String {
            screen_str(self.buf())
        }

        fn assert_contains(&self, needle: &str) {
            let txt = self.screen_text();
            assert!(txt.contains(needle), "missing {needle:?} in screen");
        }

        fn assert_not_contains(&self, needle: &str) {
            let txt = self.screen_text();
            assert!(!txt.contains(needle), "unexpected {needle:?} in screen");
        }

        fn panel_text(&self, zone: PanelZone) -> String {
            self.rect_text(self.panel(zone))
        }

        fn panel_body_text(&self, zone: PanelZone) -> String {
            let r = self.panel(zone);
            (r.y + 1..r.bottom().saturating_sub(1))
                .map(|y| self.row_slice(r.x, r.right(), y))
                .collect::<Vec<_>>()
                .join("\n")
        }

        fn submit_cmd(&mut self, cmd: &str) {
            self.app.input = InputBuffer::from_text(cmd);
            self.app.submit_input();
        }

        fn mod_key(&mut self, code: KeyCode, mods: KeyModifiers) {
            press_mod(&mut self.app, code, mods);
        }

        fn sidebar_leaf_y(&self, target_idx: usize) -> u16 {
            let sb = self.panel(PanelZone::SidebarInner);
            let pos = self
                .app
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
                .expect("sidebar leaf row");
            sb.y + (pos - self.app.sidebar_scroll_offset) as u16
        }

        fn archive_leaf_y(&self, target_idx: usize) -> u16 {
            let arch = self.panel(PanelZone::SidebarArchiveList);
            let pos = self
                .app
                .archive_tree_rows
                .iter()
                .position(|r| matches!(r, app::ArchiveTreeRow::SessionLeaf { session_idx, .. } if *session_idx == target_idx))
                .expect("archive leaf row");
            arch.y + pos as u16
        }

        fn archive_folder_y(&self, target_name: &str) -> u16 {
            let arch = self.panel(PanelZone::SidebarArchiveList);
            let pos = self
                .app
                .archive_tree_rows
                .iter()
                .position(|r| matches!(r, app::ArchiveTreeRow::FolderHeader { folder_name, .. } if folder_name == target_name))
                .expect("archive folder row");
            arch.y + pos as u16
        }

        fn click_popup_row(&mut self, idx: usize) {
            self.draw();
            let m = self.panel(PanelZone::ContextMenuItemsInner);
            self.click_at(m.x + 2, m.y + idx as u16);
        }

        fn click_session_menu(&mut self, action: app::SessionMenuAction) {
            let idx = match &self.app.modal {
                ModalState::PopupMenu(PopupMenuState {
                    kind: PopupMenuKind::Session { items, .. },
                    ..
                }) => items
                    .iter()
                    .position(|it| *it == action)
                    .expect("session menu action"),
                other => panic!("expected SessionContextMenu, got {other:?}"),
            };
            self.click_popup_row(idx);
        }

        fn click_workspace_menu(&mut self, action: app::WorkspaceMenuAction) {
            let idx = match &self.app.modal {
                ModalState::PopupMenu(PopupMenuState {
                    kind: PopupMenuKind::Workspace { items, .. },
                    ..
                }) => items
                    .iter()
                    .position(|it| *it == action)
                    .expect("workspace menu action"),
                other => panic!("expected WorkspaceContextMenu, got {other:?}"),
            };
            self.click_popup_row(idx);
        }

        fn click_move_archive_menu(&mut self, target: app::ArchiveMoveTarget) {
            let idx = match &self.app.modal {
                ModalState::PopupMenu(PopupMenuState {
                    kind: PopupMenuKind::MoveArchiveSession { items, .. },
                    ..
                }) => items
                    .iter()
                    .position(|it| *it == target)
                    .expect("archive move target"),
                other => panic!("expected MoveArchiveSessionMenu, got {other:?}"),
            };
            self.click_popup_row(idx);
        }

        fn click_archive_folder_menu(&mut self, action: app::ArchiveFolderMenuAction) {
            let idx = match &self.app.modal {
                ModalState::PopupMenu(PopupMenuState {
                    kind: PopupMenuKind::ArchiveFolder { items, .. },
                    ..
                }) => items
                    .iter()
                    .position(|it| *it == action)
                    .expect("archive folder action"),
                other => panic!("expected ArchiveFolderContextMenu, got {other:?}"),
            };
            self.click_popup_row(idx);
        }

        fn rect_for(&self, action: UiHitAction) -> Rect {
            hit_rect(&self.app, action)
        }

        fn panel(&self, zone: PanelZone) -> Rect {
            hit_panel(&self.app, zone)
        }

        fn click_at(&mut self, col: u16, row: u16) {
            lclick(&mut self.app, col, row);
        }

        fn click(&mut self, col: u16, row: u16) {
            self.click_at(col, row);
        }

        fn right_click_at(&mut self, col: u16, row: u16) {
            rclick(&mut self.app, col, row);
        }

        fn drag_at(&mut self, col: u16, row: u16) {
            mdrag(&mut self.app, col, row);
        }

        fn up_at(&mut self, col: u16, row: u16) {
            mup(&mut self.app, col, row);
        }

        fn scroll_at(&mut self, up: bool, col: u16, row: u16) {
            mscroll(&mut self.app, up, col, row);
        }

        fn click_rect(&mut self, rect: Rect) {
            self.click_at(rect.x + rect.width / 2, rect.y + rect.height / 2);
        }

        fn right_click_rect(&mut self, rect: Rect) {
            self.right_click_at(rect.x + rect.width / 2, rect.y + rect.height / 2);
        }

        fn click_action(&mut self, action: UiHitAction) {
            let r = self.rect_for(action);
            self.click_at(r.x + (r.width / 2).min(1), r.y + r.height / 2);
        }

        fn press_key(&mut self, code: KeyCode) {
            press_key(&mut self.app, code);
        }

        fn key(&mut self, code: KeyCode) {
            self.press_key(code);
        }

        fn ctrl(&mut self, ch: char) {
            press_ctrl(&mut self.app, ch);
        }

        fn type_text(&mut self, text: &str) {
            type_chars(&mut self.app, text);
        }

        fn type_str(&mut self, text: &str) {
            self.type_text(text);
        }
    }

    fn enqueue_question(
        tx: &std::sync::mpsc::Sender<sessions::IncomingAgentQuestion>,
        req_id: &str,
        sid: &str,
        qs: &[(&str, &[&str], bool)],
    ) -> std::sync::mpsc::Receiver<sessions::AskBridgeResponse> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        tx.send(sessions::IncomingAgentQuestion {
            request: sessions::AskBridgeRequest {
                request_id: req_id.into(),
                session_id: sid.into(),
                conversation_id: sid.into(),
                questions: qs
                    .iter()
                    .map(|(q, opts, multi)| sessions::AgentQuestionItem {
                        question: (*q).into(),
                        options: opts.iter().map(|s| (*s).into()).collect(),
                        is_multi_select: *multi,
                    })
                    .collect(),
            },
            reply_tx,
        })
        .unwrap();
        reply_rx
    }

    fn tok_bucket(
        input_tokens: u64,
        cache_read_tokens: u64,
        output_tokens: u64,
        step_count: u64,
    ) -> sessions::TokenBucketTotals {
        sessions::TokenBucketTotals {
            input_tokens,
            cache_read_tokens,
            output_tokens,
            step_count,
            ..Default::default()
        }
    }

    #[test]
    fn mouse_click_on_sidebar_session_switches_center_chat_and_details() {
        let mut rig = UiTestRig::new().with_session_items(vec![
            sess_item(
                "sess-a",
                "第一个会话",
                "第一个会话的内容预览",
                "/mnt/mydata/Antigravity",
                "2026-11-13 19:00:00",
            ),
            sess_item(
                "sess-b",
                "第二个被点击的会话",
                "第二个会话的专属内容",
                "/workspace/图形引擎",
                "2026-11-13 20:00:00",
            ),
        ]);
        rig.draw();
        let sb = rig.panel(PanelZone::SidebarInner);
        rig.click(sb.x + 2, sb.y + 3);

        assert_eq!(rig.selected_session, 1);
        assert_eq!(rig.active_session_title(), "第二个被点击的会话");
        assert_eq!(rig.workspace_path, "/workspace/图形引擎");
        assert!(
            rig.messages
                .iter()
                .any(|m| m.content.contains("第二个会话的专属内容"))
        );
        rig.draw();
    }

    #[test]
    fn right_click_workspace_header_opens_menu_and_creates_new_session() {
        let mut rig = UiTestRig::new().with_sessions(&[
            ("sess-a", "已有会话A", "/mnt/mydata/Antigravity"),
            ("sess-b", "已有会话B", "/workspace/图形引擎"),
        ]);
        rig.draw();

        let sb = rig.panel(PanelZone::SidebarInner);
        rig.right_click_at(sb.x + 4, sb.y + 2);
        assert!(matches!(
            rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Workspace { .. },
                ..
            })
        ));
        rig.click_popup_row(0);

        assert!(matches!(rig.modal, ModalState::None));
        assert_eq!(rig.sessions.len(), 3);
        assert_eq!(rig.active_session_title(), "新会话");
        assert_eq!(rig.workspace_path, "/workspace/图形引擎");
    }

    #[test]
    fn model_picker_one_click_tier_pill_selects_model_and_tier() {
        let mut rig = UiTestRig::new();

        rig.apply_model("Gemini Carbon (Medium)".into());
        rig.open_model_picker();

        rig.draw();

        // Find the pill for family "Gemini Neon" (f_idx = 0) and tier "XHigh" (t_idx = 3)
        rig.click_action(UiHitAction::ModelTierPill(0, 3));

        assert!(matches!(rig.modal, ModalState::None));
        assert_eq!(rig.model_name, "Gemini Neon (XHigh)");

        rig.apply_model("Gemini 4 Carbon (High)".into());
        assert_eq!(rig.model_name, "Gemini Carbon (High)");

        // Selecting Orchestrator exposes Planner & Executor effort tiers (Low/Medium/High/XHigh)
        rig.apply_model("Orchestrator (Neon)".into());
        rig.open_model_picker();
        rig.draw();

        let xhigh_rect = rig
            .hits
            .orch_tier_rect(true, |m| m == "Gemini Neon (XHigh)")
            .expect("expected XHigh planner tier pill");
        rig.click_at(xhigh_rect.x + 1, xhigh_rect.y);
        assert_eq!(rig.orchestrator_config.planner, "Gemini Neon (XHigh)");
        assert_eq!(rig.model_name, "Orchestrator (Neon)");
        assert!(matches!(rig.modal, ModalState::Settings { .. }));

        let exec_med_rect = rig
            .hits
            .orch_tier_rect(false, |m| m.ends_with("(Medium)"))
            .expect("expected Medium executor tier pill");
        rig.click_at(exec_med_rect.x + 1, exec_med_rect.y);
        assert!(rig.orchestrator_config.executor.ends_with("(Medium)"));

        // `/effort medium` in Orchestrator updates planner effort cleanly
        rig.close_modal();
        rig.input = crate::app::InputBuffer::from_text("/effort medium");
        rig.submit_input();
        assert_eq!(rig.orchestrator_config.planner, "Gemini Neon (Medium)");

        // Stepping Planner cycles strictly through Neon -> Carbon -> Opus 5.5 (and syncs Orchestrator variant)
        rig.open_model_picker();
        let cat = crate::sessions::build_model_catalog(&rig.model_name, &rig.default_model);
        rig.step_orchestrator_role_family(true, 1, &cat);
        assert!(rig.orchestrator_config.planner.starts_with("Gemini Carbon"));
        assert_eq!(rig.model_name, "Orchestrator (Carbon)");
        rig.step_orchestrator_role_family(true, 1, &cat);
        assert!(
            rig.orchestrator_config
                .planner
                .starts_with("Claude Opus 5.5")
        );
        assert_eq!(rig.model_name, "Orchestrator (Opus 5.5)");
        rig.step_orchestrator_role_family(true, 1, &cat);
        assert!(rig.orchestrator_config.planner.starts_with("Gemini Neon"));
        assert_eq!(rig.model_name, "Orchestrator (Neon)");

        rig.set_orchestrator_executor_model("Gemini Hydrogen (High)".into());
        for expect in [
            "Gemini Neon",
            "Claude Sonnet 5.5",
            "Gemini Helium",
            "Gemini Hydrogen",
        ] {
            rig.step_orchestrator_role_family(false, 1, &cat);
            assert!(
                rig.orchestrator_config.executor.starts_with(expect),
                "{} !~ {expect}",
                rig.orchestrator_config.executor
            );
        }
    }

    #[test]
    fn right_click_session_opens_rename_delete_menu_and_chat_drag_selects_text() {
        let mut rig = UiTestRig::new().with_session_items(vec![sess_item(
            "sess-1",
            "右键测试会话",
            "可复制的中间会话内容测试",
            "/mnt/mydata/Antigravity",
            "2026-11-13 20:30:00",
        )]);
        rig.draw();

        let sb = rig.panel(PanelZone::SidebarInner);
        rig.right_click_at(sb.x + 5, sb.y + 1);
        assert!(matches!(
            rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Session { .. },
                ..
            })
        ));
        rig.click_popup_row(0);
        assert!(matches!(
            rig.modal,
            ModalState::Prompt(PromptModalState {
                kind: PromptKind::RenameSession { .. },
                ..
            })
        ));
        rig.close_modal();

        rig.draw();
        let chat_rect = rig.panel(PanelZone::ChatInner);
        let target_row = rig
            .iter_rendered_chat_lines()
            .position(|l| l.to_string().contains("可复制的中间会话内容测试"))
            .expect("preview line") as u16;
        rig.click_at(chat_rect.x + 2, chat_rect.y + target_row);
        rig.drag_at(chat_rect.x + 36, chat_rect.y + target_row);
        rig.up_at(chat_rect.x + 36, chat_rect.y + target_row);
        assert!(
            rig.extract_selected_chat_text()
                .unwrap()
                .contains("可复制的中间会话内容测试")
        );
        assert!(rig.active_copy_toast().is_some());
    }

    #[test]
    fn model_picker_blocks_underlying_ui_and_workspace_menu_opens_directory() {
        let existing_ws = env!("CARGO_MANIFEST_DIR");
        let mut rig = UiTestRig::new().with_sessions(&[
            ("sess-1", "会话一", existing_ws),
            ("sess-2", "会话二", existing_ws),
        ]);

        rig.open_model_picker();
        rig.draw();

        let sb = rig.panel(PanelZone::SidebarInner);
        rig.click_at(sb.x + 4, sb.y + 2);
        assert!(matches!(
            rig.modal,
            ModalState::Settings {
                tab: SettingsTab::Model,
                ..
            }
        ));
        assert_eq!(rig.selected_session, 0);

        rig.right_click_at(sb.x + 4, sb.y);
        assert!(matches!(
            rig.modal,
            ModalState::Settings {
                tab: SettingsTab::Model,
                ..
            }
        ));

        rig.click_action(UiHitAction::ModalCancel);
        assert!(matches!(rig.modal, ModalState::None));

        rig.draw();
        let sb = rig.panel(PanelZone::SidebarInner);
        rig.right_click_at(sb.x + 3, sb.y);
        assert!(matches!(
            rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Workspace { .. },
                ..
            })
        ));
        rig.click_workspace_menu(app::WorkspaceMenuAction::OpenDirectory);
        assert!(matches!(rig.modal, ModalState::None));
        assert!(
            rig.active_copy_toast()
                .is_some_and(|msg| msg.contains("已打开目录"))
        );
    }

    #[test]
    fn outline_click_jumps_chat_scroll_and_files_panel_renders() {
        use crate::sessions::{RightFileKind, parse_git_porcelain_output};
        use std::collections::HashSet;

        let mut rig = UiTestRig::new();

        let long_body = "第一段测试回复内容用于填充足够的垂直高度，确保对话窗口产生滚动条，大纲跳转可真实改变 chat_scroll。\n\n"
            .repeat(12);
        rig.messages = vec![
            test_msg(
                MessageRole::User,
                "2026-11-14 09:01:00",
                None,
                "第一轮提问：概览",
            ),
            test_msg(
                MessageRole::Assistant,
                "2026-11-14 09:01:10",
                None,
                &(long_body.clone()),
            ),
            test_msg(
                MessageRole::User,
                "2026-11-14 09:05:00",
                None,
                "第二轮提问：深入细节",
            ),
            test_msg(
                MessageRole::Assistant,
                "2026-11-14 09:05:20",
                None,
                &(long_body),
            ),
        ];
        rig.chat_cache.key = None;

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
        rig.right_files = parsed_files;

        rig.draw();

        assert_eq!(rig.chat_cache.outline.len(), 2);
        assert!(rig.chat_max_scroll > 5);
        assert_eq!(rig.chat_scroll, rig.chat_max_scroll);

        // Buffer shows both right-panel headers and badges
        let buf = rig.buf();
        let screen_txt = screen_str(buf);
        assert!(screen_txt.contains("对话大纲"));
        assert!(!screen_txt.contains("对话大纲("));
        assert!(screen_txt.contains("改动与产物(2)"));

        // Click row 0 in 对话大纲 -> jumps chat_scroll cleanly to turn 1 (offset 0)
        let outline_rect = rig.panel(PanelZone::OutlineInner);
        rig.click_at(outline_rect.x + 2, outline_rect.y);
        assert!(!rig.auto_follow_chat);
        assert_eq!(rig.chat_scroll, 0);

        // Switch right-sidebar tab to `改动与产物(2)` -> renders `[变更]` & `[新增]`
        rig.click_action(UiHitAction::RightSidebarTab(RightSidebarTab::Files));
        assert_eq!(rig.right_sidebar_tab, RightSidebarTab::Files);
        rig.draw();
        let files_buf = rig.buf();
        let files_panel = rig.panel(PanelZone::RightPanel);
        let files_txt = rect_str(files_buf, files_panel);
        assert!(files_txt.contains("[变更]") && files_txt.contains("[新增]"));
    }

    #[test]
    fn one_click_copy_code_block_and_full_reply_extracts_pure_text() {
        let mut rig = UiTestRig::new();

        let user_prompt = "请帮我写一个 Rust 示例";
        let raw_md = "## 示例代码\n\n```rust\nfn pure_demo() {\n    println!(\"ok\");\n}\n```";
        rig.messages = vec![
            test_msg(MessageRole::User, "2026-11-14 09:09:50", None, user_prompt),
            test_msg(MessageRole::Assistant, "2026-11-14 09:10:00", None, raw_md),
        ];
        rig.chat_cache.key = None;

        rig.draw();

        assert!(
            rig.hits.chat_copy_buttons.len() >= 3,
            "expected user [⧉ ], assistant [⧉ ], and [复制代码] buttons, got {:?}",
            rig.hits.chat_copy_buttons
        );

        let user_btn = rig
            .hits
            .chat_copy_buttons
            .iter()
            .find(|(_, _, lbl)| *lbl == "已复制提问内容")
            .map(|(r, _, _)| *r)
            .expect("user copy icon button");
        let full_btn = rig
            .hits
            .chat_copy_buttons
            .iter()
            .find(|(_, _, lbl)| *lbl == "已复制纯文本全文")
            .map(|(r, _, _)| *r)
            .expect("assistant copy icon button");
        let code_btn = rig
            .hits
            .chat_copy_buttons
            .iter()
            .find(|(_, _, lbl)| *lbl == "已复制纯代码")
            .map(|(r, _, _)| *r)
            .expect("code block copy button");

        rig.click_at(user_btn.x + 1, user_btn.y);
        assert_eq!(rig.last_copied_text.as_deref(), Some(user_prompt));

        rig.click_at(code_btn.x + 1, code_btn.y);
        assert_eq!(
            rig.last_copied_text.as_deref(),
            Some("fn pure_demo() {\n    println!(\"ok\");\n}")
        );

        rig.click_at(full_btn.x + 1, full_btn.y);
        assert_eq!(
            rig.last_copied_text.as_deref(),
            Some("示例代码\n\nfn pure_demo() {\n    println!(\"ok\");\n}")
        );
    }

    #[test]
    fn stop_button_and_ctrl_x_cancel_waiting_turn_and_restore_draft() {
        let mut rig = UiTestRig::new();
        rig.messages.clear();

        for ch in "请帮我核查并发逻辑".chars() {
            rig.input.insert_char(ch);
        }
        rig.submit_input();
        assert!(rig.is_waiting_response());
        assert!(rig.input.text.is_empty());

        rig.draw();
        rig.click_action(UiHitAction::StopActiveTurn);
        assert!(!rig.is_waiting_response());
        assert_eq!(rig.input.text, "请帮我核查并发逻辑");

        // Now test Ctrl+X shortcut
        rig.submit_input();
        assert!(rig.is_waiting_response());
        assert!(rig.input.text.is_empty());

        rig.ctrl('x');
        assert!(!rig.is_waiting_response());
        assert_eq!(rig.input.text, "请帮我核查并发逻辑");
    }

    #[test]
    fn at_file_picker_inserts_path_and_mode_pill_toggles_auto_plan() {
        use crate::sessions::ExecutionMode;

        let mut rig = UiTestRig::new();
        rig.sessions = group_sessions_by_workspace(vec![sess_item(
            "ws-repo",
            "当前仓库",
            "",
            env!("CARGO_MANIFEST_DIR"),
            "2026-11-14 09:00:00",
        )]);
        rig.selected_session = 0;
        rig.rebuild_sidebar_tree();
        rig.sync_active_session();

        // Typing `@` opens FilePicker, filtering `Cargo.toml` and pressing Enter inserts `@Cargo.toml `
        rig.press_key(KeyCode::Char('@'));
        assert!(matches!(rig.modal, ModalState::FilePicker { .. }));
        rig.type_text("Cargo.toml");
        rig.draw();
        assert!(rig.hits.panel(PanelZone::FilePickerArea).is_some());

        rig.press_key(KeyCode::Enter);
        assert!(matches!(rig.modal, ModalState::None));
        assert!(
            rig.input.text.contains("@Cargo.toml "),
            "expected @Cargo.toml reference, got {:?}",
            rig.input.text
        );

        // Execution mode toggle via pill click and Ctrl+P
        assert_eq!(rig.exec_mode, ExecutionMode::Auto);
        rig.draw();
        rig.click_action(UiHitAction::ToggleExecMode);
        assert_eq!(rig.exec_mode, ExecutionMode::Plan);

        rig.ctrl('p');
        assert_eq!(rig.exec_mode, ExecutionMode::Auto);
    }

    #[test]
    fn sidebar_search_pin_export_and_add_workspace_work() {
        let mut rig = UiTestRig::new();
        rig.pinned_ids.clear();
        rig.sessions = group_sessions_by_workspace(vec![
            sess_item(
                "s-first",
                "普通会话A",
                "常规预览",
                "/tmp",
                "2026-11-14 08:00:00",
            ),
            sess_item(
                "s-second",
                "量子力学推演",
                "核心笔记",
                "/tmp",
                "2026-11-14 07:50:00",
            ),
        ]);
        rig.selected_session = 0;
        rig.rebuild_sidebar_tree();
        rig.sync_active_session();

        // L3 Pin: pinning s-second moves it ahead of s-first inside `/tmp`
        assert!(rig.toggle_pin_session("s-second"));
        assert_eq!(rig.sessions[0].id, "s-second");

        // L1 Search: Ctrl+F -> "量子" filters to 1 header + 1 leaf
        rig.ctrl('f');
        assert!(rig.sidebar_search_active);
        rig.type_text("量子");
        assert_eq!(rig.sidebar_tree_rows.len(), 2);

        rig.draw();
        let pin_buf = rig.buf();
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

        rig.press_key(KeyCode::Esc);
        assert!(!rig.sidebar_search_active);
        assert_eq!(rig.pinned_tree_rows.len(), 1);
        assert_eq!(rig.sidebar_tree_rows.len(), 2);

        // Sidebar header exposes compact icons ([🔍] [+] [󰈲] [󰈶]) with static 3-bar fold glyph
        let toggle_btn = rig.rect_for(UiHitAction::ToggleAllWorkspaces);
        assert_eq!(toggle_btn.width, 3, "compact bracket style: {toggle_btn:?}");
        let hdr_line = rig.row_slice(0, 38, toggle_btn.y);
        assert!(
            hdr_line.contains("[🔍]")
                && hdr_line.contains("[+]")
                && hdr_line.contains("[\u{F0232}]")
                && hdr_line.contains("[\u{F0236}]"),
            "expected sidebar header icons: {hdr_line}"
        );
        rig.click_at(toggle_btn.x + 1, toggle_btn.y);
        assert!(rig.all_workspaces_collapsed());
        assert_eq!(rig.sidebar_tree_rows.len(), 1); // workspace header only
        rig.draw();
        let collapsed_hdr = rig.row_slice(0, 38, toggle_btn.y);
        assert!(
            collapsed_hdr.contains("[\u{F0236}]"),
            "fold icon must remain static after toggle: {collapsed_hdr}"
        );
        rig.click_at(toggle_btn.x + 1, toggle_btn.y);
        assert!(!rig.all_workspaces_collapsed());
        assert_eq!(rig.sidebar_tree_rows.len(), 2);

        // L3 Right-click context menu no longer exposes ExportMarkdown
        rig.open_session_context_menu(1, 10, 10);
        match &rig.modal {
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Session { items, .. },
                ..
            }) => {
                assert_eq!(items.len(), 6);
                assert!(
                    !items
                        .iter()
                        .any(|it| it.label().contains("Markdown") || it.label().contains("导出"))
                );
            }
            other => panic!("expected SessionContextMenu, got {other:?}"),
        }
        rig.close_modal();

        // L2 AddWorkspace modal using real CARGO_MANIFEST_DIR without persisting
        rig.draw();
        rig.click_action(UiHitAction::OpenAddWorkspace);
        assert!(matches!(
            rig.modal,
            ModalState::Prompt(PromptModalState {
                kind: PromptKind::AddWorkspace,
                ..
            })
        ));

        for ch in env!("CARGO_MANIFEST_DIR").chars() {
            rig.press_key(KeyCode::Char(ch));
        }
        rig.press_key(KeyCode::Enter);
        assert!(matches!(rig.modal, ModalState::None));
        assert_eq!(rig.workspace_path, env!("CARGO_MANIFEST_DIR"));
    }

    #[test]
    fn add_workspace_modal_inline_plus_fills_input_and_excludes_active_and_archived_dirs() {
        let base = std::env::temp_dir().join(format!(
            "ratatui_ws_browse_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let active_ws = base.join("active_ws");
        let archived_ws = base.join("archived_ws");
        let fresh_ws = base.join("fresh_ws");
        let _ = std::fs::create_dir_all(&active_ws);
        let _ = std::fs::create_dir_all(&archived_ws);
        let _ = std::fs::create_dir_all(&fresh_ws);

        let mut rig = UiTestRig::new().with_sessions(&[
            ("s-active", "活跃会话", &active_ws.to_string_lossy()),
            ("s-arch", "已归档会话", &archived_ws.to_string_lossy()),
        ]);
        rig.archived_ids.insert("s-arch".into());
        rig.rebuild_sidebar_tree();

        assert!(rig.is_known_workspace_dir(&active_ws));
        assert!(rig.is_known_workspace_dir(&archived_ws));
        assert!(!rig.is_known_workspace_dir(&fresh_ws));
        assert_eq!(
            rig.default_workspace_picker_start_dir(),
            std::fs::canonicalize(&base).unwrap_or_else(|_| base.clone())
        );

        rig.draw();
        rig.click_action(UiHitAction::OpenAddWorkspace);
        rig.draw();
        let plus_rect = rig.rect_for(UiHitAction::BrowseWorkspaceDir);
        let plus_txt = rig.row_slice(plus_rect.x, plus_rect.right(), plus_rect.y);
        assert_eq!(plus_txt, "[ + ]");

        rig.simulated_workspace_dir_dialog =
            Some(crate::sessions::NativeFileDialogOutcome::Selected(vec![
                archived_ws.clone(),
            ]));
        rig.click_action(UiHitAction::BrowseWorkspaceDir);
        match &rig.modal {
            ModalState::Prompt(p) => {
                assert!(matches!(p.kind, PromptKind::AddWorkspace));
                assert!(p.input.text.is_empty());
                assert!(p.error.as_deref().is_some_and(|e| e.contains("归档")));
            }
            other => panic!("expected AddWorkspace prompt with error, got {other:?}"),
        }

        rig.simulated_workspace_dir_dialog =
            Some(crate::sessions::NativeFileDialogOutcome::Selected(vec![
                fresh_ws.clone(),
            ]));
        rig.click_action(UiHitAction::BrowseWorkspaceDir);
        match &rig.modal {
            ModalState::Prompt(p) => {
                assert!(matches!(p.kind, PromptKind::AddWorkspace));
                assert_eq!(p.input.text, fresh_ws.to_string_lossy());
                assert!(p.error.is_none());
            }
            other => panic!("expected AddWorkspace prompt filled, got {other:?}"),
        }
        rig.draw();
        let after_plus = rig.rect_for(UiHitAction::BrowseWorkspaceDir);
        assert_eq!(
            rig.row_slice(after_plus.x, after_plus.right(), after_plus.y),
            "[ + ]"
        );

        rig.press_key(KeyCode::Enter);
        assert!(matches!(rig.modal, ModalState::None));
        assert_eq!(rig.workspace_path, fresh_ws.to_string_lossy());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn status_line_displays_orchestrator_quota_and_token_speed_without_token_word() {
        let mut rig = UiTestRig::new();
        rig.model_name = "Orchestrator (Carbon)".into();
        rig.quota = crate::sessions::parse_quota_from_json_str(
            r#"{"quota":{"gemini-5h":{"remaining_fraction":0.942,"reset_in_seconds":7200},"gemini-weekly":{"remaining_fraction":0.983,"reset_in_seconds":86400},"3p-5h":{"remaining_fraction":1.0,"reset_in_seconds":3600},"3p-weekly":{"remaining_fraction":1.0,"reset_in_seconds":172800}}}"#,
        );
        rig.token_speed_tps = Some(48.2);
        rig.draw();

        let status_row = rig.row_text(39);
        assert!(status_row.find('%').unwrap() < status_row.find("48 tok/s").unwrap());
        assert!(status_row.find("48 tok/s").unwrap() < status_row.find("5h余：94.2%(2h)").unwrap());
        assert!(status_row.contains('█') || status_row.contains('░'));
        assert!(
            status_row.contains("周余: 98.3%(1d)") && status_row.contains("Orchestrator (Carbon)")
        );
        assert!(!status_row.contains("Token"));

        rig.resize(187, 51);
        rig.draw();
        let wide_row = rig.row_text(48);
        assert!(wide_row.find('%').unwrap() < wide_row.find("48 tok/s").unwrap());
        assert!(wide_row.find("48 tok/s").unwrap() < wide_row.find("5h余：94.2%(2h)").unwrap());
        assert!(wide_row.contains("周余: 98.3%(1d)") && wide_row.contains("[模式: Auto]"));
    }

    #[test]
    fn compact_outline_hides_numbers_and_timestamps_and_renders_scrollbar_on_overflow() {
        let mut rig = UiTestRig::new();

        rig.messages = (1..=45)
            .flat_map(|i| {
                let prompt = if i == 1 {
                    "简短提问一".to_string()
                } else {
                    format!("用户第{i}轮主题内容超过面板宽度限制需要显示省略号截断")
                };
                [
                    test_msg(
                        MessageRole::User,
                        &(format!("2026-11-14 09:{:02}:00", i % 60)),
                        None,
                        &(prompt),
                    ),
                    test_msg(
                        MessageRole::Assistant,
                        &(format!("2026-11-14 09:{:02}:15", i % 60)),
                        None,
                        &(format!("助手回复第{i}轮")),
                    ),
                ]
            })
            .collect();
        rig.chat_cache.key = None;

        rig.draw();

        let outline_rect = rig.panel(PanelZone::OutlineInner);
        let sb_rect = rig.panel(PanelZone::OutlineScrollbar);
        assert_eq!(sb_rect.width, 1);
        assert_eq!(sb_rect.height, outline_rect.height);

        // 1. Default auto-follow keeps scrollbar at bottom, showing the most recent turn!
        assert!(
            rig.outline_scroll > 0,
            "expected outline_scroll at bottom when overflowing: {}",
            rig.outline_scroll
        );
        let latest_outline = rig.rect_text(outline_rect);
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
            .map(|y| rig.buf()[(sb_rect.x, y)].symbol())
            .collect();
        assert!(
            sb_glyphs.contains('┃') || sb_glyphs.contains('│'),
            "sb={sb_glyphs}"
        );

        // 2. Click top of scrollbar -> scrolls outline_scroll to 0 and reveals earliest turns cleanly
        rig.click_at(sb_rect.x, sb_rect.y);
        assert_eq!(rig.outline_scroll, 0);
        assert!(!rig.auto_follow_outline);

        rig.draw();
        let top_outline = rig.rect_text(outline_rect);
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

        let mut rig = UiTestRig::new();
        rig.switch_right_sidebar_tab(RightSidebarTab::Files);
        rig.right_files = vec![RightFileEntry {
            kind: RightFileKind::Artifact,
            label: "notes.md".into(),
            full_path: existing_artifact.clone(),
        }];

        rig.draw();
        let files_rect = rig.panel(PanelZone::FilesInner);

        // 1. Left-click opens the artifact file directly (unchanged behavior)
        rig.click_at(files_rect.x + 1, files_rect.y);
        assert!(matches!(rig.modal, ModalState::None));
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("已打开：notes.md"))
        );

        // 2. Right-click on the artifact row opens flat context menu with Rename + OpenDirectory
        rig.right_click_at(files_rect.x + 2, files_rect.y);
        assert!(matches!(
            rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::RightFile { .. },
                ..
            })
        ));

        rig.draw();
        let menu_items = rig.panel(PanelZone::ContextMenuItemsInner);
        assert_eq!(menu_items.height, 2);

        // 3. Click row 0 ("重命名产物") -> opens centered RenameArtifact modal pre-filled with "notes.md"
        rig.click_at(menu_items.x + 1, menu_items.y);
        assert!(matches!(
            rig.modal,
            ModalState::Prompt(PromptModalState {
                kind: PromptKind::RenameArtifact { .. },
                ..
            })
        ));

        // Clear existing text via Backspace and type new filename, then Enter to confirm
        for _ in 0.."notes.md".chars().count() {
            rig.press_key(KeyCode::Backspace);
        }
        rig.type_text("renamed_spec.md");
        rig.press_key(KeyCode::Enter);

        assert!(matches!(rig.modal, ModalState::None));
        assert_eq!(rig.right_files[0].label, "renamed_spec.md");
        assert_eq!(
            rig.right_files[0].full_path,
            tmp_dir.join("renamed_spec.md")
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn layout_placeholders_no_bottom_hints_help_mcp_modals_and_ctrl_arrow_resize() {
        use ratatui::style::Modifier;

        let mut rig = UiTestRig::new();
        rig.window_dims = sessions::WindowDimensions {
            columns: 160,
            lines: 42,
        };

        rig.draw();

        for expected in [
            "定时任务",
            "汇率",
            "对话大纲",
            "改动与产物(",
            "[ CLI ]",
            "[ \u{F05B0} ]",
            "[ \u{F05AF} ]",
            "[ \u{F05AD} ]",
            " \u{F013} ",
        ] {
            rig.assert_contains(expected);
        }
        for gone in [
            "对话大纲(",
            "[ \u{F013} ]",
            "[ MCP ]",
            "[ 设置 ]",
            "[ 最小化 ]",
            "[ 最大化 ]",
            "[ 关闭 ]",
            "点击轮次跳转",
            "左键打开 · 右键菜单",
            "左键选/折",
            "^O 切换模型",
        ] {
            rig.assert_not_contains(gone);
        }

        let min_hit = rig.rect_for(UiHitAction::WindowMinimize);
        let max_hit = rig.rect_for(UiHitAction::WindowToggleMaximize);
        let settings_hit = rig.rect_for(UiHitAction::OpenSettings);
        let buf = rig.buf();
        assert_eq!(buf[(min_hit.x + 1, min_hit.y)].bg, rig.theme.bg_panel);
        assert_eq!(buf[(max_hit.x + 1, max_hit.y)].bg, rig.theme.bg_panel);
        assert_eq!(
            buf[(settings_hit.x + 1, settings_hit.y)].bg,
            rig.theme.bg_base
        );
        assert_ne!(
            buf[(settings_hit.x + 1, settings_hit.y)].bg,
            rig.theme.bg_surface
        );

        // 3. Left-top `全局配置` (规则 / 技能 / About Me) sits strictly above `会话(`,
        //    while `定时任务` lives in the left-bottom tab bar alongside `TODO` and `汇率`.
        let config_y = (3..42u16)
            .find(|&y| row_slice(buf, 0, 38, y).contains("全局配置"))
            .expect("全局配置 row");
        let sessions_y = (3..42u16)
            .find(|&y| row_slice(buf, 0, 38, y).contains("会话("))
            .expect("会话 row");
        assert!(config_y < sessions_y);
        let top_config_text: String = (config_y..sessions_y)
            .map(|y| row_slice(buf, 0, 38, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            top_config_text.contains("规则")
                && top_config_text.contains("技能")
                && top_config_text.contains("MCP")
                && top_config_text.contains("About Me"),
            "top_config_text={top_config_text}"
        );
        let sched_tab = rig.rect_for(UiHitAction::LeftBottomTab(LeftBottomTab::Schedules));
        assert!(sched_tab.y > sessions_y);
        let bottom_tab_row = row_slice(buf, 0, 38, sched_tab.y);
        assert!(
            bottom_tab_row.contains("TODO")
                && bottom_tab_row.contains("汇率")
                && bottom_tab_row.contains("定时任务"),
            "bottom_tab_row={bottom_tab_row}"
        );

        // Clicking `About Me` in left-top config opens Markdown preview modal (without launching OS editor);
        // clicking `[ 编辑 ]` triggers editor launch toast, and after closing, `定时任务` tab works cleanly.
        let about_row = rig.rect_for(UiHitAction::TopConfig(TopConfigItem::AboutMe));
        let rp_rect = rig.panel(PanelZone::RightPanel);
        assert_eq!(rp_rect.y, 15);
        let stats_top_txt = row_slice(buf, 120, 160, 3);
        assert!(
            stats_top_txt.contains("热力") && stats_top_txt.contains("Token统计"),
            "expected Token统计 on y=3: {stats_top_txt}"
        );
        let right_row_txt = row_slice(buf, rp_rect.x, rp_rect.right(), rp_rect.y);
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
        assert!(
            rig.hits
                .rect_for(UiHitAction::LeftBottomTab(LeftBottomTab::FxRates))
                .is_some()
        );

        rig.click_at(about_row.x + 2, about_row.y);
        assert!(matches!(
            rig.modal,
            ModalState::GlobalConfigDoc {
                item: crate::app::TopConfigItem::AboutMe,
                ..
            }
        ));
        assert!(rig.active_copy_toast().is_none());
        rig.draw();
        rig.click_action(UiHitAction::ModalPrimary);
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("HUMAN.md"))
        );
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));

        rig.click_at(sched_tab.x + 2, sched_tab.y);
        assert_eq!(rig.left_bottom_tab, LeftBottomTab::Schedules);
        rig.switch_left_bottom_tab(LeftBottomTab::Todo);
        rig.draw();

        // 4. Re-check Settings modal (already verified right column layout above)

        // 5. Clicking `[ 设置 ]` opens centered frosted Settings modal and blocks underlying UI
        rig.click_action(UiHitAction::OpenSettings);
        assert!(matches!(rig.modal, ModalState::Settings { .. }));
        rig.switch_settings_tab(SettingsTab::Help);
        rig.draw();
        let help_buf = rig.buf();
        let modal_area = rig.panel(PanelZone::CenterModal);
        assert_eq!(modal_area.x, (160 - modal_area.width) / 2);
        assert_eq!(modal_area.y, (42 - modal_area.height) / 2);
        assert!(help_buf[(2, 5)].modifier.contains(Modifier::DIM));

        let help_txt = rect_str(help_buf, modal_area);
        assert!(
            help_txt.contains("Ctrl + ← / →"),
            "help missing resize shortcut: {help_txt}"
        );
        // Fixed modal height scrolls Help cleanly via PageDown to reveal conversation shortcuts
        rig.press_key(KeyCode::PageDown);
        rig.draw();
        let help_buf2 = rig.buf();
        let help_txt2 = rect_str(help_buf2, modal_area);
        assert!(
            help_txt2.contains("Shift+Enter"),
            "help missing newline shortcut: {help_txt2}"
        );

        // Underlying sidebar click is blocked while Settings modal is open
        let prev_sel = rig.selected_session;
        let sb = rig.panel(PanelZone::SidebarInner);
        rig.click_at(sb.x + 2, sb.y + 1);
        assert!(matches!(
            rig.modal,
            ModalState::Settings {
                tab: SettingsTab::Help,
                ..
            }
        ));
        assert_eq!(rig.selected_session, prev_sel);

        // Close via `[Esc 关闭]` (also verify footer close button has NO gray `bg_surface`)
        let close_btn = rig.rect_for(UiHitAction::ModalCancel);
        let close_bg = rig.buf()[(close_btn.x + 1, close_btn.y)].bg;
        assert_eq!(close_bg, rig.theme.bg_panel);
        assert_ne!(close_bg, rig.theme.bg_surface);
        rig.click_at(close_btn.x + 1, close_btn.y);
        assert!(matches!(rig.modal, ModalState::None));

        // 6. Clicking `MCP` inside left-top `全局配置` opens centered McpPlaceholder modal and Esc closes it
        rig.click_action(UiHitAction::TopConfig(TopConfigItem::Mcp));
        assert!(matches!(rig.modal, ModalState::McpPlaceholder));
        rig.draw();
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));

        // 7. Ctrl+Arrow adjusts window dimensions (+6/-6 cols, +3/-3 lines) cleanly without editing input
        press_mod(&mut rig, KeyCode::Right, KeyModifiers::CONTROL);
        assert_eq!(rig.window_dims.columns, 166);
        assert_eq!(rig.window_dims.lines, 42);

        press_mod(&mut rig, KeyCode::Down, KeyModifiers::CONTROL);
        assert_eq!(rig.window_dims.columns, 166);
        assert_eq!(rig.window_dims.lines, 45);

        press_mod(&mut rig, KeyCode::Left, KeyModifiers::CONTROL);
        press_mod(&mut rig, KeyCode::Up, KeyModifiers::CONTROL);
        assert_eq!(rig.window_dims.columns, 160);
        assert_eq!(rig.window_dims.lines, 42);
        assert!(rig.input.text.is_empty());
    }

    #[test]
    fn fixed_sidebars_window_move_quit_confirm_and_pixel_avatars_work() {
        let mut rig = UiTestRig::new();
        rig.messages = vec![
            test_msg(
                MessageRole::User,
                "2026-11-14 13:45:00",
                None,
                "测试像素头像发送消息",
            ),
            test_msg(
                MessageRole::Assistant,
                "2026-11-14 13:45:05",
                None,
                "## 回复\n像素机器人角色已就位",
            ),
        ];
        rig.chat_cache.key = None;

        rig.draw();
        let center_w_160 = rig.panel(PanelZone::ChatInner).width;
        assert_eq!(
            (
                rig.panel(PanelZone::SidebarInner).width + 2,
                rig.panel(PanelZone::RightPanel).width
            ),
            (38, 40)
        );

        let chat_txt = rig.rect_text(Rect::new(38, 3, 82, 30));
        assert!(chat_txt.contains('▀') || chat_txt.contains('▄') || chat_txt.contains('█'));
        assert!(!chat_txt.contains("YOU") && !chat_txt.contains("ANTIGRAVITY"));

        rig.resize(240, 42);
        rig.draw();
        assert_eq!(
            (
                rig.panel(PanelZone::SidebarInner).width + 2,
                rig.panel(PanelZone::RightPanel).width
            ),
            (38, 40)
        );
        assert_eq!(rig.panel(PanelZone::ChatInner).width, center_w_160 + 80);

        rig.resize(160, 42);
        rig.draw();
        let copy_rect = rig
            .hits
            .chat_copy_buttons
            .iter()
            .find(|(_, _, lbl)| *lbl == "已复制纯文本全文")
            .map(|(r, _, _)| *r)
            .expect("copy full reply button");
        rig.click_at(copy_rect.x + 1, copy_rect.y);
        assert_eq!(
            rig.last_copied_text.as_deref(),
            Some("回复\n\n像素机器人角色已就位")
        );

        let initial_dims = rig.window_dims;
        let mods_ca = KeyModifiers::CONTROL | KeyModifiers::ALT;
        rig.mod_key(KeyCode::Right, mods_ca);
        assert_eq!(rig.window_move_offset, (48, 0));
        rig.mod_key(KeyCode::Down, mods_ca);
        assert_eq!(rig.window_move_offset, (48, 36));
        rig.mod_key(KeyCode::Left, mods_ca);
        rig.mod_key(KeyCode::Up, mods_ca);
        assert_eq!(rig.window_move_offset, (0, 0));
        assert_eq!(rig.window_dims, initial_dims);
        assert!(rig.input.text.is_empty());

        let settings_btn = rig.rect_for(UiHitAction::OpenSettings);
        let quit_btn = rig.rect_for(UiHitAction::OpenQuitConfirm);
        assert!(quit_btn.y < settings_btn.y);
        assert_eq!(
            rig.buf()[(quit_btn.x + 1, quit_btn.y)].bg,
            rig.theme.bg_panel
        );
        assert_ne!(
            rig.buf()[(quit_btn.x + 1, quit_btn.y)].bg,
            rig.theme.bg_surface
        );

        rig.click_action(UiHitAction::OpenQuitConfirm);
        assert!(matches!(rig.modal, ModalState::Confirm(ConfirmKind::Quit)));
        rig.draw();
        rig.click_action(UiHitAction::ModalCancel);
        assert!(matches!(rig.modal, ModalState::None) && !rig.should_quit);

        rig.click_action(UiHitAction::OpenQuitConfirm);
        rig.press_key(KeyCode::Enter);
        assert!(rig.should_quit);
    }

    #[test]
    fn esc_opens_confirm_quit_and_settings_modal_unifies_font_theme_help_model() {
        let mut rig = UiTestRig::sized(160, 46);
        rig.select_theme_index(0);

        rig.draw();

        // 1. Pressing Esc on main view opens ConfirmQuit rather than quitting immediately
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::Confirm(ConfirmKind::Quit)));
        assert!(!rig.should_quit);

        // Esc inside ConfirmQuit cancels back to None without quitting
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));
        assert!(!rig.should_quit);

        // Esc -> 'y' exits cleanly
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::Confirm(ConfirmKind::Quit)));
        rig.press_key(KeyCode::Char('y'));
        assert!(rig.should_quit);
        rig.should_quit = false;
        rig.close_modal();

        // 2. Clicking bottom model button jumps directly to SettingsTab::Model
        rig.draw();
        rig.click_action(UiHitAction::OpenModelPicker);
        assert!(matches!(
            rig.modal,
            ModalState::Settings {
                tab: SettingsTab::Model,
                ..
            }
        ));
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));

        // 3. Clicking `[ 设置 ]` opens Settings, switching tabs & theme/font/tips updates in memory
        rig.draw();
        rig.click_action(UiHitAction::OpenSettings);
        assert!(matches!(rig.modal, ModalState::Settings { .. }));
        rig.draw();

        // Switch via keyboard `'2'` to Theme tab and step theme down -> updates palette & bg_hex
        let prev_bg = rig.theme.bg_hex();
        rig.press_key(KeyCode::Char('2'));
        assert!(matches!(
            rig.modal,
            ModalState::Settings {
                tab: SettingsTab::Theme,
                ..
            }
        ));
        rig.press_key(KeyCode::Down);
        assert_ne!(rig.theme.bg_hex(), prev_bg);

        // Switch via Tab to Help tab and press Space to toggle Tip reminder
        rig.press_key(KeyCode::Tab);
        assert!(matches!(
            rig.modal,
            ModalState::Settings {
                tab: SettingsTab::Help,
                ..
            }
        ));
        let prev_tips = rig.ui_settings.show_help_tips;
        rig.press_key(KeyCode::Char(' '));
        assert_eq!(rig.ui_settings.show_help_tips, !prev_tips);
    }

    #[test]
    fn todo_panel_closed_thinking_box_and_lunar_footer_work() {
        let mut rig = UiTestRig::sized(160, 46);
        rig.local_pending_reply = None;
        rig.todos.clear();

        // 1. `/todo` and `/TODO:` in center composer work case-insensitively with zero backend turn (0 token cost)
        let msg_before = rig.messages.len();
        rig.type_text("/todo 完成验收测试以及超长文本自动换行显示检查看看能不能顺利折行到第二行");
        rig.press_key(KeyCode::Enter);
        assert_eq!(rig.todos.len(), 1);
        assert!(
            !rig.is_waiting_response(),
            "/todo must stay purely local with 0 backend call"
        );
        assert_eq!(
            rig.messages.len(),
            msg_before,
            "/todo must not append chat turn"
        );

        rig.type_text("/TODO: 整理实验记录");
        rig.press_key(KeyCode::Enter);
        for extra in 3..=9 {
            let cmd = format!("/ToDo 今日检查第 {extra} 项");
            for ch in cmd.chars() {
                rig.press_key(KeyCode::Char(ch));
            }
            rig.press_key(KeyCode::Enter);
        }
        assert_eq!(rig.todos.len(), 9);
        assert!(!rig.is_waiting_response());

        // Scroll back to top so item 1 (wrapped multi-line) and scrollbar are both inspectable
        rig.todo_scroll = 0;
        rig.draw();

        // 2. Overflowing TODO items auto-show scrollbar and scroll on mouse wheel
        let sb_rect = rig.panel(PanelZone::TodoScrollbar);
        let todo_panel = rig.panel(PanelZone::TodoPanel);
        let hit0 = rig.hits.todo_row_hits[0];
        let first_text = rig.row_slice(0, 38, hit0.row_rect.y);
        assert!(first_text.contains("[ ]"));
        let wrapped_block: String = (0..3)
            .map(|dy| rig.row_slice(0, 38, hit0.row_rect.y + dy))
            .collect();
        assert!(
            wrapped_block.contains("折行到第二行"),
            "wrapped={wrapped_block}"
        );

        // Mouse wheel scrolls down inside TODO panel
        rig.scroll_at(false, todo_panel.x + 2, todo_panel.y + 2);
        assert!(rig.todo_scroll > 0);
        // Drag/click bottom of scrollbar jumps to max scroll
        rig.click_at(sb_rect.x, sb_rect.bottom().saturating_sub(1));
        rig.up_at(sb_rect.x, sb_rect.bottom().saturating_sub(1));
        assert_eq!(rig.todo_scroll, rig.todo_max_scroll);

        // Reset scroll to top for click & right-click delete tests
        rig.todo_scroll = 0;
        rig.draw();
        let top_hit = rig.hits.todo_row_hits[0];
        let target_id = top_hit.todo_id;
        let target_cb = top_hit.checkbox_rect.expect("line 0 has checkbox");

        // 3a. Left-click on TODO text copies text WITHOUT toggling completion state
        rig.last_copied_text = None;
        rig.click_at(top_hit.row_rect.x + 3, top_hit.row_rect.y);
        assert!(
            !rig.todos.iter().find(|t| t.id == target_id).unwrap().done,
            "clicking TODO text must copy text, not toggle completion"
        );
        assert!(
            rig.last_copied_text
                .as_deref()
                .is_some_and(|s| s.contains("完成验收测试")),
            "expected copied TODO text, got {:?}",
            rig.last_copied_text
        );

        // 3b. Left-click trailing checkbox toggles done == true and renders [✓]
        rig.click_at(target_cb.x + 1, target_cb.y);
        assert!(rig.todos.iter().find(|t| t.id == target_id).unwrap().done);

        rig.draw();
        let buf = rig.buf();
        let checked_row = row_line(buf, target_cb.y, 38);
        assert!(checked_row.contains("[✓]"));

        // 4. Bottom-left footer row renders Gregorian + Chinese Lunar date
        let footer = row_line(buf, 45, 60);
        assert!(
            footer.contains("农历") && footer.contains("周"),
            "footer={footer}"
        );

        // 5. Right-click TODO item opens TodoContextMenu and clicking "删除待办" deletes it
        let before_count = rig.todos.len();
        rig.right_click_at(top_hit.row_rect.x + 2, top_hit.row_rect.y);
        assert!(matches!(
            rig.modal,
            ModalState::PopupMenu(PopupMenuState { kind: PopupMenuKind::Todo { todo_id, .. }, .. }) if todo_id == target_id
        ));
        rig.draw();
        let menu_inner = rig.panel(PanelZone::ContextMenuItemsInner);
        rig.click_at(menu_inner.x + 1, menu_inner.y);
        assert!(matches!(rig.modal, ModalState::None));
        assert_eq!(rig.todos.len(), before_count - 1);
        assert!(!rig.todos.iter().any(|t| t.id == target_id));

        // 6. Rolling over calendar date prunes previous day's TODO items automatically
        rig.last_todo_date = "1999-01-01".into();
        for t in &mut rig.todos {
            t.created_date = "1999-01-01".into();
        }
        rig.on_tick();
        assert!(rig.todos.is_empty());
    }

    #[test]
    fn locked_session_preserves_input_and_warns_without_spawning_agy() {
        let mut rig = UiTestRig::new().with_sessions(&[("locked-conv-1", "被占用会话", "/tmp")]);
        rig.simulated_locked_sessions.insert("locked-conv-1".into());
        rig.input = InputBuffer::from_text("你觉得还有什么功能可以加入的");
        rig.press_key(KeyCode::Enter);

        assert!(!rig.is_waiting_response());
        assert_eq!(rig.input.text, "你觉得还有什么功能可以加入的");
        assert!(rig.messages.last().is_some_and(|m| {
            m.role == app::MessageRole::System && m.content.contains("会话锁占用中")
        }));
    }

    #[test]
    fn parallel_multi_session_turns_and_steady_ime_cursor_anchor_work() {
        let mut rig = UiTestRig::new();
        rig.sessions = vec![
            sess_item(
                "sess-a",
                "并行任务A",
                "",
                "/mnt/mydata/Antigravity",
                "2026-11-14 19:00:00",
            ),
            sess_item(
                "sess-b",
                "并行任务B",
                "",
                "/mnt/mydata/Antigravity",
                "2026-11-14 18:59:00",
            ),
        ];
        rig.selected_session = 0;
        rig.rebuild_sidebar_tree();
        rig.sync_active_session();

        // 1. Start active turn on sess-a
        let tx_a = rig.inject_mock_active_turn("sess-a", "分析模块A");
        assert!(rig.is_waiting_response());
        assert!(rig.is_session_running_turn("sess-a"));

        // 2. Switch to sess-b: sess-b itself is idle, while sess-a keeps running in background
        rig.select_session_index(1);
        assert_eq!(rig.selected_session, 1);
        assert!(!rig.is_waiting_response());
        assert!(rig.is_session_running_turn("sess-a"));
        assert!(rig.has_any_running_animation());

        // Left sidebar renders a live spinner next to "并行任务A"
        rig.draw();
        let buf = rig.buf();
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
        let _tx_b = rig.inject_mock_active_turn("sess-b", "编写测试B");
        assert_eq!(rig.active_turn_count(), 2);
        assert!(rig.is_waiting_response());
        assert!(rig.is_session_running_turn("sess-b"));

        // 4. Ctrl+X cancels ONLY the viewed session (sess-b), leaving sess-a running
        rig.ctrl('x');
        assert!(!rig.is_session_running_turn("sess-b"));
        assert!(rig.is_session_running_turn("sess-a"));
        assert_eq!(rig.active_turn_count(), 1);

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
        rig.on_tick();
        assert_eq!(rig.selected_session, 1);
        assert_eq!(rig.active_turn_count(), 0);
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("后台任务已完成") && t.contains("并行任务A"))
        );

        // Switch back to sess-a and verify buffered reply arrived cleanly
        rig.select_session_index(0);
        assert!(
            rig.messages
                .iter()
                .any(|m| m.content.contains("模块A分析完毕"))
        );

        // 6. Verify IME hardware cursor stays anchored in composer even during blink-off phase
        rig.input = InputBuffer::from_text("你好世界");
        for _ in 0..20 {
            if !rig.cursor_blink_visible() {
                break;
            }
            std::thread::sleep(Duration::from_millis(45));
        }
        assert!(
            !rig.cursor_blink_visible(),
            "expected blink-off phase for steady cursor anchor test"
        );
        rig.draw();
        let comp = rig.panel(PanelZone::Composer);
        let cursor = rig
            .terminal
            .get_cursor_position()
            .expect("cursor position stays anchored");
        assert_eq!(cursor.x, comp.x + 2 + 2 + 8);
        assert_eq!(cursor.y, comp.y + 1);
    }

    #[test]
    fn bottom_footer_renders_pipe_separated_cpu_and_memory_and_session_switch_never_persists_in_test_mode()
     {
        let mut rig = UiTestRig::sized(160, 46);
        rig.sys_cpu_pct = Some(23.5);
        rig.sys_mem = Some(sessions::MemUsageSnapshot {
            used_gib: 12.8,
            total_gib: 30.7,
            percent: 41.7,
        });
        rig.logged_in_account = Some("tester.account@gmail.com".to_string());

        rig.draw();
        let buf = rig.buf();
        let footer = row_line(buf, 45, 160);
        assert!(footer.contains("农历"), "footer={footer}");
        assert!(
            footer.contains(" | CPU 23.5% | 内存 12.8/30.7G (42%)"),
            "footer={footer}"
        );
        assert!(
            footer
                .trim_end()
                .ends_with("tester.account@gmail.com  \u{F06E}  \u{F013}"),
            "expected right-aligned logged-in account followed by privacy eye and bracketless gear in bottom-right corner: {footer}"
        );
        let settings_hit = rig.rect_for(UiHitAction::OpenSettings);
        assert_eq!(settings_hit.y, 45);
        assert_eq!(settings_hit.width, 3);
        assert!(footer.find("tester.account@gmail.com").unwrap() < settings_hit.x as usize);

        // Verify persist == false guard compiles and executes safely without touching real user state
        rig.persist_active_session();
    }

    #[test]
    fn right_click_does_not_jump_and_private_mode_masks_titles_and_blocks_search() {
        let ws_path = "/tmp/ws_private_demo";
        let mut rig = UiTestRig::sized(160, 44).with_raw_sessions(vec![
            sess_item(
                "sess-a",
                "公开会话Alpha",
                "公开会话Alpha专属消息",
                ws_path,
                "2026-11-14 19:00:00",
            ),
            sess_item(
                "sess-b",
                "机密项目Beta",
                "机密项目Beta秘密摘要",
                ws_path,
                "2026-11-14 19:05:00",
            ),
        ]);
        rig.messages = vec![test_msg(
            MessageRole::Assistant,
            "2026-11-14 19:00:01",
            None,
            "当前活跃对话是公开会话Alpha专属消息",
        )];
        rig.chat_cache.key = None;
        rig.draw();

        // 1. Right-click sess-b -> opens SessionContextMenu for sess-b WITHOUT switching away from sess-a
        let sb = rig.panel(PanelZone::SidebarInner);
        rig.right_click_at(sb.x + 5, rig.sidebar_leaf_y(1));
        assert_eq!(rig.selected_session, 0);
        assert_eq!(rig.active_session_title(), "公开会话Alpha");
        assert!(
            rig.messages
                .iter()
                .any(|m| m.content.contains("公开会话Alpha专属消息"))
        );
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Session { session_id, session_title, items, .. }, ..
            }) if session_id == "sess-b"
                && session_title == "机密项目Beta"
                && items.contains(&app::SessionMenuAction::TogglePrivate(false))
        ));

        // 2. Click "开启私密模式" -> sess-b title becomes "********" while sess-a stays active
        rig.click_session_menu(app::SessionMenuAction::TogglePrivate(false));
        assert!(matches!(rig.modal, ModalState::None) && rig.selected_session == 0);

        rig.draw();
        let sb_text_priv = rig.panel_text(PanelZone::SidebarInner);
        assert!(sb_text_priv.contains("********") && !sb_text_priv.contains("机密项目Beta"));
        assert!(sb_text_priv.contains("公开会话Alpha") && sb_text_priv.contains("ws_private_demo"));

        // 3. Searching private session title / preview / asterisks cannot match sess-b
        rig.sidebar_search_active = true;
        for query in ["机密", "Beta", "秘密摘要", "***"] {
            rig.sidebar_search_query = InputBuffer::from_text(query);
            rig.rebuild_sidebar_tree();
            assert!(
                !rig.sidebar_tree_rows
                    .iter()
                    .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. })),
                "private session must not match {query:?}"
            );
        }
        rig.sidebar_search_query = InputBuffer::from_text("公开");
        rig.rebuild_sidebar_tree();
        assert!(
            rig.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 0, .. }))
        );
        rig.clear_sidebar_search();

        // 4. Right-clicking private sess-b shows masked header "********" and clicking "关闭私密模式" restores original title
        rig.right_click_at(sb.x + 5, rig.sidebar_leaf_y(1));
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Session { session_title, items, .. }, ..
            }) if session_title == "********" && items.contains(&app::SessionMenuAction::TogglePrivate(true))
        ));
        rig.click_session_menu(app::SessionMenuAction::TogglePrivate(true));
        rig.draw();
        assert!(
            rig.panel_text(PanelZone::SidebarInner)
                .contains("机密项目Beta")
        );
        rig.sidebar_search_active = true;
        rig.sidebar_search_query = InputBuffer::from_text("Beta");
        rig.rebuild_sidebar_tree();
        assert!(
            rig.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
        );
        rig.clear_sidebar_search();

        // 5. Right-clicking workspace header toggles workspace-level Private Mode on ALL sessions inside it
        let ws_row = rig
            .sidebar_tree_rows
            .iter()
            .position(|r| matches!(r, SidebarTreeRow::WorkspaceHeader { .. }))
            .expect("workspace header row") as u16;
        rig.right_click_at(sb.x + 3, sb.y + ws_row);
        rig.click_workspace_menu(app::WorkspaceMenuAction::TogglePrivate(false));
        assert_eq!(rig.active_session_title(), "*********");
        rig.draw();
        let sb_text_ws_priv = rig.panel_text(PanelZone::SidebarInner);
        assert!(sb_text_ws_priv.contains("***************"));
        for leaked in ["ws_private_demo", "公开会话Alpha", "机密项目Beta"] {
            assert!(!sb_text_ws_priv.contains(leaked));
        }

        rig.sidebar_search_active = true;
        for query in ["ws_private_demo", "private_demo", "公开", "机密", "*"] {
            rig.sidebar_search_query = InputBuffer::from_text(query);
            rig.rebuild_sidebar_tree();
            assert!(rig.sidebar_tree_rows.is_empty(), "matched {query:?}");
        }
        rig.clear_sidebar_search();

        rig.right_click_at(sb.x + 3, sb.y + ws_row);
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Workspace { workspace_label, items, .. }, ..
            }) if workspace_label == "***************" && items.contains(&app::WorkspaceMenuAction::TogglePrivate(true))
        ));
        rig.click_workspace_menu(app::WorkspaceMenuAction::TogglePrivate(true));
        rig.draw();
        assert!(
            rig.panel_text(PanelZone::SidebarInner)
                .contains("ws_private_demo")
        );
        assert_eq!(rig.active_session_title(), "公开会话Alpha");
        assert!(rig.sessions.iter().any(|s| s.title == "机密项目Beta"));
    }

    #[test]
    fn context_menus_have_no_leading_symbols_and_composer_plus_button_uploads_files() {
        use crate::sessions::{RightFileEntry, RightFileKind};
        use std::path::PathBuf;

        let ws = env!("CARGO_MANIFEST_DIR").to_string();
        let mut rig = UiTestRig::sized(160, 44).with_raw_sessions(vec![sess_item(
            "sess-ui-check",
            "右键与上传验证",
            "测试内容",
            &ws,
            "2026-11-14 20:30:00",
        )]);
        rig.right_files = vec![RightFileEntry {
            full_path: PathBuf::from(&ws).join("Cargo.toml"),
            label: "Cargo.toml".into(),
            kind: RightFileKind::GitModified,
        }];
        rig.todos = vec![crate::sessions::TodoItem {
            id: 1,
            text: "检查右键无符号".into(),
            done: false,
            created_date: rig.last_todo_date.clone(),
        }];
        rig.rebuild_sidebar_tree();

        let assert_menu_pure = |rig: &mut UiTestRig, expected: &[&str]| {
            rig.draw();
            let txt = rig.panel_text(PanelZone::ContextMenuItemsInner);
            for sym in ['＋', '↗', '>', '▸'] {
                assert!(!txt.contains(sym), "context menu leaked {sym:?}:\n{txt}");
            }
            for item in expected {
                assert!(txt.contains(item), "missing {item:?}:\n{txt}");
            }
            rig.close_modal();
        };

        rig.open_workspace_context_menu(ws.clone(), "ws".into(), 6, 5);
        assert_menu_pure(
            &mut rig,
            &[
                "新增会话",
                "打开对应目录",
                "在此打开终端",
                "开启私密模式",
                "添加新工作区",
            ],
        );
        rig.open_session_context_menu(0, 6, 6);
        assert_menu_pure(
            &mut rig,
            &["重命名会话", "置顶会话", "开启私密模式", "删除会话"],
        );
        rig.open_right_file_context_menu(0, 130, 20);
        assert_menu_pure(&mut rig, &["打开所在目录"]);
        rig.open_todo_context_menu(1, 10, 35);
        assert_menu_pure(&mut rig, &["删除待办", "复制待办"]);

        rig.draw();
        let plus_btn = rig.rect_for(UiHitAction::UploadFile);
        assert!(
            rig.row_slice(0, plus_btn.right(), plus_btn.y)
                .ends_with("[ + ]")
        );
        assert_eq!(
            rig.buf()[(plus_btn.x + 2, plus_btn.y)].bg,
            rig.theme.bg_panel
        );
        assert_ne!(
            rig.buf()[(plus_btn.x + 2, plus_btn.y)].bg,
            rig.theme.bg_surface
        );

        rig.click_action(UiHitAction::UploadFile);
        assert!(matches!(rig.modal, ModalState::FilePicker { .. }));
        rig.close_modal();

        let uploaded = vec![
            PathBuf::from(&ws).join("Cargo.toml"),
            PathBuf::from("/tmp/demo pic.png"),
        ];
        assert_eq!(rig.attach_uploaded_files(&uploaded), 2);
        assert_eq!(rig.input.text, "@Cargo.toml @\"/tmp/demo pic.png\" ");
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("已添加 2 个本地文件"))
        );
    }

    #[test]
    fn composer_four_way_arrows_mouse_click_insert_toggle_and_alt_session_switch_work() {
        let mut rig = UiTestRig::new();
        rig.sessions = group_sessions_by_workspace(vec![
            sess_item("s1", "会话一", "", "/tmp/ws-alpha", "2026-11-15 10:00:00"),
            sess_item("s2", "会话二", "", "/tmp/ws-alpha", "2026-11-15 09:50:00"),
            sess_item("s3", "会话三", "", "/tmp/ws-beta", "2026-11-15 09:40:00"),
        ]);
        rig.selected_session = 0;
        rig.rebuild_sidebar_tree();
        rig.sync_active_session();

        rig.input = InputBuffer::from_text("第一行你好\n第二行XY\n第三行末尾abcd");
        rig.draw();
        let ed_rect = rig.panel(PanelZone::ComposerEditor);
        assert!(ed_rect.height >= 3);

        // 1. Plain Up / Down / Left / Right navigate composer cursor and NEVER switch sessions
        let start_cursor = rig.input.char_cursor;
        rig.press_key(KeyCode::Up);
        assert_eq!(rig.selected_session, 0);
        assert!(rig.input.char_cursor < start_cursor);
        let row1_cursor = rig.input.char_cursor;
        assert_eq!(rig.input.text.chars().nth(row1_cursor), Some('\n'));

        rig.press_key(KeyCode::Up);
        assert_eq!(rig.selected_session, 0);
        assert_eq!(
            rig.input.text.chars().nth(rig.input.char_cursor),
            Some('\n')
        ); // end of row 0

        rig.press_key(KeyCode::Left);
        assert_eq!(
            rig.input.text.chars().nth(rig.input.char_cursor),
            Some('好')
        );
        rig.press_key(KeyCode::Down);
        rig.press_key(KeyCode::Down);
        rig.press_key(KeyCode::Right);
        assert_eq!(rig.selected_session, 0);

        // 2. Alt+Down / Alt+Up switch sessions; Alt+PageDown / Alt+PageUp switch workspaces
        press_mod(&mut rig, KeyCode::Down, KeyModifiers::ALT);
        assert_eq!(rig.selected_session, 1);
        press_mod(&mut rig, KeyCode::Up, KeyModifiers::ALT);
        assert_eq!(rig.selected_session, 0);
        press_mod(&mut rig, KeyCode::PageDown, KeyModifiers::ALT);
        assert_eq!(rig.selected_session, 2);
        press_mod(&mut rig, KeyCode::PageUp, KeyModifiers::ALT);
        assert_eq!(rig.selected_session, 0);

        // 3. Mouse left-click inside composer places cursor accurately and clears sidebar search focus
        rig.sidebar_search_active = true;
        // Row 0 text: "第一行你好" -> cols: '第'(0..2), '一'(2..4), '行'(4..6), '你'(6..8), '好'(8..10)
        // Clicking rel_col = 6 (left cell of '你', index 3)
        rig.click_at(ed_rect.x + 2 + 6, ed_rect.y);
        assert!(!rig.sidebar_search_active);
        assert_eq!(rig.input.char_cursor, 3);
        assert_eq!(
            rig.input.text.chars().nth(rig.input.char_cursor),
            Some('你')
        );

        // Clicking right half of '你' (rel_col = 7) in Insert mode moves after '你' (index 4 = '好')
        rig.click_at(ed_rect.x + 2 + 7, ed_rect.y);
        assert_eq!(rig.input.char_cursor, 4);
        assert_eq!(
            rig.input.text.chars().nth(rig.input.char_cursor),
            Some('好')
        );

        // Clicking past end of row 1 places cursor right before second '\n' (index 11)
        rig.click_at(ed_rect.x + 2 + 25, ed_rect.y + 1);
        assert_eq!(rig.input.char_cursor, 11);
        assert_eq!(
            rig.input.text.chars().nth(rig.input.char_cursor),
            Some('\n')
        );

        // 4. Insert key toggles Overwrite (OVR) vs Insert (INS) mode + block cursor rendering
        assert!(!rig.overwrite_mode);
        rig.press_key(KeyCode::Insert);
        assert!(rig.overwrite_mode);
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("OVR") || t.contains("改写"))
        );

        // Clicking right half of '你' (rel_col = 7) in Overwrite mode targets '你' itself (index 3)
        rig.click_at(ed_rect.x + 2 + 7, ed_rect.y);
        assert_eq!(rig.input.char_cursor, 3);
        rig.draw();
        let buf = rig.buf();
        let ni_cell = &buf[(ed_rect.x + 2 + 6, ed_rect.y)];
        assert_eq!(ni_cell.bg, rig.theme.accent_brand);
        assert_eq!(ni_cell.fg, rig.theme.bg_panel);

        // Typing '他' in Overwrite mode replaces '你' -> "第一行他好..."
        rig.press_key(KeyCode::Char('他'));
        assert!(rig.input.text.starts_with("第一行他好\n"));

        // Pressing Insert again returns to Insert mode and inserts '们' before '好'
        rig.press_key(KeyCode::Insert);
        assert!(!rig.overwrite_mode);
        rig.press_key(KeyCode::Char('们'));
        assert!(rig.input.text.starts_with("第一行他们好\n"));

        // Empty composer in Overwrite mode renders block glyph '█'
        rig.overwrite_mode = true;
        rig.input.take();
        rig.note_user_input();
        rig.draw();
        let empty_row = rig.row_slice(0, ed_rect.right(), ed_rect.y);
        assert!(empty_row.contains("❯ █"), "empty_row={empty_row:?}");
    }

    #[test]
    fn ctrl_c_copies_without_quitting() {
        let mut rig = UiTestRig::new();
        rig.messages = vec![test_msg(
            crate::app::MessageRole::Assistant,
            "2026-11-16 13:30:00",
            None,
            "测试复制内容 Ctrl+C 不退出",
        )];
        rig.draw();

        // 1. Ctrl+C when nothing selected and input empty -> never quits, shows hint toast
        rig.ctrl('c');
        assert!(!rig.should_quit);
        assert!(rig.active_copy_toast().is_some());

        // 2. Ctrl+C with non-empty composer input -> copies input text without quitting or clearing
        rig.input = InputBuffer::from_text("待复制的草稿内容");
        rig.ctrl('c');
        assert!(!rig.should_quit);
        assert_eq!(rig.last_copied_text.as_deref(), Some("待复制的草稿内容"));
        assert_eq!(rig.input.text, "待复制的草稿内容");

        // 3. Ctrl+C / Ctrl+Shift+C with active chat selection -> copies selected chat text without quitting
        let target_line = rig
            .iter_rendered_chat_lines()
            .position(|l| {
                let txt: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
                txt.contains("测试复制内容")
            })
            .expect("rendered chat line");
        rig.chat_selection = Some(crate::app::ChatSelection {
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
        press_mod(
            &mut rig,
            KeyCode::Char('C'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        );
        assert!(!rig.should_quit);
        assert!(
            rig.last_copied_text
                .as_deref()
                .is_some_and(|t| t.contains("测试复制内容 Ctrl+C 不退出"))
        );
    }

    #[test]
    fn left_bottom_tabs_switch_between_todo_and_token_usage_and_outline_pins_latest() {
        use crate::app::{LeftBottomTab, TokenStatsTab};
        use crate::sessions::{
            ModelTokenSummary, SessionTokenSummary, TokenUsageSummary, today_local_ymd_str,
        };

        let mut rig = UiTestRig::new().with_session_items(vec![
            sess_item("s-pub", "公开会话", "", "/tmp/ws1", "2026-11-17 12:00:00"),
            sess_item("s-priv", "私密项目", "", "/tmp/ws1", "2026-11-17 11:00:00"),
        ]);
        rig.private_session_ids.insert("s-priv".into());
        rig.rebuild_sidebar_tree();

        let today_ymd = today_local_ymd_str();
        let (cur_y, cur_m, _, _) = crate::sessions::now_local_ymd();
        let (prev_y, prev_m) = if cur_m == 1 {
            (cur_y - 1, 12)
        } else {
            (cur_y, cur_m - 1)
        };
        let prev_month_ymd = format!("{prev_y:04}-{prev_m:02}-15");
        let daily_totals = std::collections::BTreeMap::from([
            (prev_month_ymd, 4_200_000),
            (today_ymd, 10_300_000),
        ]);
        let mk_sess_tok = |sid: &str, i, c, o, steps, ymd: &str| SessionTokenSummary {
            session_id: sid.into(),
            totals: tok_bucket(i, c, o, steps),
            last_active_ymd: ymd.into(),
        };
        let mk_mod_tok = |m: &str, i, c, o, steps| ModelTokenSummary {
            model: m.into(),
            totals: tok_bucket(i, c, o, steps),
        };
        rig.token_usage = TokenUsageSummary {
            all_time: tok_bucket(56_500_000, 489_200_000, 4_450_000, 4244),
            today: tok_bucket(1_200_000, 8_800_000, 300_000, 42),
            last_7d: tok_bucket(20_000_000, 180_000_000, 2_000_000, 888),
            current_session: tok_bucket(30_000_000, 250_000_000, 2_500_000, 1500),
            session_count: 2,
            per_session: vec![
                mk_sess_tok(
                    "s-pub",
                    30_000_000,
                    250_000_000,
                    2_500_000,
                    1500,
                    "2026-11-17",
                ),
                mk_sess_tok(
                    "s-priv",
                    26_500_000,
                    239_200_000,
                    1_950_000,
                    2744,
                    "2026-11-16",
                ),
                mk_sess_tok("s-extra-1", 1_000_000, 9_000_000, 200_000, 50, "2026-11-15"),
                mk_sess_tok("s-extra-2", 500_000, 4_500_000, 100_000, 25, "2026-11-14"),
            ],
            today_per_session: vec![mk_sess_tok(
                "s-pub",
                1_200_000,
                8_800_000,
                300_000,
                42,
                "2026-11-26",
            )],
            all_time_by_model: vec![
                mk_mod_tok("Gemini Neon", 40_000_000, 360_000_000, 3_000_000, 3000),
                mk_mod_tok("Gemini Hydrogen", 16_500_000, 129_200_000, 1_450_000, 1244),
            ],
            today_by_model: vec![mk_mod_tok("Gemini Neon", 1_200_000, 8_800_000, 300_000, 42)],
            current_session_by_model: vec![mk_mod_tok(
                "Gemini Neon",
                30_000_000,
                250_000_000,
                2_500_000,
                1500,
            )],
            daily_totals,
        };

        rig.messages = (1..=40)
            .flat_map(|i| {
                [
                    test_msg(
                        MessageRole::User,
                        &format!("2026-11-17 10:{:02}:00", i % 60),
                        None,
                        "评估一下吧",
                    ),
                    test_msg(
                        MessageRole::Assistant,
                        &format!("2026-11-17 10:{:02}:10", i % 60),
                        None,
                        &format!("### 议题第{i}号方案\n\n详情如下。"),
                    ),
                ]
            })
            .collect();
        rig.chat_cache.key = None;

        rig.draw();
        assert_eq!(
            (rig.left_bottom_tab, rig.token_stats_tab),
            (LeftBottomTab::Todo, TokenStatsTab::Heatmap)
        );
        let tab_border_y = rig
            .rect_for(UiHitAction::LeftBottomTab(LeftBottomTab::Todo))
            .y;
        let tab_border = rig.row_slice(0, 38, tab_border_y);
        assert!(
            tab_border.contains("TODO")
                && tab_border.contains("汇率")
                && !tab_border.contains("Token记录")
        );

        let stats_panel = rig.panel(PanelZone::TokenStatsPanel);
        let stats_hdr = rig.row_slice(0, stats_panel.right(), stats_panel.y);
        for k in ["热力", "当前", "今日", "总计", "Token统计"] {
            assert!(stats_hdr.contains(k), "stats_hdr={stats_hdr}");
        }
        let heatmap_body = rig.panel_body_text(PanelZone::TokenStatsPanel);
        let cur_ym_label = format!("{cur_y:04}年{cur_m:02}月");
        let prev_ym_label = format!("{prev_y:04}年{prev_m:02}月");
        assert!(
            heatmap_body.contains("一  二  三  四  五  六  日")
                && heatmap_body.contains("■")
                && heatmap_body.contains(&cur_ym_label)
        );
        for gone in ["少", "峰值", "累计"] {
            assert!(!heatmap_body.contains(gone), "heatmap={heatmap_body}");
        }

        rig.click_action(UiHitAction::HeatmapPrevMonth);
        rig.draw();
        assert!(
            rig.panel_body_text(PanelZone::TokenStatsPanel)
                .contains(&prev_ym_label)
        );

        rig.click_action(UiHitAction::HeatmapPrevMonth);
        assert_eq!(rig.heatmap_month, Some((prev_y, prev_m)));
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("已是最早有记录的月份"))
        );

        rig.click_action(UiHitAction::HeatmapNextMonth);
        assert_eq!(rig.heatmap_month, Some((cur_y, cur_m)));
        rig.click_action(UiHitAction::HeatmapNextMonth);
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("已是当前最新月份"))
        );

        assert!(rig.auto_follow_outline && rig.outline_scroll > 0);
        assert!(
            rig.panel_text(PanelZone::OutlineInner)
                .contains("议题第40号方案")
        );

        rig.scroll_outline(-2, 0);
        assert!(!rig.auto_follow_outline);
        rig.submit_cmd("新提问测试");
        assert!(rig.auto_follow_outline);

        rig.press_key(KeyCode::Tab);
        assert_eq!(rig.left_bottom_tab, LeftBottomTab::Todo);

        rig.click_action(UiHitAction::TokenStatsTab(TokenStatsTab::CurrentSession));
        rig.draw();
        let cur_body = rig.panel_body_text(PanelZone::TokenStatsPanel);
        assert!(
            cur_body.contains("2.83亿")
                && cur_body.contains("模型消耗")
                && cur_body.contains("Gemini Neon")
        );

        rig.click_action(UiHitAction::TokenStatsTab(TokenStatsTab::Today));
        rig.draw();
        let today_body = rig.panel_body_text(PanelZone::TokenStatsPanel);
        assert!(
            today_body.contains("1030万")
                && today_body.contains("模型消耗")
                && today_body.contains("会话排行")
        );

        rig.click_action(UiHitAction::TokenStatsTab(TokenStatsTab::AllTime));
        rig.draw();
        let body_joined = rig.panel_body_text(PanelZone::TokenStatsPanel);
        for k in [
            "5.50亿",
            "$206.42",
            "¥1379",
            "缓90%",
            "模型消耗",
            "Gemini Neon",
        ] {
            assert!(body_joined.contains(k), "missing {k}: {body_joined}");
        }
        assert!(!body_joined.contains("Token"));

        assert!(rig.token_usage_max_scroll > 0);
        rig.scroll_at(false, stats_panel.x + 3, stats_panel.y + 2);
        assert!(rig.token_usage_scroll > 0);
        rig.draw();
        let scrolled_joined = rig.panel_body_text(PanelZone::TokenStatsPanel);
        assert!(
            scrolled_joined.contains("公开会话")
                && scrolled_joined.contains("****")
                && !scrolled_joined.contains("私密项目")
        );

        rig.click_action(UiHitAction::LeftBottomTab(LeftBottomTab::Todo));
        assert_eq!(rig.left_bottom_tab, LeftBottomTab::Todo);
    }

    #[test]
    fn slash_command_sync_live_autocomplete_subargs_and_agy_passthrough_work() {
        let mut rig = UiTestRig::new();
        rig.local_pending_reply = None;
        rig.messages.clear();
        rig.installed_skills = vec![crate::sessions::InstalledSkillInfo {
            name: "story-studio".into(),
            description: "历史与真实人物故事中文内容制作".into(),
        }];

        let type_str = |a: &mut App, s: &str| type_chars(a, s);

        // 1. Typing `/` opens floating popup strictly above composer without disturbing status row y = 39
        type_str(&mut rig, "/");
        rig.draw();
        let comp_rect = rig.panel(PanelZone::Composer);
        let popup_rect = rig.panel(PanelZone::SlashPopup);
        assert!(
            popup_rect.bottom() <= comp_rect.y,
            "popup must anchor above composer: popup={popup_rect:?} comp={comp_rect:?}"
        );
        let status_row: String = (0..160u16).map(|x| rig.buf()[(x, 39)].symbol()).collect();
        assert!(!status_row.contains("Token"), "status_row={status_row}");

        let all_count = match rig.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, is_subarg } => {
                assert!(!is_subarg);
                items.len()
            }
            other => panic!("expected CandidateList, got {other:?}"),
        };

        // 2. Typing letters (`c`, then `o`) progressively narrows candidates (`/compact`, `/config`, ...)
        type_str(&mut rig, "c");
        let c_items = match rig.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => items,
            other => panic!("expected /c CandidateList, got {other:?}"),
        };
        assert!(c_items.len() < all_count && c_items.len() >= 2);
        type_str(&mut rig, "o");
        let co_items = match rig.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => items,
            other => panic!("expected /co CandidateList, got {other:?}"),
        };
        assert!(co_items.len() <= c_items.len());
        assert!(co_items.iter().any(|i| i.display_cmd == "/compact"));

        // 3. Down/Up steps highlight; Esc dismisses popup instead of ConfirmQuit; typing re-opens
        rig.press_key(KeyCode::Down);
        assert_eq!(rig.slash_selected, 1);
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));
        assert!(matches!(
            rig.slash_popup_state(),
            crate::app::SlashPopupState::Hidden
        ));
        rig.press_key(KeyCode::Backspace);
        assert!(matches!(
            rig.slash_popup_state(),
            crate::app::SlashPopupState::CandidateList { .. }
        ));

        // 4. `/mode` + Tab fills `/mode ` and adapts sub-arg options (`/mode auto`, `/mode plan`)
        rig.input.take();
        rig.on_composer_text_edited();
        type_str(&mut rig, "/mo");
        let mo_items = match rig.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => items,
            other => panic!("expected /mo CandidateList, got {other:?}"),
        };
        let mode_idx = mo_items
            .iter()
            .position(|i| i.display_cmd == "/mode")
            .expect("/mode present");
        rig.slash_selected = mode_idx;
        rig.press_key(KeyCode::Tab);
        assert_eq!(rig.input.text, "/mode ");
        let sub_items = match rig.slash_popup_state() {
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
        rig.slash_selected = plan_idx;
        rig.press_key(KeyCode::Enter);
        assert_eq!(rig.exec_mode, crate::sessions::ExecutionMode::Plan);

        // 5. `/tok` + Enter completes & executes `/tokens` -> switches right-top `Token统计` tab to AllTime
        type_str(&mut rig, "/tok");
        rig.press_key(KeyCode::Enter);
        assert_eq!(rig.token_stats_tab, crate::app::TokenStatsTab::AllTime);

        // 6. `/compact` + Enter passes through to `agy` turn pipeline (NOT `"未知命令"`)
        let before_len = rig.messages.len();
        type_str(&mut rig, "/compact");
        rig.press_key(KeyCode::Enter);
        assert_eq!(rig.messages.len(), before_len + 1);
        let compact_msg = rig.messages.last().unwrap();
        assert_eq!(compact_msg.role, crate::app::MessageRole::User);
        assert_eq!(compact_msg.content, "/compact");
        assert!(rig.is_waiting_response());
        rig.local_pending_reply = None;

        // 7. Installed skill `/story-studio` shows up on `/sto`, Tabs cleanly, and forwards prompt
        type_str(&mut rig, "/sto");
        rig.press_key(KeyCode::Tab);
        assert_eq!(rig.input.text, "/story-studio ");
        assert!(matches!(
            rig.slash_popup_state(),
            crate::app::SlashPopupState::UsageHint { .. }
        ));
        type_str(&mut rig, "人物传记");
        rig.press_key(KeyCode::Enter);
        let skill_msg = rig.messages.last().unwrap();
        assert_eq!(skill_msg.role, crate::app::MessageRole::User);
        assert_eq!(skill_msg.content, "/story-studio 人物传记");
        rig.local_pending_reply = None;

        // 8. Left-clicking a suggestion row triggers it (`/theme` -> opens Settings Theme tab)
        type_str(&mut rig, "/theme");
        rig.draw();
        rig.click_action(UiHitAction::SlashSuggestion(0));
        assert!(matches!(
            rig.modal,
            ModalState::Settings {
                tab: crate::app::SettingsTab::Theme,
                ..
            }
        ));
    }

    #[test]
    fn adapted_models_modes_and_agy_slash_commands_with_passthrough_work() {
        let mut rig = UiTestRig::new();

        // 1. `/model <slug>` resolves to canonical display label
        rig.input = crate::app::InputBuffer::from_text("/model gemini-4-neon-xhigh");
        rig.submit_input();
        assert_eq!(rig.model_name, "Gemini Neon (XHigh)");

        // 2. `/model <slug> <prompt>` forwards one-shot cross-model prompt without altering default
        rig.input = crate::app::InputBuffer::from_text("/model gemini-4-carbon-low 总结一下");
        rig.submit_input();
        assert_eq!(rig.model_name, "Gemini Neon (XHigh)");
        assert!(rig.is_waiting_response());
        let oneshot_msg = rig.messages.last().unwrap();
        assert_eq!(oneshot_msg.role, crate::app::MessageRole::User);
        assert_eq!(oneshot_msg.content, "/model gemini-4-carbon-low 总结一下");
        rig.local_pending_reply = None;

        // 3. `/mode accept-edits` switches to AcceptEdits and `--mode` flag matches `accept-edits`
        rig.input = crate::app::InputBuffer::from_text("/mode accept-edits");
        rig.submit_input();
        assert_eq!(rig.exec_mode, crate::sessions::ExecutionMode::AcceptEdits);
        assert_eq!(rig.exec_mode.as_agy_flag(), "accept-edits");

        // 4. `/theme claude-parchment` switches theme directly
        rig.input = crate::app::InputBuffer::from_text("/theme claude-parchment");
        rig.submit_input();
        assert_eq!(
            rig.ui_settings.theme_preset,
            crate::theme::ThemePreset::ClaudeParchment
        );

        // 5. `/artifact`, `/resume <q>`, `/keybindings`, `/copy 2` work locally
        rig.input = crate::app::InputBuffer::from_text("/artifact");
        rig.submit_input();
        assert_eq!(rig.right_sidebar_tab, crate::app::RightSidebarTab::Files);

        rig.input = crate::app::InputBuffer::from_text("/resume 测试");
        rig.submit_input();
        assert!(rig.sidebar_search_active);
        assert_eq!(rig.sidebar_search_query.text, "测试");
        rig.clear_sidebar_search();

        rig.input = crate::app::InputBuffer::from_text("/keybindings");
        rig.submit_input();
        assert!(matches!(
            rig.modal,
            ModalState::Settings {
                tab: crate::app::SettingsTab::Help,
                ..
            }
        ));
        rig.close_modal();

        // 6. New `agy` commands (`/credentials`, `/creds`, `/cs`, `/branch`, `/undo`) & unknown
        // future `/future-cmd` automatically pass through instead of failing with `"未知命令"`.
        let before_unknown = rig.messages.len();
        rig.input = crate::app::InputBuffer::from_text("/future-agy-cmd --flag");
        rig.submit_input();
        assert_eq!(rig.messages.len(), before_unknown + 1);
        let msg = rig.messages.last().unwrap();
        assert_eq!(msg.role, crate::app::MessageRole::User);
        assert_eq!(msg.content, "/future-agy-cmd --flag");
        rig.local_pending_reply = None;

        // Alias discovery check for `/creds` and `/cs`
        rig.input = crate::app::InputBuffer::from_text("/creds");
        match rig.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => {
                assert!(items.iter().any(|i| i.display_cmd == "/credentials"));
            }
            other => panic!("expected /credentials match for /creds, got {other:?}"),
        }
    }

    #[test]
    fn quick_tools_panel_renders_cny_100_fx_rates_and_refreshes() {
        let mut rig = UiTestRig::new();
        rig.draw();
        rig.click_action(UiHitAction::LeftBottomTab(LeftBottomTab::FxRates));
        assert_eq!(rig.left_bottom_tab, LeftBottomTab::FxRates);

        rig.draw();
        let panel_text = rig.panel_text(PanelZone::TodoPanel);
        for expected in [
            "汇率", "¥100", "[⇄ ]", "[↻]", "US $", "14.97", "JP ¥", "2,390", "AU $", "22.22",
            "TR ₺", "751.9", "AR $", "23,201",
        ] {
            assert!(panel_text.contains(expected), "missing '{expected}'");
        }
        let interior_fx = rig.panel_body_text(PanelZone::TodoPanel);
        assert!(
            !interior_fx
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        );

        let inv_btn = rig.rect_for(UiHitAction::FxInvert);
        assert_eq!(inv_btn.width, 4);
        rig.click_action(UiHitAction::FxInvert);
        assert!(rig.fx_inverted);
        rig.draw();
        let inv_interior = rig.panel_body_text(PanelZone::TodoPanel);
        for expected in [
            "100=¥", "[⇄ ]", "[↻]", "¥667.9", "¥4.18", "¥450.1", "¥13.30", "¥0.431",
        ] {
            assert!(inv_interior.contains(expected), "missing '{expected}'");
        }
        assert!(
            !inv_interior
                .chars()
                .any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
        );

        rig.click_action(UiHitAction::FxInvert);
        assert!(!rig.fx_inverted);

        rig.click_action(UiHitAction::FxRefresh);
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("已刷新 ¥100 基准汇率"))
        );
    }

    #[test]
    fn slash_update_and_settings_agy_update_button_work_end_to_end() {
        let mut rig = UiTestRig::new();

        // 1. `/upd` surfaces `/update` in autocomplete popup
        rig.input = InputBuffer::from_text("/upd");
        match rig.slash_popup_state() {
            crate::app::SlashPopupState::CandidateList { items, .. } => {
                assert!(
                    items.iter().any(|it| it.display_cmd == "/update"),
                    "expected /update in candidates"
                );
            }
            other => panic!("expected CandidateList, got {other:?}"),
        }
        rig.input = InputBuffer::default();

        // 2. Settings modal displays local `agy v1.5.13` badge and clickable `[↻ 更新]` button across tabs
        rig.open_settings_modal();
        rig.draw();
        let picker = rig.panel(PanelZone::CenterModal);
        assert_eq!(picker.width, 82);
        let tab_row = rig.row_slice(picker.x, picker.right(), picker.y + 1);
        assert!(
            tab_row.contains("agy v1.5.13") && tab_row.contains("[↻ 更新]"),
            "expected agy version + update button in settings tab row: {tab_row}"
        );
        let update_btn = rig.rect_for(UiHitAction::SettingsUpdateAgy);

        // 3. Clicking `[↻ 更新]` in offline test mode triggers deterministic update check feedback
        rig.click_at(update_btn.x + 1, update_btn.y);
        let toast_msg = rig
            .copy_toast
            .as_ref()
            .map(|(_, s)| s.as_str())
            .unwrap_or("");
        assert!(
            toast_msg.contains("已触发 agy 更新检查"),
            "unexpected toast: {toast_msg}"
        );

        // 4. In-flight state renders `[↻ 更新中]` and outcome updates version + appends System report
        rig.agy_update_in_flight = true;
        rig.draw();
        let busy_row = rig.row_slice(picker.x, picker.right(), picker.y + 1);
        assert!(
            busy_row.contains("[↻ 更新中]"),
            "expected in-flight label: {busy_row}"
        );

        rig.apply_agy_update_outcome(crate::sessions::AgyUpdateOutcome {
            ok: true,
            old_version: Some("1.5.13".into()),
            new_version: Some("1.5.14".into()),
            models_synced: 27,
            toast_text: " ✓ agy 已更新至 v1.5.14（同步 27 款模型） ".into(),
            detail_message: "**`agy CLI` 更新结果**：已从 `v1.5.13` 升级至 **`v1.5.14`**".into(),
        });
        assert!(!rig.agy_update_in_flight);
        assert_eq!(rig.agy_version.as_deref(), Some("1.5.14"));
        assert!(rig.messages.last().is_some_and(
            |m| m.role == crate::app::MessageRole::System && m.content.contains("v1.5.14")
        ));
    }

    #[test]
    fn settings_fixed_model_size_short_title_and_no_wheel_model_switch() {
        let mut rig = UiTestRig::new();

        // Open Settings across all 4 tabs and assert identical modal dimensions + `" 设置 "` title
        rig.open_settings_tab(SettingsTab::Model);
        rig.draw();
        let model_area = rig.panel(PanelZone::CenterModal);
        let title_row = rig.row_slice(0, model_area.right(), model_area.y);
        assert!(title_row.contains(" 设置 "), "title={title_row}");
        assert!(
            !title_row.contains("字体 / Claude 主题"),
            "title should only contain 设置: {title_row}"
        );

        for tab in [SettingsTab::Font, SettingsTab::Theme, SettingsTab::Help] {
            rig.switch_settings_tab(tab);
            rig.draw();
            let cur_area = rig.panel(PanelZone::CenterModal);
            assert_eq!(
                (cur_area.width, cur_area.height),
                (model_area.width, model_area.height),
                "tab {tab:?} must match fixed Model tab size"
            );
        }

        // Mouse wheel inside SettingsTab::Model must NOT change family_idx
        rig.switch_settings_tab(SettingsTab::Model);
        rig.draw();
        let before_idx = match &rig.modal {
            ModalState::Settings { family_idx, .. } => *family_idx,
            _ => panic!("expected Settings modal"),
        };
        for kind in [MouseEventKind::ScrollDown, MouseEventKind::ScrollUp] {
            handle_mouse(
                &mut rig,
                MouseEvent {
                    kind,
                    column: model_area.x + 10,
                    row: model_area.y + 4,
                    modifiers: KeyModifiers::NONE,
                },
            );
            let cur_idx = match &rig.modal {
                ModalState::Settings { family_idx, .. } => *family_idx,
                _ => panic!("expected Settings modal"),
            };
            assert_eq!(cur_idx, before_idx, "wheel {kind:?} must not switch models");
        }

        // Top-right `[ CLI ]`, `[−]`, `[□ ]`, `[×]` and bottom-right `[ ⚙ ]` ordering and colors
        rig.close_modal();
        rig.draw();
        let header_buf = rig.buf();
        let cli_btn = rig.rect_for(UiHitAction::OpenCli);
        let min_btn = rig.rect_for(UiHitAction::WindowMinimize);
        let max_btn = rig.rect_for(UiHitAction::WindowToggleMaximize);
        let quit_btn = rig.rect_for(UiHitAction::OpenQuitConfirm);
        let settings_btn = rig.rect_for(UiHitAction::OpenSettings);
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
        rig.click_at(cli_btn.x + 2, cli_btn.y);
        let cli_toast = rig
            .copy_toast
            .as_ref()
            .map(|(_, s)| s.as_str())
            .unwrap_or("");
        assert!(
            cli_toast.contains("已在默认终端打开 CLI"),
            "expected CLI launch toast, got: {cli_toast}"
        );

        // Font slider drag moves flat thumb from 9pt to 14pt in memory without red frame border
        rig.open_settings_tab(SettingsTab::Font);
        rig.draw();
        let track = rig.panel(PanelZone::SettingsFontSliderTrack);
        rig.click_at(track.x, track.y);
        assert!(rig.font_slider_dragging);
        assert_eq!(rig.ui_settings.font_size, 9);

        rig.drag_at(track.right() - 1, track.y);
        assert_eq!(rig.ui_settings.font_size, 14);
        rig.draw();
        let slider_mid = rig.row_slice(0, track.right() + 6, track.y);
        assert!(
            slider_mid.contains("14pt"),
            "expected 14pt thumb: {slider_mid}"
        );

        rig.up_at(track.right() - 1, track.y);
        assert!(!rig.font_slider_dragging);
    }

    #[test]
    fn per_session_model_persists_across_session_switches() {
        let mut rig = UiTestRig::new().with_sessions(&[
            ("sess-orch", "私密协调会话", "/tmp/ws-a"),
            ("sess-neon", "Neon 调试会话", "/tmp/ws-b"),
        ]);
        let orch_idx = rig
            .sessions
            .iter()
            .position(|s| s.id == "sess-orch")
            .unwrap();
        let neon_idx = rig
            .sessions
            .iter()
            .position(|s| s.id == "sess-neon")
            .unwrap();

        rig.select_session_index(orch_idx);
        rig.apply_model("Orchestrator (Neon)".into());
        assert_eq!(rig.model_name, "Orchestrator (Neon)");

        rig.select_session_index(neon_idx);
        rig.apply_model("Gemini Neon (High)".into());
        assert_eq!(rig.model_name, "Gemini Neon (High)");

        rig.select_session_index(orch_idx);
        assert_eq!(rig.model_name, "Orchestrator (Neon)");
        rig.select_session_index(neon_idx);
        assert_eq!(rig.model_name, "Gemini Neon (High)");
    }

    #[test]
    fn btw_side_question_works_mid_turn_without_polluting_chat_and_new_cli_commands_work() {
        let mut rig = UiTestRig::new();

        // 1. Newly synced agy 1.5.18 slash commands appear in `/` autocomplete
        rig.input = InputBuffer::from_text("/bt");
        match rig.slash_popup_state() {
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
            rig.input = InputBuffer::from_text(prefix);
            match rig.slash_popup_state() {
                crate::app::SlashPopupState::CandidateList { items, .. } => {
                    assert!(
                        items.iter().any(|it| it.display_cmd == expected),
                        "expected {expected} for prefix {prefix}"
                    );
                }
                other => panic!("expected CandidateList for {prefix}, got {other:?}"),
            }
        }
        rig.input = InputBuffer::default();

        // 2. Start a mock running main turn, then ask `/btw` mid-turn without interrupting or mutating chat
        let sid = rig
            .active_session()
            .map(|s| s.id.clone())
            .unwrap_or_default();
        let _tx = rig.inject_mock_active_turn(&sid, "正在运行的主任务");
        assert!(rig.is_waiting_response());
        let msg_count_before = rig.messages.len();

        rig.input = InputBuffer::from_text("/btw 这段并发逻辑安全吗？");
        rig.submit_input();

        // Main turn must stay running, modal stays None, and `/btw` pulls out at the right bottom!
        assert!(rig.is_waiting_response());
        assert_eq!(rig.messages.len(), msg_count_before);
        assert!(matches!(rig.modal, ModalState::None));
        assert!(rig.btw_drawer.is_some());

        rig.draw();
        let full_right_panel = rig.panel(PanelZone::RightPanel);
        let drawer_rect = rig.panel(PanelZone::BtwDrawer);
        assert!(
            drawer_rect.x >= 120,
            "drawer must be in right column: {drawer_rect:?}"
        );
        assert!(
            drawer_rect.y >= full_right_panel.bottom(),
            "drawer must sit below outline/files card: {drawer_rect:?} vs {full_right_panel:?}"
        );
        let drawer_txt: String = (drawer_rect.y..drawer_rect.bottom())
            .map(|y| rig.row_slice(0, drawer_rect.right(), y))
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

        rig.click_action(UiHitAction::BtwCopy);
        assert!(
            rig.last_copied_text
                .as_deref()
                .is_some_and(|t| t.contains("这段并发逻辑安全吗？"))
        );

        // `[↗]` expands into wide view; `Esc` collapses back to right-bottom drawer cleanly
        rig.click_action(UiHitAction::BtwExpand);
        assert!(matches!(rig.modal, ModalState::Btw));
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));
        assert!(rig.btw_drawer.is_some());

        // `[×]` retracts the right-bottom drawer and restores full outline height; `/copy btw` still works
        rig.click_action(UiHitAction::BtwClose);
        assert!(rig.btw_drawer.is_none());
        rig.draw();
        assert!(rig.hits.panel(PanelZone::BtwDrawer).is_none());
        let restored_right_panel = rig.panel(PanelZone::RightPanel);
        assert!(restored_right_panel.height > full_right_panel.height);

        rig.last_copied_text = None;
        rig.input = InputBuffer::from_text("/copy btw");
        rig.submit_input();
        assert!(
            rig.last_copied_text
                .as_deref()
                .is_some_and(|t| t.contains("独立侧问回复"))
        );

        // 3. `/thinking on/off`, `/context`, `/tasks`, `/mcp` work natively
        rig.input = InputBuffer::from_text("/thinking on");
        rig.submit_input();
        assert!(rig.show_thinking);
        rig.input = InputBuffer::from_text("/thinking off");
        rig.submit_input();
        assert!(!rig.show_thinking);

        let before_ctx = rig.messages.len();
        rig.input = InputBuffer::from_text("/context");
        rig.submit_input();
        assert_eq!(rig.messages.len(), before_ctx + 1);
        assert!(
            rig.messages
                .last()
                .is_some_and(|m| m.content.contains("当前会话上下文窗口明细"))
        );

        rig.input = InputBuffer::from_text("/tasks");
        rig.submit_input();
        assert_eq!(rig.left_bottom_tab, crate::app::LeftBottomTab::Schedules);

        rig.input = InputBuffer::from_text("/mcp");
        rig.submit_input();
        assert!(matches!(rig.modal, ModalState::McpPlaceholder));
    }

    #[test]
    fn sidebar_archive_virtual_folder_docks_at_bottom_and_right_click_archives_and_unarchives() {
        use crate::app::{MessageRole, SessionMenuAction, SidebarTreeRow};
        let mut rig = UiTestRig::new().with_raw_sessions(vec![
            sess_item(
                "sess-a",
                "主工作会话A",
                "pa",
                "/tmp/ws_arch_alpha",
                "2026-11-29 16:00:00",
            ),
            sess_item(
                "sess-b",
                "待归档会话B",
                "pb",
                "/tmp/ws_arch_alpha",
                "2026-11-29 15:00:00",
            ),
        ]);
        rig.messages = vec![test_msg(
            MessageRole::Assistant,
            "16:00:00",
            None,
            "主工作会话A内容",
        )];

        assert!(rig.archive_collapsed);
        rig.draw();
        let sb = rig.panel(PanelZone::SidebarInner);
        let arch_hdr = rig.panel(PanelZone::SidebarArchiveHeader);
        assert!(
            arch_hdr.y >= sb.bottom() && rig.hits.panel(PanelZone::SidebarArchiveList).is_none()
        );
        assert!(rig.rect_text(arch_hdr).contains("▸ 归档 (0)"));

        rig.right_click_at(sb.x + 4, rig.sidebar_leaf_y(1));
        assert_eq!(SessionMenuAction::ToggleArchive(false).label(), "归档会话");
        rig.click_session_menu(SessionMenuAction::ToggleArchive(false));
        assert!(matches!(rig.modal, ModalState::None) && rig.is_session_archived("sess-b"));
        assert_eq!(rig.archived_tree_indices, vec![1]);
        assert!(rig.archive_collapsed);
        assert!(
            !rig.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
        );

        rig.draw();
        let arch_hdr = rig.panel(PanelZone::SidebarArchiveHeader);
        assert!(rig.rect_text(arch_hdr).contains("▸ 归档 (1)"));

        rig.click_at(arch_hdr.x + 2, arch_hdr.y);
        assert!(!rig.archive_collapsed);
        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        rig.click_at(arch_list.x + 4, arch_list.y);
        assert_eq!(
            (rig.selected_session, rig.session_list_state.selected()),
            (1, None)
        );

        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        rig.right_click_at(arch_list.x + 4, arch_list.y);
        assert_eq!(SessionMenuAction::ToggleArchive(true).label(), "取消归档");
        rig.click_session_menu(SessionMenuAction::ToggleArchive(true));
        assert!(!rig.is_session_archived("sess-b") && rig.archived_tree_indices.is_empty());
        assert!(
            rig.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx: 1, .. }))
        );
        rig.draw();
        assert!(
            rig.panel_text(PanelZone::SidebarArchiveHeader)
                .contains("▾ 归档 (0)")
        );
    }

    #[test]
    fn composer_mouse_drag_selection_copy_cut_paste_and_heatmap_alignment_work() {
        use crate::app::ComposerMenuAction;
        let mut rig = UiTestRig::new();
        rig.local_pending_reply = None;
        rig.sessions = vec![sess_item(
            "comp-sel-1",
            "输入选区与热力图对齐测试",
            "",
            "/tmp/ws_comp_sel",
            "2026-11-29 18:30:00",
        )];
        rig.selected_session = 0;
        rig.rebuild_sidebar_tree();
        rig.sync_active_session();

        // 1. Mouse drag-select inside composer_editor_rect (CJK + ASCII across multi-line)
        rig.input = InputBuffer::from_text("你好World\n第二行XY");
        rig.draw();
        let ed_rect = rig.panel(PanelZone::ComposerEditor);
        // Row 0: "你好World": '你'(0..2), '好'(2..4), 'W'(4..5), 'o'(5..6), 'r'(6..7), 'l'(7..8), 'd'(8..9)
        rig.click_at(ed_rect.x + 2 + 2, ed_rect.y);
        rig.drag_at(ed_rect.x + 2 + 7, ed_rect.y);
        rig.last_copied_text = Some("外部剪贴板文本".into());
        rig.up_at(ed_rect.x + 2 + 7, ed_rect.y);
        assert_eq!(rig.composer_selected_text().as_deref(), Some("好Wor"));
        // Releasing mouse button must NOT clobber clipboard so user can paste-replace immediately
        assert_eq!(rig.last_copied_text.as_deref(), Some("外部剪贴板文本"));

        rig.draw();
        let buf = rig.buf();
        assert_eq!(
            buf[(ed_rect.x + 2 + 2, ed_rect.y)].bg,
            rig.theme.selection_bg
        );
        assert_eq!(
            buf[(ed_rect.x + 2 + 6, ed_rect.y)].bg,
            rig.theme.selection_bg
        );
        assert_ne!(buf[(ed_rect.x + 2, ed_rect.y)].bg, rig.theme.selection_bg);

        // 2. Ctrl+C copies ONLY the selected substring; Event::Paste replaces selection
        rig.ctrl('c');
        assert_eq!(rig.last_copied_text.as_deref(), Some("好Wor"));
        handle_paste(&mut rig, "XYZ");
        assert_eq!(rig.input.text, "你XYZld\n第二行XY");
        assert!(rig.composer_selection.is_none());

        // 3. Ctrl+A selects all, Ctrl+V pastes from clipboard, Ctrl+X cuts selected when idle
        rig.ctrl('a');
        assert_eq!(
            rig.composer_selected_text().as_deref(),
            Some("你XYZld\n第二行XY")
        );
        rig.last_copied_text = Some("全新粘贴".into());
        rig.ctrl('v');
        assert_eq!(rig.input.text, "全新粘贴");

        rig.ctrl('a');
        rig.ctrl('x');
        assert_eq!(rig.last_copied_text.as_deref(), Some("全新粘贴"));
        assert!(rig.input.text.is_empty());

        // 4. Right-click inside composer opens ComposerContextMenu (pure labels, no leading symbols)
        rig.input = InputBuffer::from_text("待右键复制");
        rig.select_all_composer();
        rig.draw();
        let ed_rect = rig.panel(PanelZone::ComposerEditor);
        rig.right_click_at(ed_rect.x + 4, ed_rect.y);
        let copy_idx = match &rig.modal {
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Composer { items, .. },
                ..
            }) => {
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
        rig.draw();
        let menu_inner = rig.panel(PanelZone::ContextMenuItemsInner);
        rig.last_copied_text = None;
        rig.click_at(menu_inner.x + 2, menu_inner.y + copy_idx as u16);
        assert_eq!(rig.last_copied_text.as_deref(), Some("待右键复制"));

        // Backspace deletes active selection cleanly
        rig.select_all_composer();
        rig.press_key(KeyCode::Backspace);
        assert!(rig.input.text.is_empty());

        // 5. Heatmap weekday headers (`一..日`) and every `■` square share exact x columns!
        // Pin a completed historical month (`2026-01`) so the assertion is deterministic on days 1..=27 of any month.
        rig.token_usage
            .daily_totals
            .insert("2026-01-15".to_string(), 120_000);
        rig.heatmap_month = Some((2026, 1));
        rig.token_stats_tab = crate::app::TokenStatsTab::Heatmap;
        rig.draw();
        let stats_panel = rig.panel(PanelZone::TokenStatsPanel);
        let buf = rig.buf();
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

        let mut rig = UiTestRig::new();
        rig.local_pending_reply = None;
        rig.config_dir_override = Some(cfg_dir.clone());
        rig.builtin_skills_dir_override = Some(builtin_dir.clone());
        rig.workspace_path = ws_dir.to_string_lossy().to_string();

        rig.draw();

        // 1. Clicking `规则` opens two-pane GEMINI.md modal (left outline + right section content)
        rig.click_action(UiHitAction::TopConfig(TopConfigItem::Rules));
        assert!(matches!(
            rig.modal,
            ModalState::GlobalConfigDoc {
                item: crate::app::TopConfigItem::Rules,
                ..
            }
        ));
        assert!(rig.active_copy_toast().is_none());

        rig.draw();
        let right_pane = rig.panel(PanelZone::ModalRightPane);
        let screen_txt = rig.screen_text();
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
        rig.scroll_at(false, right_pane.x + 4, right_pane.y + 4);
        if let ModalState::GlobalConfigDoc { scroll, .. } = &rig.modal {
            assert!(*scroll > 0, "expected mouse wheel to scroll right pane");
        } else {
            panic!("expected GlobalConfigDoc");
        }

        // Clicking section 2 in left outline immediately shows section 2 content (`KDENLIVE_UNIQUE_MARKER`) without manual scrolling
        rig.click_action(UiHitAction::ModalLeftRow(1));
        rig.draw();
        let sec2_txt = rig.screen_text();
        assert!(sec2_txt.contains("第 2/3 节"));
        assert!(sec2_txt.contains("KDENLIVE_UNIQUE_MARKER"));

        // Clicking `[ 编辑 ]` sets edit toast, `[ 刷新 ]` reloads updated disk content
        rig.click_action(UiHitAction::ModalPrimary);
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("GEMINI.md"))
        );

        std::fs::write(
            cfg_dir.join("GEMINI.md"),
            "# Rules\n\n## 刷新后章节\n- 全新条款已生效。\n",
        )
        .unwrap();
        rig.click_action(UiHitAction::ModalSecondary);
        rig.draw();
        let refreshed_txt = rig.screen_text();
        assert!(refreshed_txt.contains("刷新后章节"));
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));

        // 2. Clicking `About Me` opens two-pane HUMAN.md modal -> click `语言偏好` jumps to right pane
        rig.click_action(UiHitAction::TopConfig(TopConfigItem::AboutMe));
        rig.draw();
        rig.click_action(UiHitAction::ModalLeftRow(1));
        rig.draw();
        let about_txt = rig.screen_text();
        assert!(about_txt.contains("About Me · HUMAN.md"));
        assert!(about_txt.contains("喜欢清晰排版"));
        assert!(about_txt.contains("[ 编辑 ]"));
        rig.click_action(UiHitAction::ModalCancel);
        assert!(matches!(rig.modal, ModalState::None));

        // 3. Clicking `技能` opens two-pane GitHub-repo-grouped SkillsCatalog modal
        rig.copy_toast = None;
        rig.click_action(UiHitAction::TopConfig(TopConfigItem::Skills));
        assert!(matches!(rig.modal, ModalState::SkillsCatalog { .. }));
        assert!(rig.active_copy_toast().is_none());

        rig.draw();
        let skills_txt = rig.screen_text();
        assert!(skills_txt.contains("来源仓库 / 分类"));
        assert!(skills_txt.contains("konlu/story-studio"));
        #[cfg(unix)]
        assert!(skills_txt.contains("EL4CTEO/blender-skills"));
        assert!(skills_txt.contains("[ 打开文件夹 ]"));

        // Switch to `第三方` tab and select `konlu/story-studio` in left repo pane -> right pane shows only `story-studio`
        rig.click_action(UiHitAction::SkillsTab(SkillsFilterTab::ThirdParty));
        rig.draw();

        let ModalState::SkillsCatalog {
            ref entries,
            active_tab,
            ..
        } = rig.modal
        else {
            panic!("expected SkillsCatalog");
        };
        let repo_groups = crate::app::compute_skill_repo_groups(entries, active_tab);
        let story_group_idx = repo_groups
            .iter()
            .position(|g| g.label == "konlu/story-studio")
            .expect("konlu/story-studio group");
        rig.click_action(UiHitAction::ModalLeftRow(story_group_idx));
        rig.draw();
        let right_only_txt = rig.screen_text();
        assert!(right_only_txt.contains("story-studio"));
        #[cfg(unix)]
        {
            // Right pane header & list show only `konlu/story-studio`, not `blender-core`
            assert!(!right_only_txt.contains("blender-core"));
        }

        // Clicking `[ 打开文件夹 ]` triggers folder open action toast
        rig.click_action(UiHitAction::ModalPrimary);
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("skills"))
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn outline_click_jumps_accurately_and_supports_editing_and_resetting_labels() {
        let mut rig = UiTestRig::new();

        let long_body = "对话回复文本用于制造充足的可滚动高度。\n\n".repeat(14);
        rig.messages = vec![
            test_msg(
                MessageRole::User,
                "2026-11-30 10:00:00",
                None,
                "原始第一轮提问",
            ),
            test_msg(
                MessageRole::Assistant,
                "2026-11-30 10:00:10",
                None,
                &(long_body.clone()),
            ),
            test_msg(
                MessageRole::User,
                "2026-11-30 10:05:00",
                None,
                "原始第二轮提问",
            ),
            test_msg(
                MessageRole::Assistant,
                "2026-11-30 10:05:10",
                None,
                "简短回复",
            ),
        ];
        rig.chat_cache.key = None;
        rig.draw();

        // 1. Click row 0 -> jumps to offset 0, highlights row 0, and exposes `[编辑]` button
        let ol_rect = rig.panel(PanelZone::OutlineInner);
        rig.click_at(ol_rect.x + 2, ol_rect.y);
        assert_eq!(rig.chat_scroll, 0);
        assert_eq!(rig.selected_outline_idx, Some(0));

        // 2. Click row 1 (even if clamped to chat_max_scroll) -> highlights row 1 cleanly!
        rig.click_at(ol_rect.x + 2, ol_rect.y + 1);
        assert_eq!(rig.selected_outline_idx, Some(1));
        rig.draw();
        let edit_btn = rig.rect_for(UiHitAction::OutlineEdit(1));

        // 3. Click inline `[编辑]` button -> opens EditOutlineItem modal, replace text, Enter saves
        rig.click_at(edit_btn.x + 1, edit_btn.y);
        assert!(matches!(
            rig.modal,
            ModalState::Prompt(PromptModalState {
                kind: PromptKind::EditOutlineItem { turn_idx: 1, .. },
                ..
            })
        ));
        if let ModalState::Prompt(PromptModalState {
            input,
            kind: PromptKind::EditOutlineItem { .. },
            ..
        }) = &mut rig.modal
        {
            input.text = "自定义大纲标题A".into();
            input.char_cursor = input.text.chars().count();
        }
        rig.press_key(KeyCode::Enter);
        assert!(matches!(rig.modal, ModalState::None));

        rig.draw();
        let ol_txt: String = (ol_rect.y..ol_rect.y + 2)
            .map(|y| {
                let mut s = String::new();
                let mut x = ol_rect.x;
                while x < ol_rect.right() {
                    let sym = rig.buf()[(x, y)].symbol();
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
        rig.right_click_at(ol_rect.x + 2, ol_rect.y + 1);
        assert!(matches!(
            rig.modal,
            ModalState::PopupMenu(PopupMenuState { kind: PopupMenuKind::Outline { turn_idx: 1, ref items, .. }, .. })
            if items.contains(&crate::app::OutlineMenuAction::Reset)
        ));
        if let ModalState::PopupMenu(PopupMenuState {
            kind: PopupMenuKind::Outline { ref items, .. },
            ..
        }) = rig.modal
        {
            let reset_pos = items
                .iter()
                .position(|a| *a == crate::app::OutlineMenuAction::Reset)
                .unwrap();
            let menu_inner = rig.hits.panel(PanelZone::ContextMenuItemsInner);
            assert!(menu_inner.is_none()); // Not rendered yet, press Down to select Reset
            for _ in 0..reset_pos {
                rig.press_key(KeyCode::Down);
            }
        }
        rig.press_key(KeyCode::Enter);
        rig.draw();
        assert_eq!(rig.custom_outline_label_for_active(1), None);
        assert_eq!(rig.chat_cache.outline[1].summary, "原始第二轮提问");
    }

    #[test]
    fn top_bar_window_controls_minimize_and_toggle_maximize_and_mcp_in_global_config() {
        let mut rig = UiTestRig::new();

        rig.draw();
        let cli_btn = rig.rect_for(UiHitAction::OpenCli);
        let min_btn = rig.rect_for(UiHitAction::WindowMinimize);
        let max_btn = rig.rect_for(UiHitAction::WindowToggleMaximize);
        let quit_btn = rig.rect_for(UiHitAction::OpenQuitConfirm);
        let settings_btn = rig.rect_for(UiHitAction::OpenSettings);
        assert!(
            cli_btn.x < min_btn.x
                && min_btn.x < max_btn.x
                && max_btn.x < quit_btn.x
                && cli_btn.y == quit_btn.y
        );
        assert_eq!(settings_btn.y, 41);

        let top_row = rig.row_text(min_btn.y);
        assert!(top_row.contains("[ CLI ]"));
        assert!(top_row.contains("[ \u{F05B0} ]"));
        assert!(top_row.contains("[ \u{F05AF} ]"));
        assert!(top_row.contains("[ \u{F05AD} ]"));
        assert!(!top_row.contains("[ MCP ]"));
        assert!(!top_row.contains("[ 设置 ]"));
        assert!(!top_row.contains("[ 最小化 ]"));
        assert!(!top_row.contains("[ 最大化 ]"));
        assert!(!top_row.contains("[ 关闭 ]"));

        let top_buf = rig.buf();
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

        let footer_row = rig.row_text(settings_btn.y);
        assert!(footer_row.trim_end().ends_with("\u{F013}"));
        assert!(!footer_row.contains("[ \u{F013} ]"));
        assert_eq!(settings_btn.width, 3);

        // Click minimize icon button
        rig.click_at(min_btn.x + 2, min_btn.y);
        assert_eq!(rig.last_window_action, Some("minimize"));
        assert_eq!(rig.window_action_seq, 1);

        // Click maximize icon button -> toggles maximized and updates label to restore icon
        rig.click_at(max_btn.x + 2, max_btn.y);
        assert!(rig.window_maximized);
        assert_eq!(rig.last_window_action, Some("toggle_maximize"));
        assert_eq!(rig.window_action_seq, 2);

        rig.on_terminal_resized(220, 60);
        assert_eq!(rig.window_dims.columns, 220);
        assert_eq!(rig.window_dims.lines, 60);

        rig.draw();
        let top_row_max = rig.row_text(max_btn.y);
        assert!(top_row_max.contains("[ \u{F05B2} ]"));
        assert!(!top_row_max.contains("[ \u{F05AF} ]"));

        let restore_btn = rig.rect_for(UiHitAction::WindowToggleMaximize);
        rig.click_at(restore_btn.x + 2, restore_btn.y);
        assert!(!rig.window_maximized);
        rig.draw();
        let top_row_restored = rig.row_text(restore_btn.y);
        assert!(top_row_restored.contains("[ \u{F05AF} ]"));

        // Clicking bracketless ` ⚙ ` gear button in bottom-right footer opens Settings modal
        rig.click_at(settings_btn.x + 1, settings_btn.y);
        assert!(matches!(rig.modal, ModalState::Settings { .. }));
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));

        // Clicking `MCP` in left-top `全局配置` opens McpPlaceholder modal
        rig.click_action(UiHitAction::TopConfig(TopConfigItem::Mcp));
        assert!(matches!(rig.modal, ModalState::McpPlaceholder));
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));
    }

    #[test]
    fn archive_virtual_folders_create_move_to_existing_or_new_rename_and_delete() {
        use crate::app::{
            ArchiveFolderMenuAction, ArchiveHeaderMenuAction, ArchiveMoveTarget, ArchiveTreeRow,
            MessageRole, SessionMenuAction,
        };
        let mut rig = UiTestRig::new().with_raw_sessions(vec![
            sess_item(
                "sess-a",
                "活跃主会话",
                "",
                "/tmp/ws-alpha",
                "2026-11-30 12:00:00",
            ),
            sess_item(
                "sess-b",
                "待归档会话B",
                "",
                "/tmp/ws-alpha",
                "2026-11-30 11:00:00",
            ),
            sess_item(
                "sess-c",
                "待归档会话C",
                "",
                "/tmp/ws-alpha",
                "2026-11-30 10:00:00",
            ),
        ]);
        rig.archive_collapsed = true;
        rig.rebuild_sidebar_tree();
        rig.messages = vec![test_msg(MessageRole::User, "12:00", None, "hi")];
        rig.draw();
        let sb = rig.panel(PanelZone::SidebarInner);

        // 1. Unarchived session right-click does NOT include `移动到...`
        rig.right_click_at(sb.x + 4, rig.sidebar_leaf_y(1));
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState { kind: PopupMenuKind::Session { items, .. }, .. })
            if !items.contains(&SessionMenuAction::MoveToArchiveFolder)
        ));
        rig.close_modal();

        // 2. Click `[+]` on archive header -> create `"项目归档"`
        rig.click_action(UiHitAction::ArchiveAddFolder);
        assert!(matches!(
            rig.modal,
            ModalState::Prompt(PromptModalState {
                kind: PromptKind::CreateArchiveFolder {
                    move_session_id: None,
                    ..
                },
                ..
            })
        ));
        rig.type_text("项目归档");
        rig.press_key(KeyCode::Enter);
        assert!(matches!(rig.modal, ModalState::None) && !rig.archive_collapsed);
        assert_eq!(rig.archive_folders, vec!["项目归档".to_string()]);
        assert!(rig.archive_tree_rows.iter().any(|r| matches!(
            r,
            ArchiveTreeRow::FolderHeader { folder_name, count: 0, .. } if folder_name == "项目归档"
        )));

        // 3. Right-click archive header -> opens ArchiveHeaderContextMenu
        rig.draw();
        let arch_hdr = rig.panel(PanelZone::SidebarArchiveHeader);
        rig.right_click_at(arch_hdr.x + 2, arch_hdr.y);
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState { kind: PopupMenuKind::ArchiveHeader { items, .. }, .. })
            if items.contains(&ArchiveHeaderMenuAction::CreateFolder)
        ));
        rig.close_modal();

        // 4. Archive sess-b and sess-c, then move sess-b -> `"项目归档"`
        assert!(rig.toggle_archive_session("sess-b") && rig.toggle_archive_session("sess-c"));
        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        rig.right_click_at(arch_list.x + 4, rig.archive_leaf_y(1));
        rig.click_session_menu(SessionMenuAction::MoveToArchiveFolder);
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::MoveArchiveSession { session_id, items, .. }, ..
            }) if session_id == "sess-b" && items.contains(&ArchiveMoveTarget::CreateNewFolder)
        ));
        rig.click_move_archive_menu(ArchiveMoveTarget::ExistingFolder("项目归档".into()));
        assert_eq!(
            rig.archived_session_folders
                .get("sess-b")
                .map(String::as_str),
            Some("项目归档")
        );

        // 5. Collapse and re-expand `项目归档` folder
        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        let folder_y = rig.archive_folder_y("项目归档");
        rig.click_at(arch_list.x + 3, folder_y);
        assert!(rig.collapsed_archive_folders.contains("项目归档"));
        assert!(
            !rig.archive_tree_rows
                .iter()
                .any(|r| matches!(r, ArchiveTreeRow::SessionLeaf { session_idx: 1, .. }))
        );
        rig.click_at(arch_list.x + 3, folder_y);
        assert!(!rig.collapsed_archive_folders.contains("项目归档"));
        assert!(rig.archive_tree_rows.iter().any(|r| matches!(
            r,
            ArchiveTreeRow::SessionLeaf { session_idx: 1, folder_name: Some(f), .. } if f == "项目归档"
        )));

        // 6. Move sess-c into a brand-new virtual folder `"重要客户"`
        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        rig.right_click_at(arch_list.x + 4, rig.archive_leaf_y(2));
        rig.click_session_menu(SessionMenuAction::MoveToArchiveFolder);
        rig.click_move_archive_menu(ArchiveMoveTarget::CreateNewFolder);
        assert!(matches!(
            &rig.modal,
            ModalState::Prompt(PromptModalState { kind: PromptKind::CreateArchiveFolder { move_session_id: Some(sid), .. }, .. })
            if sid == "sess-c"
        ));
        rig.type_text("重要客户");
        rig.press_key(KeyCode::Enter);
        assert_eq!(
            rig.archived_session_folders
                .get("sess-c")
                .map(String::as_str),
            Some("重要客户")
        );

        // 7. Move sess-b back to `归档根目录`
        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        rig.right_click_at(arch_list.x + 4, rig.archive_leaf_y(1));
        rig.click_session_menu(SessionMenuAction::MoveToArchiveFolder);
        rig.click_move_archive_menu(ArchiveMoveTarget::ArchiveRoot);
        assert!(!rig.archived_session_folders.contains_key("sess-b"));

        // 8. Rename `重要客户` -> `VIP客户`, then delete folder -> sess-c remains archived in root
        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        rig.right_click_at(arch_list.x + 3, rig.archive_folder_y("重要客户"));
        rig.click_archive_folder_menu(ArchiveFolderMenuAction::Rename);
        if let ModalState::Prompt(PromptModalState {
            input,
            kind: PromptKind::RenameArchiveFolder { .. },
            ..
        }) = &mut rig.modal
        {
            *input = InputBuffer::from_text("VIP客户");
        } else {
            panic!("expected RenameArchiveFolder");
        }
        rig.press_key(KeyCode::Enter);
        assert!(
            rig.archive_folders.contains(&"VIP客户".to_string())
                && !rig.archive_folders.contains(&"重要客户".to_string())
        );
        assert_eq!(
            rig.archived_session_folders
                .get("sess-c")
                .map(String::as_str),
            Some("VIP客户")
        );

        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        rig.right_click_at(arch_list.x + 3, rig.archive_folder_y("VIP客户"));
        rig.click_archive_folder_menu(ArchiveFolderMenuAction::Delete);
        assert!(!rig.archive_folders.contains(&"VIP客户".to_string()));
        assert!(
            rig.is_session_archived("sess-c")
                && !rig.archived_session_folders.contains_key("sess-c")
        );

        // 9. Moving into folder then unarchiving cleans up folder mapping
        assert!(rig.move_archived_session_to_folder("sess-c", Some("项目归档")));
        assert_eq!(
            rig.archived_session_folders
                .get("sess-c")
                .map(String::as_str),
            Some("项目归档")
        );
        assert!(!rig.toggle_archive_session("sess-c"));
        assert!(
            !rig.is_session_archived("sess-c")
                && !rig.archived_session_folders.contains_key("sess-c")
        );
    }

    #[test]
    fn archive_workspace_folder_consolidates_existing_archived_sessions_and_unarchives_cleanly() {
        use crate::app::{ArchiveFolderMenuAction, ArchiveTreeRow, WorkspaceMenuAction};

        let mut rig = UiTestRig::new().with_raw_sessions(vec![
            sess_item(
                "s-1",
                "Alpha活跃1",
                "",
                "/tmp/ws-alpha",
                "2026-12-19 12:00:00",
            ),
            sess_item(
                "s-2",
                "Alpha活跃2",
                "",
                "/tmp/ws-alpha",
                "2026-12-19 11:00:00",
            ),
            sess_item(
                "s-old",
                "Alpha旧归档",
                "",
                "/tmp/ws-alpha",
                "2026-12-18 09:00:00",
            ),
            sess_item(
                "s-beta",
                "Beta活跃",
                "",
                "/tmp/ws-beta",
                "2026-12-19 10:00:00",
            ),
        ]);
        rig.archived_ids.insert("s-old".into());
        rig.archive_collapsed = true;
        rig.toggle_pin_workspace("/tmp/ws-alpha");
        rig.rebuild_sidebar_tree();
        rig.draw();

        let pinned_r = rig.panel(PanelZone::PinnedInner);
        rig.right_click_at(pinned_r.x + 3, pinned_r.y);
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Workspace { workspace, items, .. },
                ..
            }) if workspace == "/tmp/ws-alpha" && items.contains(&WorkspaceMenuAction::ArchiveWorkspace)
        ));
        rig.click_workspace_menu(WorkspaceMenuAction::ArchiveWorkspace);

        assert!(!rig.is_workspace_pinned("/tmp/ws-alpha"));
        assert!(rig.pinned_tree_rows.is_empty());
        assert!(!rig.archive_collapsed);
        assert!(rig.archive_folders.contains(&"ws-alpha".to_string()));
        for sid in ["s-1", "s-2", "s-old"] {
            assert!(rig.is_session_archived(sid), "{sid} should be archived");
            assert_eq!(
                rig.archived_session_folders.get(sid).map(String::as_str),
                Some("ws-alpha")
            );
        }
        assert!(!rig.is_session_archived("s-beta"));
        assert!(rig.archive_tree_rows.iter().any(|r| matches!(
            r,
            ArchiveTreeRow::FolderHeader { folder_name, count: 3, collapsed: false, .. }
            if folder_name == "ws-alpha"
        )));
        assert!(!rig.archive_tree_rows.iter().any(|r| matches!(
            r,
            ArchiveTreeRow::SessionLeaf {
                folder_name: None,
                ..
            }
        )));

        rig.draw();
        let arch_list = rig.panel(PanelZone::SidebarArchiveList);
        rig.right_click_at(arch_list.x + 3, rig.archive_folder_y("ws-alpha"));
        rig.click_archive_folder_menu(ArchiveFolderMenuAction::UnarchiveAll);
        assert!(!rig.archive_folders.contains(&"ws-alpha".to_string()));
        for sid in ["s-1", "s-2", "s-old"] {
            assert!(!rig.is_session_archived(sid));
            assert!(!rig.archived_session_folders.contains_key(sid));
        }
    }

    #[test]
    fn agent_ask_question_modal_supports_single_multi_custom_background_queue_and_cancel() {
        use crate::sessions::AgentQuestionAnswer;
        use std::sync::mpsc;

        let mut rig = UiTestRig::new().with_raw_sessions(vec![
            sess_item(
                "sess-fg",
                "前台主会话",
                "",
                "/tmp/ws-ask",
                "2026-12-02 15:00:00",
            ),
            sess_item(
                "sess-bg",
                "后台并行会话",
                "",
                "/tmp/ws-ask",
                "2026-12-02 14:00:00",
            ),
        ]);
        let (ask_tx, ask_rx) = mpsc::channel();
        rig.attach_ask_question_rx(ask_rx);

        // 1. Background session question queues without interrupting foreground UI and shows `[?]` badge
        let bg_reply_rx = enqueue_question(
            &ask_tx,
            "req-bg",
            "sess-bg",
            &[("后台任务是否覆盖输出目录？", &["覆盖", "保留"], false)],
        );
        rig.poll_incoming_agent_questions();
        assert!(
            matches!(rig.modal, ModalState::None)
                && rig.has_pending_question_for_session("sess-bg")
        );

        rig.draw();
        let sb = rig.panel(PanelZone::SidebarInner);
        assert!(rig.row_slice(sb.x, sb.right(), sb.y + 2).contains("[?]"));

        // 2. Foreground multi-question opens modal immediately
        let fg_reply_rx = enqueue_question(
            &ask_tx,
            "req-fg",
            "sess-fg",
            &[
                ("请选择数据库引擎", &["SQLite", "PostgreSQL"], false),
                ("需要启用哪些特性？", &["全文检索", "审计日志"], true),
            ],
        );
        rig.poll_incoming_agent_questions();
        assert!(
            matches!(rig.modal, ModalState::AgentQuestion { ref session_key } if session_key == "sess-fg")
        );

        rig.draw();
        let opt2_rect = rig.rect_for(UiHitAction::AgentQuestionOption(1));
        rig.click_at(opt2_rect.x + 3, opt2_rect.y);
        rig.press_key(KeyCode::Enter);
        assert_eq!(rig.active_agent_question().unwrap().current_q, 1);

        rig.draw();
        rig.press_key(KeyCode::Char('1'));
        let custom_rect = rig
            .hits
            .registry
            .iter()
            .rev()
            .find_map(|e| matches!(e.action, UiHitAction::AgentQuestionOption(_)).then_some(e.rect))
            .expect("custom row");
        rig.click_at(custom_rect.x + 3, custom_rect.y);
        assert!(rig.active_agent_question().unwrap().editing_custom);
        rig.type_text("限流熔断");
        rig.press_key(KeyCode::Enter);

        assert!(
            matches!(rig.modal, ModalState::None)
                && !rig.has_pending_question_for_session("sess-fg")
        );
        let fg_resp = fg_reply_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(!fg_resp.cancelled);
        assert_eq!(
            fg_resp.answers,
            vec![
                AgentQuestionAnswer {
                    question: "请选择数据库引擎".into(),
                    selected: vec!["PostgreSQL".into()]
                },
                AgentQuestionAnswer {
                    question: "需要启用哪些特性？".into(),
                    selected: vec!["全文检索".into(), "限流熔断".into()]
                },
            ]
        );

        // 3. Switching to background session auto-opens its queued question; Esc cancels cleanly
        rig.select_session_index(1);
        assert!(
            matches!(rig.modal, ModalState::AgentQuestion { ref session_key } if session_key == "sess-bg")
        );
        rig.press_key(KeyCode::Esc);
        assert!(
            matches!(rig.modal, ModalState::None)
                && !rig.has_pending_question_for_session("sess-bg")
        );
        assert!(
            bg_reply_rx
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .cancelled
        );
    }

    #[test]
    fn footer_bracketless_gear_settings_button_width_click_and_active_invert_work() {
        let mut rig = UiTestRig::new();
        rig.logged_in_account = Some("dev@example.com".into());
        rig.draw();

        let settings_btn = rig.rect_for(UiHitAction::OpenSettings);
        assert_eq!(settings_btn.width, 3);
        assert_eq!(settings_btn.height, 1);

        let buf = rig.buf();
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
            rig.theme.accent_amber
        );
        assert_eq!(
            buf[(settings_btn.x + 1, settings_btn.y)].bg,
            rig.theme.bg_base
        );

        // Click opens Settings modal and active state inverts all 3 columns as one pill
        rig.click_at(settings_btn.x + 1, settings_btn.y);
        assert!(matches!(rig.modal, ModalState::Settings { .. }));

        rig.draw();
        let active_buf = rig.buf();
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
        use std::sync::mpsc;

        let mut rig = UiTestRig::new().with_raw_sessions(vec![
            sess_item(
                "s-ws1-old",
                "旧任务日志",
                "old log",
                "/tmp/ws-alpha",
                "2026-12-01 10:00:00",
            ),
            sess_item(
                "s-ws1-run",
                "修复流式抖动",
                "stream fix",
                "/tmp/ws-alpha",
                "2026-12-05 18:00:00",
            ),
            sess_item(
                "s-ws2-ask",
                "架构方案确认",
                "ask question",
                "/tmp/ws-secret",
                "2026-12-04 12:00:00",
            ),
            sess_item(
                "s-ws2-ext",
                "外部终端会话",
                "locked elsewhere",
                "/tmp/ws-secret",
                "2026-12-06 09:00:00",
            ),
            sess_item(
                "s-ws3-arch",
                "已归档会话",
                "archived",
                "/tmp/ws-gamma",
                "2026-12-06 09:30:00",
            ),
        ]);
        rig.archived_ids.insert("s-ws3-arch".into());
        rig.private_workspaces.insert("/tmp/ws-secret".into());
        rig.simulated_locked_sessions.insert("s-ws2-ext".into());
        rig.rebuild_sidebar_tree();
        rig.draw();

        let s_btn = rig.rect_for(UiHitAction::ToggleSidebarSearch);
        let a_btn = rig.rect_for(UiHitAction::OpenAddWorkspace);
        let f_btn = rig.rect_for(UiHitAction::OpenSidebarFilterMenu);
        let fold_btn = rig.rect_for(UiHitAction::ToggleAllWorkspaces);
        assert!(s_btn.y == a_btn.y && a_btn.y == f_btn.y && f_btn.y == fold_btn.y);
        assert!(
            s_btn.right() <= a_btn.x && a_btn.right() <= f_btn.x && f_btn.right() <= fold_btn.x
        );
        let hdr = rig.row_slice(0, 38, f_btn.y);
        for icon in ["[🔍]", "[+]", "[\u{F0232}]", "[\u{F0236}]"] {
            assert!(hdr.contains(icon), "hdr={hdr}");
        }

        rig.click_action(UiHitAction::OpenSidebarFilterMenu);
        assert!(matches!(
            rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                selected: 0,
                kind: PopupMenuKind::SidebarFilter,
                ..
            })
        ));
        rig.draw();
        for k in ["会话筛选", "✓ 全部", "正在工作 (0)", "最近活跃 (4)"] {
            rig.assert_contains(k);
        }
        rig.press_key(KeyCode::Esc);
        assert!(matches!(rig.modal, ModalState::None));

        rig.click_action(UiHitAction::OpenSidebarFilterMenu);
        rig.press_key(KeyCode::Down);
        rig.press_key(KeyCode::Enter);
        assert_eq!(rig.sidebar_filter, SidebarSessionFilter::Working);
        assert!(rig.sidebar_tree_rows.is_empty());

        rig.draw();
        rig.assert_contains("暂无正在工作的会话");
        rig.assert_contains("[显示全部]");
        rig.click_action(UiHitAction::ClearSidebarFilter);
        assert_eq!(rig.sidebar_filter, SidebarSessionFilter::All);

        let _turn_tx = rig.inject_mock_active_turn("s-ws1-run", "fix streaming");
        let (ask_tx, ask_rx) = mpsc::channel();
        rig.attach_ask_question_rx(ask_rx);
        let _q_rx = enqueue_question(
            &ask_tx,
            "req-filter",
            "s-ws2-ask",
            &[("选择方案", &["A", "B"], false)],
        );
        rig.poll_incoming_agent_questions();

        rig.draw();
        rig.click_action(UiHitAction::OpenSidebarFilterMenu);
        rig.click_popup_row(1);
        assert_eq!(rig.sidebar_filter, SidebarSessionFilter::Working);
        assert_eq!(rig.sidebar_tree_rows.len(), 2);
        assert!(matches!(
            rig.sidebar_tree_rows[0],
            SidebarTreeRow::FlatSession { session_idx: 2, .. }
        ));
        assert!(matches!(
            rig.sidebar_tree_rows[1],
            SidebarTreeRow::FlatSession { session_idx: 1, .. }
        ));

        rig.draw();
        let work_buf = rig.buf();
        let f_btn = rig.rect_for(UiHitAction::OpenSidebarFilterMenu);
        let fold_btn = rig.rect_for(UiHitAction::ToggleAllWorkspaces);
        let clear_btn = rig.rect_for(UiHitAction::ClearSidebarFilter);
        assert_eq!(work_buf[(f_btn.x + 1, f_btn.y)].bg, rig.theme.accent_brand);
        assert_eq!(
            work_buf[(fold_btn.x + 1, fold_btn.y)].fg,
            rig.theme.fg_muted
        );
        let banner = row_line(work_buf, clear_btn.y, 38);
        assert!(banner.contains("筛选: 正在工作 (2)") && banner.contains("[×]"));

        rig.set_sidebar_filter(SidebarSessionFilter::RecentlyActive);
        let flat_ids: Vec<&str> = rig
            .sidebar_tree_rows
            .iter()
            .map(|r| match r {
                SidebarTreeRow::FlatSession { session_idx, .. } => {
                    rig.sessions[*session_idx].id.as_str()
                }
                other => panic!("expected FlatSession, got {other:?}"),
            })
            .collect();
        assert_eq!(
            flat_ids,
            ["s-ws2-ext", "s-ws1-run", "s-ws2-ask", "s-ws1-old"]
        );
        assert!(
            matches!(&rig.sidebar_tree_rows[0], SidebarTreeRow::FlatSession { workspace_badge, .. } if workspace_badge == "*********")
        );
        assert!(
            matches!(&rig.sidebar_tree_rows[1], SidebarTreeRow::FlatSession { workspace_badge, .. } if workspace_badge == "ws-alpha")
        );

        rig.draw();
        rig.click_action(UiHitAction::ToggleAllWorkspaces);
        assert!(rig.collapsed_workspaces.is_empty());

        let sb = rig.panel(PanelZone::SidebarInner);
        assert!(rig.row_slice(0, 38, sb.y + 1).contains("ws-alpha"));
        rig.click_at(sb.x + 4, sb.y + 1);
        assert_eq!(rig.active_session().unwrap().id, "s-ws1-run");

        rig.right_click_at(sb.x + 4, sb.y + 3);
        assert!(matches!(
            rig.modal,
            ModalState::PopupMenu(PopupMenuState { kind: PopupMenuKind::Session { ref session_id, .. }, .. }) if session_id == "s-ws1-old"
        ));
        rig.close_modal();

        rig.step_session(1);
        assert_eq!(rig.active_session().unwrap().id, "s-ws2-ask");
        rig.close_modal();
        rig.step_session(1);
        assert_eq!(rig.active_session().unwrap().id, "s-ws1-old");

        rig.sidebar_search_query = InputBuffer::from_text("流式");
        rig.rebuild_sidebar_tree();
        assert_eq!(rig.sidebar_tree_rows.len(), 1);
        assert!(matches!(
            rig.sidebar_tree_rows[0],
            SidebarTreeRow::FlatSession { session_idx: 1, .. }
        ));
        rig.draw();
        rig.click_action(UiHitAction::ClearSidebarFilter);
        assert_eq!(
            (rig.sidebar_filter, rig.sidebar_search_query.text.as_str()),
            (SidebarSessionFilter::All, "流式")
        );

        rig.clear_sidebar_search();
        for i in 0..30 {
            rig.sessions.push(sess_item(
                &format!("s-extra-{i:02}"),
                &format!("额外会话 {i:02}"),
                "",
                "/tmp/ws-alpha",
                &format!("2026-11-{:02} 10:00:00", (i % 28) + 1),
            ));
        }
        rig.set_sidebar_filter(SidebarSessionFilter::RecentlyActive);
        rig.draw();
        let sb = rig.panel(PanelZone::SidebarInner);
        rig.scroll_at(false, sb.x + 4, sb.y + 1);
        rig.draw();
        assert!(rig.sidebar_scroll_offset > 0);
    }

    #[test]
    fn center_chat_top_border_renders_waiting_working_idle_status_and_truncates_long_title_with_toast()
     {
        use ratatui::style::Modifier;
        use std::sync::mpsc;

        let mut rig = UiTestRig::new().with_raw_sessions(vec![sess_item(
            "s-chat-status",
            "常规会话",
            "",
            "/tmp/ws-chat",
            "2026-12-06 09:00:00",
        )]);
        rig.transcript_pending = false;
        rig.demo_anim = false;
        rig.local_pending_reply = None;

        rig.draw();
        let chat_inner = rig.panel(PanelZone::ChatInner);
        let top_y = chat_inner.y.saturating_sub(1);
        assert!(rig.row_text(top_y).contains("常规会话  · Idle "));
        let idle_x = (chat_inner.x..chat_inner.right())
            .find(|&x| rig.buf()[(x, top_y)].symbol() == "·")
            .unwrap();
        assert_eq!(rig.buf()[(idle_x, top_y)].fg, rig.theme.fg_muted);

        let _turn_tx = rig.inject_mock_active_turn("s-chat-status", "run work");
        rig.draw();
        let top_row = rig.row_text(top_y);
        assert!(top_row.contains("Working ") && !top_row.contains("· Idle"));
        let w_x = (chat_inner.x..chat_inner.right())
            .find(|&x| rig.buf()[(x, top_y)].symbol() == "W")
            .unwrap();
        assert_eq!(rig.buf()[(w_x, top_y)].fg, rig.theme.accent_brand);
        assert!(rig.buf()[(w_x, top_y)].modifier.contains(Modifier::BOLD));

        let (ask_tx, ask_rx) = mpsc::channel();
        rig.attach_ask_question_rx(ask_rx);
        let _r_rx = enqueue_question(
            &ask_tx,
            "req-status",
            "s-chat-status",
            &[("确认部署？", &["是", "否"], false)],
        );
        rig.poll_incoming_agent_questions();
        rig.modal = ModalState::None;

        rig.draw();
        let top_row = rig.row_text(top_y);
        assert!(top_row.contains("● Waiting ") && !top_row.contains("Working"));
        let dot_x = (chat_inner.x..chat_inner.right())
            .find(|&x| rig.buf()[(x, top_y)].symbol() == "●")
            .unwrap();
        assert_eq!(rig.buf()[(dot_x, top_y)].fg, rig.theme.accent_amber);
        assert!(rig.buf()[(dot_x, top_y)].modifier.contains(Modifier::BOLD));

        rig.sessions[0].title =
            "这是一个非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常长的会话标题用来验证防碰撞截断".into();
        let toast_str = " ✓ 复制全文（256 字符） ";
        rig.copy_toast = Some((
            std::time::Instant::now() + Duration::from_secs(5),
            toast_str.into(),
        ));
        rig.draw();
        let top_row = rig.row_text(top_y);
        assert!(top_row.contains("…  ● Waiting ") && top_row.contains(toast_str));
    }

    #[test]
    fn warm_pool_chip_icon_resident_filter_and_release_worker_context_menu_work() {
        use crate::app::SessionMenuAction;
        use std::sync::mpsc;

        let mut rig = UiTestRig::new().with_raw_sessions(vec![
            sess_item(
                "s-cold",
                "冷历史会话",
                "cold",
                "/tmp/ws-alpha",
                "2026-12-06 08:00:00",
            ),
            sess_item(
                "s-pool-old",
                "旧热池会话",
                "pool old",
                "/tmp/ws-alpha",
                "2026-12-03 10:00:00",
            ),
            sess_item(
                "s-pool-new",
                "新热池超长标题检验右对齐",
                "pool new",
                "/tmp/ws-beta",
                "2026-12-05 10:00:00",
            ),
            sess_item(
                "s-running",
                "运行中任务",
                "running",
                "/tmp/ws-beta",
                "2026-12-01 10:00:00",
            ),
            sess_item(
                "s-question",
                "待确认提问",
                "ask",
                "/tmp/ws-gamma",
                "2026-12-02 10:00:00",
            ),
            sess_item(
                "s-archived",
                "已归档热池",
                "archived",
                "/tmp/ws-gamma",
                "2026-12-06 09:00:00",
            ),
        ]);
        rig.transcript_pending = false;
        rig.demo_anim = false;
        rig.local_pending_reply = None;
        rig.archived_ids.insert("s-archived".into());
        for id in ["s-pool-old", "s-pool-new", "s-running", "s-question"] {
            rig.resident_pool_session_ids.insert(id.into());
        }
        let _turn_tx = rig.inject_mock_active_turn("s-running", "do work");
        let (ask_tx, ask_rx) = mpsc::channel();
        rig.attach_ask_question_rx(ask_rx);
        let _q_rx = enqueue_question(
            &ask_tx,
            "req-res",
            "s-question",
            &[("是否继续", &["是", "否"], false)],
        );
        rig.poll_incoming_agent_questions();
        rig.rebuild_sidebar_tree();

        rig.draw();
        let sb = rig.panel(PanelZone::SidebarInner);
        assert!(
            !rig.row_slice(0, 38, rig.sidebar_leaf_y(0))
                .contains('\u{F035B}')
        );
        let pool_old_y = rig.sidebar_leaf_y(1);
        assert!(rig.row_slice(0, 38, pool_old_y).contains("\u{F035B} "));
        let chip_x = (sb.x..sb.right())
            .find(|&x| rig.buf()[(x, pool_old_y)].symbol() == "\u{F035B}")
            .unwrap();
        assert_eq!(rig.buf()[(chip_x, pool_old_y)].fg, rig.theme.accent_soft);
        assert!(
            !rig.row_slice(0, 38, rig.sidebar_leaf_y(3))
                .contains('\u{F035B}')
        );
        let question_row = rig.row_slice(0, 38, rig.sidebar_leaf_y(4));
        assert!(question_row.contains("[?] ") && !question_row.contains('\u{F035B}'));

        rig.click_action(UiHitAction::OpenSidebarFilterMenu);
        rig.draw();
        for k in ["✓ 全部", "正在工作 (2)", "内存常驻 (4)", "最近活跃 (5)"] {
            rig.assert_contains(k);
        }
        assert_eq!(rig.panel(PanelZone::ContextMenuItemsInner).height, 4);
        rig.click_popup_row(2);
        assert_eq!(rig.sidebar_filter, SidebarSessionFilter::Resident);

        let res_ids: Vec<&str> = rig
            .sidebar_tree_rows
            .iter()
            .map(|r| match r {
                SidebarTreeRow::FlatSession { session_idx, .. } => {
                    rig.sessions[*session_idx].id.as_str()
                }
                other => panic!("expected FlatSession, got {other:?}"),
            })
            .collect();
        assert_eq!(
            res_ids,
            ["s-question", "s-running", "s-pool-new", "s-pool-old"]
        );

        rig.draw();
        let clear_btn = rig.rect_for(UiHitAction::ClearSidebarFilter);
        let banner = rig.row_slice(0, 38, clear_btn.y);
        assert!(banner.contains("筛选: 内存常驻 (4)") && banner.contains("[×]"));
        let fold_btn = rig.rect_for(UiHitAction::ToggleAllWorkspaces);
        assert_eq!(
            rig.buf()[(fold_btn.x + 1, fold_btn.y)].fg,
            rig.theme.fg_muted
        );
        rig.click_action(UiHitAction::ToggleAllWorkspaces);
        assert!(rig.collapsed_workspaces.is_empty());

        let sb = rig.panel(PanelZone::SidebarInner);
        let pool_new_flat_row = rig.row_slice(0, 38, sb.y + 2);
        assert!(
            pool_new_flat_row.contains("\u{F035B} ")
                && pool_new_flat_row.contains("ws-beta")
                && pool_new_flat_row.ends_with('│')
        );

        for idx in [0, 3] {
            rig.open_session_context_menu(idx, 6, 6);
            assert!(matches!(
                &rig.modal,
                ModalState::PopupMenu(PopupMenuState { kind: PopupMenuKind::Session { items, .. }, .. })
                if !items.contains(&SessionMenuAction::ReleaseWorker)
            ));
            rig.close_modal();
        }

        rig.right_click_at(sb.x + 4, sb.y + 2);
        assert_eq!(SessionMenuAction::ReleaseWorker.label(), "释放内存进程");
        rig.click_session_menu(SessionMenuAction::ReleaseWorker);
        assert!(!rig.is_session_in_memory_pool("s-pool-new") && rig.sidebar_tree_rows.len() == 3);
        assert!(rig.sessions.iter().any(|s| s.id == "s-pool-new"));
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("已释放内存进程"))
        );

        assert!(rig.is_session_in_memory_pool("s-pool-old"));
        rig.toggle_archive_session("s-pool-old");
        assert!(!rig.is_session_in_memory_pool("s-pool-old"));

        rig.cancel_all_active_turns();
        rig.cancel_pending_question_for_session("s-question");
        rig.set_sidebar_filter(SidebarSessionFilter::Resident);
        assert!(rig.sidebar_tree_rows.is_empty());

        rig.draw();
        rig.assert_contains("暂无常驻内存的会话");
        rig.assert_contains("[显示全部]");
        rig.click_action(UiHitAction::ClearSidebarFilter);
        assert_eq!(rig.sidebar_filter, SidebarSessionFilter::All);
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
        let mut rig = UiTestRig::new();
        rig.sessions = vec![
            sess_item(
                "sess-alpha",
                "Alpha",
                "hello alpha",
                "/tmp/ws",
                "2026-12-06 12:00",
            ),
            sess_item(
                "sess-beta",
                "Beta",
                "hello beta",
                "/tmp/ws",
                "2026-12-06 11:00",
            ),
        ];
        rig.selected_session = 0;
        rig.messages = vec![test_msg(
            app::MessageRole::Assistant,
            "2026-12-06 12:00",
            None,
            "UNIQUE_ALPHA_BODY",
        )];
        rig.invalidate_chat_cache();
        rig.draw();
        let frame1 = rig.screen_text();
        assert!(frame1.contains("UNIQUE_ALPHA_BODY"));

        // Swap index 0 to a different session_id with identical message count WITHOUT calling invalidate_chat_cache()
        rig.sessions.swap(0, 1);
        rig.messages = vec![test_msg(
            app::MessageRole::Assistant,
            "2026-12-06 11:00",
            None,
            "UNIQUE_BETA_BODY",
        )];
        rig.draw();
        let frame2 = rig.screen_text();
        assert!(
            frame2.contains("UNIQUE_BETA_BODY") && !frame2.contains("UNIQUE_ALPHA_BODY"),
            "ChatRenderCache must auto-invalidate when session_id changes at same index"
        );

        // Mutate last message content length in place WITHOUT invalidating cache manually
        rig.messages[0].content.push_str(" STREAM_DELTA_42");
        rig.draw();
        let frame3 = rig.screen_text();
        assert!(
            frame3.contains("STREAM_DELTA_42"),
            "ChatRenderCache must auto-invalidate when last message length grows"
        );

        // Toggling private mode must also invalidate cached key automatically
        let prev_key = rig.chat_cache.key.clone();
        rig.private_session_ids.insert("sess-beta".into());
        rig.draw();
        assert_ne!(rig.chat_cache.key, prev_key);
    }

    #[test]
    fn concurrent_same_session_ask_questions_queue_fifo_and_cancel_drains_all() {
        let mut rig = UiTestRig::new().with_sessions(&[("sess-ask-fifo", "Ask FIFO", "/tmp/ws")]);
        let sid = rig.active_session().unwrap().id.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        rig.attach_ask_question_rx(rx);

        let reply_rx1 = enqueue_question(
            &tx,
            "req-1",
            &sid,
            &[("问题一：选择方案？", &["方案 A", "方案 B"], false)],
        );
        let reply_rx2 = enqueue_question(
            &tx,
            "req-2",
            &sid,
            &[("问题二：确认发布？", &["立刻发布", "稍后"], false)],
        );

        rig.poll_incoming_agent_questions();
        assert_eq!(rig.pending_question_count_for_session(&sid), 2);
        assert!(reply_rx1.try_recv().is_err());
        assert!(
            matches!(&rig.modal, app::ModalState::AgentQuestion { session_key } if session_key == &sid)
        );
        rig.draw();
        rig.assert_contains("(+1 待答)");
        rig.assert_contains("问题一：选择方案？");

        assert!(rig.agent_question_confirm_or_advance());
        let resp1 = reply_rx1.try_recv().expect("Q1 reply delivered");
        assert!(!resp1.cancelled && resp1.answers[0].selected == ["方案 A"]);
        assert_eq!(rig.pending_question_count_for_session(&sid), 1);
        assert!(
            matches!(&rig.modal, app::ModalState::AgentQuestion { session_key } if session_key == &sid)
        );

        rig.draw();
        rig.assert_contains("问题二：确认发布？");

        assert!(rig.agent_question_confirm_or_advance());
        let resp2 = reply_rx2.try_recv().expect("Q2 reply delivered");
        assert!(!resp2.cancelled && resp2.answers[0].selected == ["立刻发布"]);
        assert_eq!(rig.pending_question_count_for_session(&sid), 0);
        assert!(matches!(rig.modal, app::ModalState::None));

        let c_rx1 = enqueue_question(&tx, "req-3", &sid, &[("问题 req-3", &["是"], false)]);
        let c_rx2 = enqueue_question(&tx, "req-4", &sid, &[("问题 req-4", &["是"], false)]);
        rig.poll_incoming_agent_questions();
        assert_eq!(rig.pending_question_count_for_session(&sid), 2);
        rig.cancel_pending_question_for_session(&sid);
        assert_eq!(rig.pending_question_count_for_session(&sid), 0);
        assert!(matches!(rig.modal, app::ModalState::None));
        assert!(c_rx1.try_recv().unwrap().cancelled && c_rx2.try_recv().unwrap().cancelled);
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
        let mut rig = UiTestRig::new();
        rig.btw_drawer = Some(app::BtwDrawerState {
            question: "测试".into(),
            model_label: "Gemini".into(),
            answer: Some("回答正文".into()),
            error: None,
            opened_at: std::time::Instant::now(),
            scroll: 0,
            max_scroll: 0,
        });
        rig.draw();
        let buf = rig.buf();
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
        let mut rig = UiTestRig::new();
        rig.left_bottom_tab = app::LeftBottomTab::FxRates;

        for inverted in [false, true] {
            rig.fx_inverted = inverted;
            rig.draw();
            let buf = rig.buf();

            // 1. ExchangeRates panel body rows must contain zero CJK ideographs
            let fx_rect = rig.panel(PanelZone::TodoPanel);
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
            if let Some(comp) = rig.hits.panel(PanelZone::Composer) {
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
        let mut rig = UiTestRig::new();
        rig.sessions = vec![sess_item(
            "sess-70k",
            "Long Chat 70k",
            "",
            "/tmp/ws-70k",
            "2026-12-06 12:00",
        )];
        rig.selected_session = 0;
        rig.messages = vec![test_msg(
            app::MessageRole::Assistant,
            "2026-12-06 12:00",
            None,
            "placeholder",
        )];
        rig.auto_follow_chat = true;
        // First draw captures exact inner width & ChatCacheKey
        rig.draw();
        let key = rig.chat_cache.key.clone().expect("cache key populated");

        // Inject 70,000 pre-wrapped lines directly into the cache to test > u16::MAX virtualization
        let mut lines: Vec<ratatui::text::Line<'static>> = Vec::with_capacity(70_000);
        for i in 0..70_000usize {
            if i == 69_995 {
                lines.push(ratatui::text::Line::from("DEEP_LINE_70000_SENTINEL"));
            } else {
                lines.push(ratatui::text::Line::from("row"));
            }
        }
        rig.chat_cache.lines = std::sync::Arc::from(lines);
        rig.chat_cache.wrapped_height = 70_000;
        rig.chat_cache.key = Some(key);

        rig.draw();
        assert!(
            rig.chat_max_scroll > u16::MAX as usize,
            "expected chat_max_scroll > u16::MAX, got {}",
            rig.chat_max_scroll
        );
        assert_eq!(rig.chat_scroll, rig.chat_max_scroll);

        let screen = rig.screen_text();
        assert!(
            screen.contains("DEEP_LINE_70000_SENTINEL"),
            "virtualized viewport must render lines beyond 65,535"
        );
    }

    #[test]
    fn input_buffer_zwj_emoji_and_combining_grapheme_editing_works() {
        let family = "👨‍👩‍👧‍👦";
        let flag = "🇨🇳";
        let accented = "e\u{0301}";
        let mut buf = InputBuffer::from_text(&format!("A{family}{accented}{flag}Z"));

        // Move left across 'Z' -> flag -> accented -> family -> 'A'
        buf.move_left();
        let pos_before_z = buf.char_cursor;
        buf.move_left();
        let pos_before_flag = buf.char_cursor;
        assert_eq!(pos_before_z - pos_before_flag, 2);

        // Delete forward removes the entire 2-codepoint flag cluster atomically
        buf.delete();
        assert_eq!(buf.text, format!("A{family}{accented}Z"));

        // Backspace removes the combining accent + base 'e' atomically
        buf.backspace();
        assert_eq!(buf.text, format!("A{family}Z"));

        // Backspace again removes the entire 7-codepoint ZWJ family emoji atomically!
        buf.backspace();
        assert_eq!(buf.text, "AZ");

        // Move right reaches end cleanly
        buf.move_right();
        assert_eq!(buf.char_cursor, buf.char_len());
    }

    #[test]
    fn hit_registry_z_order_resolves_topmost_layer_cleanly() {
        let mut hits = app::HitZones::default();
        let shared = Rect::new(10, 5, 10, 2);
        hits.register(HitLayer::Base, shared, UiHitAction::ToggleSidebarSearch);
        hits.register(HitLayer::Base, shared, UiHitAction::OpenAddWorkspace);
        assert_eq!(hits.hit_test(12, 5), Some(UiHitAction::OpenAddWorkspace));

        // Higher Z-order layer (Drawer > Base, Chrome > Drawer) always wins regardless of order
        hits.register(HitLayer::Drawer, shared, UiHitAction::BtwClose);
        hits.register(HitLayer::Base, shared, UiHitAction::FxRefresh);
        assert_eq!(hits.hit_test(12, 5), Some(UiHitAction::BtwClose));

        hits.register(HitLayer::Chrome, shared, UiHitAction::OpenQuitConfirm);
        assert_eq!(hits.hit_test(12, 5), Some(UiHitAction::OpenQuitConfirm));
        assert_eq!(
            hits.hit_test_at_min_layer(12, 5, HitLayer::Chrome),
            Some(UiHitAction::OpenQuitConfirm)
        );
        assert_eq!(hits.hit_test(0, 0), None);
    }

    #[test]
    fn phase4_hermetic_runtime_and_json_store_descriptors_work() {
        // 1. Compile-time Hermetic boundary in cfg(test): never touch ~/.gemini or live agy
        assert!(crate::runtime::antigravity_cli_dir().is_none());
        assert!(crate::runtime::antigravity_config_dir().is_none());
        let mut rig = UiTestRig::new();
        use crate::runtime::RuntimePort;
        assert!(!rig.app.runtime.is_live());

        // Exercise UiTestRig helpers cleanly (type, ctrl, click_rect, right_click_rect, screen_text)
        rig.draw();
        rig.type_str("hello");
        assert_eq!(rig.app.input.text, "hello");
        rig.ctrl('a');
        rig.key(KeyCode::Backspace);
        assert!(rig.app.input.text.is_empty());
        if let Some(sb) = rig.app.hits.panel(PanelZone::SidebarInner) {
            rig.right_click_rect(Rect::new(sb.x, sb.y, 1, 1));
            rig.key(KeyCode::Esc);
        }
        if let Some(settings_btn) = rig.app.hits.rect_for(UiHitAction::OpenSettings) {
            rig.click_rect(settings_btn);
            rig.draw();
            assert!(rig.screen_text().contains("设置"));
            rig.key(KeyCode::Esc);
        }

        // 2. Table-driven JsonStore<T> & JsonStringSetStore atomic round-trip + corrupt handling
        let tmp_dir = std::env::temp_dir().join(format!(
            "ratatui_phase4_json_store_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let dims_path = crate::runtime::WINDOW_SIZE_STORE.path_in_dir(&tmp_dir);
        assert!(
            crate::runtime::WINDOW_SIZE_STORE
                .read_from_path(&dims_path)
                .is_none()
        );
        let dims = crate::domain::WindowDimensions::clamped(180, 50);
        crate::runtime::WINDOW_SIZE_STORE
            .write_to_path(&dims_path, &dims)
            .unwrap();
        assert_eq!(
            crate::runtime::WINDOW_SIZE_STORE.read_from_path(&dims_path),
            Some(dims)
        );

        let pins_path = tmp_dir.join(crate::runtime::PINNED_SESSIONS_STORE.filename);
        let pins = crate::domain::PinnedStore {
            sessions: std::collections::BTreeSet::from(["sess-z".into(), "sess-a".into()]),
            workspaces: std::collections::BTreeSet::from(["/tmp/ws-z".into(), "/tmp/ws-a".into()]),
        };
        crate::runtime::PINNED_SESSIONS_STORE
            .write_to_path(&pins_path, &pins)
            .unwrap();
        let raw_pins = std::fs::read_to_string(&pins_path).unwrap();
        assert!(
            raw_pins.find("sess-a").unwrap() < raw_pins.find("sess-z").unwrap()
                && raw_pins.find("/tmp/ws-a").unwrap() < raw_pins.find("/tmp/ws-z").unwrap(),
            "PinnedStore must sort entries deterministically"
        );
        assert_eq!(
            crate::runtime::PINNED_SESSIONS_STORE.read_from_path(&pins_path),
            pins
        );

        // Corrupt JSON gracefully falls back to None/empty without panic or temp leak
        let corrupt_path = tmp_dir.join("corrupt.json");
        crate::runtime::atomic_write_bytes(&corrupt_path, b"{not-json").unwrap();
        assert!(
            crate::runtime::WINDOW_SIZE_STORE
                .read_from_path(&corrupt_path)
                .is_none()
        );
        assert!(
            crate::runtime::PINNED_SESSIONS_STORE
                .read_from_path(&corrupt_path)
                .is_empty()
        );
        let leftovers: Vec<_> = std::fs::read_dir(&tmp_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "no stray .tmp files left behind");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn lint_no_persist_bool_threading_in_state() {
        let state_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("state");
        let mut rs_files = Vec::new();
        collect_rs_files_recursively(&state_root, &mut rs_files);
        assert!(!rs_files.is_empty());

        let mut violations = Vec::new();
        for file in &rs_files {
            let content = std::fs::read_to_string(file).unwrap();
            for (line_no, line) in prod_lines_before_mod_tests(&content) {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                if line.contains("persist: bool")
                    || line.contains("_with_persistence")
                    || line.contains("live_backend")
                {
                    violations.push(format!("{}:{}: {}", file.display(), line_no, trimmed));
                }
            }
        }
        assert!(
            violations.is_empty(),
            "src/state/ must route side effects via RuntimePort without `persist: bool` or `live_backend`:
{}",
            violations.join("\n")
        );
    }

    #[test]
    fn pinned_store_reads_legacy_array_and_roundtrips_v2_atomically() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "rt_pinned_store_compat_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let path = tmp_dir.join(crate::runtime::PINNED_SESSIONS_STORE.filename);

        crate::runtime::atomic_write_bytes(&path, br#"["s2", " s1 ", "  ", "s2"]"#).unwrap();
        let legacy = crate::runtime::PINNED_SESSIONS_STORE.read_from_path(&path);
        assert_eq!(
            legacy,
            crate::domain::PinnedStore {
                sessions: std::collections::BTreeSet::from(["s1".into(), "s2".into()]),
                workspaces: std::collections::BTreeSet::new(),
            }
        );

        let v2 = crate::domain::PinnedStore {
            sessions: std::collections::BTreeSet::from([" s1 ".into(), "".into()]),
            workspaces: std::collections::BTreeSet::from([" /tmp/ws-a ".into()]),
        };
        crate::runtime::PINNED_SESSIONS_STORE
            .write_to_path(&path, &v2)
            .unwrap();
        let loaded = crate::runtime::PINNED_SESSIONS_STORE.read_from_path(&path);
        assert_eq!(
            loaded,
            crate::domain::PinnedStore {
                sessions: std::collections::BTreeSet::from(["s1".into()]),
                workspaces: std::collections::BTreeSet::from(["/tmp/ws-a".into()]),
            }
        );
        let leftovers = std::fs::read_dir(&tmp_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn pinned_sidebar_section_hidden_when_empty_and_exclusive_dual_mode_pinning_works() {
        let mut rig = UiTestRig::new().with_raw_sessions(vec![
            sess_item(
                "s-a1",
                "Alpha 第一条",
                "a1",
                "/tmp/ws-alpha",
                "2026-12-07 10:00:00",
            ),
            sess_item(
                "s-a2",
                "Alpha 第二条",
                "a2",
                "/tmp/ws-alpha",
                "2026-12-07 09:00:00",
            ),
            sess_item(
                "s-b1",
                "Beta 唯一",
                "b1",
                "/tmp/ws-beta",
                "2026-12-07 08:00:00",
            ),
        ]);

        // 1. Empty pinned state: hidden completely (`置顶(` absent and no PinnedInner panel)
        rig.draw();
        let left_txt = (0..42)
            .map(|y| rig.row_slice(0, 38, y))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !left_txt.contains("置顶("),
            "empty pinned section must hide:\n{left_txt}"
        );
        assert!(rig.hits.panel(PanelZone::PinnedInner).is_none());

        // 2. Context menus expose dual-mode pin options
        rig.open_session_context_menu(0, 6, 6);
        match &rig.modal {
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Session { items, .. },
                ..
            }) => {
                assert!(items.contains(&app::SessionMenuAction::TogglePinSession(false)));
                assert!(items.contains(&app::SessionMenuAction::TogglePinWorkspace(false)));
            }
            other => panic!("expected SessionContextMenu, got {other:?}"),
        }
        rig.click_session_menu(app::SessionMenuAction::TogglePinSession(false));

        // Workspace header context menu includes TogglePin
        rig.open_workspace_context_menu("/tmp/ws-beta".into(), "ws-beta".into(), 6, 6);
        match &rig.modal {
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Workspace { items, .. },
                ..
            }) => {
                assert!(items.contains(&app::WorkspaceMenuAction::TogglePin(false)));
            }
            other => panic!("expected WorkspaceContextMenu, got {other:?}"),
        }
        rig.close_modal();

        // 3. `置顶(1)` renders between 全局配置 & 会话( with exclusive move-out (zero duplication)
        rig.draw();
        let cfg_y = (0..42)
            .find(|&y| rig.row_slice(0, 38, y).contains("全局配置"))
            .unwrap();
        let pin_y = (0..42)
            .find(|&y| rig.row_slice(0, 38, y).contains("置顶(1)"))
            .unwrap();
        let sess_y = (0..42)
            .find(|&y| rig.row_slice(0, 38, y).contains("会话(3)"))
            .unwrap();
        assert!(cfg_y < pin_y && pin_y < sess_y);

        let pin_inner = rig.panel(PanelZone::PinnedInner);
        let pin_txt = rig.panel_text(PanelZone::PinnedInner);
        assert!(
            pin_txt.contains("Alpha 第一条")
                && pin_txt.contains("📌")
                && pin_txt.contains("ws-alpha"),
            "pin_txt={pin_txt:?}, rows={:?}",
            rig.pinned_tree_rows
        );
        assert!(
            !rig.panel_text(PanelZone::SidebarInner)
                .contains("Alpha 第一条")
        );
        assert_eq!(pin_inner.y, pin_y + 1);

        // Unpin `s-a1` -> `置顶(` hides again
        assert!(!rig.toggle_pin_session("s-a1"));
        rig.draw();
        assert!(rig.hits.panel(PanelZone::PinnedInner).is_none());

        // 4. Pin folder via session context menu `"置顶所在文件夹"` -> default collapsed `▸ ws-alpha (2)`
        rig.open_session_context_menu(0, 6, 6);
        rig.click_session_menu(app::SessionMenuAction::TogglePinWorkspace(false));
        rig.draw();
        assert!(rig.row_slice(0, 38, pin_y).contains("置顶(1)"));
        let pin_txt = rig.panel_text(PanelZone::PinnedInner);
        assert!(pin_txt.contains("▸ ws-alpha (2)"), "pin_txt={pin_txt}");
        assert!(!pin_txt.contains("Alpha 第一条"));
        assert!(!rig.panel_text(PanelZone::SidebarInner).contains("ws-alpha"));

        // Click pinned folder header -> expands showing 2 leaves; click leaf 1 -> switches active session; click header -> collapses
        let pr = rig.panel(PanelZone::PinnedInner);
        rig.click_at(pr.x + 2, pr.y);
        rig.draw();
        let exp_txt = rig.panel_text(PanelZone::PinnedInner);
        assert!(exp_txt.contains("▾ ws-alpha (2)"), "exp_txt={exp_txt}");
        assert!(exp_txt.contains("Alpha 第一条") && exp_txt.contains("Alpha 第二条"));

        let s_a2_row = rig
            .pinned_tree_rows
            .iter()
            .position(|r| matches!(r, app::PinnedTreeRow::WorkspaceSessionLeaf { session_idx, .. } if rig.sessions[*session_idx].id == "s-a2"))
            .unwrap();
        let pr = rig.panel(PanelZone::PinnedInner);
        rig.click_at(pr.x + 4, pr.y + s_a2_row as u16);
        assert_eq!(rig.active_session().unwrap().id, "s-a2");

        rig.click_at(pr.x + 2, pr.y);
        assert!(!rig.expanded_pinned_workspaces.contains("/tmp/ws-alpha"));

        // 5. Individually pin `s-a1` inside pinned folder `/tmp/ws-alpha`: no duplicate inside expanded folder (`count == 1`)
        assert!(rig.toggle_pin_session("s-a1"));
        rig.toggle_pinned_workspace_expand("/tmp/ws-alpha");
        rig.draw();
        let no_dup_txt = rig.panel_text(PanelZone::PinnedInner);
        assert_eq!(
            no_dup_txt.matches("Alpha 第一条").count(),
            1,
            "no_dup_txt={no_dup_txt}"
        );
        assert!(
            no_dup_txt.contains("▾ ws-alpha (1)"),
            "no_dup_txt={no_dup_txt}"
        );

        // 6. Pin remaining `/tmp/ws-beta` -> lower `会话(3)` shows `"所有会话均已置顶"`
        assert!(rig.toggle_pin_workspace("/tmp/ws-beta"));
        rig.draw();
        let sb_empty = rig.panel_text(PanelZone::SidebarInner);
        assert!(sb_empty.contains("所有会话均已置顶"), "sb_empty={sb_empty}");
    }

    #[test]
    fn pinned_section_filter_search_collapse_archive_and_unpin_synergy_work() {
        let mut sessions = vec![
            sess_item(
                "s-pin1",
                "置顶主题 Alpha",
                "alpha",
                "/tmp/ws-a",
                "2026-12-07 10:00:00",
            ),
            sess_item(
                "s-pin2",
                "文件夹任务 Beta",
                "beta",
                "/tmp/ws-b",
                "2026-12-07 09:30:00",
            ),
            sess_item(
                "s-norm",
                "普通会话 Gamma",
                "gamma",
                "/tmp/ws-c",
                "2026-12-07 09:00:00",
            ),
            sess_item(
                "s-arch",
                "已归档会话 Delta",
                "delta",
                "/tmp/ws-c",
                "2026-12-07 08:30:00",
            ),
        ];
        for i in 0..8 {
            sessions.push(sess_item(
                &format!("s-extra-{i}"),
                &format!("额外置顶 {i}"),
                "extra",
                "/tmp/ws-d",
                &format!("2026-12-06 10:0{i}:00"),
            ));
        }
        let mut rig = UiTestRig::new().with_raw_sessions(sessions);
        rig.archived_ids.insert("s-arch".into());
        rig.pinned_ids.insert("s-pin1".into());
        rig.pinned_workspaces.insert("/tmp/ws-b".into());
        rig.rebuild_sidebar_tree();

        // 1. `RecentlyActive` & keyword search never omit pinned items
        rig.set_sidebar_filter(app::SidebarSessionFilter::RecentlyActive);
        assert!(
            rig.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::FlatSession { session_idx, .. } if rig.sessions[*session_idx].id == "s-pin1"))
                && rig.sidebar_tree_rows.iter().any(|r| matches!(r, SidebarTreeRow::FlatSession { session_idx, .. } if rig.sessions[*session_idx].id == "s-pin2"))
        );
        rig.set_sidebar_filter(app::SidebarSessionFilter::All);
        rig.sidebar_search_query = InputBuffer::from_text("Beta");
        rig.rebuild_sidebar_tree();
        assert!(
            rig.sidebar_tree_rows
                .iter()
                .any(|r| matches!(r, SidebarTreeRow::SessionLeaf { session_idx, .. } if rig.sessions[*session_idx].id == "s-pin2"))
        );
        rig.clear_sidebar_search();

        // 2. Collapse & expand entire `置顶(N)` panel via half-width `[▾]`/`[▸]` button
        rig.draw();
        let fold_r = rig.rect_for(UiHitAction::TogglePinnedSection);
        assert_eq!(
            rig.row_slice(fold_r.x, fold_r.right(), fold_r.y),
            "[\u{25BE}]"
        );
        rig.click_at(fold_r.x + 1, fold_r.y);
        assert!(rig.pinned_section_collapsed);
        rig.draw();
        let fold_r = rig.rect_for(UiHitAction::TogglePinnedSection);
        assert_eq!(
            rig.row_slice(fold_r.x, fold_r.right(), fold_r.y),
            "[\u{25B8}]"
        );
        rig.click_at(fold_r.x + 1, fold_r.y);
        assert!(!rig.pinned_section_collapsed);

        // 3. Mouse wheel over `PinnedInner` scrolls pinned section independently without changing `sidebar_scroll_offset`
        for i in 0..8 {
            rig.pinned_ids.insert(format!("s-extra-{i}"));
        }
        rig.rebuild_sidebar_tree();
        rig.draw();
        let pr = rig.panel(PanelZone::PinnedInner);
        assert!(rig.pinned_tree_rows.len() > pr.height as usize);
        let prev_sb_off = rig.sidebar_scroll_offset;
        rig.scroll_at(false, pr.x + 2, pr.y + 1);
        assert!(rig.pinned_scroll_offset > 0);
        assert_eq!(rig.sidebar_scroll_offset, prev_sb_off);

        // Remove extra pins to keep visual order clean for next checks
        for i in 0..8 {
            rig.pinned_ids.remove(&format!("s-extra-{i}"));
        }
        rig.pinned_scroll_offset = 0;
        rig.rebuild_sidebar_tree();

        // 4. `Alt+Down` (`step_session`) steps seamlessly from `置顶` into `会话`
        rig.select_session_index(0); // s-pin1
        rig.toggle_pinned_workspace_expand("/tmp/ws-b"); // s-pin2 visible
        rig.step_session(1);
        assert_eq!(rig.active_session().unwrap().id, "s-pin2");
        rig.step_session(1);
        assert_eq!(rig.active_session().unwrap().id, "s-norm");

        // 5. Archiving a pinned session unpins it; pinning an archived session unarchives & pins it
        assert!(rig.toggle_archive_session("s-pin1"));
        assert!(!rig.is_session_pinned("s-pin1") && rig.is_session_archived("s-pin1"));
        let arch_idx = rig.sessions.iter().position(|s| s.id == "s-arch").unwrap();
        rig.open_session_context_menu(arch_idx, 6, 6);
        rig.click_session_menu(app::SessionMenuAction::TogglePinSession(false));
        assert!(rig.is_session_pinned("s-arch") && !rig.is_session_archived("s-arch"));

        // 6. Right-click inside `置顶(N)` to unpin returns items to `会话` and auto-hides `置顶`
        rig.draw();
        let pr = rig.panel(PanelZone::PinnedInner);
        // Row 0 is `s-arch` (PinnedSession); right-click -> 取消置顶会话
        rig.right_click_at(pr.x + 4, pr.y);
        rig.click_session_menu(app::SessionMenuAction::TogglePinSession(true));
        assert!(!rig.is_session_pinned("s-arch"));

        // Collapse pinned folder if needed and right-click inside `置顶` to unpin workspace
        rig.draw();
        let pr = rig.panel(PanelZone::PinnedInner);
        rig.right_click_at(pr.x + 4, pr.y);
        match &rig.modal {
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Workspace { .. },
                ..
            }) => rig.click_workspace_menu(app::WorkspaceMenuAction::TogglePin(true)),
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Session { .. },
                ..
            }) => rig.click_session_menu(app::SessionMenuAction::TogglePinWorkspace(true)),
            other => panic!("expected context menu in PinnedInner, got {other:?}"),
        }
        assert_eq!(rig.pinned_item_count(), 0);
        rig.draw();
        assert!(rig.hits.panel(PanelZone::PinnedInner).is_none());
        assert!(rig.panel_text(PanelZone::SidebarInner).contains("ws-b"));
    }

    #[test]
    fn global_privacy_eye_icon_click_masks_ui_blocks_search_and_preserves_manual_privacy() {
        let mut rig = UiTestRig::sized(160, 44).with_raw_sessions(vec![
            sess_item(
                "s-pub",
                "公开项目Alpha",
                "公开摘要",
                "/tmp/ws-alpha",
                "2026-12-09 10:00:00",
            ),
            sess_item(
                "s-man",
                "手动私密Beta",
                "手动摘要",
                "/tmp/ws-beta",
                "2026-12-09 09:00:00",
            ),
        ]);
        rig.logged_in_account = Some("secret.user@example.com".into());
        rig.private_session_ids.insert("s-man".into());
        rig.rebuild_sidebar_tree();
        assert!(!rig.global_privacy);

        rig.draw();
        let eye_btn = rig.rect_for(UiHitAction::ToggleGlobalPrivacy);
        let gear_btn = rig.rect_for(UiHitAction::OpenSettings);
        assert_eq!(eye_btn.width, 3);
        assert_eq!(eye_btn.height, 1);
        assert_eq!(eye_btn.y, gear_btn.y);
        assert_eq!(eye_btn.right(), gear_btn.x);

        let buf = rig.buf();
        let footer = row_line(buf, eye_btn.y, 160);
        assert!(
            footer
                .trim_end()
                .ends_with("secret.user@example.com  \u{F06E}  \u{F013}"),
            "footer={footer}"
        );
        assert_eq!(buf[(eye_btn.x + 1, eye_btn.y)].symbol(), "\u{F06E}");
        for dx in 0..3u16 {
            let cell = &buf[(eye_btn.x + dx, eye_btn.y)];
            assert_eq!(cell.bg, rig.theme.bg_base);
            assert_eq!(cell.fg, rig.theme.fg_secondary);
        }

        rig.click_at(eye_btn.x + 1, eye_btn.y);
        assert!(rig.global_privacy);
        rig.draw();
        let buf_on = rig.buf();
        let footer_on = row_line(buf_on, eye_btn.y, 160);
        assert!(!footer_on.contains("secret.user@example.com"));
        let masked_email = "*".repeat("secret.user@example.com".chars().count());
        assert!(
            footer_on
                .trim_end()
                .ends_with(&format!("{masked_email}  \u{F070}  \u{F013}")),
            "footer_on={footer_on}"
        );
        assert_eq!(buf_on[(eye_btn.x + 1, eye_btn.y)].symbol(), "\u{F070}");
        for dx in 0..3u16 {
            let cell = &buf_on[(eye_btn.x + dx, eye_btn.y)];
            assert_eq!(cell.bg, rig.theme.bg_base);
            assert_eq!(cell.fg, rig.theme.fg_secondary);
        }

        let sb_on = rig.panel_text(PanelZone::SidebarInner);
        assert!(!sb_on.contains("公开项目Alpha"));
        assert!(!sb_on.contains("ws-alpha"));
        assert!(!sb_on.contains("ws-beta"));
        assert_eq!(
            rig.active_session_title(),
            "*".repeat("公开项目Alpha".chars().count())
        );

        rig.sidebar_search_active = true;
        rig.sidebar_search_query = app::InputBuffer::from_text("Alpha");
        rig.rebuild_sidebar_tree();
        assert!(rig.sidebar_tree_rows.is_empty());
        rig.clear_sidebar_search();

        rig.click_at(eye_btn.x + 1, eye_btn.y);
        assert!(!rig.global_privacy);
        rig.draw();
        let buf_off = rig.buf();
        let footer_off = row_line(buf_off, eye_btn.y, 160);
        assert!(
            footer_off
                .trim_end()
                .ends_with("secret.user@example.com  \u{F06E}  \u{F013}"),
            "footer_off={footer_off}"
        );
        let sb_off = rig.panel_text(PanelZone::SidebarInner);
        assert!(sb_off.contains("公开项目Alpha"));
        assert!(sb_off.contains("ws-alpha"));
        assert!(!sb_off.contains("手动私密Beta"));
        assert!(rig.is_session_id_private("s-man"));
        assert!(!rig.is_session_id_private("s-pub"));

        rig.resize(28, 24);
        rig.draw();
        let narrow_eye = rig.rect_for(UiHitAction::ToggleGlobalPrivacy);
        let narrow_gear = rig.rect_for(UiHitAction::OpenSettings);
        assert_eq!(narrow_eye.right(), narrow_gear.x);
        let narrow_footer = row_line(rig.buf(), narrow_eye.y, 28);
        assert!(!narrow_footer.contains("secret.user"));
        assert!(narrow_footer.contains("\u{F06E}  \u{F013}"));
    }

    #[test]
    fn slash_privacy_command_variants_and_help_copy_work() {
        let mut rig = UiTestRig::new();
        assert!(!rig.global_privacy);

        rig.input = app::InputBuffer::from_text("/privacy");
        rig.submit_input();
        assert!(rig.global_privacy);

        rig.input = app::InputBuffer::from_text("/privacy off");
        rig.submit_input();
        assert!(!rig.global_privacy);

        rig.input = app::InputBuffer::from_text("/privacy on");
        rig.submit_input();
        assert!(rig.global_privacy);

        rig.input = app::InputBuffer::from_text("/privacy 关");
        rig.submit_input();
        assert!(!rig.global_privacy);

        rig.input = app::InputBuffer::from_text("/privacy 开");
        rig.submit_input();
        assert!(rig.global_privacy);

        rig.input = app::InputBuffer::from_text("/privacy invalid-arg");
        rig.submit_input();
        assert!(rig.global_privacy);
        assert!(
            rig.active_copy_toast()
                .is_some_and(|t| t.contains("/privacy [on|off]"))
        );

        rig.input = app::InputBuffer::from_text("/help");
        rig.submit_input();
        assert!(
            rig.messages
                .last()
                .is_some_and(|m| m.content.contains("/privacy [on|off]"))
        );
    }

    #[test]
    fn right_click_session_and_workspace_toggle_private_work_under_global_privacy() {
        let mut rig = UiTestRig::sized(160, 44).with_raw_sessions(vec![
            sess_item(
                "s-pub",
                "公开项目Alpha",
                "公开摘要",
                "/tmp/ws-alpha",
                "2026-12-09 10:00:00",
            ),
            sess_item(
                "s-man",
                "手动私密Beta",
                "手动摘要",
                "/tmp/ws-beta",
                "2026-12-09 09:00:00",
            ),
        ]);
        rig.private_session_ids.insert("s-man".into());
        rig.set_global_privacy(true);
        rig.draw();

        let sb = rig.panel(PanelZone::SidebarInner);
        rig.right_click_at(sb.x + 5, rig.sidebar_leaf_y(0));
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Session { session_id, items, .. },
                ..
            }) if session_id == "s-pub"
                && items.contains(&app::SessionMenuAction::TogglePrivate(true))
                && !items.contains(&app::SessionMenuAction::TogglePrivate(false))
        ));

        rig.click_session_menu(app::SessionMenuAction::TogglePrivate(true));
        rig.draw();
        assert!(!rig.is_session_id_private("s-pub"));
        assert_eq!(rig.active_session_title(), "公开项目Alpha");
        assert!(
            rig.panel_text(PanelZone::SidebarInner)
                .contains("公开项目Alpha")
        );
        assert!(rig.is_session_id_private("s-man"));

        rig.right_click_at(sb.x + 5, rig.sidebar_leaf_y(0));
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Session { session_id, items, .. },
                ..
            }) if session_id == "s-pub"
                && items.contains(&app::SessionMenuAction::TogglePrivate(false))
        ));
        rig.click_session_menu(app::SessionMenuAction::TogglePrivate(false));
        rig.draw();
        assert!(rig.is_session_id_private("s-pub"));
        assert!(
            !rig.panel_text(PanelZone::SidebarInner)
                .contains("公开项目Alpha")
        );

        rig.right_click_at(sb.x + 4, sb.y);
        assert!(matches!(
            &rig.modal,
            ModalState::PopupMenu(PopupMenuState {
                kind: PopupMenuKind::Workspace { workspace, items, .. },
                ..
            }) if workspace == "/tmp/ws-alpha"
                && items.contains(&app::WorkspaceMenuAction::TogglePrivate(true))
        ));
        rig.click_workspace_menu(app::WorkspaceMenuAction::TogglePrivate(true));
        rig.draw();
        assert!(!rig.is_workspace_private("/tmp/ws-alpha"));
        assert!(!rig.is_session_id_private("s-pub"));
        let sb_ws_open = rig.panel_text(PanelZone::SidebarInner);
        assert!(sb_ws_open.contains("ws-alpha") && sb_ws_open.contains("公开项目Alpha"));
        assert!(rig.is_workspace_private("/tmp/ws-beta"));

        rig.right_click_at(sb.x + 4, sb.y);
        rig.click_workspace_menu(app::WorkspaceMenuAction::TogglePrivate(false));
        rig.draw();
        assert!(rig.is_workspace_private("/tmp/ws-alpha"));
        assert!(rig.is_session_id_private("s-pub"));

        rig.set_global_privacy(false);
        assert!(!rig.is_session_id_private("s-pub"));
        assert!(rig.is_session_id_private("s-man"));
        assert!(!rig.is_workspace_private("/tmp/ws-alpha"));
    }

    #[test]
    fn clear_command_preserves_history_appends_divider_resets_context_and_is_idempotent() {
        use crate::domain::CLEAR_MEMORY_DIVIDER_TEXT;
        let mut rig = UiTestRig::new().with_raw_sessions(vec![sess_item(
            "sess-clear-1",
            "记忆清理测试",
            "摘要",
            "/tmp/ws-clear",
            "2026-12-18 12:00:00",
        )]);
        rig.messages = vec![
            crate::app::ChatMessage {
                role: crate::app::MessageRole::User,
                timestamp: "12:00".into(),
                content: "历史用户消息".into(),
                thinking: None,
            },
            crate::app::ChatMessage {
                role: crate::app::MessageRole::Assistant,
                timestamp: "12:00".into(),
                content: "历史助手回复".into(),
                thinking: None,
            },
        ];
        rig.context_tokens = 18_500;
        rig.input = InputBuffer::from_text("/btw 临时侧问");
        rig.submit_input();
        assert!(rig.btw_drawer.is_some());

        rig.input = InputBuffer::from_text("/clear");
        rig.submit_input();

        assert_eq!(rig.context_tokens, 0);
        assert!(rig.btw_drawer.is_none());
        assert!(
            rig.session_segments
                .is_awaiting_fresh_context("sess-clear-1")
        );
        assert!(rig.messages.iter().any(|m| m.content == "历史用户消息"));
        assert!(rig.messages.iter().any(|m| m.content == "历史助手回复"));
        assert_eq!(
            rig.messages
                .iter()
                .filter(|m| m.content == CLEAR_MEMORY_DIVIDER_TEXT)
                .count(),
            1
        );

        let count_after_first = rig.messages.len();
        rig.input = InputBuffer::from_text("/clear");
        rig.submit_input();
        assert_eq!(rig.messages.len(), count_after_first);
        assert_eq!(
            rig.messages
                .iter()
                .filter(|m| m.content == CLEAR_MEMORY_DIVIDER_TEXT)
                .count(),
            1
        );
    }

    #[test]
    fn agy_160_slash_interceptions_logout_confirm_and_btw_cancel_on_session_switch() {
        let mut rig = UiTestRig::new().with_raw_sessions(vec![
            sess_item(
                "sess-160-a",
                "主会话A",
                "摘要A",
                "/tmp/ws-160-a",
                "2026-12-18 12:00:00",
            ),
            sess_item(
                "sess-160-b",
                "主会话B",
                "摘要B",
                "/tmp/ws-160-b",
                "2026-12-18 11:00:00",
            ),
        ]);
        rig.logged_in_account = Some("tester@example.com".into());

        for cmd in [
            "/fork",
            "/rewind",
            "/projects",
            "/statusline",
            "/title 新标题",
            "/voice",
            "/record",
            "/credentials",
            "/feedback",
        ] {
            let before = rig.messages.len();
            rig.input = InputBuffer::from_text(cmd);
            rig.submit_input();
            assert!(!rig.is_waiting_response(), "{cmd} must not spawn agy turn");
            assert!(
                rig.messages.len() == before + 1,
                "{cmd} should emit local guidance message"
            );
        }

        let before_rc = rig.messages.len();
        rig.input = InputBuffer::from_text("/remote-control status");
        rig.submit_input();
        assert!(!rig.is_waiting_response());
        assert_eq!(rig.messages.len(), before_rc + 1);
        assert!(
            rig.messages
                .last()
                .is_some_and(|m| m.content.contains("remote-control status"))
        );

        // In-flight `/btw` is cancelled when switching sessions
        rig.input = InputBuffer::from_text("/btw 切会话前侧问");
        rig.submit_input();
        assert!(rig.btw_drawer.is_some());
        rig.select_session_index(1);
        assert!(rig.btw_drawer.is_none());

        // `/logout` opens confirmation modal, and confirming clears account + closes `/btw`
        rig.input = InputBuffer::from_text("/btw 登出前侧问");
        rig.submit_input();
        assert!(rig.btw_drawer.is_some());
        rig.input = InputBuffer::from_text("/logout");
        rig.submit_input();
        assert!(matches!(
            rig.modal,
            ModalState::Confirm(crate::app::ConfirmKind::Logout)
        ));
        rig.draw();
        rig.press_key(KeyCode::Enter);
        assert!(matches!(rig.modal, ModalState::None));
        assert!(rig.logged_in_account.is_none());
        assert!(rig.btw_drawer.is_none());
        assert!(!rig.quota.has_any_bucket());
    }
}
