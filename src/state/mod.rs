pub mod controller;
pub mod hit_registry;
pub mod input;
pub mod modals;
pub mod sidebar;
pub mod turns;
pub mod types;

#[allow(unused_imports)]
pub use controller::*;
#[allow(unused_imports)]
pub use hit_registry::*;
#[allow(unused_imports)]
pub use input::*;
#[allow(unused_imports)]
pub use types::*;

use crate::runtime::{AppRuntime, RuntimePort};
#[cfg(not(test))]
use crate::sessions::{
    ARCHIVE_STORE_FILE, COLLAPSED_WORKSPACES_STORE, FX_CACHE_STORE, LAST_SESSION_STORE,
    ORCHESTRATOR_STORE, OUTLINE_LABELS_STORE, PINNED_SESSIONS_STORE, PRIVATE_MODE_STORE,
    SESSION_MODELS_STORE, SESSION_SEGMENTS_STORE, UI_SETTINGS_STORE, WINDOW_SIZE_STORE,
    alive_persistent_agy_worker_ids, collect_token_usage_summary, load_default_model,
    load_sessions_from_default_db, load_today_todos, resolve_initial_session_index,
};
use crate::sessions::{
    AgyTurnOutcome, AgyUpdateOutcome, BtwOutcome, CategorizedSkillEntry, CpuTickSample,
    DiscoveredAgyModel, ExecutionMode, FxRatesSnapshot, HostIpcClient, IncomingAgentQuestion,
    InstalledSkillInfo, LiveTurnActivity, MemUsageSnapshot, NativeFileDialogOutcome,
    OrchestratorConfig, PrivacyPolicy, QuotaInfo, RightFileEntry, SessionItem,
    SessionSegmentsStore, TodoItem, TokenUsageSummary, TranscriptStamp, TurnChildSlot, UiSettings,
    WindowDimensions, check_session_transcript_stamp, check_statusline_stamp,
    compute_cpu_usage_pct, extract_live_turn_activity, fallback_sessions,
    group_sessions_by_workspace_with_pins, is_quota_refresh_in_flight,
    is_session_locked_by_other_process, load_quota_info, load_session_transcript_with_segments,
    load_statusline_snapshot, now_local_datetime_str, prune_expired_todos, read_proc_meminfo,
    read_proc_stat_cpu, store_discovered_models_cache, today_local_ymd_str,
};
#[cfg(test)]
use crate::theme::FONT_OPTIONS;
use crate::theme::{Theme, ThemePreset};
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::ListState;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCacheKey {
    pub session_id: String,
    pub chat_revision: u64,
    pub message_count: usize,
    pub last_msg_len: usize,
    pub last_thinking_len: usize,
    pub outline_override_count: usize,
    pub is_private: bool,
    pub show_thinking: bool,
    pub width: u16,
    pub theme_index: usize,
    pub truecolor: bool,
}

