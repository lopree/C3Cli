use crate::markdown::{DocOutlineSection, parse_markdown_doc_sections};
use crate::sessions::{
    AgentQuestionAnswer, AgentQuestionItem, AgyTurnOutcome, AgyTurnRequest, AgyUpdateOutcome,
    ArchiveStore, AskBridgeResponse, BtwOutcome, BtwRequest, CategorizedSkillEntry, CpuTickSample,
    DiscoveredAgyModel, ExecutionMode, FxRatesSnapshot, GLOBAL_RULES_TEMPLATE,
    HUMAN_PROFILE_TEMPLATE, HostIpcClient, IncomingAgentQuestion, InstalledSkillInfo,
    LiveTurnActivity, MemUsageSnapshot, ModelFamilySpec, NativeFileDialogOutcome,
    OrchestratorConfig, QuotaInfo, RightFileEntry, RightFileKind, SessionItem, SkillCategory,
    TodoItem, TokenUsageSummary, TranscriptStamp, TurnChildSlot, UiSettings, WindowDimensions,
    alive_persistent_agy_worker_ids, build_model_catalog, build_session_cli_args,
    check_session_transcript_stamp, check_statusline_stamp, collect_right_panel_files,
    collect_token_usage_summary, collect_workspace_files_for_picker,
    collect_workspace_git_diff_summary, compute_cpu_usage_pct, create_session_in_storage,
    delete_session_in_storage, enqueue_host_window_move, enqueue_host_window_resize,
    evict_persistent_agy_worker, extract_live_turn_activity, fetch_cny_fx_rates, format_token_cn,
    format_token_count, format_uploaded_file_token, generate_session_uuid,
    group_sessions_by_workspace_with_pins, has_real_conversation_db, init_picker_selection,
    is_orchestrator_model, is_quota_refresh_in_flight, is_session_locked_by_other_process,
    launch_session_cli_in_default_terminal, load_archive_store, load_collapsed_workspaces,
    load_custom_outline_labels, load_default_model, load_last_session_id, load_orchestrator_config,
    load_pinned_session_ids, load_quota_info, load_session_models, load_session_transcript,
    load_sessions_from_default_db, load_statusline_snapshot, load_today_todos,
    load_window_dimensions_or_default, mask_title_asterisks,
    migrate_custom_session_title_in_storage, now_local_datetime_str,
    orchestrator_variant_to_planner_family, pick_local_files_via_os_dialog,
    planner_family_to_orchestrator_variant, prune_expired_todos, read_proc_meminfo,
    read_proc_stat_cpu, reap_expired_persistent_agy_workers, remove_placeholder_session_in_storage,
    rename_artifact_on_disk, rename_session_in_storage, resolve_agy_binary,
    resolve_initial_session_index, run_agy_turn_cancellable, run_agy_update,
    run_btw_side_question_cancellable, save_archive_store, save_collapsed_workspaces,
    save_custom_outline_labels, save_default_model, save_last_session_id, save_orchestrator_config,
    save_pinned_session_ids, save_private_mode, save_session_models, save_today_todos,
    save_ui_settings, save_window_dimensions, shutdown_all_persistent_agy_workers,
    split_model_and_tier, store_discovered_models_cache, today_local_ymd_str,
    trigger_background_quota_refresh, validate_artifact_filename,
};
use crate::theme::{FONT_OPTIONS, FONT_SIZE_OPTIONS, Theme, ThemePreset};
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::ListState;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarSessionFilter {
    #[default]
    All,
    Working,
    Resident,
    RecentlyActive,
}

impl SidebarSessionFilter {
    pub const ALL_ITEMS: [Self; 4] = [
        Self::All,
        Self::Working,
        Self::Resident,
        Self::RecentlyActive,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Working => "正在工作",
            Self::Resident => "内存常驻",
            Self::RecentlyActive => "最近活跃",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarTreeRow {
    WorkspaceHeader {
        workspace: String,
        label: String,
        count: usize,
        collapsed: bool,
        contains_active: bool,
    },
    SessionLeaf {
        session_idx: usize,
        is_last_in_group: bool,
    },
    FlatSession {
        session_idx: usize,
        workspace_badge: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: MessageRole,
    pub timestamp: String,
    pub thinking: Option<String>,
    pub content: String,
}

/// A single rendered character cell span inside a wrapped composer visual line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualInputChar {
    pub char_idx: usize,
    pub ch: char,
    pub col_start: usize,
    pub width: usize,
}

/// One wrapped visual row of the multi-line composer buffer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VisualInputRow {
    pub chars: Vec<VisualInputChar>,
    pub width: usize,
    pub end_char_idx: usize,
    pub soft_wrapped: bool,
}

impl VisualInputRow {
    pub fn char_idx_for_col(&self, target_col: usize) -> usize {
        if target_col >= self.width {
            return self.end_char_idx;
        }
        self.chars
            .iter()
            .find(|vc| target_col < vc.col_start + vc.width)
            .map(|vc| vc.char_idx)
            .unwrap_or(self.end_char_idx)
    }

    pub fn char_idx_for_mouse_col(&self, rel_col: usize, overwrite_mode: bool) -> usize {
        if rel_col >= self.width {
            return self.end_char_idx;
        }
        if let Some((pos, vc)) = self
            .chars
            .iter()
            .enumerate()
            .find(|(_, vc)| rel_col < vc.col_start + vc.width)
        {
            if overwrite_mode || vc.width <= 1 || rel_col == vc.col_start {
                vc.char_idx
            } else {
                self.chars
                    .get(pos + 1)
                    .map(|next| next.char_idx)
                    .unwrap_or(self.end_char_idx)
            }
        } else {
            self.end_char_idx
        }
    }

    #[cfg(test)]
    pub fn text(&self) -> String {
        self.chars.iter().map(|c| c.ch).collect()
    }
}

/// Shared deterministic visual layout for the composer editor, used by rendering,
/// 4-way arrow movement, and mouse click positioning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualInputLayout {
    pub rows: Vec<VisualInputRow>,
    pub cursor_row: usize,
    pub cursor_col: usize,
}

impl VisualInputLayout {
    pub fn compute(buf: &InputBuffer, wrap_w: usize) -> Self {
        let wrap_w = wrap_w.max(1);
        let total_chars = buf.char_len();
        let clamped_cursor = buf.char_cursor.min(total_chars);

        let mut rows = vec![VisualInputRow::default()];
        let mut row = 0usize;
        let mut col = 0usize;
        let mut cursor_pos: Option<(usize, usize)> = None;

        for (idx, ch) in buf.text.chars().enumerate() {
            if ch == '\n' {
                if idx == clamped_cursor {
                    cursor_pos = Some((row, col));
                }
                rows[row].end_char_idx = idx;
                rows[row].soft_wrapped = false;
                rows.push(VisualInputRow::default());
                row += 1;
                col = 0;
                continue;
            }

            let cw = ch.width().unwrap_or(0);
            if col + cw > wrap_w && col > 0 {
                rows[row].end_char_idx = rows[row].chars.last().map(|c| c.char_idx).unwrap_or(idx);
                rows[row].soft_wrapped = true;
                rows.push(VisualInputRow::default());
                row += 1;
                col = 0;
            }

            if idx == clamped_cursor {
                cursor_pos = Some((row, col));
            }
            rows[row].chars.push(VisualInputChar {
                char_idx: idx,
                ch,
                col_start: col,
                width: cw,
            });
            col += cw;
            rows[row].width = col;
        }

        rows[row].end_char_idx = total_chars;
        rows[row].soft_wrapped = false;

        let (cursor_row, cursor_col) = cursor_pos.unwrap_or((row, col));
        Self {
            rows,
            cursor_row,
            cursor_col,
        }
    }
}

