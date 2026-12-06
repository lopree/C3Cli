use crate::sessions::{
    AgyTurnOutcome, AgyTurnRequest, AgyUpdateOutcome, AskBridgeResponse, BtwRequest, ExecutionMode,
    LiveTurnActivity, SessionItem, TurnChildSlot, build_model_catalog,
    collect_workspace_git_diff_summary, evict_persistent_agy_worker, format_token_cn,
    format_token_count, group_sessions_by_workspace_with_pins, has_real_conversation_db,
    init_picker_selection, is_orchestrator_model, is_quota_refresh_in_flight, load_quota_info,
    load_session_transcript, load_sessions_from_default_db, mask_title_asterisks,
    migrate_custom_session_title_in_storage, now_local_datetime_str,
    remove_placeholder_session_in_storage, run_agy_turn_cancellable, run_agy_update,
    run_btw_side_question_cancellable, save_pinned_session_ids, save_private_mode,
    save_session_models, shutdown_all_persistent_agy_workers, split_model_and_tier,
    trigger_background_quota_refresh,
};
use crate::state::{
    ActiveAgyTurn, ActiveBtwTurn, App, BgEvent, BtwDrawerState, ChatMessage, ChatSelection,
    InputBuffer, LeftBottomTab, MessageRole, ModalState, SLASH_COMMANDS, SettingsTab,
    SlashCommandSource, SlashCommandSpec, SlashPopupState, SlashSuggestionItem, TextPos,
    TokenStatsTab, copy_text_to_clipboard, expand_home_tilde, extract_line_columns,
    launch_file_manager_detached,
};
use ratatui::layout::Rect;
use ratatui::text::Line;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

impl App {
    pub(crate) fn active_turn_for_current_session(&self) -> Option<&ActiveAgyTurn> {
        let cur = self.active_session()?;
        self.active_agy_turns.get(&cur.id)
    }

    pub fn is_session_running_turn(&self, session_id: &str) -> bool {
        self.active_agy_turns.contains_key(session_id)
    }

    #[cfg(test)]
    pub fn active_turn_count(&self) -> usize {
        self.active_agy_turns.len()
    }

    pub fn has_any_running_animation(&self) -> bool {
        !self.active_agy_turns.is_empty()
            || self.is_waiting_response()
            || self.active_btw_turn.is_some()
            || self
                .btw_drawer
                .as_ref()
                .is_some_and(|d| d.opened_at.elapsed() < Duration::from_millis(220))
    }

    pub fn global_spinner_frame(&self) -> usize {
        (self.boot_time.elapsed().as_millis() / 120) as usize
    }

    #[cfg(test)]
    pub fn inject_mock_active_turn(
        &mut self,
        session_id: &str,
        prompt: &str,
    ) -> mpsc::Sender<AgyTurnOutcome> {
        let (tx, rx) = mpsc::channel();
        let ts = now_local_datetime_str();
        let now = Instant::now();
        if self.active_session().is_some_and(|s| s.id == session_id) {
            if self.messages.len() == 1
                && self.messages[0].role == MessageRole::System
                && !has_real_conversation_db(session_id)
            {
                self.messages.clear();
            }
            self.messages.push(ChatMessage {
                role: MessageRole::User,
                timestamp: ts.clone(),
                thinking: None,
                content: prompt.to_string(),
            });
            self.invalidate_chat_cache();
            self.anim_started_at = now;
        }
        self.active_agy_turns.insert(
            session_id.to_string(),
            ActiveAgyTurn {
                session_id: session_id.to_string(),
                user_prompt: prompt.to_string(),
                user_timestamp: ts,
                started_at: now,
                rx,
                cancel_flag: Arc::new(AtomicBool::new(false)),
                child_slot: Arc::new(Mutex::new(None)),
            },
        );
        self.rebuild_sidebar_tree();
        tx
    }

    pub(crate) fn effective_anim_start(&self) -> Instant {
        self.active_turn_for_current_session()
            .map(|t| t.started_at)
            .unwrap_or(self.anim_started_at)
    }

    pub fn is_waiting_response(&self) -> bool {
        self.active_turn_for_current_session().is_some()
            || self.transcript_pending
            || self.local_pending_reply.is_some()
            || self.demo_anim
    }

    /// Wall-clock 10 FPS frame index (100ms per step), completely immune to mouse/keyboard event rate!
    pub fn anim_frame(&self) -> usize {
        (self.effective_anim_start().elapsed().as_millis() / 100) as usize
    }

    /// Whole-second elapsed timer (`0s`, `1s`, `2s`, ...), no decimal digits.
    pub fn waiting_elapsed_secs(&self) -> u64 {
        self.effective_anim_start().elapsed().as_secs()
    }

    /// Concise status line shown when detailed CLI step list is not yet populated.
    pub fn current_waiting_status(&self) -> String {
        if !self.live_turn_activity.local_progress.is_empty() {
            return self.live_turn_activity.local_progress.clone();
        }
        "正在建立推演上下文并同步执行轨迹…".to_string()
    }

    pub(crate) fn reset_live_turn_activity(&mut self, session_id: Option<String>) {
        self.live_turn_activity = LiveTurnActivity::default();
        self.live_activity_session_id = session_id;
        self.live_activity_last_poll_at = Instant::now()
            .checked_sub(Duration::from_secs(5))
            .unwrap_or_else(Instant::now);
    }

    pub fn invalidate_chat_cache(&mut self) {
        self.chat_revision = self.chat_revision.wrapping_add(1);
        self.chat_cache.key = None;
    }

    pub fn active_copy_toast(&self) -> Option<&str> {
        self.copy_toast
            .as_ref()
            .filter(|(until, _)| Instant::now() < *until)
            .map(|(_, msg)| msg.as_str())
    }

    pub fn context_window_progress(&self) -> (f64, String) {
        let ratio =
            (self.context_tokens as f64 / self.context_limit_tokens.max(1) as f64).clamp(0.0, 1.0);
        let pct = ratio * 100.0;
        let label = format!(
            "{pct:.1}% ({}/{})",
            format_token_count(self.context_tokens),
            format_token_count(self.context_limit_tokens)
        );
        (ratio, label)
    }

    pub(crate) fn terminate_turn_handle(turn: &ActiveAgyTurn) {
        turn.cancel_flag.store(true, Ordering::Release);
        let child_opt = turn
            .child_slot
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(ch_arc) = child_opt
            && let Ok(mut ch) = ch_arc.lock()
        {
            let _ = ch.kill();
            let _ = ch.wait();
        }
        evict_persistent_agy_worker(&turn.session_id);
    }

    pub fn cancel_all_active_turns(&mut self) {
        for (_, turn) in self.active_agy_turns.drain() {
            Self::terminate_turn_handle(&turn);
        }
        for (_, mut queue) in self.pending_agent_questions.drain() {
            while let Some(mut pq) = queue.pop_front() {
                if let Some(tx) = pq.reply_tx.take() {
                    let _ = tx.send(AskBridgeResponse {
                        cancelled: true,
                        answers: Vec::new(),
                    });
                }
            }
        }
        if matches!(self.modal, ModalState::AgentQuestion { .. }) {
            self.modal = ModalState::None;
        }
        shutdown_all_persistent_agy_workers();
        self.resident_pool_session_ids.clear();
        self.rebuild_sidebar_tree();
    }

    /// Cancels an active in-flight reply (`Ctrl+X` or clicking `[停止 ^X]`) on the currently viewed session.
    pub fn cancel_active_turn(&mut self, restore_prompt: bool) -> bool {
        let mut stopped = false;
        let mut prompt_to_restore: Option<String> = None;

        if let Some(cid) = self.active_session().map(|s| s.id.clone()) {
            self.cancel_pending_question_for_session(&cid);
            if let Some(turn) = self.active_agy_turns.remove(&cid) {
                Self::terminate_turn_handle(&turn);
                self.resident_pool_session_ids.remove(&cid);
                let _ = self.refresh_resident_pool_from_backend();
                prompt_to_restore = Some(turn.user_prompt);
                stopped = true;
            }
        }

        if self.local_pending_reply.take().is_some() {
            stopped = true;
        }
        if self.demo_anim || self.transcript_pending {
            self.demo_anim = false;
            self.transcript_pending = false;
            stopped = true;
        }

        if !stopped {
            return false;
        }
        self.rebuild_sidebar_tree();

        if prompt_to_restore.is_none() {
            prompt_to_restore = self
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::User)
                .map(|m| m.content.clone());
        }

        if restore_prompt
            && self.input.text.trim().is_empty()
            && let Some(prompt) = prompt_to_restore
        {
            self.input = InputBuffer::from_text(&prompt);
            self.note_user_input();
        }

