use crate::runtime::RuntimePort;
use crate::sessions::{
    AgyTurnOutcome, AgyTurnRequest, AgyUpdateOutcome, AskBridgeResponse, BtwRequest,
    CLEAR_MEMORY_DIVIDER_TEXT, ExecutionMode, LiveTurnActivity, TurnChildSlot, build_model_catalog,
    collect_workspace_git_diff_summary, format_token_cn, format_token_count, generate_session_uuid,
    group_sessions_by_workspace_with_pins, has_real_conversation_db, init_picker_selection,
    is_orchestrator_model, is_quota_refresh_in_flight, last_quota_refresh_error, load_quota_info,
    load_session_transcript_with_segments, load_sessions_from_default_db, mask_title_asterisks,
    migrate_custom_session_title_in_storage, model_display_to_agy_slug, now_local_datetime_str,
    remove_placeholder_session_in_storage, resolve_model_query, run_agy_turn_cancellable,
    run_agy_update, run_btw_side_question_cancellable, shutdown_all_persistent_agy_workers,
    split_model_and_tier, trigger_background_quota_refresh,
};
use crate::state::{
    ActiveAgyTurn, ActiveBtwTurn, App, BgEvent, BtwDrawerState, ChatMessage, ChatSelection,
    InputBuffer, LeftBottomTab, MessageRole, ModalState, RightSidebarTab, SLASH_COMMANDS,
    SettingsTab, SlashCommandSource, SlashCommandSpec, SlashPopupState, SlashSuggestionItem,
    TextPos, TokenStatsTab, copy_text_to_clipboard, expand_home_tilde, extract_line_columns,
    launch_file_manager_detached, scrollbar_ratio_offset, step_u,
};
use crate::theme::ThemePreset;
use ratatui::layout::Rect;
use ratatui::text::Line;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn chat_msg(role: MessageRole, timestamp: String, content: impl Into<String>) -> ChatMessage {
    ChatMessage {
        role,
        timestamp,
        thinking: None,
        content: content.into(),
    }
}

fn kill_child_slot(slot: &TurnChildSlot) {
    if let Some(ch_arc) = slot.lock().ok().and_then(|mut g| g.take())
        && let Ok(mut ch) = ch_arc.lock()
    {
        let _ = ch.kill();
        let _ = ch.wait();
    }
}

fn subarg_item(cmd: String, summary: impl Into<String>) -> SlashSuggestionItem {
    SlashSuggestionItem {
        display_cmd: cmd.clone(),
        alias_hint: String::new(),
        arg_hint: String::new(),
        summary: summary.into(),
        fill_text: cmd,
        source: SlashCommandSource::Local,
        requires_arg: false,
    }
}

fn new_btw_drawer(question: String, model_label: String, answer: Option<String>) -> BtwDrawerState {
    BtwDrawerState {
        question,
        model_label,
        answer,
        error: None,
        scroll: 0,
        max_scroll: 0,
        opened_at: Instant::now(),
    }
}

impl App {
    pub(crate) fn clear_initial_system_placeholder(&mut self, sid: &str) {
        if self.messages.len() == 1
            && self.messages[0].role == MessageRole::System
            && !has_real_conversation_db(sid)
        {
            self.messages.clear();
        }
    }

    fn push_bg_turn_pair(
        &mut self,
        sid: String,
        user_ts: String,
        prompt: String,
        role: MessageRole,
        reply: String,
    ) {
        let b = self.pending_session_notices.entry(sid).or_default();
        b.push(chat_msg(MessageRole::User, user_ts, prompt));
        b.push(chat_msg(role, now_local_datetime_str(), reply));
    }

    pub(crate) fn push_sys_msg(&mut self, content: impl Into<String>) {
        self.messages.push(chat_msg(
            MessageRole::System,
            now_local_datetime_str(),
            content,
        ));
        self.invalidate_chat_cache();
        self.auto_follow_chat = true;
    }

