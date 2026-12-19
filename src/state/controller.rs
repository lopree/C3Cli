use crate::state::{
    App, ConfirmKind, HitLayer, InputBuffer, LeftBottomTab, ModalState, PanelZone, PopupMenuKind,
    SettingsTab, TokenStatsTab, UiHitAction,
};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

pub fn handle_paste(app: &mut App, pasted: &str) {
    let single = |buf: &mut InputBuffer| {
        for ch in pasted.chars().filter(|c| *c != '\r' && *c != '\n') {
            buf.insert_char(ch);
        }
    };
    match &mut app.modal {
        ModalState::Prompt(p) => {
            single(&mut p.input);
            p.error = None;
        }
        ModalState::FilePicker { filter, .. } => {
            single(filter);
            app.update_file_picker_filter();
        }
        ModalState::AgentQuestion { .. } => {
            if let Some(pq) = app.active_agent_question_mut()
                && pq.editing_custom
                && let Some(buf) = pq.custom_inputs.get_mut(pq.current_q)
            {
                single(buf);
            } else {
                return;
            }
        }
        ModalState::None if app.sidebar_search_active => {
            single(&mut app.sidebar_search_query);
            app.rebuild_sidebar_tree();
        }
        ModalState::None => return app.paste_into_composer(pasted),
        _ => return,
    }
    app.note_user_input();
}

pub fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    let (x, y) = (mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::ScrollUp => handle_mouse_scroll(app, x, y, -1),
        MouseEventKind::ScrollDown => handle_mouse_scroll(app, x, y, 1),
        MouseEventKind::Down(MouseButton::Right) => handle_right_click(app, x, y),
        MouseEventKind::Drag(MouseButton::Left) => handle_left_drag(app, x, y),
        MouseEventKind::Up(MouseButton::Left) => handle_left_up(app),
        MouseEventKind::Down(MouseButton::Left) if matches!(app.modal, ModalState::None) => {
            handle_main_left_click(app, x, y);
        }
        MouseEventKind::Down(MouseButton::Left) => handle_modal_left_click(app, x, y),
        _ => {}
    }
}

#[inline]
fn panel_hit(app: &App, zone: PanelZone, x: u16, y: u16) -> Option<Rect> {
    app.hits
        .panel(zone)
        .filter(|r| rect_contains(Some(*r), x, y))
}

fn drag_main_scrollbar(app: &mut App, zone: PanelZone, sb: Rect, y: u16) {
    match zone {
        PanelZone::TokenStatsScrollbar => {
            app.token_stats_scrollbar_dragging = true;
            app.set_token_stats_scroll_from_scrollbar(sb, y);
        }
        PanelZone::OutlineScrollbar => {
            app.outline_scrollbar_dragging = true;
            app.set_outline_scroll_from_scrollbar(sb, y, sb.height as usize);
        }
        PanelZone::TodoScrollbar => {
            app.todo_scrollbar_dragging = true;
            app.set_todo_scroll_from_scrollbar(sb, y);
        }
        PanelZone::BtwScrollbar => {
            app.btw_scrollbar_dragging = true;
            app.set_btw_scroll_from_scrollbar(sb, y);
        }
        _ => {}
    }
}