/// UTF-8 safe input buffer with character-index cursor (supports multi-line `\n`).
#[derive(Debug, Default, Clone)]
pub struct InputBuffer {
    pub text: String,
    /// Cursor position measured in Unicode scalar values (`char` count), not bytes.
    pub char_cursor: usize,
    /// Preserved display column during consecutive Up/Down cursor navigation.
    pub preferred_visual_col: Option<usize>,
}

impl InputBuffer {
    pub fn from_text(initial: &str) -> Self {
        let char_cursor = initial.chars().count();
        Self {
            text: initial.to_string(),
            char_cursor,
            preferred_visual_col: None,
        }
    }

    pub fn insert_char(&mut self, c: char) {
        let byte_idx = self.byte_index_at(self.char_cursor);
        self.text.insert(byte_idx, c);
        self.char_cursor += 1;
        self.preferred_visual_col = None;
    }

    pub fn insert_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let byte_idx = self.byte_index_at(self.char_cursor);
        self.text.insert_str(byte_idx, text);
        self.char_cursor += text.chars().count();
        self.preferred_visual_col = None;
    }

    pub fn slice_chars(&self, start: usize, end: usize) -> String {
        let len = self.char_len();
        let s = start.min(len);
        let e = end.min(len);
        if s >= e {
            return String::new();
        }
        let bs = self.byte_index_at(s);
        let be = self.byte_index_at(e);
        self.text[bs..be].to_string()
    }

    pub fn delete_char_range(&mut self, start: usize, end: usize) {
        let len = self.char_len();
        let s = start.min(len);
        let e = end.min(len);
        if s >= e {
            return;
        }
        let bs = self.byte_index_at(s);
        let be = self.byte_index_at(e);
        self.text.replace_range(bs..be, "");
        self.char_cursor = s;
        self.preferred_visual_col = None;
    }

    pub fn replace_char_range(&mut self, start: usize, end: usize, replacement: &str) {
        let len = self.char_len();
        let s = start.min(len);
        let e = end.min(len);
        let (s, e) = if s <= e { (s, e) } else { (e, s) };
        let bs = self.byte_index_at(s);
        let be = self.byte_index_at(e);
        self.text.replace_range(bs..be, replacement);
        self.char_cursor = s + replacement.chars().count();
        self.preferred_visual_col = None;
    }

    pub fn type_char(&mut self, c: char, overwrite: bool) {
        if !overwrite || c == '\n' {
            self.insert_char(c);
            return;
        }
        if let Some(existing) = self.text.chars().nth(self.char_cursor)
            && existing != '\n'
        {
            let start = self.byte_index_at(self.char_cursor);
            let end = self.byte_index_at(self.char_cursor + 1);
            let mut utf8_buf = [0u8; 4];
            let encoded = c.encode_utf8(&mut utf8_buf);
            self.text.replace_range(start..end, encoded);
            self.char_cursor += 1;
            self.preferred_visual_col = None;
        } else {
            self.insert_char(c);
        }
    }

    pub fn backspace(&mut self) {
        if self.char_cursor == 0 {
            self.preferred_visual_col = None;
            return;
        }
        let prev_char = crate::text::prev_grapheme_char_idx(&self.text, self.char_cursor);
        let start = self.byte_index_at(prev_char);
        let end = self.byte_index_at(self.char_cursor);
        self.text.replace_range(start..end, "");
        self.char_cursor = prev_char;
        self.preferred_visual_col = None;
    }

    pub fn delete(&mut self) {
        let len = self.char_len();
        if self.char_cursor >= len {
            self.preferred_visual_col = None;
            return;
        }
        let next_char = crate::text::next_grapheme_char_idx(&self.text, self.char_cursor);
        let start = self.byte_index_at(self.char_cursor);
        let end = self.byte_index_at(next_char);
        self.text.replace_range(start..end, "");
        self.preferred_visual_col = None;
    }

    pub fn move_left(&mut self) {
        self.char_cursor = crate::text::prev_grapheme_char_idx(&self.text, self.char_cursor);
        self.preferred_visual_col = None;
    }

    pub fn move_right(&mut self) {
        let len = self.char_len();
        if self.char_cursor < len {
            self.char_cursor = crate::text::next_grapheme_char_idx(&self.text, self.char_cursor);
        }
        self.preferred_visual_col = None;
    }

    pub fn visual_layout(&self, wrap_w: usize) -> VisualInputLayout {
        VisualInputLayout::compute(self, wrap_w)
    }

    pub fn move_up(&mut self, wrap_w: usize) {
        let layout = self.visual_layout(wrap_w);
        let target_col = *self.preferred_visual_col.get_or_insert(layout.cursor_col);
        if layout.cursor_row > 0 {
            self.char_cursor = layout.rows[layout.cursor_row - 1].char_idx_for_col(target_col);
        }
    }

    pub fn move_down(&mut self, wrap_w: usize) {
        let layout = self.visual_layout(wrap_w);
        let target_col = *self.preferred_visual_col.get_or_insert(layout.cursor_col);
        if layout.cursor_row + 1 < layout.rows.len() {
            self.char_cursor = layout.rows[layout.cursor_row + 1].char_idx_for_col(target_col);
        }
    }

    pub fn move_line_home(&mut self, wrap_w: usize) {
        let layout = self.visual_layout(wrap_w);
        if let Some(vrow) = layout.rows.get(layout.cursor_row) {
            self.char_cursor = vrow
                .chars
                .first()
                .map(|c| c.char_idx)
                .unwrap_or(vrow.end_char_idx);
        }
        self.preferred_visual_col = None;
    }

    pub fn move_line_end(&mut self, wrap_w: usize) {
        let layout = self.visual_layout(wrap_w);
        if let Some(vrow) = layout.rows.get(layout.cursor_row) {
            self.char_cursor = vrow.end_char_idx;
        }
        self.preferred_visual_col = None;
    }

    pub fn home(&mut self) {
        self.char_cursor = 0;
        self.preferred_visual_col = None;
    }

    pub fn end(&mut self) {
        self.char_cursor = self.char_len();
        self.preferred_visual_col = None;
    }

    pub fn take(&mut self) -> String {
        self.char_cursor = 0;
        self.preferred_visual_col = None;
        std::mem::take(&mut self.text)
    }

    /// Display width (terminal columns) of characters before the cursor (single-line helper).
    pub fn cursor_display_width(&self) -> usize {
        self.text
            .chars()
            .take(self.char_cursor)
            .map(|c| c.width().unwrap_or(0))
            .sum()
    }

    pub fn char_len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_index_at(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len())
    }
}

/// Extensible right-click menu actions on a workspace header in the left tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceMenuAction {
    NewSession,
    OpenDirectory,
    OpenTerminal,
    TogglePrivate(bool),
    AddWorkspace,
}

impl WorkspaceMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::NewSession => "新增会话",
            Self::OpenDirectory => "打开对应目录",
            Self::OpenTerminal => "在此打开终端",
            Self::TogglePrivate(true) => "关闭私密模式",
            Self::TogglePrivate(false) => "开启私密模式",
            Self::AddWorkspace => "添加新工作区",
        }
    }
}

