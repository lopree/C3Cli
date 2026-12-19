use crate::app::{ChatMessage, MessageRole};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct SessionItem {
    pub id: String,
    pub title: String,
    pub preview: String,
    pub workspace: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuotaBucket {
    pub remaining_fraction: Option<f64>,
    pub remaining_amount: Option<i64>,
    pub reset_in_seconds: Option<i64>,
    pub reset_epoch_secs: Option<i64>,
}

impl QuotaBucket {
    pub fn has_data(&self) -> bool {
        self.remaining_fraction.is_some() || self.remaining_amount.is_some()
    }
    pub fn effective_reset_secs(&self) -> Option<i64> {
        if let Some(ep) = self.reset_epoch_secs {
            let now = now_epoch_secs();
            return (ep > now).then_some(ep - now);
        }
        self.reset_in_seconds.filter(|&s| s > 0)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuotaInfo {
    pub gemini_5h: Option<QuotaBucket>,
    pub gemini_weekly: Option<QuotaBucket>,
    pub third_party_5h: Option<QuotaBucket>,
    pub third_party_weekly: Option<QuotaBucket>,
}

impl QuotaInfo {
    pub fn has_any_bucket(&self) -> bool {
        [
            &self.gemini_5h,
            &self.gemini_weekly,
            &self.third_party_5h,
            &self.third_party_weekly,
        ]
        .into_iter()
        .any(|b| b.as_ref().is_some_and(QuotaBucket::has_data))
    }
    fn pick_fmt(gem: bool, a: Option<&QuotaBucket>, b: Option<&QuotaBucket>, inc: bool) -> String {
        format_bucket(if gem { a.or(b) } else { b.or(a) }, inc)
    }
    pub fn format_5h(&self, model_name: &str, include_reset: bool) -> String {
        Self::pick_fmt(
            uses_gemini_quota(model_name),
            self.gemini_5h.as_ref(),
            self.third_party_5h.as_ref(),
            include_reset,
        )
    }
    pub fn format_weekly(&self, model_name: &str, include_reset: bool) -> String {
        Self::pick_fmt(
            uses_gemini_quota(model_name),
            self.gemini_weekly.as_ref(),
            self.third_party_weekly.as_ref(),
            include_reset,
        )
    }
}

pub fn uses_gemini_quota(model_name: &str) -> bool {
    let lc = model_name.trim().to_ascii_lowercase();
    if lc.is_empty() || lc.contains("gemini") {
        return true;
    }
    if ["claude", "opus", "sonnet", "haiku", "gpt"]
        .iter()
        .any(|k| lc.contains(k))
    {
        return false;
    }
    [
        "orchestrator",
        "neon",
        "carbon",
        "argon",
        "helium",
        "hydrogen",
        "flash",
    ]
    .iter()
    .any(|k| lc.contains(k))
}

pub(crate) fn format_bucket(bucket: Option<&QuotaBucket>, include_reset: bool) -> String {
    let Some(b) = bucket else {
        return "--".into();
    };
    let core = if let Some(frac) = b.remaining_fraction {
        format!("{:.1}%", (frac * 100.0).clamp(0.0, 100.0))
    } else if let Some(amount) = b.remaining_amount {
        format!("{}次", amount.max(0))
    } else {
        return "--".into();
    };
    match include_reset.then(|| b.effective_reset_secs()).flatten() {
        Some(secs) => format!("{core}({})", format_seconds(secs)),
        None => core,
    }
}

#[rustfmt::skip]
pub(crate) fn format_seconds(total_secs: i64) -> String {
    let (d, h, m) = (total_secs / 86400, (total_secs % 86400) / 3600, (total_secs % 3600) / 60);
    if d > 0 { if h > 0 { format!("{d}d{h}h") } else { format!("{d}d") } }
    else if h > 0 { if m > 0 { format!("{h}h{m}m") } else { format!("{h}h") } }
    else if m > 0 { format!("{m}m") }
    else { format!("{}s", total_secs.max(1)) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedSessionRecord {
    pub workspace: String,
    pub title: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecutionMode {
    #[default]
    Auto,
    AcceptEdits,
    Plan,
}

impl ExecutionMode {
    pub fn as_agy_flag(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::AcceptEdits => "accept-edits",
            Self::Plan => "plan",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::AcceptEdits => "AcceptEdits",
            Self::Plan => "Plan",
        }
    }
    pub fn toggle(self) -> Self {
        match self {
            Self::Auto | Self::AcceptEdits => Self::Plan,
            Self::Plan => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveStore {
    #[serde(default)]
    pub archived_ids: BTreeSet<String>,
    #[serde(default)]
    pub folders: Vec<String>,
    #[serde(default)]
    pub session_folders: BTreeMap<String, String>,
}

impl ArchiveStore {
    pub fn normalize(&mut self) {
        let mut seen = HashSet::new();
        let mut clean_folders = Vec::with_capacity(self.folders.len());
        for raw in &self.folders {
            let t = raw.trim();
            if !t.is_empty() && seen.insert(t.to_string()) {
                clean_folders.push(t.to_string());
            }
        }
        let mut clean_map = BTreeMap::new();
        for (sid, raw) in &self.session_folders {
            let t = raw.trim();
            if self.archived_ids.contains(sid) && !t.is_empty() {
                if seen.insert(t.to_string()) {
                    clean_folders.push(t.to_string());
                }
                clean_map.insert(sid.clone(), t.to_string());
            }
        }
        self.folders = clean_folders;
        self.session_folders = clean_map;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedStore {
    #[serde(default)]
    pub sessions: BTreeSet<String>,
    #[serde(default)]
    pub workspaces: BTreeSet<String>,
}

impl PinnedStore {
    pub fn normalize(&mut self) {
        self.sessions = std::mem::take(&mut self.sessions)
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        self.workspaces = std::mem::take(&mut self.workspaces)
            .into_iter()
            .map(|w| w.trim().to_string())
            .filter(|w| !w.is_empty())
            .collect();
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.workspaces.is_empty()
    }
}

pub const CLEAR_MEMORY_DIVIDER_TEXT: &str = "─── 已清除会话记忆，以下对话不附带此前上下文 ───";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSegmentEntry {
    #[serde(default)]
    pub prior_backend_ids: Vec<String>,
    #[serde(default)]
    pub active_backend_id: Option<String>,
    #[serde(default)]
    pub cleared_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSegmentsStore {
    #[serde(default)]
    pub sessions: BTreeMap<String, SessionSegmentEntry>,
}

impl SessionSegmentsStore {
    pub fn normalize(&mut self) {
        let mut cleaned = BTreeMap::new();
        for (raw_lid, mut entry) in std::mem::take(&mut self.sessions) {
            let lid = raw_lid.trim().to_string();
            if lid.is_empty() {
                continue;
            }
            let mut seen = HashSet::new();
            entry.prior_backend_ids = entry
                .prior_backend_ids
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && seen.insert(s.clone()))
                .collect();
            entry.active_backend_id = entry
                .active_backend_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && !seen.contains(s));
            entry.cleared_at = entry
                .cleared_at
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if !entry.prior_backend_ids.is_empty() || entry.active_backend_id.is_some() {
                cleaned.insert(lid, entry);
            }
        }
        self.sessions = cleaned;
    }

    pub fn effective_backend_id<'a>(&'a self, logical_id: &'a str) -> Option<&'a str> {
        match self.sessions.get(logical_id) {
            Some(entry) => entry.active_backend_id.as_deref(),
            None => Some(logical_id),
        }
    }

    #[cfg(test)]
    pub fn is_awaiting_fresh_context(&self, logical_id: &str) -> bool {
        self.sessions
            .get(logical_id)
            .is_some_and(|e| e.active_backend_id.is_none())
    }

    pub fn all_backend_ids_for(&self, logical_id: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut push = |id: &str| {
            let t = id.trim();
            if !t.is_empty() && !out.iter().any(|x: &String| x == t) {
                out.push(t.to_string());
            }
        };
        if let Some(entry) = self.sessions.get(logical_id) {
            for pid in &entry.prior_backend_ids {
                push(pid);
            }
            if let Some(aid) = entry.active_backend_id.as_deref() {
                push(aid);
            }
        }
        push(logical_id);
        out
    }

    pub fn secondary_backend_to_logical(&self) -> std::collections::HashMap<String, String> {
        let mut map = std::collections::HashMap::new();
        for (lid, entry) in &self.sessions {
            for pid in &entry.prior_backend_ids {
                if pid != lid {
                    map.insert(pid.clone(), lid.clone());
                }
            }
            if let Some(aid) = entry.active_backend_id.as_deref()
                && aid != lid
            {
                map.insert(aid.to_string(), lid.clone());
            }
        }
        map
    }

    pub fn clear_session(
        &mut self,
        logical_id: &str,
        cleared_at: String,
    ) -> (bool, Option<String>) {
        if let Some(entry) = self.sessions.get_mut(logical_id) {
            let Some(prev) = entry.active_backend_id.take() else {
                return (false, None);
            };
            if !entry.prior_backend_ids.iter().any(|p| p == &prev) {
                entry.prior_backend_ids.push(prev.clone());
            }
            entry.cleared_at = Some(cleared_at);
            return (true, Some(prev));
        }
        self.sessions.insert(
            logical_id.to_string(),
            SessionSegmentEntry {
                prior_backend_ids: vec![logical_id.to_string()],
                active_backend_id: None,
                cleared_at: Some(cleared_at),
            },
        );
        (true, Some(logical_id.to_string()))
    }

    pub fn bind_active_backend(&mut self, logical_id: &str, new_backend_id: String) -> bool {
        let trimmed = new_backend_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(entry) = self.sessions.get_mut(logical_id) else {
            return false;
        };
        if entry.active_backend_id.as_deref() == Some(trimmed) {
            return false;
        }
        entry.active_backend_id = Some(trimmed.to_string());
        true
    }

    pub fn promote_logical_id(&mut self, old_id: &str, new_id: &str) -> bool {
        let Some(mut entry) = self.sessions.remove(old_id) else {
            return false;
        };
        for pid in &mut entry.prior_backend_ids {
            if pid == old_id {
                *pid = new_id.to_string();
            }
        }
        if entry.active_backend_id.as_deref() == Some(old_id) {
            entry.active_backend_id = Some(new_id.to_string());
        }
        self.sessions.insert(new_id.to_string(), entry);
        true
    }

    pub fn remove_logical(&mut self, logical_id: &str) -> Vec<String> {
        let Some(entry) = self.sessions.remove(logical_id) else {
            return Vec::new();
        };
        let mut extra = Vec::new();
        for pid in entry.prior_backend_ids {
            if pid != logical_id && !extra.contains(&pid) {
                extra.push(pid);
            }
        }
        if let Some(aid) = entry.active_backend_id
            && aid != logical_id
            && !extra.contains(&aid)
        {
            extra.push(aid);
        }
        extra
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateModeConfig {
    #[serde(default)]
    pub session_ids: BTreeSet<String>,
    #[serde(default)]
    pub workspaces: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PrivacyTarget {
    SessionTitle,
    WorkspaceName,
    AccountEmail,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyPolicy {
    pub targets: BTreeSet<PrivacyTarget>,
}

impl Default for PrivacyPolicy {
    fn default() -> Self {
        Self {
            targets: BTreeSet::from([
                PrivacyTarget::SessionTitle,
                PrivacyTarget::WorkspaceName,
                PrivacyTarget::AccountEmail,
            ]),
        }
    }
}

impl PrivacyPolicy {
    pub fn covers(&self, target: PrivacyTarget) -> bool {
        self.targets.contains(&target)
    }
}

pub fn mask_title_asterisks(title: &str) -> String {
    "*".repeat(title.replace(['\r', '\n'], " ").chars().count().max(1))
}

pub const DEFAULT_WINDOW_COLUMNS: u16 = 172;
pub const DEFAULT_WINDOW_LINES: u16 = 46;
pub const MIN_WINDOW_COLUMNS: u16 = 80;
pub const MAX_WINDOW_COLUMNS: u16 = 400;
pub const MIN_WINDOW_LINES: u16 = 24;
pub const MAX_WINDOW_LINES: u16 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowDimensions {
    pub columns: u16,
    pub lines: u16,
}

impl Default for WindowDimensions {
    fn default() -> Self {
        Self {
            columns: DEFAULT_WINDOW_COLUMNS,
            lines: DEFAULT_WINDOW_LINES,
        }
    }
}

impl WindowDimensions {
    pub fn clamped(columns: u16, lines: u16) -> Self {
        Self {
            columns: columns.clamp(MIN_WINDOW_COLUMNS, MAX_WINDOW_COLUMNS),
            lines: lines.clamp(MIN_WINDOW_LINES, MAX_WINDOW_LINES),
        }
    }
}

pub fn resolve_initial_session_index<F: FnMut(&str) -> bool>(
    sessions: &[SessionItem],
    last_session_id: Option<&str>,
    mut is_locked: F,
) -> usize {
    if sessions.is_empty() {
        return 0;
    }
    if let Some(id) = last_session_id.map(str::trim).filter(|s| !s.is_empty())
        && let Some(pos) = sessions.iter().position(|s| s.id == id)
    {
        return pos;
    }
    sessions.iter().position(|s| !is_locked(&s.id)).unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSettings {
    pub theme_preset: crate::theme::ThemePreset,
    pub font_family: String,
    pub font_size: u16,
    pub show_help_tips: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme_preset: crate::theme::ThemePreset::ClaudeDark,
            font_family: crate::theme::SYSTEM_FONT_FAMILY.to_string(),
            font_size: 10,
            show_help_tips: true,
        }
    }
}

impl UiSettings {
    pub fn normalized(mut self) -> Self {
        self.font_family = crate::theme::normalize_font_family(&self.font_family);
        self.font_size = self.font_size.clamp(8, 20);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: u64,
    pub text: String,
    pub done: bool,
    pub created_date: String,
}

pub fn prune_expired_todos(items: &mut Vec<TodoItem>, today: &str) -> bool {
    let before = items.len();
    items.retain(|i| i.created_date == today && !i.text.trim().is_empty());
    items.len() != before
}

pub fn group_sessions_by_workspace_with_pins(
    raw: Vec<SessionItem>,
    pinned_ids: &HashSet<String>,
) -> Vec<SessionItem> {
    let mut ws_order = Vec::new();
    for item in &raw {
        if !ws_order.contains(&item.workspace) {
            ws_order.push(item.workspace.clone());
        }
    }
    let mut grouped = Vec::with_capacity(raw.len());
    for ws in &ws_order {
        for pinned in [true, false] {
            grouped.extend(
                raw.iter()
                    .filter(|i| &i.workspace == ws && pinned_ids.contains(&i.id) == pinned)
                    .cloned(),
            );
        }
    }
    grouped
}

pub fn group_sessions_by_workspace(raw: Vec<SessionItem>) -> Vec<SessionItem> {
    group_sessions_by_workspace_with_pins(raw, &HashSet::new())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightFileKind {
    Artifact,
    GitModified,
    GitAdded,
    GitUntracked,
}

impl RightFileKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Artifact => "[产物]",
            Self::GitModified => "[变更]",
            Self::GitAdded | Self::GitUntracked => "[新增]",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RightFileEntry {
    pub kind: RightFileKind,
    pub label: String,
    pub full_path: PathBuf,
}

pub fn validate_artifact_filename(new_name: &str) -> Result<String, String> {
    let t = new_name.trim();
    if t.is_empty() {
        Err("文件名不能为空".into())
    } else if t == "." || t == ".." {
        Err("非法的文件名".into())
    } else if t.chars().any(|c| matches!(c, '/' | '\\') || c.is_control()) {
        Err("文件名不能包含路径分隔符或控制字符".into())
    } else {
        Ok(t.to_string())
    }
}

pub(crate) fn parse_workspace_uris(raw: &str) -> String {
    serde_json::from_str::<Vec<String>>(raw)
        .ok()
        .and_then(|v| v.into_iter().next())
        .map(|first| percent_decode_str(first.strip_prefix("file://").unwrap_or(&first)))
        .unwrap_or_else(|| "/mnt/mydata/Antigravity".to_string())
}

pub(crate) fn encode_workspace_uris_json(workspace: &str) -> String {
    let mut uri = String::from("file://");
    for &b in workspace.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    serde_json::to_string(&[uri]).unwrap_or_else(|_| "[]".to_string())
}

pub(crate) fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(bytes.len()), 0);
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub type TranscriptStamp = (u64, SystemTime);

pub(crate) fn fallback_messages_for_session(session: &SessionItem) -> Vec<ChatMessage> {
    let content = if session.preview.trim().is_empty() {
        format!(
            "已在工作区 `{}` 下创建新会话 **「{}」**。\n在下方输入框直接输入问题即可开始对话（按 `F2` 可重命名此会话）。",
            session.workspace, session.title
        )
    } else {
        format!(
            "会话 ID: {}\n最后更新: {}\n摘要：{}",
            session.id,
            session.updated_at,
            session.preview.trim()
        )
    };
    vec![ChatMessage {
        role: MessageRole::System,
        timestamp: session.updated_at.clone(),
        thinking: None,
        content,
    }]
}

pub(crate) fn extract_user_request(raw: &str) -> String {
    raw.find("<USER_REQUEST>")
        .and_then(|s| {
            let rest = &raw[s + 14..];
            rest.find("</USER_REQUEST>")
                .map(|e| rest[..e].trim().to_string())
        })
        .unwrap_or_else(|| raw.trim().to_string())
}

pub(crate) fn extract_model_selection(content: &str) -> Option<String> {
    let s = content.find("<USER_SETTINGS_CHANGE>")?;
    let rest = &content[s + 22..];
    let sec = &rest[..rest.find("</USER_SETTINGS_CHANGE>").unwrap_or(rest.len())];
    let after = &sec[sec.find("Model Selection` from ")? + 22..];
    let after_to = &after[after.find(" to ")? + 4..];
    let end = [". ", ".\r", ".\n", "\n"]
        .iter()
        .filter_map(|d| after_to.find(d))
        .min()
        .unwrap_or_else(|| after_to.strip_suffix('.').map_or(after_to.len(), str::len));
    let model = after_to[..end].trim();
    (!model.is_empty()).then(|| model.to_string())
}

static LOCAL_TZ_OFFSET_SECS: OnceLock<i64> = OnceLock::new();

pub(crate) fn local_tz_offset_secs() -> i64 {
    *LOCAL_TZ_OFFSET_SECS.get_or_init(|| {
        Connection::open_in_memory()
            .ok()
            .and_then(|c| {
                c.query_row("SELECT CAST(ROUND((julianday('now', 'localtime') - julianday('now')) * 86400.0) AS INTEGER)", [], |r| r.get::<_, i64>(0)).ok()
            })
            .unwrap_or(8 * 3600)
    })
}

pub fn now_local_datetime_str() -> String {
    format_epoch_with_offset(now_epoch_secs(), local_tz_offset_secs())
}

pub fn now_local_ymd() -> (i64, u32, u32, u8) {
    let days = (now_epoch_secs() + local_tz_offset_secs()).div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (y, m, d, (days + 4).rem_euclid(7) as u8)
}

pub fn today_local_ymd_str() -> String {
    let (y, m, d, _) = now_local_ymd();
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn local_ymd_days_ago(days_back: u64) -> String {
    let shifted = now_epoch_secs()
        .saturating_add(local_tz_offset_secs())
        .saturating_sub((days_back.saturating_mul(86_400)) as i64);
    let (y, m, d) = civil_from_days(shifted.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

pub(crate) fn parse_ymd_str(ymd: &str) -> Option<(i64, u32, u32)> {
    let mut it = ymd.split('-');
    let (y, m, d) = (
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
        it.next()?.parse().ok()?,
    );
    (it.next().is_none() && (1..=12).contains(&m) && (1..=31).contains(&d)).then_some((y, m, d))
}

fn parse_ymd_or_today(ymd: &str) -> (i64, u32, u32) {
    parse_ymd_str(ymd).unwrap_or_else(|| {
        let (y, m, d, _) = now_local_ymd();
        (y, m, d)
    })
}

pub fn available_heatmap_months(
    daily_totals: &BTreeMap<String, u64>,
    today_ymd: &str,
) -> Vec<(i64, u32)> {
    let (cy, cm, _) = parse_ymd_or_today(today_ymd);
    let cur_ym = (cy, cm);
    let min_ym = daily_totals
        .iter()
        .filter(|(_, v)| **v > 0)
        .filter_map(|(k, _)| parse_ymd_str(k).map(|(y, m, _)| (y, m)))
        .filter(|ym| *ym <= cur_ym)
        .min()
        .unwrap_or(cur_ym);
    let (mut months, mut y, mut m) = (Vec::new(), min_ym.0, min_ym.1);
    while (y, m) <= cur_ym && months.len() < 240 {
        months.push((y, m));
        (y, m) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    }
    if months.is_empty() {
        months.push(cur_ym);
    }
    months
}

pub fn month_calendar_grid(year: i64, month: u32, today_ymd: &str) -> Vec<Vec<Option<String>>> {
    let month = month.clamp(1, 12);
    let (ty, tm, td) = parse_ymd_or_today(today_ymd);
    let today_days = days_from_civil(ty, tm, td);
    let first_day = days_from_civil(year, month, 1);
    let next_first = if month == 12 {
        days_from_civil(year + 1, 1, 1)
    } else {
        days_from_civil(year, month + 1, 1)
    };
    let days_in_month = (next_first - first_day).max(1) as usize;
    let first_mon0 = (first_day + 3).rem_euclid(7) as usize;
    let mut grid = vec![vec![None; 7]; (first_mon0 + days_in_month).div_ceil(7)];
    for d in 0..days_in_month {
        if first_day + d as i64 <= today_days {
            let slot = first_mon0 + d;
            grid[slot / 7][slot % 7] = Some(format!("{year:04}-{month:02}-{:02}", d + 1));
        }
    }
    grid
}

#[cfg(test)]
pub fn recent_heatmap_weeks(today_ymd: &str, weeks: usize) -> Vec<Vec<Option<String>>> {
    let weeks = weeks.max(1);
    let (y, m, d) = parse_ymd_or_today(today_ymd);
    let today_days = days_from_civil(y, m, d);
    let grid_start = today_days - (today_days + 3).rem_euclid(7) - ((weeks as i64 - 1) * 7);
    let mut rows = vec![vec![None; weeks]; 7];
    for col in 0..weeks {
        for (ri, row) in rows.iter_mut().enumerate() {
            let dn = grid_start + (col as i64) * 7 + ri as i64;
            if dn <= today_days {
                let (cy, cm, cd) = civil_from_days(dn);
                row[col] = Some(format!("{cy:04}-{cm:02}-{cd:02}"));
            }
        }
    }
    rows
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledSkillInfo {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillCategory {
    Builtin,
    ThirdParty,
    Workspace,
}

impl SkillCategory {
    pub fn title(self) -> &'static str {
        match self {
            Self::Builtin => "官方自带",
            Self::ThirdParty => "第三方 / 已安装",
            Self::Workspace => "当前工作区",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategorizedSkillEntry {
    pub name: String,
    pub description: String,
    pub category: SkillCategory,
    pub is_symlink: bool,
    pub source_hint: Option<String>,
    pub repo_group: String,
    pub skill_path: PathBuf,
}

pub fn now_local_gregorian_and_lunar() -> String {
    let (y, m, d, _) = now_local_ymd();
    format_gregorian_and_lunar(y, m, d)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTickSample {
    pub total: u64,
    pub idle: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemUsageSnapshot {
    pub used_gib: f64,
    pub total_gib: f64,
    pub percent: f64,
}

pub fn parse_proc_stat_cpu(raw: &str) -> Option<CpuTickSample> {
    let fields: Vec<u64> = raw
        .lines()
        .find_map(|l| l.strip_prefix("cpu "))?
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    if fields.len() < 4 {
        return None;
    }
    let total = fields
        .iter()
        .take(8)
        .copied()
        .fold(0u64, u64::saturating_add);
    let idle = fields[3].saturating_add(fields.get(4).copied().unwrap_or(0));
    (total > 0).then_some(CpuTickSample { total, idle })
}

pub fn compute_cpu_usage_pct(prev: CpuTickSample, curr: CpuTickSample) -> Option<f64> {
    let dt = curr.total.saturating_sub(prev.total);
    (dt > 0).then(|| {
        let di = curr.idle.saturating_sub(prev.idle).min(dt);
        ((dt - di) as f64 / dt as f64 * 100.0).clamp(0.0, 100.0)
    })
}

pub fn parse_proc_meminfo(raw: &str) -> Option<MemUsageSnapshot> {
    let (mut total, mut avail, mut free, mut buf, mut cached) = (None, None, None, None, None);
    for line in raw.lines() {
        if let Some((k, r)) = line.split_once(':')
            && let Some(kib) = r
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
        {
            match k.trim() {
                "MemTotal" => total = Some(kib),
                "MemAvailable" => avail = Some(kib),
                "MemFree" => free = Some(kib),
                "Buffers" => buf = Some(kib),
                "Cached" => cached = Some(kib),
                _ => {}
            }
        }
    }
    let total_kib = total.filter(|&v| v > 0)?;
    let avail_kib = avail
        .unwrap_or_else(|| {
            free.unwrap_or(0)
                .saturating_add(buf.unwrap_or(0))
                .saturating_add(cached.unwrap_or(0))
        })
        .min(total_kib);
    let used = total_kib.saturating_sub(avail_kib);
    Some(MemUsageSnapshot {
        used_gib: used as f64 / 1_048_576.0,
        total_gib: total_kib as f64 / 1_048_576.0,
        percent: (used as f64 / total_kib as f64 * 100.0).clamp(0.0, 100.0),
    })
}

#[rustfmt::skip]
const LUNAR_INFO: [u32; 201] = [
    0x04bd8,0x04ae0,0x0a570,0x054d5,0x0d260,0x0d950,0x16554,0x056a0,0x09ad0,0x055d2,0x04ae0,0x0a5b6,0x0a4d0,0x0d250,0x1d255,0x0b540,0x0d6a0,0x0ada2,0x095b0,0x14977,
    0x04970,0x0a4b0,0x0b4b5,0x06a50,0x06d40,0x1ab54,0x02b60,0x09570,0x052f2,0x04970,0x06566,0x0d4a0,0x0ea50,0x06e95,0x05ad0,0x02b60,0x186e3,0x092e0,0x1c8d7,0x0c950,
    0x0d4a0,0x1d8a6,0x0b550,0x056a0,0x1a5b4,0x025d0,0x092d0,0x0d2b2,0x0a950,0x0b557,0x06ca0,0x0b550,0x15355,0x04da0,0x0a5b0,0x14573,0x052b0,0x0a9a8,0x0e950,0x06aa0,
    0x0aea6,0x0ab50,0x04b60,0x0aae4,0x0a570,0x05260,0x0f263,0x0d950,0x05b57,0x056a0,0x096d0,0x04dd5,0x04ad0,0x0a4d0,0x0d4d4,0x0d250,0x0d558,0x0b540,0x0b6a0,0x195a6,
    0x095b0,0x049b0,0x0a974,0x0a4b0,0x0b27a,0x06a50,0x06d40,0x0af46,0x0ab60,0x09570,0x04af5,0x04970,0x064b0,0x074a3,0x0ea50,0x06b58,0x055c0,0x0ab60,0x096d5,0x092e0,
    0x0c960,0x0d954,0x0d4a0,0x0da50,0x07552,0x056a0,0x0abb7,0x025d0,0x092d0,0x0cab5,0x0a950,0x0b4a0,0x0baa4,0x0ad50,0x055d9,0x04ba0,0x0a5b0,0x15176,0x052b0,0x0a930,
    0x07954,0x06aa0,0x0ad50,0x05b52,0x04b60,0x0a6e6,0x0a4e0,0x0d260,0x0ea65,0x0d530,0x05aa0,0x076a3,0x096d0,0x04afb,0x04ad0,0x0a4d0,0x1d0b6,0x0d250,0x0d520,0x0dd45,
    0x0b5a0,0x056d0,0x055b2,0x049b0,0x0a577,0x0a4b0,0x0aa50,0x1b255,0x06d20,0x0ada0,0x14b63,0x09370,0x049f8,0x04970,0x064b0,0x168a6,0x0ea50,0x06b20,0x1a6c4,0x0aae0,
    0x0a2e0,0x0d2e3,0x0c960,0x0d557,0x0d4a0,0x0da50,0x05d55,0x056a0,0x0a6d0,0x055d4,0x052d0,0x0a9b8,0x0a950,0x0b4a0,0x0b6a6,0x0ad50,0x055a0,0x0aba4,0x0a5b0,0x052b0,
    0x0b273,0x06930,0x07337,0x06aa0,0x0ad50,0x14b55,0x04b60,0x0a570,0x054e4,0x0d160,0x0e968,0x0d520,0x0daa0,0x16aa6,0x056d0,0x04ae0,0x0a9d4,0x0a2d0,0x0d150,0x0f252,
    0x0d520,
];

fn lunar_leap_month(year: i64) -> u32 {
    if (1900..=2100).contains(&year) {
        LUNAR_INFO[(year - 1900) as usize] & 0xf
    } else {
        0
    }
}

fn lunar_leap_days(year: i64) -> i64 {
    if lunar_leap_month(year) == 0 {
        0
    } else if (LUNAR_INFO[(year - 1900) as usize] & 0x10000) != 0 {
        30
    } else {
        29
    }
}

fn lunar_month_days(year: i64, month: u32) -> i64 {
    if (LUNAR_INFO[(year - 1900) as usize] & (0x10000 >> month)) != 0 {
        30
    } else {
        29
    }
}

pub fn solar_to_lunar(year: i64, month: u32, day: u32) -> Option<(i64, u32, u32, bool)> {
    let mut offset = days_from_civil(year, month, day) - days_from_civil(1900, 1, 31);
    if offset < 0 {
        return None;
    }
    let mut ly = 1900i64;
    while ly <= 2100 {
        let yd: i64 = (1..=12).map(|m| lunar_month_days(ly, m)).sum::<i64>() + lunar_leap_days(ly);
        if offset < yd {
            break;
        }
        offset -= yd;
        ly += 1;
    }
    if ly > 2100 {
        return None;
    }
    let leap = lunar_leap_month(ly);
    for m in 1..=12 {
        let md = lunar_month_days(ly, m);
        if offset < md {
            return Some((ly, m, (offset + 1) as u32, false));
        }
        offset -= md;
        if leap == m {
            let ld = lunar_leap_days(ly);
            if offset < ld {
                return Some((ly, m, (offset + 1) as u32, true));
            }
            offset -= ld;
        }
    }
    None
}

fn lunar_day_cn(day: u32) -> String {
    const D: [&str; 10] = ["日", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    match day {
        1..=9 => format!("初{}", D[day as usize]),
        10 => "初十".into(),
        11..=19 => format!("十{}", D[(day - 10) as usize]),
        20 => "二十".into(),
        21..=29 => format!("廿{}", D[(day - 20) as usize]),
        30 => "三十".into(),
        _ => format!("{day}日"),
    }
}

pub fn format_gregorian_and_lunar(year: i64, month: u32, day: u32) -> String {
    const WEEKDAYS: [&str; 7] = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];
    const GAN: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
    const ZHI: [&str; 12] = [
        "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
    ];
    const MONTHS: [&str; 12] = [
        "正", "二", "三", "四", "五", "六", "七", "八", "九", "十", "冬", "腊",
    ];
    let wd = WEEKDAYS[(days_from_civil(year, month, day) + 4).rem_euclid(7) as usize];
    let base = format!("{year:04}-{month:02}-{day:02} {wd}");
    if let Some((ly, lm, ld, is_leap)) = solar_to_lunar(year, month, day) {
        let g = GAN[(ly - 4).rem_euclid(10) as usize];
        let z = ZHI[(ly - 4).rem_euclid(12) as usize];
        let m_cn = MONTHS
            .get(lm.saturating_sub(1) as usize)
            .copied()
            .unwrap_or("正");
        format!(
            "{base} · 农历{g}{z}年{}{m_cn}月{}",
            if is_leap { "闰" } else { "" },
            lunar_day_cn(ld)
        )
    } else {
        base
    }
}

pub fn format_iso_local_datetime(iso: &str) -> String {
    format_iso_with_offset(iso, local_tz_offset_secs())
}

pub(crate) fn format_iso_with_offset(iso: &str, target_offset_secs: i64) -> String {
    let t = iso.trim();
    parse_iso8601_to_epoch(t).map_or_else(
        || t.to_string(),
        |ep| format_epoch_with_offset(ep, target_offset_secs),
    )
}

pub(crate) fn parse_iso8601_to_epoch(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if s.len() < 19
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let (y, m, d): (i64, u32, u32) = (
        s.get(0..4)?.parse().ok()?,
        s.get(5..7)?.parse().ok()?,
        s.get(8..10)?.parse().ok()?,
    );
    let (hh, mm, ss): (i64, i64, i64) = (
        s.get(11..13)?.parse().ok()?,
        s.get(14..16)?.parse().ok()?,
        s.get(17..19)?.parse().ok()?,
    );
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(ad) = rest.strip_prefix('.') {
        rest = &ad[ad.bytes().take_while(u8::is_ascii_digit).count()..];
    }
    let offset = if (rest.starts_with('+') || rest.starts_with('-')) && rest.len() >= 5 {
        let sign = if rest.as_bytes()[0] == b'-' { -1 } else { 1 };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = if rest.as_bytes().get(3) == Some(&b':') {
            rest.get(4..6)?.parse().ok()?
        } else {
            rest.get(3..5)?.parse().ok()?
        };
        sign * (oh * 3600 + om * 60)
    } else {
        0
    };
    Some(days_from_civil(y, m, d) * 86_400 + hh * 3_600 + mm * 60 + ss - offset)
}

pub(crate) fn format_epoch_with_offset(epoch_secs: i64, offset_secs: i64) -> String {
    let shifted = epoch_secs + offset_secs;
    let rem = shifted.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(shifted.div_euclid(86_400));
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        rem / 3_600,
        (rem % 3_600) / 60,
        rem % 60
    )
}

pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let (m, d) = (month as i64, day as i64);
    let y = year - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (yoe + era * 400 + i64::from(m <= 2), m as u32, d as u32)
}