        self.messages.push(ChatMessage {
            role: MessageRole::System,
            timestamp: now_local_datetime_str(),
            thinking: None,
            content: "已停止当前回复生成；原提问已保留，可直接修改重发。".into(),
        });
        self.invalidate_chat_cache();
        self.auto_follow_chat = true;
        self.auto_follow_outline = true;
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            " [停止] 已中止本次生成 ".into(),
        ));
        true
    }

    pub(crate) fn finish_live_agy_turn(
        &mut self,
        turn: ActiveAgyTurn,
        outcome_opt: Option<AgyTurnOutcome>,
    ) {
        let pool_changed = self.refresh_resident_pool_from_backend();
        let viewed_before = self.active_session().map(|s| s.id.clone());
        let was_viewing_turn_session = viewed_before.as_deref() == Some(turn.session_id.as_str());

        let Some(outcome) = outcome_opt else {
            let notice = ChatMessage {
                role: MessageRole::System,
                timestamp: now_local_datetime_str(),
                thinking: None,
                content: "后台 `agy` 通道意外中断，未收到返回结果。".into(),
            };
            if was_viewing_turn_session {
                self.messages.push(notice);
                self.invalidate_chat_cache();
                self.auto_follow_chat = true;
            } else {
                self.pending_session_notices
                    .entry(turn.session_id)
                    .or_default()
                    .push(notice);
            }
            self.rebuild_sidebar_tree();
            return;
        };

        if outcome.cancelled {
            self.rebuild_sidebar_tree();
            return;
        }

        let target_id = outcome
            .real_conversation_id
            .clone()
            .unwrap_or_else(|| outcome.requested_session_id.clone());

        let mut migrated_title: Option<String> = None;
        // If a brand-new placeholder session (`＋ 新增会话`) was promoted to a real `agy` conversation ID:
        if target_id != outcome.requested_session_id {
            migrated_title = if self.live_backend {
                migrate_custom_session_title_in_storage(
                    &outcome.requested_session_id,
                    &target_id,
                    outcome.custom_title.as_deref(),
                )
            } else {
                outcome.custom_title.clone()
            };
            if self.pinned_ids.remove(&outcome.requested_session_id) {
                self.pinned_ids.insert(target_id.clone());
                let _ = save_pinned_session_ids(&self.pinned_ids);
            }
            if self.archived_ids.remove(&outcome.requested_session_id) {
                self.archived_ids.insert(target_id.clone());
                if let Some(folder) = self
                    .archived_session_folders
                    .remove(&outcome.requested_session_id)
                {
                    self.archived_session_folders
                        .insert(target_id.clone(), folder);
                }
                self.persist_archive_store(self.live_backend);
            }
            if self
                .private_session_ids
                .remove(&outcome.requested_session_id)
            {
                self.private_session_ids.insert(target_id.clone());
                let _ = save_private_mode(&self.private_session_ids, &self.private_workspaces);
            }
            if let Some(m) = self.session_models.remove(&outcome.requested_session_id) {
                self.session_models.insert(target_id.clone(), m);
                if self.live_backend {
                    let _ = save_session_models(&self.session_models);
                }
            }
            if let Some(old_notices) = self
                .pending_session_notices
                .remove(&outcome.requested_session_id)
            {
                self.pending_session_notices
                    .entry(target_id.clone())
                    .or_default()
                    .extend(old_notices);
            }
            if let Some(mut old_queue) = self
                .pending_agent_questions
                .remove(&outcome.requested_session_id)
            {
                for pq in &mut old_queue {
                    pq.session_id = target_id.clone();
                }
                let dest = self
                    .pending_agent_questions
                    .entry(target_id.clone())
                    .or_default();
                old_queue.append(dest);
                *dest = old_queue;
                if let ModalState::AgentQuestion { session_key } = &mut self.modal
                    && *session_key == outcome.requested_session_id
                {
                    *session_key = target_id.clone();
                }
            }
            if self.live_backend {
                remove_placeholder_session_in_storage(&outcome.requested_session_id);
            }
            if let Some(s) = self
                .sessions
                .iter_mut()
                .find(|s| s.id == outcome.requested_session_id)
            {
                s.id = target_id.clone();
                if self.live_backend
                    && let Some(mt) = &migrated_title
                {
                    s.title = mt.clone();
                }
            }
        }

        // Refresh session list & quota from SQLite while keeping user's selected session focused
        let keep_id = if was_viewing_turn_session {
            Some(target_id.clone())
        } else {
            viewed_before
        };
        if self.live_backend {
            self.quota = load_quota_info();
            self.request_live_quota_refresh();
            let mut reloaded = group_sessions_by_workspace_with_pins(
                load_sessions_from_default_db(),
                &self.pinned_ids,
            );
            let preserved: Vec<SessionItem> = self
                .sessions
                .iter()
                .filter(|s| {
                    (self.active_agy_turns.contains_key(&s.id)
                        || keep_id.as_deref() == Some(s.id.as_str()))
                        && !reloaded.iter().any(|r| r.id == s.id)
                })
                .cloned()
                .collect();
            if !reloaded.is_empty() {
                if !preserved.is_empty() {
                    reloaded.extend(preserved);
                    reloaded = group_sessions_by_workspace_with_pins(reloaded, &self.pinned_ids);
                }
                self.sessions = reloaded;
                if let Some(kid) = &keep_id
                    && let Some(pos) = self.sessions.iter().position(|s| &s.id == kid)
                {
                    self.selected_session = pos;
                } else {
                    self.selected_session = self.selected_session.min(self.sessions.len() - 1);
                }
                self.rebuild_sidebar_tree();
            } else if pool_changed {
                self.rebuild_sidebar_tree();
            }
            self.persist_active_session_if(true);
        } else {
            self.rebuild_sidebar_tree();
        }

        let raw_done_title = self
            .sessions
            .iter()
            .find(|s| s.id == target_id || s.id == outcome.requested_session_id)
            .map(|s| s.title.as_str())
            .filter(|t| !t.trim().is_empty() && *t != "新会话")
            .or(migrated_title.as_deref())
            .or(outcome.custom_title.as_deref())
            .unwrap_or("后台会话");
        let done_title = if self.is_session_id_private(&target_id) {
            mask_title_asterisks(raw_done_title)
        } else {
            raw_done_title.to_string()
        };

        if was_viewing_turn_session {
            self.sync_active_session();
            let has_user_msg = self
                .messages
                .iter()
                .rev()
                .take(3)
                .any(|m| m.role == MessageRole::User && m.content == turn.user_prompt);

            if let Some(err_msg) = outcome.error_message {
                if !has_user_msg {
                    self.messages.push(ChatMessage {
                        role: MessageRole::User,
                        timestamp: turn.user_timestamp,
                        thinking: None,
                        content: turn.user_prompt,
                    });
                }
                self.messages.push(ChatMessage {
                    role: MessageRole::System,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: err_msg,
                });
                self.invalidate_chat_cache();
            } else if let Some(resp_text) = outcome.response_text
                && self
                    .messages
                    .last()
                    .is_none_or(|m| m.role != MessageRole::Assistant)
            {
                if !has_user_msg {
                    self.messages.push(ChatMessage {
                        role: MessageRole::User,
                        timestamp: turn.user_timestamp,
                        thinking: None,
                        content: turn.user_prompt,
                    });
                }
                self.messages.push(ChatMessage {
                    role: MessageRole::Assistant,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: resp_text,
                });
                self.invalidate_chat_cache();
            }
            self.transcript_pending = false;
            self.auto_follow_chat = true;
            self.auto_follow_outline = true;
            self.refresh_right_files();
            self.refresh_token_usage();
        } else if let Some(err_msg) = outcome.error_message {
            let bucket = self.pending_session_notices.entry(target_id).or_default();
            bucket.push(ChatMessage {
                role: MessageRole::User,
                timestamp: turn.user_timestamp,
                thinking: None,
                content: turn.user_prompt,
            });
            bucket.push(ChatMessage {
                role: MessageRole::System,
                timestamp: now_local_datetime_str(),
                thinking: None,
                content: err_msg,
            });
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(3200),
                format!(" ⚠ 后台任务异常：{done_title} "),
            ));
        } else {
            if !self.live_backend
                && let Some(resp_text) = outcome.response_text
            {
                let bucket = self.pending_session_notices.entry(target_id).or_default();
                bucket.push(ChatMessage {
                    role: MessageRole::User,
                    timestamp: turn.user_timestamp,
                    thinking: None,
                    content: turn.user_prompt,
                });
                bucket.push(ChatMessage {
                    role: MessageRole::Assistant,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: resp_text,
                });
            }
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(3200),
                format!(" ✓ 后台任务已完成：{done_title} "),
            ));
        }
    }

    pub(crate) fn resolve_model_for_session(
        &self,
        session_id: &str,
        transcript_model: String,
    ) -> String {
        self.session_models
            .get(session_id)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or(transcript_model)
    }

    /// Synchronize center conversation content, workspace, model, token count, and right panel files.
    pub fn sync_active_session(&mut self) {
        self.local_pending_reply = None;
        self.chat_selection = None;
        self.composer_selection = None;
        self.outline_scroll = 0;
        self.outline_scrollbar_dragging = false;
        self.auto_follow_outline = true;
        self.selected_outline_idx = None;
        self.last_outline_click = None;
        self.files_scroll = 0;
        let target_activity_sid = self
            .sessions
            .get(self.selected_session)
            .map(|s| s.id.clone());
        if self.live_activity_session_id != target_activity_sid {
            self.reset_live_turn_activity(target_activity_sid);
        }
        let Some(session) = self.sessions.get(self.selected_session).cloned() else {
            self.messages.clear();
            self.invalidate_chat_cache();
            self.last_rendered_chat_base = Arc::from([]);
            self.last_rendered_pending_lines.clear();
            self.right_files.clear();
            self.context_tokens = 0;
            self.token_speed_tps = None;
            self.transcript_pending = false;
            self.last_transcript_stamp = None;
            self.workspace_path = "-".into();
            self.refresh_token_usage();
            return;
        };

        let transcript = load_session_transcript(&session, &self.default_model);
        self.messages = transcript.messages;
        if let Some(turn) = self.active_agy_turns.get(&session.id)
            && self
                .messages
                .last()
                .is_none_or(|m| m.role != MessageRole::User || m.content != turn.user_prompt)
        {
            // Clear empty-session placeholder notice if this is the very first turn in a new session
            if self.messages.len() == 1 && self.messages[0].role == MessageRole::System {
                self.messages.clear();
            }
            self.messages.push(ChatMessage {
                role: MessageRole::User,
                timestamp: turn.user_timestamp.clone(),
                thinking: None,
                content: turn.user_prompt.clone(),
            });
        }
        if let Some(notices) = self.pending_session_notices.remove(&session.id)
            && !notices.is_empty()
        {
            if self.messages.len() == 1
                && self.messages[0].role == MessageRole::System
                && !has_real_conversation_db(&session.id)
            {
                self.messages.clear();
            }
            for msg in notices {
                let dup = self
                    .messages
                    .iter()
                    .rev()
                    .take(3)
                    .any(|m| m.role == msg.role && m.content == msg.content);
                if !dup {
                    self.messages.push(msg);
                }
            }
        }
        self.invalidate_chat_cache();
        self.model_name = self.resolve_model_for_session(&session.id, transcript.model_name);
        self.context_tokens = transcript.context_tokens;
        self.token_speed_tps = transcript.token_speed_tps;
        self.transcript_pending =
            transcript.is_turn_pending && self.active_turn_for_current_session().is_none();
        self.last_transcript_stamp = transcript.stamp;
        let ws_changed = self.workspace_path != session.workspace;
        self.workspace_path = session.workspace;
        #[cfg(not(test))]
        if ws_changed && self.live_backend {
            self.installed_skills =
                crate::sessions::discover_installed_skills(&self.workspace_path);
            self.categorized_skills =
                crate::sessions::discover_categorized_skills(&self.workspace_path);
        }
        #[cfg(test)]
        let _ = ws_changed;
        self.chat_scroll = 0;
        self.auto_follow_chat = true;
        if self.transcript_pending {
            self.anim_started_at = Instant::now();
        }
        self.refresh_right_files();
        self.refresh_token_usage();
        if matches!(self.modal, ModalState::None)
            && let Some(key) = self.pending_question_key_for_session(&session.id)
        {
            self.modal = ModalState::AgentQuestion { session_key: key };
        }
    }

    pub fn request_live_quota_refresh(&mut self) -> bool {
        if !self.live_backend {
            return false;
        }
        trigger_background_quota_refresh()
    }

    /// Rebuilds an open Settings modal's model list after `agy` models are refreshed dynamically.
    pub fn refresh_open_settings_catalog(&mut self) {
        if let ModalState::Settings {
            catalog,
            family_idx,
            tier_indices,
            ..
        } = &mut self.modal
        {
            let focus_model = catalog
                .get(*family_idx)
                .map(|spec| {
                    let t_idx = tier_indices.get(*family_idx).copied().unwrap_or(0);
                    spec.compose_name(t_idx)
                })
                .unwrap_or_else(|| self.model_name.clone());
            let next_catalog = build_model_catalog(&self.model_name, &self.default_model);
            let (next_fam, next_tiers) = init_picker_selection(&next_catalog, &focus_model);
            *catalog = next_catalog;
            *family_idx = next_fam;
            *tier_indices = next_tiers;
        }
    }

    /// Applies an `agy update` background result to `App` state, chat log, and Settings modal.
    pub fn apply_agy_update_outcome(&mut self, outcome: AgyUpdateOutcome) {
        self.agy_update_in_flight = false;
        if let Some(ver) = &outcome.new_version {
            self.agy_version = Some(ver.clone());
        }
        self.refresh_open_settings_catalog();
        #[cfg(not(test))]
        if self.live_backend {
            self.installed_skills =
                crate::sessions::discover_installed_skills(&self.workspace_path);
            self.categorized_skills =
                crate::sessions::discover_categorized_skills(&self.workspace_path);
        }
        self.messages.push(ChatMessage {
            role: MessageRole::System,
            timestamp: now_local_datetime_str(),
            thinking: None,
            content: outcome.detail_message,
        });
        self.invalidate_chat_cache();
        self.auto_follow_chat = true;
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(3200),
            outcome.toast_text,
        ));
    }

    /// Triggers an asynchronous `agy update` + dynamic model sync check without blocking the UI.
    pub fn trigger_agy_update(&mut self) -> bool {
        if self.agy_update_in_flight {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2400),
                " ⏳ agy 正在后台检查更新中，请稍候… ".into(),
            ));
            return false;
        }
        if !self.active_agy_turns.is_empty() {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2800),
                " ⚠ 当前有对话正在生成，请等待完成或按 Ctrl+X 停止后再更新 agy ".into(),
            ));
            return false;
        }
        if !self.live_backend {
            let ver_note = self
                .agy_version
                .as_deref()
                .map(|v| format!("当前检测版本：`v{v}`。\n"))
                .unwrap_or_default();
            self.messages.push(ChatMessage {
                role: MessageRole::System,
                timestamp: now_local_datetime_str(),
                thinking: None,
                content: format!(
                    "已触发 `agy CLI` 更新检查（离线测试模式未连接远端更新源）。\n{ver_note}"
                )
                .trim_end()
                .to_string(),
            });
            self.invalidate_chat_cache();
            self.auto_follow_chat = true;
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2400),
                " ✓ 已触发 agy 更新检查 ".into(),
            ));
            return true;
        }

        shutdown_all_persistent_agy_workers();
        self.resident_pool_session_ids.clear();
        self.rebuild_sidebar_tree();
        self.agy_update_in_flight = true;
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2800),
            " ↻ 正在后台执行 agy update 检查更新… ".into(),
        ));
        let tx = self.bg_tx.clone();
        let wake = Arc::clone(&self.bg_wakeup);
        std::thread::spawn(move || {
            let _ = tx.send(BgEvent::AgyUpdateFinished(run_agy_update()));
            wake.store(true, Ordering::Release);
        });
        true
    }

    pub fn toggle_thinking(&mut self) {
        self.show_thinking = !self.show_thinking;
    }

    pub fn scroll_chat_up(&mut self, lines: usize) {
        self.auto_follow_chat = false;
        self.selected_outline_idx = None;
        self.chat_scroll = self.chat_scroll.saturating_sub(lines);
    }

    pub fn scroll_chat_down(&mut self, lines: usize) {
        self.selected_outline_idx = None;
        let next = self
            .chat_scroll
            .saturating_add(lines)
            .min(self.chat_max_scroll);
        self.chat_scroll = next;
        if self.chat_scroll >= self.chat_max_scroll {
            self.auto_follow_chat = true;
        }
    }

    pub fn rendered_chat_line_count(&self) -> usize {
        self.last_rendered_chat_base.len() + self.last_rendered_pending_lines.len()
    }

    pub fn rendered_chat_line(&self, idx: usize) -> Option<&Line<'static>> {
        let base_len = self.last_rendered_chat_base.len();
        if idx < base_len {
            self.last_rendered_chat_base.get(idx)
        } else {
            self.last_rendered_pending_lines.get(idx - base_len)
        }
    }

    #[cfg(test)]
    pub fn iter_rendered_chat_lines(&self) -> impl Iterator<Item = &Line<'static>> {
        self.last_rendered_chat_base
            .iter()
            .chain(self.last_rendered_pending_lines.iter())
    }

    /// Starts mouse drag selection inside `chat_inner` at screen `(x, y)`.
    pub fn begin_chat_selection(&mut self, chat_rect: Rect, x: u16, y: u16) {
        self.composer_selection = None;
        let pos = self.screen_to_chat_pos(chat_rect, x, y);
        self.chat_selection = Some(ChatSelection {
            anchor: pos,
            focus: pos,
            dragging: true,
        });
    }

    /// Updates mouse drag selection inside `chat_inner` (auto-scrolling when dragging against top/bottom edges).
    pub fn update_chat_selection(&mut self, chat_rect: Rect, x: u16, y: u16) {
        if !self.chat_selection.is_some_and(|s| s.dragging) {
            return;
        }
        if y < chat_rect.y {
            self.scroll_chat_up(1);
        } else if y >= chat_rect.bottom() {
            self.scroll_chat_down(1);
        }
        let pos = self.screen_to_chat_pos(chat_rect, x, y);
        if let Some(sel) = &mut self.chat_selection {
            sel.focus = pos;
        }
    }

    /// Copies a pure text snippet (code block or full plain-text reply) without box borders/Markdown syntax.
    pub fn copy_snippet(&mut self, text: &str, label: &str, copy_to_os: bool) {
        self.last_copied_text = Some(text.to_string());
        if copy_to_os {
            copy_text_to_clipboard(text);
        }
        let char_count = text.chars().count();
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            format!(" ✓ {label}（{char_count} 字符） "),
        ));
    }

    /// Copies the active non-empty chat selection (if any) to clipboard without clearing the highlight.
    pub fn copy_active_chat_selection(&mut self, copy_to_os: bool) -> Option<String> {
        let sel = self.chat_selection?;
        if !sel.is_non_empty() {
            return None;
        }
        let extracted = self.extract_selected_chat_text()?;
        if extracted.is_empty() {
            return None;
        }
        self.copy_snippet(&extracted, "已复制", copy_to_os);
        Some(extracted)
    }

    /// Handles `Ctrl+C` as copy (never quitting): copies selected chat text or active input buffer.
    pub fn handle_ctrl_c_copy(&mut self, copy_to_os: bool) {
        if self.copy_active_chat_selection(copy_to_os).is_some() {
            return;
        }
        let fallback = match &self.modal {
            ModalState::Prompt(p) if !p.input.text.is_empty() => {
                Some((p.input.text.clone(), "已复制输入框内容"))
            }
            ModalState::FilePicker { filter, .. } if !filter.text.is_empty() => {
                Some((filter.text.clone(), "已复制搜索内容"))
            }
            ModalState::None
                if self.sidebar_search_active && !self.sidebar_search_query.text.is_empty() =>
            {
                Some((self.sidebar_search_query.text.clone(), "已复制搜索内容"))
            }
            ModalState::None if !self.sidebar_search_active && !self.input.text.is_empty() => {
                if let Some(selected) = self.composer_selected_text() {
                    Some((selected, "已复制选中输入"))
                } else {
                    Some((self.input.text.clone(), "已复制输入框内容"))
                }
            }
            _ => None,
        };
        if let Some((text, label)) = fallback {
            self.copy_snippet(&text, label, copy_to_os);
        } else {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2200),
                " ℹ 拖选对话或点 [⧉ ] 可复制内容（退出请按 Esc） ".into(),
            ));
        }
    }

    /// Completes mouse drag selection; if non-empty, copies selected text to clipboard and triggers toast.
    pub fn finish_chat_selection(&mut self, copy_to_os: bool) -> Option<String> {
        let mut sel = self.chat_selection?;
        sel.dragging = false;
        if !sel.is_non_empty() {
            self.chat_selection = None;
            return None;
        }
        self.chat_selection = Some(sel);
        let copied = self.copy_active_chat_selection(copy_to_os);
        if copied.is_none() {
            self.chat_selection = None;
        }
        copied
    }

    pub(crate) fn screen_to_chat_pos(&self, chat_rect: Rect, x: u16, y: u16) -> TextPos {
        let clamped_y = y.clamp(chat_rect.y, chat_rect.bottom().saturating_sub(1));
        let rel_y = (clamped_y - chat_rect.y) as usize;
        let max_line = self.rendered_chat_line_count().saturating_sub(1);
        let doc_line = (self.chat_scroll + rel_y).min(max_line);
        let col = x.saturating_sub(chat_rect.x).min(chat_rect.width);
        TextPos {
            line: doc_line,
            col,
        }
    }

    pub fn extract_selected_chat_text(&self) -> Option<String> {
        let sel = self.chat_selection?;
        let total_lines = self.rendered_chat_line_count();
        if !sel.is_non_empty() || total_lines == 0 {
            return None;
        }
        let (start, end) = sel.ordered();
        let last_idx = total_lines - 1;
        let s_line = start.line.min(last_idx);
        let e_line = end.line.min(last_idx);

        let mut lines_out = Vec::with_capacity(e_line - s_line + 1);
        for idx in s_line..=e_line {
            let Some(line) = self.rendered_chat_line(idx) else {
                continue;
            };
            let c_start = if idx == s_line { start.col } else { 0 };
            let c_end = if idx == e_line { end.col } else { u16::MAX };
            let slice = extract_line_columns(line, c_start, c_end);
            lines_out.push(slice.trim_end_matches(' ').to_string());
        }
        Some(lines_out.join("\n"))
    }

    pub fn on_composer_text_edited(&mut self) {
        self.slash_selected = 0;
        self.slash_scroll = 0;
        self.slash_dismissed_for = None;
    }

    pub fn split_slash_command_parts(raw: &str) -> Option<(&str, Option<&str>)> {
        let after = raw.strip_prefix('/')?;
        if after.len() >= 5
            && after.is_char_boundary(4)
            && after[..4].eq_ignore_ascii_case("todo")
            && matches!(after[4..].chars().next(), Some(':' | '：'))
        {
            let tail = &after[4..];
            let sep_len = tail.chars().next().map(|c| c.len_utf8()).unwrap_or(0);
            return Some(("todo", Some(tail[sep_len..].trim_start())));
        }
        if let Some(ws_idx) = after.find(char::is_whitespace) {
            Some((&after[..ws_idx], Some(after[ws_idx..].trim_start())))
        } else {
            Some((after, None))
        }
    }

    pub(crate) fn find_slash_command_spec(cmd_lower: &str) -> Option<&'static SlashCommandSpec> {
        SLASH_COMMANDS
            .iter()
            .find(|s| s.cmd == cmd_lower || s.aliases.contains(&cmd_lower))
    }

    pub(crate) fn rank_slash_match(
        cmd_no_slash: &str,
        aliases: &[&str],
        summary: &str,
        q: &str,
    ) -> Option<u8> {
        if q.is_empty() {
            return Some(0);
        }
        if cmd_no_slash == q {
            return Some(0);
        }
        if aliases
            .iter()
            .any(|a| a.strip_prefix('/').unwrap_or(a) == q)
        {
            return Some(1);
        }
        if cmd_no_slash.starts_with(q) {
            return Some(2);
        }
        if aliases
            .iter()
            .any(|a| a.strip_prefix('/').unwrap_or(a).starts_with(q))
        {
            return Some(3);
        }
        if cmd_no_slash.contains(q)
            || aliases
                .iter()
                .any(|a| a.strip_prefix('/').unwrap_or(a).contains(q))
        {
            return Some(4);
        }
        if summary.to_lowercase().contains(q) {
            return Some(5);
        }
        None
    }

    pub(crate) fn build_slash_subarg_state(
        &self,
        cmd_lower: &str,
        arg_part: &str,
    ) -> Option<SlashPopupState> {
        let arg_trimmed = arg_part.trim();
        let arg_lower = arg_trimmed.to_ascii_lowercase();

        match cmd_lower {
            "/mode" => {
                if arg_lower == "auto" || arg_lower == "plan" {
                    return None;
                }
                let candidates = [
                    ("auto", "Auto 自动执行模式（自动读写修改与运行命令）"),
                    ("plan", "Plan 只读规划模式（先分析出方案，不直接改文件）"),
                ];
                let items: Vec<SlashSuggestionItem> = candidates
                    .into_iter()
                    .filter(|(opt, desc)| {
                        arg_lower.is_empty()
                            || opt.starts_with(&arg_lower)
                            || desc.to_lowercase().contains(&arg_lower)
                    })
                    .map(|(opt, desc)| {
                        let cmd = format!("/mode {opt}");
                        SlashSuggestionItem {
                            display_cmd: cmd.clone(),
                            alias_hint: String::new(),
                            arg_hint: String::new(),
                            summary: desc.to_string(),
                            fill_text: cmd,
                            source: SlashCommandSource::Local,
                            requires_arg: false,
                        }
                    })
                    .collect();
                (!items.is_empty()).then_some(SlashPopupState::CandidateList {
                    items,
                    is_subarg: true,
                })
            }
            "/effort" => {
                let catalog = build_model_catalog(&self.model_name, &self.default_model);
                let target_model = if is_orchestrator_model(&self.model_name) {
                    self.orchestrator_config.planner.as_str()
                } else {
                    self.model_name.as_str()
                };
                let (active_fam, _) = split_model_and_tier(target_model);
                let tiers: Vec<String> = catalog
                    .iter()
                    .find(|s| s.family == active_fam && !s.tiers.is_empty())
                    .map(|s| s.tiers.clone())
                    .unwrap_or_else(|| vec!["Low".into(), "Medium".into(), "High".into()]);
                if tiers.iter().any(|t| t.eq_ignore_ascii_case(arg_trimmed)) {
                    return None;
                }
                let items: Vec<SlashSuggestionItem> = tiers
                    .into_iter()
                    .filter(|t| {
                        arg_lower.is_empty() || t.to_ascii_lowercase().starts_with(&arg_lower)
                    })
                    .map(|t| {
                        let cmd = format!("/effort {}", t.to_ascii_lowercase());
                        SlashSuggestionItem {
                            display_cmd: cmd.clone(),
                            alias_hint: String::new(),
                            arg_hint: String::new(),
                            summary: format!("将 {active_fam} 推理强度设为 {t}"),
                            fill_text: cmd,
                            source: SlashCommandSource::Local,
                            requires_arg: false,
                        }
                    })
                    .collect();
                (!items.is_empty()).then_some(SlashPopupState::CandidateList {
                    items,
                    is_subarg: true,
                })
            }
            "/model" => {
                let catalog = build_model_catalog(&self.model_name, &self.default_model);
                let is_exact_composed = catalog.iter().any(|s| {
                    s.family.eq_ignore_ascii_case(arg_trimmed) && s.tiers.is_empty()
                        || s.tiers
                            .iter()
                            .enumerate()
                            .any(|(ti, _)| s.compose_name(ti).eq_ignore_ascii_case(arg_trimmed))
                });
                if is_exact_composed {
                    return None;
                }
                let items: Vec<SlashSuggestionItem> = catalog
                    .into_iter()
                    .filter_map(|spec| {
                        let full = spec.compose_name(spec.default_tier_idx);
                        let matched = arg_lower.is_empty()
                            || spec.family.to_ascii_lowercase().contains(&arg_lower)
                            || full.to_ascii_lowercase().contains(&arg_lower);
                        if !matched {
                            return None;
                        }
                        let tiers_txt = if spec.tiers.is_empty() {
                            "默认".to_string()
                        } else {
                            spec.tiers.join("/")
                        };
                        let cmd = format!("/model {full}");
                        Some(SlashSuggestionItem {
                            display_cmd: cmd.clone(),
                            alias_hint: String::new(),
                            arg_hint: String::new(),
                            summary: format!("切换到 {}（可选挡位：{tiers_txt}）", spec.family),
                            fill_text: cmd,
                            source: SlashCommandSource::Local,
                            requires_arg: false,
                        })
                    })
                    .collect();
                (!items.is_empty()).then_some(SlashPopupState::CandidateList {
                    items,
                    is_subarg: true,
                })
            }
            _ => None,
        }
    }

    pub fn slash_popup_state(&self) -> SlashPopupState {
        if !matches!(self.modal, ModalState::None)
            || self.sidebar_search_active
            || !self.input.text.starts_with('/')
            || self.input.text.contains('\n')
            || self.slash_dismissed_for.as_deref() == Some(self.input.text.as_str())
        {
            return SlashPopupState::Hidden;
        }

        let Some((cmd_raw, arg_opt)) = Self::split_slash_command_parts(&self.input.text) else {
            return SlashPopupState::Hidden;
        };

        if let Some(arg_part) = arg_opt {
            if cmd_raw.is_empty() {
                return SlashPopupState::Hidden;
            }
            let cmd_lower = format!("/{}", cmd_raw.to_ascii_lowercase());
            if let Some(subarg_state) = self.build_slash_subarg_state(&cmd_lower, arg_part) {
                return subarg_state;
            }
            if let Some(spec) = Self::find_slash_command_spec(&cmd_lower) {
                let cmd_usage = if spec.arg_hint.is_empty() {
                    spec.cmd.to_string()
                } else {
                    format!("{} {}", spec.cmd, spec.arg_hint)
                };
                return SlashPopupState::UsageHint {
                    cmd_usage,
                    badge: spec.source.badge(),
                    summary: spec.summary.to_string(),
                };
            }
            if let Some(skill) = self
                .installed_skills
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(cmd_raw))
            {
                return SlashPopupState::UsageHint {
                    cmd_usage: format!("/{} [任务说明]", skill.name),
                    badge: SlashCommandSource::Skill.badge(),
                    summary: skill.description.clone(),
                };
            }
            return SlashPopupState::Hidden;
        }

        let q = cmd_raw.to_ascii_lowercase();
        let mut ranked: Vec<((u8, u8, usize), SlashSuggestionItem)> = Vec::new();

        for (idx, spec) in SLASH_COMMANDS.iter().enumerate() {
            let cmd_no_slash = spec.cmd.strip_prefix('/').unwrap_or(spec.cmd);
            if let Some(rank) = Self::rank_slash_match(cmd_no_slash, spec.aliases, spec.summary, &q)
            {
                let alias_hint = if spec.aliases.is_empty() {
                    String::new()
                } else {
                    let short: Vec<&str> = spec
                        .aliases
                        .iter()
                        .map(|a| a.strip_prefix('/').unwrap_or(a))
                        .collect();
                    format!("({})", short.join("/"))
                };
                ranked.push((
                    (rank, 0, idx),
                    SlashSuggestionItem {
                        display_cmd: spec.cmd.to_string(),
                        alias_hint,
                        arg_hint: spec.arg_hint.to_string(),
                        summary: spec.summary.to_string(),
                        fill_text: spec.cmd.to_string(),
                        source: spec.source,
                        requires_arg: spec.requires_arg,
                    },
                ));
            }
        }

        let base_idx = SLASH_COMMANDS.len();
        for (idx, skill) in self.installed_skills.iter().enumerate() {
            let name_lower = skill.name.to_ascii_lowercase();
            if let Some(rank) = Self::rank_slash_match(&name_lower, &[], &skill.description, &q) {
                let cmd = format!("/{}", skill.name);
                ranked.push((
                    (rank, 1, base_idx + idx),
                    SlashSuggestionItem {
                        display_cmd: cmd.clone(),
                        alias_hint: String::new(),
                        arg_hint: "[任务说明]".to_string(),
                        summary: skill.description.clone(),
                        fill_text: cmd,
                        source: SlashCommandSource::Skill,
                        requires_arg: false,
                    },
                ));
            }
        }

        if ranked.is_empty() {
            return SlashPopupState::Hidden;
        }
        ranked.sort_by_key(|(key, _)| *key);
        SlashPopupState::CandidateList {
            items: ranked.into_iter().map(|(_, item)| item).collect(),
            is_subarg: false,
        }
    }

    pub fn dismiss_slash_popup(&mut self) -> bool {
        if matches!(self.slash_popup_state(), SlashPopupState::Hidden) {
            return false;
        }
        self.slash_dismissed_for = Some(self.input.text.clone());
        true
    }

    pub fn step_slash_selection(&mut self, delta: isize) -> bool {
        let SlashPopupState::CandidateList { items, .. } = self.slash_popup_state() else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let len = items.len() as isize;
        let cur = (self.slash_selected.min(items.len() - 1)) as isize;
        self.slash_selected = (cur + delta).rem_euclid(len) as usize;
        true
    }

    pub fn complete_slash_on_tab(&mut self) -> bool {
        let SlashPopupState::CandidateList { items, is_subarg } = self.slash_popup_state() else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let item = &items[self.slash_selected.min(items.len() - 1)];
        let next_text = if !is_subarg && !item.arg_hint.is_empty() {
            format!("{} ", item.fill_text)
        } else {
            item.fill_text.clone()
        };
        self.input = InputBuffer::from_text(&next_text);
        self.on_composer_text_edited();
        true
    }

    pub fn handle_slash_enter(&mut self, persist: bool) -> bool {
        let SlashPopupState::CandidateList { items, is_subarg } = self.slash_popup_state() else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let item = items[self.slash_selected.min(items.len() - 1)].clone();
        if !is_subarg && item.requires_arg {
            self.input = InputBuffer::from_text(&format!("{} ", item.fill_text));
            self.on_composer_text_edited();
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2600),
                format!(" ℹ 请继续输入 {} 后按 Enter 执行 ", item.arg_hint),
            ));
            return true;
        }
        self.input = InputBuffer::from_text(&item.fill_text);
        self.on_composer_text_edited();
        self.submit_input_with_persistence(persist);
        true
    }

    pub fn click_slash_suggestion(&mut self, idx: usize, persist: bool) {
        self.slash_selected = idx;
        if !self.handle_slash_enter(persist) {
            self.dismiss_slash_popup();
        }
        self.note_user_input();
    }

    #[cfg(test)]
    pub fn submit_input(&mut self) {
        let persist = self.live_backend;
        self.submit_input_with_persistence(persist);
    }

    pub fn submit_input_with_persistence(&mut self, persist: bool) {
        self.composer_selection = None;
        self.on_composer_text_edited();
        let raw = self.input.take();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }

        if let Some((cmd_raw, arg_opt)) = Self::split_slash_command_parts(trimmed) {
            let cmd_lower = format!("/{}", cmd_raw.to_ascii_lowercase());
            if let Some(spec) = Self::find_slash_command_spec(&cmd_lower) {
                match spec.source {
                    SlashCommandSource::Local => {
                        self.handle_slash_command(
                            trimmed.strip_prefix('/').unwrap_or(trimmed),
                            persist,
                        );
                        return;
                    }
                    SlashCommandSource::Agy => {
                        if spec.requires_arg && arg_opt.unwrap_or("").trim().is_empty() {
                            self.input = InputBuffer::from_text(&format!("{} ", spec.cmd));
                            self.on_composer_text_edited();
                            self.copy_toast = Some((
                                Instant::now() + Duration::from_millis(2600),
                                format!(
                                    " ℹ 用法：{} {}（请继续输入后按 Enter 发送） ",
                                    spec.cmd, spec.arg_hint
                                ),
                            ));
                            return;
                        }
                        // Fall through directly into `agy` conversation turn pipeline
                    }
                    SlashCommandSource::Skill => {}
                }
            } else if !self
                .installed_skills
                .iter()
                .any(|s| s.name.eq_ignore_ascii_case(cmd_raw))
            {
                self.handle_slash_command(trimmed.strip_prefix('/').unwrap_or(trimmed), persist);
                return;
            }
        }

        if self.live_backend
            && self
                .active_session()
                .is_some_and(|s| self.active_agy_turns.contains_key(&s.id))
        {
            // Keep user's typed text intact if this same session already has a turn running
            self.input = InputBuffer::from_text(&raw);
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2600),
                " ⏳ 当前会话正在生成回复中，可切换到其他会话并行提问… ".into(),
            ));
            return;
        }

        if self.live_backend
            && self
                .active_session()
                .is_some_and(|s| self.is_session_locked(&s.id))
        {
            self.input = InputBuffer::from_text(&raw);
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(3600),
                " ⚠ 该会话正在另一 agy 终端运行占用，请切换或新建会话后按 Enter ".into(),
            ));
            let already_warned = self.messages.last().is_some_and(|m| {
                m.role == MessageRole::System
                    && m.content.contains("正在另一个终端的 `agy` 窗口中打开运行")
            });
            if !already_warned {
                self.messages.push(ChatMessage {
                    role: MessageRole::System,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: "该会话当前正在另一个终端的 `agy` 窗口中打开运行（会话锁占用中）。\n为避免两个窗口同时写入造成历史覆盖与请求冲突，已为你保留输入框中的文字：你可以切换到左侧其他会话，或右键工作区选择「新增会话」后直接按 `Enter` 发送。".into(),
                });
                self.invalidate_chat_cache();
                self.auto_follow_chat = true;
            }
            return;
        }

        // If this was a fresh empty session showing only the initial SYSTEM hint, clear that hint first
        if self.messages.len() == 1
            && self.messages[0].role == MessageRole::System
            && self
                .active_session()
                .is_some_and(|s| !has_real_conversation_db(&s.id))
        {
            self.messages.clear();
        }

        let user_ts = now_local_datetime_str();
        let prompt_str = trimmed.to_string();
        self.messages.push(ChatMessage {
            role: MessageRole::User,
            timestamp: user_ts.clone(),
            thinking: None,
            content: prompt_str.clone(),
        });
        self.invalidate_chat_cache();
        self.auto_follow_chat = true;
        self.auto_follow_outline = true;

        if !self.live_backend {
            let sid = self.active_session().map(|s| s.id.clone());
            self.reset_live_turn_activity(sid);
            self.anim_started_at = Instant::now();
            self.local_pending_reply = Some((
                Instant::now() + Duration::from_millis(4500),
                format!("模拟回复：{prompt_str}"),
            ));
            return;
        }

        // Ensure an active session exists
        let session = match self.active_session().cloned() {
            Some(s) => s,
            None => {
                let ws = self.workspace_path.clone();
                self.create_session_in_workspace(&ws, true)
            }
        };
        self.reset_live_turn_activity(Some(session.id.clone()));

        let custom_title = (!has_real_conversation_db(&session.id)
            && session.title != "新会话"
            && !session.title.starts_with("新会话 "))
        .then(|| session.title.clone());

        let (tx, rx) = mpsc::channel();
        let req_id = session.id.clone();
        let ws_dir = session.workspace.clone();
        let model_disp = self.model_name.clone();
        let exec_mode = self.exec_mode;
        let send_prompt = prompt_str.clone();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_child = Arc::clone(&child_slot);

        let orchestrator_settings_json = is_orchestrator_model(&model_disp)
            .then(|| self.orchestrator_config.to_settings_override_json());
        let req = AgyTurnRequest {
            requested_session_id: req_id,
            workspace_dir: ws_dir,
            model_display: model_disp,
            exec_mode,
            prompt: send_prompt,
            custom_title,
            orchestrator_settings_json,
        };

        std::thread::spawn(move || {
            let outcome = run_agy_turn_cancellable(req, worker_cancel, worker_child);
            let _ = tx.send(outcome);
        });

        let now = Instant::now();
        self.anim_started_at = now;
        let sid_key = session.id.clone();
        self.resident_pool_session_ids.remove(&sid_key);
        self.active_agy_turns.insert(
            sid_key,
            ActiveAgyTurn {
                session_id: session.id,
                user_prompt: prompt_str,
                user_timestamp: user_ts,
                started_at: now,
                rx,
                cancel_flag,
                child_slot,
            },
        );
        let _ = self.refresh_resident_pool_from_backend();
        self.rebuild_sidebar_tree();
    }

    pub fn btw_elapsed_secs(&self) -> f64 {
        self.active_btw_turn
            .as_ref()
            .map(|t| t.started_at.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    pub fn cancel_active_btw_turn(&mut self) {
        if let Some(turn) = self.active_btw_turn.take() {
            turn.cancel_flag.store(true, Ordering::Release);
            let child_opt = turn
                .child_slot
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            if let Some(ch_arc) = child_opt
                && let Ok(mut ch) = ch_arc.lock()
            {
                let _ = ch.kill();
                let _ = ch.wait();
            }
        }
        if let Some(drawer) = &mut self.btw_drawer
            && drawer.answer.is_none()
            && drawer.error.is_none()
        {
            drawer.error = Some("已取消本次 `/btw` 侧问。".into());
        }
    }

    pub fn close_btw_drawer(&mut self) {
        self.cancel_active_btw_turn();
        self.btw_drawer = None;
        self.btw_scrollbar_dragging = false;
        if matches!(self.modal, ModalState::Btw) {
            self.close_modal();
        }
    }

    pub fn expand_btw_drawer(&mut self) {
        if self.btw_drawer.is_some() {
            self.chat_selection = None;
            self.modal = ModalState::Btw;
        }
    }

    pub fn collapse_btw_expanded_modal(&mut self) {
        if matches!(self.modal, ModalState::Btw) {
            self.close_modal();
        }
    }

    pub fn close_btw_modal(&mut self) {
        self.collapse_btw_expanded_modal();
    }

    pub fn scroll_btw(&mut self, delta: i16) {
        if let Some(drawer) = &mut self.btw_drawer {
            drawer.scroll = drawer
                .scroll
                .saturating_add_signed(delta)
                .min(drawer.max_scroll);
        }
    }

    pub fn set_btw_scroll_from_scrollbar(&mut self, sb_rect: Rect, mouse_y: u16) {
        let Some(drawer) = &mut self.btw_drawer else {
            return;
        };
        let max_s = drawer.max_scroll as usize;
        let target = if max_s == 0 || sb_rect.height <= 1 {
            0
        } else {
            let rel = mouse_y.saturating_sub(sb_rect.y).min(sb_rect.height - 1) as usize;
            let denom = (sb_rect.height - 1) as usize;
            (rel * max_s + denom / 2) / denom
        };
        drawer.scroll = target.min(max_s) as u16;
    }

    pub fn copy_btw_answer(&mut self, copy_to_os: bool) -> bool {
        let ans = if let Some(a) = self.btw_drawer.as_ref().and_then(|d| d.answer.as_ref()) {
            a.clone()
        } else if let Some((_, _, a)) = &self.last_btw_qa {
            a.clone()
        } else {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2400),
                " ℹ 暂无可复制的 /btw 回答 ".into(),
            ));
            return false;
        };
        let plain = crate::markdown::markdown_to_plain_text(&ans);
        let target = if plain.trim().is_empty() { ans } else { plain };
        self.copy_snippet(&target, "已复制 /btw 回答", copy_to_os);
        true
    }

    pub fn start_btw_side_question(&mut self, question: &str) {
        let q = question.trim();
        if q.is_empty() {
            if let Some(drawer) = &mut self.btw_drawer {
                drawer.opened_at = Instant::now();
            } else if let Some((last_q, last_model, last_ans)) = &self.last_btw_qa {
                self.btw_drawer = Some(BtwDrawerState {
                    question: last_q.clone(),
                    model_label: last_model.clone(),
                    answer: Some(last_ans.clone()),
                    error: None,
                    scroll: 0,
                    max_scroll: 0,
                    opened_at: Instant::now(),
                });
            } else {
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2800),
                    " ℹ 用法：/btw 顺便问一句的内容（右侧下方拉出独立回答，不写入主对话） ".into(),
                ));
            }
            return;
        }

        self.cancel_active_btw_turn();
        self.chat_selection = None;
        self.btw_scrollbar_dragging = false;
        let model_label = self.model_name.clone();

        if !self.live_backend {
            let simulated = format!(
                "**关于「{q}」的独立侧问回复**：\n\n\
                 - 当前会话共 {} 条消息（主任务状态保持不变，未写入主对话历史）。\n\
                 - 使用模型：`{model_label}`。",
                self.messages.len()
            );
            self.last_btw_qa = Some((q.to_string(), model_label.clone(), simulated.clone()));
            self.btw_drawer = Some(BtwDrawerState {
                question: q.to_string(),
                model_label,
                answer: Some(simulated),
                error: None,
                scroll: 0,
                max_scroll: 0,
                opened_at: Instant::now(),
            });
            return;
        }

        let ws_dir = self
            .active_session()
            .map(|s| s.workspace.clone())
            .unwrap_or_else(|| self.workspace_path.clone());
        let sess_title = self.active_session_title();

        // Snapshot recent conversation context (last up to 6 non-system messages, capped to ~6k chars)
        let mut snippet_blocks: Vec<String> = Vec::new();
        let mut total_chars = 0usize;
        for msg in self
            .messages
            .iter()
            .rev()
            .filter(|m| m.role != MessageRole::System)
            .take(6)
        {
            let role_tag = match msg.role {
                MessageRole::User => "用户",
                MessageRole::Assistant => "助手",
                MessageRole::System => "系统",
            };
            let body: String = msg.content.trim().chars().take(900).collect();
            let block = format!("[{role_tag}]: {body}");
            let blen = block.chars().count();
            if total_chars + blen > 6000 && !snippet_blocks.is_empty() {
                break;
            }
            total_chars += blen;
            snippet_blocks.push(block);
        }
        snippet_blocks.reverse();
        let context_blob = if snippet_blocks.is_empty() {
            "（当前会话暂无历史消息）".to_string()
        } else {
            snippet_blocks.join("\n\n")
        };

        let main_turn_running = self
            .active_session()
            .is_some_and(|s| self.active_agy_turns.contains_key(&s.id));
        let main_status = if main_turn_running {
            "正在后台生成回复中（本侧问独立并行执行）"
        } else {
            "空闲"
        };

        let side_prompt = format!(
            "你正在回答用户针对主会话发起的「/btw」顺便侧问。\n\
             请遵守以下约束：\n\
             1. 仅作轻量只读解答：优先直接基于下方上下文作答；若确需核查工作区文件，仅使用只读工具，严禁修改/创建/删除文件或运行变更型命令，也不要读取 ~/.gemini 等其他会话内部文件。\n\
             2. 直接用简洁清晰的简体中文回答问题本身，避免寒暄和冗余铺垫。\n\n\
             【当前会话标题】{sess_title}\n\
             【主会话状态】{main_status}\n\
             【当前工作区】{ws_dir}\n\
             【近期对话上下文】\n{context_blob}\n\n\
             【用户的顺便提问 (/btw)】\n{q}"
        );

        let orchestrator_settings_json = is_orchestrator_model(&model_label)
            .then(|| self.orchestrator_config.to_settings_override_json());
        let req = BtwRequest {
            workspace_dir: ws_dir,
            model_display: model_label.clone(),
            orchestrator_settings_json,
            prompt: side_prompt,
        };
        let (tx, rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_child = Arc::clone(&child_slot);

        std::thread::spawn(move || {
            let outcome = run_btw_side_question_cancellable(req, worker_cancel, worker_child);
            let _ = tx.send(outcome);
        });

        self.btw_drawer = Some(BtwDrawerState {
            question: q.to_string(),
            model_label: model_label.clone(),
            answer: None,
            error: None,
            scroll: 0,
            max_scroll: 0,
            opened_at: Instant::now(),
        });
        self.active_btw_turn = Some(ActiveBtwTurn {
            question: q.to_string(),
            model_label,
            started_at: Instant::now(),
            rx,
            cancel_flag,
            child_slot,
        });
    }

    pub(crate) fn handle_slash_command(&mut self, cmd: &str, persist: bool) {
        let trimmed = cmd.trim();
        if trimmed.len() >= 4
            && trimmed.is_char_boundary(4)
            && trimmed[..4].eq_ignore_ascii_case("todo")
        {
            let tail = &trimmed[4..];
            if tail.is_empty()
                || tail.starts_with(char::is_whitespace)
                || tail.starts_with(':')
                || tail.starts_with('：')
            {
                let content = tail
                    .trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '：')
                    .trim();
                if content.is_empty() {
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(2600),
                        " ℹ 用法：/todo 待办内容（本地记录，不消耗额度） ".into(),
                    ));
                } else {
                    let _ = self.add_todo_item(content, persist);
                }
                return;
            }
        }

        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("").to_ascii_lowercase();
        let arg = parts.next().unwrap_or("").trim();

        match name.as_str() {
            "btw" => self.start_btw_side_question(arg),
            "context" => {
                let (ratio, prog_label) = self.context_window_progress();
                let session_tot = self.token_usage.current_session.total();
                let session_cn = if session_tot > 0 {
                    format_token_cn(session_tot)
                } else {
                    "暂无明细".to_string()
                };
                let msg_count = self
                    .messages
                    .iter()
                    .filter(|m| m.role != MessageRole::System)
                    .count();
                let advise = if ratio >= 0.70 {
                    "当前上下文已较满，建议运行 `/compact` 压缩历史以保持响应质量。"
                } else {
                    "当前上下文空间充足。"
                };
                self.messages.push(ChatMessage {
                    role: MessageRole::System,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: format!(
                        "**当前会话上下文窗口明细**：\n\
                         - 模型：`{}`\n\
                         - 窗口占用：`{prog_label}`\n\
                         - 当前对话消息数：`{msg_count}` 条 ｜ 本会话累计消耗：`{session_cn}`\n\
                         - 建议：{advise}",
                        self.model_name
                    ),
                });
                self.invalidate_chat_cache();
                self.auto_follow_chat = true;
            }
            "thinking" => match arg.to_ascii_lowercase().as_str() {
                "on" | "1" | "true" => {
                    self.show_thinking = true;
                    self.invalidate_chat_cache();
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(2200),
                        " ✓ 已展开思考过程 (/thinking on) ".into(),
                    ));
                }
                "off" | "0" | "false" => {
                    self.show_thinking = false;
                    self.invalidate_chat_cache();
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(2200),
                        " ✓ 已收起思考过程 (/thinking off) ".into(),
                    ));
                }
                _ => {
                    self.toggle_thinking();
                    self.invalidate_chat_cache();
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(2200),
                        if self.show_thinking {
                            " ✓ 已展开思考过程 (/thinking on) ".into()
                        } else {
                            " ✓ 已收起思考过程 (/thinking off) ".into()
                        },
                    ));
                }
            },
            "copy" => {
                if arg.eq_ignore_ascii_case("btw") {
                    let _ = self.copy_btw_answer(persist);
                } else if let Some(last_ai) = self
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::Assistant && !m.content.trim().is_empty())
                {
                    let plain = crate::markdown::markdown_to_plain_text(&last_ai.content);
                    let txt = if plain.trim().is_empty() {
                        last_ai.content.clone()
                    } else {
                        plain
                    };
                    self.copy_snippet(&txt, "已复制最新 AI 回复全文", persist);
                } else {
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(2400),
                        " ℹ 当前会话暂无可复制的 AI 回复 ".into(),
                    ));
                }
            }
            "diff" => {
                self.refresh_right_files();
                let summary = collect_workspace_git_diff_summary(&self.workspace_path);
                self.messages.push(ChatMessage {
                    role: MessageRole::System,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: summary,
                });
                self.invalidate_chat_cache();
                self.auto_follow_chat = true;
            }
            "open" => {
                if arg.is_empty() {
                    let _ = self.open_workspace_directory(&self.workspace_path.clone(), persist);
                } else {
                    let expanded = expand_home_tilde(arg);
                    let candidate = Path::new(&expanded);
                    let resolved = if candidate.is_absolute() {
                        candidate.to_path_buf()
                    } else {
                        Path::new(&self.workspace_path).join(candidate)
                    };
                    if resolved.exists() {
                        if persist && let Some(s) = resolved.to_str() {
                            launch_file_manager_detached(s);
                        }
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2400),
                            format!(" ✓ 已打开：{} ", resolved.display()),
                        ));
                    } else {
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2600),
                            format!(" ⚠ 路径不存在：{} ", resolved.display()),
                        ));
                    }
                }
            }
            "add-dir" => {
                if arg.is_empty() {
                    self.open_add_workspace_modal();
                } else {
                    let resolved = expand_home_tilde(arg);
                    if Path::new(&resolved).is_dir() {
                        let _ = self.create_session_in_workspace(&resolved, persist);
                        let short_name = self.display_workspace_short_name(&resolved);
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2600),
                            format!(" ✓ 已挂载工作区：{short_name} "),
                        ));
                    } else {
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2600),
                            format!(" ⚠ 目录不存在或无效：{arg} "),
                        ));
                    }
                }
            }
            "mcp" => self.open_mcp_placeholder(),
            "tasks" => {
                self.switch_left_bottom_tab(LeftBottomTab::Schedules);
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2200),
                    " ✓ 已切换到左下角「定时任务」标签页 ".into(),
                ));
            }
            "cli" => {
                let _ = self.open_active_session_in_cli(persist);
            }
            "settings" | "config" | "set" => self.open_settings_modal(),
            "update" | "agy-update" => {
                let _ = self.trigger_agy_update();
            }
            "theme" => self.open_settings_tab(SettingsTab::Theme),
            "font" => self.open_settings_tab(SettingsTab::Font),
            "tokens" | "token" => {
                self.switch_token_stats_tab(TokenStatsTab::AllTime);
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2200),
                    " ✓ 已切换到右上角「Token统计」总计页 ".into(),
                ));
            }
            "fx" | "rates" => {
                self.switch_left_bottom_tab(LeftBottomTab::FxRates);
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2200),
                    " ✓ 已切换到左下角「汇率」标签页 ".into(),
                ));
            }
            "help" | "h" => {
                self.messages.push(ChatMessage {
                    role: MessageRole::System,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: "可用 `/` 指令、同步技能与快捷键（键入 `/` 即可实时弹出候选与参数提醒）：\n\
                        - `/btw <问题>`：右侧下方拉出独立卡片提问（不打断当前生成、不写入主对话；`/copy btw` 可复制答案）\n\
                        - `/context` / `/diff` / `/thinking [on|off]` / `/copy [btw]`：查看上下文占比、Git 改动、开关思考与复制回答\n\
                        - `/todo <内容>` / `/tasks` / `/tokens` / `/fx`：添加待办、切换定时任务 / Token统计 / 汇率\n\
                        - `/usage`（`/quota`）/ `/cli` / `/mcp` / `/open [路径]` / `/add-dir [目录]`：查配额、开原生 CLI / MCP / 目录\n\
                        - `/compact` / `/plan <任务>` / `/goal <目标>` / `/boost <课题>` / `/codesearch` / `/fork` / `/rewind`：上下文与探索指令\n\
                        - `/swarm` / `/automation` / `/remote-control` / `/grill-me` / `/teamwork` / `/learn` / `/schedule` / `/browser`：同步工作流\n\
                        - `/credits` / `/changelog` / `/skills` / `/agents` / `/hooks` / `/permissions` / `/plugin` / `/projects` / `/voice`：CLI 状态查询\n\
                        - `/model [模型名]` / `/effort [挡位]` / `/mode [auto|plan]`：切换模型、推理挡位与 Auto/Plan（`Ctrl+O` / `Ctrl+P`）\n\
                        - `/settings`（`/config`）/ `/theme` / `/font` / `/update`：设置面板与更新 `agy` CLI\n\
                        - `/new [标题]` / `/rename`（`F2`）/ `/delete`（`Ctrl+D`）/ `/fold`（`F4`）/ `/refresh`（`F5`）/ `/clear` / `/quit`（`Esc`）\n\
                        - `@` 引用文件 · `Ctrl+X` 停止回复 · `Ctrl+F` 搜索会话 · `Ctrl+C` 复制纯文本"
                        .into(),
                });
                self.invalidate_chat_cache();
                self.auto_follow_chat = true;
            }
            "usage" | "quota" => {
                if self.live_backend {
                    self.quota = load_quota_info();
                }
                if persist {
                    let started = self.request_live_quota_refresh();
                    if started || is_quota_refresh_in_flight() {
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2600),
                            " ↻ 正在后台同步最新用量配额… ".into(),
                        ));
                    }
                }
                let gem_5h = self.quota.format_5h("Gemini", true);
                let gem_wk = self.quota.format_weekly("Gemini", true);
                let tp_5h = self.quota.format_5h("Claude", true);
                let tp_wk = self.quota.format_weekly("Claude", true);
                self.messages.push(ChatMessage {
                    role: MessageRole::System,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: format!(
                        "当前模型池剩余配额：\n\
                         - **Gemini**（Orchestrator / Gemini 4 / Flash）：5h 剩余 `{gem_5h}` ｜ 周剩余 `{gem_wk}`\n\
                         - **Claude / GPT**：5h 剩余 `{tp_5h}` ｜ 周剩余 `{tp_wk}`"
                    ),
                });
                self.invalidate_chat_cache();
                self.auto_follow_chat = true;
            }
            "mode" => match arg.to_ascii_lowercase().as_str() {
                "auto" => {
                    self.exec_mode = ExecutionMode::Auto;
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(2200),
                        " ✓ 执行模式：Auto ".into(),
                    ));
                }
                "plan" => {
                    self.exec_mode = ExecutionMode::Plan;
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(2200),
                        " ✓ 执行模式：Plan ".into(),
                    ));
                }
                _ => self.toggle_exec_mode(),
            },
            "effort" => {
                if arg.is_empty() {
                    self.open_model_picker();
                } else {
                    let catalog = build_model_catalog(&self.model_name, &self.default_model);
                    let in_orch = is_orchestrator_model(&self.model_name);
                    let target_model = if in_orch {
                        self.orchestrator_config.planner.as_str()
                    } else {
                        self.model_name.as_str()
                    };
                    let (active_fam, _) = split_model_and_tier(target_model);
                    let req = arg.trim().to_ascii_lowercase();
                    let matched = catalog
                        .iter()
                        .find(|spec| spec.family == active_fam)
                        .and_then(|spec| {
                            let tier_idx = spec.tiers.iter().position(|t| {
                                let tl = t.to_ascii_lowercase();
                                tl == req || (req == "max" && (tl == "xhigh" || tl == "high"))
                            })?;
                            Some(spec.compose_name(tier_idx))
                        });
                    if let Some(full_model) = matched {
                        if in_orch {
                            self.set_orchestrator_planner_model(full_model, persist);
                        } else {
                            self.apply_model(full_model.clone(), persist);
                            self.copy_toast = Some((
                                Instant::now() + Duration::from_millis(2400),
                                format!(" ✓ 推理挡位已切换：{full_model} "),
                            ));
                        }
                    } else {
                        let tiers_hint = catalog
                            .iter()
                            .find(|spec| spec.family == active_fam)
                            .filter(|spec| !spec.tiers.is_empty())
                            .map(|spec| spec.tiers.join(" | "))
                            .unwrap_or_else(|| "请在设置弹窗中选择".to_string());
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2800),
                            format!(" ℹ 当前模型可选挡位：{tiers_hint} "),
                        ));
                    }
                }
            }
            "fold" => self.toggle_active_workspace_collapse(),
            "new" => {
                let ws = self
                    .active_session()
                    .map(|s| s.workspace.clone())
                    .unwrap_or_else(|| self.workspace_path.clone());
                let created = self.create_session_in_workspace(&ws, persist);
                if !arg.is_empty() {
                    self.rename_session_by_id(&created.id, arg, persist);
                }
            }
            "anim" => {
                self.demo_anim = !self.demo_anim;
                if self.demo_anim {
                    let sid = self.active_session().map(|s| s.id.clone());
                    self.reset_live_turn_activity(sid);
                    self.anim_started_at = Instant::now();
                    self.auto_follow_chat = true;
                }
            }
            "refresh" => {
                self.refresh_sessions();
                self.persist_active_session_if(persist);
            }
            "model" => {
                if arg.is_empty() {
                    self.open_model_picker();
                } else {
                    self.apply_model(arg.to_string(), persist);
                }
            }
            "rename" => {
                if arg.is_empty() {
                    self.open_rename_modal();
                } else if let Some(id) = self.active_session().map(|s| s.id.clone()) {
                    self.rename_session_by_id(&id, arg, persist);
                }
            }
            "delete" => {
                self.open_delete_modal();
            }
            "clear" => {
                self.messages.clear();
                self.local_pending_reply = None;
                self.demo_anim = false;
                self.chat_selection = None;
                self.invalidate_chat_cache();
                self.last_rendered_chat_base = Arc::from([]);
                self.last_rendered_pending_lines.clear();
                self.chat_scroll = 0;
            }
            "quit" | "exit" | "q" => {
                self.should_quit = true;
            }
            other => {
                self.messages.push(ChatMessage {
                    role: MessageRole::System,
                    timestamp: now_local_datetime_str(),
                    thinking: None,
                    content: format!("未知命令：`/{other}`（输入 `/help` 查看可用命令）"),
                });
                self.invalidate_chat_cache();
                self.auto_follow_chat = true;
            }
        }
    }
}