/// Visual row inside the docked bottom「归档」virtual folder tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveTreeRow {
    FolderHeader {
        folder_name: String,
        count: usize,
        collapsed: bool,
        contains_active: bool,
    },
    SessionLeaf {
        session_idx: usize,
        folder_name: Option<String>,
        is_last_in_group: bool,
    },
}

/// Right-click menu actions on the docked bottom `归档` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveHeaderMenuAction {
    CreateFolder,
    ToggleExpand(bool),
}

impl ArchiveHeaderMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::CreateFolder => "新建虚拟文件夹",
            Self::ToggleExpand(true) => "折叠归档",
            Self::ToggleExpand(false) => "展开归档",
        }
    }
}

/// Right-click menu actions on a virtual folder inside `归档`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFolderMenuAction {
    Rename,
    Delete,
}

impl ArchiveFolderMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rename => "重命名文件夹",
            Self::Delete => "删除文件夹",
        }
    }
}

/// Target choices in the「移动到...」sub-menu for an archived session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveMoveTarget {
    ArchiveRoot,
    ExistingFolder(String),
    CreateNewFolder,
}

/// Right-click menu actions on an individual session row in the left tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMenuAction {
    Rename,
    TogglePin(bool),
    ReleaseWorker,
    MoveToArchiveFolder,
    ToggleArchive(bool),
    TogglePrivate(bool),
    Delete,
}

impl SessionMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rename => "重命名会话",
            Self::TogglePin(true) => "取消置顶",
            Self::TogglePin(false) => "置顶会话",
            Self::ReleaseWorker => "释放内存进程",
            Self::MoveToArchiveFolder => "移动到...",
            Self::ToggleArchive(true) => "取消归档",
            Self::ToggleArchive(false) => "归档会话",
            Self::TogglePrivate(true) => "关闭私密模式",
            Self::TogglePrivate(false) => "开启私密模式",
            Self::Delete => "删除会话",
        }
    }
}

/// Right-click menu actions on entries in the bottom-right `改动与产物` panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightFileMenuAction {
    RenameArtifact,
    OpenDirectory,
}

impl RightFileMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::RenameArtifact => "重命名产物",
            Self::OpenDirectory => "打开所在目录",
        }
    }
}

/// Right-click menu actions on a daily item inside the left-bottom `TODO` panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TodoMenuAction {
    Delete,
    Copy,
}

impl TodoMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Delete => "删除待办",
            Self::Copy => "复制待办",
        }
    }
}

/// Right-click menu actions inside the bottom-center composer input box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerMenuAction {
    Copy,
    Cut,
    Paste,
    SelectAll,
}

impl ComposerMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Copy => "复制",
            Self::Cut => "剪切",
            Self::Paste => "粘贴",
            Self::SelectAll => "全选",
        }
    }
}

/// Switchable browser-style tabs on the left-bottom card (`TODO` / `汇率` / `定时任务`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeftBottomTab {
    #[default]
    Todo,
    FxRates,
    Schedules,
}

impl LeftBottomTab {
    pub fn index(self) -> usize {
        match self {
            Self::Todo => 0,
            Self::FxRates => 1,
            Self::Schedules => 2,
        }
    }
}

/// Clickable entries in the left-top global configuration card (`规则` / `技能` / `MCP` / `About Me`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopConfigItem {
    Rules,
    Skills,
    Mcp,
    AboutMe,
}

/// Filter tabs inside the categorized Global Config `技能列表` modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillsFilterTab {
    #[default]
    All,
    Builtin,
    ThirdParty,
    Workspace,
}

impl SkillsFilterTab {
    pub const ALL: &'static [Self] = &[Self::All, Self::Builtin, Self::ThirdParty, Self::Workspace];

    pub fn title(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Builtin => "官方自带",
            Self::ThirdParty => "第三方",
            Self::Workspace => "工作区",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Builtin => 1,
            Self::ThirdParty => 2,
            Self::Workspace => 3,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL[idx % Self::ALL.len()]
    }
}

/// Left-pane repository/source bucket inside the two-pane `技能列表` modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRepoGroup {
    pub label: String,
    pub category: SkillCategory,
    pub count: usize,
    pub repo_key: Option<String>,
}

/// Groups discovered skills by GitHub repository / install source for the active filter tab.
pub fn compute_skill_repo_groups(
    entries: &[CategorizedSkillEntry],
    active_tab: SkillsFilterTab,
) -> Vec<SkillRepoGroup> {
    let mut groups: Vec<SkillRepoGroup> = Vec::new();
    let builtin_n = entries
        .iter()
        .filter(|e| e.category == SkillCategory::Builtin)
        .count();
    let ws_n = entries
        .iter()
        .filter(|e| e.category == SkillCategory::Workspace)
        .count();

    if matches!(active_tab, SkillsFilterTab::All | SkillsFilterTab::Builtin) && builtin_n > 0 {
        groups.push(SkillRepoGroup {
            label: SkillCategory::Builtin.title().to_string(),
            category: SkillCategory::Builtin,
            count: builtin_n,
            repo_key: None,
        });
    }

    if matches!(
        active_tab,
        SkillsFilterTab::All | SkillsFilterTab::ThirdParty
    ) {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for e in entries
            .iter()
            .filter(|e| e.category == SkillCategory::ThirdParty)
        {
            *counts.entry(e.repo_group.clone()).or_insert(0) += 1;
        }
        let mut buckets: Vec<(String, usize)> = counts.into_iter().collect();
        buckets.sort_by(|a, b| {
            let a_local = a.0 == "本地自定义 / 独立技能";
            let b_local = b.0 == "本地自定义 / 独立技能";
            a_local
                .cmp(&b_local)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()))
        });
        for (repo, cnt) in buckets {
            groups.push(SkillRepoGroup {
                label: repo.clone(),
                category: SkillCategory::ThirdParty,
                count: cnt,
                repo_key: Some(repo),
            });
        }
    }

    if matches!(
        active_tab,
        SkillsFilterTab::All | SkillsFilterTab::Workspace
    ) && ws_n > 0
    {
        groups.push(SkillRepoGroup {
            label: SkillCategory::Workspace.title().to_string(),
            category: SkillCategory::Workspace,
            count: ws_n,
            repo_key: None,
        });
    }

    groups
}

/// Right-click context menu actions on an item inside the right-column `对话大纲`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlineMenuAction {
    Jump,
    Edit,
    Reset,
}

impl OutlineMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Jump => "跳转到此轮对话",
            Self::Edit => "编辑大纲内容",
            Self::Reset => "恢复默认摘要",
        }
    }
}

/// Switchable browser-style tabs on the right-sidebar panel (`对话大纲` vs `改动与产物`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RightSidebarTab {
    #[default]
    Outline,
    Files,
}

impl RightSidebarTab {
    pub fn index(self) -> usize {
        match self {
            Self::Outline => 0,
            Self::Files => 1,
        }
    }
}

/// Switchable browser-style tabs on the right-top standalone `Token统计` panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TokenStatsTab {
    #[default]
    Heatmap,
    CurrentSession,
    Today,
    AllTime,
}

impl TokenStatsTab {
    pub const ALL: &'static [TokenStatsTab] = &[
        Self::Heatmap,
        Self::CurrentSession,
        Self::Today,
        Self::AllTime,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::Heatmap => 0,
            Self::CurrentSession => 1,
            Self::Today => 2,
            Self::AllTime => 3,
        }
    }
}