fn handle_mouse_scroll(app: &mut App, x: u16, y: u16, dir: isize) {
    if matches!(app.modal, ModalState::None) {
        if panel_hit(app, PanelZone::SlashPopup, x, y).is_some() {
            let _ = app.step_slash_selection(dir);
        } else if panel_hit(app, PanelZone::TokenStatsPanel, x, y).is_some() {
            if app.token_stats_tab == TokenStatsTab::Heatmap {
                app.step_heatmap_month(dir);
            } else {
                app.scroll_token_stats(dir * 2);
            }
        } else if panel_hit(app, PanelZone::BtwDrawer, x, y).is_some() {
            app.scroll_btw((dir * 2) as i16);
        } else if let Some(r) = panel_hit(app, PanelZone::OutlineInner, x, y) {
            app.scroll_outline(dir * 2, r.height as usize);
        } else if let Some(r) = panel_hit(app, PanelZone::FilesInner, x, y) {
            app.scroll_files(dir * 2, r.height as usize);
        } else if panel_hit(app, PanelZone::TodoPanel, x, y).is_some() {
            app.scroll_todo(dir * 2);
        } else if let Some(r) = panel_hit(app, PanelZone::SidebarArchiveList, x, y) {
            app.scroll_archive(dir * 2, r.height as usize);
        } else if let Some(r) = panel_hit(app, PanelZone::PinnedInner, x, y) {
            app.scroll_pinned(dir * 2, r.height as usize);
        } else if let Some(r) = panel_hit(app, PanelZone::SidebarInner, x, y) {
            app.scroll_sidebar(dir * 2, r.height as usize);
        } else {
            app.scroll_chat(dir * 3);
        }
        return;
    }
    if matches!(app.modal, ModalState::FilePicker { .. })
        && panel_hit(app, PanelZone::FilePickerArea, x, y).is_some()
    {
        let h = app
            .hits
            .panel(PanelZone::FilePickerListInner)
            .map_or(10, |r| r.height as usize);
        return app.step_file_picker(dir, h);
    }
    if panel_hit(app, PanelZone::CenterModal, x, y).is_none() {
        return;
    }
    let in_left = panel_hit(app, PanelZone::ModalLeftPane, x, y).is_some();
    match &app.modal {
        ModalState::Settings {
            tab: SettingsTab::Font,
            ..
        } => app.step_settings_font_family(dir),
        ModalState::Settings {
            tab: SettingsTab::Theme,
            ..
        } => app.step_settings_theme(dir),
        ModalState::Settings {
            tab: SettingsTab::Help,
            ..
        } => app.scroll_help((dir * 2) as i16),
        ModalState::GlobalConfigDoc { .. } if in_left => app.step_doc_outline_section(dir),
        ModalState::SkillsCatalog { .. } if in_left => app.step_skills_group(dir),
        ModalState::GlobalConfigDoc { .. } | ModalState::SkillsCatalog { .. } => {
            app.scroll_active_modal(dir * 2);
        }
        ModalState::Btw => app.scroll_btw((dir * 2) as i16),
        _ => {}
    }
}

fn handle_right_click(app: &mut App, x: u16, y: u16) {
    if !matches!(app.modal, ModalState::None | ModalState::PopupMenu(_)) {
        return;
    }
    if panel_hit(app, PanelZone::ComposerEditor, x, y).is_some() {
        app.open_composer_context_menu(x, y);
    } else if let Some(r) = panel_hit(app, PanelZone::OutlineInner, x, y) {
        let _ = app.open_outline_context_menu((y - r.y) as usize, x, y);
    } else if let Some(r) = panel_hit(app, PanelZone::FilesInner, x, y) {
        let _ = app.open_right_file_context_menu((y - r.y) as usize, x, y);
    } else if matches!(app.left_bottom_tab, LeftBottomTab::Todo)
        && let Some(hit) = app
            .hits
            .todo_row_hits
            .iter()
            .find(|h| rect_contains(Some(h.row_rect), x, y))
            .copied()
    {
        let _ = app.open_todo_context_menu(hit.todo_id, x, y);
    } else if let Some(pr) = panel_hit(app, PanelZone::PinnedInner, x, y) {
        app.click_pinned_row((y - pr.y) as usize, true, x, y);
    } else if let Some(sb) = panel_hit(app, PanelZone::SidebarInner, x, y) {
        app.click_sidebar_row((y - sb.y) as usize, true, x, y);
    } else if panel_hit(app, PanelZone::SidebarArchiveHeader, x, y).is_some() {
        app.open_archive_header_context_menu(x, y);
    } else if let Some(arch) = panel_hit(app, PanelZone::SidebarArchiveList, x, y) {
        app.click_archive_row((y - arch.y) as usize, true, x, y);
    }
}

