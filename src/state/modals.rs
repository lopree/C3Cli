use crate::markdown::parse_markdown_doc_sections;
use crate::sessions::{
    AgentQuestionAnswer, AskBridgeResponse, CategorizedSkillEntry, GLOBAL_RULES_TEMPLATE,
    HUMAN_PROFILE_TEMPLATE, IncomingAgentQuestion, ModelFamilySpec, SkillCategory,
    build_model_catalog, init_picker_selection, is_orchestrator_model,
    orchestrator_variant_to_planner_family, planner_family_to_orchestrator_variant,
    save_default_model, save_orchestrator_config, save_session_models, save_ui_settings,
    split_model_and_tier,
};
use crate::state::{
    App, ConfirmKind, InputBuffer, ModalState, PendingAgentQuestion, PopupMenuKind, PromptKind,
    SettingsTab, SidebarSessionFilter, SkillsFilterTab, TopConfigItem, compute_skill_repo_groups,
    launch_file_manager_detached,
};
use crate::theme::{FONT_OPTIONS, FONT_SIZE_OPTIONS, ThemePreset};
use ratatui::layout::Rect;
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

impl App {
    /// Confirms item `idx` of the currently open `ModalState::PopupMenu`.
    pub fn confirm_popup_menu_index(&mut self, idx: usize, persist: bool) {
        let ModalState::PopupMenu(menu) = std::mem::replace(&mut self.modal, ModalState::None)
        else {
            return;
        };
        let anchor = (menu.anchor_x, menu.anchor_y);
        match menu.kind {
            PopupMenuKind::Workspace {
                workspace, items, ..
            } => {
                if let Some(act) = items.get(idx).copied() {
                    self.execute_workspace_menu_action(&workspace, act, persist);
                }
            }
            PopupMenuKind::SidebarFilter => {
                let filter = SidebarSessionFilter::ALL_ITEMS
                    .get(idx)
                    .copied()
                    .unwrap_or_default();
                self.set_sidebar_filter(filter);
            }
            PopupMenuKind::Session {
                session_id,
                session_title,
                items,
            } => {
                if let Some(act) = items.get(idx).copied() {
                    self.execute_session_menu_action(
                        session_id,
                        session_title,
                        act,
                        anchor,
                        persist,
                    );
                }
            }
            PopupMenuKind::ArchiveHeader { items } => {
                if let Some(act) = items.get(idx).copied() {
                    self.execute_archive_header_menu_action(act);
                }
            }
            PopupMenuKind::ArchiveFolder { folder_name, items } => {
                if let Some(act) = items.get(idx).copied() {
                    self.execute_archive_folder_menu_action(folder_name, act, persist);
                }
            }
            PopupMenuKind::MoveArchiveSession { session_id, items } => {
                if let Some(target) = items.get(idx).cloned() {
                    self.execute_move_archive_session_target(session_id, target, persist);
                }
            }
            PopupMenuKind::RightFile {
                file_idx, items, ..
            } => {
                if let Some(act) = items.get(idx).copied() {
                    let _ = self.execute_right_file_menu_action(file_idx, act, persist);
                }
            }
            PopupMenuKind::Todo { todo_id, items, .. } => {
                if let Some(act) = items.get(idx).copied() {
                    self.execute_todo_menu_action(todo_id, act, persist);
                }
            }
            PopupMenuKind::Composer { items } => {
                if let Some(act) = items.get(idx).copied() {
                    self.execute_composer_menu_action(act, persist);
                }
            }
            PopupMenuKind::Outline {
                turn_idx, items, ..
            } => {
                if let Some(act) = items.get(idx).copied() {
                    self.execute_outline_menu_action(turn_idx, act, persist);
                }
            }
        }
    }

    pub fn confirm_popup_menu(&mut self, persist: bool) {
        if let ModalState::PopupMenu(menu) = &self.modal {
            let idx = menu.selected;
            self.confirm_popup_menu_index(idx, persist);
        }
    }

    pub fn confirm_prompt_modal(&mut self, persist: bool) -> bool {
        let kind_tag = match &self.modal {
            ModalState::Prompt(p) => match &p.kind {
                PromptKind::RenameSession { .. } => 0,
                PromptKind::AddWorkspace => 1,
                PromptKind::CreateArchiveFolder { .. } => 2,
                PromptKind::RenameArchiveFolder { .. } => 3,
                PromptKind::RenameArtifact { .. } => 4,
                PromptKind::EditOutlineItem { .. } => 5,
            },
            _ => return false,
        };
        match kind_tag {
            0 => {
                self.confirm_rename_modal();
                true
            }
            1 => self.confirm_add_workspace_modal(persist),
            2 => self.confirm_create_archive_folder_modal(persist),
            3 => self.confirm_rename_archive_folder_modal(persist),
            4 => self.confirm_rename_artifact_modal(persist),
            5 => self.confirm_edit_outline_modal(persist),
            _ => false,
        }
    }

    pub fn confirm_dialog(&mut self, persist: bool) {
        let is_quit = matches!(self.modal, ModalState::Confirm(ConfirmKind::Quit));
        if is_quit {
            self.should_quit = true;
        } else {
            self.confirm_delete_modal(persist);
        }
    }