#[derive(Default)]
pub struct ChatRenderCache {
    pub key: Option<ChatCacheKey>,
    pub lines: Arc<[Line<'static>]>,
    pub wrapped_height: usize,
    pub outline: Vec<OutlineEntry>,
    pub copy_targets: Vec<CopyTarget>,
}

/// Unified background worker event bus delivered to the UI thread without blocking.
#[allow(dead_code)]
pub enum BgEvent {
    FxRatesLoaded(Result<FxRatesSnapshot, String>),
    AgyVersionDetected(Option<String>),
    AgyModelsSynced(Vec<DiscoveredAgyModel>),
    AgyUpdateFinished(AgyUpdateOutcome),
    RightFilesRefreshed {
        session_id: String,
        workspace: String,
        files: Vec<RightFileEntry>,
    },
    HostWindowState {
        maximized: bool,
    },
}

pub(crate) struct ActiveAgyTurn {
    pub(crate) session_id: String,
    pub(crate) backend_session_id: String,
    pub(crate) is_segmented_turn: bool,
    pub(crate) user_prompt: String,
    pub(crate) user_timestamp: String,
    pub(crate) started_at: Instant,
    pub(crate) rx: Receiver<AgyTurnOutcome>,
    pub(crate) cancel_flag: Arc<AtomicBool>,
    pub(crate) child_slot: TurnChildSlot,
}

pub(crate) struct ActiveBtwTurn {
    pub(crate) question: String,
    pub(crate) model_label: String,
    pub(crate) started_at: Instant,
    pub(crate) rx: Receiver<BtwOutcome>,
    pub(crate) cancel_flag: Arc<AtomicBool>,
    pub(crate) child_slot: TurnChildSlot,
}

#[rustfmt::skip]
pub struct App {
    pub should_quit: bool, pub ui_settings: UiSettings, pub last_settings_tab: SettingsTab, pub theme: Theme,
    pub modal: ModalState, pub hits: HitZones, pub default_model: String, pub model_name: String,
    pub session_models: HashMap<String, String>, pub session_segments: SessionSegmentsStore,
    pub orchestrator_config: OrchestratorConfig,
    pub exec_mode: ExecutionMode, pub workspace_path: String, pub quota: QuotaInfo,
    pub sessions: Vec<SessionItem>, pub pinned_ids: HashSet<String>, pub pinned_workspaces: HashSet<String>,
    pub expanded_pinned_workspaces: HashSet<String>, pub pinned_section_collapsed: bool,
    pub pinned_tree_rows: Vec<PinnedTreeRow>, pub pinned_scroll_offset: usize, pub archived_ids: HashSet<String>,
    pub archive_folders: Vec<String>, pub archived_session_folders: HashMap<String, String>,
    pub collapsed_archive_folders: HashSet<String>, pub private_session_ids: HashSet<String>,
    pub private_workspaces: HashSet<String>, pub global_privacy: bool,
    pub privacy_policy: PrivacyPolicy, pub global_privacy_unmasked_sessions: HashSet<String>,
    pub global_privacy_unmasked_workspaces: HashSet<String>, pub selected_session: usize,
    pub collapsed_workspaces: HashSet<String>, pub archive_collapsed: bool,
    pub sidebar_search_active: bool, pub sidebar_search_query: InputBuffer,
    pub sidebar_filter: SidebarSessionFilter, pub sidebar_tree_rows: Vec<SidebarTreeRow>,
    pub archived_tree_indices: Vec<usize>, pub archive_tree_rows: Vec<ArchiveTreeRow>,
    pub session_list_state: ListState, pub sidebar_scroll_offset: usize, pub archive_scroll_offset: usize,
    pub messages: Vec<ChatMessage>, pub chat_revision: u64, pub chat_cache: ChatRenderCache,
    pub last_rendered_chat_base: Arc<[Line<'static>]>, pub last_rendered_pending_lines: Vec<Line<'static>>,
    pub chat_selection: Option<ChatSelection>, pub copy_toast: Option<(Instant, String)>,
    pub last_copied_text: Option<String>, pub show_thinking: bool,
    pub chat_scroll: usize, pub chat_max_scroll: usize, pub auto_follow_chat: bool,
    pub right_files: Vec<RightFileEntry>, pub outline_scroll: u16, pub outline_scrollbar_dragging: bool,
    pub auto_follow_outline: bool, pub selected_outline_idx: Option<usize>,
    pub last_outline_click: Option<(usize, Instant)>,
    pub custom_outline_labels: HashMap<String, HashMap<usize, String>>,
    pub font_slider_dragging: bool, pub modal_scrollbar_dragging: bool,
    pub last_synced_modal_overlay: String, pub right_sidebar_tab: RightSidebarTab, pub files_scroll: u16,
    pub input: InputBuffer, pub composer_selection: Option<ComposerSelection>, pub overwrite_mode: bool,
    pub composer_scroll_y: usize, pub composer_wrap_width: usize,
    pub installed_skills: Vec<InstalledSkillInfo>, pub categorized_skills: Vec<CategorizedSkillEntry>,
    pub slash_selected: usize, pub slash_scroll: usize, pub slash_dismissed_for: Option<String>,
    pub left_bottom_tab: LeftBottomTab, pub todos: Vec<TodoItem>,
    pub todo_scroll: usize, pub todo_max_scroll: usize, pub todo_scrollbar_dragging: bool,
    pub last_todo_date: String, pub token_stats_tab: TokenStatsTab, pub heatmap_month: Option<(i64, u32)>,
    pub token_usage: TokenUsageSummary, pub token_usage_scroll: usize, pub token_usage_max_scroll: usize,
    pub token_stats_scrollbar_dragging: bool, pub fx_rates: FxRatesSnapshot, pub fx_inverted: bool,
    pub fx_scroll: u16, pub fx_max_scroll: u16, pub fx_refresh_in_flight: bool,
    pub(crate) fx_refresh_manual: bool, pub(crate) last_fx_refresh_check: Instant,
    pub(crate) right_files_in_flight: bool, pub(crate) bg_tx: Sender<BgEvent>, pub(crate) bg_rx: Receiver<BgEvent>,
    pub bg_wakeup: Arc<AtomicBool>, pub host_ipc: Option<HostIpcClient>,
    pub context_tokens: u64, pub context_limit_tokens: u64, pub token_speed_tps: Option<f64>,
    pub transcript_pending: bool, pub local_pending_reply: Option<(Instant, String)>,
    pub live_turn_activity: LiveTurnActivity, pub(crate) live_activity_session_id: Option<String>,
    pub(crate) live_activity_last_poll_at: Instant, pub runtime: AppRuntime,
    pub agy_version: Option<String>, pub agy_update_in_flight: bool,
    pub(crate) active_agy_turns: HashMap<String, ActiveAgyTurn>,
    pub resident_pool_session_ids: HashSet<String>, pub(crate) last_pool_reap_at: Instant,
    pub(crate) ask_question_rx: Option<Receiver<IncomingAgentQuestion>>,
    pub pending_agent_questions: HashMap<String, VecDeque<PendingAgentQuestion>>,
    pub(crate) active_btw_turn: Option<ActiveBtwTurn>, pub btw_drawer: Option<BtwDrawerState>,
    pub btw_scrollbar_dragging: bool, pub last_btw_qa: Option<(String, String, String)>,
    pub(crate) pending_session_notices: HashMap<String, Vec<ChatMessage>>,
    pub(crate) file_dialog_rx: Option<Receiver<NativeFileDialogOutcome>>,
    pub(crate) workspace_dir_dialog_rx: Option<Receiver<NativeFileDialogOutcome>>,
    pub demo_anim: bool, pub anim_started_at: Instant,
    pub window_dims: WindowDimensions, pub window_move_offset: (i32, i32),
    pub window_maximized: bool, pub window_action_seq: u64, pub last_window_action: Option<&'static str>,
    pub(crate) last_synced_window_state: String, pub(crate) last_kb_resize_at: Option<Instant>,
    pub(crate) boot_time: Instant, pub(crate) last_input_at: Instant,
    pub(crate) last_fs_poll: Instant, pub(crate) last_files_poll: Instant,
    pub(crate) last_quota_poll: Instant, pub(crate) last_quota_retry_poll: Instant,
    pub(crate) last_sys_poll: Instant,
    pub(crate) prev_cpu_sample: Option<CpuTickSample>, pub(crate) initial_cpu_delta_done: bool,
    pub sys_cpu_pct: Option<f64>, pub sys_mem: Option<MemUsageSnapshot>,
    pub logged_in_account: Option<String>, pub(crate) last_account_poll: Instant,
    pub(crate) last_transcript_stamp: Option<TranscriptStamp>,
    pub(crate) last_statusline_stamp: Option<TranscriptStamp>,
    pub(crate) last_statusline_tokens: Option<(String, u64, Instant)>,
    pub truecolor_override: Option<bool>,
    #[cfg(test)] pub simulated_locked_sessions: HashSet<String>,
    #[cfg(test)] pub config_dir_override: Option<PathBuf>,
    #[cfg(test)] pub builtin_skills_dir_override: Option<PathBuf>,
    #[cfg(test)] pub font_env_override: Option<(String, bool)>,
    #[cfg(test)] pub simulated_workspace_dir_dialog: Option<NativeFileDialogOutcome>,
}

#[inline]
pub(crate) fn step_u(cur: usize, delta: isize, max: usize) -> usize {
    if delta < 0 {
        cur.saturating_sub(delta.unsigned_abs())
    } else {
        cur.saturating_add(delta as usize).min(max)
    }
}

#[inline]
pub(crate) fn scrollbar_ratio_offset(sb_rect: Rect, mouse_y: u16, max_s: usize) -> usize {
    if max_s == 0 || sb_rect.height <= 1 {
        return 0;
    }
    let rel = mouse_y.saturating_sub(sb_rect.y).min(sb_rect.height - 1) as usize;
    let denom = (sb_rect.height - 1) as usize;
    (rel * max_s + denom / 2) / denom
}

#[inline]
fn poll_due(last: &mut Instant, iv: Duration) -> bool {
    if last.elapsed() >= iv {
        *last = Instant::now();
        true
    } else {
        false
    }
}

#[cfg(not(test))]
impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    #[rustfmt::skip]
    pub fn new_hermetic() -> Self {
        let now = Instant::now();
        let ui_settings = UiSettings::default();
        let theme = ui_settings.theme_preset.theme();
        let (bg_tx, bg_rx) = mpsc::channel();
        let mut app = Self {
            should_quit: false, ui_settings, last_settings_tab: SettingsTab::default(), theme,
            modal: ModalState::None, hits: HitZones::default(),
            model_name: "Gemini".into(), default_model: "Gemini".into(), session_models: HashMap::new(),
            session_segments: SessionSegmentsStore::default(),
            orchestrator_config: OrchestratorConfig::default(), exec_mode: ExecutionMode::Auto,
            workspace_path: "/mnt/mydata/Antigravity".into(), quota: QuotaInfo::default(),
            sessions: group_sessions_by_workspace_with_pins(fallback_sessions(), &HashSet::new()),
            pinned_ids: HashSet::new(), pinned_workspaces: HashSet::new(), expanded_pinned_workspaces: HashSet::new(),
            pinned_section_collapsed: false, pinned_tree_rows: Vec::new(), pinned_scroll_offset: 0,
            archived_ids: HashSet::new(), archive_folders: Vec::new(),
            archived_session_folders: HashMap::new(), collapsed_archive_folders: HashSet::new(),
            private_session_ids: HashSet::new(), private_workspaces: HashSet::new(),
            global_privacy: false, privacy_policy: PrivacyPolicy::default(),
            global_privacy_unmasked_sessions: HashSet::new(),
            global_privacy_unmasked_workspaces: HashSet::new(),
            selected_session: 0, collapsed_workspaces: HashSet::new(), archive_collapsed: true,
            sidebar_search_active: false, sidebar_search_query: InputBuffer::default(),
            sidebar_filter: SidebarSessionFilter::All, sidebar_tree_rows: Vec::new(),
            archived_tree_indices: Vec::new(), archive_tree_rows: Vec::new(),
            session_list_state: ListState::default(), sidebar_scroll_offset: 0, archive_scroll_offset: 0,
            messages: Vec::new(), chat_revision: 0, chat_cache: ChatRenderCache::default(),
            last_rendered_chat_base: Arc::from([]), last_rendered_pending_lines: Vec::new(),
            chat_selection: None, copy_toast: None, last_copied_text: None, show_thinking: false,
            chat_scroll: 0, chat_max_scroll: 0, auto_follow_chat: true, right_files: Vec::new(),
            outline_scroll: 0, outline_scrollbar_dragging: false, auto_follow_outline: true,
            selected_outline_idx: None, last_outline_click: None, custom_outline_labels: HashMap::new(),
            font_slider_dragging: false, modal_scrollbar_dragging: false,
            last_synced_modal_overlay: String::new(), right_sidebar_tab: RightSidebarTab::Outline,
            files_scroll: 0, input: InputBuffer::default(), composer_selection: None,
            overwrite_mode: false, composer_scroll_y: 0, composer_wrap_width: 72,
            installed_skills: Vec::new(), categorized_skills: Vec::new(),
            slash_selected: 0, slash_scroll: 0, slash_dismissed_for: None,
            left_bottom_tab: LeftBottomTab::Todo, todos: Vec::new(),
            todo_scroll: 0, todo_max_scroll: 0, todo_scrollbar_dragging: false,
            last_todo_date: today_local_ymd_str(), token_stats_tab: TokenStatsTab::Heatmap,
            heatmap_month: None, token_usage: TokenUsageSummary::default(),
            token_usage_scroll: 0, token_usage_max_scroll: 0, token_stats_scrollbar_dragging: false,
            fx_rates: FxRatesSnapshot::default_baseline(), fx_inverted: false, fx_scroll: 0, fx_max_scroll: 0,
            fx_refresh_in_flight: false, fx_refresh_manual: false,
            last_fx_refresh_check: now.checked_sub(Duration::from_secs(180)).unwrap_or(now),
            right_files_in_flight: false, bg_tx, bg_rx, bg_wakeup: Arc::new(AtomicBool::new(false)),
            host_ipc: None, context_tokens: 0, context_limit_tokens: 1_048_576, token_speed_tps: None,
            transcript_pending: false, local_pending_reply: None,
            live_turn_activity: LiveTurnActivity::default(), live_activity_session_id: None,
            live_activity_last_poll_at: now.checked_sub(Duration::from_secs(5)).unwrap_or(now),
            runtime: AppRuntime::hermetic(), agy_version: Some("1.5.13".into()), agy_update_in_flight: false,
            active_agy_turns: HashMap::new(), resident_pool_session_ids: HashSet::new(),
            last_pool_reap_at: now, ask_question_rx: None, pending_agent_questions: HashMap::new(),
            active_btw_turn: None, btw_drawer: None, btw_scrollbar_dragging: false, last_btw_qa: None,
            pending_session_notices: HashMap::new(), file_dialog_rx: None,
            workspace_dir_dialog_rx: None, demo_anim: false,
            anim_started_at: now, window_dims: WindowDimensions::default(), window_move_offset: (0, 0),
            window_maximized: false, window_action_seq: 0, last_window_action: None,
            last_synced_window_state: String::new(), last_kb_resize_at: None,
            boot_time: now, last_input_at: now - Duration::from_secs(2),
            last_fs_poll: now, last_files_poll: now, last_quota_poll: now,
            last_quota_retry_poll: now, last_sys_poll: now,
            prev_cpu_sample: None, initial_cpu_delta_done: false, sys_cpu_pct: None, sys_mem: None,
            logged_in_account: None, last_account_poll: now,
            last_transcript_stamp: None, last_statusline_stamp: None, last_statusline_tokens: None,
            truecolor_override: None,
            #[cfg(test)] simulated_locked_sessions: HashSet::new(),
            #[cfg(test)] config_dir_override: None,
            #[cfg(test)] builtin_skills_dir_override: None,
            #[cfg(test)] font_env_override: None,
            #[cfg(test)] simulated_workspace_dir_dialog: None,
        };
        app.rebuild_sidebar_tree();
        app.sync_active_session();
        app
    }

