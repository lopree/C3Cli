use crate::state::{
    App, LeftBottomTab, ModalState, RightSidebarTab, SettingsTab, SidebarSessionFilter,
    SkillsFilterTab, TodoVisualRowHit, TokenStatsTab, TopConfigItem,
};
use ratatui::layout::Rect;

/// Z-order layer for declarative hit-test resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HitLayer {
    Base = 0,
    Drawer = 1,
    Chrome = 2,
    Modal = 3,
}

/// Non-button geometric panel, scrollbar, drag, and overlay regions recorded during render.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelZone {
    PinnedInner,
    SidebarInner,
    SidebarArchiveHeader,
    SidebarArchiveList,
    ChatInner,
    OutlineInner,
    OutlineScrollbar,
    RightPanel,
    TokenStatsPanel,
    TokenStatsScrollbar,
    FilesInner,
    Composer,
    ComposerEditor,
    SlashPopup,
    TodoPanel,
    TodoListInner,
    TodoScrollbar,
    BtwDrawer,
    BtwScrollbar,
    CenterModal,
    ActiveFrostedModal,
    ModalBodyScrollbar,
    ModalLeftPane,
    ModalRightPane,
    SettingsFontSliderTrack,
    ModelFamilyRowsInner,
    FilePickerArea,
    FilePickerListInner,
    ContextMenuArea,
    ContextMenuItemsInner,
}

