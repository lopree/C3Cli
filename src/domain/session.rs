use crate::app::{ChatMessage, MessageRole};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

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
    pub reset_in_seconds: Option<i64>,
    pub reset_epoch_secs: Option<i64>,
}

impl QuotaBucket {
    /// Returns live remaining seconds until quota reset (counting down via wall-clock `reset_time`
    /// when available, otherwise falling back to `reset_in_seconds`).
    pub fn effective_reset_secs(&self) -> Option<i64> {
        if let Some(reset_epoch) = self.reset_epoch_secs {
            let now_epoch = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            return (reset_epoch > now_epoch).then_some(reset_epoch - now_epoch);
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
        .any(|b| b.as_ref().is_some_and(|x| x.remaining_fraction.is_some()))
    }

    pub fn format_5h(&self, model_name: &str, include_reset: bool) -> String {
        let bucket = if uses_gemini_quota(model_name) {
            self.gemini_5h.as_ref().or(self.third_party_5h.as_ref())
        } else {
            self.third_party_5h.as_ref().or(self.gemini_5h.as_ref())
        };
        format_bucket(bucket, include_reset)
    }

    pub fn format_weekly(&self, model_name: &str, include_reset: bool) -> String {
        let bucket = if uses_gemini_quota(model_name) {
            self.gemini_weekly
                .as_ref()
                .or(self.third_party_weekly.as_ref())
        } else {
            self.third_party_weekly
                .as_ref()
                .or(self.gemini_weekly.as_ref())
        };
        format_bucket(bucket, include_reset)
    }
}

/// Maps UI / settings model names (including `Orchestrator (Carbon)` / `Orchestrator (Argon)`)
/// to their underlying quota pool (`Gemini` pool vs third-party `Claude`/`GPT` pool).
pub fn uses_gemini_quota(model_name: &str) -> bool {
    let lower = model_name.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.contains("gemini") {
        return true;
    }
    // Explicit third-party model families (including if wrapped inside `Orchestrator (...)`)
    if lower.contains("claude")
        || lower.contains("opus")
        || lower.contains("sonnet")
        || lower.contains("haiku")
        || lower.contains("gpt")
    {
        return false;
    }
    // Antigravity Orchestrator models (`Orchestrator (Carbon)` -> `gemini-pro-orchestrator`,
    // `Orchestrator (Argon)` -> `gemini-pro-orchestrator-argon`, `Orchestrator (Neon)` -> `gemini-pro-orchestrator-neon`,
    // `Orchestrator (Hydrogen)`, etc.) consume the Gemini quota pool.
    if lower.contains("orchestrator")
        || lower.contains("neon")
        || lower.contains("carbon")
        || lower.contains("argon")
        || lower.contains("hydrogen")
        || lower.contains("flash")
    {
        return true;
    }
    false
}

pub(crate) fn format_bucket(bucket: Option<&QuotaBucket>, include_reset: bool) -> String {
    let Some(b) = bucket else {
        return "--".to_string();
    };
    let Some(frac) = b.remaining_fraction else {
        return "--".to_string();
    };
    let pct = (frac * 100.0).clamp(0.0, 100.0);
    if include_reset && let Some(secs) = b.effective_reset_secs() {
        format!("{pct:.1}%({})", format_seconds(secs))
    } else {
        format!("{pct:.1}%")
    }
}

pub(crate) fn format_seconds(total_secs: i64) -> String {
    let days = total_secs / 86400;
    let hours = (total_secs % 86400) / 3600;
    let mins = (total_secs % 3600) / 60;
    if days > 0 {
        if hours > 0 {
            format!("{days}d{hours}h")
        } else {
            format!("{days}d")
        }
    } else if hours > 0 {
        if mins > 0 {
            format!("{hours}h{mins}m")
        } else {
            format!("{hours}h")
        }
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{}s", total_secs.max(1))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedSessionRecord {
    pub workspace: String,
    pub title: String,
    pub created_at: String,
}

/// Execution permission mode passed to `agy --mode <auto|plan>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecutionMode {
    #[default]
    Auto,
    Plan,
}

impl ExecutionMode {
    pub fn as_agy_flag(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Plan => "plan",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Plan => "Plan",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Auto => Self::Plan,
            Self::Plan => Self::Auto,
        }
    }
}