/// Hit-test metadata for one visible visual line inside the `TODO` card.
#[derive(Debug, Clone, Copy)]
pub struct TodoVisualRowHit {
    pub row_rect: Rect,
    pub checkbox_rect: Option<Rect>,
    pub todo_id: u64,
}

/// Document position inside the rendered chat line stream (`line` index + 0-based display column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub line: usize,
    pub col: u16,
}

/// Active or completed mouse text selection inside the middle conversation window.
#[derive(Debug, Clone, Copy)]
pub struct ChatSelection {
    pub anchor: TextPos,
    pub focus: TextPos,
    pub dragging: bool,
}

impl ChatSelection {
    pub fn ordered(self) -> (TextPos, TextPos) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub fn is_non_empty(self) -> bool {
        self.anchor != self.focus
    }
}

/// Active or completed mouse/keyboard text selection inside the bottom-center composer input box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComposerSelection {
    pub anchor: usize,
    pub focus: usize,
    pub dragging: bool,
}

impl ComposerSelection {
    pub fn ordered(self) -> (usize, usize) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub fn is_non_empty(self) -> bool {
        self.anchor != self.focus
    }
}

/// Sub-tabs inside the unified top-right `[ 设置 ]` modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Font,
    Theme,
    Help,
    Model,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 4] = [
        SettingsTab::Font,
        SettingsTab::Theme,
        SettingsTab::Help,
        SettingsTab::Model,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Font => "字体设置",
            Self::Theme => "主题配色",
            Self::Help => "Help 提醒",
            Self::Model => "模型切换",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Font => 0,
            Self::Theme => 1,
            Self::Help => 2,
            Self::Model => 3,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        Self::ALL[idx % Self::ALL.len()]
    }
}

/// Non-blocking `/btw` pull-out card state rendered at the bottom of the right column.
#[derive(Debug, Clone)]
pub struct BtwDrawerState {
    pub question: String,
    pub model_label: String,
    pub answer: Option<String>,
    pub error: Option<String>,
    pub scroll: u16,
    pub max_scroll: u16,
    pub opened_at: Instant,
}

/// Interactive `ask_question` prompt intercepted mid-turn via `PreToolUse` hook bridge.
#[derive(Debug, Clone)]
pub struct PendingAgentQuestion {
    #[allow(dead_code)]
    pub request_id: String,
    pub session_id: String,
    pub conversation_id: String,
    pub questions: Vec<AgentQuestionItem>,
    pub current_q: usize,
    pub cursors: Vec<usize>,
    pub selected_options: Vec<BTreeSet<usize>>,
    pub custom_inputs: Vec<InputBuffer>,
    pub editing_custom: bool,
    pub reply_tx: Option<mpsc::Sender<AskBridgeResponse>>,
}

#[derive(Debug, Clone)]
pub enum PopupMenuKind {
    Workspace {
        workspace: String,
        workspace_label: String,
        items: Vec<WorkspaceMenuAction>,
    },
    SidebarFilter,
    Session {
        session_id: String,
        session_title: String,
        items: Vec<SessionMenuAction>,
    },
    ArchiveHeader {
        items: Vec<ArchiveHeaderMenuAction>,
    },
    ArchiveFolder {
        folder_name: String,
        items: Vec<ArchiveFolderMenuAction>,
    },
    MoveArchiveSession {
        session_id: String,
        items: Vec<ArchiveMoveTarget>,
    },
    RightFile {
        file_idx: usize,
        title: String,
        items: Vec<RightFileMenuAction>,
    },
    Todo {
        todo_id: u64,
        todo_title: String,
        items: Vec<TodoMenuAction>,
    },
    Composer {
        items: Vec<ComposerMenuAction>,
    },
    Outline {
        turn_idx: usize,
        title: String,
        items: Vec<OutlineMenuAction>,
    },
}

#[derive(Debug, Clone)]
pub struct PopupMenuState {
    pub anchor_x: u16,
    pub anchor_y: u16,
    pub selected: usize,
    pub kind: PopupMenuKind,
}

impl PopupMenuState {
    pub fn new(anchor_x: u16, anchor_y: u16, selected: usize, kind: PopupMenuKind) -> Self {
        Self {
            anchor_x,
            anchor_y,
            selected,
            kind,
        }
    }

    pub fn len(&self) -> usize {
        match &self.kind {
            PopupMenuKind::Workspace { items, .. } => items.len(),
            PopupMenuKind::SidebarFilter => SidebarSessionFilter::ALL_ITEMS.len(),
            PopupMenuKind::Session { items, .. } => items.len(),
            PopupMenuKind::ArchiveHeader { items } => items.len(),
            PopupMenuKind::ArchiveFolder { items, .. } => items.len(),
            PopupMenuKind::MoveArchiveSession { items, .. } => items.len(),
            PopupMenuKind::RightFile { items, .. } => items.len(),
            PopupMenuKind::Todo { items, .. } => items.len(),
            PopupMenuKind::Composer { items } => items.len(),
            PopupMenuKind::Outline { items, .. } => items.len(),
        }
    }

    pub fn step_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn step_down(&mut self) {
        if self.selected + 1 < self.len() {
            self.selected += 1;
        }
    }
}

#[derive(Debug, Clone)]
pub enum PromptKind {
    RenameSession {
        session_id: String,
    },
    AddWorkspace,
    CreateArchiveFolder {
        move_session_id: Option<String>,
    },
    RenameArchiveFolder {
        old_name: String,
    },
    RenameArtifact {
        file_idx: usize,
        old_path: PathBuf,
        old_label: String,
    },
    EditOutlineItem {
        session_id: String,
        turn_idx: usize,
    },
}

#[derive(Debug, Clone)]
pub struct PromptModalState {
    pub input: InputBuffer,
    pub error: Option<String>,
    pub kind: PromptKind,
}

#[derive(Debug, Clone)]
pub enum ConfirmKind {
    DeleteSession { session_id: String, title: String },
    Quit,
}