/// Declarative mouse click action registered directly during rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiHitAction {
    OpenSettings,
    ToggleGlobalPrivacy,
    OpenCli,
    WindowMinimize,
    WindowToggleMaximize,
    OpenQuitConfirm,
    ToggleSidebarSearch,
    OpenAddWorkspace,
    BrowseWorkspaceDir,
    OpenSidebarFilterMenu,
    ClearSidebarFilter,
    ToggleAllWorkspaces,
    TogglePinnedSection,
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
    OutlineEdit(usize),
    SlashSuggestion(usize),
    ModalConfirm,
    ModalCancel,
    ModalPrimary,
    ModalSecondary,
    ModalLeftRow(usize),
    SkillsTab(SkillsFilterTab),
    SettingsTab(SettingsTab),
    SettingsFontRow(usize),
    SettingsFontSize(u16),
    SettingsThemeRow(usize),
    SettingsToggleHelpTips,
    SettingsUpdateAgy,
    ModelTierPill(usize, usize),
    OrchRoleStep { is_planner: bool, delta: i8 },
    OrchTierPill(usize),
    AgentQuestionTab(usize),
    AgentQuestionOption(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitEntry {
    pub rect: Rect,
    pub layer: HitLayer,
    pub action: UiHitAction,
}

/// Interactive click and geometric regions recorded on each render pass (single-track, 7 fields).
#[derive(Debug, Default, Clone)]
pub struct HitZones {
    /// Declarative Z-order click registry populated directly during rendering.
    pub registry: Vec<HitEntry>,
    /// Named panel, scrollbar, drag, and modal bounding boxes.
    pub panels: Vec<(PanelZone, Rect)>,
    pub composer_scroll_y: usize,
    pub model_family_scroll: usize,
    /// Visual row hit zones inside the daily `TODO` list for left-click toggle & right-click delete.
    pub todo_row_hits: Vec<TodoVisualRowHit>,
    /// `(rect, raw_text, toast_label)` for `[复制全文]` / `[复制代码]` clickable chat pills.
    pub chat_copy_buttons: Vec<(Rect, String, &'static str)>,
    /// `(is_planner, full_model_name)` backing `UiHitAction::OrchTierPill(idx)`.
    pub orch_tier_targets: Vec<(bool, String)>,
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

    pub fn set_panel(&mut self, zone: PanelZone, rect: Rect) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        if let Some(slot) = self.panels.iter_mut().find(|(z, _)| *z == zone) {
            slot.1 = rect;
        } else {
            self.panels.push((zone, rect));
        }
    }

    pub fn panel(&self, zone: PanelZone) -> Option<Rect> {
        self.panels
            .iter()
            .rev()
            .find_map(|&(z, r)| (z == zone).then_some(r))
    }

    /// Returns the topmost registered rect for `action`, if rendered this frame.
    pub fn rect_for(&self, action: UiHitAction) -> Option<Rect> {
        self.registry
            .iter()
            .rev()
            .find_map(|e| (e.action == action).then_some(e.rect))
    }

    pub fn register_orch_tier_pill(&mut self, rect: Rect, is_planner: bool, full_model: String) {
        if rect.width > 0 && rect.height > 0 {
            let idx = self.orch_tier_targets.len();
            self.orch_tier_targets.push((is_planner, full_model));
            self.register(HitLayer::Modal, rect, UiHitAction::OrchTierPill(idx));
        }
    }

    #[cfg(test)]
    pub fn orch_tier_rect(&self, is_planner: bool, pred: impl Fn(&str) -> bool) -> Option<Rect> {
        self.orch_tier_targets
            .iter()
            .enumerate()
            .find_map(|(idx, (pl, m))| {
                (*pl == is_planner && pred(m))
                    .then(|| self.rect_for(UiHitAction::OrchTierPill(idx)))
                    .flatten()
            })
    }

    /// Resolves the topmost registered action covering `(col, row)` using Z-order (`HitLayer`)
    /// with reverse registration order tie-breaking.
    pub fn hit_test(&self, col: u16, row: u16) -> Option<UiHitAction> {
        self.hit_test_at_min_layer(col, row, HitLayer::Base)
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
    pub fn dispatch_ui_hit_action(&mut self, action: UiHitAction) {
        match action {
            UiHitAction::OpenSettings => self.open_settings_modal(),
            UiHitAction::ToggleGlobalPrivacy => self.toggle_global_privacy(),
            UiHitAction::OpenCli => {
                self.chat_selection = None;
                let _ = self.open_active_session_in_cli();
            }
            UiHitAction::WindowMinimize => self.trigger_window_minimize(),
            UiHitAction::WindowToggleMaximize => self.trigger_window_toggle_maximize(),
            UiHitAction::OpenQuitConfirm => self.open_quit_confirm(),
            UiHitAction::ToggleSidebarSearch => self.toggle_sidebar_search(),
            UiHitAction::OpenAddWorkspace => {
                self.sidebar_search_active = false;
                self.open_add_workspace_modal();
            }
            UiHitAction::BrowseWorkspaceDir => self.open_workspace_dir_browser(),
            UiHitAction::OpenSidebarFilterMenu => {
                let (ax, ay) = self
                    .hits
                    .rect_for(UiHitAction::OpenSidebarFilterMenu)
                    .map(|r| (r.right().saturating_sub(21), r.y.saturating_add(1)))
                    .unwrap_or((16, 4));
                self.open_sidebar_filter_menu(ax, ay);
            }
            UiHitAction::ClearSidebarFilter => self.set_sidebar_filter(SidebarSessionFilter::All),
            UiHitAction::ToggleAllWorkspaces => {
                self.sidebar_search_active = false;
                self.toggle_all_workspaces_collapse();
            }
            UiHitAction::TogglePinnedSection => self.toggle_pinned_section_collapse(),
            UiHitAction::TopConfig(item) => {
                let _ = self.open_top_config_item(item);
            }
            UiHitAction::LeftBottomTab(tab) => self.switch_left_bottom_tab(tab),
            UiHitAction::RightSidebarTab(tab) => self.switch_right_sidebar_tab(tab),
            UiHitAction::TokenStatsTab(tab) => self.switch_token_stats_tab(tab),
            UiHitAction::HeatmapPrevMonth => self.step_heatmap_month(-1),
            UiHitAction::HeatmapNextMonth => self.step_heatmap_month(1),
            UiHitAction::FxInvert => self.toggle_fx_inverted(),
            UiHitAction::FxRefresh => self.request_live_fx_refresh(true),
            UiHitAction::UploadFile => self.open_local_file_upload(),
            UiHitAction::OpenModelPicker => self.open_model_picker(),
            UiHitAction::ToggleExecMode => self.toggle_exec_mode(),
            UiHitAction::StopActiveTurn => {
                self.chat_selection = None;
                let _ = self.cancel_active_turn(true);
            }
            UiHitAction::BtwCopy => {
                let _ = self.copy_btw_answer();
            }
            UiHitAction::BtwExpand => self.expand_btw_drawer(),
            UiHitAction::BtwClose => self.close_btw_drawer(),
            UiHitAction::ArchiveAddFolder => self.open_create_archive_folder_modal(None),
            UiHitAction::OutlineEdit(turn_idx) => {
                let _ = self.open_edit_outline_modal(turn_idx);
            }
            UiHitAction::SlashSuggestion(idx) => {
                self.chat_selection = None;
                self.click_slash_suggestion(idx);
            }
            UiHitAction::ModalConfirm => match &self.modal {
                ModalState::Prompt(_) => {
                    let _ = self.confirm_prompt_modal();
                }
                ModalState::Confirm(_) => self.confirm_dialog(),
                ModalState::AgentQuestion { .. } => {
                    let _ = self.agent_question_confirm_or_advance();
                }
                _ => {}
            },
            UiHitAction::ModalCancel => match &self.modal {
                ModalState::Btw => self.close_btw_modal(),
                ModalState::AgentQuestion { .. } => self.agent_question_cancel(),
                _ => self.close_modal(),
            },
            UiHitAction::ModalPrimary => match &self.modal {
                ModalState::GlobalConfigDoc { .. } => {
                    let _ = self.open_global_config_doc_in_editor();
                }
                ModalState::SkillsCatalog { .. } => {
                    let _ = self.open_skills_dir_from_modal();
                }
                _ => {}
            },
            UiHitAction::ModalSecondary => match &self.modal {
                ModalState::GlobalConfigDoc { .. } => {
                    let _ = self.reload_global_config_doc();
                }
                ModalState::SkillsCatalog { .. } => {
                    let _ = self.reload_skills_catalog_modal();
                }
                _ => {}
            },
            UiHitAction::ModalLeftRow(idx) => match &self.modal {
                ModalState::GlobalConfigDoc { .. } => self.select_doc_outline_section(idx),
                ModalState::SkillsCatalog { .. } => self.select_skills_group(idx),
                _ => {}
            },
            UiHitAction::SkillsTab(tab) => self.switch_skills_filter_tab(tab),
            UiHitAction::SettingsTab(tab) => self.switch_settings_tab(tab),
            UiHitAction::SettingsFontRow(idx) => self.select_font_index(idx),
            UiHitAction::SettingsFontSize(sz) => self.select_font_size(sz),
            UiHitAction::SettingsThemeRow(idx) => self.select_theme_index(idx),
            UiHitAction::SettingsToggleHelpTips => self.toggle_help_tips(),
            UiHitAction::SettingsUpdateAgy => {
                let _ = self.trigger_agy_update();
            }
            UiHitAction::ModelTierPill(f_idx, t_idx) => {
                let ModalState::Settings { catalog, .. } = &self.modal else {
                    return;
                };
                let catalog = catalog.clone();
                let is_orch = catalog
                    .get(f_idx)
                    .is_some_and(|s| s.family.eq_ignore_ascii_case("Orchestrator"));
                if is_orch {
                    let variant = catalog[f_idx].tier_label(t_idx).to_string();
                    let chosen = catalog[f_idx].compose_name(t_idx);
                    if let ModalState::Settings {
                        family_idx,
                        tier_indices,
                        ..
                    } = &mut self.modal
                    {
                        *family_idx = f_idx;
                        if let Some(slot) = tier_indices.get_mut(f_idx) {
                            *slot = t_idx;
                        }
                    }
                    self.sync_orchestrator_planner_from_variant(&variant, &catalog);
                    self.apply_model(chosen);
                } else if let Some(chosen) = catalog.get(f_idx).map(|s| s.compose_name(t_idx)) {
                    self.apply_model(chosen.clone());
                    self.set_toast(2400, format!(" ✓ 模型已切换：{chosen} "));
                    self.close_modal();
                }
            }
            UiHitAction::OrchRoleStep { is_planner, delta } => {
                let ModalState::Settings { catalog, .. } = &self.modal else {
                    return;
                };
                let cat = catalog.clone();
                self.step_orchestrator_role_family(is_planner, delta as isize, &cat);
            }
            UiHitAction::OrchTierPill(idx) => {
                if let Some((is_planner, full_model)) =
                    self.hits.orch_tier_targets.get(idx).cloned()
                {
                    if is_planner {
                        self.set_orchestrator_planner_model(full_model);
                    } else {
                        self.set_orchestrator_executor_model(full_model);
                    }
                }
            }
            UiHitAction::AgentQuestionTab(q_idx) => self.agent_question_switch_tab(q_idx),
            UiHitAction::AgentQuestionOption(row_idx) => {
                self.agent_question_toggle_or_select_row(row_idx);
            }
        }
    }
}
