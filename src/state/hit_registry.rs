use crate::state::{
    App, LeftBottomTab, RightSidebarTab, SettingsTab, SidebarSessionFilter, SkillsFilterTab,
    TodoVisualRowHit, TokenStatsTab, TopConfigItem,
};
use ratatui::layout::Rect;

/// Z-order layer for declarative hit-test resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[allow(dead_code)]
pub enum HitLayer {
    Base = 0,
    Drawer = 1,
    Chrome = 2,
    Modal = 3,
}

/// Declarative mouse click action registered during rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum UiHitAction {
    OpenSettings,
    OpenCli,
    WindowMinimize,
    WindowToggleMaximize,
    OpenQuitConfirm,
    ToggleSidebarSearch,
    OpenAddWorkspace,
    OpenSidebarFilterMenu,
    ClearSidebarFilter,
    ToggleAllWorkspaces,
    TopConfig(TopConfigItem),
    LeftBottomTab(LeftBottomTab),
    RightSidebarTab(RightSidebarTab),
    TokenStatsTab(TokenStatsTab),
    HeatmapPrevMonth,
    HeatmapNextMonth,
    FxInvert,
    FxRefresh,
    UploadFile,
    OpenModelPicker,
    ToggleExecMode,
    StopActiveTurn,
    BtwCopy,
    BtwExpand,
    BtwClose,
    ArchiveAddFolder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitEntry {
    pub rect: Rect,
    pub layer: HitLayer,
    pub action: UiHitAction,
}