fn handle_left_drag(app: &mut App, x: u16, y: u16) {
    match &app.modal {
        ModalState::Settings {
            tab: SettingsTab::Font,
            ..
        } if app.font_slider_dragging => {
            if let Some(t) = app.hits.panel(PanelZone::SettingsFontSliderTrack) {
                app.set_font_size_from_slider_x(t, x);
            }
        }
        ModalState::GlobalConfigDoc { .. } | ModalState::SkillsCatalog { .. }
            if app.modal_scrollbar_dragging =>
        {
            if let Some(sb) = app.hits.panel(PanelZone::ModalBodyScrollbar) {
                app.set_active_modal_scroll_from_scrollbar(sb, y);
            }
        }
        ModalState::None => {
            let active_sb = [
                (
                    app.token_stats_scrollbar_dragging,
                    PanelZone::TokenStatsScrollbar,
                ),
                (app.outline_scrollbar_dragging, PanelZone::OutlineScrollbar),
                (app.todo_scrollbar_dragging, PanelZone::TodoScrollbar),
                (app.btw_scrollbar_dragging, PanelZone::BtwScrollbar),
            ]
            .into_iter()
            .find_map(|(on, z)| on.then_some(z));
            if let Some(z) = active_sb
                && let Some(sb) = app.hits.panel(z)
            {
                drag_main_scrollbar(app, z, sb, y);
            } else if app.composer_selection.is_some_and(|s| s.dragging)
                && let Some(ed) = app.hits.panel(PanelZone::ComposerEditor)
            {
                app.update_composer_selection_at(ed, x, y);
            } else if let Some(chat) = app.hits.panel(PanelZone::ChatInner) {
                app.update_chat_selection(chat, x, y);
            }
        }
        _ => {}
    }
}

fn handle_left_up(app: &mut App) {
    app.font_slider_dragging = false;
    app.modal_scrollbar_dragging = false;
    app.token_stats_scrollbar_dragging = false;
    app.outline_scrollbar_dragging = false;
    app.todo_scrollbar_dragging = false;
    app.btw_scrollbar_dragging = false;
    if matches!(app.modal, ModalState::None) {
        if app.composer_selection.is_some_and(|s| s.dragging) {
            app.finish_composer_selection();
        }
        if app.chat_selection.is_some_and(|s| s.dragging) {
            let _ = app.finish_chat_selection();
        }
    }
}

fn handle_modal_left_click(app: &mut App, x: u16, y: u16) {
    match &app.modal {
        ModalState::PopupMenu(menu) => {
            if matches!(menu.kind, PopupMenuKind::SidebarFilter)
                && rect_contains(app.hits.rect_for(UiHitAction::OpenSidebarFilterMenu), x, y)
            {
                app.close_modal();
            } else if let Some(inner) = panel_hit(app, PanelZone::ContextMenuItemsInner, x, y) {
                let idx = (y - inner.y) as usize;
                if idx < menu.len() {
                    app.confirm_popup_menu_index(idx);
                }
            } else if panel_hit(app, PanelZone::ContextMenuArea, x, y).is_none() {
                app.close_modal();
            }
            return;
        }
        ModalState::FilePicker { .. } => {
            if let Some(list) = panel_hit(app, PanelZone::FilePickerListInner, x, y) {
                let _ = app.confirm_file_picker_visual_row((y - list.y) as usize);
            } else if panel_hit(app, PanelZone::FilePickerArea, x, y).is_none() {
                app.cancel_file_picker();
            }
            return;
        }
        // Check slider track BEFORE Modal registry so stop pills do not steal drag start.
        ModalState::Settings {
            tab: SettingsTab::Font,
            ..
        } if let Some(track) = panel_hit(app, PanelZone::SettingsFontSliderTrack, x, y) => {
            app.font_slider_dragging = true;
            return app.set_font_size_from_slider_x(track, x);
        }
        _ => {}
    }

    if let Some(action) = app.hits.hit_test_at_min_layer(x, y, HitLayer::Modal) {
        return app.dispatch_ui_hit_action(action);
    }

    match &app.modal {
        ModalState::Settings {
            tab: SettingsTab::Model,
            ..
        } if let Some(rows_rect) = panel_hit(app, PanelZone::ModelFamilyRowsInner, x, y) => {
            return app.click_model_family_row((y - rows_rect.y) as usize);
        }
        ModalState::GlobalConfigDoc { .. } | ModalState::SkillsCatalog { .. }
            if let Some(sb) = panel_hit(app, PanelZone::ModalBodyScrollbar, x, y) =>
        {
            app.modal_scrollbar_dragging = true;
            return app.set_active_modal_scroll_from_scrollbar(sb, y);
        }
        _ => {}
    }

    if matches!(
        &app.modal,
        ModalState::Confirm(ConfirmKind::Quit)
            | ModalState::Settings { .. }
            | ModalState::McpPlaceholder
            | ModalState::Btw
            | ModalState::GlobalConfigDoc { .. }
            | ModalState::SkillsCatalog { .. }
            | ModalState::AgentQuestion { .. }
    ) && clicked_modal_top_close(app.hits.panel(PanelZone::CenterModal), 36, x, y)
    {
        app.dispatch_ui_hit_action(UiHitAction::ModalCancel);
    }
}