    pub(crate) fn active_turn_for_current_session(&self) -> Option<&ActiveAgyTurn> {
        self.active_agy_turns.get(&self.active_session()?.id)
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
        let (ts, now) = (now_local_datetime_str(), Instant::now());
        if self.active_session().is_some_and(|s| s.id == session_id) {
            self.clear_initial_system_placeholder(session_id);
            self.messages
                .push(chat_msg(MessageRole::User, ts.clone(), prompt));
            self.invalidate_chat_cache();
            self.anim_started_at = now;
        }
        self.active_agy_turns.insert(
            session_id.into(),
            ActiveAgyTurn {
                session_id: session_id.into(),
                backend_session_id: session_id.into(),
                is_segmented_turn: false,
                user_prompt: prompt.into(),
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
            .map_or(self.anim_started_at, |t| t.started_at)
    }
    pub fn is_waiting_response(&self) -> bool {
        self.active_turn_for_current_session().is_some()
            || self.transcript_pending
            || self.local_pending_reply.is_some()
            || self.demo_anim
    }
    pub fn anim_frame(&self) -> usize {
        (self.effective_anim_start().elapsed().as_millis() / 100) as usize
    }
    pub fn waiting_elapsed_secs(&self) -> u64 {
        self.effective_anim_start().elapsed().as_secs()
    }
    pub fn current_waiting_status(&self) -> String {
        if !self.live_turn_activity.local_progress.is_empty() {
            self.live_turn_activity.local_progress.clone()
        } else {
            "正在建立推演上下文并同步执行轨迹…".into()
        }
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
            .map(|(_, m)| m.as_str())
    }

    pub fn context_window_progress(&self) -> (f64, String) {
        let ratio =
            (self.context_tokens as f64 / self.context_limit_tokens.max(1) as f64).clamp(0.0, 1.0);
        let label = format!(
            "{:.1}% ({}/{})",
            ratio * 100.0,
            format_token_count(self.context_tokens),
            format_token_count(self.context_limit_tokens)
        );
        (ratio, label)
    }

    pub(crate) fn terminate_turn_handle(runtime: crate::runtime::AppRuntime, turn: &ActiveAgyTurn) {
        turn.cancel_flag.store(true, Ordering::Release);
        kill_child_slot(&turn.child_slot);
        runtime.evict_worker(&turn.backend_session_id);
        if turn.backend_session_id != turn.session_id {
            runtime.evict_worker(&turn.session_id);
        }
    }

    pub fn cancel_all_active_turns(&mut self) {
        for (_, turn) in self.active_agy_turns.drain() {
            Self::terminate_turn_handle(self.runtime, &turn);
        }
        for (_, mut q) in self.pending_agent_questions.drain() {
            while let Some(mut pq) = q.pop_front() {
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
        if self.runtime.is_live() {
            shutdown_all_persistent_agy_workers();
        }
        self.resident_pool_session_ids.clear();
        self.rebuild_sidebar_tree();
    }

    pub fn cancel_active_turn(&mut self, restore_prompt: bool) -> bool {
        let (mut stopped, mut prompt_restore) = (false, None);
        if let Some(cid) = self.active_session().map(|s| s.id.clone()) {
            self.cancel_pending_question_for_session(&cid);
            if let Some(turn) = self.active_agy_turns.remove(&cid) {
                Self::terminate_turn_handle(self.runtime, &turn);
                self.resident_pool_session_ids.remove(&cid);
                let _ = self.refresh_resident_pool_from_backend();
                prompt_restore = Some(turn.user_prompt);
                stopped = true;
            }
        }
        stopped |= self.local_pending_reply.take().is_some();
        if self.demo_anim || self.transcript_pending {
            self.demo_anim = false;
            self.transcript_pending = false;
            stopped = true;
        }
        if !stopped {
            return false;
        }
        self.rebuild_sidebar_tree();
        if prompt_restore.is_none() {
            prompt_restore = self
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::User)
                .map(|m| m.content.clone());
        }
        if restore_prompt
            && self.input.text.trim().is_empty()
            && let Some(p) = prompt_restore
        {
            self.input = InputBuffer::from_text(&p);
            self.note_user_input();
        }
        self.push_sys_msg("已停止当前回复生成；原提问已保留，可直接修改重发。");
        self.auto_follow_outline = true;
        self.set_toast(2400, " [停止] 已中止本次生成 ");
        true
    }

    pub(crate) fn reload_workspace_skills(&mut self) {
        #[cfg(not(test))]
        if self.runtime.is_live() {
            self.installed_skills =
                crate::sessions::discover_installed_skills(&self.workspace_path);
            self.categorized_skills =
                crate::sessions::discover_categorized_skills(&self.workspace_path);
        }
    }

    fn migrate_promoted_session_id(
        &mut self,
        old_id: &str,
        new_id: &str,
        custom_title: Option<&str>,
    ) -> Option<String> {
        let migrated = if self.runtime.is_live() {
            migrate_custom_session_title_in_storage(old_id, new_id, custom_title)
        } else {
            custom_title.map(ToString::to_string)
        };
        if self.pinned_ids.remove(old_id) {
            self.pinned_ids.insert(new_id.into());
            self.persist_pinned_store();
        }
        if self.archived_ids.remove(old_id) {
            self.archived_ids.insert(new_id.into());
            if let Some(f) = self.archived_session_folders.remove(old_id) {
                self.archived_session_folders.insert(new_id.into(), f);
            }
            self.persist_archive_store();
        }
        if self.global_privacy_unmasked_sessions.remove(old_id) {
            self.global_privacy_unmasked_sessions.insert(new_id.into());
        }
        if self.private_session_ids.remove(old_id) {
            self.private_session_ids.insert(new_id.into());
            self.runtime
                .save_private_mode(&self.private_session_ids, &self.private_workspaces);
        }
        if let Some(m) = self.session_models.remove(old_id) {
            self.session_models.insert(new_id.into(), m);
            self.runtime.save_session_models(&self.session_models);
        }
        if let Some(n) = self.pending_session_notices.remove(old_id) {
            self.pending_session_notices
                .entry(new_id.into())
                .or_default()
                .extend(n);
        }
        if let Some(mut old_q) = self.pending_agent_questions.remove(old_id) {
            old_q
                .iter_mut()
                .for_each(|pq| pq.session_id = new_id.into());
            let dest = self
                .pending_agent_questions
                .entry(new_id.into())
                .or_default();
            old_q.append(dest);
            *dest = old_q;
            if let ModalState::AgentQuestion { session_key } = &mut self.modal
                && session_key == old_id
            {
                *session_key = new_id.into();
            }
        }
        if self.session_segments.promote_logical_id(old_id, new_id) {
            self.runtime.save_session_segments(&self.session_segments);
        }
        if self.runtime.is_live() {
            remove_placeholder_session_in_storage(old_id);
        }
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == old_id) {
            s.id = new_id.into();
            if self.runtime.is_live()
                && let Some(mt) = &migrated
            {
                s.title = mt.clone();
            }
        }
        migrated
    }

    pub(crate) fn finish_live_agy_turn(
        &mut self,
        turn: ActiveAgyTurn,
        outcome_opt: Option<AgyTurnOutcome>,
    ) {
        let pool_changed = self.refresh_resident_pool_from_backend();
        let viewed_before = self.active_session().map(|s| s.id.clone());
        let viewing = viewed_before.as_deref() == Some(turn.session_id.as_str());
        let Some(outcome) = outcome_opt else {
            let msg = "后台 `agy` 通道意外中断，未收到返回结果。";
            if viewing {
                self.push_sys_msg(msg);
            } else {
                self.pending_session_notices
                    .entry(turn.session_id)
                    .or_default()
                    .push(chat_msg(MessageRole::System, now_local_datetime_str(), msg));
            }
            return self.rebuild_sidebar_tree();
        };
        if outcome.cancelled {
            return self.rebuild_sidebar_tree();
        }

        let (target_id, migrated_title) = if turn.is_segmented_turn {
            if let Some(real_backend) = outcome.real_conversation_id.clone()
                && self
                    .session_segments
                    .bind_active_backend(&turn.session_id, real_backend)
            {
                self.runtime.save_session_segments(&self.session_segments);
            }
            (turn.session_id.clone(), None)
        } else {
            let tid = outcome
                .real_conversation_id
                .unwrap_or_else(|| outcome.requested_session_id.clone());
            let mt = (tid != outcome.requested_session_id)
                .then(|| {
                    self.migrate_promoted_session_id(
                        &outcome.requested_session_id,
                        &tid,
                        outcome.custom_title.as_deref(),
                    )
                })
                .flatten();
            (tid, mt)
        };
        let keep_id = if viewing {
            Some(target_id.clone())
        } else {
            viewed_before
        };

        if self.runtime.is_live() {
            self.quota = load_quota_info();
            self.request_live_quota_refresh();
            let mut reloaded = group_sessions_by_workspace_with_pins(
                load_sessions_from_default_db(),
                &self.pinned_ids,
            );
            let preserved: Vec<_> = self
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
                self.selected_session = keep_id
                    .as_deref()
                    .and_then(|kid| self.sessions.iter().position(|s| s.id == kid))
                    .unwrap_or_else(|| self.selected_session.min(self.sessions.len() - 1));
                self.rebuild_sidebar_tree();
            } else if pool_changed {
                self.rebuild_sidebar_tree();
            }
            self.persist_active_session();
        } else {
            self.rebuild_sidebar_tree();
        }

        let raw_title = self
            .sessions
            .iter()
            .find(|s| s.id == target_id || s.id == outcome.requested_session_id)
            .map(|s| s.title.as_str())
            .filter(|t| !t.trim().is_empty() && *t != "新会话")
            .or(migrated_title.as_deref())
            .or(outcome.custom_title.as_deref())
            .unwrap_or("后台会话");
        let done_title = if self.is_session_id_private(&target_id) {
            mask_title_asterisks(raw_title)
        } else {
            raw_title.into()
        };

        if viewing {
            self.sync_active_session();
            let has_user = self
                .messages
                .iter()
                .rev()
                .take(3)
                .any(|m| m.role == MessageRole::User && m.content == turn.user_prompt);
            let append = outcome
                .error_message
                .map(|e| (MessageRole::System, e))
                .or_else(|| {
                    outcome
                        .response_text
                        .filter(|_| {
                            self.messages
                                .last()
                                .is_none_or(|m| m.role != MessageRole::Assistant)
                        })
                        .map(|r| (MessageRole::Assistant, r))
                });
            if let Some((role, content)) = append {
                if !has_user {
                    self.messages.push(chat_msg(
                        MessageRole::User,
                        turn.user_timestamp,
                        turn.user_prompt,
                    ));
                }
                self.messages
                    .push(chat_msg(role, now_local_datetime_str(), content));
                self.invalidate_chat_cache();
            }
            (
                self.transcript_pending,
                self.auto_follow_chat,
                self.auto_follow_outline,
            ) = (false, true, true);
            self.refresh_right_files();
            self.refresh_token_usage();
        } else if let Some(err) = outcome.error_message {
            self.push_bg_turn_pair(
                target_id,
                turn.user_timestamp,
                turn.user_prompt,
                MessageRole::System,
                err,
            );
            self.set_toast(3200, format!(" ⚠ 后台任务异常：{done_title} "));
        } else {
            if !self.runtime.is_live()
                && let Some(resp) = outcome.response_text
            {
                self.push_bg_turn_pair(
                    target_id,
                    turn.user_timestamp,
                    turn.user_prompt,
                    MessageRole::Assistant,
                    resp,
                );
            }
            self.set_toast(3200, format!(" ✓ 后台任务已完成：{done_title} "));
        }
    }

    pub(crate) fn resolve_model_for_session(&self, sid: &str, fallback: String) -> String {
        self.session_models
            .get(sid)
            .filter(|s| !s.trim().is_empty())
            .map(|s| crate::sessions::canonicalize_model_display(s))
            .unwrap_or(fallback)
    }

    pub fn sync_active_session(&mut self) {
        self.local_pending_reply = None;
        (
            self.chat_selection,
            self.composer_selection,
            self.selected_outline_idx,
            self.last_outline_click,
        ) = (None, None, None, None);
        (self.outline_scroll, self.files_scroll) = (0, 0);
        (self.outline_scrollbar_dragging, self.auto_follow_outline) = (false, true);
        let target_sid = self
            .sessions
            .get(self.selected_session)
            .map(|s| s.id.clone());
        if self.live_activity_session_id != target_sid {
            if self.active_btw_turn.is_some() || self.btw_drawer.is_some() {
                self.close_btw_drawer();
            }
            self.reset_live_turn_activity(target_sid);
        }
        let Some(session) = self.sessions.get(self.selected_session).cloned() else {
            self.messages.clear();
            self.invalidate_chat_cache();
            self.last_rendered_chat_base = Arc::from([]);
            self.last_rendered_pending_lines.clear();
            self.right_files.clear();
            (
                self.context_tokens,
                self.token_speed_tps,
                self.transcript_pending,
                self.last_transcript_stamp,
            ) = (0, None, false, None);
            self.workspace_path = "-".into();
            return self.refresh_token_usage();
        };

        let tr = load_session_transcript_with_segments(
            &session,
            &self.default_model,
            self.session_segments.sessions.get(&session.id),
        );
        self.messages = tr.messages;
        if let Some(turn) = self.active_agy_turns.get(&session.id)
            && self
                .messages
                .last()
                .is_none_or(|m| m.role != MessageRole::User || m.content != turn.user_prompt)
        {
            if self.messages.len() == 1 && self.messages[0].role == MessageRole::System {
                self.messages.clear();
            }
            self.messages.push(chat_msg(
                MessageRole::User,
                turn.user_timestamp.clone(),
                turn.user_prompt.clone(),
            ));
        }
        if let Some(notices) = self.pending_session_notices.remove(&session.id)
            && !notices.is_empty()
        {
            self.clear_initial_system_placeholder(&session.id);
            for msg in notices {
                if !self
                    .messages
                    .iter()
                    .rev()
                    .take(3)
                    .any(|m| m.role == msg.role && m.content == msg.content)
                {
                    self.messages.push(msg);
                }
            }
        }
        self.invalidate_chat_cache();
        self.model_name = self.resolve_model_for_session(&session.id, tr.model_name);
        (
            self.context_tokens,
            self.token_speed_tps,
            self.last_transcript_stamp,
        ) = (tr.context_tokens, tr.token_speed_tps, tr.stamp);
        self.transcript_pending =
            tr.is_turn_pending && self.active_turn_for_current_session().is_none();
        let ws_changed = self.workspace_path != session.workspace;
        self.workspace_path = session.workspace;
        if ws_changed {
            self.reload_workspace_skills();
        }
        (self.chat_scroll, self.auto_follow_chat) = (0, true);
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
        if !self.runtime.is_live() {
            return false;
        }
        self.last_quota_retry_poll = std::time::Instant::now();
        trigger_background_quota_refresh()
    }

    pub fn request_live_models_refresh(&self) {
        #[cfg(not(test))]
        if self.runtime.is_live() {
            let (m_tx, m_wake) = (self.bg_tx.clone(), Arc::clone(&self.bg_wakeup));
            std::thread::spawn(move || {
                if let Ok(models) = crate::sessions::fetch_and_cache_agy_models() {
                    let _ = m_tx.send(BgEvent::AgyModelsSynced(models));
                    m_wake.store(true, Ordering::Release);
                }
            });
        }
    }

    pub fn refresh_open_settings_catalog(&mut self) {
        if let ModalState::Settings {
            catalog,
            family_idx,
            tier_indices,
            ..
        } = &mut self.modal
        {
            let focus = catalog.get(*family_idx).map_or_else(
                || self.model_name.clone(),
                |s| s.compose_name(tier_indices.get(*family_idx).copied().unwrap_or(0)),
            );
            let next_cat = build_model_catalog(&self.model_name, &self.default_model);
            let (nf, nt) = init_picker_selection(&next_cat, &focus);
            (*catalog, *family_idx, *tier_indices) = (next_cat, nf, nt);
        }
    }

    pub fn apply_agy_update_outcome(&mut self, outcome: AgyUpdateOutcome) {
        self.agy_update_in_flight = false;
        if let Some(v) = outcome.new_version {
            self.agy_version = Some(v);
        }
        self.refresh_open_settings_catalog();
        self.reload_workspace_skills();
        self.push_sys_msg(outcome.detail_message);
        self.set_toast(3200, outcome.toast_text);
    }

    pub fn trigger_agy_update(&mut self) -> bool {
        if self.agy_update_in_flight {
            self.set_toast(2400, " ⏳ agy 正在后台检查更新中，请稍候… ");
            return false;
        }
        if !self.active_agy_turns.is_empty() {
            self.set_toast(
                2800,
                " ⚠ 当前有对话正在生成，请等待完成或按 Ctrl+X 停止后再更新 agy ",
            );
            return false;
        }
        if !self.runtime.is_live() {
            let ver = self
                .agy_version
                .as_deref()
                .map(|v| format!("\n当前检测版本：`v{v}`。"))
                .unwrap_or_default();
            self.push_sys_msg(format!(
                "已触发 `agy CLI` 更新检查（离线测试模式未连接远端更新源）。{ver}"
            ));
            self.set_toast(2400, " ✓ 已触发 agy 更新检查 ");
            return true;
        }
        shutdown_all_persistent_agy_workers();
        self.resident_pool_session_ids.clear();
        self.rebuild_sidebar_tree();
        self.agy_update_in_flight = true;
        self.set_toast(2800, " ↻ 正在后台执行 agy update 检查更新… ");
        let (tx, wake) = (self.bg_tx.clone(), Arc::clone(&self.bg_wakeup));
        std::thread::spawn(move || {
            let _ = tx.send(BgEvent::AgyUpdateFinished(run_agy_update()));
            wake.store(true, Ordering::Release);
        });
        true
    }

    pub fn toggle_thinking(&mut self) {
        self.show_thinking = !self.show_thinking;
    }

    pub fn scroll_chat(&mut self, delta: isize) {
        self.selected_outline_idx = None;
        self.chat_scroll = step_u(self.chat_scroll, delta, self.chat_max_scroll);
        if delta < 0 {
            self.auto_follow_chat = false;
        } else if self.chat_scroll >= self.chat_max_scroll {
            self.auto_follow_chat = true;
        }
    }

    pub fn rendered_chat_line_count(&self) -> usize {
        self.last_rendered_chat_base.len() + self.last_rendered_pending_lines.len()
    }
    pub fn rendered_chat_line(&self, idx: usize) -> Option<&Line<'static>> {
        let base = self.last_rendered_chat_base.len();
        if idx < base {
            self.last_rendered_chat_base.get(idx)
        } else {
            self.last_rendered_pending_lines.get(idx - base)
        }
    }
    #[cfg(test)]
    pub fn iter_rendered_chat_lines(&self) -> impl Iterator<Item = &Line<'static>> {
        self.last_rendered_chat_base
            .iter()
            .chain(self.last_rendered_pending_lines.iter())
    }

    pub fn begin_chat_selection(&mut self, chat_rect: Rect, x: u16, y: u16) {
        self.composer_selection = None;
        let pos = self.screen_to_chat_pos(chat_rect, x, y);
        self.chat_selection = Some(ChatSelection {
            anchor: pos,
            focus: pos,
            dragging: true,
        });
    }

    pub fn update_chat_selection(&mut self, chat_rect: Rect, x: u16, y: u16) {
        if !self.chat_selection.is_some_and(|s| s.dragging) {
            return;
        }
        if y < chat_rect.y {
            self.scroll_chat(-1);
        } else if y >= chat_rect.bottom() {
            self.scroll_chat(1);
        }
        let pos = self.screen_to_chat_pos(chat_rect, x, y);
        if let Some(sel) = &mut self.chat_selection {
            sel.focus = pos;
        }
    }

    pub fn copy_snippet(&mut self, text: &str, label: &str) {
        self.last_copied_text = Some(text.into());
        if self.runtime.is_live() {
            copy_text_to_clipboard(text);
        }
        self.set_toast(
            2400,
            format!(" ✓ {label}（{} 字符） ", text.chars().count()),
        );
    }

    pub fn copy_active_chat_selection(&mut self) -> Option<String> {
        let extracted = self
            .chat_selection
            .filter(|s| s.is_non_empty())
            .and_then(|_| self.extract_selected_chat_text())?;
        if extracted.is_empty() {
            return None;
        }
        self.copy_snippet(&extracted, "已复制");
        Some(extracted)
    }

    pub fn handle_ctrl_c_copy(&mut self) {
        if self.copy_active_chat_selection().is_some() {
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
                Some(self.composer_selected_text().map_or_else(
                    || (self.input.text.clone(), "已复制输入框内容"),
                    |s| (s, "已复制选中输入"),
                ))
            }
            _ => None,
        };
        if let Some((text, label)) = fallback {
            self.copy_snippet(&text, label);
        } else {
            self.set_toast(2200, " ℹ 拖选对话或点 [⧉ ] 可复制内容（退出请按 Esc） ");
        }
    }

    pub fn finish_chat_selection(&mut self) -> Option<String> {
        let mut sel = self.chat_selection?;
        sel.dragging = false;
        if !sel.is_non_empty() {
            self.chat_selection = None;
            return None;
        }
        self.chat_selection = Some(sel);
        let copied = self.copy_active_chat_selection();
        if copied.is_none() {
            self.chat_selection = None;
        }
        copied
    }

    pub(crate) fn screen_to_chat_pos(&self, chat_rect: Rect, x: u16, y: u16) -> TextPos {
        let rel_y =
            (y.clamp(chat_rect.y, chat_rect.bottom().saturating_sub(1)) - chat_rect.y) as usize;
        let line =
            (self.chat_scroll + rel_y).min(self.rendered_chat_line_count().saturating_sub(1));
        TextPos {
            line,
            col: x.saturating_sub(chat_rect.x).min(chat_rect.width),
        }
    }

    pub fn extract_selected_chat_text(&self) -> Option<String> {
        let sel = self.chat_selection.filter(|s| s.is_non_empty())?;
        let total = self.rendered_chat_line_count();
        if total == 0 {
            return None;
        }
        let (start, end) = sel.ordered();
        let (s_line, e_line) = (start.line.min(total - 1), end.line.min(total - 1));
        let out: Vec<String> = (s_line..=e_line)
            .filter_map(|i| {
                let line = self.rendered_chat_line(i)?;
                let c0 = if i == s_line { start.col } else { 0 };
                let c1 = if i == e_line { end.col } else { u16::MAX };
                Some(
                    extract_line_columns(line, c0, c1)
                        .trim_end_matches(' ')
                        .into(),
                )
            })
            .collect();
        Some(out.join("\n"))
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
            && let Some(sep @ (':' | '：')) = after[4..].chars().next()
        {
            return Some(("todo", Some(after[4 + sep.len_utf8()..].trim_start())));
        }
        match after.find(char::is_whitespace) {
            Some(i) => Some((&after[..i], Some(after[i..].trim_start()))),
            None => Some((after, None)),
        }
    }

    pub(crate) fn find_slash_command_spec(cmd_lower: &str) -> Option<&'static SlashCommandSpec> {
        SLASH_COMMANDS
            .iter()
            .find(|s| s.cmd == cmd_lower || s.aliases.contains(&cmd_lower))
    }

    #[rustfmt::skip]
    pub(crate) fn rank_slash_match(cmd: &str, aliases: &[&str], summary: &str, q: &str) -> Option<u8> {
        let has_al = |f: fn(&str, &str) -> bool| aliases.iter().any(|a| f(a.strip_prefix('/').unwrap_or(a), q));
        if q.is_empty() || cmd == q { Some(0) }
        else if has_al(|a, q| a == q) { Some(1) }
        else if cmd.starts_with(q) { Some(2) }
        else if has_al(|a, q| a.starts_with(q)) { Some(3) }
        else if cmd.contains(q) || has_al(|a, q| a.contains(q)) { Some(4) }
        else if summary.to_lowercase().contains(q) { Some(5) }
        else { None }
    }

    pub(crate) fn build_slash_subarg_state(
        &self,
        cmd_lower: &str,
        arg_part: &str,
    ) -> Option<SlashPopupState> {
        let arg_t = arg_part.trim();
        let arg_l = arg_t.to_ascii_lowercase();
        let items: Vec<SlashSuggestionItem> = match cmd_lower {
            "/mode" if !matches!(arg_l.as_str(), "auto" | "accept-edits" | "plan") => [
                ("auto", "Auto 自动执行模式（自动读写修改与运行命令）"),
                (
                    "accept-edits",
                    "AcceptEdits 自动同意文件修改（命令仍需确认）",
                ),
                ("plan", "Plan 只读规划模式（先分析出方案，不直接改文件）"),
            ]
            .into_iter()
            .filter(|(o, d)| {
                arg_l.is_empty() || o.starts_with(&arg_l) || d.to_lowercase().contains(&arg_l)
            })
            .map(|(o, d)| subarg_item(format!("/mode {o}"), d))
            .collect(),
            "/theme" => {
                if ThemePreset::ALL.iter().any(|p| {
                    p.id().eq_ignore_ascii_case(arg_t) || p.name().eq_ignore_ascii_case(arg_t)
                }) {
                    return None;
                }
                ThemePreset::ALL
                    .iter()
                    .filter(|p| {
                        arg_l.is_empty()
                            || p.id().to_ascii_lowercase().contains(&arg_l)
                            || p.name().to_lowercase().contains(&arg_l)
                    })
                    .map(|p| {
                        subarg_item(
                            format!("/theme {}", p.id()),
                            format!("切换到主题：{}", p.name()),
                        )
                    })
                    .collect()
            }
            "/effort" => {
                let cat = build_model_catalog(&self.model_name, &self.default_model);
                let tgt = if is_orchestrator_model(&self.model_name) {
                    &self.orchestrator_config.planner
                } else {
                    &self.model_name
                };
                let (fam, _) = split_model_and_tier(tgt);
                let tiers = cat
                    .iter()
                    .find(|s| {
                        crate::sessions::model_families_match(&s.family, fam) && !s.tiers.is_empty()
                    })
                    .map(|s| s.tiers.clone())
                    .unwrap_or_else(|| vec!["Low".into(), "Medium".into(), "High".into()]);
                if tiers.iter().any(|t| t.eq_ignore_ascii_case(arg_t)) {
                    return None;
                }
                tiers
                    .into_iter()
                    .filter(|t| arg_l.is_empty() || t.to_ascii_lowercase().starts_with(&arg_l))
                    .map(|t| {
                        subarg_item(
                            format!("/effort {}", t.to_ascii_lowercase()),
                            format!("将 {fam} 推理强度设为 {t}"),
                        )
                    })
                    .collect()
            }
            "/model" => {
                let cat = build_model_catalog(&self.model_name, &self.default_model);
                if cat.iter().any(|s| {
                    (s.family.eq_ignore_ascii_case(arg_t) && s.tiers.is_empty())
                        || (0..s.tiers.len()).any(|ti| {
                            let full = s.compose_name(ti);
                            full.eq_ignore_ascii_case(arg_t)
                                || model_display_to_agy_slug(&full)
                                    .is_some_and(|sl| sl.eq_ignore_ascii_case(arg_t))
                        })
                }) {
                    return None;
                }
                let mut out = Vec::new();
                let tokens: Vec<&str> = arg_l.split_whitespace().collect();
                for s in cat {
                    if tokens.is_empty() {
                        let full = s.compose_name(s.default_tier_idx);
                        let t_txt = if s.tiers.is_empty() {
                            "默认".into()
                        } else {
                            s.tiers.join("/")
                        };
                        out.push(subarg_item(
                            format!("/model {full}"),
                            format!("切换到 {}（可选挡位：{t_txt}）", s.family),
                        ));
                    } else {
                        for ti in 0..s.tiers.len().max(1) {
                            let full = s.compose_name(ti);
                            let fl = full.to_ascii_lowercase();
                            let slug = model_display_to_agy_slug(&full)
                                .unwrap_or_default()
                                .to_ascii_lowercase();
                            if tokens
                                .iter()
                                .all(|tok| fl.contains(tok) || slug.contains(tok))
                            {
                                let desc = if slug.is_empty() {
                                    format!("切换到 {full}")
                                } else {
                                    format!("切换到 {full}（{slug}）")
                                };
                                out.push(subarg_item(format!("/model {full}"), desc));
                            }
                        }
                    }
                }
                out
            }
            _ => return None,
        };
        (!items.is_empty()).then_some(SlashPopupState::CandidateList {
            items,
            is_subarg: true,
        })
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
            let cmd_l = format!("/{}", cmd_raw.to_ascii_lowercase());
            if let Some(sub) = self.build_slash_subarg_state(&cmd_l, arg_part) {
                return sub;
            }
            if let Some(spec) = Self::find_slash_command_spec(&cmd_l) {
                let cmd_usage = if spec.arg_hint.is_empty() {
                    spec.cmd.into()
                } else {
                    format!("{} {}", spec.cmd, spec.arg_hint)
                };
                return SlashPopupState::UsageHint {
                    cmd_usage,
                    badge: spec.source.badge(),
                    summary: spec.summary.into(),
                };
            }
            if let Some(sk) = self
                .installed_skills
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(cmd_raw))
            {
                return SlashPopupState::UsageHint {
                    cmd_usage: format!("/{} [任务说明]", sk.name),
                    badge: SlashCommandSource::Skill.badge(),
                    summary: sk.description.clone(),
                };
            }
            return SlashPopupState::Hidden;
        }

        let q = cmd_raw.to_ascii_lowercase();
        let mut ranked: Vec<((u8, u8, usize), SlashSuggestionItem)> = Vec::new();
        for (i, s) in SLASH_COMMANDS.iter().enumerate() {
            if let Some(r) = Self::rank_slash_match(
                s.cmd.strip_prefix('/').unwrap_or(s.cmd),
                s.aliases,
                s.summary,
                &q,
            ) {
                let alias_hint = if s.aliases.is_empty() {
                    String::new()
                } else {
                    format!(
                        "({})",
                        s.aliases
                            .iter()
                            .map(|a| a.strip_prefix('/').unwrap_or(a))
                            .collect::<Vec<_>>()
                            .join("/")
                    )
                };
                ranked.push((
                    (r, 0, i),
                    SlashSuggestionItem {
                        display_cmd: s.cmd.into(),
                        alias_hint,
                        arg_hint: s.arg_hint.into(),
                        summary: s.summary.into(),
                        fill_text: s.cmd.into(),
                        source: s.source,
                        requires_arg: s.requires_arg,
                    },
                ));
            }
        }
        let base = SLASH_COMMANDS.len();
        for (i, sk) in self.installed_skills.iter().enumerate() {
            if let Some(r) =
                Self::rank_slash_match(&sk.name.to_ascii_lowercase(), &[], &sk.description, &q)
            {
                let cmd = format!("/{}", sk.name);
                ranked.push((
                    (r, 1, base + i),
                    SlashSuggestionItem {
                        display_cmd: cmd.clone(),
                        alias_hint: String::new(),
                        arg_hint: "[任务说明]".into(),
                        summary: sk.description.clone(),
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
        ranked.sort_by_key(|(k, _)| *k);
        SlashPopupState::CandidateList {
            items: ranked.into_iter().map(|(_, v)| v).collect(),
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
        let cur = self.slash_selected.min(items.len() - 1) as isize;
        self.slash_selected = (cur + delta).rem_euclid(items.len() as isize) as usize;
        true
    }

    pub fn complete_slash_on_tab(&mut self) -> bool {
        let SlashPopupState::CandidateList { items, is_subarg } = self.slash_popup_state() else {
            return false;
        };
        let Some(item) = items.get(self.slash_selected.min(items.len().saturating_sub(1))) else {
            return false;
        };
        let next = if !is_subarg && !item.arg_hint.is_empty() {
            format!("{} ", item.fill_text)
        } else {
            item.fill_text.clone()
        };
        self.input = InputBuffer::from_text(&next);
        self.on_composer_text_edited();
        true
    }

    pub fn handle_slash_enter(&mut self) -> bool {
        let SlashPopupState::CandidateList { items, is_subarg } = self.slash_popup_state() else {
            return false;
        };
        let Some(item) = items
            .get(self.slash_selected.min(items.len().saturating_sub(1)))
            .cloned()
        else {
            return false;
        };
        if !is_subarg && item.requires_arg {
            self.input = InputBuffer::from_text(&format!("{} ", item.fill_text));
            self.on_composer_text_edited();
            self.set_toast(
                2600,
                format!(" ℹ 请继续输入 {} 后按 Enter 执行 ", item.arg_hint),
            );
            return true;
        }
        self.input = InputBuffer::from_text(&item.fill_text);
        self.on_composer_text_edited();
        self.submit_input();
        true
    }

    pub fn click_slash_suggestion(&mut self, idx: usize) {
        self.slash_selected = idx;
        if !self.handle_slash_enter() {
            self.dismiss_slash_popup();
        }
        self.note_user_input();
    }

    pub fn submit_input(&mut self) {
        self.composer_selection = None;
        self.on_composer_text_edited();
        let raw = self.input.take();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some((cmd_raw, arg_opt)) = Self::split_slash_command_parts(trimmed) {
            let cmd_l = format!("/{}", cmd_raw.to_ascii_lowercase());
            let arg_t = arg_opt.unwrap_or("").trim();
            // `/skills reload` refreshes C3Cli's local skills catalog immediately.
            if cmd_l == "/skills" && arg_t.eq_ignore_ascii_case("reload") {
                self.reload_workspace_skills();
                return self.set_toast(
                    2400,
                    format!(
                        " ✓ 已重新扫描并加载 {} 个工作区/全局技能 ",
                        self.installed_skills.len()
                    ),
                );
            }
            // `/model <model-slug-or-name> <prompt>` forwards a one-shot cross-model prompt to `agy`
            // without changing the active default model (matching native `agy` CLI behavior).
            let is_oneshot_model_prompt = cmd_l == "/model" && !arg_t.is_empty() && {
                let cat = build_model_catalog(&self.model_name, &self.default_model);
                resolve_model_query(arg_t, &cat).is_none()
                    && arg_t
                        .split_once(char::is_whitespace)
                        .is_some_and(|(head, tail)| {
                            !tail.trim().is_empty() && resolve_model_query(head, &cat).is_some()
                        })
            };
            if matches!(cmd_l.as_str(), "/statusline" | "/title") {
                return self.handle_slash_command(trimmed.strip_prefix('/').unwrap_or(trimmed));
            }
            if !is_oneshot_model_prompt && let Some(spec) = Self::find_slash_command_spec(&cmd_l) {
                match spec.source {
                    SlashCommandSource::Local => {
                        return self
                            .handle_slash_command(trimmed.strip_prefix('/').unwrap_or(trimmed));
                    }
                    SlashCommandSource::Agy if spec.requires_arg && arg_t.is_empty() => {
                        self.input = InputBuffer::from_text(&format!("{} ", spec.cmd));
                        self.on_composer_text_edited();
                        return self.set_toast(
                            2600,
                            format!(
                                " ℹ 用法：{} {}（请继续输入后按 Enter 发送） ",
                                spec.cmd, spec.arg_hint
                            ),
                        );
                    }
                    _ => {}
                }
            }
            // Any known `Agy` command, installed skill, or future/unlisted `/command` automatically
            // passes through to `agy` instead of being blocked as an unknown local command.
        }
        if self
            .active_session()
            .is_some_and(|s| self.active_agy_turns.contains_key(&s.id))
        {
            self.input = InputBuffer::from_text(&raw);
            return self.set_toast(
                2600,
                " ⏳ 当前会话正在生成回复中，可切换到其他会话并行提问… ",
            );
        }
        if self
            .active_session()
            .is_some_and(|s| self.is_session_locked(&s.id))
        {
            self.input = InputBuffer::from_text(&raw);
            self.set_toast(
                3600,
                " ⚠ 该会话正在另一 agy 终端运行占用，请切换或新建会话后按 Enter ",
            );
            if !self.messages.last().is_some_and(|m| {
                m.role == MessageRole::System
                    && m.content.contains("正在另一个终端的 `agy` 窗口中打开运行")
            }) {
                self.push_sys_msg("该会话当前正在另一个终端的 `agy` 窗口中打开运行（会话锁占用中）。\n为避免两个窗口同时写入造成历史覆盖与请求冲突，已为你保留输入框中的文字：你可以切换到左侧其他会话，或右键工作区选择「新增会话」后直接按 `Enter` 发送。");
            }
            return;
        }
        if let Some(sid) = self.active_session().map(|s| s.id.clone()) {
            self.clear_initial_system_placeholder(&sid);
        }
        let (user_ts, prompt_str) = (now_local_datetime_str(), trimmed.to_string());
        self.messages.push(chat_msg(
            MessageRole::User,
            user_ts.clone(),
            prompt_str.clone(),
        ));
        self.invalidate_chat_cache();
        self.auto_follow_chat = true;
        self.auto_follow_outline = true;

        if !self.runtime.is_live() {
            let sid = self.active_session().map(|s| s.id.clone());
            self.reset_live_turn_activity(sid);
            self.anim_started_at = Instant::now();
            self.local_pending_reply = Some((
                Instant::now() + Duration::from_millis(4500),
                format!("模拟回复：{prompt_str}"),
            ));
            return;
        }
        let session = self.active_session().cloned().unwrap_or_else(|| {
            let ws = self.workspace_path.clone();
            self.create_session_in_workspace(&ws)
        });
        let is_segmented_turn = self.session_segments.sessions.contains_key(&session.id);
        let backend_session_id = match self.session_segments.effective_backend_id(&session.id) {
            Some(bid) => bid.to_string(),
            None => generate_session_uuid(),
        };
        self.reset_live_turn_activity(Some(session.id.clone()));
        let custom_title = (!is_segmented_turn
            && !has_real_conversation_db(&session.id)
            && session.title != "新会话"
            && !session.title.starts_with("新会话 "))
        .then(|| session.title.clone());
        let (tx, rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let req = AgyTurnRequest {
            requested_session_id: backend_session_id.clone(),
            ui_session_id: Some(session.id.clone()),
            workspace_dir: session.workspace,
            model_display: self.model_name.clone(),
            exec_mode: self.exec_mode,
            prompt: prompt_str.clone(),
            custom_title,
            orchestrator_settings_json: is_orchestrator_model(&self.model_name)
                .then(|| self.orchestrator_config.to_settings_override_json()),
        };
        let (wc, wch) = (Arc::clone(&cancel_flag), Arc::clone(&child_slot));
        std::thread::spawn(move || {
            let _ = tx.send(run_agy_turn_cancellable(req, wc, wch));
        });
        let now = Instant::now();
        self.anim_started_at = now;
        self.resident_pool_session_ids.remove(&session.id);
        self.active_agy_turns.insert(
            session.id.clone(),
            ActiveAgyTurn {
                session_id: session.id,
                backend_session_id,
                is_segmented_turn,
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
            .map_or(0.0, |t| t.started_at.elapsed().as_secs_f64())
    }

    pub fn cancel_active_btw_turn(&mut self) {
        if let Some(turn) = self.active_btw_turn.take() {
            turn.cancel_flag.store(true, Ordering::Release);
            kill_child_slot(&turn.child_slot);
        }
        if let Some(d) = &mut self.btw_drawer
            && d.answer.is_none()
            && d.error.is_none()
        {
            d.error = Some("已取消本次 `/btw` 侧问。".into());
        }
    }

    pub fn close_btw_drawer(&mut self) {
        self.cancel_active_btw_turn();
        self.btw_drawer = None;
        self.btw_scrollbar_dragging = false;
        self.collapse_btw_expanded_modal();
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
        if let Some(d) = &mut self.btw_drawer {
            d.scroll = d.scroll.saturating_add_signed(delta).min(d.max_scroll);
        }
    }
    pub fn set_btw_scroll_from_scrollbar(&mut self, sb_rect: Rect, mouse_y: u16) {
        if let Some(d) = &mut self.btw_drawer {
            d.scroll = scrollbar_ratio_offset(sb_rect, mouse_y, d.max_scroll as usize) as u16;
        }
    }

    pub fn copy_btw_answer(&mut self) -> bool {
        let Some(ans) = self
            .btw_drawer
            .as_ref()
            .and_then(|d| d.answer.clone())
            .or_else(|| self.last_btw_qa.as_ref().map(|(_, _, a)| a.clone()))
        else {
            self.set_toast(2400, " ℹ 暂无可复制的 /btw 回答 ");
            return false;
        };
        let plain = crate::markdown::markdown_to_plain_text(&ans);
        self.copy_snippet(
            if plain.trim().is_empty() {
                &ans
            } else {
                &plain
            },
            "已复制 /btw 回答",
        );
        true
    }

    pub fn start_btw_side_question(&mut self, question: &str) {
        let q = question.trim();
        if q.is_empty() {
            if let Some(d) = &mut self.btw_drawer {
                d.opened_at = Instant::now();
            } else if let Some((lq, lm, la)) = &self.last_btw_qa {
                self.btw_drawer = Some(new_btw_drawer(lq.clone(), lm.clone(), Some(la.clone())));
            } else {
                self.set_toast(
                    2800,
                    " ℹ 用法：/btw 顺便问一句的内容（右侧下方拉出独立回答，不写入主对话） ",
                );
            }
            return;
        }
        self.cancel_active_btw_turn();
        self.chat_selection = None;
        self.btw_scrollbar_dragging = false;
        let model_label = self.model_name.clone();
        if !self.runtime.is_live() {
            let sim = format!(
                "**关于「{q}」的独立侧问回复**：\n\n\
                 - 当前会话共 {} 条消息（主任务状态保持不变，未写入主对话历史）。\n\
                 - 使用模型：`{model_label}`。",
                self.messages.len()
            );
            self.last_btw_qa = Some((q.into(), model_label.clone(), sim.clone()));
            self.btw_drawer = Some(new_btw_drawer(q.into(), model_label, Some(sim)));
            return;
        }

        let ws_dir = self
            .active_session()
            .map_or_else(|| self.workspace_path.clone(), |s| s.workspace.clone());
        let sess_title = self.active_session_title();
        let (mut blocks, mut chars) = (Vec::new(), 0usize);
        for msg in self
            .messages
            .iter()
            .rev()
            .filter(|m| m.role != MessageRole::System)
            .take(6)
        {
            let tag = if msg.role == MessageRole::User {
                "用户"
            } else {
                "助手"
            };
            let body: String = msg.content.trim().chars().take(900).collect();
            let blk = format!("[{tag}]: {body}");
            let blen = blk.chars().count();
            if chars + blen > 6000 && !blocks.is_empty() {
                break;
            }
            chars += blen;
            blocks.push(blk);
        }
        blocks.reverse();
        let ctx = if blocks.is_empty() {
            "（当前会话暂无历史消息）".into()
        } else {
            blocks.join("\n\n")
        };
        let status = if self
            .active_session()
            .is_some_and(|s| self.active_agy_turns.contains_key(&s.id))
        {
            "正在后台生成回复中（本侧问独立并行执行）"
        } else {
            "空闲"
        };
        let prompt = format!(
            "你正在回答用户针对主会话发起的「/btw」顺便侧问。\n\
             请遵守以下约束：\n\
             1. 仅作轻量只读解答：优先直接基于下方上下文作答；若确需核查工作区文件，仅使用只读工具，严禁修改/创建/删除文件或运行变更型命令，也不要读取 ~/.gemini 等其他会话内部文件。\n\
             2. 直接用简洁清晰的简体中文回答问题本身，避免寒暄和冗余铺垫。\n\n\
             【当前会话标题】{sess_title}\n【主会话状态】{status}\n【当前工作区】{ws_dir}\n\
             【近期对话上下文】\n{ctx}\n\n【用户的顺便提问 (/btw)】\n{q}"
        );
        let req = BtwRequest {
            workspace_dir: ws_dir,
            model_display: model_label.clone(),
            orchestrator_settings_json: is_orchestrator_model(&model_label)
                .then(|| self.orchestrator_config.to_settings_override_json()),
            prompt,
        };
        let (tx, rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let child_slot: TurnChildSlot = Arc::new(Mutex::new(None));
        let (wc, wch) = (Arc::clone(&cancel_flag), Arc::clone(&child_slot));
        std::thread::spawn(move || {
            let _ = tx.send(run_btw_side_question_cancellable(req, wc, wch));
        });
        self.btw_drawer = Some(new_btw_drawer(q.into(), model_label.clone(), None));
        self.active_btw_turn = Some(ActiveBtwTurn {
            question: q.into(),
            model_label,
            started_at: Instant::now(),
            rx,
            cancel_flag,
            child_slot,
        });
    }

    #[rustfmt::skip]
    pub(crate) fn handle_slash_command(&mut self, cmd: &str) {
        let trimmed = cmd.trim();
        if trimmed.len() >= 4 && trimmed.is_char_boundary(4) && trimmed[..4].eq_ignore_ascii_case("todo") {
            let tail = &trimmed[4..];
            if tail.is_empty() || tail.starts_with(|c: char| c.is_whitespace() || c == ':' || c == '：') {
                let content = tail.trim_start_matches(|c: char| c.is_whitespace() || c == ':' || c == '：').trim();
                if content.is_empty() { self.set_toast(2600, " ℹ 用法：/todo 待办内容（本地记录，不消耗额度） "); } else { let _ = self.add_todo_item(content); }
                return;
            }
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let name = parts.next().unwrap_or("").to_ascii_lowercase();
        let arg = parts.next().unwrap_or("").trim();

        match name.as_str() {
            "btw" => self.start_btw_side_question(arg),
            "context" => {
                let (ratio, prog) = self.context_window_progress();
                let tot = self.token_usage.current_session.total();
                let cn = if tot > 0 { format_token_cn(tot) } else { "暂无明细".into() };
                let cnt = self.messages.iter().filter(|m| m.role != MessageRole::System).count();
                let advise = if ratio >= 0.70 { "当前上下文已较满，建议运行 `/compact` 压缩历史以保持响应质量。" } else { "当前上下文空间充足。" };
                self.push_sys_msg(format!("**当前会话上下文窗口明细**：\n- 模型：`{}`\n- 窗口占用：`{prog}`\n- 当前对话消息数：`{cnt}` 条 ｜ 本会话累计消耗：`{cn}`\n- 建议：{advise}", self.model_name));
            }
            "thinking" => {
                self.show_thinking = match arg.to_ascii_lowercase().as_str() {
                    "on" | "1" | "true" => true, "off" | "0" | "false" => false, _ => !self.show_thinking,
                };
                self.invalidate_chat_cache();
                self.set_toast(2200, if self.show_thinking { " ✓ 已展开思考过程 (/thinking on) " } else { " ✓ 已收起思考过程 (/thinking off) " });
            }
            "copy" if arg.eq_ignore_ascii_case("btw") => { let _ = self.copy_btw_answer(); }
            "copy" => {
                let nth = arg.parse::<usize>().ok().filter(|&n| n >= 1).unwrap_or(1);
                if let Some(raw_ai) = self
                    .messages
                    .iter()
                    .rev()
                    .filter(|m| m.role == MessageRole::Assistant && !m.content.trim().is_empty())
                    .nth(nth - 1)
                    .map(|m| m.content.clone())
                {
                    let plain = crate::markdown::markdown_to_plain_text(&raw_ai);
                    let lbl = if nth == 1 {
                        "已复制最新 AI 回复全文".to_string()
                    } else {
                        format!("已复制倒数第 {nth} 条 AI 回复")
                    };
                    self.copy_snippet(if plain.trim().is_empty() { &raw_ai } else { &plain }, &lbl);
                } else {
                    self.set_toast(2400, " ℹ 当前会话暂无对应可复制的 AI 回复 ");
                }
            }
            "diff" => { self.refresh_right_files(); self.push_sys_msg(collect_workspace_git_diff_summary(&self.workspace_path)); }
            "artifact" => {
                self.right_sidebar_tab = RightSidebarTab::Files;
                self.refresh_right_files();
                self.set_toast(2200, " ✓ 已切换到右侧「改动与产物」面板 ");
            }
            "resume" | "switch" | "conversation" => {
                self.sidebar_search_active = true;
                if !arg.is_empty() {
                    self.sidebar_search_query = InputBuffer::from_text(arg);
                }
                self.rebuild_sidebar_tree();
                self.set_toast(2200, " 🔍 已打开会话搜索（输入关键词筛选，Enter 确认） ");
            }
            "keybindings" => self.open_settings_tab(SettingsTab::Help),
            "open" if arg.is_empty() => { let _ = self.open_workspace_directory(&self.workspace_path.clone()); }
            "open" => {
                let exp = expand_home_tilde(arg);
                let p = Path::new(&exp);
                let res = if p.is_absolute() { p.to_path_buf() } else { Path::new(&self.workspace_path).join(p) };
                if res.exists() {
                    if self.runtime.is_live() && let Some(s) = res.to_str() { launch_file_manager_detached(s); }
                    self.set_toast(2400, format!(" ✓ 已打开：{} ", res.display()));
                } else {
                    self.set_toast(2600, format!(" ⚠ 路径不存在：{} ", res.display()));
                }
            }
            "add-dir" if arg.is_empty() => self.open_add_workspace_modal(),
            "add-dir" => {
                let res = expand_home_tilde(arg);
                if Path::new(&res).is_dir() {
                    let _ = self.create_session_in_workspace(&res);
                    let short = self.display_workspace_short_name(&res);
                    self.set_toast(2600, format!(" ✓ 已挂载工作区：{short} "));
                } else {
                    self.set_toast(2600, format!(" ⚠ 目录不存在或无效：{arg} "));
                }
            }
            "mcp" => self.open_mcp_placeholder(),
            "tasks" => { self.switch_left_bottom_tab(LeftBottomTab::Schedules); self.set_toast(2200, " ✓ 已切换到左下角「定时任务」标签页 "); }
            "cli" => { let _ = self.open_active_session_in_cli(); }
            "settings" | "config" | "set" => self.open_settings_modal(),
            "privacy" => match arg.to_ascii_lowercase().as_str() {
                "" => self.toggle_global_privacy(),
                "on" | "1" | "true" | "开" => self.set_global_privacy(true),
                "off" | "0" | "false" | "关" => self.set_global_privacy(false),
                _ => self.set_toast(2600, " ℹ 用法：/privacy [on|off]（不带参数直接切换一键隐私） "),
            },
            "update" | "agy-update" => { let _ = self.trigger_agy_update(); }
            "theme" if arg.is_empty() => self.open_settings_tab(SettingsTab::Theme),
            "theme" => {
                let q = arg.to_ascii_lowercase();
                if let Some(p) = ThemePreset::ALL.iter().copied().find(|p| {
                    p.id().eq_ignore_ascii_case(arg)
                        || p.name().eq_ignore_ascii_case(arg)
                        || p.id().to_ascii_lowercase().contains(&q)
                        || p.name().to_lowercase().contains(&q)
                }) {
                    self.select_theme_index(p.index());
                    self.set_toast(2400, format!(" ✓ 主题已切换：{} ", p.name()));
                } else {
                    self.open_settings_tab(SettingsTab::Theme);
                    self.set_toast(2400, format!(" ℹ 未匹配主题「{arg}」，请在面板中选择 "));
                }
            }
            "font" => self.open_settings_tab(SettingsTab::Font),
            "tokens" | "token" => { self.switch_token_stats_tab(TokenStatsTab::AllTime); self.set_toast(2200, " ✓ 已切换到右上角「Token统计」总计页 "); }
            "fx" | "rates" => { self.switch_left_bottom_tab(LeftBottomTab::FxRates); self.set_toast(2200, " ✓ 已切换到左下角「汇率」标签页 "); }
            "help" | "h" => self.push_sys_msg(
                "可用 `/` 指令、同步技能与快捷键（键入 `/` 即可实时弹出候选与参数提醒；其余未列出的 `agy` 新指令也会自动透传执行）：\n\
                - `/btw <问题>`：右侧下方拉出独立卡片提问（不打断当前生成、不写入主对话；`/copy btw` 可复制答案）\n\
                - `/context` / `/diff` / `/artifact` / `/thinking [on|off]` / `/copy [n|btw]`：上下文、Git 改动、产物面板、思考与复制\n\
                - `/todo <内容>` / `/tasks` / `/tokens` / `/fx`：添加待办、切换定时任务 / Token统计 / 汇率\n\
                - `/usage`（`/quota`）/ `/cli` / `/mcp` / `/open [路径]` / `/add-dir [目录]`：查配额、开原生 CLI / MCP / 目录\n\
                - `/compact` / `/plan <任务>` / `/goal <目标>` / `/boost <课题>` / `/codesearch`（`/cs`）：压缩上下文与工作流\n\
                - `/swarm` / `/automation` / `/remote-control [start|status|stop]` / `/grill-me` / `/teamwork` / `/learn` / `/schedule` / `/browser`：同步工作流与远程控制\n\
                - `/credits` / `/changelog` / `/skills [reload]` / `/agents` / `/hooks` / `/permissions` / `/plugin` / `/logout`：配额积分、日志、插件与登出\n\
                - `/model [模型名] [一次性提问]` / `/effort [none|low|medium|high|xhigh|max]` / `/mode [auto|accept-edits|plan]`\n\
                - `/privacy [on|off]` / `/settings`（`/config`）/ `/theme [主题名]` / `/font` / `/keybindings` / `/update`：一键隐私、设置面板、快捷换肤与更新 `agy` CLI\n\
                - `/new [标题]` / `/resume [词]` / `/rename`（`F2`）/ `/delete`（`Ctrl+D`）/ `/fold`（`F4`）/ `/refresh`（`F5`）/ `/clear`（清除记忆保留历史）/ `/quit`（`Esc`）\n\
                - `@` 引用文件 · `Ctrl+X` 停止回复 · `Ctrl+F` 搜索会话 · `Ctrl+C` 复制纯文本",
            ),
            "usage" | "quota" => {
                if self.runtime.is_live() {
                    self.quota = load_quota_info();
                    if self.request_live_quota_refresh() || is_quota_refresh_in_flight() {
                        self.set_toast(2600, " ↻ 正在后台同步最新用量配额… ");
                    }
                }
                let mut msg = format!(
                    "当前模型池剩余配额：\n- **Gemini**（Orchestrator / Gemini / Flash）：5h 剩余 `{}` ｜ 周剩余 `{}`\n- **Claude / GPT**：5h 剩余 `{}` ｜ 周剩余 `{}`",
                    self.quota.format_5h("Gemini", true), self.quota.format_weekly("Gemini", true),
                    self.quota.format_5h("Claude", true), self.quota.format_weekly("Claude", true),
                );
                if self.runtime.is_live() && !self.quota.has_any_bucket() {
                    if let Some(err) = last_quota_refresh_error() {
                        msg.push_str(&format!(
                            "\n\n> 上次后台同步失败：{err}（已重新发起拉取，成功后将自动更新状态栏）"
                        ));
                    } else if is_quota_refresh_in_flight() {
                        msg.push_str("\n\n> 正在后台拉取最新配额，完成后将自动更新底部状态栏。");
                    }
                }
                self.push_sys_msg(msg);
            }
            "mode" => match arg.to_ascii_lowercase().as_str() {
                "auto" => { self.exec_mode = ExecutionMode::Auto; self.set_toast(2200, " ✓ 执行模式：Auto "); }
                "accept-edits" | "accept_edits" | "acceptedits" => { self.exec_mode = ExecutionMode::AcceptEdits; self.set_toast(2200, " ✓ 执行模式：AcceptEdits "); }
                "plan" => { self.exec_mode = ExecutionMode::Plan; self.set_toast(2200, " ✓ 执行模式：Plan "); }
                _ => self.toggle_exec_mode(),
            },
            "effort" if arg.is_empty() => self.open_model_picker(),
            "effort" => {
                let cat = build_model_catalog(&self.model_name, &self.default_model);
                let in_orch = is_orchestrator_model(&self.model_name);
                let (fam, _) = split_model_and_tier(if in_orch { &self.orchestrator_config.planner } else { &self.model_name });
                let req = arg.trim().to_ascii_lowercase();
                let spec_opt = cat.iter().find(|s| crate::sessions::model_families_match(&s.family, fam));
                let matched = spec_opt.and_then(|s| {
                    let exact = s.tiers.iter().position(|t| t.eq_ignore_ascii_case(&req));
                    let ti = exact.or_else(|| {
                        (req == "max").then(|| {
                            s.tiers.iter().position(|t| t.eq_ignore_ascii_case("xhigh"))
                                .or_else(|| s.tiers.iter().position(|t| t.eq_ignore_ascii_case("high")))
                        }).flatten()
                    })?;
                    Some(s.compose_name(ti))
                });
                if let Some(full) = matched {
                    if in_orch { self.set_orchestrator_planner_model(full); } else { self.apply_model(full.clone()); self.set_toast(2400, format!(" ✓ 推理挡位已切换：{full} ")); }
                } else {
                    let hint = spec_opt.filter(|s| !s.tiers.is_empty()).map_or_else(|| "请在设置弹窗中选择".into(), |s| s.tiers.join(" | "));
                    self.set_toast(2800, format!(" ℹ 当前模型可选挡位：{hint} "));
                }
            }
            "fold" => self.toggle_active_workspace_collapse(),
            "new" => {
                let ws = self.active_session().map_or_else(|| self.workspace_path.clone(), |s| s.workspace.clone());
                let created = self.create_session_in_workspace(&ws);
                if !arg.is_empty() { self.rename_session_by_id(&created.id, arg); }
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
            "refresh" => { self.refresh_sessions(); self.persist_active_session(); }
            "model" => if arg.is_empty() {
                self.open_model_picker();
            } else {
                let cat = build_model_catalog(&self.model_name, &self.default_model);
                let target = resolve_model_query(arg, &cat).unwrap_or_else(|| arg.to_string());
                self.apply_model(target.clone());
                self.set_toast(2400, format!(" ✓ 模型已切换：{target} "));
            },
            "rename" => if arg.is_empty() { self.open_rename_modal(); } else if let Some(id) = self.active_session().map(|s| s.id.clone()) { self.rename_session_by_id(&id, arg); }
            "delete" => self.open_delete_modal(),
            "clear" => self.clear_active_session_memory(),
            "logout" => {
                self.chat_selection = None;
                self.modal = ModalState::Confirm(crate::state::ConfirmKind::Logout);
            }
            "remote-control" => self.handle_remote_control_command(arg),
            "fork" | "branch" | "rewind" | "undo" | "projects" | "voice" | "record"
            | "credentials" | "creds" | "feedback" | "statusline" | "title" => {
                let canonical = format!("/{cmd}");
                let hint = match cmd {
                    "statusline" | "title" => format!(
                        "`{canonical}` 仅用于原版终端状态栏/窗口标题配置，在当前桌面 TUI 中无需设置。"
                    ),
                    _ => format!(
                        "`agy 1.6+` 的无头流式协议仅允许在原版交互终端中执行 `{canonical}`。\n请点击右上角 **`[ CLI ]`**（或输入 `/cli`）在原生终端打开当前会话后直接执行 `{canonical}`。"
                    ),
                };
                self.push_sys_msg(hint);
                self.set_toast(2800, format!(" ℹ {canonical} 需在原生 CLI 中执行（可点 [ CLI ]） "));
            }
            "quit" | "exit" | "q" => self.should_quit = true,
            other => self.push_sys_msg(format!("未知命令：`/{other}`（输入 `/help` 查看可用命令）")),
        }
    }

    pub fn clear_active_session_memory(&mut self) {
        let Some(sid) = self.active_session().map(|s| s.id.clone()) else {
            return;
        };
        if self.active_agy_turns.contains_key(&sid) {
            self.set_toast(
                2800,
                " ⚠ 当前会话正在生成中，请先按 Ctrl+X 停止后再清除记忆 ",
            );
            return;
        }
        if self.active_btw_turn.is_some() || self.btw_drawer.is_some() {
            self.close_btw_drawer();
        }
        let now_str = now_local_datetime_str();
        let (did_clear, old_backend) = self.session_segments.clear_session(&sid, now_str.clone());
        if let Some(old_bid) = old_backend {
            self.runtime.evict_worker(&old_bid);
        }
        self.evict_worker_and_sync(&sid);
        self.runtime.save_session_segments(&self.session_segments);
        self.context_tokens = 0;
        self.token_speed_tps = None;
        self.transcript_pending = false;
        self.local_pending_reply = None;
        self.demo_anim = false;
        self.chat_selection = None;
        if did_clear {
            self.messages.push(chat_msg(
                MessageRole::System,
                now_str,
                CLEAR_MEMORY_DIVIDER_TEXT,
            ));
            self.invalidate_chat_cache();
            self.auto_follow_chat = true;
            self.auto_follow_outline = true;
            self.rebuild_sidebar_tree();
            self.set_toast(
                3200,
                " ✓ 已清除会话记忆（历史已保留，后续对话不附带此前上下文） ",
            );
        } else {
            self.set_toast(2600, " ℹ 当前会话记忆已清空，直接发送消息将开启全新上下文 ");
        }
    }

    pub fn execute_logout(&mut self) {
        self.cancel_all_active_turns();
        self.close_btw_drawer();
        self.last_btw_qa = None;
        match self
            .runtime
            .run_agy_subcommand(&["logout"], Duration::from_secs(12))
        {
            Ok(out) => {
                self.logged_in_account = None;
                self.quota = crate::domain::QuotaInfo::default();
                self.runtime.clear_quota_cache();
                let detail = if out.trim().is_empty() {
                    "已退出当前 AntiGravity 登录账号，已停止在途任务并清理配额缓存。请在终端执行 `agy login` 重新登录。".to_string()
                } else {
                    format!("已退出当前登录账号：\n{out}")
                };
                self.push_sys_msg(detail);
                self.set_toast(3000, " ✓ 已退出当前登录账号 ");
            }
            Err(err) => {
                self.push_sys_msg(format!("执行 `agy logout` 失败：{err}"));
                self.set_toast(3000, " ⚠ 退出登录失败，请查看对话区详情 ");
            }
        }
    }

    fn handle_remote_control_command(&mut self, arg: &str) {
        let sub = match arg.trim().to_ascii_lowercase().as_str() {
            "" | "status" => "status",
            "on" | "start" => "start",
            "off" | "stop" => "stop",
            other => {
                self.set_toast(
                    2800,
                    format!(" ℹ 用法：/remote-control [start|status|stop]（收到：{other}） "),
                );
                return;
            }
        };
        match self
            .runtime
            .run_agy_subcommand(&["remote-control", sub], Duration::from_secs(12))
        {
            Ok(out) => {
                let body = if out.trim().is_empty() {
                    format!("已执行 `agy remote-control {sub}`。")
                } else {
                    format!("`agy remote-control {sub}`：\n{out}")
                };
                self.push_sys_msg(body);
                self.set_toast(2600, format!(" ✓ remote-control {sub} 已完成 "));
            }
            Err(err) => {
                self.push_sys_msg(format!("执行 `agy remote-control {sub}` 失败：{err}"));
                self.set_toast(3000, " ⚠ remote-control 执行失败，请查看详情 ");
            }
        }
    }
}
