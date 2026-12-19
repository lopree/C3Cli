use crate::markdown::parse_markdown_doc_sections;
use crate::runtime::RuntimePort;
use crate::sessions::{
    AgentQuestionAnswer, AskBridgeResponse, CategorizedSkillEntry, GLOBAL_RULES_TEMPLATE,
    HUMAN_PROFILE_TEMPLATE, IncomingAgentQuestion, ModelFamilySpec, ORCHESTRATOR_EXECUTOR_FAMILIES,
    ORCHESTRATOR_PLANNER_FAMILIES, RightFileKind, SkillCategory, build_model_catalog,
    canonicalize_model_display, init_picker_selection, is_orchestrator_model, model_families_match,
    orchestrator_variant_to_planner_family, planner_family_to_orchestrator_variant,
    split_model_and_tier, validate_artifact_filename,
};
use crate::state::{
    App, ArchiveFolderMenuAction, ArchiveHeaderMenuAction, ArchiveMoveTarget, ConfirmKind,
    InputBuffer, ModalState, OutlineMenuAction, PendingAgentQuestion, PopupMenuKind, PromptKind,
    RightFileMenuAction, SessionMenuAction, SettingsTab, SidebarSessionFilter, SkillsFilterTab,
    TodoMenuAction, TopConfigItem, compute_skill_repo_groups, expand_home_tilde,
    launch_file_manager_detached, scrollbar_ratio_offset, step_u,
};
use crate::theme::{
    FONT_SIZE_OPTIONS, ResolvedFontOption, ThemePreset, build_dynamic_font_options,
};
use ratatui::layout::Rect;
use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