/// Interactive click regions recorded on each render pass for mouse hit-testing.
#[derive(Debug, Default, Clone)]
pub struct HitZones {
    /// Declarative Z-order hit registry populated during render for unified mouse dispatch.
    pub registry: Vec<HitEntry>,
    pub settings_btn: Option<Rect>,
    pub cli_btn: Option<Rect>,
    pub minimize_btn: Option<Rect>,
    pub maximize_btn: Option<Rect>,
    pub quit_btn: Option<Rect>,
    pub sidebar_inner: Option<Rect>,
    pub sidebar_archive_header: Option<Rect>,
    pub sidebar_archive_add_folder_btn: Option<Rect>,
    pub sidebar_archive_list: Option<Rect>,
    pub sidebar_search_btn: Option<Rect>,
    pub add_workspace_btn: Option<Rect>,
    pub sidebar_filter_btn: Option<Rect>,
    pub sidebar_filter_clear_btn: Option<Rect>,
    pub sidebar_filter_show_all_btn: Option<Rect>,
    pub toggle_all_workspaces_btn: Option<Rect>,
    pub chat_inner: Option<Rect>,
    pub outline_inner: Option<Rect>,
    pub outline_scrollbar: Option<Rect>,
    pub right_panel_rect: Option<Rect>,
    pub right_outline_tab: Option<Rect>,
    pub right_files_tab: Option<Rect>,
    pub token_stats_panel_rect: Option<Rect>,
    pub token_stats_tab_btns: Vec<(Rect, TokenStatsTab)>,
    pub token_stats_scrollbar: Option<Rect>,
    pub heatmap_prev_month_btn: Option<Rect>,
    pub heatmap_next_month_btn: Option<Rect>,
    pub fx_invert_btn: Option<Rect>,
    pub fx_refresh_btn: Option<Rect>,
    pub files_inner: Option<Rect>,
    pub composer_rect: Option<Rect>,
    pub composer_editor_rect: Option<Rect>,
    pub composer_scroll_y: usize,
    pub slash_popup_area: Option<Rect>,
    pub slash_suggestion_rows: Vec<(Rect, usize)>,
    pub upload_file_btn: Option<Rect>,
    pub todo_panel_rect: Option<Rect>,
    pub left_bottom_todo_tab: Option<Rect>,
    pub left_bottom_fx_tab: Option<Rect>,
    pub left_bottom_schedules_tab: Option<Rect>,
    pub top_config_rules_row: Option<Rect>,
    pub top_config_skills_row: Option<Rect>,
    pub top_config_mcp_row: Option<Rect>,
    pub top_config_about_me_row: Option<Rect>,
    pub todo_list_inner: Option<Rect>,
    pub todo_scrollbar: Option<Rect>,
    /// Visual row hit zones inside the daily `TODO` list for left-click toggle & right-click delete.
    pub todo_row_hits: Vec<TodoVisualRowHit>,
    pub model_btn: Option<Rect>,
    pub mode_btn: Option<Rect>,
    pub stop_turn_btn: Option<Rect>,
    pub modal_confirm_btn: Option<Rect>,
    pub modal_cancel_btn: Option<Rect>,
    pub modal_primary_btn: Option<Rect>,
    pub modal_secondary_btn: Option<Rect>,
    pub modal_body_scrollbar: Option<Rect>,
    pub modal_left_pane_rect: Option<Rect>,
    pub modal_left_rows: Vec<(Rect, usize)>,
    pub modal_right_pane_rect: Option<Rect>,
    pub outline_edit_btn: Option<(Rect, usize)>,
    pub skills_tab_btns: Vec<(Rect, SkillsFilterTab)>,
    pub btw_drawer_rect: Option<Rect>,
    pub btw_drawer_scrollbar: Option<Rect>,
    pub btw_copy_btn: Option<Rect>,
    pub btw_expand_btn: Option<Rect>,
    pub btw_close_btn: Option<Rect>,
    pub center_modal_area: Option<Rect>,
    pub active_frosted_modal_rect: Option<Rect>,
    pub settings_tab_btns: Vec<(Rect, SettingsTab)>,
    pub settings_font_rows: Vec<(Rect, usize)>,
    pub settings_font_slider_track: Option<Rect>,
    pub settings_font_size_pills: Vec<(Rect, u16)>,
    pub settings_theme_rows: Vec<(Rect, usize)>,
    pub settings_help_tips_toggle: Option<Rect>,
    pub settings_update_agy_btn: Option<Rect>,
    pub model_family_rows_inner: Option<Rect>,
    pub model_family_scroll: usize,
    /// `(pill_rect, family_idx, tier_idx)` for one-click direct tier selection.
    pub model_tier_pills: Vec<(Rect, usize, usize)>,
    pub orch_planner_prev_btn: Option<Rect>,
    pub orch_planner_next_btn: Option<Rect>,
    pub orch_planner_tier_pills: Vec<(Rect, String)>,
    pub orch_executor_prev_btn: Option<Rect>,
    pub orch_executor_next_btn: Option<Rect>,
    pub orch_executor_tier_pills: Vec<(Rect, String)>,
    pub file_picker_area: Option<Rect>,
    pub file_picker_list_inner: Option<Rect>,
    pub context_menu_area: Option<Rect>,
    pub context_menu_items_inner: Option<Rect>,
    pub agent_question_tab_btns: Vec<(Rect, usize)>,
    pub agent_question_option_rows: Vec<(Rect, usize)>,
    /// `(rect, raw_text, toast_label)` for `[复制全文]` / `[复制代码]` clickable chat pills.
    pub chat_copy_buttons: Vec<(Rect, String, &'static str)>,
}

impl HitZones {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn register(&mut self, layer: HitLayer, rect: Rect, action: UiHitAction) {
        if rect.width > 0 && rect.height > 0 {
            self.registry.push(HitEntry {
                rect,
                layer,
                action,
            });
        }
    }

