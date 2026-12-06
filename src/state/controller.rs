use crate::state::{
    App, ArchiveTreeRow, ConfirmKind, HitLayer, InputBuffer, LeftBottomTab, ModalState,
    PopupMenuKind, SettingsTab, SidebarTreeRow, SkillsFilterTab,
};
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;

pub fn handle_paste(app: &mut App, pasted: &str) {
    match &mut app.modal {
        ModalState::Prompt(prompt) => {
            for ch in pasted.chars().filter(|c| *c != '\r' && *c != '\n') {
                prompt.input.insert_char(ch);
            }
            prompt.error = None;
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

pub fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    handle_mouse_with_persistence(app, mouse, true);
}

pub fn handle_mouse_with_persistence(app: &mut App, mouse: MouseEvent, persist: bool) {
    match mouse.kind {
        // Mouse wheel scrolls hovered panel when no modal is open;
        // inside Settings / FilePicker it steps selection while background stays inert.
        MouseEventKind::ScrollUp => {
            if matches!(app.modal, ModalState::None) {
                if rect_contains(app.hits.slash_popup_area, mouse.column, mouse.row) {
                    let _ = app.step_slash_selection(-1);
                } else if rect_contains(app.hits.token_stats_panel_rect, mouse.column, mouse.row) {
                    if app.token_stats_tab == crate::state::TokenStatsTab::Heatmap {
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
                    if app.token_stats_tab == crate::state::TokenStatsTab::Heatmap {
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
            let can_open_context = matches!(app.modal, ModalState::None | ModalState::PopupMenu(_));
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
                ModalState::Prompt(_) => {
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        let _ = app.confirm_prompt_modal(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) {
                        app.close_modal();
                    }
                }
                ModalState::Confirm(kind) => {
                    let is_quit = matches!(kind, ConfirmKind::Quit);
                    let clicked_top_close =
                        is_quit && clicked_modal_top_close(app.hits.center_modal_area, 36, x, y);
                    if rect_contains(app.hits.modal_confirm_btn, x, y) {
                        app.confirm_dialog(persist);
                    } else if rect_contains(app.hits.modal_cancel_btn, x, y) || clicked_top_close {
                        app.close_modal();
                    }
                }
                ModalState::PopupMenu(menu) => {
                    let is_filter = matches!(menu.kind, PopupMenuKind::SidebarFilter);
                    if is_filter && rect_contains(app.hits.sidebar_filter_btn, x, y) {
                        app.close_modal();
                    } else if let Some(inner) = app.hits.context_menu_items_inner
                        && rect_contains(Some(inner), x, y)
                    {
                        let idx = (y - inner.y) as usize;
                        if idx < menu.len() {
                            app.confirm_popup_menu_index(idx, persist);
                        }
                    } else if !rect_contains(app.hits.context_menu_area, x, y) {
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
                    } else if let Some(chrome_action) =
                        app.hits.hit_test_at_min_layer(x, y, HitLayer::Chrome)
                    {
                        app.dispatch_ui_hit_action(chrome_action, persist);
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
                        if let Some(action) = app.hits.hit_test(x, y) {
                            app.dispatch_ui_hit_action(action, persist);
                        } else if let Some(sb_rect) = app.hits.token_stats_scrollbar
                            && rect_contains(Some(sb_rect), x, y)
                        {
                            app.token_stats_scrollbar_dragging = true;
                            app.set_token_stats_scroll_from_scrollbar(sb_rect, y);
                        } else if let Some(sb_rect) = app.hits.btw_drawer_scrollbar
                            && rect_contains(Some(sb_rect), x, y)
                        {
                            app.btw_scrollbar_dragging = true;
                            app.set_btw_scroll_from_scrollbar(sb_rect, y);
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
                        } else if let Some(files_rect) = app.hits.files_inner
                            && rect_contains(Some(files_rect), x, y)
                        {
                            let row = (y - files_rect.y) as usize;
                            let _ = app.open_right_file_row(row, persist);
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

pub fn rect_contains(rect: Option<Rect>, x: u16, y: u16) -> bool {
    rect.is_some_and(|r| x >= r.x && x < r.right() && y >= r.y && y < r.bottom())
}

pub fn clicked_modal_top_close(area_opt: Option<Rect>, min_width: u16, x: u16, y: u16) -> bool {
    area_opt.is_some_and(|area| {
        area.width >= min_width
            && y == area.y
            && x >= area.right().saturating_sub(7)
            && x < area.right().saturating_sub(1)
    })
}

pub fn edit_single_line_buffer(buf: &mut InputBuffer, key: KeyEvent) -> bool {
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

pub fn handle_key(app: &mut App, key: KeyEvent) {
    handle_key_with_persistence(app, key, true);
}

pub fn handle_key_with_persistence(app: &mut App, key: KeyEvent, persist: bool) {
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
        ModalState::Prompt(prompt) => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Enter => {
                    let _ = app.confirm_prompt_modal(persist);
                }
                _ => {
                    if edit_single_line_buffer(&mut prompt.input, key) {
                        prompt.error = None;
                        app.note_user_input();
                    }
                }
            }
            return;
        }
        ModalState::Confirm(_) => {
            match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => app.close_modal(),
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    app.confirm_dialog(persist);
                }
                _ => {}
            }
            return;
        }
        ModalState::PopupMenu(menu) => {
            match key.code {
                KeyCode::Esc => app.close_modal(),
                KeyCode::Up | KeyCode::Char('k') => menu.step_up(),
                KeyCode::Down | KeyCode::Char('j') => menu.step_down(),
                KeyCode::Enter => app.confirm_popup_menu(persist),
                _ => {}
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