    #[cfg(not(test))]
    pub fn new() -> Self {
        let mut app = Self::new_hermetic();
        app.runtime = AppRuntime::live();
        app.agy_version = None;
        let now = app.boot_time;

        let default_model = load_default_model();
        let snap = load_statusline_snapshot();
        let pin_store = PINNED_SESSIONS_STORE.load();
        let pinned_ids: HashSet<String> = pin_store.sessions.into_iter().collect();
        let pinned_workspaces: HashSet<String> = pin_store.workspaces.into_iter().collect();
        let arch = ARCHIVE_STORE_FILE.load();
        let archived_ids: HashSet<String> = arch.archived_ids.into_iter().collect();
        let (priv_s, priv_w) = PRIVATE_MODE_STORE.load();
        let sessions =
            group_sessions_by_workspace_with_pins(load_sessions_from_default_db(), &pinned_ids);
        let last_id = LAST_SESSION_STORE.load();
        let mut sel = resolve_initial_session_index(
            &sessions,
            last_id.as_deref(),
            is_session_locked_by_other_process,
        );
        if !last_id
            .as_deref()
            .is_some_and(|id| sessions.iter().any(|s| s.id == id))
            && sessions
                .get(sel)
                .is_some_and(|s| archived_ids.contains(&s.id))
            && let Some(first) = sessions
                .iter()
                .position(|s| {
                    !archived_ids.contains(&s.id) && !is_session_locked_by_other_process(&s.id)
                })
                .or_else(|| sessions.iter().position(|s| !archived_ids.contains(&s.id)))
        {
            sel = first;
        }

        let prev_cpu = read_proc_stat_cpu();
        let ui_settings = UI_SETTINGS_STORE.load();
        let init_ws = sessions
            .get(sel)
            .map_or("/mnt/mydata/Antigravity", |s| s.workspace.as_str());
        app.theme = ui_settings.theme_preset.theme();
        app.ui_settings = ui_settings;
        app.model_name = default_model.clone();
        app.default_model = default_model;
        app.session_models = SESSION_MODELS_STORE.load();
        app.session_segments = SESSION_SEGMENTS_STORE.load();
        app.orchestrator_config = ORCHESTRATOR_STORE.load();
        app.quota = snap.quota;
        app.last_statusline_stamp = snap.stamp;
        app.last_statusline_tokens = snap
            .conversation_id
            .zip(snap.total_output_tokens)
            .map(|(c, t)| (c, t, now));
        app.token_usage =
            collect_token_usage_summary(&sessions, sessions.get(sel).map(|s| s.id.as_str()));
        app.installed_skills = crate::sessions::discover_installed_skills(init_ws);
        app.categorized_skills = crate::sessions::discover_categorized_skills(init_ws);
        app.sessions = sessions;
        app.selected_session = sel;
        app.pinned_ids = pinned_ids;
        app.pinned_workspaces = pinned_workspaces;
        app.archived_ids = archived_ids;
        app.archive_folders = arch.folders;
        app.archived_session_folders = arch.session_folders.into_iter().collect();
        app.private_session_ids = priv_s;
        app.private_workspaces = priv_w;
        app.collapsed_workspaces = COLLAPSED_WORKSPACES_STORE.load();
        app.custom_outline_labels = OUTLINE_LABELS_STORE.load();
        app.todos = load_today_todos(&app.last_todo_date);
        app.fx_rates = FX_CACHE_STORE
            .load()
            .unwrap_or_else(FxRatesSnapshot::default_baseline);
        app.resident_pool_session_ids = alive_persistent_agy_worker_ids();
        let _ = app.refresh_resident_pool_from_backend();
        app.window_dims = WINDOW_SIZE_STORE.load().unwrap_or_default();
        app.prev_cpu_sample = prev_cpu;
        app.sys_cpu_pct =
            prev_cpu.and_then(|s| compute_cpu_usage_pct(CpuTickSample { total: 0, idle: 0 }, s));
        app.sys_mem = read_proc_meminfo();
        app.logged_in_account = crate::sessions::detect_logged_in_account();

        let (tx_ipc, wake_ipc) = (app.bg_tx.clone(), Arc::clone(&app.bg_wakeup));
        app.host_ipc = HostIpcClient::connect_from_env(move |maximized| {
            let _ = tx_ipc.send(BgEvent::HostWindowState { maximized });
            wake_ipc.store(true, Ordering::Release);
        });
        crate::sessions::init_discovered_models_from_cache();
        let (v_tx, v_wake) = (app.bg_tx.clone(), Arc::clone(&app.bg_wakeup));
        std::thread::spawn(move || {
            let _ = v_tx.send(BgEvent::AgyVersionDetected(
                crate::sessions::detect_agy_version(),
            ));
            v_wake.store(true, Ordering::Release);
        });
        let (m_tx, m_wake) = (app.bg_tx.clone(), Arc::clone(&app.bg_wakeup));
        std::thread::spawn(move || {
            if let Ok(models) = crate::sessions::fetch_and_cache_agy_models() {
                let _ = m_tx.send(BgEvent::AgyModelsSynced(models));
                m_wake.store(true, Ordering::Release);
            }
        });
        app.rebuild_sidebar_tree();
        app.sync_active_session();
        app
    }