/// Persistent archive store supporting both legacy `Vec<String>` JSON arrays and structured
/// virtual folders (`folders` + `session_folders`).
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
    /// Trims folder names, removes empty/duplicate folder entries, and retains only
    /// folder mappings belonging to currently archived sessions.
    pub fn normalize(&mut self) {
        let mut seen_folders: HashSet<String> = HashSet::new();
        let mut clean_folders: Vec<String> = Vec::with_capacity(self.folders.len());
        for raw in &self.folders {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && seen_folders.insert(trimmed.to_string()) {
                clean_folders.push(trimmed.to_string());
            }
        }

        let archived_ids = &self.archived_ids;
        let mut clean_map: BTreeMap<String, String> = BTreeMap::new();
        for (sid, folder_raw) in &self.session_folders {
            if !archived_ids.contains(sid) {
                continue;
            }
            let trimmed = folder_raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let folder = trimmed.to_string();
            if seen_folders.insert(folder.clone()) {
                clean_folders.push(folder.clone());
            }
            clean_map.insert(sid.clone(), folder);
        }

        self.folders = clean_folders;
        self.session_folders = clean_map;
    }
}

/// Persisted Private Mode selections (`session_ids` and `workspaces`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PrivateModeConfig {
    #[serde(default)]
    pub session_ids: BTreeSet<String>,
    #[serde(default)]
    pub workspaces: BTreeSet<String>,
}

/// Replaces every character of a session title with `*` while preserving non-empty mask visibility.
pub fn mask_title_asterisks(title: &str) -> String {
    let clean = title.replace(['\r', '\n'], " ");
    let n = clean.chars().count().max(1);
    "*".repeat(n)
}

pub const DEFAULT_WINDOW_COLUMNS: u16 = 172;
pub const DEFAULT_WINDOW_LINES: u16 = 46;
pub const MIN_WINDOW_COLUMNS: u16 = 80;
pub const MAX_WINDOW_COLUMNS: u16 = 400;
pub const MIN_WINDOW_LINES: u16 = 24;
pub const MAX_WINDOW_LINES: u16 = 180;

/// Saved terminal window geometry (`columns` x `lines`) persisted across sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

/// Selects the initial session on startup: prefers `last_session_id` if present in `sessions`,
/// otherwise falls back to the first unlocked session.
pub fn resolve_initial_session_index<F>(
    sessions: &[SessionItem],
    last_session_id: Option<&str>,
    mut is_locked: F,
) -> usize
where
    F: FnMut(&str) -> bool,
{
    if sessions.is_empty() {
        return 0;
    }
    if let Some(saved_id) = last_session_id.map(str::trim).filter(|s| !s.is_empty())
        && let Some(pos) = sessions.iter().position(|s| s.id == saved_id)
    {
        return pos;
    }
    sessions.iter().position(|s| !is_locked(&s.id)).unwrap_or(0)
}

/// Persisted UI customization (theme preset, font family/size, and Help tip toggle).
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
            font_family: "LXGW WenKai Mono".to_string(),
            font_size: 10,
            show_help_tips: true,
        }
    }
}

impl UiSettings {
    pub fn normalized(mut self) -> Self {
        let trimmed = self.font_family.trim();
        if trimmed.is_empty() {
            self.font_family = "LXGW WenKai Mono".to_string();
        } else {
            self.font_family = trimmed.to_string();
        }
        self.font_size = self.font_size.clamp(8, 20);
        self
    }
}

/// Daily TODO item persisted for the local calendar day and auto-expired the next day.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TodoItem {
    pub id: u64,
    pub text: String,
    pub done: bool,
    pub created_date: String,
}

/// Removes empty entries and TODO items whose `created_date` is not `today` (`YYYY-MM-DD`).
pub fn prune_expired_todos(items: &mut Vec<TodoItem>, today: &str) -> bool {
    let before = items.len();
    items.retain(|item| item.created_date == today && !item.text.trim().is_empty());
    items.len() != before
}

