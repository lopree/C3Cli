use crate::markdown::DocOutlineSection;
use crate::sessions::{
    AgentQuestionItem, AskBridgeResponse, CategorizedSkillEntry, ModelFamilySpec, SkillCategory,
};
use crate::state::input::InputBuffer;
use ratatui::layout::Rect;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;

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