    pub fn supports_truecolor(&self) -> bool {
        self.truecolor_override
            .unwrap_or_else(crate::ui::aged_paper::supports_truecolor)
    }

    pub fn is_aged_paper_theme(&self) -> bool {
        matches!(self.ui_settings.theme_preset, ThemePreset::AgedParchment)
    }

    pub fn is_aged_paper_textured(&self) -> bool {
        self.is_aged_paper_theme() && self.supports_truecolor()
    }

    pub fn active_session(&self) -> Option<&SessionItem> {
        self.sessions.get(self.selected_session)
    }

    pub fn persist_active_session(&self) {
        if let Some(session) = self.active_session() {
            self.runtime.save_last_session(&session.id);
        }
    }

    pub fn refresh_system_metrics(&mut self) {
        if let Some(curr) = read_proc_stat_cpu() {
            if let Some(prev) = self.prev_cpu_sample
                && let Some(pct) = compute_cpu_usage_pct(prev, curr)
            {
                self.sys_cpu_pct = Some(pct);
            }
            self.prev_cpu_sample = Some(curr);
        }
        if let Some(mem) = read_proc_meminfo() {
            self.sys_mem = Some(mem);
        }
    }

    pub fn is_session_locked(&self, session_id: &str) -> bool {
        #[cfg(test)]
        if self.simulated_locked_sessions.contains(session_id) {
            return true;
        }
        is_session_locked_by_other_process(session_id)
    }

    pub fn active_session_title(&self) -> String {
        self.active_session()
            .map(|s| self.display_session_title(s))
            .unwrap_or_else(|| "无可用会话".to_string())
    }

    /// Smooth 530ms underline blink rhythm (always visible for 500ms right after any key edit).
    pub fn cursor_blink_visible(&self) -> bool {
        if self.last_input_at.elapsed() < Duration::from_millis(500) {
            return true;
        }
        (self.boot_time.elapsed().as_millis() / 530).is_multiple_of(2)
    }

    pub fn take_bg_wakeup(&self) -> bool {
        self.bg_wakeup.swap(false, Ordering::AcqRel)
    }

    pub fn sync_ui_settings_to_host(&self) {
        if let Some(ipc) = &self.host_ipc {
            let _ = ipc.send_ui_settings(&self.ui_settings);
        }
    }

    pub fn has_blinking_cursor(&self) -> bool {
        match &self.modal {
            ModalState::None | ModalState::Prompt(_) | ModalState::FilePicker { .. } => true,
            ModalState::AgentQuestion { session_key } => self
                .pending_agent_questions
                .get(session_key)
                .and_then(VecDeque::front)
                .is_some_and(|pq| pq.editing_custom),
            _ => false,
        }
    }