    /// Populates the declarative Z-order hit registry from the rendered layout zones.
    pub fn rebuild_registry(&mut self) {
        self.registry.clear();
        let static_entries: [(HitLayer, Option<Rect>, UiHitAction); 32] = [
            // Base layer: panel tabs & inline controls
            (
                HitLayer::Base,
                self.sidebar_search_btn,
                UiHitAction::ToggleSidebarSearch,
            ),
            (
                HitLayer::Base,
                self.add_workspace_btn,
                UiHitAction::OpenAddWorkspace,
            ),
            (
                HitLayer::Base,
                self.sidebar_filter_btn,
                UiHitAction::OpenSidebarFilterMenu,
            ),
            (
                HitLayer::Base,
                self.sidebar_filter_clear_btn,
                UiHitAction::ClearSidebarFilter,
            ),
            (
                HitLayer::Base,
                self.sidebar_filter_show_all_btn,
                UiHitAction::ClearSidebarFilter,
            ),
            (
                HitLayer::Base,
                self.toggle_all_workspaces_btn,
                UiHitAction::ToggleAllWorkspaces,
            ),
            (
                HitLayer::Base,
                self.left_bottom_todo_tab,
                UiHitAction::LeftBottomTab(LeftBottomTab::Todo),
            ),
            (
                HitLayer::Base,
                self.left_bottom_fx_tab,
                UiHitAction::LeftBottomTab(LeftBottomTab::FxRates),
            ),
            (
                HitLayer::Base,
                self.left_bottom_schedules_tab,
                UiHitAction::LeftBottomTab(LeftBottomTab::Schedules),
            ),
            (
                HitLayer::Base,
                self.top_config_rules_row,
                UiHitAction::TopConfig(TopConfigItem::Rules),
            ),
            (
                HitLayer::Base,
                self.top_config_skills_row,
                UiHitAction::TopConfig(TopConfigItem::Skills),
            ),
            (
                HitLayer::Base,
                self.top_config_mcp_row,
                UiHitAction::TopConfig(TopConfigItem::Mcp),
            ),
            (
                HitLayer::Base,
                self.top_config_about_me_row,
                UiHitAction::TopConfig(TopConfigItem::AboutMe),
            ),
            (
                HitLayer::Base,
                self.heatmap_prev_month_btn,
                UiHitAction::HeatmapPrevMonth,
            ),
            (
                HitLayer::Base,
                self.heatmap_next_month_btn,
                UiHitAction::HeatmapNextMonth,
            ),
            (
                HitLayer::Base,
                self.right_outline_tab,
                UiHitAction::RightSidebarTab(RightSidebarTab::Outline),
            ),
            (
                HitLayer::Base,
                self.right_files_tab,
                UiHitAction::RightSidebarTab(RightSidebarTab::Files),
            ),
            (
                HitLayer::Base,
                self.sidebar_archive_add_folder_btn,
                UiHitAction::ArchiveAddFolder,
            ),
            (HitLayer::Base, self.fx_invert_btn, UiHitAction::FxInvert),
            (HitLayer::Base, self.fx_refresh_btn, UiHitAction::FxRefresh),
            (HitLayer::Base, self.mode_btn, UiHitAction::ToggleExecMode),
            (HitLayer::Base, self.model_btn, UiHitAction::OpenModelPicker),
            (
                HitLayer::Base,
                self.upload_file_btn,
                UiHitAction::UploadFile,
            ),
            // Drawer layer: `/btw` floating drawer buttons
            (HitLayer::Drawer, self.btw_copy_btn, UiHitAction::BtwCopy),
            (
                HitLayer::Drawer,
                self.btw_expand_btn,
                UiHitAction::BtwExpand,
            ),
            (HitLayer::Drawer, self.btw_close_btn, UiHitAction::BtwClose),
            // Chrome layer: top bar window controls, settings gear, CLI & active-turn stop button
            (
                HitLayer::Chrome,
                self.stop_turn_btn,
                UiHitAction::StopActiveTurn,
            ),
            (HitLayer::Chrome, self.cli_btn, UiHitAction::OpenCli),
            (
                HitLayer::Chrome,
                self.settings_btn,
                UiHitAction::OpenSettings,
            ),
            (
                HitLayer::Chrome,
                self.minimize_btn,
                UiHitAction::WindowMinimize,
            ),
            (
                HitLayer::Chrome,
                self.maximize_btn,
                UiHitAction::WindowToggleMaximize,
            ),
            (
                HitLayer::Chrome,
                self.quit_btn,
                UiHitAction::OpenQuitConfirm,
            ),
        ];
        for (layer, rect, action) in static_entries {
            if let Some(r) = rect {
                self.register(layer, r, action);
            }
        }
        let token_tabs = self.token_stats_tab_btns.clone();
        for (r, tab) in token_tabs {
            self.register(HitLayer::Base, r, UiHitAction::TokenStatsTab(tab));
        }
    }