    pub(crate) fn resolve_global_config_dir(&self, persist: bool) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(dir) = &self.config_dir_override {
            return Some(dir.clone());
        }
        if persist {
            crate::sessions::antigravity_config_dir()
        } else {
            None
        }
    }

    pub(crate) fn load_categorized_skills_for_modal(
        &self,
        persist: bool,
    ) -> Result<(PathBuf, Vec<CategorizedSkillEntry>), String> {
        #[cfg(test)]
        if self.config_dir_override.is_some() || self.builtin_skills_dir_override.is_some() {
            let third_party_dir = match &self.config_dir_override {
                Some(cfg) => Some(
                    crate::sessions::ensure_global_skills_dir_in_dir(cfg)
                        .map_err(|e| e.to_string())?,
                ),
                None => None,
            };
            let ws_dirs = crate::sessions::workspace_skill_dirs(&self.workspace_path);
            let entries = crate::sessions::discover_categorized_skills_from_roots(
                self.builtin_skills_dir_override.as_deref(),
                third_party_dir.as_deref(),
                &ws_dirs,
            );
            let skills_dir =
                third_party_dir.unwrap_or_else(|| PathBuf::from("~/.gemini/config/skills"));
            return Ok((skills_dir, entries));
        }

        if persist {
            let Some(cfg_dir) = crate::sessions::antigravity_config_dir() else {
                return Err("未能定位 ~/.gemini/config 目录".into());
            };
            let skills_dir = crate::sessions::ensure_global_skills_dir_in_dir(&cfg_dir)
                .map_err(|e| e.to_string())?;
            let entries = crate::sessions::discover_categorized_skills(&self.workspace_path);
            return Ok((skills_dir, entries));
        }

        let skills_dir = PathBuf::from("~/.gemini/config/skills");
        let entries = if !self.categorized_skills.is_empty() {
            self.categorized_skills.clone()
        } else {
            self.installed_skills
                .iter()
                .map(|sk| CategorizedSkillEntry {
                    name: sk.name.clone(),
                    description: sk.description.clone(),
                    category: SkillCategory::ThirdParty,
                    is_symlink: false,
                    source_hint: None,
                    repo_group: "本地自定义 / 独立技能".to_string(),
                    skill_path: skills_dir.join(&sk.name),
                })
                .collect()
        };
        Ok((skills_dir, entries))
    }

    pub fn open_top_config_item(&mut self, item: TopConfigItem, persist: bool) -> bool {
        self.chat_selection = None;
        self.modal_scrollbar_dragging = false;

        match item {
            TopConfigItem::Rules | TopConfigItem::AboutMe => {
                let is_rules = matches!(item, TopConfigItem::Rules);
                let title = if is_rules {
                    " 全局规则 · GEMINI.md ".to_string()
                } else {
                    " About Me · HUMAN.md ".to_string()
                };
                let (file_path, content) =
                    if let Some(cfg_dir) = self.resolve_global_config_dir(persist) {
                        let ensured = if is_rules {
                            crate::sessions::ensure_global_rules_in_dir(&cfg_dir)
                        } else {
                            crate::sessions::ensure_human_profile_in_dir(&cfg_dir)
                        };
                        match ensured.and_then(|p| std::fs::read_to_string(&p).map(|c| (p, c))) {
                            Ok(pair) => pair,
                            Err(e) => {
                                self.copy_toast = Some((
                                    Instant::now() + Duration::from_millis(2600),
                                    format!(" ⚠ 读取配置失败：{e} "),
                                ));
                                return false;
                            }
                        }
                    } else if is_rules {
                        (
                            PathBuf::from("~/.gemini/config/GEMINI.md"),
                            GLOBAL_RULES_TEMPLATE.to_string(),
                        )
                    } else {
                        (
                            PathBuf::from("~/.gemini/config/HUMAN.md"),
                            HUMAN_PROFILE_TEMPLATE.to_string(),
                        )
                    };
                let sections = parse_markdown_doc_sections(&content);
                self.modal = ModalState::GlobalConfigDoc {
                    item,
                    title,
                    file_path,
                    content,
                    sections,
                    selected_section: 0,
                    outline_scroll: 0,
                    scroll: 0,
                    max_scroll: 0,
                };
                true
            }
            TopConfigItem::Skills => {
                let (skills_dir, entries) = match self.load_categorized_skills_for_modal(persist) {
                    Ok(res) => res,
                    Err(e) => {
                        self.copy_toast = Some((
                            Instant::now() + Duration::from_millis(2600),
                            format!(" ⚠ 加载技能目录失败：{e} "),
                        ));
                        return false;
                    }
                };
                if persist {
                    self.categorized_skills = entries.clone();
                }
                self.modal = ModalState::SkillsCatalog {
                    skills_dir,
                    entries,
                    active_tab: SkillsFilterTab::All,
                    selected_group: 0,
                    group_scroll: 0,
                    scroll: 0,
                    max_scroll: 0,
                };
                true
            }
            TopConfigItem::Mcp => {
                self.open_mcp_placeholder();
                true
            }
        }
    }

    /// Opens the source `.md` file (`GEMINI.md` / `HUMAN.md`) in the external editor from the preview modal.
    pub fn open_global_config_doc_in_editor(&mut self, spawn_os: bool) -> bool {
        let ModalState::GlobalConfigDoc {
            item, file_path, ..
        } = &self.modal
        else {
            return false;
        };
        let item = *item;
        let path_str = file_path.to_str().map(str::to_string);
        if spawn_os && let Some(s) = path_str {
            launch_file_manager_detached(&s);
        }
        let toast = match item {
            TopConfigItem::Rules => " ✓ 已打开源文件编辑：GEMINI.md ",
            TopConfigItem::AboutMe => " ✓ 已打开源文件编辑：HUMAN.md ",
            TopConfigItem::Skills | TopConfigItem::Mcp => " ✓ 已打开源文件编辑 ",
        };
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            toast.to_string(),
        ));
        true
    }

    /// Reloads the Markdown content inside an open `GlobalConfigDoc` modal from disk.
    pub fn reload_global_config_doc(&mut self, persist: bool) -> bool {
        #[allow(unused_mut)]
        let mut can_read_disk = persist;
        #[cfg(test)]
        if self.config_dir_override.is_some() {
            can_read_disk = true;
        }
        let ModalState::GlobalConfigDoc {
            file_path,
            content,
            sections,
            selected_section,
            scroll,
            ..
        } = &mut self.modal
        else {
            return false;
        };
        if can_read_disk {
            match std::fs::read_to_string(&*file_path) {
                Ok(fresh) => {
                    *content = fresh;
                    *sections = parse_markdown_doc_sections(content);
                    if sections.is_empty() {
                        *selected_section = 0;
                    } else if *selected_section >= sections.len() {
                        *selected_section = sections.len() - 1;
                    }
                    *scroll = 0;
                }
                Err(e) => {
                    self.copy_toast = Some((
                        Instant::now() + Duration::from_millis(2600),
                        format!(" ⚠ 刷新失败：{e} "),
                    ));
                    return false;
                }
            }
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2000),
            " ✓ 已刷新文件内容 ".into(),
        ));
        true
    }

    /// Opens `~/.gemini/config/skills` in the system file manager from the `技能列表` modal.
    pub fn open_skills_dir_from_modal(&mut self, spawn_os: bool) -> bool {
        let ModalState::SkillsCatalog { skills_dir, .. } = &self.modal else {
            return false;
        };
        let dir = skills_dir.clone();
        if spawn_os {
            let _ = std::fs::create_dir_all(&dir);
            if let Some(s) = dir.to_str() {
                launch_file_manager_detached(s);
            }
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            " ✓ 已打开技能目录：skills ".into(),
        ));
        true
    }

    /// Refreshes the categorized skills list inside an open `SkillsCatalog` modal.
    pub fn reload_skills_catalog_modal(&mut self, persist: bool) -> bool {
        let (skills_dir, fresh_entries) = match self.load_categorized_skills_for_modal(persist) {
            Ok(res) => res,
            Err(e) => {
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2600),
                    format!(" ⚠ 刷新技能列表失败：{e} "),
                ));
                return false;
            }
        };
        if persist {
            self.categorized_skills = fresh_entries.clone();
            self.installed_skills =
                crate::sessions::discover_installed_skills(&self.workspace_path);
        }
        if let ModalState::SkillsCatalog {
            skills_dir: cur_dir,
            entries,
            selected_group,
            group_scroll,
            scroll,
            ..
        } = &mut self.modal
        {
            *cur_dir = skills_dir;
            *entries = fresh_entries;
            *selected_group = 0;
            *group_scroll = 0;
            *scroll = 0;
        } else {
            return false;
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2000),
            " ✓ 已刷新技能列表 ".into(),
        ));
        true
    }

    pub fn switch_skills_filter_tab(&mut self, tab: SkillsFilterTab) {
        if let ModalState::SkillsCatalog {
            active_tab,
            selected_group,
            group_scroll,
            scroll,
            ..
        } = &mut self.modal
            && *active_tab != tab
        {
            *active_tab = tab;
            *selected_group = 0;
            *group_scroll = 0;
            *scroll = 0;
        }
    }

    pub fn step_skills_filter_tab(&mut self, delta: isize) {
        if let ModalState::SkillsCatalog {
            active_tab,
            selected_group,
            group_scroll,
            scroll,
            ..
        } = &mut self.modal
        {
            let count = SkillsFilterTab::ALL.len() as isize;
            let next_idx = (active_tab.index() as isize + delta).rem_euclid(count) as usize;
            *active_tab = SkillsFilterTab::from_index(next_idx);
            *selected_group = 0;
            *group_scroll = 0;
            *scroll = 0;
        }
    }

    pub fn select_doc_outline_section(&mut self, idx: usize) {
        if let ModalState::GlobalConfigDoc {
            sections,
            selected_section,
            scroll,
            ..
        } = &mut self.modal
            && idx < sections.len()
        {
            *selected_section = idx;
            *scroll = 0;
        }
    }

    pub fn step_doc_outline_section(&mut self, delta: isize) {
        if let ModalState::GlobalConfigDoc {
            sections,
            selected_section,
            scroll,
            ..
        } = &mut self.modal
            && !sections.is_empty()
        {
            let n = sections.len() as isize;
            *selected_section = (*selected_section as isize + delta).clamp(0, n - 1) as usize;
            *scroll = 0;
        }
    }

    pub fn select_skills_group(&mut self, idx: usize) {
        if let ModalState::SkillsCatalog {
            entries,
            active_tab,
            selected_group,
            scroll,
            ..
        } = &mut self.modal
        {
            let groups = compute_skill_repo_groups(entries, *active_tab);
            if idx < groups.len() {
                *selected_group = idx;
                *scroll = 0;
            }
        }
    }

    pub fn step_skills_group(&mut self, delta: isize) {
        if let ModalState::SkillsCatalog {
            entries,
            active_tab,
            selected_group,
            scroll,
            ..
        } = &mut self.modal
        {
            let groups = compute_skill_repo_groups(entries, *active_tab);
            if !groups.is_empty() {
                let n = groups.len() as isize;
                *selected_group = (*selected_group as isize + delta).clamp(0, n - 1) as usize;
                *scroll = 0;
            }
        }
    }

    pub fn modal_has_right_overflow(&self) -> bool {
        match &self.modal {
            ModalState::GlobalConfigDoc { max_scroll, .. }
            | ModalState::SkillsCatalog { max_scroll, .. } => *max_scroll > 0,
            _ => false,
        }
    }

    pub fn scroll_active_modal(&mut self, delta: isize) {
        let (scroll, max_scroll) = match &mut self.modal {
            ModalState::GlobalConfigDoc {
                scroll, max_scroll, ..
            }
            | ModalState::SkillsCatalog {
                scroll, max_scroll, ..
            } => (scroll, *max_scroll),
            _ => return,
        };
        if delta < 0 {
            *scroll = scroll.saturating_sub(delta.unsigned_abs() as u16);
        } else {
            *scroll = scroll.saturating_add(delta as u16).min(max_scroll);
        }
    }

    pub fn jump_active_modal_scroll(&mut self, to_bottom: bool) {
        if let ModalState::GlobalConfigDoc {
            scroll, max_scroll, ..
        }
        | ModalState::SkillsCatalog {
            scroll, max_scroll, ..
        } = &mut self.modal
        {
            *scroll = if to_bottom { *max_scroll } else { 0 };
        }
    }

    pub fn set_active_modal_scroll_from_scrollbar(&mut self, sb_rect: Rect, mouse_y: u16) {
        let (scroll, max_scroll) = match &mut self.modal {
            ModalState::GlobalConfigDoc {
                scroll, max_scroll, ..
            }
            | ModalState::SkillsCatalog {
                scroll, max_scroll, ..
            } => (scroll, *max_scroll as usize),
            _ => return,
        };
        if max_scroll == 0 || sb_rect.height <= 1 {
            *scroll = 0;
        } else {
            let rel = mouse_y.saturating_sub(sb_rect.y).min(sb_rect.height - 1) as usize;
            let denom = (sb_rect.height - 1) as usize;
            *scroll = ((rel * max_scroll + denom / 2) / denom).min(u16::MAX as usize) as u16;
        }
    }

    pub fn font_option_index(&self) -> usize {
        FONT_OPTIONS
            .iter()
            .position(|opt| {
                opt.family
                    .eq_ignore_ascii_case(&self.ui_settings.font_family)
            })
            .unwrap_or(0)
    }

    /// Open unified Settings directly on a chosen sub-tab.
    pub fn open_settings_tab(&mut self, tab: SettingsTab) {
        self.chat_selection = None;
        self.font_slider_dragging = false;
        let catalog = build_model_catalog(&self.model_name, &self.default_model);
        let (family_idx, tier_indices) = init_picker_selection(&catalog, &self.model_name);
        let font_cursor = self.font_option_index();
        let theme_cursor = self.ui_settings.theme_preset.index();
        self.modal = ModalState::Settings {
            tab,
            font_cursor,
            theme_cursor,
            help_scroll: 0,
            catalog,
            family_idx,
            tier_indices,
        };
    }

    /// Open unified Settings restoring the last non-shortcut Settings tab.
    pub fn open_settings_modal(&mut self) {
        self.open_settings_tab(self.last_settings_tab);
    }

    /// Open unified Settings directly on the `模型切换` sub-page.
    pub fn open_model_picker(&mut self) {
        self.open_settings_tab(SettingsTab::Model);
    }

    /// Open unified Settings directly on the `Help 提醒` sub-page.
    pub fn open_help_modal(&mut self) {
        self.last_settings_tab = SettingsTab::Help;
        self.open_settings_tab(SettingsTab::Help);
    }

    pub fn switch_settings_tab(&mut self, next_tab: SettingsTab) {
        self.last_settings_tab = next_tab;
        self.font_slider_dragging = false;
        if let ModalState::Settings { tab, .. } = &mut self.modal {
            *tab = next_tab;
        } else {
            self.open_settings_tab(next_tab);
        }
    }

    pub fn step_settings_tab(&mut self, delta: isize) {
        if let ModalState::Settings { tab, .. } = &self.modal {
            let len = SettingsTab::ALL.len() as isize;
            let next_idx = (tab.index() as isize + delta).rem_euclid(len) as usize;
            let next_tab = SettingsTab::from_index(next_idx);
            self.switch_settings_tab(next_tab);
        }
    }

    pub fn select_theme_index(&mut self, idx: usize, persist: bool) {
        let clamped = idx.min(ThemePreset::ALL.len().saturating_sub(1));
        let preset = ThemePreset::from_index(clamped);
        self.ui_settings.theme_preset = preset;
        self.theme = preset.theme();
        self.invalidate_chat_cache();
        if let ModalState::Settings { theme_cursor, .. } = &mut self.modal {
            *theme_cursor = clamped;
        }
        if persist {
            let _ = save_ui_settings(&self.ui_settings);
            self.sync_ui_settings_to_host();
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            format!(" ✓ 主题：{} ", preset.name()),
        ));
    }

    pub fn step_settings_theme(&mut self, delta: isize, persist: bool) {
        let cur = if let ModalState::Settings { theme_cursor, .. } = &self.modal {
            *theme_cursor
        } else {
            self.ui_settings.theme_preset.index()
        };
        let max_idx = ThemePreset::ALL.len().saturating_sub(1) as isize;
        let next = (cur as isize + delta).clamp(0, max_idx) as usize;
        self.select_theme_index(next, persist);
    }

    pub fn select_font_index(&mut self, idx: usize, persist: bool) {
        let clamped = idx.min(FONT_OPTIONS.len().saturating_sub(1));
        let opt = FONT_OPTIONS[clamped];
        self.ui_settings.font_family = opt.family.to_string();
        if let ModalState::Settings { font_cursor, .. } = &mut self.modal {
            *font_cursor = clamped;
        }
        if persist {
            let _ = save_ui_settings(&self.ui_settings);
            self.sync_ui_settings_to_host();
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            format!(" ✓ 字体：{} ({}pt) ", opt.label, self.ui_settings.font_size),
        ));
    }

    pub fn step_settings_font_family(&mut self, delta: isize, persist: bool) {
        let cur = if let ModalState::Settings { font_cursor, .. } = &self.modal {
            *font_cursor
        } else {
            self.font_option_index()
        };
        let max_idx = FONT_OPTIONS.len().saturating_sub(1) as isize;
        let next = (cur as isize + delta).clamp(0, max_idx) as usize;
        self.select_font_index(next, persist);
    }

    pub fn select_font_size(&mut self, size_pt: u16, persist: bool) {
        let clamped = size_pt.clamp(8, 20);
        self.ui_settings.font_size = clamped;
        if persist {
            let _ = save_ui_settings(&self.ui_settings);
            self.sync_ui_settings_to_host();
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            format!(" ✓ 字号：{}pt ", clamped),
        ));
    }

    pub fn step_settings_font_size(&mut self, delta: isize, persist: bool) {
        let cur_idx = FONT_SIZE_OPTIONS
            .iter()
            .position(|&s| s == self.ui_settings.font_size)
            .unwrap_or(1);
        let max_idx = FONT_SIZE_OPTIONS.len().saturating_sub(1) as isize;
        let next_idx = (cur_idx as isize + delta).clamp(0, max_idx) as usize;
        self.select_font_size(FONT_SIZE_OPTIONS[next_idx], persist);
    }

    pub fn set_font_size_from_slider_x(&mut self, track: Rect, mouse_x: u16, persist: bool) {
        if track.width == 0 || FONT_SIZE_OPTIONS.is_empty() {
            return;
        }
        let rel = mouse_x
            .saturating_sub(track.x)
            .min(track.width.saturating_sub(1)) as usize;
        let denom = track.width.saturating_sub(1).max(1) as usize;
        let last = FONT_SIZE_OPTIONS.len() - 1;
        let idx = (rel * last + denom / 2) / denom;
        let target_sz = FONT_SIZE_OPTIONS[idx.min(last)];
        if self.ui_settings.font_size != target_sz {
            self.select_font_size(target_sz, persist);
        }
    }

    pub fn toggle_help_tips(&mut self, persist: bool) {
        self.ui_settings.show_help_tips = !self.ui_settings.show_help_tips;
        if persist {
            let _ = save_ui_settings(&self.ui_settings);
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            if self.ui_settings.show_help_tips {
                " ✓ 已开启等待区思考摘要 ".into()
            } else {
                " ✓ 已关闭等待区思考摘要 ".into()
            },
        ));
    }

    pub fn step_model_picker_family(&mut self, delta: isize) {
        if let ModalState::Settings {
            catalog,
            family_idx,
            ..
        } = &mut self.modal
        {
            if catalog.is_empty() {
                return;
            }
            let next = (*family_idx as isize + delta).clamp(0, catalog.len() as isize - 1) as usize;
            *family_idx = next;
        }
    }

    pub fn step_model_picker_tier(&mut self, delta: isize, wrap: bool) {
        let mut orch_variant_sync: Option<(String, Vec<ModelFamilySpec>)> = None;
        if let ModalState::Settings {
            catalog,
            family_idx,
            tier_indices,
            ..
        } = &mut self.modal
            && let Some(spec) = catalog.get(*family_idx)
            && spec.tiers.len() > 1
            && let Some(t_idx) = tier_indices.get_mut(*family_idx)
        {
            let len = spec.tiers.len() as isize;
            let raw = *t_idx as isize + delta;
            *t_idx = if wrap {
                raw.rem_euclid(len) as usize
            } else {
                raw.clamp(0, len - 1) as usize
            };
            if spec.family.eq_ignore_ascii_case("Orchestrator") {
                orch_variant_sync = Some((spec.tier_label(*t_idx).to_string(), catalog.clone()));
            }
        }
        if let Some((variant, cat)) = orch_variant_sync {
            self.sync_orchestrator_planner_from_variant(&variant, &cat, false);
        }
    }

    pub fn sync_orchestrator_planner_from_variant(
        &mut self,
        variant: &str,
        catalog: &[ModelFamilySpec],
        persist: bool,
    ) {
        let target_fam = orchestrator_variant_to_planner_family(variant);
        let (_, cur_tier_opt) = split_model_and_tier(&self.orchestrator_config.planner);
        let composed = if let Some(spec) = catalog
            .iter()
            .find(|s| s.family.eq_ignore_ascii_case(target_fam))
        {
            let t_idx = cur_tier_opt
                .and_then(|t| spec.tiers.iter().position(|x| x.eq_ignore_ascii_case(t)))
                .unwrap_or(spec.default_tier_idx);
            spec.compose_name(t_idx)
        } else {
            let tier = cur_tier_opt.unwrap_or("High");
            format!("{target_fam} ({tier})")
        };
        self.orchestrator_config.planner = composed;
        if persist {
            let _ = save_orchestrator_config(&self.orchestrator_config);
        }
    }

    pub fn set_orchestrator_planner_model(&mut self, full_model: String, persist: bool) {
        let trimmed = full_model.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.orchestrator_config.planner = trimmed.clone();
        let (fam, _) = split_model_and_tier(&trimmed);
        if let Some(variant) = planner_family_to_orchestrator_variant(fam) {
            let orch_label = format!("Orchestrator ({variant})");
            self.apply_model(orch_label, persist);
            if let ModalState::Settings {
                catalog,
                family_idx,
                tier_indices,
                ..
            } = &mut self.modal
                && let Some(f_idx) = catalog
                    .iter()
                    .position(|s| s.family.eq_ignore_ascii_case("Orchestrator"))
            {
                *family_idx = f_idx;
                if let Some(t_idx) = catalog[f_idx]
                    .tiers
                    .iter()
                    .position(|t| t.eq_ignore_ascii_case(variant))
                    && let Some(slot) = tier_indices.get_mut(f_idx)
                {
                    *slot = t_idx;
                }
            }
        } else if !is_orchestrator_model(&self.model_name) {
            self.apply_model("Orchestrator (Carbon)".into(), persist);
        }
        if persist {
            let _ = save_orchestrator_config(&self.orchestrator_config);
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            format!(" ✓ Orchestrator 规划：{trimmed} "),
        ));
    }

    pub fn set_orchestrator_executor_model(&mut self, full_model: String, persist: bool) {
        let trimmed = full_model.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.orchestrator_config.executor = trimmed.clone();
        if !is_orchestrator_model(&self.model_name) {
            let (pfam, _) = split_model_and_tier(&self.orchestrator_config.planner);
            let variant = planner_family_to_orchestrator_variant(pfam).unwrap_or("Carbon");
            self.apply_model(format!("Orchestrator ({variant})"), persist);
        }
        if persist {
            let _ = save_orchestrator_config(&self.orchestrator_config);
        }
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2400),
            format!(" ✓ Orchestrator 执行：{trimmed} "),
        ));
    }

    pub fn step_orchestrator_role_family(
        &mut self,
        is_planner: bool,
        delta: isize,
        catalog: &[ModelFamilySpec],
        persist: bool,
    ) {
        let candidates: Vec<&ModelFamilySpec> = catalog
            .iter()
            .filter(|s| !s.family.eq_ignore_ascii_case("Orchestrator"))
            .collect();
        if candidates.is_empty() {
            return;
        }
        let cur_model = if is_planner {
            self.orchestrator_config.planner.as_str()
        } else {
            self.orchestrator_config.executor.as_str()
        };
        let (cur_fam, cur_tier) = split_model_and_tier(cur_model);
        let cur_idx = candidates
            .iter()
            .position(|s| s.family.eq_ignore_ascii_case(cur_fam))
            .unwrap_or(0);
        let next_idx = (cur_idx as isize + delta).rem_euclid(candidates.len() as isize) as usize;
        let next_spec = candidates[next_idx];
        let t_idx = cur_tier
            .and_then(|t| {
                next_spec
                    .tiers
                    .iter()
                    .position(|x| x.eq_ignore_ascii_case(t))
            })
            .unwrap_or(next_spec.default_tier_idx);
        let composed = next_spec.compose_name(t_idx);
        if is_planner {
            self.set_orchestrator_planner_model(composed, persist);
        } else {
            self.set_orchestrator_executor_model(composed, persist);
        }
    }

    pub fn confirm_model_picker(&mut self, persist: bool) {
        let chosen = if let ModalState::Settings {
            catalog,
            family_idx,
            tier_indices,
            ..
        } = &self.modal
        {
            catalog.get(*family_idx).map(|spec| {
                let t_idx = tier_indices.get(*family_idx).copied().unwrap_or(0);
                spec.compose_name(t_idx)
            })
        } else {
            None
        };
        if let Some(model_str) = chosen {
            if is_orchestrator_model(&model_str) && persist {
                let _ = save_orchestrator_config(&self.orchestrator_config);
            }
            self.apply_model(model_str, persist);
            self.close_modal();
        }
    }

    pub fn apply_model(&mut self, new_model: String, persist: bool) {
        let trimmed = new_model.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        self.model_name = trimmed.clone();
        self.default_model = trimmed.clone();
        if let Some(sid) = self.active_session().map(|s| s.id.clone()) {
            self.session_models.insert(sid, trimmed.clone());
            if persist {
                let _ = save_session_models(&self.session_models);
            }
        }
        if persist {
            let _ = save_default_model(&trimmed);
        }
    }

    pub fn close_modal(&mut self) {
        self.font_slider_dragging = false;
        self.modal_scrollbar_dragging = false;
        self.modal = ModalState::None;
    }

    pub fn open_mcp_placeholder(&mut self) {
        self.chat_selection = None;
        self.modal = ModalState::McpPlaceholder;
    }

    pub fn open_quit_confirm(&mut self) {
        self.chat_selection = None;
        self.modal = ModalState::Confirm(ConfirmKind::Quit);
    }

    pub fn attach_ask_question_rx(&mut self, rx: Receiver<IncomingAgentQuestion>) {
        self.ask_question_rx = Some(rx);
    }

    pub fn pending_question_key_for_session(&self, session_id: &str) -> Option<String> {
        if self
            .pending_agent_questions
            .get(session_id)
            .is_some_and(|q| !q.is_empty())
        {
            return Some(session_id.to_string());
        }
        self.pending_agent_questions
            .iter()
            .find(|(_, queue)| {
                queue
                    .iter()
                    .any(|pq| pq.session_id == session_id || pq.conversation_id == session_id)
            })
            .map(|(k, _)| k.clone())
    }

    pub fn pending_question_count_for_session(&self, session_key: &str) -> usize {
        self.pending_agent_questions
            .get(session_key)
            .map_or(0, VecDeque::len)
    }

    pub fn has_pending_question_for_session(&self, session_id: &str) -> bool {
        self.pending_question_key_for_session(session_id).is_some()
    }

    pub fn cancel_pending_question_for_session(&mut self, session_id: &str) {
        if let Some(key) = self.pending_question_key_for_session(session_id)
            && let Some(mut queue) = self.pending_agent_questions.remove(&key)
        {
            while let Some(mut pq) = queue.pop_front() {
                if let Some(tx) = pq.reply_tx.take() {
                    let _ = tx.send(AskBridgeResponse {
                        cancelled: true,
                        answers: Vec::new(),
                    });
                }
            }
            if let ModalState::AgentQuestion { session_key } = &self.modal
                && *session_key == key
            {
                self.modal = ModalState::None;
            }
            self.rebuild_sidebar_tree();
        }
    }

    pub fn poll_incoming_agent_questions(&mut self) {
        let mut received: Vec<IncomingAgentQuestion> = Vec::new();
        if let Some(rx) = &self.ask_question_rx {
            while let Ok(item) = rx.try_recv() {
                received.push(item);
            }
        }
        if received.is_empty() {
            return;
        }
        let active_id = self.active_session().map(|s| s.id.clone());
        for item in received {
            let IncomingAgentQuestion { request, reply_tx } = item;
            let matched_sid = self
                .sessions
                .iter()
                .find(|s| {
                    s.id == request.session_id
                        || (!request.conversation_id.is_empty() && s.id == request.conversation_id)
                })
                .map(|s| s.id.clone())
                .unwrap_or_else(|| {
                    if !request.session_id.is_empty() {
                        request.session_id.clone()
                    } else {
                        request.conversation_id.clone()
                    }
                });
            if matched_sid.is_empty() || request.questions.is_empty() {
                let _ = reply_tx.send(AskBridgeResponse {
                    cancelled: true,
                    answers: Vec::new(),
                });
                continue;
            }
            let n = request.questions.len();
            let pq = PendingAgentQuestion {
                request_id: request.request_id,
                session_id: matched_sid.clone(),
                conversation_id: request.conversation_id,
                questions: request.questions,
                current_q: 0,
                cursors: vec![0; n],
                selected_options: vec![BTreeSet::new(); n],
                custom_inputs: vec![InputBuffer::default(); n],
                editing_custom: false,
                reply_tx: Some(reply_tx),
            };
            self.pending_agent_questions
                .entry(matched_sid.clone())
                .or_default()
                .push_back(pq);

            if active_id.as_deref() == Some(matched_sid.as_str()) {
                if matches!(self.modal, ModalState::None) {
                    self.chat_selection = None;
                    self.modal = ModalState::AgentQuestion {
                        session_key: matched_sid,
                    };
                }
            } else {
                self.copy_toast = Some((
                    Instant::now() + Duration::from_millis(2600),
                    " ? 后台会话正在等待您的选择 ".into(),
                ));
            }
        }
        self.rebuild_sidebar_tree();
    }

    pub fn active_agent_question(&self) -> Option<&PendingAgentQuestion> {
        let ModalState::AgentQuestion { session_key } = &self.modal else {
            return None;
        };
        self.pending_agent_questions
            .get(session_key)
            .and_then(VecDeque::front)
    }

    pub fn active_agent_question_mut(&mut self) -> Option<&mut PendingAgentQuestion> {
        let ModalState::AgentQuestion { session_key } = &self.modal else {
            return None;
        };
        self.pending_agent_questions
            .get_mut(session_key)
            .and_then(VecDeque::front_mut)
    }

    pub fn agent_question_step_cursor(&mut self, delta: isize) {
        if let Some(pq) = self.active_agent_question_mut() {
            let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
            let row_count = pq.questions[q].options.len() + 1;
            let cur = pq.cursors[q].min(row_count.saturating_sub(1));
            let next =
                (cur as isize + delta).clamp(0, row_count.saturating_sub(1) as isize) as usize;
            pq.cursors[q] = next;
            pq.editing_custom = false;
        }
    }

    pub fn agent_question_switch_tab(&mut self, q_idx: usize) {
        if let Some(pq) = self.active_agent_question_mut()
            && q_idx < pq.questions.len()
        {
            pq.current_q = q_idx;
            pq.editing_custom = false;
        }
    }

    pub fn agent_question_step_tab(&mut self, delta: isize) {
        if let Some(pq) = self.active_agent_question_mut()
            && !pq.questions.is_empty()
        {
            let total = pq.questions.len() as isize;
            let next = (pq.current_q as isize + delta).rem_euclid(total) as usize;
            pq.current_q = next;
            pq.editing_custom = false;
        }
    }

    pub fn agent_question_toggle_or_select_row(&mut self, row_idx: usize) {
        let mut entered_custom = false;
        if let Some(pq) = self.active_agent_question_mut() {
            let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
            let opt_len = pq.questions[q].options.len();
            if row_idx > opt_len {
                return;
            }
            pq.cursors[q] = row_idx;
            if row_idx == opt_len {
                pq.editing_custom = true;
                entered_custom = true;
            } else if pq.questions[q].is_multi_select {
                pq.editing_custom = false;
                if !pq.selected_options[q].remove(&row_idx) {
                    pq.selected_options[q].insert(row_idx);
                }
            } else {
                pq.editing_custom = false;
                pq.selected_options[q].clear();
                pq.selected_options[q].insert(row_idx);
            }
        }
        if entered_custom {
            self.note_user_input();
        }
    }

    pub fn agent_question_confirm_or_advance(&mut self) -> bool {
        let ModalState::AgentQuestion { session_key } = &self.modal else {
            return false;
        };
        let key = session_key.clone();
        let mut need_input_blink = false;
        let mut should_submit = false;
        if let Some(pq) = self
            .pending_agent_questions
            .get_mut(&key)
            .and_then(VecDeque::front_mut)
        {
            let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
            let opt_len = pq.questions[q].options.len();
            let cur = pq.cursors[q].min(opt_len);
            if cur == opt_len && !pq.editing_custom && pq.custom_inputs[q].text.trim().is_empty() {
                pq.editing_custom = true;
                need_input_blink = true;
            } else {
                if !pq.questions[q].is_multi_select
                    && pq.selected_options[q].is_empty()
                    && cur < opt_len
                    && pq.custom_inputs[q].text.trim().is_empty()
                {
                    pq.selected_options[q].insert(cur);
                }
                if pq.current_q + 1 < pq.questions.len() {
                    pq.current_q += 1;
                    pq.editing_custom = false;
                } else {
                    should_submit = true;
                }
            }
        }
        if need_input_blink {
            self.note_user_input();
            return false;
        }
        if !should_submit {
            return false;
        }

        let popped = self
            .pending_agent_questions
            .get_mut(&key)
            .and_then(VecDeque::pop_front);
        if let Some(mut pq) = popped {
            let mut answers = Vec::with_capacity(pq.questions.len());
            for (idx, item) in pq.questions.iter().enumerate() {
                let custom = pq.custom_inputs[idx].text.trim().to_string();
                let cur = pq.cursors[idx].min(item.options.len());
                let mut selected: Vec<String> = Vec::new();
                if item.is_multi_select {
                    for &opt_idx in &pq.selected_options[idx] {
                        if let Some(opt_txt) = item.options.get(opt_idx) {
                            selected.push(opt_txt.clone());
                        }
                    }
                    if !custom.is_empty() {
                        selected.push(custom);
                    }
                } else if cur == item.options.len() && !custom.is_empty() {
                    selected.push(custom);
                } else if !pq.selected_options[idx].is_empty() {
                    for &opt_idx in &pq.selected_options[idx] {
                        if let Some(opt_txt) = item.options.get(opt_idx) {
                            selected.push(opt_txt.clone());
                        }
                    }
                } else if !custom.is_empty() {
                    selected.push(custom);
                } else if let Some(opt_txt) = item.options.get(cur) {
                    selected.push(opt_txt.clone());
                }
                answers.push(AgentQuestionAnswer {
                    question: item.question.clone(),
                    selected,
                });
            }
            if let Some(tx) = pq.reply_tx.take() {
                let _ = tx.send(AskBridgeResponse {
                    cancelled: false,
                    answers,
                });
            }
        }
        let has_more = self
            .pending_agent_questions
            .get(&key)
            .is_some_and(|q| !q.is_empty());
        if !has_more {
            self.pending_agent_questions.remove(&key);
            self.modal = ModalState::None;
        } else {
            self.modal = ModalState::AgentQuestion {
                session_key: key.clone(),
            };
        }
        self.rebuild_sidebar_tree();
        let toast_msg = if has_more {
            " ✓ 已提交选择，请继续回答队列中的下一项提问 "
        } else {
            " ✓ 已提交选择，继续执行 "
        };
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2200),
            toast_msg.into(),
        ));
        true
    }

    pub fn agent_question_cancel(&mut self) {
        let ModalState::AgentQuestion { session_key } = &self.modal else {
            return;
        };
        let key = session_key.clone();
        let popped = self
            .pending_agent_questions
            .get_mut(&key)
            .and_then(VecDeque::pop_front);
        if let Some(mut pq) = popped
            && let Some(tx) = pq.reply_tx.take()
        {
            let _ = tx.send(AskBridgeResponse {
                cancelled: true,
                answers: Vec::new(),
            });
        }
        let has_more = self
            .pending_agent_questions
            .get(&key)
            .is_some_and(|q| !q.is_empty());
        if !has_more {
            self.pending_agent_questions.remove(&key);
            self.modal = ModalState::None;
        } else {
            self.modal = ModalState::AgentQuestion {
                session_key: key.clone(),
            };
        }
        self.rebuild_sidebar_tree();
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2000),
            " 已跳过本次提问 ".into(),
        ));
    }

    pub fn scroll_help(&mut self, delta: i16) {
        if let ModalState::Settings {
            tab: SettingsTab::Help,
            help_scroll,
            ..
        } = &mut self.modal
        {
            *help_scroll = help_scroll.saturating_add_signed(delta);
        }
    }
}
