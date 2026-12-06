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

#[cfg(not(test))]
use crate::sessions::collect_token_usage_summary;
use crate::sessions::{
    AgyTurnOutcome, AgyUpdateOutcome, ArchiveStore, BtwOutcome, CategorizedSkillEntry,
    CpuTickSample, DiscoveredAgyModel, ExecutionMode, FxRatesSnapshot, HostIpcClient,
    IncomingAgentQuestion, InstalledSkillInfo, LiveTurnActivity, MemUsageSnapshot,
    NativeFileDialogOutcome, OrchestratorConfig, QuotaInfo, RightFileEntry, SessionItem, TodoItem,
    TokenUsageSummary, TranscriptStamp, TurnChildSlot, UiSettings, WindowDimensions,
    alive_persistent_agy_worker_ids, check_session_transcript_stamp, check_statusline_stamp,
    compute_cpu_usage_pct, enqueue_host_window_move, enqueue_host_window_resize,
    extract_live_turn_activity, group_sessions_by_workspace_with_pins,
    is_session_locked_by_other_process, load_archive_store, load_collapsed_workspaces,
    load_custom_outline_labels, load_default_model, load_last_session_id, load_orchestrator_config,
    load_pinned_session_ids, load_quota_info, load_session_models, load_session_transcript,
    load_sessions_from_default_db, load_statusline_snapshot, load_today_todos,
    load_window_dimensions_or_default, now_local_datetime_str, prune_expired_todos,
    read_proc_meminfo, read_proc_stat_cpu, reap_expired_persistent_agy_workers,
    resolve_initial_session_index, save_last_session_id, save_today_todos, save_window_dimensions,
    store_discovered_models_cache, today_local_ymd_str,
};
#[cfg(test)]
use crate::theme::FONT_OPTIONS;
use crate::theme::{Theme, ThemePreset};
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