/// Groups sessions contiguously by workspace, placing pinned sessions first within each workspace.
pub fn group_sessions_by_workspace_with_pins(
    raw: Vec<SessionItem>,
    pinned_ids: &HashSet<String>,
) -> Vec<SessionItem> {
    let mut workspace_order: Vec<String> = Vec::new();
    for item in &raw {
        if !workspace_order.iter().any(|w| w == &item.workspace) {
            workspace_order.push(item.workspace.clone());
        }
    }

    let mut grouped = Vec::with_capacity(raw.len());
    for ws in &workspace_order {
        for item in &raw {
            if &item.workspace == ws && pinned_ids.contains(&item.id) {
                grouped.push(item.clone());
            }
        }
        for item in &raw {
            if &item.workspace == ws && !pinned_ids.contains(&item.id) {
                grouped.push(item.clone());
            }
        }
    }
    grouped
}

/// Groups sessions contiguously by workspace, ordering workspaces by their most recently modified session.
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

/// Validates a proposed artifact file name (single path component without directory separators).
pub fn validate_artifact_filename(new_name: &str) -> Result<String, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return Err("文件名不能为空".into());
    }
    if trimmed == "." || trimmed == ".." {
        return Err("非法的文件名".into());
    }
    if trimmed
        .chars()
        .any(|ch| matches!(ch, '/' | '\\') || ch.is_control())
    {
        return Err("文件名不能包含路径分隔符或控制字符".into());
    }
    Ok(trimmed.to_string())
}

pub(crate) fn parse_workspace_uris(raw: &str) -> String {
    if let Ok(uris) = serde_json::from_str::<Vec<String>>(raw)
        && let Some(first) = uris.first()
    {
        let stripped = first.strip_prefix("file://").unwrap_or(first);
        return percent_decode_str(stripped);
    }
    "/mnt/mydata/Antigravity".to_string()
}

/// Encodes a local workspace path into `["file:///..."]` JSON with RFC 3986 percent-encoding (matching `agy`).
pub(crate) fn encode_workspace_uris_json(workspace: &str) -> String {
    let mut uri = String::from("file://");
    for &b in workspace.as_bytes() {
        let is_unreserved =
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
        if is_unreserved {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    serde_json::to_string(&vec![uri]).unwrap_or_else(|_| "[]".to_string())
}

/// Decodes RFC 3986 percent-encoded UTF-8 sequences (e.g. `%E4%B8%93%E5%AE%B6` -> `专家`).
pub(crate) fn percent_decode_str(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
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
    if session.preview.trim().is_empty() {
        return vec![ChatMessage {
            role: MessageRole::System,
            timestamp: session.updated_at.clone(),
            thinking: None,
            content: format!(
                "已在工作区 `{}` 下创建新会话 **「{}」**。\n在下方输入框直接输入问题即可开始对话（按 `F2` 可重命名此会话）。",
                session.workspace, session.title
            ),
        }];
    }
    vec![ChatMessage {
        role: MessageRole::System,
        timestamp: session.updated_at.clone(),
        thinking: None,
        content: format!(
            "会话 ID: {}\n最后更新: {}\n摘要：{}",
            session.id,
            session.updated_at,
            session.preview.trim()
        ),
    }]
}

pub(crate) fn extract_user_request(raw: &str) -> String {
    if let Some(start) = raw.find("<USER_REQUEST>") {
        let rest = &raw[start + "<USER_REQUEST>".len()..];
        if let Some(end) = rest.find("</USER_REQUEST>") {
            return rest[..end].trim().to_string();
        }
    }
    raw.trim().to_string()
}

pub(crate) fn extract_model_selection(content: &str) -> Option<String> {
    let s_start = content.find("<USER_SETTINGS_CHANGE>")?;
    let rest = &content[s_start + "<USER_SETTINGS_CHANGE>".len()..];
    let s_end = rest.find("</USER_SETTINGS_CHANGE>").unwrap_or(rest.len());
    let section = &rest[..s_end];

    let marker = "Model Selection` from ";
    let idx = section.find(marker)?;
    let rest = &section[idx + marker.len()..];
    let to_idx = rest.find(" to ")?;
    let after_to = &rest[to_idx + " to ".len()..];

    // Stop at sentence boundary (". " or ".\n" or line end), NOT decimal points like "3.8".
    let end = [". ", ".\r", ".\n", "\n"]
        .iter()
        .filter_map(|delim| after_to.find(delim))
        .min()
        .unwrap_or_else(|| {
            after_to
                .strip_suffix('.')
                .map(|s| s.len())
                .unwrap_or(after_to.len())
        });

    let model = after_to[..end].trim();
    if model.is_empty() {
        None
    } else {
        Some(model.to_string())
    }
}

static LOCAL_TZ_OFFSET_SECS: OnceLock<i64> = OnceLock::new();

pub(crate) fn local_tz_offset_secs() -> i64 {
    *LOCAL_TZ_OFFSET_SECS.get_or_init(|| {
        Connection::open_in_memory()
            .ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT CAST(ROUND((julianday('now', 'localtime') - julianday('now')) * 86400.0) AS INTEGER)",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .ok()
            })
            .unwrap_or(8 * 3600)
    })
}