fn handle_main_left_click(app: &mut App, x: u16, y: u16) {
    if panel_hit(app, PanelZone::Composer, x, y).is_none() {
        app.clear_composer_selection();
    }
    if let Some(action) = app.hits.hit_test_at_min_layer(x, y, HitLayer::Chrome) {
        return app.dispatch_ui_hit_action(action);
    }
    if panel_hit(app, PanelZone::SlashPopup, x, y).is_some() {
        app.chat_selection = None;
        return;
    }
    if let Some((_, raw, label)) = app
        .hits
        .chat_copy_buttons
        .iter()
        .find(|(r, _, _)| rect_contains(Some(*r), x, y))
        .cloned()
    {
        app.chat_selection = None;
        return app.copy_snippet(&raw, label);
    }
    if let Some(chat) = panel_hit(app, PanelZone::ChatInner, x, y) {
        app.sidebar_search_active = false;
        return app.begin_chat_selection(chat, x, y);
    }

    app.chat_selection = None;
    if let Some(action) = app.hits.hit_test(x, y) {
        return app.dispatch_ui_hit_action(action);
    }

    for z in [
        PanelZone::TokenStatsScrollbar,
        PanelZone::BtwScrollbar,
        PanelZone::TodoScrollbar,
        PanelZone::OutlineScrollbar,
    ] {
        if let Some(sb) = panel_hit(app, z, x, y) {
            return drag_main_scrollbar(app, z, sb, y);
        }
    }
    if let Some(hit) = app
        .hits
        .todo_row_hits
        .iter()
        .find(|h| rect_contains(Some(h.row_rect), x, y))
        .copied()
    {
        let _ = if rect_contains(hit.checkbox_rect, x, y) {
            app.toggle_todo_done(hit.todo_id)
        } else {
            app.copy_todo_by_id(hit.todo_id)
        };
    } else if let Some(pr) = panel_hit(app, PanelZone::PinnedInner, x, y) {
        app.click_pinned_row((y - pr.y) as usize, false, x, y);
    } else if let Some(sb) = panel_hit(app, PanelZone::SidebarInner, x, y) {
        app.click_sidebar_row((y - sb.y) as usize, false, x, y);
    } else if panel_hit(app, PanelZone::SidebarArchiveHeader, x, y).is_some() {
        app.toggle_archive_collapse();
    } else if let Some(arch) = panel_hit(app, PanelZone::SidebarArchiveList, x, y) {
        app.click_archive_row((y - arch.y) as usize, false, x, y);
    } else if let Some(outline) = panel_hit(app, PanelZone::OutlineInner, x, y) {
        let _ = app.click_outline_row((y - outline.y) as usize);
    } else if let Some(files) = panel_hit(app, PanelZone::FilesInner, x, y) {
        let _ = app.open_right_file_row((y - files.y) as usize);
    } else if panel_hit(app, PanelZone::Composer, x, y).is_some() {
        app.sidebar_search_active = false;
        if let Some(ed) = app.hits.panel(PanelZone::ComposerEditor)
            && y >= ed.y
            && y < ed.bottom()
        {
            let row = app.hits.composer_scroll_y + (y - ed.y) as usize;
            app.start_composer_selection_at(row, x.saturating_sub(ed.x.saturating_add(2)) as usize);
        } else {
            app.clear_composer_selection();
        }
    }
}

