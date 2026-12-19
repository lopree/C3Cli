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

macro_rules! flat_menu_enum {
    ($name:ident { $($var:ident => $lbl:expr),* $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($var),* }
        impl $name { pub fn label(self) -> &'static str { match self { $(Self::$var => $lbl),* } } }
    };
}

macro_rules! indexed_tab_enum {
    ($name:ident [$all:ident : $len:literal] $fn_lbl:ident { $def:ident => $dl:expr, $($var:ident => $lbl:expr),* $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub enum $name { #[default] $def, $($var),* }
        impl $name {
            pub const $all: [Self; $len] = [Self::$def, $(Self::$var),*];
            #[allow(dead_code)]
            pub fn $fn_lbl(self) -> &'static str { [$dl, $($lbl),*][self as usize] }
            #[allow(dead_code)]
            pub fn index(self) -> usize { self as usize }
            #[allow(dead_code)]
            pub fn from_index(idx: usize) -> Self { Self::$all[idx % $len] }
        }
    };
}

indexed_tab_enum!(SidebarSessionFilter [ALL_ITEMS : 4] label {
    All => "全部", Working => "正在工作", Resident => "内存常驻", RecentlyActive => "最近活跃",
});
indexed_tab_enum!(SkillsFilterTab [ALL : 4] title {
    All => "全部", Builtin => "官方自带", ThirdParty => "第三方", Workspace => "工作区",
});
indexed_tab_enum!(SettingsTab [ALL : 4] title {
    Font => "字体设置", Theme => "主题配色", Help => "Help 提醒", Model => "模型切换",
});
indexed_tab_enum!(TokenStatsTab [ALL : 4] label {
    Heatmap => "热力", CurrentSession => "当前", Today => "今日", AllTime => "总计",
});
indexed_tab_enum!(LeftBottomTab [ALL : 3] label {
    Todo => "TODO", FxRates => "汇率", Schedules => "定时任务",
});
indexed_tab_enum!(RightSidebarTab [ALL : 2] label {
    Outline => "对话大纲", Files => "改动与产物",
});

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinnedTreeRow {
    /// Individually pinned session rendered as a compact flat row with right-aligned workspace badge.
    PinnedSession {
        session_idx: usize,
        workspace_badge: String,
    },
    /// Pinned workspace folder header (collapsed by default).
    WorkspaceHeader {
        workspace: String,
        label: String,
        count: usize,
        collapsed: bool,
        contains_active: bool,
    },
    /// Unarchived, non-individually-pinned session inside an expanded pinned workspace.
    WorkspaceSessionLeaf {
        session_idx: usize,
        is_last_in_group: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceMenuAction {
    NewSession,
    TogglePin(bool),
    ArchiveWorkspace,
    OpenDirectory,
    OpenTerminal,
    TogglePrivate(bool),
    AddWorkspace,
}
impl WorkspaceMenuAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::NewSession => "新增会话",
            Self::TogglePin(true) => "取消置顶文件夹",
            Self::TogglePin(false) => "置顶文件夹",
            Self::ArchiveWorkspace => "归档文件夹",
            Self::OpenDirectory => "打开对应目录",
            Self::OpenTerminal => "在此打开终端",
            Self::TogglePrivate(true) => "关闭私密模式",
            Self::TogglePrivate(false) => "开启私密模式",
            Self::AddWorkspace => "添加新工作区",
        }
    }
}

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

flat_menu_enum!(ArchiveFolderMenuAction { UnarchiveAll => "取消归档文件夹", Rename => "重命名文件夹", Delete => "删除文件夹" });
flat_menu_enum!(RightFileMenuAction { RenameArtifact => "重命名产物", OpenDirectory => "打开所在目录" });
flat_menu_enum!(TodoMenuAction { Delete => "删除待办", Copy => "复制待办" });
flat_menu_enum!(ComposerMenuAction { Copy => "复制", Cut => "剪切", Paste => "粘贴", SelectAll => "全选" });
flat_menu_enum!(OutlineMenuAction { Jump => "跳转到此轮对话", Edit => "编辑大纲内容", Reset => "恢复默认摘要" });

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveMoveTarget {
    ArchiveRoot,
    ExistingFolder(String),
    CreateNewFolder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionMenuAction {
    Rename,
    TogglePinSession(bool),
    TogglePinWorkspace(bool),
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
            Self::TogglePinSession(true) => "取消置顶会话",
            Self::TogglePinSession(false) => "置顶会话",
            Self::TogglePinWorkspace(true) => "取消置顶所在文件夹",
            Self::TogglePinWorkspace(false) => "置顶所在文件夹",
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopConfigItem {
    Rules,
    Skills,
    Mcp,
    AboutMe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRepoGroup {
    pub label: String,
    pub category: SkillCategory,
    pub count: usize,
    pub repo_key: Option<String>,
}

pub fn compute_skill_repo_groups(
    entries: &[CategorizedSkillEntry],
    active_tab: SkillsFilterTab,
) -> Vec<SkillRepoGroup> {
    let mut groups = Vec::new();
    let push_cat = |groups: &mut Vec<SkillRepoGroup>, cat: SkillCategory| {
        let count = entries.iter().filter(|e| e.category == cat).count();
        if count > 0 {
            groups.push(SkillRepoGroup {
                label: cat.title().into(),
                category: cat,
                count,
                repo_key: None,
            });
        }
    };
    if matches!(active_tab, SkillsFilterTab::All | SkillsFilterTab::Builtin) {
        push_cat(&mut groups, SkillCategory::Builtin);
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
        let mut buckets: Vec<_> = counts.into_iter().collect();
        buckets.sort_by(|a, b| {
            (a.0 == "本地自定义 / 独立技能")
                .cmp(&(b.0 == "本地自定义 / 独立技能"))
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()))
        });
        for (repo, count) in buckets {
            groups.push(SkillRepoGroup {
                label: repo.clone(),
                category: SkillCategory::ThirdParty,
                count,
                repo_key: Some(repo),
            });
        }
    }
    if matches!(
        active_tab,
        SkillsFilterTab::All | SkillsFilterTab::Workspace
    ) {
        push_cat(&mut groups, SkillCategory::Workspace);
    }
    groups
}

#[derive(Debug, Clone, Copy)]
pub struct TodoVisualRowHit {
    pub row_rect: Rect,
    pub checkbox_rect: Option<Rect>,
    pub todo_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub line: usize,
    pub col: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionRange<T> {
    pub anchor: T,
    pub focus: T,
    pub dragging: bool,
}
impl<T: Copy + Ord> SelectionRange<T> {
    pub fn ordered(self) -> (T, T) {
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
pub type ChatSelection = SelectionRange<TextPos>;
pub type ComposerSelection = SelectionRange<usize>;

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

#[rustfmt::skip]
#[derive(Debug, Clone)]
pub enum PopupMenuKind {
    Workspace { workspace: String, workspace_label: String, items: Vec<WorkspaceMenuAction> },
    SidebarFilter,
    Session { session_id: String, session_title: String, items: Vec<SessionMenuAction> },
    ArchiveHeader { items: Vec<ArchiveHeaderMenuAction> },
    ArchiveFolder { folder_name: String, folder_label: String, items: Vec<ArchiveFolderMenuAction> },
    MoveArchiveSession { session_id: String, items: Vec<ArchiveMoveTarget> },
    RightFile { file_idx: usize, title: String, items: Vec<RightFileMenuAction> },
    Todo { todo_id: u64, todo_title: String, items: Vec<TodoMenuAction> },
    Composer { items: Vec<ComposerMenuAction> },
    Outline { turn_idx: usize, title: String, items: Vec<OutlineMenuAction> },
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
        self.kind
            .display_rows(SidebarSessionFilter::All, (0, 0, 0), &HashMap::new())
            .3
            .len()
    }
    pub fn step_up(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }
    pub fn step_down(&mut self) {
        if self.selected + 1 < self.len() {
            self.selected += 1;
        }
    }
}

impl PopupMenuKind {
    #[rustfmt::skip]
    #[allow(clippy::type_complexity)]
    pub fn display_rows(
        &self,
        filter: SidebarSessionFilter,
        counts: (usize, usize, usize),
        archived_folders: &HashMap<String, String>,
    ) -> (String, u8, (u16, u16), Vec<(String, bool)>) {
        fn map_it<T>(items: &[T], lbl: fn(&T) -> &'static str, d: fn(&T) -> bool) -> Vec<(String, bool)> {
            items.iter().map(|x| (lbl(x).into(), d(x))).collect()
        }
        let tr = crate::text::truncate_to_display_width;
        match self {
            Self::Workspace { workspace_label, items, .. } => (tr(workspace_label, 22), 1, (22, 38), map_it(items, |x| x.label(), |_| false)),
            Self::SidebarFilter => {
                let r = |f, s: String| (format!("{}{s}", if filter == f { "✓ " } else { "  " }), false);
                ("会话筛选".into(), 0, (20, 26), vec![
                    r(SidebarSessionFilter::All, "全部".into()),
                    r(SidebarSessionFilter::Working, format!("正在工作 ({})", counts.0)),
                    r(SidebarSessionFilter::Resident, format!("内存常驻 ({})", counts.1)),
                    r(SidebarSessionFilter::RecentlyActive, format!("最近活跃 ({})", counts.2)),
                ])
            }
            Self::Session { session_title, items, .. } => (tr(session_title, 20), 2, (20, 34), map_it(items, |x| x.label(), |x| matches!(x, SessionMenuAction::Delete))),
            Self::ArchiveHeader { items } => ("归档".into(), 2, (20, 32), map_it(items, |x| x.label(), |_| false)),
            Self::ArchiveFolder { folder_label, items, .. } => (tr(folder_label, 20), 1, (20, 32), map_it(items, |x| x.label(), |x| matches!(x, ArchiveFolderMenuAction::Delete))),
            Self::MoveArchiveSession { session_id, items } => {
                let cur = archived_folders.get(session_id).map(String::as_str);
                let list = items.iter().map(|it| match it {
                    ArchiveMoveTarget::ArchiveRoot => ("归档根目录".into(), false),
                    ArchiveMoveTarget::ExistingFolder(n) if cur == Some(n.as_str()) => (format!("✓ {n}"), false),
                    ArchiveMoveTarget::ExistingFolder(n) => (n.clone(), false),
                    ArchiveMoveTarget::CreateNewFolder => ("+ 新建虚拟文件夹...".into(), false),
                }).collect();
                ("移动到...".into(), 0, (22, 36), list)
            }
            Self::RightFile { title, items, .. } => (tr(title, 20), 2, (20, 34), map_it(items, |x| x.label(), |_| false)),
            Self::Todo { todo_title, items, .. } => (tr(todo_title, 20), 2, (18, 30), map_it(items, |x| x.label(), |x| matches!(x, TodoMenuAction::Delete))),
            Self::Composer { items } => ("输入框".into(), 0, (14, 24), map_it(items, |x| x.label(), |_| false)),
            Self::Outline { title, items, .. } => (tr(title, 18), 0, (18, 28), map_it(items, |x| x.label(), |x| matches!(x, OutlineMenuAction::Reset))),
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
impl PromptKind {
    #[rustfmt::skip]
    pub fn ui_meta(&self) -> (u16, &'static str, bool, &'static str, &'static str, bool) {
        match self {
            Self::RenameSession { .. } => (58, " 编辑会话名称 ", false, "输入新的会话标题，按 Enter 确认保存", " [Enter 保存] ", true),
            Self::AddWorkspace => (64, " 添加工作区（挂载本地文件夹） ", true, "输入路径或点击输入框右侧 [ + ] 选择文件夹，Enter 确认添加", " [Enter 添加] ", true),
            Self::CreateArchiveFolder { move_session_id: Some(_) } => (60, " 新建归档虚拟文件夹 ", true, "输入虚拟文件夹名称，创建后将立即移入当前会话", " [Enter 创建] ", true),
            Self::CreateArchiveFolder { move_session_id: None } => (60, " 新建归档虚拟文件夹 ", true, "输入新建归档虚拟文件夹名称，按 Enter 确认创建", " [Enter 创建] ", true),
            Self::RenameArchiveFolder { .. } => (60, " 重命名归档文件夹 ", false, "输入新的虚拟文件夹名称，按 Enter 确认保存", " [Enter 保存] ", false),
            Self::RenameArtifact { .. } => (60, " 重命名产物 ", false, "直接修改文件名（含扩展名），按 Enter 确认保存", " [Enter 重命名] ", false),
            Self::EditOutlineItem { .. } => (60, " 编辑大纲内容 ", false, "输入自定义大纲标题（留空保存可恢复默认自动摘要）", " [Enter 保存] ", true),
        }
    }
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
    Logout,
    Quit,
}

#[derive(Debug, Clone, Default)]
pub enum ModalState {
    #[default]
    None,
    PopupMenu(PopupMenuState),
    Prompt(PromptModalState),
    Confirm(ConfirmKind),
    FilePicker {
        all_files: Vec<String>,
        filter: InputBuffer,
        filtered: Vec<String>,
        selected: usize,
        list_scroll: usize,
    },
    Settings {
        tab: SettingsTab,
        font_cursor: usize,
        theme_cursor: usize,
        help_scroll: u16,
        catalog: Vec<ModelFamilySpec>,
        family_idx: usize,
        tier_indices: Vec<usize>,
    },
    Btw,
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
        ["[本地]", "[AGY]", "[技能]"][self as usize]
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

macro_rules! slash_cmds {
    ($(($cmd:expr, [$($al:expr),*], $arg:expr, $sum:expr, $src:ident, $req:expr)),* $(,)?) => {
        pub const SLASH_COMMANDS: &[SlashCommandSpec] = &[$(SlashCommandSpec {
            cmd: $cmd, aliases: &[$($al),*], arg_hint: $arg, summary: $sum, source: SlashCommandSource::$src, requires_arg: $req,
        }),*];
    };
}

#[rustfmt::skip]
slash_cmds! {
    ("/todo", [], "<待办内容>", "添加今日待办到左下角 TODO（纯本地零额度）", Local, true),
    ("/tokens", ["/token"], "", "切换到右上角「Token统计」总计页查看消耗排行", Local, false),
    ("/fx", ["/rates"], "", "切换到左下角「汇率」标签页查看实时外币换算", Local, false),
    ("/usage", ["/quota"], "", "查看 5h / 周剩余配额并在后台同步最新额度", Local, false),
    ("/model", [], "[模型名] [一次性提问]", "打开模型面板、切换模型或单次指定模型提问（Ctrl+O / F3）", Local, false),
    ("/effort", [], "[none|low|medium|high|xhigh|max]", "切换当前模型的思考推理强度挡位", Local, false),
    ("/mode", [], "[auto|accept-edits|plan]", "切换 Auto / AcceptEdits / Plan 执行模式（Ctrl+P）", Local, false),
    ("/new", [], "[会话标题]", "在当前工作区下新建会话", Local, false),
    ("/rename", [], "[新名称]", "重命名当前选中会话（F2）", Local, false),
    ("/resume", ["/switch", "/conversation"], "[关键词]", "快速搜索并切换历史会话（Ctrl+F）", Local, false),
    ("/settings", ["/config", "/set"], "", "打开统一设置面板（字体 / 主题 / 帮助 / 模型）", Local, false),
    ("/privacy", [], "[on|off]", "一键切换隐私模式（遮罩会话名、工作区名与右下角邮箱）", Local, false),
    ("/keybindings", [], "", "打开设置面板查看全部快捷键说明", Local, false),
    ("/theme", [], "[主题名]", "直达「主题配色」页或直接切换指定主题", Local, false),
    ("/font", [], "", "直达设置面板「字体设置」页", Local, false),
    ("/clear", [], "", "清除当前会话记忆（保留历史记录，后续对话不附带此前上下文）", Local, false),
    ("/refresh", [], "", "刷新工作区会话、改动产物、技能、模型列表与配额（F5）", Local, false),
    ("/fold", [], "", "折叠或展开当前所属工作区（F4）", Local, false),
    ("/delete", [], "", "确认并删除当前选中会话（Ctrl+D）", Local, false),
    ("/anim", [], "", "开关预览等待动画效果", Local, false),
    ("/update", ["/agy-update"], "", "在线检查并更新底层 agy CLI 版本，自动同步最新模型列表", Local, false),
    ("/help", ["/h"], "", "在对话流显示完整命令与快捷键指南", Local, false),
    ("/quit", ["/exit", "/q"], "", "保存状态并退出客户端", Local, false),
    ("/btw", [], "<顺便问的问题>", "顺便问一句（右侧下方拉出卡片回答，不打断主任务、不污染当前对话）", Local, false),
    ("/context", [], "", "查看当前会话上下文窗口占用明细与压缩建议", Local, false),
    ("/thinking", [], "[on|off]", "开关展开显示 AI 思考过程（Ctrl+T）", Local, false),
    ("/copy", [], "[n|btw]", "复制最新或倒数第 n 条 AI 回复，或 /copy btw 复制顺便问回答", Local, false),
    ("/diff", [], "", "查看当前工作区 Git 改动概览并刷新右侧产物", Local, false),
    ("/artifact", [], "", "切换到右侧「改动与产物」面板并刷新产物列表", Local, false),
    ("/open", [], "<文件路径>", "用系统默认程序打开指定文件或目录", Local, false),
    ("/add-dir", [], "[目录路径]", "添加工作区目录或打开新增工作区弹窗", Local, false),
    ("/mcp", [], "", "打开 MCP 服务管理面板", Local, false),
    ("/tasks", [], "", "切换到左下角「定时任务」标签页", Local, false),
    ("/cli", [], "", "在系统默认终端打开当前会话的 agy CLI 原生界面", Local, false),
    ("/compact", [], "[继续说明]", "压缩总结长对话上下文，释放窗口节省配额", Agy, false),
    ("/plan", [], "<复杂任务>", "让 AI 先做分步方案规划，确认后再执行", Agy, true),
    ("/goal", [], "<长程目标>", "深度长时自治执行，不达目标不轻易停止", Agy, true),
    ("/boost", [], "<疑难课题>", "开启多视角深度思考、策略规划与严密验证", Agy, true),
    ("/grill-me", [], "[方案或想法]", "通过交互式追问访谈对齐设计细节与决策", Agy, false),
    ("/teamwork", [], "<大型项目>", "启动多智能体团队并行协作完成复杂工程", Agy, true),
    ("/learn", [], "[经验说明]", "将本次纠正或配置沉淀为后续长期复用经验", Agy, false),
    ("/schedule", [], "<定时指令>", "创建周期性计划任务或一次性倒计时提醒", Agy, true),
    ("/automation", [], "<定时需求>", "交互式创建周期性后台定时自动化任务", Agy, true),
    ("/swarm", [], "<协作任务|board>", "启动多智能体 Swarm 协作看板", Agy, true),
    ("/codesearch", ["/cs", "/search"], "<关键词>", "在当前工作区中快速检索代码（支持 -F 字面搜索）", Agy, true),
    ("/fork", ["/branch"], "[项目ID或标题]", "仅原生 CLI 交互模式支持：点击右上角 [ CLI ] 或运行 /cli 执行分叉", Local, false),
    ("/rewind", ["/undo"], "", "仅原生 CLI 交互模式支持：点击右上角 [ CLI ] 或运行 /cli 回退检查点", Local, false),
    ("/remote-control", [], "[start|status|stop]", "查看或管理 CLI 远程控制服务（调用 agy remote-control 子命令）", Local, false),
    ("/browser", [], "<网页任务>", "调用浏览器检索网页或交互测试 Web 应用", Agy, true),
    ("/skills", [], "[reload]", "列出可用 Skills 清单，或 /skills reload 重新扫描本地技能", Agy, false),
    ("/projects", [], "", "仅原生 CLI 交互模式支持：点击右上角 [ CLI ] 或运行 /cli 管理项目", Local, false),
    ("/voice", [], "[live|dictate]", "仅原生 CLI 交互模式支持：点击右上角 [ CLI ] 或运行 /cli 使用语音", Local, false),
    ("/record", [], "", "仅原生 CLI 交互模式支持：点击右上角 [ CLI ] 或运行 /cli 语音听写", Local, false),
    ("/credentials", ["/creds"], "[list|delete]", "仅原生 CLI 交互模式支持：点击右上角 [ CLI ] 或运行 /cli 管理云端凭据", Local, false),
    ("/feedback", [], "[反馈内容]", "仅原生 CLI 交互模式支持：点击右上角 [ CLI ] 或运行 /cli 提交反馈", Local, false),
    ("/credits", [], "", "查询账户剩余 G1 积分与升级链接", Agy, false),
    ("/changelog", [], "", "查看 Antigravity CLI 版本更新日志", Agy, false),
    ("/agents", [], "", "列出当前可用的自定义子智能体", Agy, false),
    ("/hooks", [], "", "查看或管理生命周期事件 Hooks 配置", Agy, false),
    ("/permissions", [], "", "查看当前工具执行权限策略", Agy, false),
    ("/plugin", ["/plugins"], "[子命令]", "查看与管理已安装的 Antigravity 插件", Agy, false),
    ("/logout", [], "", "确认后退出当前登录账号并清理在途任务与缓存配额", Local, false),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    pub summary: String,
    pub line_offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyTarget {
    pub line_offset: usize,
    pub col_start: u16,
    pub col_end: u16,
    pub raw_text: String,
    pub toast_label: &'static str,
}