    pub fn on_tick(&mut self) -> bool {
        let mut changed = false;
        self.bg_wakeup.store(false, Ordering::Release);
        while let Ok(ev) = self.bg_rx.try_recv() {
            changed = true;
            match ev {
                BgEvent::FxRatesLoaded(res) => {
                    let manual = std::mem::replace(&mut self.fx_refresh_manual, false);
                    self.fx_refresh_in_flight = false;
                    match res {
                        Ok(snap) => {
                            self.fx_rates = snap;
                            if manual {
                                self.set_toast(2400, " ✓ 已同步最新 ¥100 实时汇率 ");
                            }
                        }
                        Err(_) if manual => {
                            self.set_toast(2600, " ⚠ 汇率接口暂不可达，已保留缓存汇率 ")
                        }
                        Err(_) => {}
                    }
                }
                BgEvent::AgyVersionDetected(v @ Some(_)) => self.agy_version = v,
                BgEvent::AgyModelsSynced(m) if !m.is_empty() => {
                    store_discovered_models_cache(&m);
                    self.refresh_open_settings_catalog();
                }
                BgEvent::AgyVersionDetected(_) | BgEvent::AgyModelsSynced(_) => {}
                BgEvent::AgyUpdateFinished(out) => self.apply_agy_update_outcome(out),
                BgEvent::RightFilesRefreshed {
                    session_id,
                    workspace,
                    files,
                } => {
                    self.right_files_in_flight = false;
                    if self
                        .active_session()
                        .is_some_and(|s| s.id == session_id && s.workspace == workspace)
                    {
                        self.right_files = files;
                        self.files_scroll = self
                            .files_scroll
                            .min(self.right_files.len().saturating_sub(1) as u16);
                    }
                }
                BgEvent::HostWindowState { maximized } => self.window_maximized = maximized,
            }
        }

        if self.host_ipc.is_none() {
            let prev = self.window_maximized;
            self.poll_host_window_state();
            changed |= self.window_maximized != prev;
        }
        let q_cnt = |m: &HashMap<String, VecDeque<PendingAgentQuestion>>| {
            m.values().map(VecDeque::len).sum::<usize>()
        };
        let prev_q = q_cnt(&self.pending_agent_questions);
        self.poll_incoming_agent_questions();
        changed |= q_cnt(&self.pending_agent_questions) != prev_q;

        if self
            .copy_toast
            .as_ref()
            .is_some_and(|(u, _)| Instant::now() >= *u)
        {
            self.copy_toast = None;
            changed = true;
        }
        if let Some(rx) = &self.file_dialog_rx {
            match rx.try_recv() {
                Ok(outcome) => {
                    self.file_dialog_rx = None;
                    changed = true;
                    match outcome {
                        NativeFileDialogOutcome::Selected(p) => {
                            let _ = self.attach_uploaded_files(&p);
                        }
                        NativeFileDialogOutcome::Cancelled => self.copy_toast = None,
                        NativeFileDialogOutcome::Unavailable => self.open_file_picker(),
                    }
                }
                Err(TryRecvError::Disconnected) => self.file_dialog_rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.workspace_dir_dialog_rx {
            match rx.try_recv() {
                Ok(outcome) => {
                    self.workspace_dir_dialog_rx = None;
                    changed = true;
                    self.apply_workspace_dir_dialog_outcome(outcome);
                }
                Err(TryRecvError::Disconnected) => self.workspace_dir_dialog_rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }

        let finished: Vec<_> = self
            .active_agy_turns
            .iter()
            .filter_map(|(sid, t)| match t.rx.try_recv() {
                Ok(o) => Some((sid.clone(), Some(o))),
                Err(TryRecvError::Disconnected) => Some((sid.clone(), None)),
                Err(TryRecvError::Empty) => None,
            })
            .collect();
        for (sid, out) in finished {
            if let Some(turn) = self.active_agy_turns.remove(&sid) {
                self.finish_live_agy_turn(turn, out);
                changed = true;
            }
        }

        let btw_res = self
            .active_btw_turn
            .as_ref()
            .and_then(|t| match t.rx.try_recv() {
                Ok(o) => Some(Some((t.question.clone(), t.model_label.clone(), o))),
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            });
        if let Some(opt) = btw_res {
            changed = true;
            let (qf, mf) = self
                .active_btw_turn
                .take()
                .map_or_default(|t| (t.question, t.model_label));
            let (qm, mm, out) = opt.unwrap_or((
                qf,
                mf,
                BtwOutcome {
                    response_text: None,
                    error_message: Some("`/btw` 后台线程意外中断，请重试。".into()),
                },
            ));
            if let Some(resp) = &out.response_text {
                self.last_btw_qa = Some((qm, mm, resp.clone()));
            }
            if let Some(d) = &mut self.btw_drawer {
                if let Some(resp) = out.response_text {
                    (d.answer, d.error, d.scroll) = (Some(resp), None, 0);
                } else {
                    d.error = out
                        .error_message
                        .or_else(|| Some("`/btw` 未返回有效内容。".into()));
                }
            } else if out.response_text.is_some() {
                self.set_toast(2400, " ✓ /btw 侧问已就绪（输入 /btw 可查看） ");
            }
        }

        if self
            .local_pending_reply
            .as_ref()
            .is_some_and(|(d, _)| Instant::now() >= *d)
        {
            changed = true;
            let (_, content) = self.local_pending_reply.take().unwrap();
            self.messages.push(ChatMessage {
                role: MessageRole::Assistant,
                timestamp: now_local_datetime_str(),
                thinking: None,
                content,
            });
            self.invalidate_chat_cache();
            (self.auto_follow_chat, self.auto_follow_outline) = (true, true);
        }

        if poll_due(&mut self.last_fs_poll, Duration::from_millis(600))
            && self.local_pending_reply.is_none()
            && self.active_turn_for_current_session().is_none()
            && let Some(session) = self.active_session().cloned()
            && self
                .session_segments
                .effective_backend_id(&session.id)
                .and_then(check_session_transcript_stamp)
                != self.last_transcript_stamp
        {
            changed = true;
            let was_pending = self.transcript_pending;
            let tr = load_session_transcript_with_segments(
                &session,
                &self.default_model,
                self.session_segments.sessions.get(&session.id),
            );
            self.messages = tr.messages;
            self.invalidate_chat_cache();
            self.model_name = self.resolve_model_for_session(&session.id, tr.model_name);
            self.context_tokens = tr.context_tokens;
            if tr.token_speed_tps.is_some() {
                self.token_speed_tps = tr.token_speed_tps;
            }
            (
                self.transcript_pending,
                self.last_transcript_stamp,
                self.quota,
            ) = (tr.is_turn_pending, tr.stamp, load_quota_info());
            if was_pending != self.transcript_pending {
                if self.transcript_pending {
                    self.anim_started_at = Instant::now();
                }
                (self.auto_follow_chat, self.auto_follow_outline) = (true, true);
            }
            self.refresh_right_files();
            self.refresh_token_usage();
        }

        if poll_due(&mut self.last_files_poll, Duration::from_secs(5)) {
            self.refresh_right_files();
        }
        if poll_due(&mut self.last_quota_poll, Duration::from_millis(1000))
            && check_statusline_stamp() != self.last_statusline_stamp
        {
            changed = true;
            let snap = load_statusline_snapshot();
            (self.last_statusline_stamp, self.quota) = (snap.stamp, snap.quota);
            if let (Some(cid), Some(cur)) = (snap.conversation_id, snap.total_output_tokens) {
                if self.active_session().is_some_and(|s| s.id == cid)
                    && let Some((pc, po, pat)) = &self.last_statusline_tokens
                    && pc == &cid
                    && cur > *po
                    && let dt = pat.elapsed().as_secs_f64()
                    && (0.2..=120.0).contains(&dt)
                {
                    self.token_speed_tps = Some((cur - *po) as f64 / dt);
                }
                self.last_statusline_tokens = Some((cid, cur, Instant::now()));
            }
        }
        if self.runtime.is_live() && !is_quota_refresh_in_flight() {
            let refresh_iv = if self.quota.has_any_bucket() {
                Duration::from_secs(300)
            } else {
                Duration::from_secs(20)
            };
            if poll_due(&mut self.last_quota_retry_poll, refresh_iv) {
                self.request_live_quota_refresh();
            }
        }

        let sys_iv = Duration::from_millis(if self.initial_cpu_delta_done {
            1500
        } else {
            250
        });
        if poll_due(&mut self.last_sys_poll, sys_iv) {
            self.initial_cpu_delta_done = true;
            let (pc, pm) = (self.sys_cpu_pct, self.sys_mem);
            self.refresh_system_metrics();
            changed |= self.sys_cpu_pct != pc || self.sys_mem != pm;
        }
        if self.runtime.is_live()
            && poll_due(&mut self.last_account_poll, Duration::from_secs(10))
            && let Some(a) = crate::sessions::detect_logged_in_account()
            && self.logged_in_account.as_deref() != Some(a.as_str())
        {
            self.logged_in_account = Some(a);
            changed = true;
        }
        if self.runtime.is_live() && poll_due(&mut self.last_pool_reap_at, Duration::from_secs(30))
        {
            let (reaped, prev) = (
                self.runtime.reap_idle_workers(),
                self.resident_pool_session_ids.clone(),
            );
            self.sync_resident_pool_and_rebuild();
            changed |= !reaped.is_empty() || self.resident_pool_session_ids != prev;
        }

        let today = today_local_ymd_str();
        if today != self.last_todo_date {
            self.last_todo_date = today.clone();
            changed = true;
            if prune_expired_todos(&mut self.todos, &today) {
                self.todo_scroll = 0;
                self.runtime.save_todos(&self.todos);
            }
        }
        if self
            .last_kb_resize_at
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(320))
        {
            self.last_kb_resize_at = None;
            if let Ok((c, r)) = ratatui::crossterm::terminal::size()
                && c > 0
                && r > 0
            {
                self.window_dims = WindowDimensions::clamped(c, r);
                self.runtime.save_window_dims(self.window_dims);
            }
        }
        if self.runtime.is_live()
            && !self.fx_refresh_in_flight
            && self.fx_rates.is_stale(3600)
            && poll_due(&mut self.last_fx_refresh_check, Duration::from_secs(120))
        {
            self.request_live_fx_refresh(false);
        }
        if self.is_waiting_response()
            && poll_due(
                &mut self.live_activity_last_poll_at,
                Duration::from_millis(450),
            )
        {
            let active_sid = self.active_session().map(|s| s.id.clone());
            if self.live_activity_session_id != active_sid {
                self.reset_live_turn_activity(active_sid.clone());
            }
            if self.runtime.is_live() {
                let prompt = self
                    .active_turn_for_current_session()
                    .map(|t| t.user_prompt.as_str())
                    .or_else(|| {
                        self.messages
                            .iter()
                            .rev()
                            .find(|m| m.role == MessageRole::User)
                            .map(|m| m.content.as_str())
                    })
                    .unwrap_or("当前对话任务");
                let activity_backend_id = self
                    .active_turn_for_current_session()
                    .map(|t| t.backend_session_id.as_str())
                    .or_else(|| {
                        active_sid
                            .as_deref()
                            .and_then(|s| self.session_segments.effective_backend_id(s))
                    })
                    .unwrap_or("");
                self.live_turn_activity = extract_live_turn_activity(
                    activity_backend_id,
                    prompt,
                    self.exec_mode,
                    self.waiting_elapsed_secs(),
                );
                changed = true;
            }
        }
        changed
    }

    pub fn move_window_by(&mut self, dx_px: i32, dy_px: i32) {
        self.window_move_offset.0 = self.window_move_offset.0.saturating_add(dx_px);
        self.window_move_offset.1 = self.window_move_offset.1.saturating_add(dy_px);
        let dir = match (dx_px.signum(), dy_px.signum()) {
            (-1, _) => "←",
            (1, _) => "→",
            (_, -1) => "↑",
            (_, 1) => "↓",
            _ => "·",
        };
        self.set_toast(900, format!(" 移动窗口: {dir} "));
        self.runtime.enqueue_window_move(dx_px, dy_px);
    }

    pub fn adjust_window_dimensions(&mut self, delta_cols: i16, delta_lines: i16) {
        if self.runtime.is_live()
            && self
                .last_kb_resize_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(260))
            && let Ok((c, r)) = ratatui::crossterm::terminal::size()
            && c > 0
            && r > 0
        {
            self.window_dims = WindowDimensions::clamped(c, r);
        }
        let nc = self.window_dims.columns.saturating_add_signed(delta_cols);
        let nl = self.window_dims.lines.saturating_add_signed(delta_lines);
        self.window_dims = WindowDimensions::clamped(nc, nl);
        self.last_kb_resize_at = Some(Instant::now());
        self.set_toast(
            1600,
            format!(
                " 窗口尺寸: {}×{} ",
                self.window_dims.columns, self.window_dims.lines
            ),
        );
        self.runtime.save_window_dims(self.window_dims);
        self.runtime.enqueue_window_resize(self.window_dims);
    }

    fn send_window_action(&mut self, action: &'static str) {
        self.last_window_action = Some(action);
        self.window_action_seq = self.window_action_seq.saturating_add(1);
        if self.runtime.is_live() {
            if self
                .host_ipc
                .as_ref()
                .is_some_and(|ipc| ipc.send_window_action(self.window_action_seq, action))
            {
                return;
            }
            emit_host_window_action(action, self.window_action_seq, self.window_maximized);
        }
    }
    pub fn trigger_window_minimize(&mut self) {
        self.send_window_action("minimize");
    }
    pub fn trigger_window_toggle_maximize(&mut self) {
        self.window_maximized = !self.window_maximized;
        self.send_window_action("toggle_maximize");
    }

    pub fn poll_host_window_state(&mut self) {
        if cfg!(test) || !self.runtime.is_live() {
            return;
        }
        let Some(path) =
            std::env::var_os("RATATUI_ANTICLI_WINDOW_STATE_FILE").filter(|v| !v.is_empty())
        else {
            return;
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        if raw == self.last_synced_window_state {
            return;
        }
        self.last_synced_window_state = raw.clone();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw)
            && let Some(m) = v.get("maximized").and_then(|v| v.as_bool())
        {
            self.window_maximized = m;
        }
    }

    pub fn on_terminal_resized(&mut self, cols: u16, lines: u16) {
        if self
            .last_kb_resize_at
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(260))
        {
            self.window_dims = WindowDimensions::clamped(cols, lines);
            if !self.window_maximized {
                self.runtime.save_window_dims(self.window_dims);
            }
        }
    }
}

pub(crate) fn extract_line_columns(line: &Line<'_>, start_col: u16, end_col: u16) -> String {
    if start_col >= end_col {
        return String::new();
    }
    let (mut out, mut col) = (String::new(), 0u16);
    for span in &line.spans {
        for ch in span.content.chars() {
            let cw = ch.width().unwrap_or(0) as u16;
            if col.saturating_add(cw.max(1)) > start_col && col < end_col {
                out.push(ch);
            }
            col = col.saturating_add(cw);
        }
    }
    out
}

pub fn copy_text_to_clipboard(text: &str) {
    if text.is_empty() {
        return;
    }
    let b64 = base64_encode(text.as_bytes());
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{b64}\x07\x1b]52;p;{b64}\x07").and_then(|()| out.flush());
    if try_pipe_clipboard("wl-copy", &[], text) {
        return;
    }
    for bin in ["qdbus6", "qdbus"] {
        if Command::new(bin)
            .args([
                "org.kde.klipper",
                "/klipper",
                "org.kde.klipper.klipper.setClipboardContents",
                text,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return;
        }
    }
    if !try_pipe_clipboard("xclip", &["-selection", "clipboard"], text) {
        let _ = try_pipe_clipboard("xsel", &["--clipboard", "--input"], text);
    }
}

pub(crate) fn try_read_clipboard(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).into_owned();
    (!s.is_empty()).then_some(s)
}