pub struct App {
    pub should_quit: bool,
    pub ui_settings: UiSettings,
    pub last_settings_tab: SettingsTab,
    pub theme: Theme,
    pub modal: ModalState,
    pub hits: HitZones,
    pub default_model: String,
    pub model_name: String,
    pub session_models: HashMap<String, String>,
    pub orchestrator_config: OrchestratorConfig,
    pub exec_mode: ExecutionMode,
    pub workspace_path: String,
    pub quota: QuotaInfo,
    pub sessions: Vec<SessionItem>,
    pub pinned_ids: HashSet<String>,
    pub archived_ids: HashSet<String>,
    pub archive_folders: Vec<String>,
    pub archived_session_folders: HashMap<String, String>,
    pub collapsed_archive_folders: HashSet<String>,
    pub private_session_ids: HashSet<String>,
    pub private_workspaces: HashSet<String>,
    pub selected_session: usize,
    pub collapsed_workspaces: HashSet<String>,
    pub archive_collapsed: bool,
    pub sidebar_search_active: bool,
    pub sidebar_search_query: InputBuffer,
    pub sidebar_filter: SidebarSessionFilter,
    pub sidebar_tree_rows: Vec<SidebarTreeRow>,
    pub archived_tree_indices: Vec<usize>,
    pub archive_tree_rows: Vec<ArchiveTreeRow>,
    pub session_list_state: ListState,
    pub sidebar_scroll_offset: usize,
    pub archive_scroll_offset: usize,
    pub messages: Vec<ChatMessage>,
    pub chat_revision: u64,
    pub chat_cache: ChatRenderCache,
    /// Shared base rendered chat lines (O(1) `Arc` handle) + small pending animation tail for selection/copy.
    pub last_rendered_chat_base: Arc<[Line<'static>]>,
    pub last_rendered_pending_lines: Vec<Line<'static>>,
    pub chat_selection: Option<ChatSelection>,
    pub copy_toast: Option<(Instant, String)>,
    pub last_copied_text: Option<String>,
    pub show_thinking: bool,
    pub chat_scroll: usize,
    pub chat_max_scroll: usize,
    pub auto_follow_chat: bool,
    pub right_files: Vec<RightFileEntry>,
    pub outline_scroll: u16,
    pub outline_scrollbar_dragging: bool,
    pub auto_follow_outline: bool,
    pub selected_outline_idx: Option<usize>,
    pub last_outline_click: Option<(usize, Instant)>,
    pub custom_outline_labels: HashMap<String, HashMap<usize, String>>,
    pub font_slider_dragging: bool,
    pub modal_scrollbar_dragging: bool,
    pub last_synced_modal_overlay: String,
    pub right_sidebar_tab: RightSidebarTab,
    pub files_scroll: u16,
    pub input: InputBuffer,
    pub composer_selection: Option<ComposerSelection>,
    /// `false` = Insert mode (`INS`, underline); `true` = Overwrite/Overtype mode (`OVR`, block).
    pub overwrite_mode: bool,
    pub composer_scroll_y: usize,
    pub composer_wrap_width: usize,
    pub installed_skills: Vec<InstalledSkillInfo>,
    pub categorized_skills: Vec<CategorizedSkillEntry>,
    pub slash_selected: usize,
    pub slash_scroll: usize,
    pub slash_dismissed_for: Option<String>,
    pub left_bottom_tab: LeftBottomTab,
    pub todos: Vec<TodoItem>,
    pub todo_scroll: usize,
    pub todo_max_scroll: usize,
    pub todo_scrollbar_dragging: bool,
    pub last_todo_date: String,
    pub token_stats_tab: TokenStatsTab,
    pub heatmap_month: Option<(i64, u32)>,
    pub token_usage: TokenUsageSummary,
    pub token_usage_scroll: usize,
    pub token_usage_max_scroll: usize,
    pub token_stats_scrollbar_dragging: bool,
    pub fx_rates: FxRatesSnapshot,
    pub fx_inverted: bool,
    pub fx_scroll: u16,
    pub fx_max_scroll: u16,
    pub fx_refresh_in_flight: bool,
    pub(crate) fx_refresh_manual: bool,
    pub(crate) last_fx_refresh_check: Instant,
    pub(crate) right_files_in_flight: bool,
    pub(crate) bg_tx: Sender<BgEvent>,
    pub(crate) bg_rx: Receiver<BgEvent>,
    pub bg_wakeup: Arc<AtomicBool>,
    pub host_ipc: Option<HostIpcClient>,
    pub context_tokens: u64,
    pub context_limit_tokens: u64,
    pub token_speed_tps: Option<f64>,
    pub transcript_pending: bool,
    pub local_pending_reply: Option<(Instant, String)>,
    pub live_turn_activity: LiveTurnActivity,
    pub(crate) live_activity_session_id: Option<String>,
    pub(crate) live_activity_last_poll_at: Instant,
    /// When `true` (default in production), pressing Enter invokes `agy` for real AI conversation!
    pub live_backend: bool,
    pub agy_version: Option<String>,
    pub agy_update_in_flight: bool,
    pub(crate) active_agy_turns: HashMap<String, ActiveAgyTurn>,
    pub resident_pool_session_ids: HashSet<String>,
    pub(crate) last_pool_reap_at: Instant,
    pub(crate) ask_question_rx: Option<Receiver<IncomingAgentQuestion>>,
    pub pending_agent_questions: HashMap<String, VecDeque<PendingAgentQuestion>>,
    pub(crate) active_btw_turn: Option<ActiveBtwTurn>,
    pub btw_drawer: Option<BtwDrawerState>,
    pub btw_scrollbar_dragging: bool,
    pub last_btw_qa: Option<(String, String, String)>,
    pub(crate) pending_session_notices: HashMap<String, Vec<ChatMessage>>,
    pub(crate) file_dialog_rx: Option<Receiver<NativeFileDialogOutcome>>,
    pub demo_anim: bool,
    pub anim_started_at: Instant,
    pub window_dims: WindowDimensions,
    pub window_move_offset: (i32, i32),
    pub window_maximized: bool,
    pub window_action_seq: u64,
    pub last_window_action: Option<&'static str>,
    pub(crate) last_synced_window_state: String,
    pub(crate) last_kb_resize_at: Option<Instant>,
    pub(crate) boot_time: Instant,
    pub(crate) last_input_at: Instant,
    pub(crate) last_fs_poll: Instant,
    pub(crate) last_files_poll: Instant,
    pub(crate) last_quota_poll: Instant,
    pub(crate) last_sys_poll: Instant,
    pub(crate) prev_cpu_sample: Option<CpuTickSample>,
    pub(crate) initial_cpu_delta_done: bool,
    pub sys_cpu_pct: Option<f64>,
    pub sys_mem: Option<MemUsageSnapshot>,
    pub logged_in_account: Option<String>,
    pub(crate) last_account_poll: Instant,
    pub(crate) last_transcript_stamp: Option<TranscriptStamp>,
    pub(crate) last_statusline_stamp: Option<TranscriptStamp>,
    pub(crate) last_statusline_tokens: Option<(String, u64, Instant)>,
    pub truecolor_override: Option<bool>,
    #[cfg(test)]
    pub simulated_locked_sessions: HashSet<String>,
    #[cfg(test)]
    pub config_dir_override: Option<PathBuf>,
    #[cfg(test)]
    pub builtin_skills_dir_override: Option<PathBuf>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        let default_model = load_default_model();
        let status_snap = load_statusline_snapshot();
        let quota = status_snap.quota;
        let pinned_ids = load_pinned_session_ids();
        let archive_store = if cfg!(test) {
            ArchiveStore::default()
        } else {
            load_archive_store()
        };
        let archived_ids: HashSet<String> = archive_store.archived_ids.into_iter().collect();
        let archive_folders = archive_store.folders;
        let archived_session_folders: HashMap<String, String> =
            archive_store.session_folders.into_iter().collect();
        #[cfg(not(test))]
        let (private_session_ids, private_workspaces) = crate::sessions::load_private_mode();
        #[cfg(test)]
        let (private_session_ids, private_workspaces) = (HashSet::new(), HashSet::new());
        let sessions =
            group_sessions_by_workspace_with_pins(load_sessions_from_default_db(), &pinned_ids);
        let last_session_id = load_last_session_id();
        let mut selected_session = resolve_initial_session_index(
            &sessions,
            last_session_id.as_deref(),
            is_session_locked_by_other_process,
        );
        let last_matched = last_session_id
            .as_deref()
            .is_some_and(|id| sessions.iter().any(|s| s.id == id));
        if !last_matched
            && sessions
                .get(selected_session)
                .is_some_and(|s| archived_ids.contains(&s.id))
            && let Some(first_active) = sessions
                .iter()
                .position(|s| {
                    !archived_ids.contains(&s.id) && !is_session_locked_by_other_process(&s.id)
                })
                .or_else(|| sessions.iter().position(|s| !archived_ids.contains(&s.id)))
        {
            selected_session = first_active;
        }

        let now = Instant::now();
        let prev_cpu_sample = read_proc_stat_cpu();
        let sys_cpu_pct = prev_cpu_sample
            .and_then(|s| compute_cpu_usage_pct(CpuTickSample { total: 0, idle: 0 }, s));
        let sys_mem = read_proc_meminfo();
        let initial_status_tokens =
            match (status_snap.conversation_id, status_snap.total_output_tokens) {
                (Some(cid), Some(out_tok)) => Some((cid, out_tok, now)),
                _ => None,
            };
        #[cfg(not(test))]
        let ui_settings = crate::sessions::load_ui_settings();
        #[cfg(test)]
        let ui_settings = UiSettings::default();
        let theme = ui_settings.theme_preset.theme();
        let today = today_local_ymd_str();
        let todos = load_today_todos(&today);
        #[cfg(not(test))]
        let token_usage = collect_token_usage_summary(
            &sessions,
            sessions.get(selected_session).map(|s| s.id.as_str()),
        );
        #[cfg(test)]
        let token_usage = TokenUsageSummary::default();
        #[cfg(not(test))]
        let fx_rates = crate::sessions::load_fx_rates_cache()
            .unwrap_or_else(FxRatesSnapshot::default_baseline);
        #[cfg(test)]
        let fx_rates = FxRatesSnapshot::default_baseline();
        let initial_ws = sessions
            .get(selected_session)
            .map(|s| s.workspace.as_str())
            .unwrap_or("/mnt/mydata/Antigravity");
        #[cfg(not(test))]
        let (installed_skills, categorized_skills) = (
            crate::sessions::discover_installed_skills(initial_ws),
            crate::sessions::discover_categorized_skills(initial_ws),
        );
        #[cfg(test)]
        let (installed_skills, categorized_skills) = {
            let _ = initial_ws;
            (Vec::new(), Vec::new())
        };
        let (bg_tx, bg_rx) = mpsc::channel::<BgEvent>();
        let bg_wakeup = Arc::new(AtomicBool::new(false));
        let host_ipc = {
            let tx_ipc = bg_tx.clone();
            let wake_ipc = Arc::clone(&bg_wakeup);
            HostIpcClient::connect_from_env(move |maximized| {
                let _ = tx_ipc.send(BgEvent::HostWindowState { maximized });
                wake_ipc.store(true, Ordering::Release);
            })
        };
        #[cfg(not(test))]
        {
            crate::sessions::init_discovered_models_from_cache();
            let v_tx = bg_tx.clone();
            let v_wake = Arc::clone(&bg_wakeup);
            std::thread::spawn(move || {
                let _ = v_tx.send(BgEvent::AgyVersionDetected(
                    crate::sessions::detect_agy_version(),
                ));
                v_wake.store(true, Ordering::Release);
            });
            let m_tx = bg_tx.clone();
            let m_wake = Arc::clone(&bg_wakeup);
            std::thread::spawn(move || {
                if let Ok(models) = crate::sessions::fetch_and_cache_agy_models() {
                    let _ = m_tx.send(BgEvent::AgyModelsSynced(models));
                    m_wake.store(true, Ordering::Release);
                }
            });
        }
        let mut app = Self {
            should_quit: false,
            ui_settings,
            last_settings_tab: SettingsTab::default(),
            theme,
            modal: ModalState::None,
            hits: HitZones::default(),
            model_name: default_model.clone(),
            default_model,
            session_models: if cfg!(test) {
                HashMap::new()
            } else {
                load_session_models()
            },
            orchestrator_config: if cfg!(test) {
                OrchestratorConfig::default()
            } else {
                load_orchestrator_config()
            },
            exec_mode: ExecutionMode::Auto,
            workspace_path: "/mnt/mydata/Antigravity".into(),
            quota,
            sessions,
            pinned_ids,
            archived_ids,
            archive_folders,
            archived_session_folders,
            collapsed_archive_folders: HashSet::new(),
            private_session_ids,
            private_workspaces,
            selected_session,
            collapsed_workspaces: if cfg!(test) {
                HashSet::new()
            } else {
                load_collapsed_workspaces()
            },
            archive_collapsed: true,
            sidebar_search_active: false,
            sidebar_search_query: InputBuffer::default(),
            sidebar_filter: SidebarSessionFilter::All,
            sidebar_tree_rows: Vec::new(),
            archived_tree_indices: Vec::new(),
            archive_tree_rows: Vec::new(),
            session_list_state: ListState::default(),
            sidebar_scroll_offset: 0,
            archive_scroll_offset: 0,
            messages: Vec::new(),
            chat_revision: 0,
            chat_cache: ChatRenderCache::default(),
            last_rendered_chat_base: Arc::from([]),
            last_rendered_pending_lines: Vec::new(),
            chat_selection: None,
            copy_toast: None,
            last_copied_text: None,
            show_thinking: false,
            chat_scroll: 0,
            chat_max_scroll: 0,
            auto_follow_chat: true,
            right_files: Vec::new(),
            outline_scroll: 0,
            outline_scrollbar_dragging: false,
            auto_follow_outline: true,
            selected_outline_idx: None,
            last_outline_click: None,
            custom_outline_labels: if cfg!(test) {
                HashMap::new()
            } else {
                load_custom_outline_labels()
            },
            font_slider_dragging: false,
            modal_scrollbar_dragging: false,
            last_synced_modal_overlay: String::new(),
            right_sidebar_tab: RightSidebarTab::Outline,
            files_scroll: 0,
            input: InputBuffer::default(),
            composer_selection: None,
            overwrite_mode: false,
            composer_scroll_y: 0,
            composer_wrap_width: 72,
            installed_skills,
            categorized_skills,
            slash_selected: 0,
            slash_scroll: 0,
            slash_dismissed_for: None,
            left_bottom_tab: LeftBottomTab::Todo,
            todos,
            todo_scroll: 0,
            todo_max_scroll: 0,
            todo_scrollbar_dragging: false,
            last_todo_date: today,
            token_stats_tab: TokenStatsTab::Heatmap,
            heatmap_month: None,
            token_usage,
            token_usage_scroll: 0,
            token_usage_max_scroll: 0,
            token_stats_scrollbar_dragging: false,
            fx_rates,
            fx_inverted: false,
            fx_scroll: 0,
            fx_max_scroll: 0,
            fx_refresh_in_flight: false,
            fx_refresh_manual: false,
            last_fx_refresh_check: now.checked_sub(Duration::from_secs(180)).unwrap_or(now),
            right_files_in_flight: false,
            bg_tx,
            bg_rx,
            bg_wakeup,
            host_ipc,
            context_tokens: 0,
            context_limit_tokens: 1_048_576,
            token_speed_tps: None,
            transcript_pending: false,
            local_pending_reply: None,
            live_turn_activity: LiveTurnActivity::default(),
            live_activity_session_id: None,
            live_activity_last_poll_at: now.checked_sub(Duration::from_secs(5)).unwrap_or(now),
            live_backend: !cfg!(test),
            agy_version: if cfg!(test) {
                Some("1.5.13".to_string())
            } else {
                None
            },
            agy_update_in_flight: false,
            active_agy_turns: HashMap::new(),
            resident_pool_session_ids: if cfg!(test) {
                HashSet::new()
            } else {
                alive_persistent_agy_worker_ids()
            },
            last_pool_reap_at: now,
            ask_question_rx: None,
            pending_agent_questions: HashMap::new(),
            active_btw_turn: None,
            btw_drawer: None,
            btw_scrollbar_dragging: false,
            last_btw_qa: None,
            pending_session_notices: HashMap::new(),
            file_dialog_rx: None,
            demo_anim: false,
            anim_started_at: now,
            window_dims: load_window_dimensions_or_default(),
            window_move_offset: (0, 0),
            window_maximized: false,
            window_action_seq: 0,
            last_window_action: None,
            last_synced_window_state: String::new(),
            last_kb_resize_at: None,
            boot_time: now,
            last_input_at: now - Duration::from_secs(2),
            last_fs_poll: now,
            last_files_poll: now,
            last_quota_poll: now,
            last_sys_poll: now,
            prev_cpu_sample,
            initial_cpu_delta_done: false,
            sys_cpu_pct,
            sys_mem,
            logged_in_account: if cfg!(test) {
                None
            } else {
                crate::sessions::detect_logged_in_account()
            },
            last_account_poll: now,
            last_transcript_stamp: None,
            last_statusline_stamp: status_snap.stamp,
            last_statusline_tokens: initial_status_tokens,
            truecolor_override: None,
            #[cfg(test)]
            simulated_locked_sessions: HashSet::new(),
            #[cfg(test)]
            config_dir_override: None,
            #[cfg(test)]
            builtin_skills_dir_override: None,
        };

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

    pub fn persist_active_session_if(&self, persist: bool) {
        if persist && let Some(session) = self.active_session() {
            let _ = save_last_session_id(&session.id);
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

        // 0. Drain unified `BgEvent` async bus
        self.bg_wakeup.store(false, Ordering::Release);
        while let Ok(ev) = self.bg_rx.try_recv() {
            changed = true;
            match ev {
                BgEvent::FxRatesLoaded(Ok(snap)) => {
                    self.fx_rates = snap;
                    let manual = self.fx_refresh_manual;
                    self.fx_refresh_in_flight = false;
                    self.fx_refresh_manual = false;
                    if manual {
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2400),
                            " ✓ 已同步最新 ¥100 实时汇率 ".into(),
                        ));
                    }
                }
                BgEvent::FxRatesLoaded(Err(_)) => {
                    let manual = self.fx_refresh_manual;
                    self.fx_refresh_in_flight = false;
                    self.fx_refresh_manual = false;
                    if manual {
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2600),
                            " ⚠ 汇率接口暂不可达，已保留缓存汇率 ".into(),
                        ));
                    }
                }
                BgEvent::AgyVersionDetected(ver_opt) => {
                    if ver_opt.is_some() {
                        self.agy_version = ver_opt;
                    }
                }
                BgEvent::AgyModelsSynced(models) => {
                    if !models.is_empty() {
                        store_discovered_models_cache(&models);
                        self.refresh_open_settings_catalog();
                    }
                }
                BgEvent::AgyUpdateFinished(outcome) => {
                    self.apply_agy_update_outcome(outcome);
                }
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
                        let max_s = self.right_files.len().saturating_sub(1) as u16;
                        self.files_scroll = self.files_scroll.min(max_s);
                    }
                }
                BgEvent::HostWindowState { maximized } => {
                    self.window_maximized = maximized;
                }
            }
        }

        if self.host_ipc.is_none() {
            let prev_max = self.window_maximized;
            self.poll_host_window_state();
            if self.window_maximized != prev_max {
                changed = true;
            }
        }
        let prev_q_count: usize = self
            .pending_agent_questions
            .values()
            .map(VecDeque::len)
            .sum();
        self.poll_incoming_agent_questions();
        let next_q_count: usize = self
            .pending_agent_questions
            .values()
            .map(VecDeque::len)
            .sum();
        if next_q_count != prev_q_count {
            changed = true;
        }

        if self
            .copy_toast
            .as_ref()
            .is_some_and(|(until, _)| Instant::now() >= *until)
        {
            self.copy_toast = None;
            changed = true;
        }

        if let Some(rx) = &self.file_dialog_rx {
            match rx.try_recv() {
                Ok(NativeFileDialogOutcome::Selected(paths)) => {
                    self.file_dialog_rx = None;
                    let _ = self.attach_uploaded_files(&paths);
                    changed = true;
                }
                Ok(NativeFileDialogOutcome::Cancelled) => {
                    self.file_dialog_rx = None;
                    self.copy_toast = None;
                    changed = true;
                }
                Ok(NativeFileDialogOutcome::Unavailable) => {
                    self.file_dialog_rx = None;
                    self.open_file_picker();
                    changed = true;
                }
                Err(TryRecvError::Disconnected) => {
                    self.file_dialog_rx = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        // 1. Check if any live `agy` background turns just completed!
        let finished_ids: Vec<(String, Option<AgyTurnOutcome>)> = self
            .active_agy_turns
            .iter()
            .filter_map(|(sid, turn)| match turn.rx.try_recv() {
                Ok(outcome) => Some((sid.clone(), Some(outcome))),
                Err(TryRecvError::Disconnected) => Some((sid.clone(), None)),
                Err(TryRecvError::Empty) => None,
            })
            .collect();
        for (sid, outcome_opt) in finished_ids {
            if let Some(turn) = self.active_agy_turns.remove(&sid) {
                self.finish_live_agy_turn(turn, outcome_opt);
                changed = true;
            }
        }

        // Poll background ephemeral `/btw` side-question turn if running
        let btw_outcome_opt = if let Some(turn) = &self.active_btw_turn {
            match turn.rx.try_recv() {
                Ok(out) => Some(Some((turn.question.clone(), turn.model_label.clone(), out))),
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            }
        } else {
            None
        };
        if let Some(outcome_opt) = btw_outcome_opt {
            changed = true;
            let prev_turn = self.active_btw_turn.take();
            let (q_fb, m_fb) = prev_turn
                .as_ref()
                .map(|t| (t.question.clone(), t.model_label.clone()))
                .unwrap_or_default();
            let (q_meta, m_meta, outcome) = outcome_opt.unwrap_or((
                q_fb,
                m_fb,
                BtwOutcome {
                    response_text: None,
                    error_message: Some("`/btw` 后台线程意外中断，请重试。".into()),
                },
            ));
            if let Some(resp) = &outcome.response_text {
                self.last_btw_qa = Some((q_meta, m_meta, resp.clone()));
            }
            if let Some(drawer) = &mut self.btw_drawer {
                if let Some(resp) = outcome.response_text {
                    drawer.answer = Some(resp);
                    drawer.error = None;
                    drawer.scroll = 0;
                } else {
                    drawer.error = outcome
                        .error_message
                        .or_else(|| Some("`/btw` 未返回有效内容。".into()));
                }
            } else if outcome.response_text.is_some() {
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2400),
                    " ✓ /btw 侧问已就绪（输入 /btw 可查看） ".into(),
                ));
            }
        }

        if let Some((deadline, reply_text)) = &self.local_pending_reply
            && Instant::now() >= *deadline
        {
            changed = true;
            let content = reply_text.clone();
            self.local_pending_reply = None;
            self.messages.push(ChatMessage {
                role: MessageRole::Assistant,
                timestamp: now_local_datetime_str(),
                thinking: None,
                content,
            });
            self.invalidate_chat_cache();
            self.auto_follow_chat = true;
            self.auto_follow_outline = true;
        }

        // 2. While `active_agy_turn` is executing on the currently viewed session, suppress mid-turn
        //    partial tool-call reloads while live execution steps render in the waiting box.
        if self.last_fs_poll.elapsed() >= Duration::from_millis(600) {
            self.last_fs_poll = Instant::now();
            if self.local_pending_reply.is_none()
                && self.active_turn_for_current_session().is_none()
                && let Some(session) = self.active_session().cloned()
            {
                let current_stamp = check_session_transcript_stamp(&session.id);
                if current_stamp != self.last_transcript_stamp {
                    changed = true;
                    let was_pending = self.transcript_pending;
                    let transcript = load_session_transcript(&session, &self.default_model);
                    self.messages = transcript.messages;
                    self.invalidate_chat_cache();
                    self.model_name =
                        self.resolve_model_for_session(&session.id, transcript.model_name);
                    self.context_tokens = transcript.context_tokens;
                    if transcript.token_speed_tps.is_some() {
                        self.token_speed_tps = transcript.token_speed_tps;
                    }
                    self.transcript_pending = transcript.is_turn_pending;
                    self.last_transcript_stamp = transcript.stamp;
                    self.quota = load_quota_info();
                    if !was_pending && self.transcript_pending {
                        self.anim_started_at = Instant::now();
                        self.auto_follow_chat = true;
                        self.auto_follow_outline = true;
                    } else if was_pending && !self.transcript_pending {
                        self.auto_follow_chat = true;
                        self.auto_follow_outline = true;
                    }
                    self.refresh_right_files();
                    self.refresh_token_usage();
                }
            }
        }

        // 3. Periodically refresh workspace Git changes & session artifacts every 5s (non-blocking in live mode).
        if self.last_files_poll.elapsed() >= Duration::from_secs(5) {
            self.last_files_poll = Instant::now();
            self.refresh_right_files();
        }

        // 4. Periodically poll `/tmp/antigravity_statusline_stdin.json` for live quota & token speed updates.
        if self.last_quota_poll.elapsed() >= Duration::from_millis(1000) {
            self.last_quota_poll = Instant::now();
            let st_stamp = check_statusline_stamp();
            if st_stamp != self.last_statusline_stamp {
                changed = true;
                let snap = load_statusline_snapshot();
                self.last_statusline_stamp = snap.stamp;
                self.quota = snap.quota;
                if let (Some(cid), Some(cur_out)) = (snap.conversation_id, snap.total_output_tokens)
                {
                    if self.active_session().is_some_and(|s| s.id == cid)
                        && let Some((prev_cid, prev_out, prev_at)) = &self.last_statusline_tokens
                        && prev_cid == &cid
                        && cur_out > *prev_out
                    {
                        let dt = prev_at.elapsed().as_secs_f64();
                        if (0.2..=120.0).contains(&dt) {
                            self.token_speed_tps = Some((cur_out - *prev_out) as f64 / dt);
                        }
                    }
                    self.last_statusline_tokens = Some((cid, cur_out, Instant::now()));
                }
            }
        }

        // 5. Poll system CPU & memory usage (first delta after 250ms, then every 1500ms).
        let sys_interval = if self.initial_cpu_delta_done {
            Duration::from_millis(1500)
        } else {
            Duration::from_millis(250)
        };
        if self.last_sys_poll.elapsed() >= sys_interval {
            self.last_sys_poll = Instant::now();
            self.initial_cpu_delta_done = true;
            let prev_cpu = self.sys_cpu_pct;
            let prev_mem = self.sys_mem;
            self.refresh_system_metrics();
            if self.sys_cpu_pct != prev_cpu || self.sys_mem != prev_mem {
                changed = true;
            }
        }
        if self.live_backend && self.last_account_poll.elapsed() >= Duration::from_secs(10) {
            self.last_account_poll = Instant::now();
            if let Some(acct) = crate::sessions::detect_logged_in_account()
                && self.logged_in_account.as_deref() != Some(acct.as_str())
            {
                self.logged_in_account = Some(acct);
                changed = true;
            }
        }
        if self.live_backend && self.last_pool_reap_at.elapsed() >= Duration::from_secs(30) {
            self.last_pool_reap_at = Instant::now();
            let reaped = reap_expired_persistent_agy_workers();
            let prev_res = self.resident_pool_session_ids.clone();
            self.sync_resident_pool_and_rebuild();
            if !reaped.is_empty() || self.resident_pool_session_ids != prev_res {
                changed = true;
            }
        }

        // 6. Expire daily TODO items automatically when local calendar date rolls over.
        let today = today_local_ymd_str();
        if today != self.last_todo_date {
            self.last_todo_date = today.clone();
            changed = true;
            if prune_expired_todos(&mut self.todos, &today) {
                self.todo_scroll = 0;
                if self.live_backend {
                    let _ = save_today_todos(&self.todos);
                }
            }
        }

        // 7. Reconcile persisted window size once a Ctrl+Arrow resize burst settles against OS bounds.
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
                if self.live_backend {
                    let _ = save_window_dimensions(self.window_dims);
                }
            }
        }

        // 8. Trigger hourly FX refresh when stale.
        if self.live_backend
            && !self.fx_refresh_in_flight
            && self.fx_rates.is_stale(3600)
            && self.last_fx_refresh_check.elapsed() >= Duration::from_secs(120)
        {
            self.last_fx_refresh_check = Instant::now();
            self.request_live_fx_refresh(false);
        }

        // 9. Passively tail local `transcript.jsonl` + child subagent steps while waiting for a reply.
        if self.is_waiting_response()
            && self.live_activity_last_poll_at.elapsed() >= Duration::from_millis(450)
        {
            self.live_activity_last_poll_at = Instant::now();
            let active_sid = self.active_session().map(|s| s.id.clone());
            if self.live_activity_session_id != active_sid {
                self.reset_live_turn_activity(active_sid.clone());
            }
            if self.live_backend {
                let sid_str = active_sid.as_deref().unwrap_or("");
                let prompt_str = self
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
                self.live_turn_activity = extract_live_turn_activity(
                    sid_str,
                    prompt_str,
                    self.exec_mode,
                    self.waiting_elapsed_secs(),
                );
                changed = true;
            }
        }

        changed
    }

    /// Moves the host terminal window across the desktop via `Ctrl+Alt+方向键`.
    pub fn move_window_by(&mut self, dx_px: i32, dy_px: i32, persist: bool) {
        self.window_move_offset.0 = self.window_move_offset.0.saturating_add(dx_px);
        self.window_move_offset.1 = self.window_move_offset.1.saturating_add(dy_px);
        let dir_hint = match (dx_px.signum(), dy_px.signum()) {
            (-1, _) => "←",
            (1, _) => "→",
            (_, -1) => "↑",
            (_, 1) => "↓",
            _ => "·",
        };
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(900),
            format!(" 移动窗口: {dir_hint} "),
        ));
        if persist {
            enqueue_host_window_move(dx_px, dy_px);
        }
    }

    /// Resizes window dimensions via `Ctrl+方向键` (`persist=true` saves JSON & resizes host window).
    pub fn adjust_window_dimensions(&mut self, delta_cols: i16, delta_lines: i16, persist: bool) {
        if persist
            && self
                .last_kb_resize_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(260))
            && let Ok((c, r)) = ratatui::crossterm::terminal::size()
            && c > 0
            && r > 0
        {
            self.window_dims = WindowDimensions::clamped(c, r);
        }
        let new_cols = self.window_dims.columns.saturating_add_signed(delta_cols);
        let new_lines = self.window_dims.lines.saturating_add_signed(delta_lines);
        self.window_dims = WindowDimensions::clamped(new_cols, new_lines);
        self.last_kb_resize_at = Some(Instant::now());
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(1600),
            format!(
                " 窗口尺寸: {}×{} ",
                self.window_dims.columns, self.window_dims.lines
            ),
        ));
        if persist {
            let _ = save_window_dimensions(self.window_dims);
            enqueue_host_window_resize(self.window_dims);
        }
    }

    pub fn trigger_window_minimize(&mut self, persist: bool) {
        self.last_window_action = Some("minimize");
        self.window_action_seq = self.window_action_seq.saturating_add(1);
        if persist && !cfg!(test) {
            if let Some(ipc) = &self.host_ipc
                && ipc.send_window_action(self.window_action_seq, "minimize")
            {
                return;
            }
            emit_host_window_action("minimize", self.window_action_seq, self.window_maximized);
        }
    }

    pub fn trigger_window_toggle_maximize(&mut self, persist: bool) {
        self.window_maximized = !self.window_maximized;
        self.last_window_action = Some("toggle_maximize");
        self.window_action_seq = self.window_action_seq.saturating_add(1);
        if persist && !cfg!(test) {
            if let Some(ipc) = &self.host_ipc
                && ipc.send_window_action(self.window_action_seq, "toggle_maximize")
            {
                return;
            }
            emit_host_window_action(
                "toggle_maximize",
                self.window_action_seq,
                self.window_maximized,
            );
        }
    }

    pub fn poll_host_window_state(&mut self) {
        if cfg!(test) || !self.live_backend {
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
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            && let Some(maximized) = val.get("maximized").and_then(|v| v.as_bool())
        {
            self.window_maximized = maximized;
        }
    }

    /// Records OS window resize (e.g. mouse border drag) once transient keyboard resize settles.
    pub fn on_terminal_resized(&mut self, cols: u16, lines: u16, persist: bool) {
        if self
            .last_kb_resize_at
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(260))
        {
            self.window_dims = WindowDimensions::clamped(cols, lines);
            if persist && !self.window_maximized {
                let _ = save_window_dimensions(self.window_dims);
            }
        }
    }
}