impl App {
    #[rustfmt::skip]
    pub fn confirm_popup_menu_index(&mut self, idx: usize) {
        let ModalState::PopupMenu(menu) = std::mem::replace(&mut self.modal, ModalState::None) else { return; };
        let (ax, ay) = (menu.anchor_x, menu.anchor_y);
        match menu.kind {
            PopupMenuKind::Workspace { workspace, items, .. } => if let Some(&a) = items.get(idx) { self.execute_workspace_menu_action(&workspace, a); },
            PopupMenuKind::SidebarFilter => self.set_sidebar_filter(SidebarSessionFilter::ALL_ITEMS.get(idx).copied().unwrap_or_default()),
            PopupMenuKind::Session { session_id: sid, session_title: title, items } => match items.get(idx).copied() {
                Some(SessionMenuAction::Rename) => {
                    let pre = self.sessions.iter().find(|s| s.id == sid).map(|s| if self.is_session_private(s) { String::new() } else { s.title.clone() }).unwrap_or(title);
                    self.open_prompt(&pre, PromptKind::RenameSession { session_id: sid });
                }
                Some(SessionMenuAction::TogglePinSession(_)) => { self.toggle_pin_session(&sid); }
                Some(SessionMenuAction::TogglePinWorkspace(_)) => {
                    if let Some(ws) = self.sessions.iter().find(|s| s.id == sid).map(|s| s.workspace.clone()) {
                        self.toggle_pin_workspace(&ws);
                    }
                }
                Some(SessionMenuAction::ReleaseWorker) => { self.evict_worker_and_sync(&sid); self.rebuild_sidebar_tree(); self.set_toast(2200, " ✓ 已释放内存进程 "); }
                Some(SessionMenuAction::MoveToArchiveFolder) => self.open_move_archive_session_menu(sid, ax, ay),
                Some(SessionMenuAction::ToggleArchive(_)) => { self.toggle_archive_session(&sid); }
                Some(SessionMenuAction::TogglePrivate(_)) => { self.toggle_session_private(&sid); }
                Some(SessionMenuAction::Delete) => { self.chat_selection = None; self.modal = ModalState::Confirm(ConfirmKind::DeleteSession { session_id: sid, title }); }
                None => {}
            },
            PopupMenuKind::ArchiveHeader { items } => match items.get(idx).copied() {
                Some(ArchiveHeaderMenuAction::CreateFolder) => self.open_create_archive_folder_modal(None),
                Some(ArchiveHeaderMenuAction::ToggleExpand(_)) => self.toggle_archive_collapse(),
                None => {}
            },
            PopupMenuKind::ArchiveFolder { folder_name, items, .. } => match items.get(idx).copied() {
                Some(ArchiveFolderMenuAction::UnarchiveAll) => { let _ = self.unarchive_archive_folder(&folder_name); }
                Some(ArchiveFolderMenuAction::Rename) => {
                    let pre = if self.is_archive_folder_private(&folder_name) { String::new() } else { folder_name.clone() };
                    self.open_prompt(&pre, PromptKind::RenameArchiveFolder { old_name: folder_name });
                }
                Some(ArchiveFolderMenuAction::Delete) => self.delete_archive_folder(&folder_name),
                None => {}
            },
            PopupMenuKind::MoveArchiveSession { session_id, items } => match items.get(idx).cloned() {
                Some(ArchiveMoveTarget::ArchiveRoot) => { let _ = self.move_archived_session_to_folder(&session_id, None); }
                Some(ArchiveMoveTarget::ExistingFolder(f)) => { let _ = self.move_archived_session_to_folder(&session_id, Some(&f)); }
                Some(ArchiveMoveTarget::CreateNewFolder) => self.open_create_archive_folder_modal(Some(session_id)),
                None => {}
            },
            PopupMenuKind::RightFile { file_idx, items, .. } => if let (Some(&a), Some(entry)) = (items.get(idx), self.right_files.get(file_idx).cloned()) {
                match a {
                    RightFileMenuAction::OpenDirectory => { let _ = entry.full_path.parent().and_then(Path::to_str).is_some_and(|p| self.open_workspace_directory(p)); }
                    RightFileMenuAction::RenameArtifact if entry.kind == RightFileKind::Artifact => {
                        let name = entry.full_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| entry.label.clone());
                        self.open_prompt(&name, PromptKind::RenameArtifact { file_idx, old_path: entry.full_path, old_label: entry.label });
                    }
                    _ => {}
                }
            },
            PopupMenuKind::Todo { todo_id, items, .. } => match items.get(idx).copied() {
                Some(TodoMenuAction::Delete) => { let _ = self.delete_todo_by_id(todo_id); }
                Some(TodoMenuAction::Copy) => { let _ = self.copy_todo_by_id(todo_id); }
                None => {}
            },
            PopupMenuKind::Composer { items } => if let Some(&a) = items.get(idx) { self.execute_composer_menu_action(a); },
            PopupMenuKind::Outline { turn_idx, items, .. } => match items.get(idx).copied() {
                Some(OutlineMenuAction::Jump) => { let _ = self.jump_to_outline_idx(turn_idx); }
                Some(OutlineMenuAction::Edit) => { let _ = self.open_edit_outline_modal(turn_idx); }
                Some(OutlineMenuAction::Reset) => { let _ = self.reset_outline_label(turn_idx); }
                None => {}
            },
        }
    }

    pub fn confirm_popup_menu(&mut self) {
        if let ModalState::PopupMenu(m) = &self.modal {
            self.confirm_popup_menu_index(m.selected);
        }
    }

    #[rustfmt::skip]
    pub fn confirm_prompt_modal(&mut self) -> bool {
        let ModalState::Prompt(mut p) = std::mem::replace(&mut self.modal, ModalState::None) else { return false; };
        let res: Result<(), String> = match &p.kind {
            PromptKind::RenameSession { session_id } => {
                let t = p.input.text.trim();
                if !t.is_empty() { self.rename_session_by_id(session_id, t); }
                Ok(())
            }
            PromptKind::AddWorkspace => {
                let res = expand_home_tilde(p.input.text.trim());
                if res.is_empty() || !Path::new(&res).is_dir() {
                    Err("目录不存在或无效，请输入有效的本地文件夹路径".into())
                } else {
                    let _ = self.create_session_in_workspace(&res);
                    let short = self.display_workspace_short_name(&res);
                    self.set_toast(2600, format!(" ✓ 已挂载工作区：{short} "));
                    Ok(())
                }
            }
            PromptKind::CreateArchiveFolder { move_session_id } => {
                let name = p.input.text.trim().to_string();
                if name.is_empty() { Err("文件夹名称不能为空".into()) }
                else if self.archive_folders.iter().any(|f| f == &name) { Err("已存在同名虚拟文件夹".into()) }
                else {
                    self.archive_folders.push(name.clone());
                    self.archive_collapsed = false;
                    self.collapsed_archive_folders.remove(&name);
                    let moved = move_session_id.as_ref().filter(|s| self.archived_ids.contains(*s)).is_some_and(|sid| {
                        self.archived_session_folders.insert(sid.clone(), name.clone());
                        true
                    });
                    self.persist_archive_store();
                    self.rebuild_sidebar_tree();
                    self.set_toast(2200, if moved { format!(" ✓ 已创建「{name}」并移入会话 ") } else { format!(" ✓ 已新建归档文件夹「{name}」 ") });
                    Ok(())
                }
            }
            PromptKind::RenameArchiveFolder { old_name } => {
                let new_name = p.input.text.trim().to_string();
                if new_name.is_empty() { Err("文件夹名称不能为空".into()) }
                else if new_name == *old_name { Ok(()) }
                else if self.archive_folders.iter().any(|f| f == &new_name) { Err("已存在同名虚拟文件夹".into()) }
                else {
                    if let Some(s) = self.archive_folders.iter_mut().find(|f| *f == old_name) { *s = new_name.clone(); } else { self.archive_folders.push(new_name.clone()); }
                    for v in self.archived_session_folders.values_mut().filter(|v| *v == old_name) { *v = new_name.clone(); }
                    if self.collapsed_archive_folders.remove(old_name) { self.collapsed_archive_folders.insert(new_name.clone()); }
                    self.persist_archive_store();
                    self.rebuild_sidebar_tree();
                    self.set_toast(2200, format!(" ✓ 已重命名为「{new_name}」 "));
                    Ok(())
                }
            }
            PromptKind::RenameArtifact { file_idx, old_path, old_label } => validate_artifact_filename(&p.input.text).and_then(|clean| {
                let new_path = if self.runtime.is_live() { self.runtime.rename_artifact(old_path, &clean)? } else { old_path.parent().map_or_else(|| PathBuf::from(&clean), |d| d.join(&clean)) };
                let new_label = old_label.rsplit_once('/').map_or_else(|| clean.clone(), |(d, _)| format!("{d}/{clean}"));
                let tgt = if self.right_files.get(*file_idx).is_some_and(|e| &e.full_path == old_path) { self.right_files.get_mut(*file_idx) } else { self.right_files.iter_mut().find(|e| &e.full_path == old_path) };
                if let Some(e) = tgt { e.full_path = new_path; e.label = new_label; }
                if self.runtime.is_live() { self.refresh_right_files(); }
                self.set_toast(2400, format!(" ✓ 已重命名产物：{clean} "));
                Ok(())
            }),
            PromptKind::EditOutlineItem { session_id, turn_idx } => {
                let cleaned = p.input.text.split_whitespace().collect::<Vec<_>>().join(" ");
                let toast = if cleaned.is_empty() {
                    if let Some(m) = self.custom_outline_labels.get_mut(session_id) {
                        m.remove(turn_idx);
                        if m.is_empty() { self.custom_outline_labels.remove(session_id); }
                    }
                    " ✓ 已恢复默认大纲摘要 "
                } else {
                    self.custom_outline_labels.entry(session_id.clone()).or_default().insert(*turn_idx, cleaned);
                    " ✓ 已更新大纲内容 "
                };
                self.invalidate_chat_cache();
                self.runtime.save_outline_labels(&self.custom_outline_labels);
                self.set_toast(2400, toast);
                Ok(())
            }
        };
        if let Err(err) = res { p.error = Some(err); self.modal = ModalState::Prompt(p); return false; }
        true
    }

    pub fn confirm_dialog(&mut self) {
        match std::mem::replace(&mut self.modal, ModalState::None) {
            ModalState::Confirm(ConfirmKind::Quit) => self.should_quit = true,
            ModalState::Confirm(ConfirmKind::DeleteSession { session_id, .. }) => {
                self.delete_session_by_id(&session_id)
            }
            ModalState::Confirm(ConfirmKind::Logout) => self.execute_logout(),
            other => self.modal = other,
        }
    }

    pub(crate) fn resolve_global_config_dir(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(dir) = &self.config_dir_override {
            return Some(dir.clone());
        }
        self.runtime.global_config_dir()
    }

    pub(crate) fn load_categorized_skills_for_modal(
        &self,
    ) -> Result<(PathBuf, Vec<CategorizedSkillEntry>), String> {
        #[cfg(test)]
        if self.config_dir_override.is_some() || self.builtin_skills_dir_override.is_some() {
            let third = match &self.config_dir_override {
                Some(cfg) => Some(
                    crate::sessions::ensure_global_skills_dir_in_dir(cfg)
                        .map_err(|e| e.to_string())?,
                ),
                None => None,
            };
            let ws_dirs = crate::sessions::workspace_skill_dirs(&self.workspace_path);
            let entries = crate::sessions::discover_categorized_skills_from_roots(
                self.builtin_skills_dir_override.as_deref(),
                third.as_deref(),
                &ws_dirs,
            );
            return Ok((
                third.unwrap_or_else(|| PathBuf::from("~/.gemini/config/skills")),
                entries,
            ));
        }
        if self.runtime.is_live() {
            let cfg = self
                .runtime
                .global_config_dir()
                .ok_or("未能定位 ~/.gemini/config 目录")?;
            let dir = crate::sessions::ensure_global_skills_dir_in_dir(&cfg)
                .map_err(|e| e.to_string())?;
            return Ok((
                dir,
                crate::sessions::discover_categorized_skills(&self.workspace_path),
            ));
        }
        let dir = PathBuf::from("~/.gemini/config/skills");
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
                    repo_group: "本地自定义 / 独立技能".into(),
                    skill_path: dir.join(&sk.name),
                })
                .collect()
        };
        Ok((dir, entries))
    }

    pub fn open_top_config_item(&mut self, item: TopConfigItem) -> bool {
        self.chat_selection = None;
        self.modal_scrollbar_dragging = false;
        match item {
            TopConfigItem::Rules | TopConfigItem::AboutMe => {
                let is_rules = matches!(item, TopConfigItem::Rules);
                let title = if is_rules {
                    " 全局规则 · GEMINI.md "
                } else {
                    " About Me · HUMAN.md "
                }
                .into();
                let (file_path, content) = if let Some(cfg) = self.resolve_global_config_dir() {
                    let ensured = if is_rules {
                        crate::sessions::ensure_global_rules_in_dir(&cfg)
                    } else {
                        crate::sessions::ensure_human_profile_in_dir(&cfg)
                    };
                    match ensured.and_then(|p| std::fs::read_to_string(&p).map(|c| (p, c))) {
                        Ok(pair) => pair,
                        Err(e) => {
                            self.set_toast(2600, format!(" ⚠ 读取配置失败：{e} "));
                            return false;
                        }
                    }
                } else if is_rules {
                    (
                        PathBuf::from("~/.gemini/config/GEMINI.md"),
                        GLOBAL_RULES_TEMPLATE.into(),
                    )
                } else {
                    (
                        PathBuf::from("~/.gemini/config/HUMAN.md"),
                        HUMAN_PROFILE_TEMPLATE.into(),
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
                let Ok((skills_dir, entries)) =
                    self.load_categorized_skills_for_modal().map_err(|e| {
                        self.set_toast(2600, format!(" ⚠ 加载技能目录失败：{e} "));
                    })
                else {
                    return false;
                };
                if self.runtime.is_live() {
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

    pub fn open_global_config_doc_in_editor(&mut self) -> bool {
        let ModalState::GlobalConfigDoc {
            item, file_path, ..
        } = &self.modal
        else {
            return false;
        };
        let (item, path_str) = (*item, file_path.to_str().map(str::to_string));
        if self.runtime.is_live()
            && let Some(s) = path_str
        {
            launch_file_manager_detached(&s);
        }
        self.set_toast(
            2400,
            match item {
                TopConfigItem::Rules => " ✓ 已打开源文件编辑：GEMINI.md ",
                TopConfigItem::AboutMe => " ✓ 已打开源文件编辑：HUMAN.md ",
                _ => " ✓ 已打开源文件编辑 ",
            },
        );
        true
    }

    pub fn reload_global_config_doc(&mut self) -> bool {
        #[allow(unused_mut)]
        let mut can_read = self.runtime.is_live();
        #[cfg(test)]
        {
            can_read |= self.config_dir_override.is_some();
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
        if can_read {
            match std::fs::read_to_string(&*file_path) {
                Ok(fresh) => {
                    *content = fresh;
                    *sections = parse_markdown_doc_sections(content);
                    *selected_section = (*selected_section).min(sections.len().saturating_sub(1));
                    *scroll = 0;
                }
                Err(e) => {
                    self.set_toast(2600, format!(" ⚠ 刷新失败：{e} "));
                    return false;
                }
            }
        }
        self.set_toast(2000, " ✓ 已刷新文件内容 ");
        true
    }

    pub fn open_skills_dir_from_modal(&mut self) -> bool {
        let ModalState::SkillsCatalog { skills_dir, .. } = &self.modal else {
            return false;
        };
        let dir = skills_dir.clone();
        if self.runtime.is_live() {
            let _ = std::fs::create_dir_all(&dir);
            if let Some(s) = dir.to_str() {
                launch_file_manager_detached(s);
            }
        }
        self.set_toast(2400, " ✓ 已打开技能目录：skills ");
        true
    }

    pub fn reload_skills_catalog_modal(&mut self) -> bool {
        let (skills_dir, fresh) = match self.load_categorized_skills_for_modal() {
            Ok(r) => r,
            Err(e) => {
                self.set_toast(2600, format!(" ⚠ 刷新技能列表失败：{e} "));
                return false;
            }
        };
        if self.runtime.is_live() {
            self.categorized_skills = fresh.clone();
            self.installed_skills =
                crate::sessions::discover_installed_skills(&self.workspace_path);
        }
        let ModalState::SkillsCatalog {
            skills_dir: d,
            entries,
            selected_group,
            group_scroll,
            scroll,
            ..
        } = &mut self.modal
        else {
            return false;
        };
        (*d, *entries, *selected_group, *group_scroll, *scroll) = (skills_dir, fresh, 0, 0, 0);
        self.set_toast(2000, " ✓ 已刷新技能列表 ");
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
            (*active_tab, *selected_group, *group_scroll, *scroll) = (tab, 0, 0, 0);
        }
    }

    fn update_split_left_index(&mut self, set_to: Option<usize>, delta: isize) {
        match &mut self.modal {
            ModalState::GlobalConfigDoc {
                sections,
                selected_section,
                scroll,
                ..
            } if !sections.is_empty() => {
                if let Some(i) = set_to {
                    if i < sections.len() {
                        (*selected_section, *scroll) = (i, 0);
                    }
                } else {
                    (*selected_section, *scroll) =
                        (step_u(*selected_section, delta, sections.len() - 1), 0);
                }
            }
            ModalState::SkillsCatalog {
                entries,
                active_tab,
                selected_group,
                scroll,
                ..
            } => {
                let n = compute_skill_repo_groups(entries, *active_tab).len();
                if n > 0 {
                    if let Some(i) = set_to {
                        if i < n {
                            (*selected_group, *scroll) = (i, 0);
                        }
                    } else {
                        (*selected_group, *scroll) = (step_u(*selected_group, delta, n - 1), 0);
                    }
                }
            }
            _ => {}
        }
    }
    pub fn select_doc_outline_section(&mut self, idx: usize) {
        self.update_split_left_index(Some(idx), 0);
    }
    pub fn step_doc_outline_section(&mut self, delta: isize) {
        self.update_split_left_index(None, delta);
    }
    pub fn select_skills_group(&mut self, idx: usize) {
        self.update_split_left_index(Some(idx), 0);
    }
    pub fn step_skills_group(&mut self, delta: isize) {
        self.update_split_left_index(None, delta);
    }

    pub fn scroll_active_modal(&mut self, delta: isize) {
        if let ModalState::GlobalConfigDoc {
            scroll, max_scroll, ..
        }
        | ModalState::SkillsCatalog {
            scroll, max_scroll, ..
        } = &mut self.modal
        {
            *scroll = step_u(*scroll as usize, delta, *max_scroll as usize) as u16;
        }
    }

    pub fn set_active_modal_scroll_from_scrollbar(&mut self, sb_rect: Rect, mouse_y: u16) {
        if let ModalState::GlobalConfigDoc {
            scroll, max_scroll, ..
        }
        | ModalState::SkillsCatalog {
            scroll, max_scroll, ..
        } = &mut self.modal
        {
            *scroll = scrollbar_ratio_offset(sb_rect, mouse_y, *max_scroll as usize)
                .min(u16::MAX as usize) as u16;
        }
    }

    pub fn resolved_font_options(&self) -> Vec<ResolvedFontOption> {
        #[cfg(test)]
        if let Some((sys, has_lxgw)) = &self.font_env_override {
            return build_dynamic_font_options(sys, *has_lxgw);
        }
        build_dynamic_font_options(
            &self.runtime.system_mono_font(),
            self.runtime.has_lxgw_font(),
        )
    }

    pub fn font_option_index(&self) -> usize {
        let opts = self.resolved_font_options();
        opts.iter()
            .position(|o| o.family.eq_ignore_ascii_case(&self.ui_settings.font_family))
            .unwrap_or(0)
    }

    pub fn open_settings_tab(&mut self, tab: SettingsTab) {
        self.chat_selection = None;
        self.font_slider_dragging = false;
        let catalog = build_model_catalog(&self.model_name, &self.default_model);
        let (family_idx, tier_indices) = init_picker_selection(&catalog, &self.model_name);
        self.modal = ModalState::Settings {
            tab,
            font_cursor: self.font_option_index(),
            theme_cursor: self.ui_settings.theme_preset.index(),
            help_scroll: 0,
            catalog,
            family_idx,
            tier_indices,
        };
    }
    pub fn open_settings_modal(&mut self) {
        self.open_settings_tab(self.last_settings_tab);
    }
    pub fn open_model_picker(&mut self) {
        self.open_settings_tab(SettingsTab::Model);
    }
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
            let next =
                (tab.index() as isize + delta).rem_euclid(SettingsTab::ALL.len() as isize) as usize;
            self.switch_settings_tab(SettingsTab::from_index(next));
        }
    }

    fn persist_ui_settings(&self, sync_host: bool) {
        self.runtime.save_ui_settings(&self.ui_settings);
        if sync_host && self.runtime.is_live() {
            self.sync_ui_settings_to_host();
        }
    }

    pub fn select_theme_index(&mut self, idx: usize) {
        let c = idx.min(ThemePreset::ALL.len().saturating_sub(1));
        let preset = ThemePreset::from_index(c);
        self.ui_settings.theme_preset = preset;
        self.theme = preset.theme();
        self.invalidate_chat_cache();
        if let ModalState::Settings { theme_cursor, .. } = &mut self.modal {
            *theme_cursor = c;
        }
        self.persist_ui_settings(true);
        self.set_toast(2200, format!(" ✓ 主题：{} ", preset.name()));
    }

    pub fn step_settings_theme(&mut self, delta: isize) {
        let cur = match &self.modal {
            ModalState::Settings { theme_cursor, .. } => *theme_cursor,
            _ => self.ui_settings.theme_preset.index(),
        };
        self.select_theme_index(step_u(cur, delta, ThemePreset::ALL.len().saturating_sub(1)));
    }

    pub fn step_settings_theme_grid(&mut self, dh: isize, dv: isize) {
        let len = ThemePreset::ALL.len();
        if len == 0 {
            return;
        }
        let cur = match &self.modal {
            ModalState::Settings { theme_cursor, .. } => *theme_cursor,
            _ => self.ui_settings.theme_preset.index(),
        };
        let next = if dh != 0 {
            step_u(cur, dh, len - 1)
        } else if dv > 0 {
            let cand = cur.saturating_add(4);
            if cand < len { cand } else { cur }
        } else if dv < 0 {
            if cur >= 4 { cur - 4 } else { cur }
        } else {
            cur
        };
        self.select_theme_index(next);
    }

    pub fn select_font_index(&mut self, idx: usize) {
        let opts = self.resolved_font_options();
        if opts.is_empty() {
            return;
        }
        let c = idx.min(opts.len() - 1);
        let opt = &opts[c];
        self.ui_settings.font_family = opt.family.clone();
        if let ModalState::Settings { font_cursor, .. } = &mut self.modal {
            *font_cursor = c;
        }
        self.persist_ui_settings(true);
        self.set_toast(
            2200,
            format!(" ✓ 字体：{} ({}pt) ", opt.label, self.ui_settings.font_size),
        );
    }

    pub fn step_settings_font_family(&mut self, delta: isize) {
        let opts = self.resolved_font_options();
        let cur = match &self.modal {
            ModalState::Settings { font_cursor, .. } => *font_cursor,
            _ => self.font_option_index(),
        };
        self.select_font_index(step_u(cur, delta, opts.len().saturating_sub(1)));
    }

    pub fn select_font_size(&mut self, size_pt: u16) {
        self.ui_settings.font_size = size_pt.clamp(8, 20);
        self.persist_ui_settings(true);
        self.set_toast(2200, format!(" ✓ 字号：{}pt ", self.ui_settings.font_size));
    }

    pub fn set_font_size_from_slider_x(&mut self, track: Rect, mouse_x: u16) {
        if track.width == 0 || FONT_SIZE_OPTIONS.is_empty() {
            return;
        }
        let rel = mouse_x
            .saturating_sub(track.x)
            .min(track.width.saturating_sub(1)) as usize;
        let denom = track.width.saturating_sub(1).max(1) as usize;
        let last = FONT_SIZE_OPTIONS.len() - 1;
        let sz = FONT_SIZE_OPTIONS[((rel * last + denom / 2) / denom).min(last)];
        if self.ui_settings.font_size != sz {
            self.select_font_size(sz);
        }
    }

    pub fn toggle_help_tips(&mut self) {
        self.ui_settings.show_help_tips = !self.ui_settings.show_help_tips;
        self.persist_ui_settings(false);
        self.set_toast(
            2200,
            if self.ui_settings.show_help_tips {
                " ✓ 已开启等待区思考摘要 "
            } else {
                " ✓ 已关闭等待区思考摘要 "
            },
        );
    }

    pub fn step_model_picker_tier(&mut self, delta: isize, wrap: bool) {
        let mut sync = None;
        if let ModalState::Settings {
            catalog,
            family_idx,
            tier_indices,
            ..
        } = &mut self.modal
            && let Some(spec) = catalog.get(*family_idx)
            && spec.tiers.len() > 1
            && let Some(ti) = tier_indices.get_mut(*family_idx)
        {
            *ti = if wrap {
                (*ti as isize + delta).rem_euclid(spec.tiers.len() as isize) as usize
            } else {
                step_u(*ti, delta, spec.tiers.len() - 1)
            };
            if spec.family.eq_ignore_ascii_case("Orchestrator") {
                sync = Some((spec.tier_label(*ti).to_string(), catalog.clone()));
            }
        }
        if let Some((v, cat)) = sync {
            self.sync_orchestrator_planner_from_variant(&v, &cat);
            if is_orchestrator_model(&self.model_name) {
                self.apply_model(format!("Orchestrator ({v})"));
            }
        }
    }

    pub fn sync_orchestrator_planner_from_variant(
        &mut self,
        variant: &str,
        catalog: &[ModelFamilySpec],
    ) {
        let fam = orchestrator_variant_to_planner_family(variant);
        let (_, cur_tier) = split_model_and_tier(&self.orchestrator_config.planner);
        self.orchestrator_config.planner = match catalog
            .iter()
            .find(|s| model_families_match(&s.family, fam))
        {
            Some(spec) => {
                let ti = cur_tier
                    .and_then(|t| spec.tiers.iter().position(|x| x.eq_ignore_ascii_case(t)))
                    .unwrap_or(spec.default_tier_idx);
                spec.compose_name(ti)
            }
            None => format!("{fam} ({})", cur_tier.unwrap_or("High")),
        };
        self.runtime
            .save_orchestrator_config(&self.orchestrator_config);
    }

    fn evict_idle_active_session_worker(&mut self) {
        if let Some(sid) = self.active_session().map(|s| s.id.clone())
            && !self.active_agy_turns.contains_key(&sid)
        {
            self.evict_worker_and_sync(&sid);
            self.rebuild_sidebar_tree();
        }
    }

    fn set_orchestrator_role_model(&mut self, is_planner: bool, full_model: String) {
        let trimmed = canonicalize_model_display(&full_model);
        if trimmed.is_empty() {
            return;
        }
        if is_planner {
            self.orchestrator_config.planner = trimmed.clone();
            if let Some(variant) =
                planner_family_to_orchestrator_variant(split_model_and_tier(&trimmed).0)
            {
                self.apply_model(format!("Orchestrator ({variant})"));
                if let ModalState::Settings {
                    catalog,
                    family_idx,
                    tier_indices,
                    ..
                } = &mut self.modal
                    && let Some(fi) = catalog
                        .iter()
                        .position(|s| s.family.eq_ignore_ascii_case("Orchestrator"))
                {
                    *family_idx = fi;
                    if let Some(ti) = catalog[fi]
                        .tiers
                        .iter()
                        .position(|t| t.eq_ignore_ascii_case(variant))
                        && let Some(slot) = tier_indices.get_mut(fi)
                    {
                        *slot = ti;
                    }
                }
            } else if !is_orchestrator_model(&self.model_name) {
                self.apply_model("Orchestrator (Carbon)".into());
            }
        } else {
            self.orchestrator_config.executor = trimmed.clone();
            if !is_orchestrator_model(&self.model_name) {
                let v = planner_family_to_orchestrator_variant(
                    split_model_and_tier(&self.orchestrator_config.planner).0,
                )
                .unwrap_or("Carbon");
                self.apply_model(format!("Orchestrator ({v})"));
            }
        }
        self.runtime
            .save_orchestrator_config(&self.orchestrator_config);
        self.evict_idle_active_session_worker();
        self.set_toast(
            2400,
            format!(
                " ✓ Orchestrator {}：{trimmed} ",
                if is_planner { "规划" } else { "执行" }
            ),
        );
    }

    pub fn set_orchestrator_planner_model(&mut self, m: String) {
        self.set_orchestrator_role_model(true, m);
    }
    pub fn set_orchestrator_executor_model(&mut self, m: String) {
        self.set_orchestrator_role_model(false, m);
    }

    pub fn step_orchestrator_role_family(
        &mut self,
        is_planner: bool,
        delta: isize,
        catalog: &[ModelFamilySpec],
    ) {
        let allowed = if is_planner {
            ORCHESTRATOR_PLANNER_FAMILIES
        } else {
            ORCHESTRATOR_EXECUTOR_FAMILIES
        };
        let mut cands: Vec<&ModelFamilySpec> = allowed
            .iter()
            .filter_map(|fam| {
                catalog
                    .iter()
                    .find(|s| model_families_match(&s.family, fam))
            })
            .collect();
        if cands.len() <= 1 {
            for s in catalog {
                if !s.family.eq_ignore_ascii_case("Orchestrator")
                    && !cands
                        .iter()
                        .any(|c| model_families_match(&c.family, &s.family))
                {
                    cands.push(s);
                }
            }
        }
        if cands.is_empty() {
            return;
        }
        let cur = if is_planner {
            &self.orchestrator_config.planner
        } else {
            &self.orchestrator_config.executor
        };
        let (cur_fam, cur_tier) = split_model_and_tier(cur);
        let idx = cands
            .iter()
            .position(|s| model_families_match(&s.family, cur_fam))
            .unwrap_or(0);
        let next = cands[(idx as isize + delta).rem_euclid(cands.len() as isize) as usize];
        let ti = cur_tier
            .and_then(|t| next.tiers.iter().position(|x| x.eq_ignore_ascii_case(t)))
            .unwrap_or(next.default_tier_idx);
        self.set_orchestrator_role_model(is_planner, next.compose_name(ti));
    }

    pub fn confirm_model_picker(&mut self) {
        let chosen = match &self.modal {
            ModalState::Settings {
                catalog,
                family_idx,
                tier_indices,
                ..
            } => catalog
                .get(*family_idx)
                .map(|s| s.compose_name(tier_indices.get(*family_idx).copied().unwrap_or(0))),
            _ => None,
        };
        if let Some(m) = chosen {
            if is_orchestrator_model(&m) {
                self.runtime
                    .save_orchestrator_config(&self.orchestrator_config);
            }
            self.apply_model(m);
            self.close_modal();
        }
    }

    pub fn apply_model(&mut self, new_model: String) {
        let t = canonicalize_model_display(&new_model);
        if t.is_empty() {
            return;
        }
        let changed = self.model_name != t;
        self.model_name = t.clone();
        self.default_model = t.clone();
        if let Some(sid) = self.active_session().map(|s| s.id.clone()) {
            self.session_models.insert(sid, t.clone());
            self.runtime.save_session_models(&self.session_models);
        }
        self.runtime.save_default_model(&t);
        if changed {
            self.evict_idle_active_session_worker();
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

    pub fn pending_question_key_for_session(&self, sid: &str) -> Option<String> {
        if self
            .pending_agent_questions
            .get(sid)
            .is_some_and(|q| !q.is_empty())
        {
            return Some(sid.into());
        }
        self.pending_agent_questions
            .iter()
            .find(|(_, q)| {
                q.iter()
                    .any(|pq| pq.session_id == sid || pq.conversation_id == sid)
            })
            .map(|(k, _)| k.clone())
    }
    pub fn pending_question_count_for_session(&self, key: &str) -> usize {
        self.pending_agent_questions
            .get(key)
            .map_or(0, VecDeque::len)
    }
    pub fn has_pending_question_for_session(&self, sid: &str) -> bool {
        self.pending_question_key_for_session(sid).is_some()
    }

    pub fn cancel_pending_question_for_session(&mut self, sid: &str) {
        if let Some(key) = self.pending_question_key_for_session(sid)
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
            if matches!(&self.modal, ModalState::AgentQuestion { session_key } if *session_key == key)
            {
                self.modal = ModalState::None;
            }
            self.rebuild_sidebar_tree();
        }
    }

    pub fn poll_incoming_agent_questions(&mut self) {
        let received: Vec<_> = self
            .ask_question_rx
            .as_ref()
            .map(|rx| std::iter::from_fn(|| rx.try_recv().ok()).collect())
            .unwrap_or_default();
        if received.is_empty() {
            return;
        }
        let active_id = self.active_session().map(|s| s.id.clone());
        for IncomingAgentQuestion { request, reply_tx } in received {
            let sid = self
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
            if sid.is_empty() || request.questions.is_empty() {
                let _ = reply_tx.send(AskBridgeResponse {
                    cancelled: true,
                    answers: Vec::new(),
                });
                continue;
            }
            let n = request.questions.len();
            self.pending_agent_questions
                .entry(sid.clone())
                .or_default()
                .push_back(PendingAgentQuestion {
                    request_id: request.request_id,
                    session_id: sid.clone(),
                    conversation_id: request.conversation_id,
                    questions: request.questions,
                    current_q: 0,
                    cursors: vec![0; n],
                    selected_options: vec![BTreeSet::new(); n],
                    custom_inputs: vec![InputBuffer::default(); n],
                    editing_custom: false,
                    reply_tx: Some(reply_tx),
                });
            if active_id.as_deref() == Some(sid.as_str()) {
                if matches!(self.modal, ModalState::None) {
                    self.chat_selection = None;
                    self.modal = ModalState::AgentQuestion { session_key: sid };
                }
            } else {
                self.set_toast(2600, " ? 后台会话正在等待您的选择 ");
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
            let max_r = pq.questions[q].options.len();
            pq.cursors[q] = step_u(pq.cursors[q].min(max_r), delta, max_r);
            pq.editing_custom = false;
        }
    }
    pub fn agent_question_switch_tab(&mut self, q_idx: usize) {
        if let Some(pq) = self.active_agent_question_mut()
            && q_idx < pq.questions.len()
        {
            (pq.current_q, pq.editing_custom) = (q_idx, false);
        }
    }
    pub fn agent_question_step_tab(&mut self, delta: isize) {
        if let Some(pq) = self.active_agent_question_mut()
            && !pq.questions.is_empty()
        {
            pq.current_q =
                (pq.current_q as isize + delta).rem_euclid(pq.questions.len() as isize) as usize;
            pq.editing_custom = false;
        }
    }

    pub fn agent_question_toggle_or_select_row(&mut self, row_idx: usize) {
        let mut custom = false;
        if let Some(pq) = self.active_agent_question_mut() {
            let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
            let opt_len = pq.questions[q].options.len();
            if row_idx > opt_len {
                return;
            }
            pq.cursors[q] = row_idx;
            if row_idx == opt_len {
                pq.editing_custom = true;
                custom = true;
            } else {
                pq.editing_custom = false;
                if pq.questions[q].is_multi_select {
                    if !pq.selected_options[q].remove(&row_idx) {
                        pq.selected_options[q].insert(row_idx);
                    }
                } else {
                    pq.selected_options[q].clear();
                    pq.selected_options[q].insert(row_idx);
                }
            }
        }
        if custom {
            self.note_user_input();
        }
    }

    fn finish_agent_question_queue(&mut self, key: &str, more_toast: &str, done_toast: &str) {
        let has_more = self
            .pending_agent_questions
            .get(key)
            .is_some_and(|q| !q.is_empty());
        if has_more {
            self.modal = ModalState::AgentQuestion {
                session_key: key.into(),
            };
        } else {
            self.pending_agent_questions.remove(key);
            self.modal = ModalState::None;
        }
        self.rebuild_sidebar_tree();
        self.set_toast(2200, if has_more { more_toast } else { done_toast });
    }

    pub fn agent_question_confirm_or_advance(&mut self) -> bool {
        let ModalState::AgentQuestion { session_key } = &self.modal else {
            return false;
        };
        let key = session_key.clone();
        let (mut need_blink, mut submit) = (false, false);
        if let Some(pq) = self
            .pending_agent_questions
            .get_mut(&key)
            .and_then(VecDeque::front_mut)
        {
            let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
            let opt_len = pq.questions[q].options.len();
            let (cur, custom_empty) = (
                pq.cursors[q].min(opt_len),
                pq.custom_inputs[q].text.trim().is_empty(),
            );
            if cur == opt_len && !pq.editing_custom && custom_empty {
                (pq.editing_custom, need_blink) = (true, true);
            } else {
                if !pq.questions[q].is_multi_select
                    && pq.selected_options[q].is_empty()
                    && cur < opt_len
                    && custom_empty
                {
                    pq.selected_options[q].insert(cur);
                }
                if pq.current_q + 1 < pq.questions.len() {
                    (pq.current_q, pq.editing_custom) = (pq.current_q + 1, false);
                } else {
                    submit = true;
                }
            }
        }
        if need_blink {
            self.note_user_input();
            return false;
        }
        if !submit {
            return false;
        }
        if let Some(mut pq) = self
            .pending_agent_questions
            .get_mut(&key)
            .and_then(VecDeque::pop_front)
        {
            let answers = pq
                .questions
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    let custom = pq.custom_inputs[i].text.trim().to_string();
                    let cur = pq.cursors[i].min(item.options.len());
                    let mut picked: Vec<_> = pq.selected_options[i]
                        .iter()
                        .filter_map(|&oi| item.options.get(oi).cloned())
                        .collect();
                    let selected = if item.is_multi_select {
                        if !custom.is_empty() {
                            picked.push(custom);
                        }
                        picked
                    } else if cur == item.options.len() && !custom.is_empty() {
                        vec![custom]
                    } else if !picked.is_empty() {
                        picked
                    } else if !custom.is_empty() {
                        vec![custom]
                    } else {
                        item.options.get(cur).cloned().into_iter().collect()
                    };
                    AgentQuestionAnswer {
                        question: item.question.clone(),
                        selected,
                    }
                })
                .collect();
            if let Some(tx) = pq.reply_tx.take() {
                let _ = tx.send(AskBridgeResponse {
                    cancelled: false,
                    answers,
                });
            }
        }
        self.finish_agent_question_queue(
            &key,
            " ✓ 已提交选择，请继续回答队列中的下一项提问 ",
            " ✓ 已提交选择，继续执行 ",
        );
        true
    }

    pub fn agent_question_cancel(&mut self) {
        let ModalState::AgentQuestion { session_key } = &self.modal else {
            return;
        };
        let key = session_key.clone();
        if let Some(mut pq) = self
            .pending_agent_questions
            .get_mut(&key)
            .and_then(VecDeque::pop_front)
            && let Some(tx) = pq.reply_tx.take()
        {
            let _ = tx.send(AskBridgeResponse {
                cancelled: true,
                answers: Vec::new(),
            });
        }
        self.finish_agent_question_queue(&key, " 已跳过本次提问 ", " 已跳过本次提问 ");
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

    pub(crate) fn click_model_family_row(&mut self, vis_row: usize) {
        let clicked = self.hits.model_family_scroll + vis_row;
        let mut close = false;
        let chosen = match &mut self.modal {
            ModalState::Settings {
                tab: SettingsTab::Model,
                catalog,
                family_idx,
                tier_indices,
                ..
            } => catalog.get(clicked).map(|spec| {
                let prev = std::mem::replace(family_idx, clicked);
                let is_orch = spec.family.eq_ignore_ascii_case("Orchestrator");
                close = !is_orch && (!spec.has_multi_tiers || prev == clicked);
                spec.compose_name(tier_indices.get(clicked).copied().unwrap_or(0))
            }),
            _ => None,
        };
        if let Some(chosen) = chosen {
            if is_orchestrator_model(&chosen)
                && let Some(v) = split_model_and_tier(&chosen).1
            {
                let cat = match &self.modal {
                    ModalState::Settings { catalog, .. } => catalog.clone(),
                    _ => Vec::new(),
                };
                self.sync_orchestrator_planner_from_variant(v, &cat);
            }
            self.apply_model(chosen.clone());
            self.set_toast(2400, format!(" ✓ 模型已切换：{chosen} "));
            if close {
                self.close_modal();
            }
        }
    }

    #[rustfmt::skip]
    pub(crate) fn handle_settings_key(&mut self, active: SettingsTab, code: ratatui::crossterm::event::KeyCode) {
        use ratatui::crossterm::event::KeyCode;
        let v_dir = match code { KeyCode::Up | KeyCode::Char('k') => -1, KeyCode::Down | KeyCode::Char('j') => 1, _ => 0 };
        let h_dir = match code { KeyCode::Left | KeyCode::Char('h') => -1, KeyCode::Right | KeyCode::Char('l') => 1, _ => 0 };
        match code {
            KeyCode::Esc => self.close_modal(),
            KeyCode::F(1) if active == SettingsTab::Help => self.close_modal(),
            KeyCode::F(1) => self.switch_settings_tab(SettingsTab::Help),
            KeyCode::Tab => self.step_settings_tab(1),
            KeyCode::BackTab => self.step_settings_tab(-1),
            KeyCode::Char(c @ '1'..='4') => self.switch_settings_tab(SettingsTab::ALL[(c as usize) - ('1' as usize)]),
            KeyCode::Char('u' | 'U') => { let _ = self.trigger_agy_update(); }
            _ => match active {
                SettingsTab::Font if v_dir != 0 => self.step_settings_font_family(v_dir),
                SettingsTab::Font if h_dir != 0 => {
                    let cur = FONT_SIZE_OPTIONS.iter().position(|&s| s == self.ui_settings.font_size).unwrap_or(1);
                    self.select_font_size(FONT_SIZE_OPTIONS[step_u(cur, h_dir, FONT_SIZE_OPTIONS.len().saturating_sub(1))]);
                }
                SettingsTab::Theme if h_dir != 0 => self.step_settings_theme_grid(h_dir, 0),
                SettingsTab::Theme if v_dir != 0 => self.step_settings_theme_grid(0, v_dir),
                SettingsTab::Font | SettingsTab::Theme if code == KeyCode::Enter => self.close_modal(),
                SettingsTab::Help if v_dir != 0 => self.scroll_help(v_dir as i16),
                SettingsTab::Help if matches!(code, KeyCode::PageUp | KeyCode::PageDown) => self.scroll_help(if code == KeyCode::PageUp { -8 } else { 8 }),
                SettingsTab::Help if code == KeyCode::Char(' ') => self.toggle_help_tips(),
                SettingsTab::Help if matches!(code, KeyCode::Enter | KeyCode::Char('q')) => self.close_modal(),
                SettingsTab::Model if v_dir != 0 => if let ModalState::Settings { catalog, family_idx, .. } = &mut self.modal && !catalog.is_empty() {
                    *family_idx = step_u(*family_idx, v_dir, catalog.len() - 1);
                },
                SettingsTab::Model if h_dir != 0 => self.step_model_picker_tier(h_dir, false),
                SettingsTab::Model if code == KeyCode::Enter => self.confirm_model_picker(),
                _ => {}
            },
        }
    }

    #[rustfmt::skip]
    pub(crate) fn handle_agent_question_key(&mut self, key: ratatui::crossterm::event::KeyEvent) {
        use ratatui::crossterm::event::KeyCode;
        if self.active_agent_question().is_some_and(|pq| pq.editing_custom) {
            match key.code {
                KeyCode::Esc => self.agent_question_cancel(),
                KeyCode::Enter => { let _ = self.agent_question_confirm_or_advance(); }
                KeyCode::Up => self.agent_question_step_cursor(-1),
                _ if self.active_agent_question_mut().is_some_and(|pq| {
                    let q = pq.current_q.min(pq.questions.len().saturating_sub(1));
                    pq.custom_inputs.get_mut(q).is_some_and(|b| crate::state::edit_single_line_buffer(b, key))
                }) => self.note_user_input(),
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.agent_question_cancel(),
            KeyCode::Up | KeyCode::Char('k') => self.agent_question_step_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.agent_question_step_cursor(1),
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => self.agent_question_step_tab(1),
            KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => self.agent_question_step_tab(-1),
            KeyCode::Char(' ') => if let Some(r) = self.active_agent_question().map(|pq| pq.cursors[pq.current_q.min(pq.questions.len().saturating_sub(1))]) {
                self.agent_question_toggle_or_select_row(r);
            },
            KeyCode::Char(c @ '1'..='9') => {
                let idx = (c as usize) - ('1' as usize);
                if self.active_agent_question().is_some_and(|pq| idx < pq.questions[pq.current_q.min(pq.questions.len().saturating_sub(1))].options.len()) {
                    self.agent_question_toggle_or_select_row(idx);
                }
            }
            KeyCode::Enter => { let _ = self.agent_question_confirm_or_advance(); }
            _ => {}
        }
    }

    #[rustfmt::skip]
    pub(crate) fn handle_split_pane_modal_key(&mut self, code: ratatui::crossterm::event::KeyCode) {
        use ratatui::crossterm::event::KeyCode;
        let is_doc = matches!(self.modal, ModalState::GlobalConfigDoc { .. });
        match code {
            KeyCode::Esc | KeyCode::Char('q') => self.close_modal(),
            KeyCode::Char('e' | 'E') if is_doc => { let _ = self.open_global_config_doc_in_editor(); }
            KeyCode::Char('o' | 'O') if !is_doc => { let _ = self.open_skills_dir_from_modal(); }
            KeyCode::Char('r' | 'R') => { let _ = if is_doc { self.reload_global_config_doc() } else { self.reload_skills_catalog_modal() }; }
            KeyCode::Char('[' | ']') => self.update_split_left_index(None, if code == KeyCode::Char('[') { -1 } else { 1 }),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab | KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
                let d = if matches!(code, KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab) { -1 } else { 1 };
                if is_doc {
                    self.update_split_left_index(None, d);
                } else if let ModalState::SkillsCatalog { active_tab, .. } = &self.modal {
                    let next = (active_tab.index() as isize + d).rem_euclid(SkillsFilterTab::ALL.len() as isize) as usize;
                    self.switch_skills_filter_tab(SkillsFilterTab::from_index(next));
                }
            }
            KeyCode::Char(c @ '1'..='9') if is_doc => self.update_split_left_index(Some((c as usize) - ('1' as usize)), 0),
            KeyCode::Char(c @ '1'..='4') if !is_doc => self.switch_skills_filter_tab(SkillsFilterTab::ALL[(c as usize) - ('1' as usize)]),
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Down | KeyCode::Char('j') => {
                let d = if matches!(code, KeyCode::Up | KeyCode::Char('k')) { -1 } else { 1 };
                if matches!(&self.modal, ModalState::GlobalConfigDoc { max_scroll, .. } | ModalState::SkillsCatalog { max_scroll, .. } if *max_scroll > 0) {
                    self.scroll_active_modal(d);
                } else {
                    self.update_split_left_index(None, d);
                }
            }
            KeyCode::PageUp | KeyCode::PageDown => self.scroll_active_modal(if code == KeyCode::PageUp { -8 } else { 8 }),
            KeyCode::Home | KeyCode::Char('g') | KeyCode::End | KeyCode::Char('G') => {
                let to_bot = matches!(code, KeyCode::End | KeyCode::Char('G'));
                if let ModalState::GlobalConfigDoc { scroll, max_scroll, .. } | ModalState::SkillsCatalog { scroll, max_scroll, .. } = &mut self.modal {
                    *scroll = if to_bot { *max_scroll } else { 0 };
                }
            }
            _ => {}
        }
    }
}