#[derive(Debug, Clone, Default)]
pub enum ModalState {
    #[default]
    None,
    /// Unified popup/context/filter menu replacing 10 homogeneous menu variants.
    PopupMenu(PopupMenuState),
    /// Unified single-line text input modal replacing 6 homogeneous prompt variants.
    Prompt(PromptModalState),
    /// Unified confirmation modal replacing `ConfirmDeleteSession` & `ConfirmQuit`.
    Confirm(ConfirmKind),
    FilePicker {
        all_files: Vec<String>,
        filter: InputBuffer,
        filtered: Vec<String>,
        selected: usize,
        list_scroll: usize,
    },
    /// Unified top-right `[ 设置 ]` modal with 4 switchable sub-pages.
    Settings {
        tab: SettingsTab,
        font_cursor: usize,
        theme_cursor: usize,
        help_scroll: u16,
        catalog: Vec<ModelFamilySpec>,
        family_idx: usize,
        tier_indices: Vec<usize>,
    },
    /// Ephemeral `/btw` side-question expanded into a wide centered modal view.
    Btw,
    /// Rendered Markdown preview modal for `GEMINI.md` (`规则`) or `HUMAN.md` (`About Me`).
    GlobalConfigDoc {
        item: TopConfigItem,
        title: String,
        file_path: PathBuf,
        content: String,
        sections: Vec<DocOutlineSection>,
        selected_section: usize,
        outline_scroll: u16,
        scroll: u16,
        max_scroll: u16,
    },
    /// Categorized skills catalog modal triggered by left-top `技能`.
    SkillsCatalog {
        skills_dir: PathBuf,
        entries: Vec<CategorizedSkillEntry>,
        active_tab: SkillsFilterTab,
        selected_group: usize,
        group_scroll: u16,
        scroll: u16,
        max_scroll: u16,
    },
    AgentQuestion {
        session_key: String,
    },
    McpPlaceholder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashCommandSource {
    Local,
    Agy,
    Skill,
}

impl SlashCommandSource {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Local => "[本地]",
            Self::Agy => "[AGY]",
            Self::Skill => "[技能]",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SlashCommandSpec {
    pub cmd: &'static str,
    pub aliases: &'static [&'static str],
    pub arg_hint: &'static str,
    pub summary: &'static str,
    pub source: SlashCommandSource,
    pub requires_arg: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashSuggestionItem {
    pub display_cmd: String,
    pub alias_hint: String,
    pub arg_hint: String,
    pub summary: String,
    pub fill_text: String,
    pub source: SlashCommandSource,
    pub requires_arg: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashPopupState {
    Hidden,
    CandidateList {
        items: Vec<SlashSuggestionItem>,
        is_subarg: bool,
    },
    UsageHint {
        cmd_usage: String,
        badge: &'static str,
        summary: String,
    },
}

pub const SLASH_COMMANDS: &[SlashCommandSpec] = &[
    // Local zero-cost UI commands
    SlashCommandSpec {
        cmd: "/todo",
        aliases: &[],
        arg_hint: "<待办内容>",
        summary: "添加今日待办到左下角 TODO（纯本地零额度）",
        source: SlashCommandSource::Local,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/tokens",
        aliases: &["/token"],
        arg_hint: "",
        summary: "切换到右上角「Token统计」总计页查看消耗排行",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/fx",
        aliases: &["/rates"],
        arg_hint: "",
        summary: "切换到左下角「汇率」标签页查看实时外币换算",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/usage",
        aliases: &["/quota"],
        arg_hint: "",
        summary: "查看 5h / 周剩余配额并在后台同步最新额度",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/model",
        aliases: &[],
        arg_hint: "[模型名]",
        summary: "打开模型面板或直接切换到指定模型（Ctrl+O / F3）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/effort",
        aliases: &[],
        arg_hint: "[low|medium|high]",
        summary: "切换当前模型的思考推理强度挡位",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/mode",
        aliases: &[],
        arg_hint: "[auto|plan]",
        summary: "切换 Auto 自动执行 / Plan 只读规划模式（Ctrl+P）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/new",
        aliases: &[],
        arg_hint: "[会话标题]",
        summary: "在当前工作区下新建会话",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/rename",
        aliases: &[],
        arg_hint: "[新名称]",
        summary: "重命名当前选中会话（F2）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/settings",
        aliases: &["/config", "/set"],
        arg_hint: "",
        summary: "打开统一设置面板（字体 / 主题 / 帮助 / 模型）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/theme",
        aliases: &[],
        arg_hint: "",
        summary: "直达设置面板「主题配色」页",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/font",
        aliases: &[],
        arg_hint: "",
        summary: "直达设置面板「字体设置」页",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/clear",
        aliases: &[],
        arg_hint: "",
        summary: "清空当前屏幕对话显示",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/refresh",
        aliases: &[],
        arg_hint: "",
        summary: "刷新工作区会话、改动产物、技能与配额（F5）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/fold",
        aliases: &[],
        arg_hint: "",
        summary: "折叠或展开当前所属工作区（F4）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/delete",
        aliases: &[],
        arg_hint: "",
        summary: "确认并删除当前选中会话（Ctrl+D）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/anim",
        aliases: &[],
        arg_hint: "",
        summary: "开关预览等待动画效果",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/update",
        aliases: &["/agy-update"],
        arg_hint: "",
        summary: "在线检查并更新底层 agy CLI 版本，自动同步最新模型列表",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/help",
        aliases: &["/h"],
        arg_hint: "",
        summary: "在对话流显示完整命令与快捷键指南",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/quit",
        aliases: &["/exit", "/q"],
        arg_hint: "",
        summary: "保存状态并退出客户端",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    // Native CLI features integrated directly into this UI
    SlashCommandSpec {
        cmd: "/btw",
        aliases: &[],
        arg_hint: "<顺便问的问题>",
        summary: "顺便问一句（右侧下方拉出卡片回答，不打断主任务、不污染当前对话）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/context",
        aliases: &[],
        arg_hint: "",
        summary: "查看当前会话上下文窗口占用明细与压缩建议",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/thinking",
        aliases: &[],
        arg_hint: "[on|off]",
        summary: "开关展开显示 AI 思考过程（Ctrl+T）",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/copy",
        aliases: &[],
        arg_hint: "[btw]",
        summary: "复制最新 AI 回复全文，或 /copy btw 复制顺便问回答",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/diff",
        aliases: &[],
        arg_hint: "",
        summary: "查看当前工作区 Git 改动概览并刷新右侧产物",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/open",
        aliases: &[],
        arg_hint: "<文件路径>",
        summary: "用系统默认程序打开指定文件或目录",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/add-dir",
        aliases: &[],
        arg_hint: "[目录路径]",
        summary: "添加工作区目录或打开新增工作区弹窗",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/mcp",
        aliases: &[],
        arg_hint: "",
        summary: "打开 MCP 服务管理面板",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/tasks",
        aliases: &[],
        arg_hint: "",
        summary: "切换到左下角「定时任务」标签页",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/cli",
        aliases: &[],
        arg_hint: "",
        summary: "在系统默认终端打开当前会话的 agy CLI 原生界面",
        source: SlashCommandSource::Local,
        requires_arg: false,
    },
    // Native `agy` synced workflow & CLI commands
    SlashCommandSpec {
        cmd: "/compact",
        aliases: &[],
        arg_hint: "",
        summary: "压缩总结长对话上下文，释放窗口节省配额",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/plan",
        aliases: &[],
        arg_hint: "<复杂任务>",
        summary: "让 AI 先做分步方案规划，确认后再执行",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/goal",
        aliases: &[],
        arg_hint: "<长程目标>",
        summary: "深度长时自治执行，不达目标不轻易停止",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/boost",
        aliases: &[],
        arg_hint: "<疑难课题>",
        summary: "开启多视角深度思考、策略规划与严密验证",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/grill-me",
        aliases: &[],
        arg_hint: "[方案或想法]",
        summary: "通过交互式追问访谈对齐设计细节与决策",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/teamwork",
        aliases: &[],
        arg_hint: "<大型项目>",
        summary: "启动多智能体团队并行协作完成复杂工程",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/learn",
        aliases: &[],
        arg_hint: "[经验说明]",
        summary: "将本次纠正或配置沉淀为后续长期复用经验",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/schedule",
        aliases: &[],
        arg_hint: "<定时指令>",
        summary: "创建周期性计划任务或一次性倒计时提醒",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/automation",
        aliases: &[],
        arg_hint: "<定时需求>",
        summary: "交互式创建周期性后台定时自动化任务",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/swarm",
        aliases: &[],
        arg_hint: "<协作任务>",
        summary: "启动多智能体 Swarm 协作看板",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/codesearch",
        aliases: &[],
        arg_hint: "<关键词>",
        summary: "在当前工作区中快速检索代码（支持 -F 字面搜索）",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/fork",
        aliases: &[],
        arg_hint: "[新标题]",
        summary: "从当前会话分叉出一个新分支继续探索",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/rewind",
        aliases: &[],
        arg_hint: "",
        summary: "回退当前会话到之前的检查点",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/remote-control",
        aliases: &[],
        arg_hint: "[on|off]",
        summary: "开启或管理 CLI 远程控制连接",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/browser",
        aliases: &[],
        arg_hint: "<网页任务>",
        summary: "调用浏览器检索网页或交互测试 Web 应用",
        source: SlashCommandSource::Agy,
        requires_arg: true,
    },
    SlashCommandSpec {
        cmd: "/skills",
        aliases: &[],
        arg_hint: "",
        summary: "由 agy 列出当前环境全部可用 Skills 清单",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/projects",
        aliases: &[],
        arg_hint: "",
        summary: "查看与管理 Antigravity 项目",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/statusline",
        aliases: &[],
        arg_hint: "",
        summary: "查看或配置状态栏显示",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/voice",
        aliases: &[],
        arg_hint: "[选项]",
        summary: "查看或调整语音交互配置",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/credits",
        aliases: &[],
        arg_hint: "",
        summary: "查询账户剩余 G1 积分与升级链接",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/changelog",
        aliases: &[],
        arg_hint: "",
        summary: "查看 Antigravity CLI 版本更新日志",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/agents",
        aliases: &[],
        arg_hint: "",
        summary: "列出当前可用的自定义子智能体",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/hooks",
        aliases: &[],
        arg_hint: "",
        summary: "查看或管理生命周期事件 Hooks 配置",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/permissions",
        aliases: &[],
        arg_hint: "",
        summary: "查看当前工具执行权限策略",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/plugin",
        aliases: &[],
        arg_hint: "[子命令]",
        summary: "查看与管理已安装的 Antigravity 插件",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
    SlashCommandSpec {
        cmd: "/logout",
        aliases: &[],
        arg_hint: "",
        summary: "退出当前登录账号",
        source: SlashCommandSource::Agy,
        requires_arg: false,
    },
];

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

/// A user prompt turn recorded during chat layout for the right-top `对话大纲` panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    pub summary: String,
    pub line_offset: usize,
}

/// A pure-copy pill target (`[复制全文]` / `[复制代码]`) stored in `ChatRenderCache` coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyTarget {
    pub line_offset: usize,
    pub col_start: u16,
    pub col_end: u16,
    pub raw_text: String,
    pub toast_label: &'static str,
}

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

struct ActiveAgyTurn {
    session_id: String,
    user_prompt: String,
    user_timestamp: String,
    started_at: Instant,
    rx: Receiver<AgyTurnOutcome>,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
}

struct ActiveBtwTurn {
    question: String,
    model_label: String,
    started_at: Instant,
    rx: Receiver<BtwOutcome>,
    cancel_flag: Arc<AtomicBool>,
    child_slot: TurnChildSlot,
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
    fx_refresh_manual: bool,
    last_fx_refresh_check: Instant,
    right_files_in_flight: bool,
    bg_tx: Sender<BgEvent>,
    bg_rx: Receiver<BgEvent>,
    pub bg_wakeup: Arc<AtomicBool>,
    pub host_ipc: Option<HostIpcClient>,
    pub context_tokens: u64,
    pub context_limit_tokens: u64,
    pub token_speed_tps: Option<f64>,
    pub transcript_pending: bool,
    pub local_pending_reply: Option<(Instant, String)>,
    pub live_turn_activity: LiveTurnActivity,
    live_activity_session_id: Option<String>,
    live_activity_last_poll_at: Instant,
    /// When `true` (default in production), pressing Enter invokes `agy` for real AI conversation!
    pub live_backend: bool,
    pub agy_version: Option<String>,
    pub agy_update_in_flight: bool,
    active_agy_turns: HashMap<String, ActiveAgyTurn>,
    pub resident_pool_session_ids: HashSet<String>,
    last_pool_reap_at: Instant,
    ask_question_rx: Option<Receiver<IncomingAgentQuestion>>,
    pub pending_agent_questions: HashMap<String, VecDeque<PendingAgentQuestion>>,
    active_btw_turn: Option<ActiveBtwTurn>,
    pub btw_drawer: Option<BtwDrawerState>,
    pub btw_scrollbar_dragging: bool,
    pub last_btw_qa: Option<(String, String, String)>,
    pending_session_notices: HashMap<String, Vec<ChatMessage>>,
    file_dialog_rx: Option<Receiver<NativeFileDialogOutcome>>,
    pub demo_anim: bool,
    pub anim_started_at: Instant,
    pub window_dims: WindowDimensions,
    pub window_move_offset: (i32, i32),
    pub window_maximized: bool,
    pub window_action_seq: u64,
    pub last_window_action: Option<&'static str>,
    last_synced_window_state: String,
    last_kb_resize_at: Option<Instant>,
    boot_time: Instant,
    last_input_at: Instant,
    last_fs_poll: Instant,
    last_files_poll: Instant,
    last_quota_poll: Instant,
    last_sys_poll: Instant,
    prev_cpu_sample: Option<CpuTickSample>,
    initial_cpu_delta_done: bool,
    pub sys_cpu_pct: Option<f64>,
    pub sys_mem: Option<MemUsageSnapshot>,
    pub logged_in_account: Option<String>,
    last_account_poll: Instant,
    last_transcript_stamp: Option<TranscriptStamp>,
    last_statusline_stamp: Option<TranscriptStamp>,
    last_statusline_tokens: Option<(String, u64, Instant)>,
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
            live_backend: true,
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

    /// Resets the blink phase so the underline cursor stays solid while actively typing.
    pub fn note_user_input(&mut self) {
        self.last_input_at = Instant::now();
    }

    pub fn effective_composer_wrap_width(&self) -> usize {
        self.composer_wrap_width.max(1)
    }

    pub fn toggle_overwrite_mode(&mut self) {
        self.overwrite_mode = !self.overwrite_mode;
        self.note_user_input();
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(1800),
            if self.overwrite_mode {
                " ⌨ 光标模式：改写/覆盖 (OVR) ".into()
            } else {
                " ⌨ 光标模式：插入 (INS) ".into()
            },
        ));
    }