pub fn read_text_from_clipboard() -> Option<String> {
    if let Some(s) = try_read_clipboard("wl-paste", &["--no-newline"]) {
        return Some(s);
    }
    for bin in ["qdbus6", "qdbus"] {
        if let Some(s) = try_read_clipboard(
            bin,
            &[
                "org.kde.klipper",
                "/klipper",
                "org.kde.klipper.klipper.getClipboardContents",
            ],
        ) {
            let t = s.strip_suffix('\n').unwrap_or(&s);
            if !t.is_empty() {
                return Some(t.into());
            }
        }
    }
    try_read_clipboard("xclip", &["-o", "-selection", "clipboard"])
        .or_else(|| try_read_clipboard("xsel", &["--clipboard", "--output"]))
}

fn spawn_first_detached(
    candidates: &'static [(&'static str, &'static [&'static str])],
    target: &str,
    cwd_fallback: Option<&'static str>,
) {
    let target = target.to_string();
    std::thread::spawn(move || {
        for &(bin, args) in candidates {
            if let Ok(mut ch) = Command::new(bin)
                .args(args)
                .arg(&target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                let _ = ch.wait();
                return;
            }
        }
        if let Some(fb) = cwd_fallback
            && let Ok(mut ch) = Command::new(fb)
                .current_dir(&target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
        {
            let _ = ch.wait();
        }
    });
}

pub(crate) fn launch_terminal_detached(workspace: &str) {
    const TERMS: &[(&str, &[&str])] = &[
        ("konsole", &["--workdir"]),
        ("alacritty", &["--working-directory"]),
        ("kitty", &["--directory"]),
    ];
    spawn_first_detached(TERMS, workspace, Some("xterm"));
}

pub(crate) fn launch_file_manager_detached(workspace: &str) {
    const FMS: &[(&str, &[&str])] = &[
        ("xdg-open", &[]),
        ("kioclient", &["exec"]),
        ("kioclient5", &["exec"]),
        ("dolphin", &[]),
    ];
    spawn_first_detached(FMS, workspace, None);
}

pub(crate) fn expand_home_tilde(raw: &str) -> String {
    if raw == "~" {
        return std::env::var("HOME").unwrap_or_else(|_| raw.into());
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return format!("{}/{rest}", home.trim_end_matches('/'));
    }
    raw.into()
}

pub(crate) fn try_pipe_clipboard(program: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut ch) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = ch.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    ch.wait().is_ok_and(|s| s.success())
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let v = ((c[0] as u32) << 16)
            | ((c.get(1).copied().unwrap_or(0) as u32) << 8)
            | (c.get(2).copied().unwrap_or(0) as u32);
        out.push(T[((v >> 18) & 0x3f) as usize] as char);
        out.push(T[((v >> 12) & 0x3f) as usize] as char);
        out.push(if c.len() > 1 {
            T[((v >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[(v & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(crate) fn workspace_basename(ws: &str) -> String {
    let t = ws.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    Path::new(t)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(t)
        .into()
}

pub(crate) fn workspace_parent_and_base(ws: &str) -> String {
    let base = workspace_basename(ws);
    match Path::new(ws.trim_end_matches('/'))
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
    {
        Some(p) => format!("{p}/{base}"),
        None => base,
    }
}

pub(crate) fn emit_host_window_action(action: &str, seq: u64, maximized: bool) {
    if let Some(path) =
        std::env::var_os("RATATUI_ANTICLI_WINDOW_ACTION_FILE").filter(|v| !v.is_empty())
    {
        let _ = crate::sessions::save_json_compact_atomic(
            &PathBuf::from(path),
            &serde_json::json!({ "seq": seq, "action": action }),
        );
        return;
    }
    let csi = match action {
        "minimize" => "\x1b[2t",
        "toggle_maximize" => {
            if maximized {
                "\x1b[9;1t"
            } else {
                "\x1b[9;0t"
            }
        }
        _ => return,
    };
    let mut out = std::io::stdout();
    let _ = out.write_all(csi.as_bytes()).and_then(|()| out.flush());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::group_sessions_by_workspace;

    #[test]
    fn input_buffer_handles_utf8_and_chinese() {
        let mut buf = InputBuffer::default();
        for ch in "你好Rust!".chars() {
            buf.insert_char(ch);
        }
        assert_eq!(buf.text, "你好Rust!");
        assert_eq!(buf.cursor_display_width(), 2 + 2 + 4 + 1);

        buf.move_left();
        buf.backspace(); // removes 't'
        assert_eq!(buf.text, "你好Rus!");

        buf.home();
        buf.delete(); // removes '你'
        assert_eq!(buf.text, "好Rus!");
    }

    fn mk_sess(id: &str, title: &str, preview: &str, ws: &str, updated: &str) -> SessionItem {
        SessionItem {
            id: id.into(),
            title: title.into(),
            preview: preview.into(),
            workspace: ws.into(),
            updated_at: updated.into(),
        }
    }

    #[test]
    fn workspace_tree_grouping_collapse_and_navigation_work() {
        let mut app = App::new_hermetic();
        app.sessions = group_sessions_by_workspace(vec![
            mk_sess("s1", "A1", "", "/mnt/mydata/Antigravity", "10:00"),
            mk_sess("s2", "B1", "", "/workspace/图形引擎", "09:50"),
            mk_sess("s3", "A2", "", "/mnt/mydata/Antigravity", "09:40"),
        ]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();

        assert_eq!(
            [
                &app.sessions[0].title,
                &app.sessions[1].title,
                &app.sessions[2].title
            ],
            ["A1", "A2", "B1"]
        );
        assert_eq!(app.sidebar_tree_rows.len(), 5);

        app.toggle_workspace_collapse("/mnt/mydata/Antigravity");
        assert_eq!(app.sidebar_tree_rows.len(), 3);
        app.step_session(1);
        assert_eq!(app.active_session_title(), "B1");
    }

    #[test]
    fn in_memory_rename_delete_model_and_anim_work() {
        let mut app = App::new_hermetic();
        app.sessions = vec![
            mk_sess("test-1", "旧标题1", "p1", "/tmp/ws1", "10:00"),
            mk_sess("test-2", "旧标题2", "p2", "/tmp/ws2", "10:05"),
        ];
        app.selected_session = 0;
        app.rebuild_sidebar_tree();

        app.rename_session_by_id("test-1", "新标题A");
        assert_eq!(app.active_session_title(), "新标题A");

        app.delete_session_by_id("test-1");
        assert_eq!(app.sessions.len(), 1);
        assert_eq!(app.active_session_title(), "旧标题2");

        for ch in "测试动画".chars() {
            app.input.insert_char(ch);
        }
        app.submit_input();
        assert!(app.is_waiting_response());

        app.apply_model("Gemini Hydrogen (High)".into());
        assert_eq!(app.model_name, "Gemini Hydrogen (High)");

        // Open multi-tier picker inside unified Settings -> Model tab, step right to XHigh, and confirm in memory
        app.open_model_picker();
        assert!(matches!(
            app.modal,
            ModalState::Settings {
                tab: SettingsTab::Model,
                ..
            }
        ));
        app.step_model_picker_tier(1, false);
        app.confirm_model_picker();
        assert_eq!(app.model_name, "Gemini Hydrogen (XHigh)");

        // Switch to Claude Parchment light theme and confirm theme + cache invalidation update live
        app.open_settings_modal();
        app.switch_settings_tab(SettingsTab::Theme);
        app.select_theme_index(ThemePreset::ClaudeParchment.index());
        assert!(app.theme.is_light);
        assert_eq!(app.theme.bg_hex(), "#F3E7CC");
        assert_eq!(app.theme.fg_hex(), "#242426");
        assert!(app.chat_cache.key.is_none());

        // Default font uses system monospace sentinel ("system"), with optional LXGW WenKai Mono
        assert_eq!(FONT_OPTIONS.len(), 2);
        assert_eq!(FONT_OPTIONS[0].family, "system");
        assert_eq!(FONT_OPTIONS[0].label, "系统默认");
        assert_eq!(FONT_OPTIONS[1].family, "LXGW WenKai Mono");
        assert_eq!(FONT_OPTIONS[1].label, "霞鹜文楷等宽");
        app.select_font_index(0);
        assert_eq!(app.ui_settings.font_family, "system");
        app.select_font_size(12);
        assert_eq!(app.ui_settings.font_size, 12);
        let prev_tips = app.ui_settings.show_help_tips;
        app.toggle_help_tips();
        assert_eq!(app.ui_settings.show_help_tips, !prev_tips);

        // Create new session in /tmp/ws2 via workspace context menu action
        app.execute_workspace_menu_action("/tmp/ws2", WorkspaceMenuAction::NewSession);
        assert_eq!(app.active_session_title(), "新会话");
        assert_eq!(app.workspace_path, "/tmp/ws2");
        app.execute_workspace_menu_action("/tmp/ws2", WorkspaceMenuAction::NewSession);
        assert_eq!(app.active_session_title(), "新会话 2");

        // Integer-second elapsed timer (0s at start)
        app.anim_started_at = Instant::now();
        assert_eq!(app.waiting_elapsed_secs(), 0);

        // `/usage` renders Gemini & Claude/GPT quota percentages without spawning external agy in test mode
        app.quota = crate::sessions::parse_quota_from_json_str(
            r#"{"command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.768},{"id":"gemini-5h","window":"5h","remaining_fraction":0.736,"reset_in_seconds":9900}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1.0},{"id":"3p-5h","window":"5h","remaining_fraction":0.95}]}]}}}"#,
        );
        for ch in "/usage".chars() {
            app.input.insert_char(ch);
        }
        app.submit_input();
        let last_msg = app.messages.last().unwrap();
        assert_eq!(last_msg.role, MessageRole::System);
        assert!(last_msg.content.contains("73.6%"));
        assert!(last_msg.content.contains("76.8%"));
        assert!(last_msg.content.contains("95.0%"));
        assert!(last_msg.content.contains("100.0%"));
    }

    #[test]
    fn input_buffer_four_way_navigation_soft_wrap_and_overwrite_mode_work() {
        // Explicit \n + soft wrap (wrap_w = 8):
        // row 0: "你好abcd" (width 8, end_char_idx = 6 at '\n')
        // row 1: "XY" (width 2, end_char_idx = 9 at '\n')
        // row 2: "一二三四" (width 8, soft_wrapped, end_char_idx = 13)
        // row 3: "五" (width 2, end_char_idx = 15 at EOF)
        let mut buf = InputBuffer::from_text("你好abcd\nXY\n一二三四五");
        let wrap_w = 8usize;
        let layout = buf.visual_layout(wrap_w);
        assert_eq!(layout.rows.len(), 4);
        assert_eq!(layout.rows[0].text(), "你好abcd");
        assert_eq!(layout.rows[1].text(), "XY");
        assert_eq!(layout.rows[2].text(), "一二三四");
        assert_eq!(layout.rows[3].text(), "五");
        assert_eq!(layout.cursor_row, 3);
        assert_eq!(layout.cursor_col, 2);

        // Move right/left within row 0 and jump down across short line "XY" keeping preferred_visual_col = 6
        buf.home();
        for _ in 0..4 {
            buf.move_right();
        }
        assert_eq!(buf.char_cursor, 4); // 'c' at visual col 6 on row 0
        assert_eq!(buf.preferred_visual_col, None);

        buf.move_down(wrap_w);
        assert_eq!(buf.char_cursor, 9); // end of "XY" (col 2), preferred col remembered as 6
        assert_eq!(buf.preferred_visual_col, Some(6));

        buf.move_down(wrap_w);
        let after_down = buf.visual_layout(wrap_w);
        assert_eq!(after_down.cursor_row, 2);
        assert_eq!(after_down.cursor_col, 6); // lands on '四' (col 6)
        assert_eq!(buf.text.chars().nth(buf.char_cursor), Some('四'));

        // Next down hits row 3 ("五" width 2 < 6 -> end of row 3)
        buf.move_down(wrap_w);
        let at_bottom = buf.visual_layout(wrap_w);
        assert_eq!(at_bottom.cursor_row, 3);
        assert_eq!(at_bottom.cursor_col, 2);

        // Move up twice restores col 2 / col 6 via remembered preferred col
        buf.move_up(wrap_w);
        buf.move_up(wrap_w);
        buf.move_up(wrap_w);
        assert_eq!(buf.char_cursor, 4);

        // Horizontal move resets preferred col; line Home/End stays on visual row 2
        buf.move_down(wrap_w);
        buf.move_down(wrap_w);
        buf.move_left();
        assert_eq!(buf.preferred_visual_col, None);
        buf.move_line_home(wrap_w);
        assert_eq!(buf.text.chars().nth(buf.char_cursor), Some('一'));
        buf.move_line_end(wrap_w);
        assert_eq!(buf.text.chars().nth(buf.char_cursor), Some('四'));

        // Overwrite mode replaces CJK/ASCII chars in place, and preserves '\n' without eating newlines
        let mut ovr = InputBuffer::from_text("你好cd\nXY");
        ovr.home();
        ovr.type_char('我', true);
        ovr.type_char('Z', true);
        assert_eq!(ovr.text, "我Zcd\nXY");
        assert_eq!(ovr.char_cursor, 2);
        ovr.move_right();
        ovr.move_right(); // now pointing directly at '\n' (idx 4)
        assert_eq!(ovr.text.chars().nth(ovr.char_cursor), Some('\n'));
        ovr.type_char('!', true);
        assert_eq!(ovr.text, "我Zcd!\nXY");
        ovr.end();
        ovr.type_char('?', true);
        assert_eq!(ovr.text, "我Zcd!\nXY?");
    }

    #[test]
    fn privacy_policy_and_mask_if_private_are_extensible_and_default_off() {
        use crate::sessions::{PrivacyPolicy, PrivacyTarget};
        use std::collections::BTreeSet;

        let mut app = App::new_hermetic();
        assert!(!app.global_privacy);
        assert!(app.privacy_policy.covers(PrivacyTarget::SessionTitle));
        assert!(app.privacy_policy.covers(PrivacyTarget::WorkspaceName));
        assert!(app.privacy_policy.covers(PrivacyTarget::AccountEmail));

        app.logged_in_account = Some("user@test.org".into());
        assert_eq!(
            app.display_account_email().as_deref(),
            Some("user@test.org")
        );
        assert_eq!(
            app.mask_if_private(PrivacyTarget::AccountEmail, "user@test.org"),
            "user@test.org"
        );

        app.set_global_privacy(true);
        assert_eq!(
            app.display_account_email().as_deref(),
            Some("*************")
        );
        assert_eq!(
            app.mask_if_private(PrivacyTarget::SessionTitle, "机密"),
            "**"
        );

        app.privacy_policy = PrivacyPolicy {
            targets: BTreeSet::from([PrivacyTarget::AccountEmail]),
        };
        assert!(app.is_privacy_target_masked(PrivacyTarget::AccountEmail));
        assert!(!app.is_privacy_target_masked(PrivacyTarget::SessionTitle));
        assert!(!app.is_privacy_target_masked(PrivacyTarget::WorkspaceName));
        assert_eq!(
            app.mask_if_private(PrivacyTarget::SessionTitle, "可见标题"),
            "可见标题"
        );
        assert_eq!(
            app.mask_if_private(PrivacyTarget::AccountEmail, "a@b.c"),
            "*****"
        );
    }
}
