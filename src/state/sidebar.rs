use crate::runtime::RuntimePort;
#[cfg(not(test))]
use crate::sessions::{ARCHIVE_STORE_FILE, PRIVATE_MODE_STORE, SESSION_MODELS_STORE};
use crate::sessions::{
    ArchiveStore, NativeFileDialogOutcome, PINNED_SESSIONS_STORE, PinnedStore, PrivacyTarget,
    RightFileKind, SessionItem, TodoItem, build_session_cli_args, collect_right_panel_files,
    collect_token_usage_summary, fetch_cny_fx_rates, group_sessions_by_workspace_with_pins,
    has_real_conversation_db, load_default_model, load_quota_info, load_sessions_from_default_db,
    mask_title_asterisks, pick_workspace_dir_via_os_dialog, prune_expired_todos,
    resolve_agy_binary, today_local_ymd_str,
};
use crate::state::{
    App, ArchiveFolderMenuAction, ArchiveHeaderMenuAction, ArchiveMoveTarget, ArchiveTreeRow,
    BgEvent, ConfirmKind, InputBuffer, LeftBottomTab, ModalState, OutlineMenuAction, PinnedTreeRow,
    PopupMenuKind, PopupMenuState, PromptKind, PromptModalState, RightFileMenuAction,
    RightSidebarTab, SessionMenuAction, SidebarSessionFilter, SidebarTreeRow, TodoMenuAction,
    TokenStatsTab, WorkspaceMenuAction, expand_home_tilde, launch_file_manager_detached,
    launch_terminal_detached, scrollbar_ratio_offset, step_u, workspace_basename,
    workspace_parent_and_base,
};
use ratatui::layout::Rect;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn count_ws_basenames<'a>(iter: impl Iterator<Item = &'a str>) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for ws in iter {
        *counts.entry(workspace_basename(ws)).or_insert(0) += 1;
    }
    counts
}

impl App {
    pub(crate) fn set_toast(&mut self, ms: u64, msg: impl Into<String>) {
        self.copy_toast = Some((Instant::now() + Duration::from_millis(ms), msg.into()));
    }

    pub(crate) fn open_popup(&mut self, x: u16, y: u16, selected: usize, kind: PopupMenuKind) {
        self.chat_selection = None;
        self.modal = ModalState::PopupMenu(PopupMenuState::new(x, y, selected, kind));
    }

    pub(crate) fn open_prompt(&mut self, text: &str, kind: PromptKind) {
        self.chat_selection = None;
        self.note_user_input();
        self.modal = ModalState::Prompt(PromptModalState {
            input: InputBuffer::from_text(text),
            error: None,
            kind,
        });
    }