    fn composer_char_idx_at(
        &self,
        target_visual_row: usize,
        rel_col: usize,
        for_drag: bool,
    ) -> usize {
        let layout = self
            .input
            .visual_layout(self.effective_composer_wrap_width());
        if target_visual_row >= layout.rows.len() {
            self.input.char_len()
        } else {
            let vrow = &layout.rows[target_visual_row];
            if for_drag && rel_col >= vrow.width && vrow.soft_wrapped {
                vrow.chars
                    .last()
                    .map(|c| c.char_idx + 1)
                    .unwrap_or(vrow.end_char_idx)
            } else {
                vrow.char_idx_for_mouse_col(
                    rel_col,
                    if for_drag { false } else { self.overwrite_mode },
                )
            }
        }
    }

    pub fn clear_composer_selection(&mut self) {
        self.composer_selection = None;
    }

    pub fn composer_selected_range(&self) -> Option<(usize, usize)> {
        let sel = self.composer_selection?;
        let len = self.input.char_len();
        let (s, e) = sel.ordered();
        let s = s.min(len);
        let e = e.min(len);
        (s < e).then_some((s, e))
    }

    pub fn composer_selected_text(&self) -> Option<String> {
        let (s, e) = self.composer_selected_range()?;
        let txt = self.input.slice_chars(s, e);
        (!txt.is_empty()).then_some(txt)
    }