pub(crate) fn extract_line_columns(line: &Line<'_>, start_col: u16, end_col: u16) -> String {
    if start_col >= end_col {
        return String::new();
    }
    let mut out = String::new();
    let mut col = 0u16;
    for span in &line.spans {
        for ch in span.content.chars() {
            let cw = ch.width().unwrap_or(0) as u16;
            let span_end = col.saturating_add(cw.max(1));
            if span_end > start_col && col < end_col {
                out.push(ch);
            }
            col = col.saturating_add(cw);
        }
    }
    out
}

/// Copies UTF-8 text to both the terminal OSC 52 clipboard and the Linux/KDE/Wayland/X11 system clipboard.
pub fn copy_text_to_clipboard(text: &str) {
    if text.is_empty() {
        return;
    }

    // 1. Terminal OSC 52 clipboard + primary selection escape sequence
    let b64 = base64_encode(text.as_bytes());
    let osc = format!("\x1b]52;c;{b64}\x07\x1b]52;p;{b64}\x07");
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(osc.as_bytes());
    let _ = stdout.flush();

    // 2. Native Wayland (`wl-copy`) if installed
    if try_pipe_clipboard("wl-copy", &[], text) {
        return;
    }

    // 3. KDE Plasma 6 Klipper DBus (`qdbus6` / `qdbus`)
    for qdbus_bin in ["qdbus6", "qdbus"] {
        if Command::new(qdbus_bin)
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

    // 4. X11 fallbacks (`xclip` / `xsel`)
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

/// Reads UTF-8 text from the Linux/Wayland/KDE/X11 system clipboard.
pub fn read_text_from_clipboard() -> Option<String> {
    if let Some(s) = try_read_clipboard("wl-paste", &["--no-newline"]) {
        return Some(s);
    }
    for qdbus_bin in ["qdbus6", "qdbus"] {
        if let Some(s) = try_read_clipboard(
            qdbus_bin,
            &[
                "org.kde.klipper",
                "/klipper",
                "org.kde.klipper.klipper.getClipboardContents",
            ],
        ) {
            let trimmed = s.strip_suffix('\n').unwrap_or(&s).to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    try_read_clipboard("xclip", &["-o", "-selection", "clipboard"])
        .or_else(|| try_read_clipboard("xsel", &["--clipboard", "--output"]))
}

/// Launches a detached terminal emulator in `workspace` (`konsole` / `alacritty` / `xterm`).
pub(crate) fn launch_terminal_detached(workspace: &str) {
    let target = workspace.to_string();
    std::thread::spawn(move || {
        let candidates: &[(&str, &[&str])] = &[
            ("konsole", &["--workdir"]),
            ("alacritty", &["--working-directory"]),
            ("kitty", &["--directory"]),
        ];
        for &(bin, args) in candidates {
            let mut cmd = Command::new(bin);
            cmd.args(args)
                .arg(&target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Ok(mut child) = cmd.spawn() {
                let _ = child.wait();
                return;
            }
        }
        let mut xterm = Command::new("xterm");
        xterm
            .current_dir(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Ok(mut child) = xterm.spawn() {
            let _ = child.wait();
        }
    });
}

pub(crate) fn expand_home_tilde(raw: &str) -> String {
    if raw == "~" {
        return std::env::var("HOME").unwrap_or_else(|_| raw.to_string());
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return format!("{}/{}", home.trim_end_matches('/'), rest);
    }
    raw.to_string()
}

/// Launches the system file manager on `workspace` in a detached background thread with silenced stdio.
pub(crate) fn launch_file_manager_detached(workspace: &str) {
    let target = workspace.to_string();
    std::thread::spawn(move || {
        let candidates: &[(&str, &[&str])] = &[
            ("xdg-open", &[]),
            ("kioclient", &["exec"]),
            ("kioclient5", &["exec"]),
            ("dolphin", &[]),
        ];
        for &(bin, prefix_args) in candidates {
            let mut cmd = Command::new(bin);
            cmd.args(prefix_args)
                .arg(&target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Ok(mut child) = cmd.spawn() {
                let _ = child.wait();
                return;
            }
        }
    });
}

pub(crate) fn try_pipe_clipboard(program: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    child.wait().is_ok_and(|s| s.success())
}

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub(crate) fn workspace_basename(ws: &str) -> String {
    let trimmed = ws.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".into();
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
        .to_string()
}

pub(crate) fn workspace_parent_and_base(ws: &str) -> String {
    let trimmed = ws.trim_end_matches('/');
    let path = Path::new(trimmed);
    let base = workspace_basename(ws);
    if let Some(parent_name) = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
    {
        format!("{parent_name}/{base}")
    } else {
        base
    }
}

pub(crate) fn emit_host_window_action(action: &str, seq: u64, maximized: bool) {
    if let Some(path) =
        std::env::var_os("RATATUI_ANTICLI_WINDOW_ACTION_FILE").filter(|v| !v.is_empty())
    {
        let target = PathBuf::from(path);
        let payload = serde_json::json!({
            "seq": seq,
            "action": action,
        });
        let _ = crate::sessions::save_json_compact_atomic(&target, &payload);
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
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(csi.as_bytes());
    let _ = stdout.flush();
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

    #[test]
    fn workspace_tree_grouping_collapse_and_navigation_work() {
        let mut app = App::new();
        app.sessions = group_sessions_by_workspace(vec![
            SessionItem {
                id: "s1".into(),
                title: "A1".into(),
                preview: "".into(),
                workspace: "/mnt/mydata/Antigravity".into(),
                updated_at: "10:00".into(),
            },
            SessionItem {
                id: "s2".into(),
                title: "B1".into(),
                preview: "".into(),
                workspace: "/workspace/图形引擎".into(),
                updated_at: "09:50".into(),
            },
            SessionItem {
                id: "s3".into(),
                title: "A2".into(),
                preview: "".into(),
                workspace: "/mnt/mydata/Antigravity".into(),
                updated_at: "09:40".into(),
            },
        ]);
        app.selected_session = 0;
        app.rebuild_sidebar_tree();

        // Sessions in /mnt/mydata/Antigravity must be grouped contiguously (A1 then A2, then B1)
        assert_eq!(app.sessions[0].title, "A1");
        assert_eq!(app.sessions[1].title, "A2");
        assert_eq!(app.sessions[2].title, "B1");
        // 2 workspace headers + 3 session leaves = 5 tree rows
        assert_eq!(app.sidebar_tree_rows.len(), 5);

        // Collapse first workspace -> leaves under it hide, Down jumps directly to B1!
        app.toggle_workspace_collapse("/mnt/mydata/Antigravity");
        assert_eq!(app.sidebar_tree_rows.len(), 3);
        app.select_next_session();
        assert_eq!(app.active_session_title(), "B1");
    }

    #[test]
    fn in_memory_rename_delete_model_and_anim_work() {
        let mut app = App::new();
        app.live_backend = false;
        app.sessions = vec![
            SessionItem {
                id: "test-1".into(),
                title: "旧标题1".into(),
                preview: "p1".into(),
                workspace: "/tmp/ws1".into(),
                updated_at: "10:00".into(),
            },
            SessionItem {
                id: "test-2".into(),
                title: "旧标题2".into(),
                preview: "p2".into(),
                workspace: "/tmp/ws2".into(),
                updated_at: "10:05".into(),
            },
        ];
        app.selected_session = 0;
        app.rebuild_sidebar_tree();

        app.rename_session_by_id("test-1", "新标题A", false);
        assert_eq!(app.active_session_title(), "新标题A");

        app.delete_session_by_id("test-1", false);
        assert_eq!(app.sessions.len(), 1);
        assert_eq!(app.active_session_title(), "旧标题2");

        for ch in "测试动画".chars() {
            app.input.insert_char(ch);
        }
        app.submit_input();
        assert!(app.is_waiting_response());

        app.apply_model("Gemini 4 Hydrogen (High)".into(), false);
        assert_eq!(app.model_name, "Gemini 4 Hydrogen (High)");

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
        app.confirm_model_picker(false);
        assert_eq!(app.model_name, "Gemini 4 Hydrogen (XHigh)");

        // Switch to Claude Parchment light theme and confirm theme + cache invalidation update live
        app.open_settings_modal();
        app.switch_settings_tab(SettingsTab::Theme);
        app.select_theme_index(ThemePreset::ClaudeParchment.index(), false);
        assert!(app.theme.is_light);
        assert_eq!(app.theme.bg_hex(), "#F3E7CC");
        assert_eq!(app.theme.fg_hex(), "#242426");
        assert!(app.chat_cache.key.is_none());

        // Keep only the single active font (`霞鹜文楷等宽`), update font size & help tips in memory
        assert_eq!(FONT_OPTIONS.len(), 1);
        app.select_font_index(0, false);
        assert_eq!(app.ui_settings.font_family, FONT_OPTIONS[0].family);
        assert_eq!(FONT_OPTIONS[0].label, "霞鹜文楷等宽");
        app.select_font_size(12, false);
        assert_eq!(app.ui_settings.font_size, 12);
        let prev_tips = app.ui_settings.show_help_tips;
        app.toggle_help_tips(false);
        assert_eq!(app.ui_settings.show_help_tips, !prev_tips);

        // Create new session in /tmp/ws2 via workspace context menu action
        app.execute_workspace_menu_action("/tmp/ws2", WorkspaceMenuAction::NewSession, false);
        assert_eq!(app.active_session_title(), "新会话");
        assert_eq!(app.workspace_path, "/tmp/ws2");
        app.execute_workspace_menu_action("/tmp/ws2", WorkspaceMenuAction::NewSession, false);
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
        app.submit_input_with_persistence(false);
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
}
