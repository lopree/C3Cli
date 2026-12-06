use crate::sessions::{
    ArchiveStore, RightFileKind, SessionItem, TodoItem, alive_persistent_agy_worker_ids,
    build_session_cli_args, collect_right_panel_files, collect_token_usage_summary,
    create_session_in_storage, delete_session_in_storage, evict_persistent_agy_worker,
    fetch_cny_fx_rates, generate_session_uuid, group_sessions_by_workspace_with_pins,
    has_real_conversation_db, launch_session_cli_in_default_terminal, load_default_model,
    load_pinned_session_ids, load_quota_info, load_sessions_from_default_db, mask_title_asterisks,
    now_local_datetime_str, prune_expired_todos, rename_artifact_on_disk,
    rename_session_in_storage, resolve_agy_binary, save_archive_store, save_collapsed_workspaces,
    save_custom_outline_labels, save_pinned_session_ids, save_private_mode, save_session_models,
    save_today_todos, today_local_ymd_str, validate_artifact_filename,
};
#[cfg(not(test))]
use crate::sessions::{load_archive_store, load_session_models};
use crate::state::{
    App, ArchiveFolderMenuAction, ArchiveHeaderMenuAction, ArchiveMoveTarget, ArchiveTreeRow,
    BgEvent, ConfirmKind, InputBuffer, LeftBottomTab, ModalState, OutlineMenuAction, PopupMenuKind,
    PopupMenuState, PromptKind, PromptModalState, RightFileMenuAction, RightSidebarTab,
    SessionMenuAction, SidebarSessionFilter, SidebarTreeRow, TodoMenuAction, TokenStatsTab,
    WorkspaceMenuAction, expand_home_tilde, launch_file_manager_detached, launch_terminal_detached,
    workspace_basename, workspace_parent_and_base,
};
use ratatui::layout::Rect;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

impl App {
    pub fn is_session_pinned(&self, session_id: &str) -> bool {
        self.pinned_ids.contains(session_id)
    }

    pub fn is_session_archived(&self, session_id: &str) -> bool {
        self.archived_ids.contains(session_id)
    }

    pub fn is_session_private(&self, s: &SessionItem) -> bool {
        self.private_workspaces.contains(&s.workspace) || self.private_session_ids.contains(&s.id)
    }

    pub fn is_session_id_private(&self, session_id: &str) -> bool {
        self.sessions
            .iter()
            .find(|s| s.id == session_id)
            .is_some_and(|s| self.is_session_private(s))
    }

    pub fn is_workspace_private(&self, workspace: &str) -> bool {
        self.private_workspaces.contains(workspace)
    }

    pub fn display_workspace_label(&self, workspace: &str, raw_label: &str) -> String {
        if self.is_workspace_private(workspace) {
            mask_title_asterisks(raw_label)
        } else {
            raw_label.replace(['\r', '\n'], " ")
        }
    }

    pub fn display_workspace_short_name(&self, workspace: &str) -> String {
        let raw = workspace_basename(workspace);
        self.display_workspace_label(workspace, &raw)
    }

    pub fn display_session_title(&self, s: &SessionItem) -> String {
        if self.is_session_private(s) {
            mask_title_asterisks(&s.title)
        } else {
            s.title.replace(['\r', '\n'], " ")
        }
    }

    pub fn sidebar_matches_session(&self, s: &SessionItem) -> bool {
        let q = self.sidebar_search_query.text.trim();
        if q.is_empty() {
            return true;
        }
        if self.is_session_private(s) {
            return false;
        }
        let needle = q.to_lowercase();
        s.title.to_lowercase().contains(&needle)
            || s.preview.to_lowercase().contains(&needle)
            || (!self.is_workspace_private(&s.workspace)
                && s.workspace.to_lowercase().contains(&needle))
    }

    pub fn toggle_sidebar_search(&mut self) {
        self.sidebar_search_active = !self.sidebar_search_active;
        if self.sidebar_search_active {
            self.note_user_input();
        }
    }

    pub fn clear_sidebar_search(&mut self) {
        self.sidebar_search_active = false;
        self.sidebar_search_query = InputBuffer::default();
        self.rebuild_sidebar_tree();
    }

    pub fn is_session_working_locally(&self, session_id: &str) -> bool {
        self.is_session_running_turn(session_id)
            || self.has_pending_question_for_session(session_id)
    }

    pub fn is_session_in_memory_pool(&self, session_id: &str) -> bool {
        self.resident_pool_session_ids.contains(session_id)
    }

    pub fn is_session_resident_in_memory(&self, session_id: &str) -> bool {
        self.is_session_working_locally(session_id)
            || self.resident_pool_session_ids.contains(session_id)
    }