    pub fn select_all_composer(&mut self) {
        let len = self.input.char_len();
        if len == 0 {
            self.composer_selection = None;
            return;
        }
        self.chat_selection = None;
        self.input.char_cursor = len;
        self.input.preferred_visual_col = None;
        self.composer_selection = Some(ComposerSelection {
            anchor: 0,
            focus: len,
            dragging: false,
        });
    }

    pub fn delete_composer_selection(&mut self) -> bool {
        let Some((s, e)) = self.composer_selected_range() else {
            self.composer_selection = None;
            return false;
        };
        self.input.delete_char_range(s, e);
        self.composer_selection = None;
        self.on_composer_text_edited();
        true
    }

    pub fn paste_into_composer(&mut self, pasted: &str) {
        let normalized = pasted.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() {
            return;
        }
        if let Some((s, e)) = self.composer_selected_range() {
            self.input.replace_char_range(s, e, &normalized);
        } else {
            self.input.insert_str(&normalized);
        }
        self.composer_selection = None;
        self.on_composer_text_edited();
        self.note_user_input();
    }

    pub fn paste_from_clipboard(&mut self, use_os_clipboard: bool) -> bool {
        let content = if use_os_clipboard {
            read_text_from_clipboard().or_else(|| self.last_copied_text.clone())
        } else {
            self.last_copied_text.clone()
        };
        let Some(txt) = content.filter(|t| !t.is_empty()) else {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(1800),
                " ℹ 剪贴板为空 ".into(),
            ));
            return false;
        };
        self.paste_into_composer(&txt);
        true
    }

    pub fn copy_composer_selection_or_all(&mut self, copy_to_os: bool) -> bool {
        if let Some(selected) = self.composer_selected_text() {
            self.copy_snippet(&selected, "已复制选中输入", copy_to_os);
            return true;
        }
        if !self.input.text.is_empty() {
            let full = self.input.text.clone();
            self.copy_snippet(&full, "已复制输入框内容", copy_to_os);
            return true;
        }
        false
    }

    pub fn cut_composer_selection(&mut self, copy_to_os: bool) -> bool {
        let Some((s, e)) = self.composer_selected_range() else {
            return false;
        };
        let selected = self.input.slice_chars(s, e);
        if selected.is_empty() {
            return false;
        }
        self.copy_snippet(&selected, "已剪切选中输入", copy_to_os);
        self.input.delete_char_range(s, e);
        self.composer_selection = None;
        self.on_composer_text_edited();
        self.note_user_input();
        true
    }

    pub fn start_composer_selection_at(&mut self, target_visual_row: usize, rel_col: usize) {
        self.chat_selection = None;
        let idx = self.composer_char_idx_at(target_visual_row, rel_col, false);
        self.input.char_cursor = idx;
        self.input.preferred_visual_col = None;
        self.composer_selection = Some(ComposerSelection {
            anchor: idx,
            focus: idx,
            dragging: true,
        });
        self.note_user_input();
    }

    pub fn update_composer_selection_at(&mut self, ed_rect: Rect, x: u16, y: u16) {
        if !self.composer_selection.is_some_and(|s| s.dragging) {
            return;
        }
        let visible_h = ed_rect.height.max(1) as usize;
        let layout = self
            .input
            .visual_layout(self.effective_composer_wrap_width());
        let max_scroll = layout.rows.len().saturating_sub(visible_h);
        if y < ed_rect.y {
            self.composer_scroll_y = self.composer_scroll_y.saturating_sub(1);
        } else if y >= ed_rect.bottom() {
            self.composer_scroll_y = (self.composer_scroll_y + 1).min(max_scroll);
        }
        let clamped_y = y.clamp(ed_rect.y, ed_rect.bottom().saturating_sub(1));
        let target_row = self.composer_scroll_y + (clamped_y - ed_rect.y) as usize;
        let rel_col = x.saturating_sub(ed_rect.x.saturating_add(2)) as usize;
        let idx = self.composer_char_idx_at(target_row, rel_col, true);
        if let Some(sel) = &mut self.composer_selection {
            sel.focus = idx;
        }
        self.input.char_cursor = idx;
        self.input.preferred_visual_col = None;
        self.note_user_input();
    }

    pub fn finish_composer_selection(&mut self) {
        if let Some(mut sel) = self.composer_selection {
            sel.dragging = false;
            self.composer_selection = sel.is_non_empty().then_some(sel);
        }
    }

    pub fn extend_composer_selection_with<F: FnOnce(&mut InputBuffer)>(&mut self, mover: F) {
        let anchor = self
            .composer_selection
            .map(|s| s.anchor)
            .unwrap_or(self.input.char_cursor);
        mover(&mut self.input);
        let focus = self.input.char_cursor;
        self.composer_selection = (anchor != focus).then_some(ComposerSelection {
            anchor,
            focus,
            dragging: false,
        });
        self.note_user_input();
    }

    pub fn open_composer_context_menu(&mut self, anchor_x: u16, anchor_y: u16) {
        self.chat_selection = None;
        let items = if self.input.text.is_empty() {
            vec![ComposerMenuAction::Paste]
        } else {
            vec![
                ComposerMenuAction::Copy,
                ComposerMenuAction::Cut,
                ComposerMenuAction::Paste,
                ComposerMenuAction::SelectAll,
            ]
        };
        self.modal = ModalState::PopupMenu(PopupMenuState::new(
            anchor_x,
            anchor_y,
            0,
            PopupMenuKind::Composer { items },
        ));
    }

    pub fn execute_composer_menu_action(&mut self, action: ComposerMenuAction, persist: bool) {
        match action {
            ComposerMenuAction::Copy => {
                let _ = self.copy_composer_selection_or_all(persist);
            }
            ComposerMenuAction::Cut => {
                if !self.cut_composer_selection(persist) && !self.input.text.is_empty() {
                    let full = self.input.text.clone();
                    self.copy_snippet(&full, "已剪切输入框内容", persist);
                    self.input = InputBuffer::default();
                    self.composer_selection = None;
                    self.on_composer_text_edited();
                    self.note_user_input();
                }
            }
            ComposerMenuAction::Paste => {
                let _ = self.paste_from_clipboard(persist);
            }
            ComposerMenuAction::SelectAll => {
                self.select_all_composer();
                self.note_user_input();
            }
        }
    }

    /// Smooth 530ms underline blink rhythm (always visible for 500ms right after any key edit).
    pub fn cursor_blink_visible(&self) -> bool {
        if self.last_input_at.elapsed() < Duration::from_millis(500) {
            return true;
        }
        (self.boot_time.elapsed().as_millis() / 530).is_multiple_of(2)
    }

    fn active_turn_for_current_session(&self) -> Option<&ActiveAgyTurn> {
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

    fn effective_anim_start(&self) -> Instant {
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

    fn reset_live_turn_activity(&mut self, session_id: Option<String>) {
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

    fn persist_collapsed_workspaces_if_live(&self) {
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

    fn visible_session_indices(&self) -> Vec<usize> {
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

    /// Periodic tick for polling live `agy` background turns, `BgEvent`s, `transcript.jsonl`,
    /// right-panel files, and toasts. Returns `true` when any visible state changed.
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

    fn terminate_turn_handle(turn: &ActiveAgyTurn) {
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

    fn finish_live_agy_turn(&mut self, turn: ActiveAgyTurn, outcome_opt: Option<AgyTurnOutcome>) {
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

    fn resolve_model_for_session(&self, session_id: &str, transcript_model: String) -> String {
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

    fn persist_archive_store(&self, persist: bool) {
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

    fn resolve_global_config_dir(&self, persist: bool) -> Option<PathBuf> {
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

    fn load_categorized_skills_for_modal(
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

    pub fn should_trigger_at_file_picker(&self) -> bool {
        if !matches!(self.modal, ModalState::None) || self.sidebar_search_active {
            return false;
        }
        if self.input.char_cursor == 0 {
            return true;
        }
        let prev = self.input.text.chars().take(self.input.char_cursor).last();
        match prev {
            None => true,
            Some(ch) if ch.is_whitespace() => true,
            Some(ch) if !ch.is_ascii() => true,
            Some('(' | '[' | '{' | '"' | '\'' | ':' | ',' | ';') => true,
            _ => false,
        }
    }

    pub fn open_file_picker(&mut self) {
        let ws = self
            .active_session()
            .map(|s| s.workspace.clone())
            .unwrap_or_else(|| self.workspace_path.clone());
        let all_files = collect_workspace_files_for_picker(&ws, 500);
        let filtered = all_files.clone();
        self.chat_selection = None;
        self.note_user_input();
        self.modal = ModalState::FilePicker {
            all_files,
            filter: InputBuffer::default(),
            filtered,
            selected: 0,
            list_scroll: 0,
        };
    }

    pub fn update_file_picker_filter(&mut self) {
        if let ModalState::FilePicker {
            all_files,
            filter,
            filtered,
            selected,
            list_scroll,
            ..
        } = &mut self.modal
        {
            let needle = filter.text.trim().to_ascii_lowercase();
            if needle.is_empty() {
                *filtered = all_files.clone();
            } else {
                *filtered = all_files
                    .iter()
                    .filter(|p| p.to_ascii_lowercase().contains(&needle))
                    .cloned()
                    .collect();
            }
            *selected = 0;
            *list_scroll = 0;
        }
    }

    pub fn step_file_picker(&mut self, delta: isize, visible_rows: usize) {
        if let ModalState::FilePicker {
            filtered,
            selected,
            list_scroll,
            ..
        } = &mut self.modal
        {
            if filtered.is_empty() {
                *selected = 0;
                *list_scroll = 0;
                return;
            }
            let max_idx = filtered.len() - 1;
            let next = (*selected as isize + delta).clamp(0, max_idx as isize) as usize;
            *selected = next;
            let win = visible_rows.max(1);
            if next < *list_scroll {
                *list_scroll = next;
            } else if next >= *list_scroll + win {
                *list_scroll = next + 1 - win;
            }
        }
    }

    pub fn confirm_file_picker_selected(&mut self) -> bool {
        let chosen = if let ModalState::FilePicker {
            filtered, selected, ..
        } = &self.modal
        {
            filtered.get(*selected).cloned()
        } else {
            None
        };
        if let Some(rel_path) = chosen {
            self.modal = ModalState::None;
            for ch in format!("@{rel_path} ").chars() {
                self.input.insert_char(ch);
            }
            self.note_user_input();
            true
        } else {
            false
        }
    }

    pub fn confirm_file_picker_visual_row(&mut self, visual_row: usize) -> bool {
        let idx = if let ModalState::FilePicker { list_scroll, .. } = &self.modal {
            *list_scroll + visual_row
        } else {
            return false;
        };
        if let ModalState::FilePicker {
            filtered, selected, ..
        } = &mut self.modal
        {
            if idx >= filtered.len() {
                return false;
            }
            *selected = idx;
        }
        self.confirm_file_picker_selected()
    }

    pub fn cancel_file_picker(&mut self) {
        if matches!(self.modal, ModalState::FilePicker { .. }) {
            self.modal = ModalState::None;
            self.input.insert_char('@');
            self.note_user_input();
        }
    }

    pub fn is_file_dialog_open(&self) -> bool {
        self.file_dialog_rx.is_some()
    }

    /// Inserts selected local file references into the input buffer without invoking any OS dialog.
    pub fn attach_uploaded_files(&mut self, paths: &[PathBuf]) -> usize {
        let ws = self
            .active_session()
            .map(|s| s.workspace.clone())
            .unwrap_or_else(|| self.workspace_path.clone());
        let mut attached = 0usize;
        let mut last_name = String::new();

        for path in paths {
            if path.as_os_str().is_empty() {
                continue;
            }
            let token = format_uploaded_file_token(path, &ws);
            if self.input.char_cursor > 0
                && let Some(prev) = self.input.text.chars().nth(self.input.char_cursor - 1)
                && !prev.is_whitespace()
            {
                self.input.insert_char(' ');
            }
            for ch in token.chars() {
                self.input.insert_char(ch);
            }
            self.input.insert_char(' ');
            attached += 1;
            last_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
        }

        if attached > 0 {
            self.sidebar_search_active = false;
            self.note_user_input();
            let toast_msg = if attached == 1 {
                format!(" ✓ 已添加文件：{last_name} ")
            } else {
                format!(" ✓ 已添加 {attached} 个本地文件 ")
            };
            self.copy_toast = Some((Instant::now() + Duration::from_millis(2600), toast_msg));
        }
        attached
    }

    /// Opens the desktop local file upload chooser on a background thread (or built-in picker in test mode).
    pub fn open_local_file_upload(&mut self, spawn_os_dialog: bool) {
        self.sidebar_search_active = false;
        self.chat_selection = None;
        self.note_user_input();

        if !spawn_os_dialog {
            self.open_file_picker();
            return;
        }
        if self.file_dialog_rx.is_some() {
            self.copy_toast = Some((
                Instant::now() + Duration::from_millis(2400),
                " ⏳ 文件选择窗口已打开，请在弹窗中选择文件 ".into(),
            ));
            return;
        }

        let start_dir = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from(&self.workspace_path));
        let (tx, rx) = mpsc::channel();
        self.file_dialog_rx = Some(rx);
        self.copy_toast = Some((
            Instant::now() + Duration::from_millis(2600),
            " 📂 正在打开本地文件选择窗口… ".into(),
        ));
        std::thread::spawn(move || {
            let outcome = pick_local_files_via_os_dialog(&start_dir);
            let _ = tx.send(outcome);
        });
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

    fn next_new_session_title(&self, workspace: &str) -> String {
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

    fn screen_to_chat_pos(&self, chat_rect: Rect, x: u16, y: u16) -> TextPos {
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

    fn find_slash_command_spec(cmd_lower: &str) -> Option<&'static SlashCommandSpec> {
        SLASH_COMMANDS
            .iter()
            .find(|s| s.cmd == cmd_lower || s.aliases.contains(&cmd_lower))
    }

    fn rank_slash_match(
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

    fn build_slash_subarg_state(&self, cmd_lower: &str, arg_part: &str) -> Option<SlashPopupState> {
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

    fn handle_slash_command(&mut self, cmd: &str, persist: bool) {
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

fn extract_line_columns(line: &Line<'_>, start_col: u16, end_col: u16) -> String {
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

fn try_read_clipboard(program: &str, args: &[&str]) -> Option<String> {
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
fn launch_terminal_detached(workspace: &str) {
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

fn expand_home_tilde(raw: &str) -> String {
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
fn launch_file_manager_detached(workspace: &str) {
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

fn try_pipe_clipboard(program: &str, args: &[&str], text: &str) -> bool {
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

fn base64_encode(bytes: &[u8]) -> String {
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

fn workspace_basename(ws: &str) -> String {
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

fn workspace_parent_and_base(ws: &str) -> String {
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

fn emit_host_window_action(action: &str, seq: u64, maximized: bool) {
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