    /// Resolves the topmost registered action covering `(col, row)` using Z-order (`HitLayer`)
    /// with reverse registration order tie-breaking.
    pub fn hit_test(&self, col: u16, row: u16) -> Option<UiHitAction> {
        let mut best: Option<(HitLayer, usize, UiHitAction)> = None;
        for (idx, entry) in self.registry.iter().enumerate() {
            let r = entry.rect;
            if col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height {
                let replace = match best {
                    None => true,
                    Some((best_layer, best_idx, _)) => {
                        entry.layer > best_layer || (entry.layer == best_layer && idx > best_idx)
                    }
                };
                if replace {
                    best = Some((entry.layer, idx, entry.action));
                }
            }
        }
        best.map(|(_, _, action)| action)
    }

    pub fn hit_test_at_min_layer(
        &self,
        col: u16,
        row: u16,
        min_layer: HitLayer,
    ) -> Option<UiHitAction> {
        let mut best: Option<(HitLayer, usize, UiHitAction)> = None;
        for (idx, entry) in self.registry.iter().enumerate() {
            if entry.layer < min_layer {
                continue;
            }
            let r = entry.rect;
            if col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height {
                let replace = match best {
                    None => true,
                    Some((best_layer, best_idx, _)) => {
                        entry.layer > best_layer || (entry.layer == best_layer && idx > best_idx)
                    }
                };
                if replace {
                    best = Some((entry.layer, idx, entry.action));
                }
            }
        }
        best.map(|(_, _, action)| action)
    }
}

impl App {
    /// Dispatches a declarative `UiHitAction` resolved from `HitZones::hit_test`.
    pub fn dispatch_ui_hit_action(&mut self, action: UiHitAction, persist: bool) {
        match action {
            UiHitAction::OpenSettings => self.open_settings_modal(),
            UiHitAction::OpenCli => {
                self.chat_selection = None;
                let _ = self.open_active_session_in_cli(persist);
            }
            UiHitAction::WindowMinimize => self.trigger_window_minimize(persist),
            UiHitAction::WindowToggleMaximize => self.trigger_window_toggle_maximize(persist),
            UiHitAction::OpenQuitConfirm => self.open_quit_confirm(),
            UiHitAction::ToggleSidebarSearch => self.toggle_sidebar_search(),
            UiHitAction::OpenAddWorkspace => {
                self.sidebar_search_active = false;
                self.open_add_workspace_modal();
            }
            UiHitAction::OpenSidebarFilterMenu => {
                let (ax, ay) = self
                    .hits
                    .sidebar_filter_btn
                    .map(|r| (r.right().saturating_sub(21), r.y.saturating_add(1)))
                    .unwrap_or((16, 4));
                self.open_sidebar_filter_menu(ax, ay);
            }
            UiHitAction::ClearSidebarFilter => self.set_sidebar_filter(SidebarSessionFilter::All),
            UiHitAction::ToggleAllWorkspaces => {
                self.sidebar_search_active = false;
                self.toggle_all_workspaces_collapse();
            }
            UiHitAction::TopConfig(item) => {
                let _ = self.open_top_config_item(item, persist);
            }
            UiHitAction::LeftBottomTab(tab) => self.switch_left_bottom_tab(tab),
            UiHitAction::RightSidebarTab(tab) => self.switch_right_sidebar_tab(tab),
            UiHitAction::TokenStatsTab(tab) => self.switch_token_stats_tab(tab),
            UiHitAction::HeatmapPrevMonth => self.step_heatmap_month(-1),
            UiHitAction::HeatmapNextMonth => self.step_heatmap_month(1),
            UiHitAction::FxInvert => self.toggle_fx_inverted(),
            UiHitAction::FxRefresh => self.request_live_fx_refresh(true),
            UiHitAction::UploadFile => self.open_local_file_upload(persist),
            UiHitAction::OpenModelPicker => self.open_model_picker(),
            UiHitAction::ToggleExecMode => self.toggle_exec_mode(),
            UiHitAction::StopActiveTurn => {
                self.chat_selection = None;
                let _ = self.cancel_active_turn(true);
            }
            UiHitAction::BtwCopy => {
                let _ = self.copy_btw_answer(persist);
            }
            UiHitAction::BtwExpand => self.expand_btw_drawer(),
            UiHitAction::BtwClose => self.close_btw_drawer(),
            UiHitAction::ArchiveAddFolder => self.open_create_archive_folder_modal(None),
        }
    }
}