pub fn rect_contains(rect: Option<Rect>, x: u16, y: u16) -> bool {
    rect.is_some_and(|r| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
}

pub fn clicked_modal_top_close(area_opt: Option<Rect>, min_width: u16, x: u16, y: u16) -> bool {
    area_opt.is_some_and(|a| {
        a.width >= min_width
            && y == a.y
            && x >= a.right().saturating_sub(7)
            && x < a.right().saturating_sub(1)
    })
}

pub fn edit_single_line_buffer(buf: &mut InputBuffer, key: KeyEvent) -> bool {
    let no_mod = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    match key.code {
        KeyCode::Backspace => buf.backspace(),
        KeyCode::Delete => buf.delete(),
        KeyCode::Left => buf.move_left(),
        KeyCode::Right => buf.move_right(),
        KeyCode::Home => buf.home(),
        KeyCode::End => buf.end(),
        KeyCode::Char(c) if no_mod => buf.insert_char(c),
        _ => return false,
    }
    true
}

pub fn handle_key(app: &mut App, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    if matches!(key.code, KeyCode::Char('c' | 'C')) && ctrl && !alt {
        return app.handle_ctrl_c_copy();
    }
    if ctrl
        && let Some((dx, dy)) = match key.code {
            KeyCode::Right => Some((1, 0)),
            KeyCode::Left => Some((-1, 0)),
            KeyCode::Down => Some((0, 1)),
            KeyCode::Up => Some((0, -1)),
            _ => None,
        }
    {
        return if alt {
            app.move_window_by(dx * 48, dy * 36)
        } else {
            app.adjust_window_dimensions((dx * 6) as i16, (dy * 3) as i16)
        };
    }
    if !matches!(app.modal, ModalState::None) {
        return handle_modal_key(app, key);
    }
    match (key.code, ctrl) {
        (KeyCode::F(1), _) => return app.open_help_modal(),
        (KeyCode::Char('x'), true) => {
            if app.is_waiting_response()
                || app.sidebar_search_active
                || !app.cut_composer_selection()
            {
                let _ = app.cancel_active_turn(true);
            }
            return;
        }
        (KeyCode::Char('f'), true) => return app.toggle_sidebar_search(),
        (KeyCode::Char('p'), true) => return app.toggle_exec_mode(),
        _ => {}
    }
    if app.sidebar_search_active {
        match key.code {
            KeyCode::Esc => app.clear_sidebar_search(),
            KeyCode::Enter => app.sidebar_search_active = false,
            KeyCode::Up | KeyCode::Down => {
                app.step_session(if key.code == KeyCode::Up { -1 } else { 1 });
                app.persist_active_session();
            }
            _ if edit_single_line_buffer(&mut app.sidebar_search_query, key) => {
                app.note_user_input();
                app.rebuild_sidebar_tree();
            }
            _ => {}
        }
        return;
    }
    handle_composer_key(app, key, ctrl, alt, shift);
}

fn handle_modal_key(app: &mut App, key: KeyEvent) {
    match &mut app.modal {
        ModalState::Prompt(p) => match key.code {
            KeyCode::Esc => app.close_modal(),
            KeyCode::Enter => {
                let _ = app.confirm_prompt_modal();
            }
            KeyCode::Char('o' | 'O')
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(p.kind, crate::state::PromptKind::AddWorkspace) =>
            {
                app.open_workspace_dir_browser();
            }
            _ if edit_single_line_buffer(&mut p.input, key) => {
                p.error = None;
                app.note_user_input();
            }
            _ => {}
        },
        ModalState::Confirm(_) => match key.code {
            KeyCode::Esc | KeyCode::Char('n' | 'N') => app.close_modal(),
            KeyCode::Enter | KeyCode::Char('y' | 'Y') => app.confirm_dialog(),
            _ => {}
        },
        ModalState::PopupMenu(menu) => match key.code {
            KeyCode::Esc => app.close_modal(),
            KeyCode::Up | KeyCode::Char('k') => menu.step_up(),
            KeyCode::Down | KeyCode::Char('j') => menu.step_down(),
            KeyCode::Enter => app.confirm_popup_menu(),
            _ => {}
        },
        ModalState::FilePicker { filter, .. } => {
            let h = app
                .hits
                .panel(PanelZone::FilePickerListInner)
                .map_or(10, |r| r.height as usize);
            match key.code {
                KeyCode::Esc => app.cancel_file_picker(),
                KeyCode::Enter | KeyCode::Tab => {
                    let _ = app.confirm_file_picker_selected();
                }
                KeyCode::Up => app.step_file_picker(-1, h),
                KeyCode::Down => app.step_file_picker(1, h),
                KeyCode::PageUp => app.step_file_picker(-(h as isize), h),
                KeyCode::PageDown => app.step_file_picker(h as isize, h),
                _ if edit_single_line_buffer(filter, key) => {
                    app.update_file_picker_filter();
                    app.note_user_input();
                }
                _ => {}
            }
        }
        ModalState::Settings { tab, .. } => {
            let active = *tab;
            app.handle_settings_key(active, key.code);
        }
        ModalState::McpPlaceholder
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) =>
        {
            app.close_modal();
        }
        ModalState::AgentQuestion { .. } => app.handle_agent_question_key(key),
        ModalState::Btw => match (key.code, key.modifiers) {
            (KeyCode::Esc | KeyCode::Char('q'), _) => app.close_btw_modal(),
            (KeyCode::Char('x'), KeyModifiers::CONTROL) => app.cancel_active_btw_turn(),
            (KeyCode::Char('c'), KeyModifiers::CONTROL | KeyModifiers::NONE)
            | (KeyCode::Char('y'), KeyModifiers::NONE) => {
                let _ = app.copy_btw_answer();
            }
            (KeyCode::Up | KeyCode::Char('k'), _) => app.scroll_btw(-1),
            (KeyCode::Down | KeyCode::Char('j'), _) => app.scroll_btw(1),
            (KeyCode::PageUp, _) => app.scroll_btw(-6),
            (KeyCode::PageDown, _) => app.scroll_btw(6),
            _ => {}
        },
        ModalState::GlobalConfigDoc { .. } | ModalState::SkillsCatalog { .. } => {
            app.handle_split_pane_modal_key(key.code);
        }
        _ => {}
    }
}