/// Returns current local date and time formatted as `YYYY-MM-DD HH:MM:SS`.
pub fn now_local_datetime_str() -> String {
    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_epoch_with_offset(epoch_secs, local_tz_offset_secs())
}

/// Returns local `(year, month, day, weekday_sun0)` where `0` = Sunday and `6` = Saturday.
pub fn now_local_ymd() -> (i64, u32, u32, u8) {
    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let shifted = epoch_secs + local_tz_offset_secs();
    let days = shifted.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let weekday = (days + 4).rem_euclid(7) as u8;
    (year, month, day, weekday)
}

/// Returns today's local civil date formatted as `YYYY-MM-DD`.
pub fn today_local_ymd_str() -> String {
    let (year, month, day, _) = now_local_ymd();
    format!("{year:04}-{month:02}-{day:02}")
}

/// Returns local civil date `days_back` days before today formatted as `YYYY-MM-DD`.
pub fn local_ymd_days_ago(days_back: u64) -> String {
    let epoch_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let shifted = epoch_secs
        .saturating_add(local_tz_offset_secs())
        .saturating_sub((days_back.saturating_mul(86_400)) as i64);
    let days = shifted.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

pub(crate) fn parse_ymd_str(ymd: &str) -> Option<(i64, u32, u32)> {
    let parts: Vec<&str> = ymd.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y = parts[0].parse::<i64>().ok()?;
    let m = parts[1].parse::<u32>().ok()?;
    let d = parts[2].parse::<u32>().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

/// Returns the contiguous list of `(year, month)` available for monthly heatmap switching,
/// starting from the earliest recorded month with non-zero usage through `today_ymd`'s month.
pub fn available_heatmap_months(
    daily_totals: &BTreeMap<String, u64>,
    today_ymd: &str,
) -> Vec<(i64, u32)> {
    let (cur_y, cur_m, _) = parse_ymd_str(today_ymd).unwrap_or_else(|| {
        let (y, m, d, _) = now_local_ymd();
        (y, m, d)
    });
    let current_ym = (cur_y, cur_m);
    let min_ym = daily_totals
        .iter()
        .filter(|(_, v)| **v > 0)
        .filter_map(|(k, _)| parse_ymd_str(k).map(|(y, m, _)| (y, m)))
        .filter(|ym| *ym <= current_ym)
        .min()
        .unwrap_or(current_ym);

    let mut months = Vec::new();
    let (mut y, mut m) = min_ym;
    while (y, m) <= current_ym && months.len() < 240 {
        months.push((y, m));
        if m == 12 {
            y += 1;
            m = 1;
        } else {
            m += 1;
        }
    }
    if months.is_empty() {
        months.push(current_ym);
    }
    months
}

/// Builds a 4..=6 week × 7-column (Mon..Sun) monthly calendar grid for `(year, month)`.
/// Cells outside the month or after `today_ymd` are `None`.
pub fn month_calendar_grid(year: i64, month: u32, today_ymd: &str) -> Vec<Vec<Option<String>>> {
    let month = month.clamp(1, 12);
    let (ty, tm, td) = parse_ymd_str(today_ymd).unwrap_or_else(|| {
        let (y, m, d, _) = now_local_ymd();
        (y, m, d)
    });
    let today_days = days_from_civil(ty, tm, td);
    let first_day = days_from_civil(year, month, 1);
    let next_month_first = if month == 12 {
        days_from_civil(year + 1, 1, 1)
    } else {
        days_from_civil(year, month + 1, 1)
    };
    let days_in_month = (next_month_first - first_day).max(1) as usize;
    let first_mon0 = (first_day + 3).rem_euclid(7) as usize;
    let week_rows = (first_mon0 + days_in_month).div_ceil(7);

    let mut grid = vec![vec![None; 7]; week_rows];
    for day_idx in 0..days_in_month {
        let day_num = first_day + day_idx as i64;
        if day_num <= today_days {
            let slot = first_mon0 + day_idx;
            let row = slot / 7;
            let col = slot % 7;
            grid[row][col] = Some(format!("{year:04}-{month:02}-{:02}", day_idx + 1));
        }
    }
    grid
}

/// Builds a 7-row (Mon..Sun) × `weeks`-column GitHub-style calendar grid ending on the week containing `today_ymd`.
/// Future dates after `today_ymd` in the final column are `None`.
#[cfg(test)]
pub fn recent_heatmap_weeks(today_ymd: &str, weeks: usize) -> Vec<Vec<Option<String>>> {
    let weeks = weeks.max(1);
    let parts: Vec<&str> = today_ymd.split('-').collect();
    let (y, m, d) = if parts.len() == 3
        && let (Ok(y), Ok(m), Ok(d)) = (
            parts[0].parse::<i64>(),
            parts[1].parse::<u32>(),
            parts[2].parse::<u32>(),
        ) {
        (y, m.clamp(1, 12), d.clamp(1, 31))
    } else {
        let (y, m, d, _) = now_local_ymd();
        (y, m, d)
    };
    let today_days = days_from_civil(y, m, d);
    let today_mon0 = (today_days + 3).rem_euclid(7);
    let cur_week_mon = today_days - today_mon0;
    let grid_start = cur_week_mon - ((weeks as i64 - 1) * 7);

    let mut rows = vec![vec![None; weeks]; 7];
    for col in 0..weeks {
        for (row_idx, row) in rows.iter_mut().enumerate() {
            let day_num = grid_start + (col as i64) * 7 + (row_idx as i64);
            if day_num <= today_days {
                let (cy, cm, cd) = civil_from_days(day_num);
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

/// Source category for skills displayed inside the Global Config `技能` catalog modal.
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

/// Skill catalog item grouped by installation source.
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

/// Formats today's local Gregorian date, Chinese weekday, and Chinese Lunar date.
pub fn now_local_gregorian_and_lunar() -> String {
    let (year, month, day, _) = now_local_ymd();
    format_gregorian_and_lunar(year, month, day)
}

/// Aggregate Linux kernel jiffies from `/proc/stat` for CPU utilization delta calculation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTickSample {
    pub total: u64,
    pub idle: u64,
}

/// System physical memory usage parsed from `/proc/meminfo`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemUsageSnapshot {
    pub used_gib: f64,
    pub total_gib: f64,
    pub percent: f64,
}

/// Parses aggregate CPU ticks from `/proc/stat` content (`cpu  user nice system idle iowait ...`).
pub fn parse_proc_stat_cpu(raw: &str) -> Option<CpuTickSample> {
    let line = raw.lines().find_map(|l| l.strip_prefix("cpu "))?;
    let mut fields = Vec::with_capacity(10);
    for tok in line.split_whitespace() {
        fields.push(tok.parse::<u64>().ok()?);
    }
    if fields.len() < 4 {
        return None;
    }
    // Exclude guest & guest_nice (fields[8..]) because Linux includes them in user/nice already.
    let total: u64 = fields
        .iter()
        .take(8)
        .copied()
        .fold(0u64, u64::saturating_add);
    let idle = fields[3].saturating_add(fields.get(4).copied().unwrap_or(0));
    (total > 0).then_some(CpuTickSample { total, idle })
}

pub fn compute_cpu_usage_pct(prev: CpuTickSample, curr: CpuTickSample) -> Option<f64> {
    let d_total = curr.total.saturating_sub(prev.total);
    if d_total == 0 {
        return None;
    }
    let d_idle = curr.idle.saturating_sub(prev.idle).min(d_total);
    Some(((d_total - d_idle) as f64 / d_total as f64 * 100.0).clamp(0.0, 100.0))
}

/// Parses physical RAM usage from `/proc/meminfo` (`MemTotal` minus `MemAvailable` or `MemFree+Buffers+Cached`).
pub fn parse_proc_meminfo(raw: &str) -> Option<MemUsageSnapshot> {
    let mut mem_total: Option<u64> = None;
    let mut mem_available: Option<u64> = None;
    let mut mem_free: Option<u64> = None;
    let mut buffers: Option<u64> = None;
    let mut cached: Option<u64> = None;

    for line in raw.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(kib) = rest
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<u64>().ok())
        else {
            continue;
        };
        match key.trim() {
            "MemTotal" => mem_total = Some(kib),
            "MemAvailable" => mem_available = Some(kib),
            "MemFree" => mem_free = Some(kib),
            "Buffers" => buffers = Some(kib),
            "Cached" => cached = Some(kib),
            _ => {}
        }
    }

    let total_kib = mem_total.filter(|&v| v > 0)?;
    let avail_kib = mem_available
        .unwrap_or_else(|| {
            mem_free
                .unwrap_or(0)
                .saturating_add(buffers.unwrap_or(0))
                .saturating_add(cached.unwrap_or(0))
        })
        .min(total_kib);
    let used_kib = total_kib.saturating_sub(avail_kib);
    const KIB_PER_GIB: f64 = 1_048_576.0;
    Some(MemUsageSnapshot {
        used_gib: used_kib as f64 / KIB_PER_GIB,
        total_gib: total_kib as f64 / KIB_PER_GIB,
        percent: (used_kib as f64 / total_kib as f64 * 100.0).clamp(0.0, 100.0),
    })
}

/// Packed Chinese Lunar calendar table for 1900..=2100.
const LUNAR_INFO: [u32; 201] = [
    0x04bd8, 0x04ae0, 0x0a570, 0x054d5, 0x0d260, 0x0d950, 0x16554, 0x056a0, 0x09ad0, 0x055d2,
    0x04ae0, 0x0a5b6, 0x0a4d0, 0x0d250, 0x1d255, 0x0b540, 0x0d6a0, 0x0ada2, 0x095b0, 0x14977,
    0x04970, 0x0a4b0, 0x0b4b5, 0x06a50, 0x06d40, 0x1ab54, 0x02b60, 0x09570, 0x052f2, 0x04970,
    0x06566, 0x0d4a0, 0x0ea50, 0x06e95, 0x05ad0, 0x02b60, 0x186e3, 0x092e0, 0x1c8d7, 0x0c950,
    0x0d4a0, 0x1d8a6, 0x0b550, 0x056a0, 0x1a5b4, 0x025d0, 0x092d0, 0x0d2b2, 0x0a950, 0x0b557,
    0x06ca0, 0x0b550, 0x15355, 0x04da0, 0x0a5b0, 0x14573, 0x052b0, 0x0a9a8, 0x0e950, 0x06aa0,
    0x0aea6, 0x0ab50, 0x04b60, 0x0aae4, 0x0a570, 0x05260, 0x0f263, 0x0d950, 0x05b57, 0x056a0,
    0x096d0, 0x04dd5, 0x04ad0, 0x0a4d0, 0x0d4d4, 0x0d250, 0x0d558, 0x0b540, 0x0b6a0, 0x195a6,
    0x095b0, 0x049b0, 0x0a974, 0x0a4b0, 0x0b27a, 0x06a50, 0x06d40, 0x0af46, 0x0ab60, 0x09570,
    0x04af5, 0x04970, 0x064b0, 0x074a3, 0x0ea50, 0x06b58, 0x055c0, 0x0ab60, 0x096d5, 0x092e0,
    0x0c960, 0x0d954, 0x0d4a0, 0x0da50, 0x07552, 0x056a0, 0x0abb7, 0x025d0, 0x092d0, 0x0cab5,
    0x0a950, 0x0b4a0, 0x0baa4, 0x0ad50, 0x055d9, 0x04ba0, 0x0a5b0, 0x15176, 0x052b0, 0x0a930,
    0x07954, 0x06aa0, 0x0ad50, 0x05b52, 0x04b60, 0x0a6e6, 0x0a4e0, 0x0d260, 0x0ea65, 0x0d530,
    0x05aa0, 0x076a3, 0x096d0, 0x04afb, 0x04ad0, 0x0a4d0, 0x1d0b6, 0x0d250, 0x0d520, 0x0dd45,
    0x0b5a0, 0x056d0, 0x055b2, 0x049b0, 0x0a577, 0x0a4b0, 0x0aa50, 0x1b255, 0x06d20, 0x0ada0,
    0x14b63, 0x09370, 0x049f8, 0x04970, 0x064b0, 0x168a6, 0x0ea50, 0x06b20, 0x1a6c4, 0x0aae0,
    0x0a2e0, 0x0d2e3, 0x0c960, 0x0d557, 0x0d4a0, 0x0da50, 0x05d55, 0x056a0, 0x0a6d0, 0x055d4,
    0x052d0, 0x0a9b8, 0x0a950, 0x0b4a0, 0x0b6a6, 0x0ad50, 0x055a0, 0x0aba4, 0x0a5b0, 0x052b0,
    0x0b273, 0x06930, 0x07337, 0x06aa0, 0x0ad50, 0x14b55, 0x04b60, 0x0a570, 0x054e4, 0x0d160,
    0x0e968, 0x0d520, 0x0daa0, 0x16aa6, 0x056d0, 0x04ae0, 0x0a9d4, 0x0a2d0, 0x0d150, 0x0f252,
    0x0d520,
];

fn lunar_leap_month(year: i64) -> u32 {
    if !(1900..=2100).contains(&year) {
        return 0;
    }
    LUNAR_INFO[(year - 1900) as usize] & 0xf
}

fn lunar_leap_days(year: i64) -> i64 {
    if lunar_leap_month(year) == 0 {
        return 0;
    }
    if (LUNAR_INFO[(year - 1900) as usize] & 0x10000) != 0 {
        30
    } else {
        29
    }
}

fn lunar_month_days(year: i64, month: u32) -> i64 {
    let info = LUNAR_INFO[(year - 1900) as usize];
    if (info & (0x10000 >> month)) != 0 {
        30
    } else {
        29
    }
}

fn lunar_year_days(year: i64) -> i64 {
    let mut sum = 0i64;
    for month in 1..=12 {
        sum += lunar_month_days(year, month);
    }
    sum + lunar_leap_days(year)
}

/// Converts a Gregorian `(year, month, day)` in 1900..=2100 into `(lunar_year, lunar_month, lunar_day, is_leap)`.
pub fn solar_to_lunar(year: i64, month: u32, day: u32) -> Option<(i64, u32, u32, bool)> {
    let base_days = days_from_civil(1900, 1, 31);
    let mut offset = days_from_civil(year, month, day) - base_days;
    if offset < 0 {
        return None;
    }

    let mut lunar_year = 1900i64;
    while lunar_year <= 2100 {
        let yd = lunar_year_days(lunar_year);
        if offset < yd {
            break;
        }
        offset -= yd;
        lunar_year += 1;
    }
    if lunar_year > 2100 {
        return None;
    }

    let leap = lunar_leap_month(lunar_year);
    for m in 1..=12 {
        let md = lunar_month_days(lunar_year, m);
        if offset < md {
            return Some((lunar_year, m, (offset + 1) as u32, false));
        }
        offset -= md;
        if leap == m {
            let ld = lunar_leap_days(lunar_year);
            if offset < ld {
                return Some((lunar_year, m, (offset + 1) as u32, true));
            }
            offset -= ld;
        }
    }
    None
}

fn lunar_day_cn(day: u32) -> String {
    const DIGITS: [&str; 10] = ["日", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
    match day {
        1..=9 => format!("初{}", DIGITS[day as usize]),
        10 => "初十".to_string(),
        11..=19 => format!("十{}", DIGITS[(day - 10) as usize]),
        20 => "二十".to_string(),
        21..=29 => format!("廿{}", DIGITS[(day - 20) as usize]),
        30 => "三十".to_string(),
        _ => format!("{day}日"),
    }
}

/// Formats `year-month-day` as `YYYY-MM-DD 周X · 农历XX年[闰]X月XX`.
pub fn format_gregorian_and_lunar(year: i64, month: u32, day: u32) -> String {
    const WEEKDAYS: [&str; 7] = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];
    const GAN: [&str; 10] = ["甲", "乙", "丙", "丁", "戊", "己", "庚", "辛", "壬", "癸"];
    const ZHI: [&str; 12] = [
        "子", "丑", "寅", "卯", "辰", "巳", "午", "未", "申", "酉", "戌", "亥",
    ];
    const MONTHS: [&str; 12] = [
        "正", "二", "三", "四", "五", "六", "七", "八", "九", "十", "冬", "腊",
    ];

    let days = days_from_civil(year, month, day);
    let weekday = WEEKDAYS[(days + 4).rem_euclid(7) as usize];
    let base = format!("{year:04}-{month:02}-{day:02} {weekday}");

    if let Some((ly, lm, ld, is_leap)) = solar_to_lunar(year, month, day) {
        let g = GAN[(ly - 4).rem_euclid(10) as usize];
        let z = ZHI[(ly - 4).rem_euclid(12) as usize];
        let leap_prefix = if is_leap { "闰" } else { "" };
        let m_cn = MONTHS
            .get((lm.saturating_sub(1)) as usize)
            .copied()
            .unwrap_or("正");
        let d_cn = lunar_day_cn(ld);
        format!("{base} · 农历{g}{z}年{leap_prefix}{m_cn}月{d_cn}")
    } else {
        base
    }
}

/// Converts an ISO-8601 timestamp (e.g. `2026-11-13T01:19:11Z` or `2026-11-13T20:06:29+08:00`)
/// into local `YYYY-MM-DD HH:MM:SS`.
pub fn format_iso_local_datetime(iso: &str) -> String {
    format_iso_with_offset(iso, local_tz_offset_secs())
}

pub(crate) fn format_iso_with_offset(iso: &str, target_offset_secs: i64) -> String {
    let trimmed = iso.trim();
    if let Some(epoch_secs) = parse_iso8601_to_epoch(trimmed) {
        return format_epoch_with_offset(epoch_secs, target_offset_secs);
    }
    trimmed.to_string()
}

pub(crate) fn parse_iso8601_to_epoch(s: &str) -> Option<i64> {
    if s.len() < 19 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }

    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let min: i64 = s.get(14..16)?.parse().ok()?;
    let sec: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        rest = &after_dot[digits..];
    }

    let src_offset_secs: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if (rest.starts_with('+') || rest.starts_with('-')) && rest.len() >= 5 {
        let sign = if rest.as_bytes()[0] == b'-' {
            -1i64
        } else {
            1i64
        };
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

    let days = days_from_civil(year, month, day);
    let local_epoch = days * 86_400 + hour * 3_600 + min * 60 + sec;
    Some(local_epoch - src_offset_secs)
}

pub(crate) fn format_epoch_with_offset(epoch_secs: i64, offset_secs: i64) -> String {
    let shifted = epoch_secs + offset_secs;
    let days = shifted.div_euclid(86_400);
    let rem = shifted.rem_euclid(86_400);
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}")
}

/// Howard Hinnant's proleptic Gregorian days since 1970-01-01.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let m = month as i64;
    let d = day as i64;
    let y = year - i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of `days_from_civil`: converts days since 1970-01-01 to `(year, month, day)`.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}