    pub fn is_session_pinned(&self, sid: &str) -> bool {
        self.pinned_ids.contains(sid)
    }
    pub fn is_workspace_pinned(&self, ws: &str) -> bool {
        self.pinned_workspaces.contains(ws)
    }
    pub fn pinned_item_count(&self) -> usize {
        self.pinned_tree_rows
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    PinnedTreeRow::PinnedSession { .. } | PinnedTreeRow::WorkspaceHeader { .. }
                )
            })
            .count()
    }
    pub(crate) fn persist_pinned_store(&self) {
        if !self.runtime.is_live() {
            return;
        }
        self.runtime.save_pinned(&PinnedStore {
            sessions: self.pinned_ids.iter().cloned().collect(),
            workspaces: self.pinned_workspaces.iter().cloned().collect(),
        });
    }
    pub fn toggle_pinned_section_collapse(&mut self) {
        self.pinned_section_collapsed = !self.pinned_section_collapsed;
        if self.pinned_section_collapsed {
            self.pinned_scroll_offset = 0;
        }
    }
    pub fn toggle_pinned_workspace_expand(&mut self, workspace: &str) {
        if !self.expanded_pinned_workspaces.remove(workspace) {
            self.expanded_pinned_workspaces.insert(workspace.into());
        }
        self.rebuild_sidebar_tree();
    }
    pub fn scroll_pinned(&mut self, delta: isize, visible_h: usize) {
        let max_s = self.pinned_tree_rows.len().saturating_sub(visible_h.max(1));
        self.pinned_scroll_offset = step_u(self.pinned_scroll_offset, delta, max_s);
    }
    pub fn is_session_archived(&self, sid: &str) -> bool {
        self.archived_ids.contains(sid)
    }
    pub fn is_privacy_target_masked(&self, target: PrivacyTarget) -> bool {
        self.global_privacy && self.privacy_policy.covers(target)
    }
    pub fn mask_if_private(&self, target: PrivacyTarget, raw: &str) -> String {
        if self.is_privacy_target_masked(target) {
            mask_title_asterisks(raw)
        } else {
            raw.replace(['\r', '\n'], " ")
        }
    }
    pub fn display_account_email(&self) -> Option<String> {
        let email = self
            .logged_in_account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some(self.mask_if_private(PrivacyTarget::AccountEmail, email))
    }
    pub fn set_global_privacy(&mut self, enabled: bool) {
        self.global_privacy = enabled;
        self.global_privacy_unmasked_sessions.clear();
        self.global_privacy_unmasked_workspaces.clear();
        self.rebuild_sidebar_tree();
        self.invalidate_chat_cache();
        self.set_toast(
            2200,
            if enabled {
                " ✓ 已开启一键隐私 "
            } else {
                " ✓ 已关闭一键隐私 "
            },
        );
    }
    pub fn toggle_global_privacy(&mut self) {
        self.set_global_privacy(!self.global_privacy);
    }
    pub fn is_workspace_private(&self, ws: &str) -> bool {
        if self.is_privacy_target_masked(PrivacyTarget::WorkspaceName) {
            !self.global_privacy_unmasked_workspaces.contains(ws)
        } else {
            self.private_workspaces.contains(ws)
        }
    }
    pub fn is_session_private(&self, s: &SessionItem) -> bool {
        if self.global_privacy && self.global_privacy_unmasked_sessions.contains(&s.id) {
            return false;
        }
        self.is_privacy_target_masked(PrivacyTarget::SessionTitle)
            || self.is_workspace_private(&s.workspace)
            || self.private_session_ids.contains(&s.id)
    }
    pub fn is_session_id_private(&self, sid: &str) -> bool {
        self.sessions
            .iter()
            .find(|s| s.id == sid)
            .is_some_and(|s| self.is_session_private(s))
    }
    pub fn display_workspace_label(&self, ws: &str, raw: &str) -> String {
        if self.is_workspace_private(ws) {
            mask_title_asterisks(raw)
        } else {
            raw.replace(['\r', '\n'], " ")
        }
    }
    pub fn display_workspace_short_name(&self, ws: &str) -> String {
        self.display_workspace_label(ws, &workspace_basename(ws))
    }
    pub fn display_session_title(&self, s: &SessionItem) -> String {
        if self.is_session_private(s) {
            mask_title_asterisks(&s.title)
        } else {
            s.title.replace(['\r', '\n'], " ")
        }
    }

    fn ws_disambiguated_label(&self, ws: &str, counts: &HashMap<String, usize>) -> String {
        let base = workspace_basename(ws);
        let raw = if counts.get(&base).copied().unwrap_or(0) > 1 {
            workspace_parent_and_base(ws)
        } else {
            base
        };
        self.display_workspace_label(ws, &raw)
    }

    pub fn sidebar_matches_session(&self, s: &SessionItem) -> bool {
        let q = self.sidebar_search_query.text.trim();
        if q.is_empty() {
            return true;
        }
        if self.is_session_private(s) {
            return false;
        }
        let n = q.to_lowercase();
        s.title.to_lowercase().contains(&n)
            || s.preview.to_lowercase().contains(&n)
            || (!self.is_workspace_private(&s.workspace) && s.workspace.to_lowercase().contains(&n))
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

    pub fn is_session_working_locally(&self, sid: &str) -> bool {
        self.is_session_running_turn(sid) || self.has_pending_question_for_session(sid)
    }
    pub fn is_session_in_memory_pool(&self, sid: &str) -> bool {
        self.resident_pool_session_ids.contains(sid)
    }
    pub fn is_session_resident_in_memory(&self, sid: &str) -> bool {
        self.is_session_working_locally(sid) || self.resident_pool_session_ids.contains(sid)
    }
    fn count_unarchived(&self, pred: impl Fn(&SessionItem) -> bool) -> usize {
        self.sessions
            .iter()
            .filter(|s| !self.archived_ids.contains(&s.id) && pred(s))
            .count()
    }
    pub fn working_sessions_count(&self) -> usize {
        self.count_unarchived(|s| self.is_session_working_locally(&s.id))
    }
    pub fn resident_sessions_count(&self) -> usize {
        self.count_unarchived(|s| self.is_session_resident_in_memory(&s.id))
    }
    pub fn unarchived_sessions_count(&self) -> usize {
        self.count_unarchived(|_| true)
    }

    pub fn refresh_resident_pool_from_backend(&mut self) -> bool {
        if !self.runtime.is_live() {
            return false;
        }
        let sec_map = self.session_segments.secondary_backend_to_logical();
        let mut latest: HashSet<String> = self
            .runtime
            .alive_workers()
            .into_iter()
            .map(|id| sec_map.get(&id).cloned().unwrap_or(id))
            .collect();
        for id in self.active_agy_turns.keys() {
            latest.remove(id);
        }
        let diff = latest != self.resident_pool_session_ids;
        if diff {
            self.resident_pool_session_ids = latest;
        }
        diff
    }

    pub fn sync_resident_pool_and_rebuild(&mut self) {
        if self.refresh_resident_pool_from_backend() {
            self.rebuild_sidebar_tree();
        }
    }

    pub(crate) fn evict_worker_and_sync(&mut self, sid: &str) {
        for bid in self.session_segments.all_backend_ids_for(sid) {
            self.runtime.evict_worker(&bid);
        }
        self.resident_pool_session_ids.remove(sid);
        let _ = self.refresh_resident_pool_from_backend();
    }

    pub fn set_sidebar_filter(&mut self, filter: SidebarSessionFilter) {
        if self.sidebar_filter != filter {
            self.sidebar_filter = filter;
            *self.session_list_state.offset_mut() = 0;
            self.sidebar_scroll_offset = 0;
        }
        self.rebuild_sidebar_tree();
    }

    pub fn open_sidebar_filter_menu(&mut self, x: u16, y: u16) {
        self.sidebar_search_active = false;
        let sel = SidebarSessionFilter::ALL_ITEMS
            .iter()
            .position(|&f| f == self.sidebar_filter)
            .unwrap_or(0);
        self.modal =
            ModalState::PopupMenu(PopupMenuState::new(x, y, sel, PopupMenuKind::SidebarFilter));
    }

    pub fn scroll_sidebar(&mut self, delta: isize, visible_h: usize) {
        let vh = visible_h.max(1);
        let off = step_u(
            self.session_list_state.offset(),
            delta,
            self.sidebar_tree_rows.len().saturating_sub(vh),
        );
        *self.session_list_state.offset_mut() = off;
        self.sidebar_scroll_offset = off;
        if self
            .session_list_state
            .selected()
            .is_some_and(|s| s < off || s >= off + vh)
        {
            self.session_list_state.select(None);
        }
    }

    pub fn rebuild_sidebar_tree(&mut self) {
        self.pinned_tree_rows.clear();
        self.sidebar_tree_rows.clear();
        self.archived_tree_indices.clear();
        self.archive_tree_rows.clear();
        if self.sessions.is_empty() {
            self.session_list_state.select(None);
            self.pinned_scroll_offset = 0;
            self.archive_scroll_offset = 0;
            return;
        }

        let searching = !self.sidebar_search_query.text.trim().is_empty();
        let all_unarchived_ws: HashSet<&str> = self
            .sessions
            .iter()
            .filter(|s| !self.archived_ids.contains(&s.id))
            .map(|s| s.workspace.as_str())
            .collect();
        let all_unarchived_counts = count_ws_basenames(all_unarchived_ws.into_iter());

        let mut pinned_sess_indices: Vec<usize> = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| !self.archived_ids.contains(&s.id) && self.pinned_ids.contains(&s.id))
            .map(|(i, _)| i)
            .collect();
        pinned_sess_indices.sort_by(|&a, &b| {
            self.sessions[b]
                .updated_at
                .cmp(&self.sessions[a].updated_at)
                .then_with(|| a.cmp(&b))
        });
        for session_idx in pinned_sess_indices {
            let ws = &self.sessions[session_idx].workspace;
            let badge = self.ws_disambiguated_label(ws, &all_unarchived_counts);
            self.pinned_tree_rows.push(PinnedTreeRow::PinnedSession {
                session_idx,
                workspace_badge: badge,
            });
        }

        let mut pinned_ws_buckets: HashMap<String, (String, Vec<usize>)> = HashMap::new();
        for (idx, s) in self.sessions.iter().enumerate() {
            if self.archived_ids.contains(&s.id) || !self.pinned_workspaces.contains(&s.workspace) {
                continue;
            }
            let entry = pinned_ws_buckets
                .entry(s.workspace.clone())
                .or_insert_with(|| (s.updated_at.clone(), Vec::new()));
            if s.updated_at > entry.0 {
                entry.0 = s.updated_at.clone();
            }
            if !self.pinned_ids.contains(&s.id) {
                entry.1.push(idx);
            }
        }
        let mut pinned_ws_list: Vec<(String, String, Vec<usize>)> = pinned_ws_buckets
            .into_iter()
            .map(|(ws, (latest, mut idxs))| {
                idxs.sort_by(|&a, &b| {
                    self.sessions[b]
                        .updated_at
                        .cmp(&self.sessions[a].updated_at)
                        .then_with(|| a.cmp(&b))
                });
                (ws, latest, idxs)
            })
            .collect();
        pinned_ws_list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        for (ws, _, children) in pinned_ws_list {
            let label = self.ws_disambiguated_label(&ws, &all_unarchived_counts);
            let collapsed = !self.expanded_pinned_workspaces.contains(&ws);
            let contains_active = children.contains(&self.selected_session);
            self.pinned_tree_rows.push(PinnedTreeRow::WorkspaceHeader {
                workspace: ws,
                label,
                count: children.len(),
                collapsed,
                contains_active,
            });
            if !collapsed {
                let len = children.len();
                for (pos, session_idx) in children.into_iter().enumerate() {
                    self.pinned_tree_rows
                        .push(PinnedTreeRow::WorkspaceSessionLeaf {
                            session_idx,
                            is_last_in_group: pos + 1 == len,
                        });
                }
            }
        }
        self.pinned_scroll_offset = self
            .pinned_scroll_offset
            .min(self.pinned_tree_rows.len().saturating_sub(1));

        let exclude_pinned = self.sidebar_filter == SidebarSessionFilter::All && !searching;
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for (idx, s) in self.sessions.iter().enumerate() {
            if !self.sidebar_matches_session(s) {
                continue;
            }
            if self.archived_ids.contains(&s.id) {
                self.archived_tree_indices.push(idx);
            } else if exclude_pinned
                && (self.pinned_ids.contains(&s.id)
                    || self.pinned_workspaces.contains(&s.workspace))
            {
                continue;
            } else if let Some((last_ws, idxs)) = groups.last_mut()
                && last_ws == &s.workspace
            {
                idxs.push(idx);
            } else {
                groups.push((s.workspace.clone(), vec![idx]));
            }
        }

        let (sessions, pinned) = (&self.sessions, &self.pinned_ids);
        self.archived_tree_indices.sort_by(|&a, &b| {
            pinned
                .contains(&sessions[b].id)
                .cmp(&pinned.contains(&sessions[a].id))
                .then_with(|| sessions[b].updated_at.cmp(&sessions[a].updated_at))
                .then_with(|| a.cmp(&b))
        });

        let valid: HashSet<&str> = self.archive_folders.iter().map(String::as_str).collect();
        let (mut buckets, mut roots): (HashMap<String, Vec<usize>>, Vec<usize>) =
            (HashMap::new(), Vec::new());
        for &idx in &self.archived_tree_indices {
            if let Some(f) = self.archived_session_folders.get(&self.sessions[idx].id)
                && valid.contains(f.as_str())
            {
                buckets.entry(f.clone()).or_default().push(idx);
            } else {
                roots.push(idx);
            }
        }
        let push_arch_leaves =
            |rows: &mut Vec<ArchiveTreeRow>, idxs: Vec<usize>, folder: Option<String>| {
                let len = idxs.len();
                for (p, session_idx) in idxs.into_iter().enumerate() {
                    rows.push(ArchiveTreeRow::SessionLeaf {
                        session_idx,
                        folder_name: folder.clone(),
                        is_last_in_group: p + 1 == len,
                    });
                }
            };
        for folder in self.archive_folders.clone() {
            let idxs = buckets.remove(&folder).unwrap_or_default();
            if searching && idxs.is_empty() {
                continue;
            }
            let collapsed = !searching && self.collapsed_archive_folders.contains(&folder);
            self.archive_tree_rows.push(ArchiveTreeRow::FolderHeader {
                folder_name: folder.clone(),
                count: idxs.len(),
                collapsed,
                contains_active: idxs.contains(&self.selected_session),
            });
            if !collapsed {
                push_arch_leaves(&mut self.archive_tree_rows, idxs, Some(folder));
            }
        }
        push_arch_leaves(&mut self.archive_tree_rows, roots, None);
        self.archive_scroll_offset = self
            .archive_scroll_offset
            .min(self.archive_tree_rows.len().saturating_sub(1));

        if self.sidebar_filter == SidebarSessionFilter::All {
            if groups.is_empty() {
                self.session_list_state.select(None);
                return;
            }
            let counts = count_ws_basenames(groups.iter().map(|(w, _)| w.as_str()));
            let mut target = None;
            for (ws, idxs) in groups {
                let label = self.ws_disambiguated_label(&ws, &counts);
                let collapsed = !searching && self.collapsed_workspaces.contains(&ws);
                let contains_active = idxs.contains(&self.selected_session);
                let hdr = self.sidebar_tree_rows.len();
                self.sidebar_tree_rows
                    .push(SidebarTreeRow::WorkspaceHeader {
                        workspace: ws,
                        label,
                        count: idxs.len(),
                        collapsed,
                        contains_active,
                    });
                if collapsed {
                    if contains_active {
                        target = Some(hdr);
                    }
                } else {
                    let len = idxs.len();
                    for (p, session_idx) in idxs.into_iter().enumerate() {
                        if session_idx == self.selected_session {
                            target = Some(self.sidebar_tree_rows.len());
                        }
                        self.sidebar_tree_rows.push(SidebarTreeRow::SessionLeaf {
                            session_idx,
                            is_last_in_group: p + 1 == len,
                        });
                    }
                }
            }
            self.session_list_state.select(target);
            return;
        }

        let unique_ws: HashSet<&str> = self
            .sessions
            .iter()
            .filter(|s| !self.archived_ids.contains(&s.id))
            .map(|s| s.workspace.as_str())
            .collect();
        let counts = count_ws_basenames(unique_ws.into_iter());
        let mut flat: Vec<usize> = self
            .sessions
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                !self.archived_ids.contains(&s.id)
                    && self.sidebar_matches_session(s)
                    && match self.sidebar_filter {
                        SidebarSessionFilter::Working => self.is_session_working_locally(&s.id),
                        SidebarSessionFilter::Resident => self.is_session_resident_in_memory(&s.id),
                        SidebarSessionFilter::RecentlyActive => true,
                        SidebarSessionFilter::All => false,
                    }
            })
            .map(|(i, _)| i)
            .collect();
        let rank = |s: &SessionItem| -> u8 {
            match self.sidebar_filter {
                SidebarSessionFilter::Working => {
                    u8::from(self.has_pending_question_for_session(&s.id))
                }
                SidebarSessionFilter::Resident => {
                    if self.has_pending_question_for_session(&s.id) {
                        3
                    } else if self.is_session_running_turn(&s.id) {
                        2
                    } else if self.is_session_in_memory_pool(&s.id) {
                        1
                    } else {
                        0
                    }
                }
                _ => 0,
            }
        };
        flat.sort_by(|&a, &b| {
            rank(&self.sessions[b])
                .cmp(&rank(&self.sessions[a]))
                .then_with(|| {
                    self.sessions[b]
                        .updated_at
                        .cmp(&self.sessions[a].updated_at)
                })
                .then_with(|| a.cmp(&b))
        });
        if flat.is_empty() {
            self.session_list_state.select(None);
            *self.session_list_state.offset_mut() = 0;
            self.sidebar_scroll_offset = 0;
            return;
        }
        let mut target = None;
        for session_idx in flat {
            let badge = self.ws_disambiguated_label(&self.sessions[session_idx].workspace, &counts);
            if session_idx == self.selected_session {
                target = Some(self.sidebar_tree_rows.len());
            }
            self.sidebar_tree_rows.push(SidebarTreeRow::FlatSession {
                session_idx,
                workspace_badge: badge,
            });
        }
        self.session_list_state.select(target);
    }

    pub fn toggle_workspace_collapse(&mut self, workspace: &str) {
        if !self.collapsed_workspaces.remove(workspace) {
            self.collapsed_workspaces.insert(workspace.into());
        }
        self.runtime
            .save_collapsed_workspaces(&self.collapsed_workspaces);
        self.rebuild_sidebar_tree();
    }

    pub fn toggle_archive_collapse(&mut self) {
        self.archive_collapsed = !self.archive_collapsed;
        if self.archive_collapsed {
            self.archive_scroll_offset = 0;
        }
    }

    pub fn scroll_archive(&mut self, delta: isize, visible_h: usize) {
        let max_s = self
            .archive_tree_rows
            .len()
            .saturating_sub(visible_h.max(1));
        self.archive_scroll_offset = step_u(self.archive_scroll_offset, delta, max_s);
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
            if !self.archived_ids.contains(&s.id) {
                has_ws = true;
                if !self.collapsed_workspaces.contains(&s.workspace) {
                    return false;
                }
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
            self.set_toast(1800, " ▾ 已展开全部工作区 ");
        } else {
            self.collapsed_workspaces = self
                .sessions
                .iter()
                .filter(|s| !self.archived_ids.contains(&s.id))
                .map(|s| s.workspace.clone())
                .collect();
            self.archive_collapsed = true;
            self.archive_scroll_offset = 0;
            self.set_toast(1800, " ▸ 已折叠全部工作区 ");
        }
        self.runtime
            .save_collapsed_workspaces(&self.collapsed_workspaces);
        self.rebuild_sidebar_tree();
    }

    fn expand_container_for_session(&mut self, idx: usize, persist_ws: bool) {
        let Some(s) = self.sessions.get(idx) else {
            return;
        };
        let (sid, ws) = (s.id.clone(), s.workspace.clone());
        if self.archived_ids.contains(&sid) {
            self.archive_collapsed = false;
            if let Some(f) = self.archived_session_folders.get(&sid).cloned() {
                self.collapsed_archive_folders.remove(&f);
            }
        } else if self.pinned_ids.contains(&sid) {
            self.pinned_section_collapsed = false;
        } else if self.pinned_workspaces.contains(&ws) {
            self.pinned_section_collapsed = false;
            self.expanded_pinned_workspaces.insert(ws);
        } else if self.collapsed_workspaces.remove(&ws) && persist_ws {
            self.runtime
                .save_collapsed_workspaces(&self.collapsed_workspaces);
        }
    }

    pub fn select_session_index(&mut self, idx: usize) {
        if idx >= self.sessions.len() {
            return;
        }
        self.expand_container_for_session(idx, true);
        let changed = self.selected_session != idx;
        self.selected_session = idx;
        self.rebuild_sidebar_tree();
        if changed {
            self.sync_active_session();
        }
    }

    pub(crate) fn visible_session_indices(&self) -> Vec<usize> {
        let searching = !self.sidebar_search_query.text.trim().is_empty();
        let mut seen = HashSet::new();
        let mut vis = Vec::new();
        let mut push_unique = |idx: usize| {
            if seen.insert(idx) {
                vis.push(idx);
            }
        };
        if !self.pinned_section_collapsed {
            for r in &self.pinned_tree_rows {
                if let PinnedTreeRow::PinnedSession { session_idx, .. }
                | PinnedTreeRow::WorkspaceSessionLeaf { session_idx, .. } = r
                {
                    push_unique(*session_idx);
                }
            }
        }
        for r in &self.sidebar_tree_rows {
            if let SidebarTreeRow::SessionLeaf { session_idx, .. }
            | SidebarTreeRow::FlatSession { session_idx, .. } = r
            {
                push_unique(*session_idx);
            }
        }
        if !self.archive_collapsed || searching {
            for r in &self.archive_tree_rows {
                if let ArchiveTreeRow::SessionLeaf { session_idx, .. } = r {
                    push_unique(*session_idx);
                }
            }
        }
        vis
    }

    pub fn step_session(&mut self, dir: isize) {
        if self.sessions.is_empty() || dir == 0 {
            return;
        }
        let visible = self.visible_session_indices();
        if visible.is_empty() {
            if self.sidebar_filter == SidebarSessionFilter::All {
                self.expand_container_for_session(self.selected_session, false);
                self.rebuild_sidebar_tree();
            }
            return;
        }
        let next = match visible.iter().position(|&i| i == self.selected_session) {
            Some(pos) if dir < 0 && pos > 0 => visible[pos - 1],
            Some(pos) if dir > 0 && pos + 1 < visible.len() => visible[pos + 1],
            Some(_) => return,
            None => {
                if dir < 0 {
                    *visible.last().unwrap()
                } else {
                    visible[0]
                }
            }
        };
        self.selected_session = next;
        self.rebuild_sidebar_tree();
        self.sync_active_session();
    }

    pub fn step_workspace(&mut self, dir: isize) {
        let Some(curr_ws) = self
            .active_session()
            .filter(|s| !self.is_session_archived(&s.id))
            .map(|s| s.workspace.clone())
        else {
            return;
        };
        let mut starts: Vec<(String, usize)> = Vec::new();
        for (i, s) in self.sessions.iter().enumerate() {
            if !self.is_session_archived(&s.id)
                && starts.last().is_none_or(|(w, _)| w != &s.workspace)
            {
                starts.push((s.workspace.clone(), i));
            }
        }
        if let Some(pos) = starts.iter().position(|(w, _)| w == &curr_ws)
            && let Some(idx) = if dir < 0 && pos > 0 {
                Some(starts[pos - 1].1)
            } else if dir > 0 && pos + 1 < starts.len() {
                Some(starts[pos + 1].1)
            } else {
                None
            }
        {
            self.select_session_index(idx);
        }
    }

    pub fn refresh_token_usage(&mut self) {
        if self.runtime.is_live() {
            let aid = self.active_session().map(|s| s.id.clone());
            self.token_usage = collect_token_usage_summary(&self.sessions, aid.as_deref());
        }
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
            self.refresh_token_usage();
        }
    }

    fn resolve_heatmap_month_idx(&self, today_ymd: &str) -> (Vec<(i64, u32)>, usize) {
        let months =
            crate::sessions::available_heatmap_months(&self.token_usage.daily_totals, today_ymd);
        let idx = self
            .heatmap_month
            .and_then(|t| months.iter().position(|ym| *ym == t))
            .unwrap_or_else(|| months.len().saturating_sub(1));
        (months, idx)
    }

    pub fn active_heatmap_month_state(&self, today_ymd: &str) -> ((i64, u32), bool, bool) {
        let (months, idx) = self.resolve_heatmap_month_idx(today_ymd);
        (months[idx], idx > 0, idx + 1 < months.len())
    }

    pub fn step_heatmap_month(&mut self, delta: isize) {
        let (months, cur) = self.resolve_heatmap_month_idx(&today_local_ymd_str());
        if months.is_empty() {
            return;
        }
        let (cy, cm) = months[cur];
        if (delta < 0 && cur == 0) || (delta > 0 && cur + 1 >= months.len()) {
            self.heatmap_month = Some((cy, cm));
            let which = if delta < 0 {
                "最早有记录的月份"
            } else {
                "当前最新月份"
            };
            return self.set_toast(2200, format!(" ℹ 已是{which}（{cy:04}年{cm:02}月） "));
        }
        let (ny, nm) = months[step_u(cur, delta, months.len() - 1)];
        self.heatmap_month = Some((ny, nm));
        self.set_toast(1600, format!(" 📅 热力图：{ny:04}年{nm:02}月 "));
    }

    pub fn scroll_token_stats(&mut self, delta: isize) {
        self.token_usage_scroll =
            step_u(self.token_usage_scroll, delta, self.token_usage_max_scroll);
    }
    pub fn set_token_stats_scroll_from_scrollbar(&mut self, sb_rect: Rect, mouse_y: u16) {
        self.token_usage_scroll =
            scrollbar_ratio_offset(sb_rect, mouse_y, self.token_usage_max_scroll);
    }
    pub fn switch_right_sidebar_tab(&mut self, tab: RightSidebarTab) {
        if self.right_sidebar_tab != tab {
            self.right_sidebar_tab = tab;
            self.outline_scrollbar_dragging = false;
        }
    }

    pub fn refresh_right_files(&mut self) {
        let Some(s) = self.active_session().cloned() else {
            self.right_files.clear();
            self.files_scroll = 0;
            return;
        };
        if !self.runtime.is_live() || cfg!(test) {
            self.right_files = collect_right_panel_files(&s.workspace, &s.id, &s.title);
            self.files_scroll = self
                .files_scroll
                .min(self.right_files.len().saturating_sub(1) as u16);
            return;
        }
        if self.right_files_in_flight {
            return;
        }
        self.right_files_in_flight = true;
        let (tx, wake) = (self.bg_tx.clone(), Arc::clone(&self.bg_wakeup));
        std::thread::spawn(move || {
            let files = collect_right_panel_files(&s.workspace, &s.id, &s.title);
            let _ = tx.send(BgEvent::RightFilesRefreshed {
                session_id: s.id,
                workspace: s.workspace,
                files,
            });
            wake.store(true, Ordering::Release);
        });
    }

    pub fn scroll_outline(&mut self, delta: isize, visible_h: usize) {
        let max_s = self
            .chat_cache
            .outline
            .len()
            .saturating_sub(visible_h.max(1));
        self.outline_scroll = step_u(self.outline_scroll as usize, delta, max_s) as u16;
        self.auto_follow_outline = delta > 0 && (self.outline_scroll as usize) >= max_s;
    }
    pub fn set_outline_scroll_from_scrollbar(&mut self, sb: Rect, my: u16, visible_h: usize) {
        let max_s = self
            .chat_cache
            .outline
            .len()
            .saturating_sub(visible_h.max(1));
        let next = scrollbar_ratio_offset(sb, my, max_s);
        self.outline_scroll = next as u16;
        self.auto_follow_outline = max_s == 0 || next >= max_s;
    }

    pub(crate) fn jump_to_outline_idx(&mut self, idx: usize) -> bool {
        let Some(entry) = self.chat_cache.outline.get(idx).cloned() else {
            return false;
        };
        self.selected_outline_idx = Some(idx);
        self.auto_follow_chat = false;
        self.chat_selection = None;
        self.chat_scroll = entry.line_offset.min(self.chat_max_scroll);
        true
    }

    pub fn click_outline_row(&mut self, visual_row: usize) -> bool {
        let idx = self.outline_scroll as usize + visual_row;
        if self.chat_cache.outline.get(idx).is_none() {
            return false;
        }
        let now = Instant::now();
        if self
            .last_outline_click
            .is_some_and(|(p, at)| p == idx && now.duration_since(at) <= Duration::from_millis(450))
        {
            self.last_outline_click = None;
            return self.open_edit_outline_modal(idx);
        }
        self.last_outline_click = Some((idx, now));
        self.jump_to_outline_idx(idx)
    }

    pub fn custom_outline_label_for_active(&self, turn_idx: usize) -> Option<&str> {
        self.custom_outline_labels
            .get(&self.active_session()?.id)?
            .get(&turn_idx)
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

    pub fn open_edit_outline_modal(&mut self, turn_idx: usize) -> bool {
        let (Some(sid), Some(entry)) = (
            self.active_session().map(|s| s.id.clone()),
            self.chat_cache.outline.get(turn_idx).cloned(),
        ) else {
            return false;
        };
        self.open_prompt(
            &entry.summary,
            PromptKind::EditOutlineItem {
                session_id: sid,
                turn_idx,
            },
        );
        true
    }

    pub fn reset_outline_label(&mut self, turn_idx: usize) -> bool {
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
        if removed {
            self.runtime
                .save_outline_labels(&self.custom_outline_labels);
            self.set_toast(2200, " ✓ 已恢复默认大纲摘要 ");
        }
        removed
    }

    pub fn scroll_files(&mut self, delta: isize, visible_h: usize) {
        let max_s = self.right_files.len().saturating_sub(visible_h.max(1));
        self.files_scroll = step_u(self.files_scroll as usize, delta, max_s) as u16;
    }

    pub fn open_right_file_row(&mut self, visual_row: usize) -> bool {
        let Some(entry) = self
            .right_files
            .get(self.files_scroll as usize + visual_row)
            .cloned()
        else {
            return false;
        };
        if !entry.full_path.exists() {
            self.set_toast(2400, format!(" ⚠ 文件不存在：{} ", entry.label));
            return false;
        }
        if self.runtime.is_live()
            && let Some(s) = entry.full_path.to_str()
        {
            launch_file_manager_detached(s);
        }
        self.set_toast(2400, format!(" ✓ 已打开：{} ", entry.label));
        true
    }

    pub fn open_right_file_context_menu(&mut self, visual_row: usize, x: u16, y: u16) -> bool {
        let idx = self.files_scroll as usize + visual_row;
        let Some(entry) = self.right_files.get(idx).cloned() else {
            return false;
        };
        let items = if entry.kind == RightFileKind::Artifact {
            vec![
                RightFileMenuAction::RenameArtifact,
                RightFileMenuAction::OpenDirectory,
            ]
        } else {
            vec![RightFileMenuAction::OpenDirectory]
        };
        let title = entry
            .full_path
            .file_name()
            .map_or_else(|| entry.label.clone(), |n| n.to_string_lossy().into_owned());
        self.open_popup(
            x,
            y,
            0,
            PopupMenuKind::RightFile {
                file_idx: idx,
                title,
                items,
            },
        );
        true
    }

    pub fn request_live_fx_refresh(&mut self, manual: bool) {
        if self.fx_refresh_in_flight {
            self.fx_refresh_manual |= manual;
            return;
        }
        if !self.runtime.is_live() {
            if manual {
                self.set_toast(2200, " ✓ 已刷新 ¥100 基准汇率 ");
            }
            return;
        }
        let (tx, wake) = (self.bg_tx.clone(), Arc::clone(&self.bg_wakeup));
        self.fx_refresh_in_flight = true;
        self.fx_refresh_manual = manual;
        std::thread::spawn(move || {
            let _ = tx.send(BgEvent::FxRatesLoaded(fetch_cny_fx_rates()));
            wake.store(true, Ordering::Release);
        });
    }

    pub fn toggle_fx_inverted(&mut self) {
        self.fx_inverted = !self.fx_inverted;
        self.set_toast(
            2400,
            if self.fx_inverted {
                " ⇄ 汇率反转：100单位外币 兑 人民币(¥) "
            } else {
                " ⇄ 汇率还原：¥100 人民币基准（兑换100人民币所需外币） "
            },
        );
    }

    pub fn refresh_sessions(&mut self) {
        let prev_id = self.active_session().map(|s| s.id.clone());
        self.quota = load_quota_info();
        self.request_live_quota_refresh();
        self.request_live_models_refresh();
        self.default_model = load_default_model();
        let pin_store = PINNED_SESSIONS_STORE.load();
        self.pinned_ids = pin_store.sessions.into_iter().collect();
        self.pinned_workspaces = pin_store.workspaces.into_iter().collect();
        #[cfg(not(test))]
        {
            (self.private_session_ids, self.private_workspaces) = PRIVATE_MODE_STORE.load();
            let st = ARCHIVE_STORE_FILE.load();
            self.archived_ids = st.archived_ids.into_iter().collect();
            self.archive_folders = st.folders;
            self.archived_session_folders = st.session_folders.into_iter().collect();
            self.session_models = SESSION_MODELS_STORE.load();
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
        self.reload_workspace_skills();
    }

    pub fn open_rename_modal(&mut self) {
        if let Some((id, pre)) = self.active_session().map(|s| {
            (
                s.id.clone(),
                if self.is_session_private(s) {
                    String::new()
                } else {
                    s.title.clone()
                },
            )
        }) {
            self.open_prompt(&pre, PromptKind::RenameSession { session_id: id });
        }
    }
    pub fn rename_session_by_id(&mut self, session_id: &str, new_title: &str) {
        self.runtime.rename_session(session_id, new_title);
        if let Some(item) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            item.title = new_title.into();
        }
        self.rebuild_sidebar_tree();
    }

    pub fn open_delete_modal(&mut self) {
        if let Some((session_id, title)) = self
            .active_session()
            .map(|s| (s.id.clone(), self.display_session_title(s)))
        {
            self.chat_selection = None;
            self.modal = ModalState::Confirm(ConfirmKind::DeleteSession { session_id, title });
        }
    }

    pub(crate) fn persist_archive_store(&self) {
        if !self.runtime.is_live() {
            return;
        }
        self.runtime.save_archive(&ArchiveStore {
            archived_ids: self.archived_ids.iter().cloned().collect(),
            folders: self.archive_folders.clone(),
            session_folders: self
                .archived_session_folders
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        });
    }

    pub fn open_session_context_menu(&mut self, session_idx: usize, x: u16, y: u16) {
        let Some(s) = self.sessions.get(session_idx) else {
            return;
        };
        let (sid, title) = (s.id.clone(), self.display_session_title(s));
        let (pinned, ws_pinned, archived, priv_on) = (
            self.is_session_pinned(&sid),
            self.is_workspace_pinned(&s.workspace),
            self.is_session_archived(&sid),
            self.is_session_private(s),
        );
        let mut items = vec![
            SessionMenuAction::Rename,
            SessionMenuAction::TogglePinSession(pinned),
            SessionMenuAction::TogglePinWorkspace(ws_pinned),
        ];
        if !self.is_session_running_turn(&sid) && self.is_session_in_memory_pool(&sid) {
            items.push(SessionMenuAction::ReleaseWorker);
        }
        if archived {
            items.push(SessionMenuAction::MoveToArchiveFolder);
        }
        items.extend([
            SessionMenuAction::ToggleArchive(archived),
            SessionMenuAction::TogglePrivate(priv_on),
            SessionMenuAction::Delete,
        ]);
        self.open_popup(
            x,
            y,
            0,
            PopupMenuKind::Session {
                session_id: sid,
                session_title: title,
                items,
            },
        );
    }

    pub fn toggle_archive_session(&mut self, session_id: &str) -> bool {
        let now_arch = if self.archived_ids.remove(session_id) {
            self.archived_session_folders.remove(session_id);
            false
        } else {
            self.archived_ids.insert(session_id.into());
            if self.pinned_ids.remove(session_id) {
                self.persist_pinned_store();
            }
            self.evict_worker_and_sync(session_id);
            true
        };
        self.persist_archive_store();
        if !now_arch
            && let Some(ws) = self
                .sessions
                .iter()
                .find(|s| s.id == session_id)
                .map(|s| s.workspace.clone())
            && self.collapsed_workspaces.remove(&ws)
        {
            self.runtime
                .save_collapsed_workspaces(&self.collapsed_workspaces);
        }
        self.rebuild_sidebar_tree();
        self.set_toast(
            2200,
            if now_arch {
                " ✓ 已归档至底部归档文件夹 "
            } else {
                " ✓ 已取消归档并恢复至原工作区 "
            },
        );
        now_arch
    }

    pub fn open_archive_header_context_menu(&mut self, x: u16, y: u16) {
        self.open_popup(
            x,
            y,
            0,
            PopupMenuKind::ArchiveHeader {
                items: vec![
                    ArchiveHeaderMenuAction::CreateFolder,
                    ArchiveHeaderMenuAction::ToggleExpand(!self.archive_collapsed),
                ],
            },
        );
    }

    pub(crate) fn open_move_archive_session_menu(&mut self, session_id: String, x: u16, y: u16) {
        if !self.archived_ids.contains(&session_id) {
            return;
        }
        let mut items = Vec::new();
        if self.archived_session_folders.contains_key(&session_id) {
            items.push(ArchiveMoveTarget::ArchiveRoot);
        }
        items.extend(
            self.archive_folders
                .iter()
                .cloned()
                .map(ArchiveMoveTarget::ExistingFolder),
        );
        items.push(ArchiveMoveTarget::CreateNewFolder);
        self.open_popup(
            x,
            y,
            0,
            PopupMenuKind::MoveArchiveSession { session_id, items },
        );
    }

    pub fn move_archived_session_to_folder(
        &mut self,
        session_id: &str,
        folder: Option<&str>,
    ) -> bool {
        if !self.archived_ids.contains(session_id) {
            return false;
        }
        let toast = match folder.map(str::trim).filter(|f| !f.is_empty()) {
            Some(f) => {
                if !self.archive_folders.iter().any(|x| x == f) {
                    self.archive_folders.push(f.into());
                }
                if self
                    .archived_session_folders
                    .get(session_id)
                    .is_some_and(|c| c == f)
                {
                    self.set_toast(1800, " 该会话已在此文件夹中 ");
                    return false;
                }
                self.archived_session_folders
                    .insert(session_id.into(), f.into());
                self.collapsed_archive_folders.remove(f);
                format!(" ✓ 已移动至「{f}」 ")
            }
            None => {
                if self.archived_session_folders.remove(session_id).is_none() {
                    return false;
                }
                " ✓ 已移回归档根目录 ".into()
            }
        };
        self.archive_collapsed = false;
        self.persist_archive_store();
        self.rebuild_sidebar_tree();
        self.set_toast(2200, toast);
        true
    }

    pub fn open_create_archive_folder_modal(&mut self, move_session_id: Option<String>) {
        self.open_prompt("", PromptKind::CreateArchiveFolder { move_session_id });
    }

    pub fn is_archive_folder_private(&self, folder_name: &str) -> bool {
        if self.is_privacy_target_masked(PrivacyTarget::WorkspaceName) {
            return true;
        }
        self.sessions.iter().any(|s| {
            self.archived_ids.contains(&s.id)
                && self
                    .archived_session_folders
                    .get(&s.id)
                    .is_some_and(|f| f == folder_name)
                && self.is_workspace_private(&s.workspace)
        })
    }

    pub fn display_archive_folder_name(&self, folder_name: &str) -> String {
        if self.is_archive_folder_private(folder_name) {
            mask_title_asterisks(folder_name)
        } else {
            folder_name.replace(['\r', '\n'], " ")
        }
    }

    pub fn archive_workspace_folder(&mut self, workspace: &str) -> usize {
        let ws_sids: Vec<String> = self
            .sessions
            .iter()
            .filter(|s| s.workspace == workspace)
            .map(|s| s.id.clone())
            .collect();
        if ws_sids.is_empty() {
            return 0;
        }
        let raw_base = workspace_basename(workspace);
        let base = if raw_base.trim().is_empty() {
            "归档工作区".to_string()
        } else {
            raw_base
        };
        let disambig = workspace_parent_and_base(workspace);
        let has_foreign = |cand: &str| {
            self.archived_session_folders.iter().any(|(sid, f)| {
                f == cand
                    && self.archived_ids.contains(sid)
                    && self
                        .sessions
                        .iter()
                        .any(|s| &s.id == sid && s.workspace != workspace)
            })
        };
        let other_ws_shares_base = self
            .sessions
            .iter()
            .any(|s| s.workspace != workspace && workspace_basename(&s.workspace) == base);
        let folder_name = if !has_foreign(&base)
            && (self.archive_folders.iter().any(|f| f == &base) || !other_ws_shares_base)
        {
            base
        } else if !disambig.trim().is_empty() && !has_foreign(&disambig) {
            disambig
        } else {
            (2usize..)
                .map(|i| format!("{base} ({i})"))
                .find(|c| !has_foreign(c))
                .unwrap()
        };
        if !self.archive_folders.iter().any(|f| f == &folder_name) {
            self.archive_folders.push(folder_name.clone());
        }
        let (mut consolidated_existing, mut pin_dirty) = (0usize, false);
        for sid in &ws_sids {
            if self.archived_ids.contains(sid) {
                consolidated_existing += 1;
            } else {
                self.archived_ids.insert(sid.clone());
            }
            self.archived_session_folders
                .insert(sid.clone(), folder_name.clone());
            if self.pinned_ids.remove(sid) {
                pin_dirty = true;
            }
            if !self.is_session_running_turn(sid) {
                self.evict_worker_and_sync(sid);
            }
        }
        if self.pinned_workspaces.remove(workspace)
            | self.expanded_pinned_workspaces.remove(workspace)
        {
            pin_dirty = true;
        }
        if pin_dirty {
            self.persist_pinned_store();
        }
        if self.collapsed_workspaces.remove(workspace) {
            self.runtime
                .save_collapsed_workspaces(&self.collapsed_workspaces);
        }
        self.archive_collapsed = false;
        self.collapsed_archive_folders.remove(&folder_name);
        self.persist_archive_store();
        self.rebuild_sidebar_tree();
        let disp = self.display_archive_folder_name(&folder_name);
        let total = ws_sids.len();
        let toast = if consolidated_existing > 0 {
            format!(
                " ✓ 已归档文件夹「{disp}」（共 {total} 条，含原有归档 {consolidated_existing} 条） "
            )
        } else {
            format!(" ✓ 已归档文件夹「{disp}」（{total} 条会话） ")
        };
        self.set_toast(2400, toast);
        total
    }

    pub fn unarchive_archive_folder(&mut self, folder_name: &str) -> usize {
        let disp = self.display_archive_folder_name(folder_name);
        let sids: Vec<String> = self
            .archived_session_folders
            .iter()
            .filter(|&(sid, f)| f == folder_name && self.archived_ids.contains(sid))
            .map(|(sid, _)| sid.clone())
            .collect();
        let mut ws_dirty = false;
        for sid in &sids {
            self.archived_ids.remove(sid);
            self.archived_session_folders.remove(sid);
            if let Some(ws) = self
                .sessions
                .iter()
                .find(|s| &s.id == sid)
                .map(|s| s.workspace.clone())
                && self.collapsed_workspaces.remove(&ws)
            {
                ws_dirty = true;
            }
        }
        if ws_dirty {
            self.runtime
                .save_collapsed_workspaces(&self.collapsed_workspaces);
        }
        self.archive_folders.retain(|f| f != folder_name);
        self.collapsed_archive_folders.remove(folder_name);
        self.archived_session_folders
            .retain(|_, v| v != folder_name);
        self.persist_archive_store();
        self.rebuild_sidebar_tree();
        let toast = if !sids.is_empty() {
            format!(
                " ✓ 已取消归档文件夹「{disp}」（恢复 {} 条会话） ",
                sids.len()
            )
        } else {
            format!(" ✓ 已移除空归档文件夹「{disp}」 ")
        };
        self.set_toast(2400, toast);
        sids.len()
    }

    pub fn delete_archive_folder(&mut self, folder_name: &str) {
        self.archive_folders.retain(|f| f != folder_name);
        self.collapsed_archive_folders.remove(folder_name);
        self.archived_session_folders
            .retain(|_, v| v != folder_name);
        self.persist_archive_store();
        self.rebuild_sidebar_tree();
        self.set_toast(2200, " ✓ 已删除虚拟文件夹，会话已移回归档根目录 ");
    }

    fn finish_private_toggle(&mut self, now_priv: bool, target_lbl: &str) -> bool {
        self.invalidate_chat_cache();
        self.rebuild_sidebar_tree();
        self.set_toast(
            2200,
            format!(
                " ✓ 已{}{target_lbl}私密模式 ",
                if now_priv { "开启" } else { "关闭" }
            ),
        );
        now_priv
    }

    pub fn toggle_session_private(&mut self, session_id: &str) -> bool {
        let ws_opt = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.workspace.clone());
        let masked_by_global = self.is_privacy_target_masked(PrivacyTarget::SessionTitle)
            || ws_opt.as_deref().is_some_and(|ws| {
                self.is_privacy_target_masked(PrivacyTarget::WorkspaceName)
                    && !self.global_privacy_unmasked_workspaces.contains(ws)
            });
        let now_priv = if masked_by_global {
            if self.is_session_id_private(session_id) {
                self.global_privacy_unmasked_sessions
                    .insert(session_id.into());
                false
            } else {
                self.global_privacy_unmasked_sessions.remove(session_id);
                true
            }
        } else {
            let next = if self.is_session_id_private(session_id) {
                if let Some(ws) = ws_opt
                    && self.private_workspaces.remove(&ws)
                {
                    let sibs: Vec<_> = self
                        .sessions
                        .iter()
                        .filter(|s| s.workspace == ws && s.id != session_id)
                        .map(|s| s.id.clone())
                        .collect();
                    self.private_session_ids.extend(sibs);
                }
                self.private_session_ids.remove(session_id);
                false
            } else {
                self.global_privacy_unmasked_sessions.remove(session_id);
                self.private_session_ids.insert(session_id.into());
                true
            };
            self.runtime
                .save_private_mode(&self.private_session_ids, &self.private_workspaces);
            next
        };
        self.finish_private_toggle(now_priv, "会话")
    }

    pub fn toggle_workspace_private(&mut self, workspace: &str) -> bool {
        let ws_sids: Vec<String> = self
            .sessions
            .iter()
            .filter(|s| s.workspace == workspace)
            .map(|s| s.id.clone())
            .collect();
        let now_priv = if self.is_privacy_target_masked(PrivacyTarget::WorkspaceName) {
            if self.is_workspace_private(workspace) {
                self.global_privacy_unmasked_workspaces
                    .insert(workspace.into());
                self.global_privacy_unmasked_sessions.extend(ws_sids);
                false
            } else {
                self.global_privacy_unmasked_workspaces.remove(workspace);
                for id in ws_sids {
                    self.global_privacy_unmasked_sessions.remove(&id);
                }
                true
            }
        } else {
            let next = if self.is_workspace_private(workspace) {
                self.private_workspaces.remove(workspace);
                for id in ws_sids {
                    self.private_session_ids.remove(&id);
                }
                false
            } else {
                self.global_privacy_unmasked_workspaces.remove(workspace);
                for id in ws_sids {
                    self.global_privacy_unmasked_sessions.remove(&id);
                }
                self.private_workspaces.insert(workspace.into());
                true
            };
            self.runtime
                .save_private_mode(&self.private_session_ids, &self.private_workspaces);
            next
        };
        self.finish_private_toggle(now_priv, "文件夹")
    }

    pub fn toggle_pin_session(&mut self, session_id: &str) -> bool {
        let pinned = !self.pinned_ids.remove(session_id);
        if pinned {
            if self.archived_ids.remove(session_id) {
                self.archived_session_folders.remove(session_id);
                self.persist_archive_store();
            }
            self.pinned_ids.insert(session_id.into());
            self.pinned_section_collapsed = false;
        }
        self.persist_pinned_store();
        let aid = self.active_session().map(|s| s.id.clone());
        self.sessions = group_sessions_by_workspace_with_pins(
            std::mem::take(&mut self.sessions),
            &self.pinned_ids,
        );
        if let Some(pos) = aid.and_then(|id| self.sessions.iter().position(|s| s.id == id)) {
            self.selected_session = pos;
        }
        self.rebuild_sidebar_tree();
        self.set_toast(
            2200,
            if pinned {
                " ✓ 已置顶到顶部区域 "
            } else {
                " ✓ 已取消置顶 "
            },
        );
        pinned
    }

    pub fn toggle_pin_workspace(&mut self, workspace: &str) -> bool {
        let pinned = !self.pinned_workspaces.remove(workspace);
        self.expanded_pinned_workspaces.remove(workspace);
        if pinned {
            self.pinned_workspaces.insert(workspace.into());
            self.pinned_section_collapsed = false;
        }
        self.persist_pinned_store();
        self.rebuild_sidebar_tree();
        self.set_toast(
            2200,
            if pinned {
                " ✓ 已置顶文件夹到顶部区域 "
            } else {
                " ✓ 已取消置顶文件夹 "
            },
        );
        pinned
    }

    pub fn add_todo_item(&mut self, raw_text: &str) -> bool {
        let today = today_local_ymd_str();
        if today != self.last_todo_date {
            self.last_todo_date = today.clone();
            prune_expired_todos(&mut self.todos, &today);
            (self.todo_scroll, self.todo_max_scroll) = (0, 0);
        }
        let cleaned = raw_text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .trim()
            .to_string();
        if cleaned.is_empty() {
            return false;
        }
        let id = self
            .todos
            .iter()
            .map(|t| t.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        self.todos.push(TodoItem {
            id,
            text: cleaned,
            done: false,
            created_date: today,
        });
        self.todo_scroll = usize::MAX;
        self.left_bottom_tab = LeftBottomTab::Todo;
        self.runtime.save_todos(&self.todos);
        self.set_toast(2200, " ✓ 已添加到今日 TODO ");
        self.note_user_input();
        true
    }

    pub fn toggle_todo_done(&mut self, id: u64) -> bool {
        let Some(item) = self.todos.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        item.done = !item.done;
        self.runtime.save_todos(&self.todos);
        true
    }

    pub fn copy_todo_by_id(&mut self, id: u64) -> bool {
        let Some(text) = self
            .todos
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.text.clone())
        else {
            return false;
        };
        self.copy_snippet(&text, "已复制待办");
        true
    }

    pub fn delete_todo_by_id(&mut self, id: u64) -> bool {
        let before = self.todos.len();
        self.todos.retain(|t| t.id != id);
        if self.todos.len() == before {
            return false;
        }
        self.todo_scroll = self.todo_scroll.min(self.todo_max_scroll);
        self.runtime.save_todos(&self.todos);
        self.set_toast(2200, " ✓ 已删除待办 ");
        true
    }

    pub fn open_todo_context_menu(&mut self, todo_id: u64, x: u16, y: u16) -> bool {
        let Some(item) = self.todos.iter().find(|t| t.id == todo_id) else {
            return false;
        };
        let kind = PopupMenuKind::Todo {
            todo_id,
            todo_title: item.text.replace('\n', " "),
            items: vec![TodoMenuAction::Delete, TodoMenuAction::Copy],
        };
        self.modal = ModalState::PopupMenu(PopupMenuState::new(x, y, 0, kind));
        true
    }

    pub fn scroll_todo(&mut self, delta: isize) {
        match self.left_bottom_tab {
            LeftBottomTab::Todo => {
                self.todo_scroll = step_u(self.todo_scroll, delta, self.todo_max_scroll)
            }
            LeftBottomTab::FxRates => {
                self.fx_scroll =
                    step_u(self.fx_scroll as usize, delta, self.fx_max_scroll as usize) as u16
            }
            LeftBottomTab::Schedules => {}
        }
    }
    pub fn set_todo_scroll_from_scrollbar(&mut self, sb: Rect, my: u16) {
        match self.left_bottom_tab {
            LeftBottomTab::Todo => {
                self.todo_scroll = scrollbar_ratio_offset(sb, my, self.todo_max_scroll)
            }
            LeftBottomTab::FxRates => {
                self.fx_scroll = scrollbar_ratio_offset(sb, my, self.fx_max_scroll as usize) as u16
            }
            LeftBottomTab::Schedules => {}
        }
    }

    pub fn delete_session_by_id(&mut self, session_id: &str) {
        self.cancel_pending_question_for_session(session_id);
        if let Some(turn) = self.active_agy_turns.remove(session_id) {
            Self::terminate_turn_handle(self.runtime, &turn);
        }
        let deleted_ws = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.workspace.clone());
        self.evict_worker_and_sync(session_id);
        self.pending_session_notices.remove(session_id);
        let extra_backend_ids = self.session_segments.remove_logical(session_id);
        if !extra_backend_ids.is_empty() {
            self.runtime.save_session_segments(&self.session_segments);
        }
        self.runtime.delete_session(session_id);
        for eid in extra_backend_ids {
            self.runtime.delete_session(&eid);
        }
        let mut pin_dirty = self.pinned_ids.remove(session_id);
        if self.archived_ids.remove(session_id)
            | self.archived_session_folders.remove(session_id).is_some()
        {
            self.persist_archive_store();
        }
        self.global_privacy_unmasked_sessions.remove(session_id);
        if self.private_session_ids.remove(session_id) {
            self.runtime
                .save_private_mode(&self.private_session_ids, &self.private_workspaces);
        }
        if self.session_models.remove(session_id).is_some() {
            self.runtime.save_session_models(&self.session_models);
        }
        if let Some(pos) = self.sessions.iter().position(|s| s.id == session_id) {
            let deleting_active = pos == self.selected_session;
            self.sessions.remove(pos);
            if let Some(ref ws) = deleted_ws
                && !self.sessions.iter().any(|s| &s.workspace == ws)
                && (self.pinned_workspaces.remove(ws) | self.expanded_pinned_workspaces.remove(ws))
            {
                pin_dirty = true;
            }
            if pin_dirty {
                self.persist_pinned_store();
            }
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
                self.persist_active_session();
            }
        } else if pin_dirty {
            self.persist_pinned_store();
        }
    }

    pub fn open_workspace_context_menu(
        &mut self,
        workspace: String,
        label: String,
        x: u16,
        y: u16,
    ) {
        let priv_on = self.is_workspace_private(&workspace);
        let workspace_label = if priv_on {
            mask_title_asterisks(&label)
        } else {
            label
        };
        let items = vec![
            WorkspaceMenuAction::NewSession,
            WorkspaceMenuAction::TogglePin(self.is_workspace_pinned(&workspace)),
            WorkspaceMenuAction::ArchiveWorkspace,
            WorkspaceMenuAction::OpenDirectory,
            WorkspaceMenuAction::OpenTerminal,
            WorkspaceMenuAction::TogglePrivate(priv_on),
            WorkspaceMenuAction::AddWorkspace,
        ];
        self.open_popup(
            x,
            y,
            0,
            PopupMenuKind::Workspace {
                workspace,
                workspace_label,
                items,
            },
        );
    }

    #[rustfmt::skip]
    pub fn execute_workspace_menu_action(&mut self, workspace: &str, action: WorkspaceMenuAction) {
        match action {
            WorkspaceMenuAction::NewSession => { let _ = self.create_session_in_workspace(workspace); }
            WorkspaceMenuAction::TogglePin(_) => { self.toggle_pin_workspace(workspace); }
            WorkspaceMenuAction::ArchiveWorkspace => { let _ = self.archive_workspace_folder(workspace); }
            WorkspaceMenuAction::OpenDirectory => { let _ = self.open_workspace_directory(workspace); }
            WorkspaceMenuAction::OpenTerminal => { let _ = self.open_workspace_terminal(workspace); }
            WorkspaceMenuAction::TogglePrivate(_) => { self.toggle_workspace_private(workspace); }
            WorkspaceMenuAction::AddWorkspace => self.open_add_workspace_modal(),
        }
    }

    fn open_workspace_external(
        &mut self,
        workspace: &str,
        launch: fn(&str),
        ok_verb: &str,
    ) -> bool {
        let short = self.display_workspace_short_name(workspace);
        if !Path::new(workspace).is_dir() {
            self.set_toast(2600, format!(" ⚠ 目录不存在：{short} "));
            return false;
        }
        if self.runtime.is_live() {
            launch(workspace);
        }
        self.set_toast(2400, format!(" ✓ {ok_verb}：{short} "));
        true
    }
    pub fn open_workspace_terminal(&mut self, ws: &str) -> bool {
        self.open_workspace_external(ws, launch_terminal_detached, "已在此打开终端")
    }
    pub fn open_workspace_directory(&mut self, ws: &str) -> bool {
        self.open_workspace_external(ws, launch_file_manager_detached, "已打开目录")
    }

    pub fn open_active_session_in_cli(&mut self) -> bool {
        let meta = self
            .active_session()
            .map(|s| (s.id.clone(), s.title.clone(), s.workspace.clone()));
        if meta
            .as_ref()
            .is_some_and(|(sid, _, _)| self.active_agy_turns.contains_key(sid))
        {
            self.set_toast(
                2800,
                " ⚠ 当前会话正在回复中，请先停止或等待完成后再打开 CLI ",
            );
            return false;
        }
        let raw_ws = meta
            .as_ref()
            .map(|(_, _, w)| w.as_str())
            .filter(|w| !w.trim().is_empty())
            .unwrap_or(&self.workspace_path);
        let target_ws = if Path::new(raw_ws).is_dir() {
            raw_ws.into()
        } else {
            std::env::var("HOME").unwrap_or_else(|_| raw_ws.into())
        };
        let sid_opt = meta.as_ref().map(|(id, _, _)| id.as_str());
        let eff_backend = sid_opt
            .and_then(|id| self.session_segments.effective_backend_id(id))
            .map(str::to_string);
        let has_real = eff_backend.as_deref().is_some_and(has_real_conversation_db);
        if self.runtime.is_live() {
            if let Some(cid) = sid_opt {
                for bid in self.session_segments.all_backend_ids_for(cid) {
                    self.runtime.evict_worker(&bid);
                }
                if self.resident_pool_session_ids.remove(cid)
                    | self.refresh_resident_pool_from_backend()
                {
                    self.rebuild_sidebar_tree();
                }
            }
            self.runtime.launch_cli(
                &target_ws,
                resolve_agy_binary(),
                build_session_cli_args(eff_backend.as_deref(), has_real),
            );
        }
        let toast = if has_real && let Some((_, title, _)) = meta {
            format!(" ✓ 已在默认终端打开 CLI 会话：{title} ")
        } else {
            format!(
                " ✓ 已在默认终端打开 CLI：{} ",
                self.display_workspace_short_name(&target_ws)
            )
        };
        self.set_toast(2600, toast);
        true
    }

    pub fn open_add_workspace_modal(&mut self) {
        self.open_prompt("", PromptKind::AddWorkspace);
    }

    fn normalize_ws_dir_key(p: &Path) -> PathBuf {
        if let Ok(c) = std::fs::canonicalize(p) {
            return c;
        }
        let s = p.to_string_lossy();
        let trimmed = s.trim_end_matches('/');
        PathBuf::from(if trimmed.is_empty() && s.starts_with('/') {
            "/"
        } else {
            trimmed
        })
    }

    pub fn collect_known_workspace_dirs(&self) -> Vec<PathBuf> {
        let (mut seen, mut out) = (HashSet::new(), Vec::new());
        let iter = self
            .sessions
            .iter()
            .map(|s| s.workspace.as_str())
            .chain(self.pinned_workspaces.iter().map(String::as_str))
            .chain(self.private_workspaces.iter().map(String::as_str));
        for raw in iter {
            let t = raw.trim();
            if t.is_empty() || t == "-" {
                continue;
            }
            let key = Self::normalize_ws_dir_key(Path::new(t));
            if seen.insert(key.clone()) {
                out.push(key);
            }
        }
        out
    }

    pub fn is_known_workspace_dir(&self, candidate: &Path) -> bool {
        let key = Self::normalize_ws_dir_key(candidate);
        self.collect_known_workspace_dirs()
            .iter()
            .any(|k| k == &key)
    }

    pub fn default_workspace_picker_start_dir(&self) -> PathBuf {
        if let ModalState::Prompt(PromptModalState {
            kind: PromptKind::AddWorkspace,
            input,
            ..
        }) = &self.modal
        {
            let raw = expand_home_tilde(input.text.trim());
            if !raw.is_empty() {
                let p = Path::new(&raw);
                if p.is_dir() && !self.is_known_workspace_dir(p) {
                    return p.to_path_buf();
                }
                if let Some(parent) = p.parent().filter(|d| d.is_dir()) {
                    return parent.to_path_buf();
                }
            }
        }
        let mut counts: HashMap<PathBuf, (usize, usize)> = HashMap::new();
        for (idx, s) in self.sessions.iter().enumerate() {
            let t = s.workspace.trim();
            if t.is_empty() || t == "-" {
                continue;
            }
            if let Some(parent) = Path::new(t).parent().filter(|d| d.is_dir()) {
                let key = Self::normalize_ws_dir_key(parent);
                let e = counts.entry(key).or_insert((0, idx));
                e.0 += 1;
            }
        }
        if let Some((best, _)) = counts
            .into_iter()
            .max_by(|(_, (ca, ia)), (_, (cb, ib))| ca.cmp(cb).then_with(|| ib.cmp(ia)))
        {
            return best;
        }
        if let Some(parent) = Path::new(&self.workspace_path)
            .parent()
            .filter(|d| d.is_dir())
        {
            return parent.to_path_buf();
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn is_workspace_dir_dialog_open(&self) -> bool {
        self.workspace_dir_dialog_rx.is_some()
    }

    pub fn apply_workspace_dir_dialog_outcome(&mut self, outcome: NativeFileDialogOutcome) {
        match outcome {
            NativeFileDialogOutcome::Selected(paths) => {
                let Some(dir) = paths.first() else {
                    self.copy_toast = None;
                    return;
                };
                if !matches!(
                    self.modal,
                    ModalState::Prompt(PromptModalState {
                        kind: PromptKind::AddWorkspace,
                        ..
                    })
                ) {
                    self.open_add_workspace_modal();
                }
                if self.is_known_workspace_dir(dir) {
                    if let ModalState::Prompt(p) = &mut self.modal {
                        p.error =
                            Some("该文件夹已在工作区或归档列表中，请选择未添加的文件夹".into());
                    }
                    return;
                }
                if let ModalState::Prompt(p) = &mut self.modal {
                    p.input = InputBuffer::from_text(&dir.to_string_lossy());
                    p.error = None;
                }
                self.note_user_input();
                self.set_toast(2400, " ✓ 已填入所选文件夹，按 Enter 确认添加 ");
            }
            NativeFileDialogOutcome::Cancelled => self.copy_toast = None,
            NativeFileDialogOutcome::Unavailable => {
                if let ModalState::Prompt(p) = &mut self.modal
                    && matches!(p.kind, PromptKind::AddWorkspace)
                {
                    p.error = Some("未检测到可用的系统文件夹弹窗，请直接输入路径".into());
                }
            }
        }
    }

    pub fn open_workspace_dir_browser(&mut self) {
        if !matches!(
            self.modal,
            ModalState::Prompt(PromptModalState {
                kind: PromptKind::AddWorkspace,
                ..
            })
        ) {
            return;
        }
        if !self.runtime.is_live() {
            #[cfg(test)]
            if let Some(sim) = self.simulated_workspace_dir_dialog.take() {
                self.apply_workspace_dir_dialog_outcome(sim);
                return;
            }
            self.set_toast(2200, " 📂 离线测试模式未启用系统文件夹弹窗 ");
            return;
        }
        if self.workspace_dir_dialog_rx.is_some() {
            self.set_toast(2400, " ⏳ 文件夹选择窗口已打开，请在系统弹窗中选择 ");
            return;
        }
        let start = self.default_workspace_picker_start_dir();
        let excluded = self.collect_known_workspace_dirs();
        let (tx, rx) = mpsc::channel();
        let wake = Arc::clone(&self.bg_wakeup);
        self.workspace_dir_dialog_rx = Some(rx);
        self.set_toast(2600, " 📂 正在打开系统文件夹选择窗口… ");
        std::thread::spawn(move || {
            let _ = tx.send(pick_workspace_dir_via_os_dialog(&start, &excluded));
            wake.store(true, Ordering::Release);
        });
    }

    pub fn toggle_exec_mode(&mut self) {
        self.exec_mode = self.exec_mode.toggle();
        self.set_toast(2200, format!(" ✓ 执行模式：{} ", self.exec_mode.label()));
    }

    pub fn create_session_in_workspace(&mut self, workspace: &str) -> SessionItem {
        let title = self.next_new_session_title(workspace);
        let new_item = self.runtime.create_session(workspace, &title);
        let new_id = new_item.id.clone();
        if self.collapsed_workspaces.remove(workspace) {
            self.runtime
                .save_collapsed_workspaces(&self.collapsed_workspaces);
        }
        let pos = self
            .sessions
            .iter()
            .position(|s| s.workspace == workspace)
            .unwrap_or(0);
        self.sessions.insert(pos, new_item.clone());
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
        self.persist_active_session();
        new_item
    }

    pub(crate) fn next_new_session_title(&self, workspace: &str) -> String {
        let exists = |c: &str| {
            self.sessions
                .iter()
                .any(|s| s.workspace == workspace && s.title == c)
        };
        if !exists("新会话") {
            return "新会话".into();
        }
        (2usize..)
            .map(|i| format!("新会话 {i}"))
            .find(|c| !exists(c))
            .unwrap()
    }

    #[rustfmt::skip]
    pub(crate) fn click_pinned_row(&mut self, vis_row: usize, right: bool, x: u16, y: u16) {
        match self.pinned_tree_rows.get(self.pinned_scroll_offset + vis_row).cloned() {
            Some(PinnedTreeRow::WorkspaceHeader { workspace, label, .. }) if right => self.open_workspace_context_menu(workspace, label, x, y),
            Some(PinnedTreeRow::WorkspaceHeader { workspace, .. }) => self.toggle_pinned_workspace_expand(&workspace),
            Some(PinnedTreeRow::PinnedSession { session_idx, .. } | PinnedTreeRow::WorkspaceSessionLeaf { session_idx, .. }) if right => self.open_session_context_menu(session_idx, x, y),
            Some(PinnedTreeRow::PinnedSession { session_idx, .. } | PinnedTreeRow::WorkspaceSessionLeaf { session_idx, .. }) => {
                self.select_session_index(session_idx);
                self.persist_active_session();
            }
            None => {}
        }
    }

    #[rustfmt::skip]
    pub(crate) fn click_sidebar_row(&mut self, vis_row: usize, right: bool, x: u16, y: u16) {
        match self.sidebar_tree_rows.get(self.sidebar_scroll_offset + vis_row).cloned() {
            Some(SidebarTreeRow::WorkspaceHeader { workspace, label, .. }) if right => self.open_workspace_context_menu(workspace, label, x, y),
            Some(SidebarTreeRow::WorkspaceHeader { workspace, .. }) => self.toggle_workspace_collapse(&workspace),
            Some(SidebarTreeRow::SessionLeaf { session_idx, .. } | SidebarTreeRow::FlatSession { session_idx, .. }) if right => self.open_session_context_menu(session_idx, x, y),
            Some(SidebarTreeRow::SessionLeaf { session_idx, .. } | SidebarTreeRow::FlatSession { session_idx, .. }) => {
                self.select_session_index(session_idx);
                self.persist_active_session();
            }
            None => {}
        }
    }

    #[rustfmt::skip]
    pub(crate) fn click_archive_row(&mut self, vis_row: usize, right: bool, x: u16, y: u16) {
        match self.archive_tree_rows.get(self.archive_scroll_offset + vis_row).cloned() {
            Some(ArchiveTreeRow::FolderHeader { folder_name, .. }) if right => {
                let folder_label = self.display_archive_folder_name(&folder_name);
                self.open_popup(
                    x, y, 0,
                    PopupMenuKind::ArchiveFolder {
                        folder_name,
                        folder_label,
                        items: vec![
                            ArchiveFolderMenuAction::UnarchiveAll,
                            ArchiveFolderMenuAction::Rename,
                            ArchiveFolderMenuAction::Delete,
                        ],
                    },
                );
            }
            Some(ArchiveTreeRow::FolderHeader { folder_name, .. }) => {
                if !self.collapsed_archive_folders.remove(&folder_name) { self.collapsed_archive_folders.insert(folder_name); }
                self.rebuild_sidebar_tree();
            }
            Some(ArchiveTreeRow::SessionLeaf { session_idx, .. }) if right => self.open_session_context_menu(session_idx, x, y),
            Some(ArchiveTreeRow::SessionLeaf { session_idx, .. }) => {
                self.select_session_index(session_idx);
                self.persist_active_session();
            }
            None => {}
        }
    }
}