    pub fn working_sessions_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| {
                !self.archived_ids.contains(&s.id) && self.is_session_working_locally(&s.id)
            })
            .count()
    }

    pub fn resident_sessions_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| {
                !self.archived_ids.contains(&s.id) && self.is_session_resident_in_memory(&s.id)
            })
            .count()
    }

    pub fn refresh_resident_pool_from_backend(&mut self) -> bool {
        if !self.live_backend {
            return false;
        }
        let mut latest = alive_persistent_agy_worker_ids();
        for running_id in self.active_agy_turns.keys() {
            latest.remove(running_id);
        }
        if latest != self.resident_pool_session_ids {
            self.resident_pool_session_ids = latest;
            true
        } else {
            false
        }
    }

    pub fn sync_resident_pool_and_rebuild(&mut self) {
        if self.refresh_resident_pool_from_backend() {
            self.rebuild_sidebar_tree();
        }
    }

    pub fn release_session_worker(&mut self, session_id: &str) {
        if self.live_backend {
            evict_persistent_agy_worker(session_id);
        }
        self.resident_pool_session_ids.remove(session_id);
        let _ = self.refresh_resident_pool_from_backend();
        self.rebuild_sidebar_tree();
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            " ✓ 已释放内存进程 ".into(),
        ));
    }

    pub fn unarchived_sessions_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| !self.archived_ids.contains(&s.id))
            .count()
    }

    pub fn set_sidebar_filter(&mut self, filter: SidebarSessionFilter) {
        if self.sidebar_filter != filter {
            self.sidebar_filter = filter;
            *self.session_list_state.offset_mut() = 0;
            self.sidebar_scroll_offset = 0;
        }
        self.rebuild_sidebar_tree();
    }

    pub fn open_sidebar_filter_menu(&mut self, anchor_x: u16, anchor_y: u16) {
        self.sidebar_search_active = false;
        let selected = SidebarSessionFilter::ALL_ITEMS
            .iter()
            .position(|&f| f == self.sidebar_filter)
            .unwrap_or(0);
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            selected,
            PopupMenuKind::SidebarFilter,
        ));
    }

    pub fn scroll_sidebar_up(&mut self, lines: usize) {
        let new_off = self.session_list_state.offset().saturating_sub(lines);
        *self.session_list_state.offset_mut() = new_off;
        self.sidebar_scroll_offset = new_off;
        let visible_h = self
            .hits
            .sidebar_inner
            .map(|r| r.height as usize)
            .unwrap_or(1)
            .max(1);
        if let Some(sel) = self.session_list_state.selected()
            && (sel < new_off || sel >= new_off + visible_h)
        {
            self.session_list_state.select(None);
        }
    }

    pub fn scroll_sidebar_down(&mut self, lines: usize, visible_h: usize) {
        let vh = visible_h.max(1);
        let max_off = self.sidebar_tree_rows.len().saturating_sub(vh);
        let new_off = self
            .session_list_state
            .offset()
            .saturating_add(lines)
            .min(max_off);
        *self.session_list_state.offset_mut() = new_off;
        self.sidebar_scroll_offset = new_off;
        if let Some(sel) = self.session_list_state.selected()
            && (sel < new_off || sel >= new_off + vh)
        {
            self.session_list_state.select(None);
        }
    }

    /// Rebuilds the flattened workspace tree rows and syncs `session_list_state` to the active row.
    pub fn rebuild_sidebar_tree(&mut self) {
        self.sidebar_tree_rows.clear();
        self.archived_tree_indices.clear();
        self.archive_tree_rows.clear();
        if self.sessions.is_empty() {
            self.session_list_state.select(None);
            self.archive_scroll_offset = 0;
            return;
        }

        let searching = !self.sidebar_search_query.text.trim().is_empty();

        // Partition matching sessions into active workspace groups and bottom virtual archive folder.
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for (idx, s) in self.sessions.iter().enumerate() {
            if !self.sidebar_matches_session(s) {
                continue;
            }
            if self.archived_ids.contains(&s.id) {
                self.archived_tree_indices.push(idx);
                continue;
            }
            if let Some((last_ws, indices)) = groups.last_mut()
                && last_ws == &s.workspace
            {
                indices.push(idx);
            } else {
                groups.push((s.workspace.clone(), vec![idx]));
            }
        }

        let sessions = &self.sessions;
        let pinned_ids = &self.pinned_ids;
        self.archived_tree_indices.sort_by(|&a_idx, &b_idx| {
            let a = &sessions[a_idx];
            let b = &sessions[b_idx];
            let a_pin = pinned_ids.contains(&a.id);
            let b_pin = pinned_ids.contains(&b.id);
            b_pin
                .cmp(&a_pin)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a_idx.cmp(&b_idx))
        });

        let valid_folders: HashSet<&str> =
            self.archive_folders.iter().map(String::as_str).collect();
        let mut folder_buckets: HashMap<String, Vec<usize>> = HashMap::new();
        let mut root_sessions: Vec<usize> = Vec::new();
        for &idx in &self.archived_tree_indices {
            let sid = &self.sessions[idx].id;
            if let Some(folder_name) = self.archived_session_folders.get(sid)
                && valid_folders.contains(folder_name.as_str())
            {
                folder_buckets
                    .entry(folder_name.clone())
                    .or_default()
                    .push(idx);
            } else {
                root_sessions.push(idx);
            }
        }

        for folder_name in self.archive_folders.clone() {
            let indices = folder_buckets.remove(&folder_name).unwrap_or_default();
            if searching && indices.is_empty() {
                continue;
            }
            let collapsed = if searching {
                false
            } else {
                self.collapsed_archive_folders.contains(&folder_name)
            };
            let contains_active = indices.contains(&self.selected_session);
            let count = indices.len();
            self.archive_tree_rows.push(ArchiveTreeRow::FolderHeader {
                folder_name: folder_name.clone(),
                count,
                collapsed,
                contains_active,
            });
            if !collapsed {
                let len = indices.len();
                for (pos, session_idx) in indices.into_iter().enumerate() {
                    self.archive_tree_rows.push(ArchiveTreeRow::SessionLeaf {
                        session_idx,
                        folder_name: Some(folder_name.clone()),
                        is_last_in_group: pos + 1 == len,
                    });
                }
            }
        }

        let root_len = root_sessions.len();
        for (pos, session_idx) in root_sessions.into_iter().enumerate() {
            self.archive_tree_rows.push(ArchiveTreeRow::SessionLeaf {
                session_idx,
                folder_name: None,
                is_last_in_group: pos + 1 == root_len,
            });
        }

        self.archive_scroll_offset = self
            .archive_scroll_offset
            .min(self.archive_tree_rows.len().saturating_sub(1));

        match self.sidebar_filter {
            SidebarSessionFilter::All => {
                if groups.is_empty() {
                    self.session_list_state.select(None);
                    return;
                }

                let mut basename_counts: HashMap<String, usize> = HashMap::new();
                for (ws, _) in &groups {
                    let base = workspace_basename(ws);
                    *basename_counts.entry(base).or_insert(0) += 1;
                }

                let mut target_visual_row: Option<usize> = None;
                for (ws, indices) in groups {
                    let base = workspace_basename(&ws);
                    let raw_label = if basename_counts.get(&base).copied().unwrap_or(0) > 1 {
                        workspace_parent_and_base(&ws)
                    } else {
                        base
                    };
                    let label = self.display_workspace_label(&ws, &raw_label);
                    let collapsed = if searching {
                        false
                    } else {
                        self.collapsed_workspaces.contains(&ws)
                    };
                    let contains_active = indices.contains(&self.selected_session);
                    let header_row_idx = self.sidebar_tree_rows.len();

                    self.sidebar_tree_rows
                        .push(SidebarTreeRow::WorkspaceHeader {
                            workspace: ws,
                            label,
                            count: indices.len(),
                            collapsed,
                            contains_active,
                        });

                    if collapsed {
                        if contains_active {
                            target_visual_row = Some(header_row_idx);
                        }
                    } else {
                        let len = indices.len();
                        for (pos, session_idx) in indices.into_iter().enumerate() {
                            let row_idx = self.sidebar_tree_rows.len();
                            if session_idx == self.selected_session {
                                target_visual_row = Some(row_idx);
                            }
                            self.sidebar_tree_rows.push(SidebarTreeRow::SessionLeaf {
                                session_idx,
                                is_last_in_group: pos + 1 == len,
                            });
                        }
                    }
                }

                self.session_list_state.select(target_visual_row);
            }
            SidebarSessionFilter::Working
            | SidebarSessionFilter::Resident
            | SidebarSessionFilter::RecentlyActive => {
                let mut unique_ws: HashSet<&str> = HashSet::new();
                for s in &self.sessions {
                    if !self.archived_ids.contains(&s.id) {
                        unique_ws.insert(s.workspace.as_str());
                    }
                }
                let mut basename_counts: HashMap<String, usize> = HashMap::new();
                for ws in unique_ws {
                    let base = workspace_basename(ws);
                    *basename_counts.entry(base).or_insert(0) += 1;
                }

                let mut flat_indices: Vec<usize> = self
                    .sessions
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| {
                        if self.archived_ids.contains(&s.id) || !self.sidebar_matches_session(s) {
                            return false;
                        }
                        match self.sidebar_filter {
                            SidebarSessionFilter::Working => self.is_session_working_locally(&s.id),
                            SidebarSessionFilter::Resident => {
                                self.is_session_resident_in_memory(&s.id)
                            }
                            SidebarSessionFilter::RecentlyActive => true,
                            SidebarSessionFilter::All => false,
                        }
                    })
                    .map(|(idx, _)| idx)
                    .collect();

                match self.sidebar_filter {
                    SidebarSessionFilter::Working => {
                        flat_indices.sort_by(|&a_idx, &b_idx| {
                            let a = &self.sessions[a_idx];
                            let b = &self.sessions[b_idx];
                            let a_q = self.has_pending_question_for_session(&a.id);
                            let b_q = self.has_pending_question_for_session(&b.id);
                            b_q.cmp(&a_q)
                                .then_with(|| b.updated_at.cmp(&a.updated_at))
                                .then_with(|| a_idx.cmp(&b_idx))
                        });
                    }
                    SidebarSessionFilter::Resident => {
                        let rank = |s: &SessionItem| -> u8 {
                            if self.has_pending_question_for_session(&s.id) {
                                3
                            } else if self.is_session_running_turn(&s.id) {
                                2
                            } else if self.is_session_in_memory_pool(&s.id) {
                                1
                            } else {
                                0
                            }
                        };
                        flat_indices.sort_by(|&a_idx, &b_idx| {
                            let a = &self.sessions[a_idx];
                            let b = &self.sessions[b_idx];
                            rank(b)
                                .cmp(&rank(a))
                                .then_with(|| b.updated_at.cmp(&a.updated_at))
                                .then_with(|| a_idx.cmp(&b_idx))
                        });
                    }
                    SidebarSessionFilter::RecentlyActive => {
                        flat_indices.sort_by(|&a_idx, &b_idx| {
                            let a = &self.sessions[a_idx];
                            let b = &self.sessions[b_idx];
                            b.updated_at
                                .cmp(&a.updated_at)
                                .then_with(|| a_idx.cmp(&b_idx))
                        });
                    }
                    SidebarSessionFilter::All => {}
                }

                if flat_indices.is_empty() {
                    self.session_list_state.select(None);
                    *self.session_list_state.offset_mut() = 0;
                    self.sidebar_scroll_offset = 0;
                    return;
                }

                let mut target_visual_row: Option<usize> = None;
                for session_idx in flat_indices {
                    let ws = &self.sessions[session_idx].workspace;
                    let base = workspace_basename(ws);
                    let raw_label = if basename_counts.get(&base).copied().unwrap_or(0) > 1 {
                        workspace_parent_and_base(ws)
                    } else {
                        base
                    };
                    let workspace_badge = self.display_workspace_label(ws, &raw_label);
                    let row_idx = self.sidebar_tree_rows.len();
                    if session_idx == self.selected_session {
                        target_visual_row = Some(row_idx);
                    }
                    self.sidebar_tree_rows.push(SidebarTreeRow::FlatSession {
                        session_idx,
                        workspace_badge,
                    });
                }

                self.session_list_state.select(target_visual_row);
            }
        }
    }

    pub(crate) fn persist_collapsed_workspaces_if_live(&self) {
        if !cfg!(test) && self.live_backend {
            let _ = save_collapsed_workspaces(&self.collapsed_workspaces);
        }
    }

    pub fn toggle_workspace_collapse(&mut self, workspace: &str) {
        if !self.collapsed_workspaces.remove(workspace) {
            self.collapsed_workspaces.insert(workspace.to_string());
        }
        self.persist_collapsed_workspaces_if_live();
        self.rebuild_sidebar_tree();
    }

    pub fn toggle_archive_collapse(&mut self) {
        self.archive_collapsed = !self.archive_collapsed;
        if self.archive_collapsed {
            self.archive_scroll_offset = 0;
        }
    }

    pub fn toggle_archive_folder_collapse(&mut self, folder_name: &str) {
        if !self.collapsed_archive_folders.remove(folder_name) {
            self.collapsed_archive_folders
                .insert(folder_name.to_string());
        }
        self.rebuild_sidebar_tree();
    }

    pub fn scroll_archive_up(&mut self, lines: usize) {
        self.archive_scroll_offset = self.archive_scroll_offset.saturating_sub(lines);
    }

    pub fn scroll_archive_down(&mut self, lines: usize, visible_h: usize) {
        let max_s = self
            .archive_tree_rows
            .len()
            .saturating_sub(visible_h.max(1));
        self.archive_scroll_offset = self.archive_scroll_offset.saturating_add(lines).min(max_s);
    }

    pub fn toggle_active_workspace_collapse(&mut self) {
        if let Some(s) = self.active_session() {
            if self.is_session_archived(&s.id) {
                self.toggle_archive_collapse();
            } else {
                let ws = s.workspace.clone();
                self.toggle_workspace_collapse(&ws);
            }
        }
    }

    pub fn all_workspaces_collapsed(&self) -> bool {
        let mut has_ws = false;
        for s in &self.sessions {
            if self.archived_ids.contains(&s.id) {
                continue;
            }
            has_ws = true;
            if !self.collapsed_workspaces.contains(&s.workspace) {
                return false;
            }
        }
        has_ws
    }

    pub fn toggle_all_workspaces_collapse(&mut self) {
        if self.sessions.is_empty() || self.sidebar_filter != SidebarSessionFilter::All {
            return;
        }
        if self.all_workspaces_collapsed() {
            self.collapsed_workspaces.clear();
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(1800),
                " ▾ 已展开全部工作区 ".into(),
            ));
        } else {
            let all_ws: HashSet<String> = self
                .sessions
                .iter()
                .filter(|s| !self.archived_ids.contains(&s.id))
                .map(|s| s.workspace.clone())
                .collect();
            self.collapsed_workspaces = all_ws;
            self.archive_collapsed = true;
            self.archive_scroll_offset = 0;
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(1800),
                " ▸ 已折叠全部工作区 ".into(),
            ));
        }
        self.persist_collapsed_workspaces_if_live();
        self.rebuild_sidebar_tree();
    }

    pub fn select_session_index(&mut self, idx: usize) {
        if idx < self.sessions.len() {
            let sid = self.sessions[idx].id.clone();
            let is_archived = self.archived_ids.contains(&sid);
            if is_archived {
                self.archive_collapsed = false;
                if let Some(folder) = self.archived_session_folders.get(&sid).cloned() {
                    self.collapsed_archive_folders.remove(&folder);
                }
            } else {
                let ws = self.sessions[idx].workspace.clone();
                if self.collapsed_workspaces.remove(&ws) {
                    self.persist_collapsed_workspaces_if_live();
                }
            }
            if self.selected_session != idx {
                self.selected_session = idx;
                self.rebuild_sidebar_tree();
                self.sync_active_session();
            } else {
                self.rebuild_sidebar_tree();
            }
        }
    }

    pub(crate) fn visible_session_indices(&self) -> Vec<usize> {
        let searching = !self.sidebar_search_query.text.trim().is_empty();
        let mut visible: Vec<usize> = self
            .sidebar_tree_rows
            .iter()
            .filter_map(|row| match row {
                SidebarTreeRow::SessionLeaf { session_idx, .. }
                | SidebarTreeRow::FlatSession { session_idx, .. } => Some(*session_idx),
                SidebarTreeRow::WorkspaceHeader { .. } => None,
            })
            .collect();
        if !self.archive_collapsed || searching {
            for row in &self.archive_tree_rows {
                if let ArchiveTreeRow::SessionLeaf { session_idx, .. } = row {
                    visible.push(*session_idx);
                }
            }
        }
        visible
    }

    pub fn select_prev_session(&mut self) {
        if self.sessions.is_empty() {
            return;
        }
        let visible = self.visible_session_indices();
        if visible.is_empty() {
            if self.sidebar_filter != SidebarSessionFilter::All {
                return;
            }
            // If all workspaces were collapsed, uncollapse active workspace/archive
            if let Some(s) = self.active_session() {
                if self.is_session_archived(&s.id) {
                    let sid = s.id.clone();
                    self.archive_collapsed = false;
                    if let Some(folder) = self.archived_session_folders.get(&sid).cloned() {
                        self.collapsed_archive_folders.remove(&folder);
                    }
                    self.rebuild_sidebar_tree();
                } else {
                    let ws = s.workspace.clone();
                    self.collapsed_workspaces.remove(&ws);
                    self.rebuild_sidebar_tree();
                }
            }
            return;
        }

        let next_idx = match visible.iter().position(|&idx| idx == self.selected_session) {
            Some(pos) if pos > 0 => visible[pos - 1],
            Some(_) => return,
            None => *visible.last().unwrap(),
        };

        self.selected_session = next_idx;
        self.rebuild_sidebar_tree();
        self.sync_active_session();
    }

    pub fn select_next_session(&mut self) {
        if self.sessions.is_empty() {
            return;
        }
        let visible = self.visible_session_indices();
        if visible.is_empty() {
            if self.sidebar_filter != SidebarSessionFilter::All {
                return;
            }
            if let Some(s) = self.active_session() {
                if self.is_session_archived(&s.id) {
                    let sid = s.id.clone();
                    self.archive_collapsed = false;
                    if let Some(folder) = self.archived_session_folders.get(&sid).cloned() {
                        self.collapsed_archive_folders.remove(&folder);
                    }
                    self.rebuild_sidebar_tree();
                } else {
                    let ws = s.workspace.clone();
                    self.collapsed_workspaces.remove(&ws);
                    self.rebuild_sidebar_tree();
                }
            }
            return;
        }

        let next_idx = match visible.iter().position(|&idx| idx == self.selected_session) {
            Some(pos) if pos + 1 < visible.len() => visible[pos + 1],
            Some(_) => return,
            None => visible[0],
        };

        self.selected_session = next_idx;
        self.rebuild_sidebar_tree();
        self.sync_active_session();
    }

    /// Jump directly to the first session of the previous workspace (`Alt+PageUp`).
    pub fn select_prev_workspace(&mut self) {
        let Some(curr_ws) = self
            .active_session()
            .filter(|s| !self.is_session_archived(&s.id))
            .map(|s| s.workspace.clone())
        else {
            return;
        };
        let mut ws_starts: Vec<(String, usize)> = Vec::new();
        for (idx, s) in self.sessions.iter().enumerate() {
            if self.is_session_archived(&s.id) {
                continue;
            }
            if ws_starts.last().is_none_or(|(w, _)| w != &s.workspace) {
                ws_starts.push((s.workspace.clone(), idx));
            }
        }
        if let Some(pos) = ws_starts.iter().position(|(w, _)| w == &curr_ws)
            && pos > 0
        {
            let target_idx = ws_starts[pos - 1].1;
            self.select_session_index(target_idx);
        }
    }

    /// Jump directly to the first session of the next workspace (`Alt+PageDown`).
    pub fn select_next_workspace(&mut self) {
        let Some(curr_ws) = self
            .active_session()
            .filter(|s| !self.is_session_archived(&s.id))
            .map(|s| s.workspace.clone())
        else {
            return;
        };
        let mut ws_starts: Vec<(String, usize)> = Vec::new();
        for (idx, s) in self.sessions.iter().enumerate() {
            if self.is_session_archived(&s.id) {
                continue;
            }
            if ws_starts.last().is_none_or(|(w, _)| w != &s.workspace) {
                ws_starts.push((s.workspace.clone(), idx));
            }
        }
        if let Some(pos) = ws_starts.iter().position(|(w, _)| w == &curr_ws)
            && pos + 1 < ws_starts.len()
        {
            let target_idx = ws_starts[pos + 1].1;
            self.select_session_index(target_idx);
        }
    }

    pub fn refresh_token_usage(&mut self) {
        if !self.live_backend {
            return;
        }
        let active_id = self.active_session().map(|s| s.id.clone());
        self.token_usage = collect_token_usage_summary(&self.sessions, active_id.as_deref());
    }

    pub fn switch_left_bottom_tab(&mut self, tab: LeftBottomTab) {
        if self.left_bottom_tab != tab {
            self.left_bottom_tab = tab;
            self.todo_scrollbar_dragging = false;
        }
    }

    pub fn switch_token_stats_tab(&mut self, tab: TokenStatsTab) {
        if self.token_stats_tab != tab {
            self.token_stats_tab = tab;
            self.token_usage_scroll = 0;
            self.token_stats_scrollbar_dragging = false;
            if self.live_backend {
                self.refresh_token_usage();
            }
        }
    }

    pub fn active_heatmap_month_state(&self, today_ymd: &str) -> ((i64, u32), bool, bool) {
        let months =
            crate::sessions::available_heatmap_months(&self.token_usage.daily_totals, today_ymd);
        let idx = self
            .heatmap_month
            .and_then(|target| months.iter().position(|ym| *ym == target))
            .unwrap_or_else(|| months.len().saturating_sub(1));
        let selected = months[idx];
        (selected, idx > 0, idx + 1 < months.len())
    }

    pub fn step_heatmap_month(&mut self, delta: isize) {
        let today = crate::sessions::today_local_ymd_str();
        let months =
            crate::sessions::available_heatmap_months(&self.token_usage.daily_totals, &today);
        if months.is_empty() {
            return;
        }
        let cur_idx = self
            .heatmap_month
            .and_then(|target| months.iter().position(|ym| *ym == target))
            .unwrap_or_else(|| months.len().saturating_sub(1));
        let (cur_y, cur_m) = months[cur_idx];
        if delta < 0 && cur_idx == 0 {
            self.heatmap_month = Some((cur_y, cur_m));
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2200),
                format!(" ℹ 已是最早有记录的月份（{cur_y:04}年{cur_m:02}月） "),
            ));
            return;
        }
        if delta > 0 && cur_idx + 1 >= months.len() {
            self.heatmap_month = Some((cur_y, cur_m));
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2200),
                format!(" ℹ 已是当前最新月份（{cur_y:04}年{cur_m:02}月） "),
            ));
            return;
        }
        let next_idx = if delta < 0 {
            cur_idx.saturating_sub(delta.unsigned_abs())
        } else {
            cur_idx
                .saturating_add(delta as usize)
                .min(months.len().saturating_sub(1))
        };
        let (ny, nm) = months[next_idx];
        self.heatmap_month = Some((ny, nm));
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(1600),
            format!(" 📅 热力图：{ny:04}年{nm:02}月 "),
        ));
    }

    pub fn scroll_token_stats_up(&mut self, lines: usize) {
        self.token_usage_scroll = self.token_usage_scroll.saturating_sub(lines);
    }

    pub fn scroll_token_stats_down(&mut self, lines: usize) {
        self.token_usage_scroll = self
            .token_usage_scroll
            .saturating_add(lines)
            .min(self.token_usage_max_scroll);
    }

    pub fn set_token_stats_scroll_from_scrollbar(&mut self, sb_rect: Rect, mouse_y: u16) {
        let max_s = self.token_usage_max_scroll;
        let target = if max_s == 0 || sb_rect.height <= 1 {
            0
        } else {
            let rel = mouse_y.saturating_sub(sb_rect.y).min(sb_rect.height - 1) as usize;
            let denom = (sb_rect.height - 1) as usize;
            (rel * max_s + denom / 2) / denom
        };
        self.token_usage_scroll = target;
    }

    pub fn switch_right_sidebar_tab(&mut self, tab: RightSidebarTab) {
        if self.right_sidebar_tab != tab {
            self.right_sidebar_tab = tab;
            self.outline_scrollbar_dragging = false;
        }
    }

    pub fn refresh_right_files(&mut self) {
        let Some(session) = self.active_session().cloned() else {
            self.right_files.clear();
            self.files_scroll = 0;
            return;
        };
        if !self.live_backend || cfg!(test) {
            self.right_files =
                collect_right_panel_files(&session.workspace, &session.id, &session.title);
            let max_s = self.right_files.len().saturating_sub(1) as u16;
            self.files_scroll = self.files_scroll.min(max_s);
            return;
        }
        if self.right_files_in_flight {
            return;
        }
        self.right_files_in_flight = true;
        let tx = self.bg_tx.clone();
        let wake = Arc::clone(&self.bg_wakeup);
        std::thread::spawn(move || {
            let files = collect_right_panel_files(&session.workspace, &session.id, &session.title);
            let _ = tx.send(BgEvent::RightFilesRefreshed {
                session_id: session.id,
                workspace: session.workspace,
                files,
            });
            wake.store(true, Ordering::Release);
        });
    }

    pub fn scroll_outline_up(&mut self, lines: u16) {
        self.outline_scroll = self.outline_scroll.saturating_sub(lines);
        self.auto_follow_outline = false;
    }

    pub fn scroll_outline_down(&mut self, lines: u16, visible_h: usize) {
        let max_s = self
            .chat_cache
            .outline
            .len()
            .saturating_sub(visible_h.max(1)) as u16;
        self.outline_scroll = self.outline_scroll.saturating_add(lines).min(max_s);
        self.auto_follow_outline = self.outline_scroll >= max_s;
    }

    pub fn set_outline_scroll_from_scrollbar(
        &mut self,
        sb_rect: Rect,
        mouse_y: u16,
        visible_h: usize,
    ) {
        let max_s = self
            .chat_cache
            .outline
            .len()
            .saturating_sub(visible_h.max(1));
        if max_s == 0 || sb_rect.height <= 1 {
            self.outline_scroll = 0;
            self.auto_follow_outline = true;
            return;
        }
        let rel = mouse_y.saturating_sub(sb_rect.y).min(sb_rect.height - 1) as usize;
        let denom = (sb_rect.height - 1) as usize;
        let next = ((rel * max_s + denom / 2) / denom) as u16;
        self.outline_scroll = next;
        self.auto_follow_outline = (next as usize) >= max_s;
    }

    pub fn jump_to_outline_row(&mut self, visual_row: usize) -> bool {
        let idx = self.outline_scroll as usize + visual_row;
        let Some(entry) = self.chat_cache.outline.get(idx).cloned() else {
            return false;
        };
        self.selected_outline_idx = Some(idx);
        self.auto_follow_chat = false;
        self.chat_selection = None;
        self.chat_scroll = entry.line_offset.min(self.chat_max_scroll);
        true
    }

    /// Handles a left-click on visual row `visual_row` in `对话大纲`:
    /// single click jumps & highlights; double-clicking the same row opens inline edit modal.
    pub fn click_outline_row(&mut self, visual_row: usize) -> bool {
        let idx = self.outline_scroll as usize + visual_row;
        if self.chat_cache.outline.get(idx).is_none() {
            return false;
        }
        let now = Instant::now();
        if let Some((prev_idx, prev_at)) = self.last_outline_click
            && prev_idx == idx
            && now.duration_since(prev_at) <= Duration::from_millis(450)
        {
            self.last_outline_click = None;
            return self.open_edit_outline_modal(idx);
        }
        self.last_outline_click = Some((idx, now));
        self.jump_to_outline_row(visual_row)
    }

    pub fn custom_outline_label_for_active(&self, turn_idx: usize) -> Option<&str> {
        let sid = self.active_session()?.id.as_str();
        self.custom_outline_labels
            .get(sid)
            .and_then(|m| m.get(&turn_idx))
            .map(String::as_str)
    }

    pub fn open_outline_context_menu(&mut self, visual_row: usize, x: u16, y: u16) -> bool {
        let turn_idx = self.outline_scroll as usize + visual_row;
        let Some(entry) = self.chat_cache.outline.get(turn_idx).cloned() else {
            return false;
        };
        let mut items = vec![OutlineMenuAction::Jump, OutlineMenuAction::Edit];
        if self.custom_outline_label_for_active(turn_idx).is_some() {
            items.push(OutlineMenuAction::Reset);
        }
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            x,
            y,
            0,
            PopupMenuKind::Outline {
                turn_idx,
                title: entry.summary,
                items,
            },
        ));
        true
    }

    pub fn execute_outline_menu_action(
        &mut self,
        turn_idx: usize,
        action: OutlineMenuAction,
        persist: bool,
    ) {
        match action {
            OutlineMenuAction::Jump => {
                if let Some(entry) = self.chat_cache.outline.get(turn_idx).cloned() {
                    self.selected_outline_idx = Some(turn_idx);
                    self.auto_follow_chat = false;
                    self.chat_selection = None;
                    self.chat_scroll = entry.line_offset.min(self.chat_max_scroll);
                }
            }
            OutlineMenuAction::Edit => {
                let _ = self.open_edit_outline_modal(turn_idx);
            }
            OutlineMenuAction::Reset => {
                let _ = self.reset_outline_label(turn_idx, persist);
            }
        }
    }

    pub fn open_edit_outline_modal(&mut self, turn_idx: usize) -> bool {
        let Some(session_id) = self.active_session().map(|s| s.id.clone()) else {
            return false;
        };
        let Some(entry) = self.chat_cache.outline.get(turn_idx).cloned() else {
            return false;
        };
        self.chat_selection = None;
        let mut input = InputBuffer::default();
        input.text = entry.summary;
        input.char_cursor = input.text.chars().count();
        self.modal = ModalState::Prompt(PromptModalState {
            input,
            error: None,
            kind: PromptKind::EditOutlineItem {
                session_id,
                turn_idx,
            },
        });
        true
    }

    pub fn confirm_edit_outline_modal(&mut self, persist: bool) -> bool {
        let ModalState::Prompt(PromptModalState {
            input,
            kind:
                PromptKind::EditOutlineItem {
                    session_id,
                    turn_idx,
                },
            ..
        }) = &self.modal
        else {
            return false;
        };
        let sid = session_id.clone();
        let idx = *turn_idx;
        let cleaned = input.text.split_whitespace().collect::<Vec<_>>().join(" ");
        self.modal = ModalState::None;

        let toast = if cleaned.is_empty() {
            if let Some(map) = self.custom_outline_labels.get_mut(&sid) {
                map.remove(&idx);
                if map.is_empty() {
                    self.custom_outline_labels.remove(&sid);
                }
            }
            " ✓ 已恢复默认大纲摘要 "
        } else {
            self.custom_outline_labels
                .entry(sid)
                .or_default()
                .insert(idx, cleaned);
            " ✓ 已更新大纲内容 "
        };
        self.invalidate_chat_cache();
        if persist {
            let _ = save_custom_outline_labels(&self.custom_outline_labels);
        }
        self.copy_toast = Some((Instant::now() + Duration::from_millis(2400), toast.into()));
        true
    }

    pub fn reset_outline_label(&mut self, turn_idx: usize, persist: bool) -> bool {
        let Some(sid) = self.active_session().map(|s| s.id.clone()) else {
            return false;
        };
        let removed = self
            .custom_outline_labels
            .get_mut(&sid)
            .is_some_and(|m| m.remove(&turn_idx).is_some());
        if self
            .custom_outline_labels
            .get(&sid)
            .is_some_and(HashMap::is_empty)
        {
            self.custom_outline_labels.remove(&sid);
        }
        self.invalidate_chat_cache();
        if persist && removed {
            let _ = save_custom_outline_labels(&self.custom_outline_labels);
        }
        if removed {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2200),
                " ✓ 已恢复默认大纲摘要 ".into(),
            ));
        }
        removed
    }

    pub fn scroll_files_up(&mut self, lines: u16) {
        self.files_scroll = self.files_scroll.saturating_sub(lines);
    }

    pub fn scroll_files_down(&mut self, lines: u16, visible_h: usize) {
        let max_s = self.right_files.len().saturating_sub(visible_h.max(1)) as u16;
        self.files_scroll = self.files_scroll.saturating_add(lines).min(max_s);
    }

    pub fn open_right_file_row(&mut self, visual_row: usize, spawn_os: bool) -> bool {
        let idx = self.files_scroll as usize + visual_row;
        let Some(entry) = self.right_files.get(idx).cloned() else {
            return false;
        };
        if !entry.full_path.exists() {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2400),
                format!(" ⚠ 文件不存在：{} ", entry.label),
            ));
            return false;
        }
        if spawn_os && let Some(s) = entry.full_path.to_str() {
            launch_file_manager_detached(s);
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            format!(" ✓ 已打开：{} ", entry.label),
        ));
        true
    }

    pub fn open_right_file_context_menu(
        &mut self,
        visual_row: usize,
        anchor_x: u16,
        anchor_y: u16,
    ) -> bool {
        let idx = self.files_scroll as usize + visual_row;
        let Some(entry) = self.right_files.get(idx).cloned() else {
            return false;
        };
        let items = match entry.kind {
            RightFileKind::Artifact => vec![
                RightFileMenuAction::RenameArtifact,
                RightFileMenuAction::OpenDirectory,
            ],
            _ => vec![RightFileMenuAction::OpenDirectory],
        };
        let title = entry
            .full_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.label.clone());
        self.chat_selection = None;
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            0,
            PopupMenuKind::RightFile {
                file_idx: idx,
                title,
                items,
            },
        ));
        true
    }

    pub fn execute_right_file_menu_action(
        &mut self,
        file_idx: usize,
        action: RightFileMenuAction,
        persist: bool,
    ) -> bool {
        let Some(entry) = self.right_files.get(file_idx).cloned() else {
            return false;
        };
        match action {
            RightFileMenuAction::OpenDirectory => {
                let Some(parent) = entry.full_path.parent().and_then(|p| p.to_str()) else {
                    return false;
                };
                self.open_workspace_directory(parent, persist)
            }
            RightFileMenuAction::RenameArtifact => {
                if entry.kind != RightFileKind::Artifact {
                    return false;
                }
                let file_name = entry
                    .full_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| entry.label.clone());
                self.chat_selection = None;
                self.note_user_input();
                self.modal = ModalState::Prompt(PromptModalState {
                    input: InputBuffer::from_text(&file_name),
                    error: None,
                    kind: PromptKind::RenameArtifact {
                        file_idx,
                        old_path: entry.full_path,
                        old_label: entry.label,
                    },
                });
                true
            }
        }
    }

    pub fn confirm_rename_artifact_modal(&mut self, persist: bool) -> bool {
        let ModalState::Prompt(PromptModalState {
            input,
            kind:
                PromptKind::RenameArtifact {
                    file_idx,
                    old_path,
                    old_label,
                },
            ..
        }) = std::mem::replace(&mut self.modal, ModalState::None)
        else {
            return false;
        };

        let clean_name = match validate_artifact_filename(&input.text) {
            Ok(n) => n,
            Err(err) => {
                self.modal = ModalState::Prompt(PromptModalState {
                    input,
                    error: Some(err),
                    kind: PromptKind::RenameArtifact {
                        file_idx,
                        old_path,
                        old_label,
                    },
                });
                return false;
            }
        };

        let new_path = if persist {
            match rename_artifact_on_disk(&old_path, &clean_name) {
                Ok(p) => p,
                Err(err) => {
                    self.modal = ModalState::Prompt(PromptModalState {
                        input,
                        error: Some(err),
                        kind: PromptKind::RenameArtifact {
                            file_idx,
                            old_path,
                            old_label,
                        },
                    });
                    return false;
                }
            }
        } else {
            old_path
                .parent()
                .map(|p| p.join(&clean_name))
                .unwrap_or_else(|| PathBuf::from(&clean_name))
        };

        let new_label = match old_label.rsplit_once('/') {
            Some((prefix, _)) => format!("{prefix}/{clean_name}"),
            None => clean_name.clone(),
        };

        let target = if self
            .right_files
            .get(file_idx)
            .is_some_and(|e| e.full_path == old_path)
        {
            self.right_files.get_mut(file_idx)
        } else {
            self.right_files
                .iter_mut()
                .find(|e| e.full_path == old_path)
        };
        if let Some(entry) = target {
            entry.full_path = new_path;
            entry.label = new_label;
        }
        if persist {
            self.refresh_right_files();
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            format!(" ✓ 已重命名产物：{clean_name} "),
        ));
        true
    }

    pub fn request_live_fx_refresh(&mut self, manual: bool) {
        if self.fx_refresh_in_flight {
            if manual {
                self.fx_refresh_manual = true;
            }
            return;
        }
        if !self.live_backend {
            if manual {
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2200),
                    " ✓ 已刷新 ¥100 基准汇率 ".into(),
                ));
            }
            return;
        }
        let tx = self.bg_tx.clone();
        let wake = Arc::clone(&self.bg_wakeup);
        self.fx_refresh_in_flight = true;
        self.fx_refresh_manual = manual;
        std::thread::spawn(move || {
            let _ = tx.send(BgEvent::FxRatesLoaded(fetch_cny_fx_rates()));
            wake.store(true, Ordering::Release);
        });
    }

    pub fn toggle_fx_inverted(&mut self) {
        self.fx_inverted = !self.fx_inverted;
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            if self.fx_inverted {
                " ⇄ 汇率反转：100单位外币 兑 人民币(¥) ".into()
            } else {
                " ⇄ 汇率还原：¥100 人民币基准（兑换100人民币所需外币） ".into()
            },
        ));
    }

    pub fn scroll_fx_up(&mut self, delta: u16) {
        self.fx_scroll = self.fx_scroll.saturating_sub(delta);
    }

    pub fn scroll_fx_down(&mut self, delta: u16) {
        self.fx_scroll = self.fx_scroll.saturating_add(delta).min(self.fx_max_scroll);
    }

    pub fn refresh_sessions(&mut self) {
        let prev_id = self.active_session().map(|s| s.id.clone());
        self.quota = load_quota_info();
        self.request_live_quota_refresh();
        self.default_model = load_default_model();
        self.pinned_ids = load_pinned_session_ids();
        #[cfg(not(test))]
        {
            let (ps, pw) = crate::sessions::load_private_mode();
            self.private_session_ids = ps;
            self.private_workspaces = pw;
            let archive_store = load_archive_store();
            self.archived_ids = archive_store.archived_ids.into_iter().collect();
            self.archive_folders = archive_store.folders;
            self.archived_session_folders = archive_store.session_folders.into_iter().collect();
            self.session_models = load_session_models();
        }
        self.sessions = group_sessions_by_workspace_with_pins(
            load_sessions_from_default_db(),
            &self.pinned_ids,
        );
        self.selected_session = prev_id
            .and_then(|id| self.sessions.iter().position(|s| s.id == id))
            .unwrap_or(0);
        self.rebuild_sidebar_tree();
        self.sync_active_session();
        #[cfg(not(test))]
        if self.live_backend {
            self.installed_skills =
                crate::sessions::discover_installed_skills(&self.workspace_path);
            self.categorized_skills =
                crate::sessions::discover_categorized_skills(&self.workspace_path);
        }
    }

    pub fn open_rename_modal(&mut self) {
        if let Some((session_id, title)) = self.active_session().map(|s| {
            let prefill = if self.is_session_private(s) {
                String::new()
            } else {
                s.title.clone()
            };
            (s.id.clone(), prefill)
        }) {
            self.open_rename_modal_for(session_id, title);
        }
    }

    pub fn open_rename_modal_for(&mut self, session_id: String, title: String) {
        self.chat_selection = None;
        self.note_user_input();
        self.modal = ModalState::Prompt(PromptModalState {
            input: InputBuffer::from_text(&title),
            error: None,
            kind: PromptKind::RenameSession { session_id },
        });
    }

    pub fn confirm_rename_modal(&mut self) {
        let ModalState::Prompt(PromptModalState {
            input,
            kind: PromptKind::RenameSession { session_id },
            ..
        }) = std::mem::replace(&mut self.modal, ModalState::None)
        else {
            return;
        };
        let new_title = input.text.trim().to_string();
        if new_title.is_empty() {
            return;
        }
        self.rename_session_by_id(&session_id, &new_title, true);
    }

    pub fn rename_session_by_id(&mut self, session_id: &str, new_title: &str, persist: bool) {
        if persist {
            let _ = rename_session_in_storage(session_id, new_title);
        }
        if let Some(item) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            item.title = new_title.to_string();
        }
        self.rebuild_sidebar_tree();
    }

    pub fn open_delete_modal(&mut self) {
        if let Some((session_id, title)) = self
            .active_session()
            .map(|s| (s.id.clone(), self.display_session_title(s)))
        {
            self.open_delete_modal_for(session_id, title);
        }
    }

    pub fn open_delete_modal_for(&mut self, session_id: String, title: String) {
        self.chat_selection = None;
        self.modal = ModalState::Confirm(ConfirmKind::DeleteSession { session_id, title });
    }

    pub(crate) fn persist_archive_store(&self, persist: bool) {
        if !persist {
            return;
        }
        let store = ArchiveStore {
            archived_ids: self.archived_ids.iter().cloned().collect(),
            folders: self.archive_folders.clone(),
            session_folders: self
                .archived_session_folders
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        let _ = save_archive_store(&store);
    }

    pub fn open_session_context_menu(&mut self, session_idx: usize, anchor_x: u16, anchor_y: u16) {
        if let Some(s) = self.sessions.get(session_idx) {
            self.chat_selection = None;
            let pinned = self.is_session_pinned(&s.id);
            let archived = self.is_session_archived(&s.id);
            let is_priv = self.is_session_private(s);
            let display_title = self.display_session_title(s);
            let mut items = vec![
                SessionMenuAction::Rename,
                SessionMenuAction::TogglePin(pinned),
            ];
            if !self.is_session_running_turn(&s.id) && self.is_session_in_memory_pool(&s.id) {
                items.push(SessionMenuAction::ReleaseWorker);
            }
            if archived {
                items.push(SessionMenuAction::MoveToArchiveFolder);
            }
            items.push(SessionMenuAction::ToggleArchive(archived));
            items.push(SessionMenuAction::TogglePrivate(is_priv));
            items.push(SessionMenuAction::Delete);
            self.modal = ModalState::PopupMenu(PopupMenuState::new(
                anchor_x,
                anchor_y,
                0,
                PopupMenuKind::Session {
                    session_id: s.id.clone(),
                    session_title: display_title,
                    items,
                },
            ));
        }
    }

    pub fn execute_session_menu_action(
        &mut self,
        session_id: String,
        session_title: String,
        action: SessionMenuAction,
        anchor: (u16, u16),
        persist: bool,
    ) {
        match action {
            SessionMenuAction::Rename => {
                let raw_prefill = self
                    .sessions
                    .iter()
                    .find(|s| s.id == session_id)
                    .map(|s| {
                        if self.is_session_private(s) {
                            String::new()
                        } else {
                            s.title.clone()
                        }
                    })
                    .unwrap_or(session_title);
                self.open_rename_modal_for(session_id, raw_prefill);
            }
            SessionMenuAction::TogglePin(_) => {
                self.toggle_pin_session(&session_id, persist);
            }
            SessionMenuAction::ReleaseWorker => {
                self.release_session_worker(&session_id);
            }
            SessionMenuAction::MoveToArchiveFolder => {
                self.open_move_archive_session_menu(session_id, anchor.0, anchor.1);
            }
            SessionMenuAction::ToggleArchive(_) => {
                self.toggle_archive_session(&session_id, persist);
            }
            SessionMenuAction::TogglePrivate(_) => {
                self.toggle_session_private(&session_id, persist);
            }
            SessionMenuAction::Delete => self.open_delete_modal_for(session_id, session_title),
        }
    }

    pub fn toggle_archive_session(&mut self, session_id: &str, persist: bool) -> bool {
        let now_archived = if self.archived_ids.remove(session_id) {
            self.archived_session_folders.remove(session_id);
            false
        } else {
            self.archived_ids.insert(session_id.to_string());
            if self.live_backend {
                evict_persistent_agy_worker(session_id);
            }
            self.resident_pool_session_ids.remove(session_id);
            let _ = self.refresh_resident_pool_from_backend();
            true
        };
        self.persist_archive_store(persist);
        if !now_archived
            && let Some(ws) = self
                .sessions
                .iter()
                .find(|s| s.id == session_id)
                .map(|s| s.workspace.clone())
            && self.collapsed_workspaces.remove(&ws)
        {
            self.persist_collapsed_workspaces_if_live();
        }
        self.rebuild_sidebar_tree();
        let msg = if now_archived {
            " ✓ 已归档至底部归档文件夹 "
        } else {
            " ✓ 已取消归档并恢复至原工作区 "
        };
        self.copy_toast = Some((Instant::now() + Duration::from_millis(2200), msg.into()));
        now_archived
    }

    pub fn open_archive_header_context_menu(&mut self, anchor_x: u16, anchor_y: u16) {
        self.chat_selection = None;
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            0,
            PopupMenuKind::ArchiveHeader {
                items: vec![
                    ArchiveHeaderMenuAction::CreateFolder,
                    ArchiveHeaderMenuAction::ToggleExpand(!self.archive_collapsed),
                ],
            },
        ));
    }

    pub fn execute_archive_header_menu_action(&mut self, action: ArchiveHeaderMenuAction) {
        match action {
            ArchiveHeaderMenuAction::CreateFolder => self.open_create_archive_folder_modal(None),
            ArchiveHeaderMenuAction::ToggleExpand(_) => self.toggle_archive_collapse(),
        }
    }

    pub fn open_archive_folder_context_menu(
        &mut self,
        folder_name: String,
        anchor_x: u16,
        anchor_y: u16,
    ) {
        self.chat_selection = None;
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            0,
            PopupMenuKind::ArchiveFolder {
                folder_name,
                items: vec![
                    ArchiveFolderMenuAction::Rename,
                    ArchiveFolderMenuAction::Delete,
                ],
            },
        ));
    }

    pub fn execute_archive_folder_menu_action(
        &mut self,
        folder_name: String,
        action: ArchiveFolderMenuAction,
        persist: bool,
    ) {
        match action {
            ArchiveFolderMenuAction::Rename => self.open_rename_archive_folder_modal(folder_name),
            ArchiveFolderMenuAction::Delete => self.delete_archive_folder(&folder_name, persist),
        }
    }

    pub fn open_move_archive_session_menu(
        &mut self,
        session_id: String,
        anchor_x: u16,
        anchor_y: u16,
    ) {
        if !self.archived_ids.contains(&session_id) {
            return;
        }
        self.chat_selection = None;
        let mut items = Vec::new();
        if self.archived_session_folders.contains_key(&session_id) {
            items.push(ArchiveMoveTarget::ArchiveRoot);
        }
        for f in &self.archive_folders {
            items.push(ArchiveMoveTarget::ExistingFolder(f.clone()));
        }
        items.push(ArchiveMoveTarget::CreateNewFolder);
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            0,
            PopupMenuKind::MoveArchiveSession { session_id, items },
        ));
    }

    pub fn execute_move_archive_session_target(
        &mut self,
        session_id: String,
        target: ArchiveMoveTarget,
        persist: bool,
    ) {
        match target {
            ArchiveMoveTarget::ArchiveRoot => {
                let _ = self.move_archived_session_to_folder(&session_id, None, persist);
            }
            ArchiveMoveTarget::ExistingFolder(folder) => {
                let _ = self.move_archived_session_to_folder(&session_id, Some(&folder), persist);
            }
            ArchiveMoveTarget::CreateNewFolder => {
                self.open_create_archive_folder_modal(Some(session_id));
            }
        }
    }

    pub fn move_archived_session_to_folder(
        &mut self,
        session_id: &str,
        folder: Option<&str>,
        persist: bool,
    ) -> bool {
        if !self.archived_ids.contains(session_id) {
            return false;
        }
        match folder.map(str::trim).filter(|f| !f.is_empty()) {
            Some(f) => {
                if !self.archive_folders.iter().any(|existing| existing == f) {
                    self.archive_folders.push(f.to_string());
                }
                if self
                    .archived_session_folders
                    .get(session_id)
                    .is_some_and(|cur| cur == f)
                {
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(1800),
                        " 该会话已在此文件夹中 ".into(),
                    ));
                    return false;
                }
                self.archived_session_folders
                    .insert(session_id.to_string(), f.to_string());
                self.archive_collapsed = false;
                self.collapsed_archive_folders.remove(f);
                self.persist_archive_store(persist);
                self.rebuild_sidebar_tree();
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2200),
                    format!(" ✓ 已移动至「{f}」 "),
                ));
                true
            }
            None => {
                if self.archived_session_folders.remove(session_id).is_none() {
                    return false;
                }
                self.archive_collapsed = false;
                self.persist_archive_store(persist);
                self.rebuild_sidebar_tree();
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2200),
                    " ✓ 已移回归档根目录 ".into(),
                ));
                true
            }
        }
    }

    pub fn open_create_archive_folder_modal(&mut self, move_session_id: Option<String>) {
        self.chat_selection = None;
        self.note_user_input();
        self.modal = ModalState::Prompt(PromptModalState {
            input: InputBuffer::default(),
            error: None,
            kind: PromptKind::CreateArchiveFolder { move_session_id },
        });
    }

    pub fn confirm_create_archive_folder_modal(&mut self, persist: bool) -> bool {
        let ModalState::Prompt(PromptModalState {
            input,
            error,
            kind: PromptKind::CreateArchiveFolder { move_session_id },
        }) = &mut self.modal
        else {
            return false;
        };
        let name = input.text.trim().to_string();
        if name.is_empty() {
            *error = Some("文件夹名称不能为空".to_string());
            return false;
        }
        if self.archive_folders.iter().any(|f| f == &name) {
            *error = Some("已存在同名虚拟文件夹".to_string());
            return false;
        }
        let move_sid = move_session_id.clone();
        self.archive_folders.push(name.clone());
        self.archive_collapsed = false;
        self.collapsed_archive_folders.remove(&name);
        let moved = if let Some(sid) = move_sid
            && self.archived_ids.contains(&sid)
        {
            self.archived_session_folders.insert(sid, name.clone());
            true
        } else {
            false
        };
        self.persist_archive_store(persist);
        self.rebuild_sidebar_tree();
        self.close_modal();
        let msg = if moved {
            format!(" ✓ 已创建「{name}」并移入会话 ")
        } else {
            format!(" ✓ 已新建归档文件夹「{name}」 ")
        };
        self.copy_toast = Some((Instant::now() + Duration::from_millis(2200), msg));
        true
    }

    pub fn open_rename_archive_folder_modal(&mut self, old_name: String) {
        self.chat_selection = None;
        self.note_user_input();
        let input = InputBuffer::from_text(&old_name);
        self.modal = ModalState::Prompt(PromptModalState {
            input,
            error: None,
            kind: PromptKind::RenameArchiveFolder { old_name },
        });
    }

    pub fn confirm_rename_archive_folder_modal(&mut self, persist: bool) -> bool {
        let ModalState::Prompt(PromptModalState {
            input,
            error,
            kind: PromptKind::RenameArchiveFolder { old_name },
        }) = &mut self.modal
        else {
            return false;
        };
        let new_name = input.text.trim().to_string();
        if new_name.is_empty() {
            *error = Some("文件夹名称不能为空".to_string());
            return false;
        }
        let old_name = old_name.clone();
        if new_name == old_name {
            self.close_modal();
            return true;
        }
        if self.archive_folders.iter().any(|f| f == &new_name) {
            *error = Some("已存在同名虚拟文件夹".to_string());
            return false;
        }
        if let Some(slot) = self.archive_folders.iter_mut().find(|f| **f == old_name) {
            *slot = new_name.clone();
        } else {
            self.archive_folders.push(new_name.clone());
        }
        for folder_val in self.archived_session_folders.values_mut() {
            if *folder_val == old_name {
                *folder_val = new_name.clone();
            }
        }
        if self.collapsed_archive_folders.remove(&old_name) {
            self.collapsed_archive_folders.insert(new_name.clone());
        }
        self.persist_archive_store(persist);
        self.rebuild_sidebar_tree();
        self.close_modal();
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            format!(" ✓ 已重命名为「{new_name}」 "),
        ));
        true
    }

    pub fn delete_archive_folder(&mut self, folder_name: &str, persist: bool) {
        self.archive_folders.retain(|f| f != folder_name);
        self.collapsed_archive_folders.remove(folder_name);
        self.archived_session_folders
            .retain(|_, v| v != folder_name);
        self.persist_archive_store(persist);
        self.rebuild_sidebar_tree();
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            " ✓ 已删除虚拟文件夹，会话已移回归档根目录 ".into(),
        ));
    }

    pub fn toggle_session_private(&mut self, session_id: &str, persist: bool) -> bool {
        let currently_private = self.is_session_id_private(session_id);
        let now_private = if currently_private {
            let ws_opt = self
                .sessions
                .iter()
                .find(|s| s.id == session_id)
                .map(|s| s.workspace.clone());
            if let Some(ws) = ws_opt
                && self.private_workspaces.remove(&ws)
            {
                let sibling_ids: Vec<String> = self
                    .sessions
                    .iter()
                    .filter(|s| s.workspace == ws && s.id != session_id)
                    .map(|s| s.id.clone())
                    .collect();
                self.private_session_ids.extend(sibling_ids);
            }
            self.private_session_ids.remove(session_id);
            false
        } else {
            self.private_session_ids.insert(session_id.to_string());
            true
        };
        if persist {
            let _ = save_private_mode(&self.private_session_ids, &self.private_workspaces);
        }
        self.invalidate_chat_cache();
        self.rebuild_sidebar_tree();
        let msg = if now_private {
            " ✓ 已开启会话私密模式 "
        } else {
            " ✓ 已关闭会话私密模式 "
        };
        self.copy_toast = Some((Instant::now() + Duration::from_millis(2200), msg.into()));
        now_private
    }

    pub fn toggle_workspace_private(&mut self, workspace: &str, persist: bool) -> bool {
        let currently_private = self.is_workspace_private(workspace);
        let now_private = if currently_private {
            self.private_workspaces.remove(workspace);
            let ids_in_ws: Vec<String> = self
                .sessions
                .iter()
                .filter(|s| s.workspace == workspace)
                .map(|s| s.id.clone())
                .collect();
            for id in ids_in_ws {
                self.private_session_ids.remove(&id);
            }
            false
        } else {
            self.private_workspaces.insert(workspace.to_string());
            true
        };
        if persist {
            let _ = save_private_mode(&self.private_session_ids, &self.private_workspaces);
        }
        self.invalidate_chat_cache();
        self.rebuild_sidebar_tree();
        let msg = if now_private {
            " ✓ 已开启文件夹私密模式 "
        } else {
            " ✓ 已关闭文件夹私密模式 "
        };
        self.copy_toast = Some((Instant::now() + Duration::from_millis(2200), msg.into()));
        now_private
    }

    pub fn toggle_pin_session(&mut self, session_id: &str, persist: bool) -> bool {
        let now_pinned = if self.pinned_ids.remove(session_id) {
            false
        } else {
            self.pinned_ids.insert(session_id.to_string());
            true
        };
        if persist {
            let _ = save_pinned_session_ids(&self.pinned_ids);
        }

        let active_id = self.active_session().map(|s| s.id.clone());
        self.sessions = group_sessions_by_workspace_with_pins(
            std::mem::take(&mut self.sessions),
            &self.pinned_ids,
        );
        if let Some(aid) = active_id
            && let Some(pos) = self.sessions.iter().position(|s| s.id == aid)
        {
            self.selected_session = pos;
        }
        self.rebuild_sidebar_tree();
        let msg = if now_pinned {
            " ✓ 已置顶该会话 "
        } else {
            " ✓ 已取消置顶 "
        };
        self.copy_toast = Some((Instant::now() + Duration::from_millis(2200), msg.into()));
        now_pinned
    }

    /// Appends a daily TODO item (kept only for `today_local_ymd_str()`) without invoking any remote model.
    pub fn add_todo_item(&mut self, raw_text: &str, persist: bool) -> bool {
        let today = today_local_ymd_str();
        if today != self.last_todo_date {
            self.last_todo_date = today.clone();
            prune_expired_todos(&mut self.todos, &today);
            self.todo_scroll = 0;
            self.todo_max_scroll = 0;
        }
        let cleaned = raw_text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .trim()
            .to_string();
        if cleaned.is_empty() {
            return false;
        }
        let next_id = self
            .todos
            .iter()
            .map(|t| t.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.todos.push(TodoItem {
            id: next_id,
            text: cleaned,
            done: false,
            created_date: today,
        });
        self.todo_scroll = usize::MAX;
        self.left_bottom_tab = LeftBottomTab::Todo;
        if persist {
            let _ = save_today_todos(&self.todos);
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            " ✓ 已添加到今日 TODO ".into(),
        ));
        self.note_user_input();
        true
    }

    /// Toggles completion state for the daily TODO item matching `id`.
    pub fn toggle_todo_done(&mut self, id: u64, persist: bool) -> bool {
        let Some(item) = self.todos.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        item.done = !item.done;
        if persist {
            let _ = save_today_todos(&self.todos);
        }
        true
    }

    /// Copies the plain text of the daily TODO item matching `id` to the clipboard.
    pub fn copy_todo_by_id(&mut self, id: u64, copy_to_os: bool) -> bool {
        let Some(text) = self
            .todos
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.text.clone())
        else {
            return false;
        };
        self.copy_snippet(&text, "已复制待办", copy_to_os);
        true
    }

    /// Deletes a daily TODO item matching `id` and optionally persists the updated list.
    pub fn delete_todo_by_id(&mut self, id: u64, persist: bool) -> bool {
        let before = self.todos.len();
        self.todos.retain(|t| t.id != id);
        if self.todos.len() == before {
            return false;
        }
        self.todo_scroll = self.todo_scroll.min(self.todo_max_scroll);
        if persist {
            let _ = save_today_todos(&self.todos);
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            " ✓ 已删除待办 ".into(),
        ));
        true
    }

    pub fn open_todo_context_menu(&mut self, todo_id: u64, anchor_x: u16, anchor_y: u16) -> bool {
        let Some(item) = self.todos.iter().find(|t| t.id == todo_id) else {
            return false;
        };
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            0,
            PopupMenuKind::Todo {
                todo_id,
                todo_title: item.text.replace('\n', " "),
                items: vec![TodoMenuAction::Delete, TodoMenuAction::Copy],
            },
        ));
        true
    }

    pub fn execute_todo_menu_action(
        &mut self,
        todo_id: u64,
        action: TodoMenuAction,
        persist: bool,
    ) {
        match action {
            TodoMenuAction::Delete => {
                let _ = self.delete_todo_by_id(todo_id, persist);
            }
            TodoMenuAction::Copy => {
                let _ = self.copy_todo_by_id(todo_id, persist);
            }
        }
    }

    pub fn scroll_todo_up(&mut self, lines: usize) {
        match self.left_bottom_tab {
            LeftBottomTab::Todo => self.todo_scroll = self.todo_scroll.saturating_sub(lines),
            LeftBottomTab::FxRates => self.scroll_fx_up(lines as u16),
            LeftBottomTab::Schedules => {}
        }
    }

    pub fn scroll_todo_down(&mut self, lines: usize) {
        match self.left_bottom_tab {
            LeftBottomTab::Todo => {
                self.todo_scroll = self
                    .todo_scroll
                    .saturating_add(lines)
                    .min(self.todo_max_scroll)
            }
            LeftBottomTab::FxRates => self.scroll_fx_down(lines as u16),
            LeftBottomTab::Schedules => {}
        }
    }

    pub fn set_todo_scroll_from_scrollbar(&mut self, sb_rect: Rect, mouse_y: u16) {
        let max_s = match self.left_bottom_tab {
            LeftBottomTab::Todo => self.todo_max_scroll,
            LeftBottomTab::FxRates => self.fx_max_scroll as usize,
            LeftBottomTab::Schedules => 0,
        };
        let target = if max_s == 0 || sb_rect.height <= 1 {
            0
        } else {
            let rel = mouse_y.saturating_sub(sb_rect.y).min(sb_rect.height - 1) as usize;
            let denom = (sb_rect.height - 1) as usize;
            (rel * max_s + denom / 2) / denom
        };
        match self.left_bottom_tab {
            LeftBottomTab::Todo => self.todo_scroll = target,
            LeftBottomTab::FxRates => self.fx_scroll = target as u16,
            LeftBottomTab::Schedules => {}
        }
    }

    pub fn confirm_delete_modal(&mut self, persist: bool) {
        let ModalState::Confirm(ConfirmKind::DeleteSession { session_id, .. }) =
            std::mem::replace(&mut self.modal, ModalState::None)
        else {
            return;
        };
        self.delete_session_by_id(&session_id, persist);
    }

    pub fn delete_session_by_id(&mut self, session_id: &str, persist: bool) {
        self.cancel_pending_question_for_session(session_id);
        if let Some(turn) = self.active_agy_turns.remove(session_id) {
            Self::terminate_turn_handle(&turn);
        }
        evict_persistent_agy_worker(session_id);
        self.resident_pool_session_ids.remove(session_id);
        let _ = self.refresh_resident_pool_from_backend();
        self.pending_session_notices.remove(session_id);
        if persist {
            let _ = delete_session_in_storage(session_id);
        }
        if self.pinned_ids.remove(session_id) && persist {
            let _ = save_pinned_session_ids(&self.pinned_ids);
        }
        let removed_archive = self.archived_ids.remove(session_id);
        let removed_folder = self.archived_session_folders.remove(session_id).is_some();
        if removed_archive || removed_folder {
            self.persist_archive_store(persist);
        }
        if self.private_session_ids.remove(session_id) && persist {
            let _ = save_private_mode(&self.private_session_ids, &self.private_workspaces);
        }
        if self.session_models.remove(session_id).is_some() && persist {
            let _ = save_session_models(&self.session_models);
        }
        if let Some(pos) = self.sessions.iter().position(|s| s.id == session_id) {
            let deleting_active = pos == self.selected_session;
            self.sessions.remove(pos);
            if self.sessions.is_empty() {
                self.selected_session = 0;
            } else if deleting_active {
                self.selected_session = pos.min(self.sessions.len() - 1);
            } else if pos < self.selected_session {
                self.selected_session -= 1;
            }
            self.rebuild_sidebar_tree();
            if deleting_active || self.sessions.is_empty() {
                self.sync_active_session();
                self.persist_active_session_if(persist);
            }
        }
    }

    pub fn open_workspace_context_menu(
        &mut self,
        workspace: String,
        workspace_label: String,
        anchor_x: u16,
        anchor_y: u16,
    ) {
        self.chat_selection = None;
        let is_priv = self.is_workspace_private(&workspace);
        let workspace_label = if is_priv {
            mask_title_asterisks(&workspace_label)
        } else {
            workspace_label
        };
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            0,
            PopupMenuKind::Workspace {
                workspace,
                workspace_label,
                items: vec![
                    WorkspaceMenuAction::NewSession,
                    WorkspaceMenuAction::OpenDirectory,
                    WorkspaceMenuAction::OpenTerminal,
                    WorkspaceMenuAction::TogglePrivate(is_priv),
                    WorkspaceMenuAction::AddWorkspace,
                ],
            },
        ));
    }

    pub fn execute_workspace_menu_action(
        &mut self,
        workspace: &str,
        action: WorkspaceMenuAction,
        persist: bool,
    ) {
        match action {
            WorkspaceMenuAction::NewSession => {
                let _ = self.create_session_in_workspace(workspace, persist);
            }
            WorkspaceMenuAction::OpenDirectory => {
                let _ = self.open_workspace_directory(workspace, persist);
            }
            WorkspaceMenuAction::OpenTerminal => {
                let _ = self.open_workspace_terminal(workspace, persist);
            }
            WorkspaceMenuAction::TogglePrivate(_) => {
                self.toggle_workspace_private(workspace, persist);
            }
            WorkspaceMenuAction::AddWorkspace => {
                self.open_add_workspace_modal();
            }
        }
    }

    /// Opens a terminal window (`konsole` / `alacritty` / `xterm`) anchored at `workspace`.
    pub fn open_workspace_terminal(&mut self, workspace: &str, spawn_os: bool) -> bool {
        let dir_path = Path::new(workspace);
        let short_name = self.display_workspace_short_name(workspace);
        if !dir_path.is_dir() {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2600),
                format!(" ⚠ 目录不存在：{short_name} "),
            ));
            return false;
        }
        if spawn_os {
            launch_terminal_detached(workspace);
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            format!(" ✓ 已在此打开终端：{short_name} "),
        ));
        true
    }

    /// Opens the active session's interactive `agy` CLI version inside the system default terminal.
    pub fn open_active_session_in_cli(&mut self, spawn_os: bool) -> bool {
        let active_meta = self
            .active_session()
            .map(|s| (s.id.clone(), s.title.clone(), s.workspace.clone()));
        if let Some((ref sid, _, _)) = active_meta
            && self.active_agy_turns.contains_key(sid)
        {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2800),
                " ⚠ 当前会话正在回复中，请先停止或等待完成后再打开 CLI ".into(),
            ));
            return false;
        }

        let raw_ws = active_meta
            .as_ref()
            .map(|(_, _, w)| w.as_str())
            .filter(|w| !w.trim().is_empty())
            .unwrap_or(self.workspace_path.as_str());
        let target_ws = if Path::new(raw_ws).is_dir() {
            raw_ws.to_string()
        } else {
            std::env::var("HOME").unwrap_or_else(|_| raw_ws.to_string())
        };

        let sid_opt = active_meta.as_ref().map(|(id, _, _)| id.as_str());
        let has_real = sid_opt.is_some_and(has_real_conversation_db);
        let cli_args = build_session_cli_args(sid_opt, has_real);

        if spawn_os {
            if let Some(cid) = sid_opt {
                evict_persistent_agy_worker(cid);
                let removed = self.resident_pool_session_ids.remove(cid);
                let synced = self.refresh_resident_pool_from_backend();
                if removed || synced {
                    self.rebuild_sidebar_tree();
                }
            }
            launch_session_cli_in_default_terminal(&target_ws, resolve_agy_binary(), cli_args);
        }

        let toast = if has_real && let Some((_, title, _)) = active_meta {
            format!(" ✓ 已在默认终端打开 CLI 会话：{title} ")
        } else {
            let short_ws = self.display_workspace_short_name(&target_ws);
            format!(" ✓ 已在默认终端打开 CLI：{short_ws} ")
        };
        self.copy_toast = Some((Instant::now() + Duration::from_millis(2600), toast));
        true
    }

    pub fn open_add_workspace_modal(&mut self) {
        self.chat_selection = None;
        self.note_user_input();
        self.modal = ModalState::Prompt(PromptModalState {
            input: InputBuffer::default(),
            error: None,
            kind: PromptKind::AddWorkspace,
        });
    }

    pub fn confirm_add_workspace_modal(&mut self, persist: bool) -> bool {
        let ModalState::Prompt(PromptModalState {
            input,
            kind: PromptKind::AddWorkspace,
            ..
        }) = std::mem::replace(&mut self.modal, ModalState::None)
        else {
            return false;
        };
        let raw = input.text.trim();
        let resolved = expand_home_tilde(raw);
        if resolved.is_empty() || !Path::new(&resolved).is_dir() {
            self.modal = ModalState::Prompt(PromptModalState {
                input,
                error: Some("目录不存在或无效，请输入有效的本地文件夹路径".into()),
                kind: PromptKind::AddWorkspace,
            });
            return false;
        }
        let _ = self.create_session_in_workspace(&resolved, persist);
        let short_name = self.display_workspace_short_name(&resolved);
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2600),
            format!(" ✓ 已挂载工作区：{short_name} "),
        ));
        true
    }

    pub fn toggle_exec_mode(&mut self) {
        self.exec_mode = self.exec_mode.toggle();
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            format!(" ✓ 执行模式：{} ", self.exec_mode.label()),
        ));
    }

    /// Opens the workspace folder in the system file manager (`xdg-open` / `kioclient` / `dolphin`)
    /// without blocking the TUI or leaking stderr onto the alternate screen.
    pub fn open_workspace_directory(&mut self, workspace: &str, spawn_os: bool) -> bool {
        let dir_path = Path::new(workspace);
        let short_name = self.display_workspace_short_name(workspace);
        if !dir_path.is_dir() {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2600),
                format!(" ⚠ 目录不存在：{short_name} "),
            ));
            return false;
        }
        if spawn_os {
            launch_file_manager_detached(workspace);
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            format!(" ✓ 已打开目录：{short_name} "),
        ));
        true
    }

    /// Creates a new session under `workspace`, places it at the top of that workspace's group,
    /// expands the workspace, and switches focus immediately to the newly created session.
    pub fn create_session_in_workspace(&mut self, workspace: &str, persist: bool) -> SessionItem {
        let title = self.next_new_session_title(workspace);
        let new_item = if persist {
            create_session_in_storage(workspace, &title).unwrap_or_else(|_| SessionItem {
                id: generate_session_uuid(),
                title: title.clone(),
                preview: String::new(),
                workspace: workspace.to_string(),
                updated_at: now_local_datetime_str(),
            })
        } else {
            SessionItem {
                id: generate_session_uuid(),
                title,
                preview: String::new(),
                workspace: workspace.to_string(),
                updated_at: now_local_datetime_str(),
            }
        };

        let new_id = new_item.id.clone();
        if self.collapsed_workspaces.remove(workspace) {
            self.persist_collapsed_workspaces_if_live();
        }

        // Insert right at the top of this workspace's contiguous group (or at top if new workspace)
        if let Some(first_pos) = self.sessions.iter().position(|s| s.workspace == workspace) {
            self.sessions.insert(first_pos, new_item.clone());
        } else {
            self.sessions.insert(0, new_item.clone());
        }
        self.sessions = group_sessions_by_workspace_with_pins(
            std::mem::take(&mut self.sessions),
            &self.pinned_ids,
        );
        self.selected_session = self
            .sessions
            .iter()
            .position(|s| s.id == new_id)
            .unwrap_or(0);

        self.rebuild_sidebar_tree();
        self.sync_active_session();
        self.persist_active_session_if(persist);
        new_item
    }

    pub(crate) fn next_new_session_title(&self, workspace: &str) -> String {
        let base = "新会话";
        let exists = |candidate: &str| {
            self.sessions
                .iter()
                .any(|s| s.workspace == workspace && s.title == candidate)
        };
        if !exists(base) {
            return base.to_string();
        }
        let mut idx = 2usize;
        loop {
            let candidate = format!("{base} {idx}");
            if !exists(&candidate) {
                return candidate;
            }
            idx += 1;
        }
    }
}