fn handle_composer_key(app: &mut App, key: KeyEvent, ctrl: bool, alt: bool, shift: bool) {
    match key.code {
        KeyCode::Char('v' | 'V') if ctrl && !alt => {
            let _ = app.paste_from_clipboard();
            return;
        }
        KeyCode::F(2) => return app.open_rename_modal(),
        KeyCode::F(3) => return app.open_model_picker(),
        KeyCode::Char('o') if ctrl && !alt => return app.open_model_picker(),
        KeyCode::F(4) => return app.toggle_active_workspace_collapse(),
        KeyCode::F(5) => {
            app.refresh_sessions();
            return app.persist_active_session();
        }
        KeyCode::Char('d') if ctrl && !alt => return app.open_delete_modal(),
        KeyCode::Char('t') if ctrl && !alt => return app.toggle_thinking(),
        KeyCode::PageUp | KeyCode::PageDown if alt => {
            app.step_workspace(if key.code == KeyCode::PageUp { -1 } else { 1 });
            return app.persist_active_session();
        }
        KeyCode::PageUp | KeyCode::PageDown => {
            return app.scroll_chat(if key.code == KeyCode::PageUp { -6 } else { 6 });
        }
        KeyCode::Up | KeyCode::Down if alt => {
            app.step_session(if key.code == KeyCode::Up { -1 } else { 1 });
            return app.persist_active_session();
        }
        KeyCode::Insert => return app.toggle_overwrite_mode(),
        KeyCode::Left if shift => return app.extend_composer_selection_with(|b| b.move_left()),
        KeyCode::Right if shift => return app.extend_composer_selection_with(|b| b.move_right()),
        KeyCode::Home | KeyCode::End if shift => {
            let (w, home) = (
                app.effective_composer_wrap_width(),
                key.code == KeyCode::Home,
            );
            return app.extend_composer_selection_with(|b| {
                if home {
                    b.move_line_home(w)
                } else {
                    b.move_line_end(w)
                }
            });
        }
        KeyCode::Char('@') if !ctrl && !alt && app.should_trigger_at_file_picker() => {
            let _ = app.delete_composer_selection();
            return app.open_file_picker();
        }
        _ => {}
    }

    let mut touched = true;
    match key.code {
        KeyCode::Esc => {
            touched = app.dismiss_slash_popup();
            if !touched {
                if !app.sidebar_search_query.text.is_empty() {
                    app.clear_sidebar_search();
                } else if app.composer_selection.is_some() {
                    app.clear_composer_selection();
                } else if app.chat_selection.is_some() {
                    app.chat_selection = None;
                } else {
                    app.open_quit_confirm();
                }
            }
        }
        KeyCode::Char('a' | 'A') if ctrl && !alt => app.select_all_composer(),
        KeyCode::Tab => touched = app.complete_slash_on_tab(),
        KeyCode::Up | KeyCode::Down => {
            let dir = if key.code == KeyCode::Up { -1 } else { 1 };
            if !app.step_slash_selection(dir) {
                app.clear_composer_selection();
                let w = app.effective_composer_wrap_width();
                if dir < 0 {
                    app.input.move_up(w);
                } else {
                    app.input.move_down(w);
                }
            }
        }
        KeyCode::Enter if shift || alt => {
            let _ = app.delete_composer_selection();
            app.input.insert_char('\n');
            app.on_composer_text_edited();
        }
        KeyCode::Char('j') if ctrl && !alt => {
            let _ = app.delete_composer_selection();
            app.input.insert_char('\n');
            app.on_composer_text_edited();
        }
        KeyCode::Enter if !app.handle_slash_enter() => app.submit_input(),
        KeyCode::Enter => {}
        KeyCode::Backspace | KeyCode::Delete => {
            if !app.delete_composer_selection() {
                if key.code == KeyCode::Backspace {
                    app.input.backspace();
                } else {
                    app.input.delete();
                }
                app.on_composer_text_edited();
            }
        }
        KeyCode::Left | KeyCode::Right => {
            let left = key.code == KeyCode::Left;
            if let Some((s, e)) = app.composer_selected_range() {
                app.input.char_cursor = if left { s } else { e };
                app.input.preferred_visual_col = None;
                app.clear_composer_selection();
            } else if left {
                app.input.move_left();
            } else {
                app.input.move_right();
            }
        }
        KeyCode::Home | KeyCode::End => {
            app.clear_composer_selection();
            let (w, home) = (
                app.effective_composer_wrap_width(),
                key.code == KeyCode::Home,
            );
            match (ctrl, home) {
                (true, true) => app.input.home(),
                (true, false) => app.input.end(),
                (false, true) => app.input.move_line_home(w),
                (false, false) => app.input.move_line_end(w),
            }
        }
        KeyCode::Char(c) if !ctrl && !alt => {
            let _ = app.delete_composer_selection();
            app.input.type_char(c, app.overwrite_mode);
            app.on_composer_text_edited();
        }
        _ => touched = false,
    }
    if touched {
        app.note_user_input();
    }
}
